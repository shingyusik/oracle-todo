//! Pure reconciliation planner for Linear -> Raven one-way sync.
//!
//! Shared by `GET /preview`, `POST /sync { dry_run: true }`, and real sync execution.

use std::collections::{HashMap, HashSet};

use todo_engine::domain::{ItemStatus, TodoItem, terminal_status};

use super::client::{LinearIssue, LinearProject};
use super::mapping::{
    BaseHashes, LinkedProjectInfo, MappedProject, REASON_OUT_OF_SCOPE, TargetIssueStatus,
    TargetProjectStatus, dod_matches_base, issue_in_scope, map_issue, map_project, merge_tags,
    normalize_labels, project_in_scope,
};
use super::storage::{EntityType, LinearSettings, LinkRow, LinkState, SyncCounts};

/// Minimum number of archives before the mass-archive guard can trip.
pub const MASS_ARCHIVE_MIN: u64 = 10;
/// Percentage of active links above which the mass-archive guard trips.
pub const MASS_ARCHIVE_PERCENT: u64 = 20;

#[derive(Debug, Clone)]
pub enum ProjectAction {
    Create {
        project: LinearProject,
        mapped: MappedProject,
    },
    Recreate {
        project: LinearProject,
        mapped: MappedProject,
    },
    Update {
        project: LinearProject,
        mapped: MappedProject,
        link: LinkRow,
        reopen: bool,
    },
    Complete {
        project: LinearProject,
        mapped: MappedProject,
        link: LinkRow,
    },
    Archive {
        linear_id: String,
        raven_item_id: String,
        link: LinkRow,
        reason: &'static str,
        next_link_state: LinkState,
        linear_updated_at: Option<String>,
    },
    MarkOrphaned {
        link: LinkRow,
        linear_updated_at: Option<String>,
    },
    MarkOutOfScope {
        link: LinkRow,
        linear_updated_at: Option<String>,
    },
}

impl ProjectAction {
    pub fn is_archive(&self) -> bool {
        matches!(self, Self::Archive { .. })
    }
}

#[derive(Debug, Clone)]
pub enum IssueAction {
    Create {
        issue: LinearIssue,
    },
    Recreate {
        issue: LinearIssue,
    },
    Update {
        issue: LinearIssue,
        link: LinkRow,
        reopen: bool,
    },
    Complete {
        issue: LinearIssue,
        link: LinkRow,
    },
    Archive {
        linear_id: String,
        raven_item_id: String,
        link: LinkRow,
        reason: &'static str,
        next_link_state: LinkState,
        linear_updated_at: Option<String>,
    },
    MarkOrphaned {
        link: LinkRow,
        linear_updated_at: Option<String>,
    },
    MarkOutOfScope {
        link: LinkRow,
        linear_updated_at: Option<String>,
    },
}

impl IssueAction {
    pub fn is_archive(&self) -> bool {
        matches!(self, Self::Archive { .. })
    }
}

#[derive(Debug, Clone)]
pub struct SyncPlan {
    pub project_actions: Vec<ProjectAction>,
    pub issue_actions: Vec<IssueAction>,
    pub counts: SyncCounts,
    pub guard_tripped: bool,
    pub first_sync: bool,
}

pub struct PlanInput<'a> {
    pub projects: &'a [LinearProject],
    pub issues: &'a [LinearIssue],
    pub existing_links: &'a [LinkRow],
    pub raven_items: &'a HashMap<String, TodoItem>,
    pub settings: &'a LinearSettings,
    pub viewer_id: Option<&'a str>,
    pub first_sync: bool,
    pub full_reconcile: bool,
    pub allow_mass_archive: bool,
}

pub fn mass_archive_threshold(active_links: u64) -> u64 {
    MASS_ARCHIVE_MIN.max((active_links.saturating_mul(MASS_ARCHIVE_PERCENT)).div_ceil(100))
}

pub fn plan_sync(input: PlanInput<'_>) -> SyncPlan {
    let mut project_links: HashMap<&str, &LinkRow> = HashMap::new();
    let mut issue_links: HashMap<&str, &LinkRow> = HashMap::new();
    let mut active_links = 0_u64;

    for link in input.existing_links {
        if link.state == LinkState::Active {
            active_links += 1;
        }
        match link.entity_type {
            EntityType::Project => {
                project_links.insert(link.linear_id.as_str(), link);
            }
            EntityType::Issue => {
                issue_links.insert(link.linear_id.as_str(), link);
            }
        }
    }

    let mut counts = SyncCounts::default();
    let mut project_actions = Vec::new();
    let mut seen_projects: HashSet<&str> = HashSet::new();
    // Tracks expected project info after project actions run (for issue diffing).
    let mut projected_projects: HashMap<String, LinkedProjectInfo> = HashMap::new();
    let mut newly_created_projects: HashSet<String> = HashSet::new();

    // Seed projected_projects with existing linked projects.
    for link in input.existing_links {
        if link.entity_type == EntityType::Project
            && let Some(item) = input.raven_items.get(&link.raven_item_id)
        {
            projected_projects.insert(
                link.linear_id.clone(),
                LinkedProjectInfo {
                    raven_item_id: item.id.clone(),
                    is_terminal: terminal_status(item.status),
                    title: item.title.clone(),
                },
            );
        }
    }

    // 1. Plan Projects first.
    for project in input.projects {
        if !seen_projects.insert(project.id.as_str()) {
            continue;
        }
        let in_scope = project_in_scope(project, input.settings);
        let mapped = map_project(project, input.settings);
        let existing = project_links.get(project.id.as_str()).copied();

        match existing {
            None => {
                if !in_scope {
                    continue;
                }
                if matches!(mapped.status, TargetProjectStatus::Archived(_)) {
                    continue;
                }
                if mapped.status.is_terminal()
                    && input.first_sync
                    && !input.settings.include_completed_on_first_sync
                {
                    continue;
                }
                counts.projects_create += 1;
                newly_created_projects.insert(project.id.clone());
                projected_projects.insert(
                    project.id.clone(),
                    LinkedProjectInfo {
                        raven_item_id: format!("__pending_project:{}", project.id),
                        is_terminal: mapped.status.is_terminal(),
                        title: mapped.title.clone(),
                    },
                );
                project_actions.push(ProjectAction::Create {
                    project: project.clone(),
                    mapped,
                });
            }
            Some(link) => {
                let raven_item = input.raven_items.get(&link.raven_item_id);
                if !in_scope {
                    if matches!(link.state, LinkState::Active | LinkState::Error) {
                        plan_out_of_scope_project(
                            link,
                            raven_item,
                            Some(project.updated_at.clone()),
                            &mut counts,
                            &mut project_actions,
                        );
                        if let Some(info) = projected_projects.get_mut(&project.id) {
                            info.is_terminal = true;
                        }
                    }
                    continue;
                }

                match raven_item {
                    None => {
                        // Purged by retention.
                        if mapped.status.is_terminal() {
                            if link.state != LinkState::Orphaned {
                                project_actions.push(ProjectAction::MarkOrphaned {
                                    link: link.clone(),
                                    linear_updated_at: Some(project.updated_at.clone()),
                                });
                            }
                        } else {
                            counts.projects_create += 1;
                            newly_created_projects.insert(project.id.clone());
                            projected_projects.insert(
                                project.id.clone(),
                                LinkedProjectInfo {
                                    raven_item_id: format!("__pending_project:{}", project.id),
                                    is_terminal: false,
                                    title: mapped.title.clone(),
                                },
                            );
                            project_actions.push(ProjectAction::Recreate {
                                project: project.clone(),
                                mapped,
                            });
                        }
                    }
                    Some(item) => match mapped.status {
                        TargetProjectStatus::Archived(reason) => {
                            if item.status != ItemStatus::Archived {
                                counts.projects_archive += 1;
                                project_actions.push(ProjectAction::Archive {
                                    linear_id: project.id.clone(),
                                    raven_item_id: item.id.clone(),
                                    link: link.clone(),
                                    reason,
                                    next_link_state: LinkState::Active,
                                    linear_updated_at: Some(project.updated_at.clone()),
                                });
                            }
                            if let Some(info) = projected_projects.get_mut(&project.id) {
                                info.is_terminal = true;
                            }
                        }
                        TargetProjectStatus::Completed => {
                            if !terminal_status(item.status) {
                                counts.projects_complete += 1;
                                project_actions.push(ProjectAction::Complete {
                                    project: project.clone(),
                                    mapped,
                                    link: link.clone(),
                                });
                            }
                            if let Some(info) = projected_projects.get_mut(&project.id) {
                                info.is_terminal = true;
                            }
                        }
                        TargetProjectStatus::Active | TargetProjectStatus::Paused => {
                            if item.status == ItemStatus::Archived {
                                counts.projects_create += 1;
                                newly_created_projects.insert(project.id.clone());
                                projected_projects.insert(
                                    project.id.clone(),
                                    LinkedProjectInfo {
                                        raven_item_id: format!("__pending_project:{}", project.id),
                                        is_terminal: false,
                                        title: mapped.title.clone(),
                                    },
                                );
                                project_actions.push(ProjectAction::Recreate {
                                    project: project.clone(),
                                    mapped,
                                });
                            } else if item.status == ItemStatus::Completed {
                                counts.projects_update += 1;
                                if let Some(info) = projected_projects.get_mut(&project.id) {
                                    info.is_terminal = false;
                                    info.title = mapped.title.clone();
                                }
                                project_actions.push(ProjectAction::Update {
                                    project: project.clone(),
                                    mapped,
                                    link: link.clone(),
                                    reopen: true,
                                });
                            } else if project_needs_update(item, &mapped, link) {
                                counts.projects_update += 1;
                                if let Some(info) = projected_projects.get_mut(&project.id) {
                                    info.title = mapped.title.clone();
                                }
                                project_actions.push(ProjectAction::Update {
                                    project: project.clone(),
                                    mapped,
                                    link: link.clone(),
                                    reopen: false,
                                });
                            }
                        }
                    },
                }
            }
        }
    }

    // Active project links missing from a full reconcile -> out of scope.
    if input.full_reconcile {
        for link in input.existing_links {
            if link.entity_type != EntityType::Project {
                continue;
            }
            if !matches!(link.state, LinkState::Active | LinkState::Error) {
                continue;
            }
            if seen_projects.contains(link.linear_id.as_str()) {
                continue;
            }
            let raven_item = input.raven_items.get(&link.raven_item_id);
            plan_out_of_scope_project(link, raven_item, None, &mut counts, &mut project_actions);
            if let Some(info) = projected_projects.get_mut(&link.linear_id) {
                info.is_terminal = true;
            }
        }
    }

    // 2. Plan Issues next.
    let mut issue_actions = Vec::new();
    let mut seen_issues: HashSet<&str> = HashSet::new();

    for issue in input.issues {
        if !seen_issues.insert(issue.id.as_str()) {
            continue;
        }
        let in_scope = issue_in_scope(issue, input.settings, input.viewer_id);
        let linked_proj = issue
            .project_id
            .as_deref()
            .and_then(|pid| projected_projects.get(pid));
        let mapped = map_issue(issue, input.settings, linked_proj);
        let existing = issue_links.get(issue.id.as_str()).copied();

        match existing {
            None => {
                if !in_scope {
                    continue;
                }
                if matches!(mapped.status, TargetIssueStatus::Archived(_)) {
                    continue;
                }
                if mapped.status.is_terminal()
                    && input.first_sync
                    && !input.settings.include_completed_on_first_sync
                {
                    continue;
                }
                counts.tasks_create += 1;
                issue_actions.push(IssueAction::Create {
                    issue: issue.clone(),
                });
            }
            Some(link) => {
                let raven_item = input.raven_items.get(&link.raven_item_id);
                if !in_scope {
                    if matches!(link.state, LinkState::Active | LinkState::Error) {
                        plan_out_of_scope_issue(
                            link,
                            raven_item,
                            Some(issue.updated_at.clone()),
                            &mut counts,
                            &mut issue_actions,
                        );
                    }
                    continue;
                }

                match raven_item {
                    None => {
                        if mapped.status.is_terminal() {
                            if link.state != LinkState::Orphaned {
                                issue_actions.push(IssueAction::MarkOrphaned {
                                    link: link.clone(),
                                    linear_updated_at: Some(issue.updated_at.clone()),
                                });
                            }
                        } else {
                            counts.tasks_create += 1;
                            issue_actions.push(IssueAction::Recreate {
                                issue: issue.clone(),
                            });
                        }
                    }
                    Some(item) => match mapped.status {
                        TargetIssueStatus::Archived(reason) => {
                            if item.status != ItemStatus::Archived {
                                counts.tasks_archive += 1;
                                issue_actions.push(IssueAction::Archive {
                                    linear_id: issue.id.clone(),
                                    raven_item_id: item.id.clone(),
                                    link: link.clone(),
                                    reason,
                                    next_link_state: LinkState::Active,
                                    linear_updated_at: Some(issue.updated_at.clone()),
                                });
                            }
                        }
                        TargetIssueStatus::Completed => {
                            if !terminal_status(item.status) {
                                counts.tasks_complete += 1;
                                issue_actions.push(IssueAction::Complete {
                                    issue: issue.clone(),
                                    link: link.clone(),
                                });
                            }
                        }
                        TargetIssueStatus::Active => {
                            if item.status == ItemStatus::Archived {
                                counts.tasks_create += 1;
                                issue_actions.push(IssueAction::Recreate {
                                    issue: issue.clone(),
                                });
                            } else if item.status == ItemStatus::Completed {
                                counts.tasks_update += 1;
                                issue_actions.push(IssueAction::Update {
                                    issue: issue.clone(),
                                    link: link.clone(),
                                    reopen: true,
                                });
                            } else {
                                let project_will_relink = issue
                                    .project_id
                                    .as_deref()
                                    .is_some_and(|pid| newly_created_projects.contains(pid));
                                if project_will_relink
                                    || issue_needs_update(item, issue, &mapped, link, linked_proj)
                                {
                                    counts.tasks_update += 1;
                                    issue_actions.push(IssueAction::Update {
                                        issue: issue.clone(),
                                        link: link.clone(),
                                        reopen: false,
                                    });
                                }
                            }
                        }
                    },
                }
            }
        }
    }

    // Active issue links missing from a full reconcile -> out of scope.
    if input.full_reconcile {
        for link in input.existing_links {
            if link.entity_type != EntityType::Issue {
                continue;
            }
            if !matches!(link.state, LinkState::Active | LinkState::Error) {
                continue;
            }
            if seen_issues.contains(link.linear_id.as_str()) {
                continue;
            }
            let raven_item = input.raven_items.get(&link.raven_item_id);
            plan_out_of_scope_issue(link, raven_item, None, &mut counts, &mut issue_actions);
        }
    }

    let threshold = mass_archive_threshold(active_links);
    let guard_tripped = counts.total_archives() > threshold && !input.allow_mass_archive;

    SyncPlan {
        project_actions,
        issue_actions,
        counts,
        guard_tripped,
        first_sync: input.first_sync,
    }
}

fn plan_out_of_scope_project(
    link: &LinkRow,
    raven_item: Option<&TodoItem>,
    linear_updated_at: Option<String>,
    counts: &mut SyncCounts,
    actions: &mut Vec<ProjectAction>,
) {
    match raven_item {
        None => {
            actions.push(ProjectAction::MarkOrphaned {
                link: link.clone(),
                linear_updated_at,
            });
        }
        Some(item) if item.status == ItemStatus::Archived => {
            actions.push(ProjectAction::MarkOutOfScope {
                link: link.clone(),
                linear_updated_at,
            });
        }
        Some(item) => {
            counts.projects_archive += 1;
            actions.push(ProjectAction::Archive {
                linear_id: link.linear_id.clone(),
                raven_item_id: item.id.clone(),
                link: link.clone(),
                reason: REASON_OUT_OF_SCOPE,
                next_link_state: LinkState::OutOfScope,
                linear_updated_at,
            });
        }
    }
}

fn plan_out_of_scope_issue(
    link: &LinkRow,
    raven_item: Option<&TodoItem>,
    linear_updated_at: Option<String>,
    counts: &mut SyncCounts,
    actions: &mut Vec<IssueAction>,
) {
    match raven_item {
        None => {
            actions.push(IssueAction::MarkOrphaned {
                link: link.clone(),
                linear_updated_at,
            });
        }
        Some(item) if item.status == ItemStatus::Archived => {
            actions.push(IssueAction::MarkOutOfScope {
                link: link.clone(),
                linear_updated_at,
            });
        }
        Some(item) => {
            counts.tasks_archive += 1;
            actions.push(IssueAction::Archive {
                linear_id: link.linear_id.clone(),
                raven_item_id: item.id.clone(),
                link: link.clone(),
                reason: REASON_OUT_OF_SCOPE,
                next_link_state: LinkState::OutOfScope,
                linear_updated_at,
            });
        }
    }
}

pub fn project_needs_update(item: &TodoItem, mapped: &MappedProject, link: &LinkRow) -> bool {
    if item.title != mapped.title {
        return true;
    }
    if item.due != mapped.due {
        return true;
    }
    if item.note.as_deref().unwrap_or("") != mapped.note {
        return true;
    }
    let base = BaseHashes::parse(&link.base_hashes);
    if dod_matches_base(item.definition_of_done.as_deref(), &base)
        && item.definition_of_done.as_deref() != Some(mapped.definition_of_done.as_str())
    {
        return true;
    }
    match mapped.status {
        TargetProjectStatus::Paused => item.status != ItemStatus::Paused,
        TargetProjectStatus::Active => item.status == ItemStatus::Paused,
        _ => false,
    }
}

pub fn issue_needs_update(
    item: &TodoItem,
    issue: &LinearIssue,
    mapped: &super::mapping::MappedIssue,
    link: &LinkRow,
    linked_proj: Option<&LinkedProjectInfo>,
) -> bool {
    if item.title != mapped.title {
        return true;
    }
    if item.note.as_deref().unwrap_or("") != mapped.note {
        return true;
    }
    if item.due != mapped.due {
        return true;
    }
    if item.priority != mapped.priority {
        return true;
    }
    let desired_tags = merge_tags(&item.tags, &link.synced_labels, &mapped.linear_labels);
    let current_tags = normalize_labels(&item.tags);
    if current_tags != desired_tags {
        return true;
    }
    // Project link diff:
    if let Some(target_pid) = &mapped.project_id {
        if item.project_id.as_deref() != Some(target_pid.as_str()) {
            return true;
        }
    } else if issue.project_id.is_none() && item.project_id.is_some() {
        return true;
    } else if let Some(proj) = linked_proj {
        // Project is terminal: keep existing link if it already points there, else clear.
        if item.project_id.is_some()
            && item.project_id.as_deref() != Some(proj.raven_item_id.as_str())
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use time::OffsetDateTime;
    use todo_engine::domain::Actor;

    use super::*;
    use crate::linear::client::LinearWorkflowState;

    fn make_issue(id: &str, assignee: Option<&str>) -> LinearIssue {
        LinearIssue {
            id: id.into(),
            identifier: format!("ENG-{id}"),
            title: format!("Issue {id}"),
            description: None,
            url: format!("https://linear.app/acme/issue/ENG-{id}"),
            priority: 0,
            due_date: None,
            state: Some(LinearWorkflowState {
                id: "ws-1".into(),
                name: "In Progress".into(),
                kind: "started".into(),
            }),
            project_id: None,
            team_id: Some("team-1".into()),
            assignee_id: assignee.map(str::to_owned),
            labels: vec![],
            updated_at: "2026-12-09T00:00:00Z".into(),
            archived_at: None,
            trashed: false,
        }
    }

    #[test]
    fn mass_archive_guard_threshold_and_override() {
        assert_eq!(mass_archive_threshold(0), 10);
        assert_eq!(mass_archive_threshold(40), 10);
        assert_eq!(mass_archive_threshold(50), 10);
        assert_eq!(mass_archive_threshold(51), 11);
        assert_eq!(mass_archive_threshold(100), 20);

        let now = OffsetDateTime::now_utc();
        let settings = LinearSettings {
            team_ids: vec!["team-1".into()],
            ..Default::default()
        };
        let mut links = Vec::new();
        let mut raven_items = HashMap::new();
        for idx in 0..11 {
            let lid = format!("iss-{idx}");
            let rid = format!("task_{idx}");
            links.push(LinkRow {
                entity_type: EntityType::Issue,
                linear_id: lid,
                raven_item_id: rid.clone(),
                state: LinkState::Active,
                linear_updated_at: Some("2026-12-09T00:00:00Z".into()),
                raven_updated_at: "2026-12-09T00:00:00Z".into(),
                base_hashes: "{}".into(),
                synced_labels: vec![],
                last_synced_at: "2026-12-09T00:00:00Z".into(),
                error_kind: None,
                error_count: 0,
            });
            raven_items.insert(
                rid.clone(),
                TodoItem::new_task(rid, format!("Task {idx}"), Actor::System, now),
            );
        }

        // Full reconcile returns 0 issues -> all 11 active links would be archived (> 10).
        let plan = plan_sync(PlanInput {
            projects: &[],
            issues: &[],
            existing_links: &links,
            raven_items: &raven_items,
            settings: &settings,
            viewer_id: Some("u1"),
            first_sync: false,
            full_reconcile: true,
            allow_mass_archive: false,
        });
        assert!(plan.guard_tripped);
        assert_eq!(plan.counts.tasks_archive, 11);

        let plan_override = plan_sync(PlanInput {
            projects: &[],
            issues: &[],
            existing_links: &links,
            raven_items: &raven_items,
            settings: &settings,
            viewer_id: Some("u1"),
            first_sync: false,
            full_reconcile: true,
            allow_mass_archive: true,
        });
        assert!(!plan_override.guard_tripped);
        assert_eq!(plan_override.counts.tasks_archive, 11);
    }

    #[test]
    fn first_sync_skips_completed_unless_enabled() {
        let mut settings = LinearSettings {
            team_ids: vec!["team-1".into()],
            ..Default::default()
        };
        let mut issue = make_issue("1", Some("u1"));
        issue.state.as_mut().unwrap().kind = "completed".into();

        let plan = plan_sync(PlanInput {
            projects: &[],
            issues: &[issue.clone()],
            existing_links: &[],
            raven_items: &HashMap::new(),
            settings: &settings,
            viewer_id: Some("u1"),
            first_sync: true,
            full_reconcile: true,
            allow_mass_archive: false,
        });
        assert_eq!(plan.counts.tasks_create, 0);

        settings.include_completed_on_first_sync = true;
        let plan2 = plan_sync(PlanInput {
            projects: &[],
            issues: &[issue],
            existing_links: &[],
            raven_items: &HashMap::new(),
            settings: &settings,
            viewer_id: Some("u1"),
            first_sync: true,
            full_reconcile: true,
            allow_mass_archive: false,
        });
        assert_eq!(plan2.counts.tasks_create, 1);
    }
}
