//! Linear -> Raven sync execution: preflight, incremental & full reconciliation,
//! Projects-then-Issues writes with `Actor::System`, mass-archive guard, and cursor
//! persistence.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use time::Duration as TimeDuration;
use todo_engine::application::service::{ProposeProject, ProposeTask, TodoService, UpdateItem};
use todo_engine::domain::{Actor, ExternalSource, ItemStatus, TodoItem, terminal_status};
use todo_engine::infrastructure::sqlite::{
    SqliteTodoRepository, connect, connect_read_only, user_version,
};

use super::client::{IssueQuery, LinearApiError, LinearIssue, LinearProject, ProjectQuery};
use super::mapping::{
    BaseHashes, EXTERNAL_SYSTEM_ISSUE, EXTERNAL_SYSTEM_PROJECT, LinkedProjectInfo, MappedProject,
    REASON_SYNC, TargetIssueStatus, TargetProjectStatus, dod_matches_base, map_issue, merge_tags,
    normalize_labels,
};
use super::reconcile::{IssueAction, PlanInput, ProjectAction, SyncPlan, plan_sync};
use super::runtime::{
    LOG_TARGET, Linear, LinearError, LinearPreview, LinearSyncReport, SyncOptions, Trigger,
    format_instant, linear_call, parse_instant,
};
use super::storage::{
    self, AssigneeFilter, ConnectionState, EntityType, LastSync, LinearSettings, LinkRow,
    LinkState, StorageError, SyncCounts, SyncDb,
};
use crate::fsutil;

/// Maximum Raven writes per sync pass.
pub const MAX_WRITES_PER_PASS: usize = 250;
/// Overlap subtracted from incremental `updatedAt` cursors to absorb clock skew.
pub const CURSOR_OVERLAP_SECS: i64 = 60;
/// Trigger a full reconciliation every N scheduled polls.
pub const FULL_RECONCILE_EVERY_N_POLLS: u64 = 15;
/// Trigger a full reconciliation when the last full reconcile is older than this.
pub const FULL_RECONCILE_INTERVAL_SECS: i64 = 30 * 60;
const BATCH_ID_CHUNK_SIZE: usize = 50;
const MIN_FREE_BYTES: u64 = 10 * 1024 * 1024;
const CURSOR_PROJECTS: &str = "projects";
const CURSOR_ISSUES: &str = "issues";
const LINK_ERROR_STATE_AFTER: i64 = 3;

pub(crate) fn log_skipped_reason(reason: &'static str) {
    tracing::info!(
        target: LOG_TARGET,
        event = "linear_sync_skipped",
        reason,
        "linear sync skipped"
    );
}

fn open_todo_service(path: &Path, writable: bool) -> Result<TodoService, LinearError> {
    let path_str = path.to_str().ok_or(LinearError::TodoUnavailable)?;
    let conn = if writable {
        let conn = connect(path_str).map_err(|_| LinearError::TodoUnavailable)?;
        if user_version(&conn).map_err(|_| LinearError::TodoUnavailable)? != 1 {
            return Err(LinearError::TodoUnavailable);
        }
        conn
    } else {
        connect_read_only(path_str).map_err(|_| LinearError::TodoUnavailable)?
    };
    Ok(TodoService::persistent(SqliteTodoRepository::new(conn)))
}

fn load_linked_raven_items(
    path: &Path,
    links: &[LinkRow],
) -> Result<HashMap<String, TodoItem>, LinearError> {
    if links.is_empty() || !path.exists() {
        return Ok(HashMap::new());
    }
    let mut service = open_todo_service(path, false)?;
    let mut map = HashMap::with_capacity(links.len());
    for link in links {
        if let Ok(item) = service.get(&link.raven_item_id) {
            map.insert(link.raven_item_id.clone(), item);
        }
    }
    Ok(map)
}

fn check_free_space(home: &Path) -> Result<(), LinearError> {
    let available =
        fsutil::available_space(home).map_err(|_| LinearError::Storage(StorageError::Io))?;
    if available < MIN_FREE_BYTES {
        return Err(LinearError::Storage(StorageError::Io));
    }
    Ok(())
}

struct FetchRequest<'a> {
    settings: &'a LinearSettings,
    viewer_id: Option<&'a str>,
    projects_after: Option<String>,
    issues_after: Option<String>,
    full_reconcile: bool,
    existing_links: &'a [LinkRow],
    due_pending: &'a [storage::PendingInbound],
}

impl Linear {
    fn sync_ready(&self) -> Result<LinearSettings, LinearError> {
        self.require_client()?;
        match self.connection_state()? {
            ConnectionState::Disconnected => return Err(LinearError::NotConnected),
            ConnectionState::ReauthRequired => return Err(LinearError::ReauthRequired),
            ConnectionState::Connected => {}
        }
        let settings = self.settings()?;
        if settings.team_ids.is_empty() {
            return Err(LinearError::NoTeamsSelected);
        }
        Ok(settings)
    }

    async fn resolve_viewer_id(
        &self,
        settings: &LinearSettings,
        state: &mut storage::LinearState,
        persist: bool,
    ) -> Result<Option<String>, LinearError> {
        if settings.assignee_filter != AssigneeFilter::Me {
            return Ok(state.viewer_id.clone());
        }
        if let Some(id) = &state.viewer_id {
            return Ok(Some(id.clone()));
        }
        let viewer = linear_call!(self, "fetch_viewer", |api, at| api.fetch_viewer(&at))?;
        state.viewer_id = Some(viewer.id.clone());
        state.viewer_name = viewer.display_name.or(Some(viewer.name));
        state.viewer_email = viewer.email_redacted;
        state.organization_name = viewer.organization_name;
        state.workspace_url_key = viewer.organization_url_key;
        if persist {
            storage::save_state(self.paths(), state)?;
        }
        Ok(Some(viewer.id))
    }

    async fn fetch_entities(
        &self,
        req: FetchRequest<'_>,
    ) -> Result<(Vec<LinearProject>, Vec<LinearIssue>), LinearError> {
        let FetchRequest {
            settings,
            viewer_id,
            projects_after,
            issues_after,
            full_reconcile,
            existing_links,
            due_pending,
        } = req;
        let proj_query = ProjectQuery {
            team_ids: settings.team_ids.clone(),
            updated_after: if full_reconcile { None } else { projects_after },
            include_archived: true,
            ids: Vec::new(),
        };
        let mut projects = linear_call!(self, "list_projects", |api, at| {
            api.list_projects(&at, proj_query.clone())
        })?;

        let issue_query = IssueQuery {
            team_ids: settings.team_ids.clone(),
            assignee_id: if settings.assignee_filter == AssigneeFilter::Me {
                viewer_id.map(str::to_owned)
            } else {
                None
            },
            project_ids: settings.project_ids.clone(),
            updated_after: if full_reconcile { None } else { issues_after },
            include_archived: true,
            ids: Vec::new(),
        };
        let mut issues = linear_call!(self, "list_issues", |api, at| {
            api.list_issues(&at, issue_query.clone())
        })?;

        // Collect IDs to batch-fetch: active/error links missing from scoped results (on
        // full reconcile) + due pending retries.
        let mut seen_proj: HashSet<String> = projects.iter().map(|p| p.id.clone()).collect();
        let mut seen_issue: HashSet<String> = issues.iter().map(|i| i.id.clone()).collect();
        let mut missing_proj_ids = Vec::new();
        let mut missing_issue_ids = Vec::new();

        if full_reconcile {
            for link in existing_links {
                if !matches!(link.state, LinkState::Active | LinkState::Error) {
                    continue;
                }
                match link.entity_type {
                    EntityType::Project => {
                        if seen_proj.insert(link.linear_id.clone()) {
                            missing_proj_ids.push(link.linear_id.clone());
                        }
                    }
                    EntityType::Issue => {
                        if seen_issue.insert(link.linear_id.clone()) {
                            missing_issue_ids.push(link.linear_id.clone());
                        }
                    }
                }
            }
        }
        for pending in due_pending {
            match pending.entity_type {
                EntityType::Project => {
                    if seen_proj.insert(pending.linear_id.clone()) {
                        missing_proj_ids.push(pending.linear_id.clone());
                    }
                }
                EntityType::Issue => {
                    if seen_issue.insert(pending.linear_id.clone()) {
                        missing_issue_ids.push(pending.linear_id.clone());
                    }
                }
            }
        }

        for chunk in missing_proj_ids.chunks(BATCH_ID_CHUNK_SIZE) {
            let batch_query = ProjectQuery {
                ids: chunk.to_vec(),
                include_archived: true,
                ..Default::default()
            };
            let batch = linear_call!(self, "list_projects_by_ids", |api, at| {
                api.list_projects(&at, batch_query.clone())
            })?;
            projects.extend(batch);
        }

        for chunk in missing_issue_ids.chunks(BATCH_ID_CHUNK_SIZE) {
            let batch_query = IssueQuery {
                ids: chunk.to_vec(),
                include_archived: true,
                ..Default::default()
            };
            let batch = linear_call!(self, "list_issues_by_ids", |api, at| {
                api.list_issues(&at, batch_query.clone())
            })?;
            issues.extend(batch);
        }

        Ok((projects, issues))
    }

    async fn plan_only(
        &self,
        settings: &LinearSettings,
        allow_mass_archive: bool,
    ) -> Result<SyncPlan, LinearError> {
        let mut state = storage::load_state(self.paths())?;
        let first_sync = state.first_sync_completed_at.is_none();
        let viewer_id = self.resolve_viewer_id(settings, &mut state, false).await?;
        let existing_links = match SyncDb::open_existing(self.paths())? {
            Some(db) => db.repo().links(None)?,
            None => Vec::new(),
        };
        let (projects, issues) = self
            .fetch_entities(FetchRequest {
                settings,
                viewer_id: viewer_id.as_deref(),
                projects_after: None,
                issues_after: None,
                full_reconcile: true,
                existing_links: &existing_links,
                due_pending: &[],
            })
            .await?;
        let raven_items = load_linked_raven_items(&self.inner.todo_db, &existing_links)?;
        Ok(plan_sync(PlanInput {
            projects: &projects,
            issues: &issues,
            existing_links: &existing_links,
            raven_items: &raven_items,
            settings,
            viewer_id: viewer_id.as_deref(),
            first_sync,
            full_reconcile: true,
            allow_mass_archive,
        }))
    }

    /// Dry-run preview (`GET /api/v1/integrations/linear/preview`). Writes nothing.
    pub async fn preview(&self) -> Result<LinearPreview, LinearError> {
        let settings = self.sync_ready()?;
        let plan = self.plan_only(&settings, false).await?;
        Ok(LinearPreview {
            first_sync: plan.first_sync,
            guard_tripped: plan.guard_tripped,
            projects_create: plan.counts.projects_create,
            projects_update: plan.counts.projects_update,
            projects_complete: plan.counts.projects_complete,
            projects_archive: plan.counts.projects_archive,
            tasks_create: plan.counts.tasks_create,
            tasks_update: plan.counts.tasks_update,
            tasks_complete: plan.counts.tasks_complete,
            tasks_archive: plan.counts.tasks_archive,
        })
    }

    /// Manual (`Api` / `Manual`) or `Scheduled` sync.
    pub async fn sync(
        &self,
        trigger: Trigger,
        options: SyncOptions,
    ) -> Result<LinearSyncReport, LinearError> {
        let settings = self.sync_ready()?;
        if options.dry_run {
            let plan = self
                .plan_only(&settings, options.allow_mass_archive)
                .await?;
            let now = format_instant(self.now());
            let outcome = if plan.guard_tripped {
                "guard_tripped"
            } else if plan.counts.total_applied() == 0 {
                "nothing_to_do"
            } else {
                "ok"
            };
            let run = LastSync {
                run_id: uuid::Uuid::new_v4().to_string(),
                trigger: trigger.as_str().to_owned(),
                started_at: now.clone(),
                finished_at: Some(now),
                outcome: outcome.to_owned(),
                counts: plan.counts,
                error_kind: None,
                error_message: None,
            };
            return Ok(report_from_run(true, plan.guard_tripped, run));
        }

        let Some(_lock) = storage::try_lock_sync(self.paths())? else {
            log_skipped_reason("locked");
            return Err(LinearError::SyncInProgress);
        };
        self.run_locked(trigger, options, settings).await
    }

    pub(crate) async fn run_locked(
        &self,
        trigger: Trigger,
        options: SyncOptions,
        settings: LinearSettings,
    ) -> Result<LinearSyncReport, LinearError> {
        check_free_space(&self.paths().home)?;

        let run_id = uuid::Uuid::new_v4().to_string();
        let started_dt = self.now();
        let started_at = format_instant(started_dt);

        let mut state = storage::load_state(self.paths())?;
        let first_sync = state.first_sync_completed_at.is_none();
        let viewer_id = match self.resolve_viewer_id(&settings, &mut state, true).await {
            Ok(id) => id,
            Err(error) => {
                return self.record_run_failure(&mut state, run_id, trigger, started_at, error);
            }
        };

        let (existing_links, due_pending, proj_cursor, issue_cursor) = {
            let db = SyncDb::open(self.paths())?;
            let repo = db.repo();
            (
                repo.links(None)?,
                repo.due_pending(started_dt)?,
                repo.cursor(CURSOR_PROJECTS)?,
                repo.cursor(CURSOR_ISSUES)?,
            )
        };

        let full_reconcile = should_full_reconcile(
            first_sync,
            trigger,
            state.reconcile_counter,
            proj_cursor.as_ref(),
            issue_cursor.as_ref(),
            started_dt,
        );
        let proj_after = proj_cursor
            .as_ref()
            .and_then(|c| c.cursor_at.as_deref())
            .and_then(subtract_overlap);
        let issue_after = issue_cursor
            .as_ref()
            .and_then(|c| c.cursor_at.as_deref())
            .and_then(subtract_overlap);

        let (projects, issues) = match self
            .fetch_entities(FetchRequest {
                settings: &settings,
                viewer_id: viewer_id.as_deref(),
                projects_after: proj_after,
                issues_after: issue_after,
                full_reconcile,
                existing_links: &existing_links,
                due_pending: &due_pending,
            })
            .await
        {
            Ok(data) => data,
            Err(error) => {
                return self.record_run_failure(&mut state, run_id, trigger, started_at, error);
            }
        };

        let db = SyncDb::open(self.paths())?;
        let repo = db.repo();

        let mut service = open_todo_service(&self.inner.todo_db, true)?;
        let mut raven_items = HashMap::with_capacity(existing_links.len());
        for link in &existing_links {
            if let Ok(item) = service.get(&link.raven_item_id) {
                raven_items.insert(link.raven_item_id.clone(), item);
            }
        }

        let plan = plan_sync(PlanInput {
            projects: &projects,
            issues: &issues,
            existing_links: &existing_links,
            raven_items: &raven_items,
            settings: &settings,
            viewer_id: viewer_id.as_deref(),
            first_sync,
            full_reconcile,
            allow_mass_archive: options.allow_mass_archive,
        });

        // Build live project map for issue linkage (updated as projects are created/changed).
        let mut live_projects: HashMap<String, LinkedProjectInfo> = HashMap::new();
        for link in &existing_links {
            if link.entity_type == EntityType::Project
                && let Some(item) = raven_items.get(&link.raven_item_id)
            {
                live_projects.insert(
                    link.linear_id.clone(),
                    LinkedProjectInfo {
                        raven_item_id: item.id.clone(),
                        is_terminal: terminal_status(item.status),
                        title: item.title.clone(),
                    },
                );
            }
        }

        let mut counts = SyncCounts::default();
        let mut writes = 0_usize;
        let mut budget_exhausted = false;
        let now_str = format_instant(self.now());

        // 1. Execute Project actions first.
        for action in &plan.project_actions {
            if plan.guard_tripped && action.is_archive() {
                continue;
            }
            let needs_write = !matches!(
                action,
                ProjectAction::MarkOrphaned { .. } | ProjectAction::MarkOutOfScope { .. }
            );
            if needs_write && writes >= MAX_WRITES_PER_PASS {
                budget_exhausted = true;
                break;
            }
            match execute_project_action(
                &mut service,
                &repo,
                action,
                &now_str,
                started_dt,
                &mut live_projects,
            ) {
                Ok(applied) => {
                    if applied.wrote_raven {
                        writes += 1;
                    }
                    counts.projects_create += applied.created;
                    counts.projects_update += applied.updated;
                    counts.projects_complete += applied.completed;
                    counts.projects_archive += applied.archived;
                }
                Err(_) => {
                    counts.failed += 1;
                }
            }
        }

        // 2. Execute Issue actions next.
        for action in &plan.issue_actions {
            if plan.guard_tripped && action.is_archive() {
                continue;
            }
            let needs_write = !matches!(
                action,
                IssueAction::MarkOrphaned { .. } | IssueAction::MarkOutOfScope { .. }
            );
            if needs_write && writes >= MAX_WRITES_PER_PASS {
                budget_exhausted = true;
                break;
            }
            match execute_issue_action(
                &mut service,
                &repo,
                action,
                &settings,
                &live_projects,
                &now_str,
                started_dt,
            ) {
                Ok(applied) => {
                    if applied.wrote_raven {
                        writes += 1;
                    }
                    counts.tasks_create += applied.created;
                    counts.tasks_update += applied.updated;
                    counts.tasks_complete += applied.completed;
                    counts.tasks_archive += applied.archived;
                }
                Err(_) => {
                    counts.failed += 1;
                }
            }
        }

        let finished_dt = self.now();
        let finished_at = format_instant(finished_dt);

        // Advance cursors only on clean, unguarded, non-budget-exhausted passes.
        if !plan.guard_tripped && !budget_exhausted && counts.failed == 0 {
            repo.set_cursor(
                CURSOR_PROJECTS,
                Some(&started_at),
                full_reconcile,
                finished_dt,
            )?;
            repo.set_cursor(
                CURSOR_ISSUES,
                Some(&started_at),
                full_reconcile,
                finished_dt,
            )?;
            state.reconcile_counter = if full_reconcile {
                0
            } else {
                state.reconcile_counter.saturating_add(1)
            };
        }

        // Report planned archive counts when the mass-archive guard held them.
        if plan.guard_tripped {
            counts.projects_archive = plan.counts.projects_archive;
            counts.tasks_archive = plan.counts.tasks_archive;
        }

        let outcome = if plan.guard_tripped {
            "guard_tripped"
        } else if counts.failed > 0 || budget_exhausted {
            if counts.total_applied() == 0 && counts.failed > 0 {
                "failed"
            } else {
                "partial"
            }
        } else if counts.total_applied() == 0 {
            "nothing_to_do"
        } else {
            "ok"
        };

        if first_sync && !plan.guard_tripped && outcome != "failed" {
            state.first_sync_completed_at = Some(finished_at.clone());
        }

        let run = LastSync {
            run_id: run_id.clone(),
            trigger: trigger.as_str().to_owned(),
            started_at,
            finished_at: Some(finished_at),
            outcome: outcome.to_owned(),
            counts,
            error_kind: None,
            error_message: None,
        };
        state.last_sync = Some(run.clone());
        storage::save_state(self.paths(), &state)?;

        if plan.guard_tripped {
            tracing::warn!(
                target: LOG_TARGET,
                event = "linear_guard_tripped",
                run_id = %run_id,
                planned_projects_archive = plan.counts.projects_archive,
                planned_tasks_archive = plan.counts.tasks_archive,
                "linear mass-archive guard tripped"
            );
        }
        tracing::info!(
            target: LOG_TARGET,
            event = "linear_sync_completed",
            run_id = %run_id,
            outcome,
            writes,
            "linear sync completed"
        );

        Ok(report_from_run(false, plan.guard_tripped, run))
    }

    fn record_run_failure(
        &self,
        state: &mut storage::LinearState,
        run_id: String,
        trigger: Trigger,
        started_at: String,
        error: LinearError,
    ) -> Result<LinearSyncReport, LinearError> {
        let finished_at = format_instant(self.now());
        let outcome = if error == LinearError::ReauthRequired {
            "reauth_required"
        } else {
            "failed"
        };
        let run = LastSync {
            run_id,
            trigger: trigger.as_str().to_owned(),
            started_at,
            finished_at: Some(finished_at),
            outcome: outcome.to_owned(),
            counts: SyncCounts::default(),
            error_kind: Some(error.kind().to_owned()),
            error_message: Some(error.to_string()),
        };
        state.last_sync = Some(run.clone());
        let _ = storage::save_state(self.paths(), state);
        if matches!(
            error,
            LinearError::ReauthRequired | LinearError::Upstream(LinearApiError::RateLimited { .. })
        ) {
            return Ok(report_from_run(false, false, run));
        }
        Err(error)
    }
}

fn report_from_run(dry_run: bool, guard_tripped: bool, run: LastSync) -> LinearSyncReport {
    LinearSyncReport {
        dry_run,
        guard_tripped,
        outcome: run.outcome.clone(),
        projects_create: run.counts.projects_create,
        projects_update: run.counts.projects_update,
        projects_complete: run.counts.projects_complete,
        projects_archive: run.counts.projects_archive,
        tasks_create: run.counts.tasks_create,
        tasks_update: run.counts.tasks_update,
        tasks_complete: run.counts.tasks_complete,
        tasks_archive: run.counts.tasks_archive,
        failed: run.counts.failed,
        error_kind: run.error_kind.clone(),
        error_message: run.error_message.clone(),
        last_sync: Some(run),
    }
}

fn should_full_reconcile(
    first_sync: bool,
    trigger: Trigger,
    reconcile_counter: u64,
    proj_cursor: Option<&storage::CursorRow>,
    issue_cursor: Option<&storage::CursorRow>,
    now: time::OffsetDateTime,
) -> bool {
    if first_sync || trigger != Trigger::Scheduled {
        return true;
    }
    if reconcile_counter + 1 >= FULL_RECONCILE_EVERY_N_POLLS {
        return true;
    }
    let (Some(pc), Some(ic)) = (proj_cursor, issue_cursor) else {
        return true;
    };
    if pc.cursor_at.is_none() || ic.cursor_at.is_none() {
        return true;
    }
    let stale = |cursor: &storage::CursorRow| {
        cursor
            .full_synced_at
            .as_deref()
            .and_then(parse_instant)
            .is_none_or(|ts| (now - ts).whole_seconds() >= FULL_RECONCILE_INTERVAL_SECS)
    };
    stale(pc) || stale(ic)
}

fn subtract_overlap(iso: &str) -> Option<String> {
    let dt = parse_instant(iso)?;
    Some(format_instant(
        dt - TimeDuration::seconds(CURSOR_OVERLAP_SECS),
    ))
}

#[derive(Default)]
struct ActionApplied {
    wrote_raven: bool,
    created: u64,
    updated: u64,
    completed: u64,
    archived: u64,
}

fn record_item_failure(
    repo: &storage::Repo<'_>,
    entity_type: EntityType,
    linear_id: &str,
    linked: bool,
    now: time::OffsetDateTime,
) {
    let next = now + TimeDuration::seconds(60);
    let _ = repo.record_pending_failure(entity_type, linear_id, "write_failed", next);
    if linked {
        let _ = repo.record_link_error(
            entity_type,
            linear_id,
            "write_failed",
            LINK_ERROR_STATE_AFTER,
        );
    }
}

fn execute_project_action(
    service: &mut TodoService,
    repo: &storage::Repo<'_>,
    action: &ProjectAction,
    now_str: &str,
    now_dt: time::OffsetDateTime,
    live_projects: &mut HashMap<String, LinkedProjectInfo>,
) -> Result<ActionApplied, ()> {
    match action {
        ProjectAction::Create { project, mapped } | ProjectAction::Recreate { project, mapped } => {
            let created = create_raven_project(service, project, mapped).map_err(|_| {
                record_item_failure(
                    repo,
                    EntityType::Project,
                    &project.id,
                    matches!(action, ProjectAction::Recreate { .. }),
                    now_dt,
                );
            })?;
            let link = LinkRow {
                entity_type: EntityType::Project,
                linear_id: project.id.clone(),
                raven_item_id: created.id.clone(),
                state: LinkState::Active,
                linear_updated_at: Some(project.updated_at.clone()),
                raven_updated_at: format_instant(created.updated_at),
                base_hashes: BaseHashes {
                    dod: Some(mapped.dod_hash.clone()),
                }
                .to_json(),
                synced_labels: Vec::new(),
                last_synced_at: now_str.to_owned(),
                error_kind: None,
                error_count: 0,
            };
            repo.upsert_link(&link).map_err(|_| ())?;
            let _ = repo.clear_pending(EntityType::Project, &project.id);
            live_projects.insert(
                project.id.clone(),
                LinkedProjectInfo {
                    raven_item_id: created.id,
                    is_terminal: terminal_status(created.status),
                    title: created.title,
                },
            );
            Ok(ActionApplied {
                wrote_raven: true,
                created: 1,
                ..Default::default()
            })
        }
        ProjectAction::Update {
            project,
            mapped,
            link,
            reopen,
        } => {
            let updated = update_raven_project(service, &link.raven_item_id, mapped, link, *reopen)
                .map_err(|_| {
                    record_item_failure(repo, EntityType::Project, &project.id, true, now_dt);
                })?;
            let mut next_base = BaseHashes::parse(&link.base_hashes);
            if updated.definition_of_done.as_deref() == Some(mapped.definition_of_done.as_str()) {
                next_base.dod = Some(mapped.dod_hash.clone());
            }
            let next_link = LinkRow {
                entity_type: EntityType::Project,
                linear_id: project.id.clone(),
                raven_item_id: updated.id.clone(),
                state: LinkState::Active,
                linear_updated_at: Some(project.updated_at.clone()),
                raven_updated_at: format_instant(updated.updated_at),
                base_hashes: next_base.to_json(),
                synced_labels: Vec::new(),
                last_synced_at: now_str.to_owned(),
                error_kind: None,
                error_count: 0,
            };
            repo.upsert_link(&next_link).map_err(|_| ())?;
            let _ = repo.clear_pending(EntityType::Project, &project.id);
            live_projects.insert(
                project.id.clone(),
                LinkedProjectInfo {
                    raven_item_id: updated.id,
                    is_terminal: terminal_status(updated.status),
                    title: updated.title,
                },
            );
            Ok(ActionApplied {
                wrote_raven: true,
                updated: 1,
                ..Default::default()
            })
        }
        ProjectAction::Complete {
            project,
            mapped,
            link,
        } => {
            let completed = complete_raven_project(service, &link.raven_item_id, mapped, link)
                .map_err(|_| {
                    record_item_failure(repo, EntityType::Project, &project.id, true, now_dt);
                })?;
            let next_link = LinkRow {
                entity_type: EntityType::Project,
                linear_id: project.id.clone(),
                raven_item_id: completed.id.clone(),
                state: LinkState::Active,
                linear_updated_at: Some(project.updated_at.clone()),
                raven_updated_at: format_instant(completed.updated_at),
                base_hashes: link.base_hashes.clone(),
                synced_labels: Vec::new(),
                last_synced_at: now_str.to_owned(),
                error_kind: None,
                error_count: 0,
            };
            repo.upsert_link(&next_link).map_err(|_| ())?;
            let _ = repo.clear_pending(EntityType::Project, &project.id);
            live_projects.insert(
                project.id.clone(),
                LinkedProjectInfo {
                    raven_item_id: completed.id,
                    is_terminal: true,
                    title: completed.title,
                },
            );
            Ok(ActionApplied {
                wrote_raven: true,
                completed: 1,
                ..Default::default()
            })
        }
        ProjectAction::Archive {
            linear_id,
            raven_item_id,
            link,
            reason,
            next_link_state,
            linear_updated_at,
        } => {
            let archived = service
                .archive_as(raven_item_id, Actor::System, Some(reason))
                .map_err(|_| {
                    record_item_failure(repo, EntityType::Project, linear_id, true, now_dt);
                })?;
            let next_link = LinkRow {
                entity_type: EntityType::Project,
                linear_id: linear_id.clone(),
                raven_item_id: archived.id.clone(),
                state: *next_link_state,
                linear_updated_at: linear_updated_at
                    .clone()
                    .or_else(|| link.linear_updated_at.clone()),
                raven_updated_at: format_instant(archived.updated_at),
                base_hashes: link.base_hashes.clone(),
                synced_labels: Vec::new(),
                last_synced_at: now_str.to_owned(),
                error_kind: None,
                error_count: 0,
            };
            repo.upsert_link(&next_link).map_err(|_| ())?;
            let _ = repo.clear_pending(EntityType::Project, linear_id);
            live_projects.insert(
                linear_id.clone(),
                LinkedProjectInfo {
                    raven_item_id: archived.id,
                    is_terminal: true,
                    title: archived.title,
                },
            );
            Ok(ActionApplied {
                wrote_raven: true,
                archived: 1,
                ..Default::default()
            })
        }
        ProjectAction::MarkOrphaned {
            link,
            linear_updated_at,
        } => {
            let mut next = link.clone();
            next.state = LinkState::Orphaned;
            if linear_updated_at.is_some() {
                next.linear_updated_at = linear_updated_at.clone();
            }
            next.last_synced_at = now_str.to_owned();
            next.error_kind = None;
            next.error_count = 0;
            repo.upsert_link(&next).map_err(|_| ())?;
            let _ = repo.clear_pending(EntityType::Project, &link.linear_id);
            Ok(ActionApplied::default())
        }
        ProjectAction::MarkOutOfScope {
            link,
            linear_updated_at,
        } => {
            let mut next = link.clone();
            next.state = LinkState::OutOfScope;
            if linear_updated_at.is_some() {
                next.linear_updated_at = linear_updated_at.clone();
            }
            next.last_synced_at = now_str.to_owned();
            next.error_kind = None;
            next.error_count = 0;
            repo.upsert_link(&next).map_err(|_| ())?;
            let _ = repo.clear_pending(EntityType::Project, &link.linear_id);
            Ok(ActionApplied::default())
        }
    }
}

fn create_raven_project(
    service: &mut TodoService,
    project: &LinearProject,
    mapped: &MappedProject,
) -> Result<TodoItem, todo_engine::application::error::TodoError> {
    let mut item = service.propose_project_with_reason(
        ProposeProject {
            title: mapped.title.clone(),
            definition_of_done: Some(mapped.definition_of_done.clone()),
            area: None,
            outcome: None,
            due: mapped.due.clone(),
            actor: Actor::System,
            note: Some(mapped.note.clone()),
            tags: Vec::new(),
            external_source: Some(ExternalSource {
                system: EXTERNAL_SYSTEM_PROJECT.to_owned(),
                id: project.id.clone(),
            }),
        },
        Some(REASON_SYNC),
    )?;
    match mapped.status {
        TargetProjectStatus::Paused => {
            item = service.pause_as(&item.id, Actor::System, Some(REASON_SYNC))?;
        }
        TargetProjectStatus::Completed => {
            item = service.complete_as(&item.id, Actor::System, Some(REASON_SYNC))?;
        }
        TargetProjectStatus::Archived(reason) => {
            item = service.archive_as(&item.id, Actor::System, Some(reason))?;
        }
        TargetProjectStatus::Active => {}
    }
    Ok(item)
}

fn update_raven_project(
    service: &mut TodoService,
    raven_id: &str,
    mapped: &MappedProject,
    link: &LinkRow,
    reopen: bool,
) -> Result<TodoItem, todo_engine::application::error::TodoError> {
    let mut item = if reopen {
        service.reopen_as(raven_id, Actor::System, Some(REASON_SYNC))?
    } else {
        service.get(raven_id)?
    };
    let update = build_project_update(&item, mapped, link);
    if let Some(req) = update {
        item = service.update_item_if_current_as(
            &item.id,
            req,
            Some(item.updated_at),
            Actor::System,
        )?;
    }
    match mapped.status {
        TargetProjectStatus::Paused if item.status != ItemStatus::Paused => {
            item = service.pause_as(&item.id, Actor::System, Some(REASON_SYNC))?;
        }
        TargetProjectStatus::Active if item.status == ItemStatus::Paused => {
            item = service.resume_as(&item.id, Actor::System, Some(REASON_SYNC))?;
        }
        _ => {}
    }
    Ok(item)
}

fn complete_raven_project(
    service: &mut TodoService,
    raven_id: &str,
    mapped: &MappedProject,
    link: &LinkRow,
) -> Result<TodoItem, todo_engine::application::error::TodoError> {
    let mut item = service.get(raven_id)?;
    if let Some(req) = build_project_update(&item, mapped, link) {
        item = service.update_item_if_current_as(
            &item.id,
            req,
            Some(item.updated_at),
            Actor::System,
        )?;
    }
    service.complete_as(&item.id, Actor::System, Some(REASON_SYNC))
}

fn build_project_update(
    item: &TodoItem,
    mapped: &MappedProject,
    link: &LinkRow,
) -> Option<UpdateItem> {
    let mut req = UpdateItem::default();
    let mut changed = false;
    if item.title != mapped.title {
        req.title = Some(mapped.title.clone());
        changed = true;
    }
    if item.due != mapped.due {
        req.due = Some(mapped.due.clone().unwrap_or_default());
        changed = true;
    }
    if item.note.as_deref().unwrap_or("") != mapped.note {
        req.note = Some(mapped.note.clone());
        changed = true;
    }
    let base = BaseHashes::parse(&link.base_hashes);
    if dod_matches_base(item.definition_of_done.as_deref(), &base)
        && item.definition_of_done.as_deref() != Some(mapped.definition_of_done.as_str())
    {
        req.definition_of_done = Some(mapped.definition_of_done.clone());
        changed = true;
    }
    if changed {
        req.reason = Some(REASON_SYNC.to_owned());
        Some(req)
    } else {
        None
    }
}

fn execute_issue_action(
    service: &mut TodoService,
    repo: &storage::Repo<'_>,
    action: &IssueAction,
    settings: &LinearSettings,
    live_projects: &HashMap<String, LinkedProjectInfo>,
    now_str: &str,
    now_dt: time::OffsetDateTime,
) -> Result<ActionApplied, ()> {
    match action {
        IssueAction::Create { issue } | IssueAction::Recreate { issue } => {
            let linked_proj = issue
                .project_id
                .as_deref()
                .and_then(|pid| live_projects.get(pid));
            let mapped = map_issue(issue, settings, linked_proj);
            let created = create_raven_task(service, issue, &mapped).map_err(|_| {
                record_item_failure(
                    repo,
                    EntityType::Issue,
                    &issue.id,
                    matches!(action, IssueAction::Recreate { .. }),
                    now_dt,
                );
            })?;
            let link = LinkRow {
                entity_type: EntityType::Issue,
                linear_id: issue.id.clone(),
                raven_item_id: created.id,
                state: LinkState::Active,
                linear_updated_at: Some(issue.updated_at.clone()),
                raven_updated_at: format_instant(created.updated_at),
                base_hashes: "{}".to_owned(),
                synced_labels: mapped.linear_labels,
                last_synced_at: now_str.to_owned(),
                error_kind: None,
                error_count: 0,
            };
            repo.upsert_link(&link).map_err(|_| ())?;
            let _ = repo.clear_pending(EntityType::Issue, &issue.id);
            Ok(ActionApplied {
                wrote_raven: true,
                created: 1,
                ..Default::default()
            })
        }
        IssueAction::Update {
            issue,
            link,
            reopen,
        } => {
            let linked_proj = issue
                .project_id
                .as_deref()
                .and_then(|pid| live_projects.get(pid));
            let mapped = map_issue(issue, settings, linked_proj);
            let updated = update_raven_task(
                service,
                &link.raven_item_id,
                issue,
                &mapped,
                link,
                linked_proj,
                *reopen,
            )
            .map_err(|_| {
                record_item_failure(repo, EntityType::Issue, &issue.id, true, now_dt);
            })?;
            let next_link = LinkRow {
                entity_type: EntityType::Issue,
                linear_id: issue.id.clone(),
                raven_item_id: updated.id,
                state: LinkState::Active,
                linear_updated_at: Some(issue.updated_at.clone()),
                raven_updated_at: format_instant(updated.updated_at),
                base_hashes: "{}".to_owned(),
                synced_labels: mapped.linear_labels,
                last_synced_at: now_str.to_owned(),
                error_kind: None,
                error_count: 0,
            };
            repo.upsert_link(&next_link).map_err(|_| ())?;
            let _ = repo.clear_pending(EntityType::Issue, &issue.id);
            Ok(ActionApplied {
                wrote_raven: true,
                updated: 1,
                ..Default::default()
            })
        }
        IssueAction::Complete { issue, link } => {
            let linked_proj = issue
                .project_id
                .as_deref()
                .and_then(|pid| live_projects.get(pid));
            let mapped = map_issue(issue, settings, linked_proj);
            let completed = complete_raven_task(
                service,
                &link.raven_item_id,
                issue,
                &mapped,
                link,
                linked_proj,
            )
            .map_err(|_| {
                record_item_failure(repo, EntityType::Issue, &issue.id, true, now_dt);
            })?;
            let next_link = LinkRow {
                entity_type: EntityType::Issue,
                linear_id: issue.id.clone(),
                raven_item_id: completed.id,
                state: LinkState::Active,
                linear_updated_at: Some(issue.updated_at.clone()),
                raven_updated_at: format_instant(completed.updated_at),
                base_hashes: "{}".to_owned(),
                synced_labels: mapped.linear_labels,
                last_synced_at: now_str.to_owned(),
                error_kind: None,
                error_count: 0,
            };
            repo.upsert_link(&next_link).map_err(|_| ())?;
            let _ = repo.clear_pending(EntityType::Issue, &issue.id);
            Ok(ActionApplied {
                wrote_raven: true,
                completed: 1,
                ..Default::default()
            })
        }
        IssueAction::Archive {
            linear_id,
            raven_item_id,
            link,
            reason,
            next_link_state,
            linear_updated_at,
        } => {
            let archived = service
                .archive_as(raven_item_id, Actor::System, Some(reason))
                .map_err(|_| {
                    record_item_failure(repo, EntityType::Issue, linear_id, true, now_dt);
                })?;
            let next_link = LinkRow {
                entity_type: EntityType::Issue,
                linear_id: linear_id.clone(),
                raven_item_id: archived.id,
                state: *next_link_state,
                linear_updated_at: linear_updated_at
                    .clone()
                    .or_else(|| link.linear_updated_at.clone()),
                raven_updated_at: format_instant(archived.updated_at),
                base_hashes: link.base_hashes.clone(),
                synced_labels: link.synced_labels.clone(),
                last_synced_at: now_str.to_owned(),
                error_kind: None,
                error_count: 0,
            };
            repo.upsert_link(&next_link).map_err(|_| ())?;
            let _ = repo.clear_pending(EntityType::Issue, linear_id);
            Ok(ActionApplied {
                wrote_raven: true,
                archived: 1,
                ..Default::default()
            })
        }
        IssueAction::MarkOrphaned {
            link,
            linear_updated_at,
        } => {
            let mut next = link.clone();
            next.state = LinkState::Orphaned;
            if linear_updated_at.is_some() {
                next.linear_updated_at = linear_updated_at.clone();
            }
            next.last_synced_at = now_str.to_owned();
            next.error_kind = None;
            next.error_count = 0;
            repo.upsert_link(&next).map_err(|_| ())?;
            let _ = repo.clear_pending(EntityType::Issue, &link.linear_id);
            Ok(ActionApplied::default())
        }
        IssueAction::MarkOutOfScope {
            link,
            linear_updated_at,
        } => {
            let mut next = link.clone();
            next.state = LinkState::OutOfScope;
            if linear_updated_at.is_some() {
                next.linear_updated_at = linear_updated_at.clone();
            }
            next.last_synced_at = now_str.to_owned();
            next.error_kind = None;
            next.error_count = 0;
            repo.upsert_link(&next).map_err(|_| ())?;
            let _ = repo.clear_pending(EntityType::Issue, &link.linear_id);
            Ok(ActionApplied::default())
        }
    }
}

fn create_raven_task(
    service: &mut TodoService,
    issue: &LinearIssue,
    mapped: &super::mapping::MappedIssue,
) -> Result<TodoItem, todo_engine::application::error::TodoError> {
    let mut item = service.propose_task_with_reason(
        mapped.title.clone(),
        ProposeTask {
            area: None,
            project_id: mapped.project_id.clone(),
            routine_id: None,
            due: mapped.due.clone(),
            scheduled: None,
            priority: mapped.priority,
            actor: Actor::System,
            description: None,
            note: Some(mapped.note.clone()),
            tags: mapped.linear_labels.clone(),
            external_source: Some(ExternalSource {
                system: EXTERNAL_SYSTEM_ISSUE.to_owned(),
                id: issue.id.clone(),
            }),
        },
        Some(REASON_SYNC),
    )?;
    match mapped.status {
        TargetIssueStatus::Completed => {
            item = service.complete_as(&item.id, Actor::System, Some(REASON_SYNC))?;
        }
        TargetIssueStatus::Archived(reason) => {
            item = service.archive_as(&item.id, Actor::System, Some(reason))?;
        }
        TargetIssueStatus::Active => {}
    }
    Ok(item)
}

fn update_raven_task(
    service: &mut TodoService,
    raven_id: &str,
    issue: &LinearIssue,
    mapped: &super::mapping::MappedIssue,
    link: &LinkRow,
    linked_proj: Option<&LinkedProjectInfo>,
    reopen: bool,
) -> Result<TodoItem, todo_engine::application::error::TodoError> {
    let mut item = if reopen {
        service.reopen_as(raven_id, Actor::System, Some(REASON_SYNC))?
    } else {
        service.get(raven_id)?
    };
    if let Some(req) = build_task_update(&item, issue, mapped, link, linked_proj) {
        item = service.update_item_if_current_as(
            &item.id,
            req,
            Some(item.updated_at),
            Actor::System,
        )?;
    }
    Ok(item)
}

fn complete_raven_task(
    service: &mut TodoService,
    raven_id: &str,
    issue: &LinearIssue,
    mapped: &super::mapping::MappedIssue,
    link: &LinkRow,
    linked_proj: Option<&LinkedProjectInfo>,
) -> Result<TodoItem, todo_engine::application::error::TodoError> {
    let mut item = service.get(raven_id)?;
    if let Some(req) = build_task_update(&item, issue, mapped, link, linked_proj) {
        item = service.update_item_if_current_as(
            &item.id,
            req,
            Some(item.updated_at),
            Actor::System,
        )?;
    }
    service.complete_as(&item.id, Actor::System, Some(REASON_SYNC))
}

fn build_task_update(
    item: &TodoItem,
    issue: &LinearIssue,
    mapped: &super::mapping::MappedIssue,
    link: &LinkRow,
    linked_proj: Option<&LinkedProjectInfo>,
) -> Option<UpdateItem> {
    let mut req = UpdateItem::default();
    let mut changed = false;

    if item.title != mapped.title {
        req.title = Some(mapped.title.clone());
        changed = true;
    }
    if item.note.as_deref().unwrap_or("") != mapped.note {
        req.note = Some(mapped.note.clone());
        changed = true;
    }
    if item.due != mapped.due {
        req.due = Some(mapped.due.clone().unwrap_or_default());
        changed = true;
    }
    if item.priority != mapped.priority {
        match mapped.priority {
            Some(p) => req.priority = Some(p),
            None => req.clear_priority = true,
        }
        changed = true;
    }
    let desired_tags = merge_tags(&item.tags, &link.synced_labels, &mapped.linear_labels);
    let current_tags = normalize_labels(&item.tags);
    if current_tags != desired_tags {
        req.tags = Some(desired_tags);
        changed = true;
    }
    if let Some(target_pid) = &mapped.project_id {
        if item.project_id.as_deref() != Some(target_pid.as_str()) {
            req.project_id = Some(target_pid.clone());
            changed = true;
        }
    } else if issue.project_id.is_none() && item.project_id.is_some() {
        req.project_id = Some(String::new());
        changed = true;
    } else if let Some(proj) = linked_proj
        && item.project_id.is_some()
        && item.project_id.as_deref() != Some(proj.raven_item_id.as_str())
    {
        req.project_id = Some(String::new());
        changed = true;
    }

    if changed {
        req.reason = Some(REASON_SYNC.to_owned());
        Some(req)
    } else {
        None
    }
}
