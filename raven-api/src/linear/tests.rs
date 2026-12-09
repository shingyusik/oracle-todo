use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use todo_engine::application::service::{CreateArea, TodoService, UpdateItem};
use todo_engine::domain::{ItemStatus, ItemType};
use todo_engine::infrastructure::sqlite::{SqliteTodoRepository, connect, init_schema};

use super::client::{
    IssueQuery, LinearApi, LinearApiError, LinearFuture, LinearIssue, LinearLabel, LinearProject,
    LinearProjectStatus, LinearTeam, LinearViewer, LinearWorkflowState, ProjectQuery,
};
use super::oauth::{AccessToken, LinearOAuthApi, OAuthClientConfig, TokenResponse};
use super::runtime::{Linear, SyncOptions, Trigger};
use super::secret::Secret;
use super::storage::{
    self, AssigneeFilter, ConnectionState, EntityType, LinearSettingsUpdate, LinkState, SyncDb,
    TitleFormat,
};

#[derive(Default)]
struct FakeLinearState {
    viewer: Option<LinearViewer>,
    teams: Vec<LinearTeam>,
    projects: Vec<LinearProject>,
    issues: Vec<LinearIssue>,
    fail_first_call_401: bool,
    calls: usize,
    refresh_calls: usize,
    next_refresh_token: Option<String>,
    fail_refresh_invalid_grant: bool,
    revoked_tokens: Vec<String>,
}

#[derive(Clone, Default)]
struct FakeLinear {
    state: Arc<Mutex<FakeLinearState>>,
}

impl FakeLinear {
    fn with_defaults() -> Self {
        let mut s = FakeLinearState {
            viewer: Some(LinearViewer {
                id: "viewer-1".into(),
                name: "Alice".into(),
                display_name: Some("Alice Dev".into()),
                email_redacted: Some("a***@acme.dev".into()),
                organization_name: Some("Acme".into()),
                organization_url_key: Some("acme".into()),
            }),
            teams: vec![LinearTeam {
                id: "team-1".into(),
                key: "ENG".into(),
                name: "Engineering".into(),
            }],
            next_refresh_token: Some("rt_rotated_1".into()),
            ..Default::default()
        };
        s.projects
            .push(make_project("proj-1", "Q4 Launch", "started"));
        s.issues.push(make_issue(
            "iss-1",
            "ENG-1",
            "Ship sync",
            Some("proj-1"),
            Some("viewer-1"),
        ));
        Self {
            state: Arc::new(Mutex::new(s)),
        }
    }
}

fn make_project(id: &str, name: &str, status_kind: &str) -> LinearProject {
    LinearProject {
        id: id.into(),
        name: name.into(),
        summary: Some(format!("Done for {name}")),
        description: Some(format!("Desc for {name}")),
        url: format!("https://linear.app/acme/project/{id}"),
        target_date: Some("2026-12-31".into()),
        status: Some(LinearProjectStatus {
            id: format!("ps-{status_kind}"),
            name: status_kind.to_owned(),
            kind: status_kind.to_owned(),
        }),
        state: Some(status_kind.to_owned()),
        updated_at: "2026-12-09T01:00:00Z".into(),
        archived_at: None,
        trashed: false,
        team_ids: vec!["team-1".into()],
    }
}

fn make_issue(
    id: &str,
    identifier: &str,
    title: &str,
    project_id: Option<&str>,
    assignee_id: Option<&str>,
) -> LinearIssue {
    LinearIssue {
        id: id.into(),
        identifier: identifier.into(),
        title: title.into(),
        description: Some(format!("Details for {identifier}")),
        url: format!("https://linear.app/acme/issue/{identifier}"),
        priority: 2,
        due_date: Some("2026-12-20".into()),
        state: Some(LinearWorkflowState {
            id: "ws-started".into(),
            name: "In Progress".into(),
            kind: "started".into(),
        }),
        project_id: project_id.map(str::to_owned),
        team_id: Some("team-1".into()),
        assignee_id: assignee_id.map(str::to_owned),
        labels: vec![LinearLabel {
            id: "lbl-1".into(),
            name: "Backend".into(),
        }],
        updated_at: "2026-12-09T01:00:00Z".into(),
        archived_at: None,
        trashed: false,
    }
}

impl LinearApi for FakeLinear {
    fn fetch_viewer<'a>(&'a self, _token: &'a AccessToken) -> LinearFuture<'a, LinearViewer> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let mut s = state.lock().unwrap();
            s.calls += 1;
            if s.fail_first_call_401 {
                s.fail_first_call_401 = false;
                return Err(LinearApiError::Unauthorized);
            }
            s.viewer.clone().ok_or(LinearApiError::InvalidResponse)
        })
    }

    fn list_teams<'a>(&'a self, _token: &'a AccessToken) -> LinearFuture<'a, Vec<LinearTeam>> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let mut s = state.lock().unwrap();
            s.calls += 1;
            if s.fail_first_call_401 {
                s.fail_first_call_401 = false;
                return Err(LinearApiError::Unauthorized);
            }
            Ok(s.teams.clone())
        })
    }

    fn list_projects<'a>(
        &'a self,
        _token: &'a AccessToken,
        filter: ProjectQuery,
    ) -> LinearFuture<'a, Vec<LinearProject>> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let mut s = state.lock().unwrap();
            s.calls += 1;
            if s.fail_first_call_401 {
                s.fail_first_call_401 = false;
                return Err(LinearApiError::Unauthorized);
            }
            let out = s
                .projects
                .iter()
                .filter(|p| {
                    if !filter.ids.is_empty() {
                        return filter.ids.contains(&p.id);
                    }
                    if !filter.team_ids.is_empty()
                        && !p.team_ids.iter().any(|t| filter.team_ids.contains(t))
                    {
                        return false;
                    }
                    true
                })
                .cloned()
                .collect();
            Ok(out)
        })
    }

    fn list_issues<'a>(
        &'a self,
        _token: &'a AccessToken,
        filter: IssueQuery,
    ) -> LinearFuture<'a, Vec<LinearIssue>> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let mut s = state.lock().unwrap();
            s.calls += 1;
            if s.fail_first_call_401 {
                s.fail_first_call_401 = false;
                return Err(LinearApiError::Unauthorized);
            }
            let out = s
                .issues
                .iter()
                .filter(|i| {
                    if !filter.ids.is_empty() {
                        return filter.ids.contains(&i.id);
                    }
                    if !filter.team_ids.is_empty()
                        && !i
                            .team_id
                            .as_deref()
                            .is_some_and(|t| filter.team_ids.iter().any(|ft| ft == t))
                    {
                        return false;
                    }
                    if let Some(assignee) = &filter.assignee_id
                        && i.assignee_id.as_deref() != Some(assignee.as_str())
                    {
                        return false;
                    }
                    if !filter.project_ids.is_empty()
                        && !i
                            .project_id
                            .as_deref()
                            .is_some_and(|p| filter.project_ids.iter().any(|fp| fp == p))
                    {
                        return false;
                    }
                    true
                })
                .cloned()
                .collect();
            Ok(out)
        })
    }
}

impl LinearOAuthApi for FakeLinear {
    fn exchange_code<'a>(
        &'a self,
        _config: &'a OAuthClientConfig,
        _code: &'a Secret,
        _code_verifier: &'a Secret,
        _redirect_uri: &'a str,
    ) -> LinearFuture<'a, TokenResponse> {
        Box::pin(async move {
            Ok(TokenResponse {
                access_token: AccessToken::new(Secret::new("at_initial")),
                refresh_token: Some(Secret::new("rt_initial")),
                expires_in: Duration::from_secs(3600),
                scope: vec!["read".into()],
            })
        })
    }

    fn refresh_token<'a>(
        &'a self,
        _config: &'a OAuthClientConfig,
        _refresh_token: &'a Secret,
    ) -> LinearFuture<'a, TokenResponse> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let mut s = state.lock().unwrap();
            s.refresh_calls += 1;
            if s.fail_refresh_invalid_grant {
                return Err(LinearApiError::InvalidGrant);
            }
            let rotated = s
                .next_refresh_token
                .clone()
                .unwrap_or_else(|| format!("rt_rotated_{}", s.refresh_calls));
            Ok(TokenResponse {
                access_token: AccessToken::new(Secret::new(format!("at_{}", s.refresh_calls))),
                refresh_token: Some(Secret::new(rotated)),
                expires_in: Duration::from_secs(3600),
                scope: vec!["read".into()],
            })
        })
    }

    fn revoke_token<'a>(
        &'a self,
        _config: &'a OAuthClientConfig,
        token: &'a Secret,
    ) -> LinearFuture<'a, ()> {
        let state = Arc::clone(&self.state);
        let tok = token.expose().to_owned();
        Box::pin(async move {
            state.lock().unwrap().revoked_tokens.push(tok);
            Ok(())
        })
    }
}

fn setup(fake: FakeLinear) -> (TempDir, Linear, std::path::PathBuf) {
    let dir = TempDir::new().unwrap();
    let todo_db = dir.path().join("todo.sqlite");
    // Initialize todo.sqlite so TodoService works immediately.
    let conn = connect(todo_db.to_str().unwrap()).unwrap();
    init_schema(&conn).unwrap();
    drop(conn);
    let fixed_now = OffsetDateTime::parse("2026-12-09T10:00:00Z", &Rfc3339).unwrap();
    let linear = Linear::builder(dir.path(), &todo_db)
        .api(Arc::new(fake.clone()))
        .oauth(Arc::new(fake))
        .clock(Arc::new(move || fixed_now))
        .monotonic(Arc::new(Instant::now))
        .sleeper(Arc::new(|_| Box::pin(async {})))
        .env_disabled(false)
        .build()
        .unwrap();
    linear.set_oauth_client("cid-test", None).unwrap();
    (dir, linear, todo_db)
}

fn open_todo(path: &std::path::Path) -> TodoService {
    TodoService::persistent(SqliteTodoRepository::new(
        connect(path.to_str().unwrap()).unwrap(),
    ))
}

async fn connect_and_select_team(linear: &Linear) {
    let start = linear
        .begin_connect("http://127.0.0.1:3001/__raven/linear/callback")
        .unwrap();
    let url = reqwest::Url::parse(&start.authorization_url).unwrap();
    let state = url
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .unwrap();
    linear
        .complete_connect(&Secret::new(state), &Secret::new("auth-code-1"))
        .await
        .unwrap();
    linear
        .update_settings(LinearSettingsUpdate {
            enabled: Some(true),
            team_ids: Some(vec!["team-1".into()]),
            ..Default::default()
        })
        .unwrap();
}

#[tokio::test]
async fn full_sync_lifecycle_preserves_raven_fields_and_handles_reopen() {
    let fake = FakeLinear::with_defaults();
    let (_dir, linear, todo_db) = setup(fake.clone());
    connect_and_select_team(&linear).await;

    // Preview before first sync.
    let preview = linear.preview().await.unwrap();
    assert!(preview.first_sync);
    assert!(!preview.guard_tripped);
    assert_eq!(preview.projects_create, 1);
    assert_eq!(preview.tasks_create, 1);

    // First sync creates Project first, then Task linked to Project.
    let report = linear
        .sync(Trigger::Api, SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(report.outcome, "ok");
    assert_eq!(report.projects_create, 1);
    assert_eq!(report.tasks_create, 1);

    let db = SyncDb::open_existing(linear.paths()).unwrap().unwrap();
    let proj_link = db
        .repo()
        .link_by_linear(EntityType::Project, "proj-1")
        .unwrap()
        .unwrap();
    let issue_link = db
        .repo()
        .link_by_linear(EntityType::Issue, "iss-1")
        .unwrap()
        .unwrap();

    let mut todo = open_todo(&todo_db);
    let raven_proj = todo.get(&proj_link.raven_item_id).unwrap();
    assert_eq!(raven_proj.item_type, ItemType::Project);
    assert_eq!(raven_proj.title, "Q4 Launch");
    assert_eq!(
        raven_proj.definition_of_done.as_deref(),
        Some("Done for Q4 Launch")
    );
    assert_eq!(
        raven_proj.external_source().unwrap().system,
        "linear_project"
    );

    let raven_task = todo.get(&issue_link.raven_item_id).unwrap();
    assert_eq!(raven_task.item_type, ItemType::Task);
    assert_eq!(raven_task.title, "[ENG-1] Ship sync");
    assert_eq!(
        raven_task.project_id.as_deref(),
        Some(raven_proj.id.as_str())
    );
    assert_eq!(raven_task.priority, Some(3));
    assert_eq!(raven_task.tags, vec!["backend"]);
    assert_eq!(raven_task.external_source().unwrap().system, "linear_issue");

    // User customizes Raven-only fields: area_id, scheduled, user tag, and project DoD.
    let area = todo
        .create_area(CreateArea {
            title: "Work".into(),
            ..Default::default()
        })
        .unwrap();
    todo.update_item(
        &raven_proj.id,
        UpdateItem {
            definition_of_done: Some("My custom DoD".into()),
            area: Some(area.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    todo.update_item(
        &raven_task.id,
        UpdateItem {
            area: Some(area.id.clone()),
            scheduled: Some("2026-12-10".into()),
            tags: Some(vec!["backend".into(), "user-tag".into()]),
            ..Default::default()
        },
    )
    .unwrap();

    // Update both in Linear: change project summary & title, change issue title & labels.
    {
        let mut s = fake.state.lock().unwrap();
        s.projects[0].name = "Q4 Launch v2".into();
        s.projects[0].summary = Some("Linear changed summary".into());
        s.issues[0].title = "Ship sync cleanly".into();
        s.issues[0].labels = vec![LinearLabel {
            id: "lbl-2".into(),
            name: "Priority".into(),
        }];
    }

    let report2 = linear
        .sync(Trigger::Api, SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(report2.outcome, "ok");
    assert_eq!(report2.projects_update, 1);
    assert_eq!(report2.tasks_update, 1);

    let updated_proj = todo.get(&raven_proj.id).unwrap();
    assert_eq!(updated_proj.title, "Q4 Launch v2");
    // User-customized DoD and area_id preserved!
    assert_eq!(
        updated_proj.definition_of_done.as_deref(),
        Some("My custom DoD")
    );
    assert_eq!(updated_proj.area_id.as_deref(), Some(area.id.as_str()));

    let updated_task = todo.get(&raven_task.id).unwrap();
    assert_eq!(updated_task.title, "[ENG-1] Ship sync cleanly");
    // Raven-only fields preserved; user-tag preserved; old "backend" removed, "priority" added!
    assert_eq!(updated_task.area_id.as_deref(), Some(area.id.as_str()));
    assert_eq!(updated_task.scheduled.as_deref(), Some("2026-12-10"));
    assert_eq!(updated_task.tags, vec!["priority", "user-tag"]);

    // Complete both in Linear -> completed in Raven.
    {
        let mut s = fake.state.lock().unwrap();
        s.projects[0].status.as_mut().unwrap().kind = "completed".into();
        s.issues[0].state.as_mut().unwrap().kind = "completed".into();
    }
    let report3 = linear
        .sync(Trigger::Api, SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(report3.projects_complete, 1);
    assert_eq!(report3.tasks_complete, 1);
    assert_eq!(
        todo.get(&raven_proj.id).unwrap().status,
        ItemStatus::Completed
    );
    assert_eq!(
        todo.get(&raven_task.id).unwrap().status,
        ItemStatus::Completed
    );

    // Reopen both in Linear -> reopened in Raven (including Project via Actor::System!).
    {
        let mut s = fake.state.lock().unwrap();
        s.projects[0].status.as_mut().unwrap().kind = "started".into();
        s.issues[0].state.as_mut().unwrap().kind = "started".into();
    }
    let report4 = linear
        .sync(Trigger::Api, SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(report4.projects_update, 1);
    assert_eq!(report4.tasks_update, 1);
    assert_eq!(todo.get(&raven_proj.id).unwrap().status, ItemStatus::Active);
    assert_eq!(todo.get(&raven_task.id).unwrap().status, ItemStatus::Active);
}

#[tokio::test]
async fn out_of_scope_archive_and_mass_archive_guard_and_override() {
    let fake = FakeLinear::with_defaults();
    {
        let mut s = fake.state.lock().unwrap();
        s.projects.clear();
        s.issues.clear();
        for idx in 0..12 {
            s.issues.push(make_issue(
                &format!("iss-{idx}"),
                &format!("ENG-{idx}"),
                &format!("Task {idx}"),
                None,
                Some("viewer-1"),
            ));
        }
    }
    let (_dir, linear, todo_db) = setup(fake.clone());
    connect_and_select_team(&linear).await;

    let initial = linear
        .sync(Trigger::Api, SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(initial.tasks_create, 12);

    // Unassign all 12 issues -> all 12 become out-of-scope (> 10 threshold!).
    {
        let mut s = fake.state.lock().unwrap();
        for issue in &mut s.issues {
            issue.assignee_id = Some("other-user".into());
        }
    }

    let guarded = linear
        .sync(Trigger::Api, SyncOptions::default())
        .await
        .unwrap();
    assert!(guarded.guard_tripped);
    assert_eq!(guarded.outcome, "guard_tripped");
    assert_eq!(guarded.tasks_archive, 12);

    // Verify ZERO Raven tasks were actually archived when guard tripped.
    let db = SyncDb::open_existing(linear.paths()).unwrap().unwrap();
    let mut todo = open_todo(&todo_db);
    for link in db.repo().links(Some(EntityType::Issue)).unwrap() {
        assert_eq!(link.state, LinkState::Active);
        assert_eq!(
            todo.get(&link.raven_item_id).unwrap().status,
            ItemStatus::Active
        );
    }

    // Override with allow_mass_archive = true -> all 12 archived with out_of_scope.
    let applied = linear
        .sync(
            Trigger::Api,
            SyncOptions {
                dry_run: false,
                allow_mass_archive: true,
            },
        )
        .await
        .unwrap();
    assert!(!applied.guard_tripped);
    assert_eq!(applied.outcome, "ok");
    assert_eq!(applied.tasks_archive, 12);

    for link in db.repo().links(Some(EntityType::Issue)).unwrap() {
        assert_eq!(link.state, LinkState::OutOfScope);
        assert_eq!(
            todo.get(&link.raven_item_id).unwrap().status,
            ItemStatus::Archived
        );
    }
}

#[tokio::test]
async fn retention_purge_orphans_terminal_items_and_recreates_reopened() {
    let fake = FakeLinear::with_defaults();
    let (_dir, linear, todo_db) = setup(fake.clone());
    connect_and_select_team(&linear).await;
    linear
        .sync(Trigger::Api, SyncOptions::default())
        .await
        .unwrap();

    // Mark issue completed in Linear and sync.
    {
        let mut s = fake.state.lock().unwrap();
        s.issues[0].state.as_mut().unwrap().kind = "completed".into();
    }
    linear
        .sync(Trigger::Api, SyncOptions::default())
        .await
        .unwrap();

    let db = SyncDb::open_existing(linear.paths()).unwrap().unwrap();
    let old_link = db
        .repo()
        .link_by_linear(EntityType::Issue, "iss-1")
        .unwrap()
        .unwrap();

    // Simulate retention purge deleting the Raven item row directly from todo.sqlite.
    {
        let conn = connect(todo_db.to_str().unwrap()).unwrap();
        conn.execute("DELETE FROM items WHERE id = ?1", [&old_link.raven_item_id])
            .unwrap();
    }

    // Sync while still completed in Linear -> link marked Orphaned, NOT recreated!
    let report = linear
        .sync(Trigger::Api, SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(report.tasks_create, 0);
    let orphaned = db
        .repo()
        .link_by_linear(EntityType::Issue, "iss-1")
        .unwrap()
        .unwrap();
    assert_eq!(orphaned.state, LinkState::Orphaned);

    // Reopen in Linear -> recreated in Raven and re-linked as Active!
    {
        let mut s = fake.state.lock().unwrap();
        s.issues[0].state.as_mut().unwrap().kind = "started".into();
    }
    let reopened = linear
        .sync(Trigger::Api, SyncOptions::default())
        .await
        .unwrap();
    assert_eq!(reopened.tasks_create, 1);
    let relinked = db
        .repo()
        .link_by_linear(EntityType::Issue, "iss-1")
        .unwrap()
        .unwrap();
    assert_eq!(relinked.state, LinkState::Active);
    assert_ne!(relinked.raven_item_id, old_link.raven_item_id);
}

#[tokio::test]
async fn token_refresh_rotates_on_disk_retries_401_and_handles_invalid_grant() {
    let fake = FakeLinear::with_defaults();
    let (_dir, linear, _todo_db) = setup(fake.clone());
    connect_and_select_team(&linear).await;

    // Force a 401 on the first API call -> triggers refresh + rotation + retry.
    {
        let mut s = fake.state.lock().unwrap();
        s.fail_first_call_401 = true;
        s.next_refresh_token = Some("rt_rotated_after_401".into());
    }
    let teams = linear.list_teams().await.unwrap();
    assert_eq!(teams.len(), 1);
    assert_eq!(fake.state.lock().unwrap().refresh_calls, 1);
    let stored = storage::load_token(linear.paths()).unwrap().unwrap();
    assert_eq!(stored.refresh_token.expose(), "rt_rotated_after_401");

    // Invalidate access token and make refresh return InvalidGrant -> ReauthRequired.
    linear.invalidate_access().await;
    fake.state.lock().unwrap().fail_refresh_invalid_grant = true;
    let err = linear.list_teams().await.unwrap_err();
    assert_eq!(err, super::runtime::LinearError::ReauthRequired);
    let status = linear.status().unwrap();
    assert_eq!(status.connection, "reauth_required");
}

#[tokio::test]
async fn title_format_wire_serialization_matches_frontend() {
    let fake = FakeLinear::with_defaults();
    let (_dir, linear, _todo_db) = setup(fake);
    let status = linear
        .update_settings(LinearSettingsUpdate {
            title_format: Some(TitleFormat::Plain),
            assignee_filter: Some(AssigneeFilter::All),
            ..Default::default()
        })
        .unwrap();
    let json = serde_json::to_value(&status).unwrap();
    assert_eq!(json["settings"]["title_format"], "title_only");
    assert_eq!(json["settings"]["assignee_filter"], "all");
    assert_eq!(json["connection"], "disconnected");
}

#[tokio::test]
async fn scheduler_respects_gates_and_disconnect_forgets_links() {
    let fake = FakeLinear::with_defaults();
    let (_dir, linear, _todo_db) = setup(fake.clone());
    connect_and_select_team(&linear).await;

    // Before first sync completes, scheduled_check is skipped.
    assert!(linear.scheduled_check().await.is_none());

    // After first manual sync, scheduled_check runs!
    linear
        .sync(Trigger::Api, SyncOptions::default())
        .await
        .unwrap();
    let sched = linear.scheduled_check().await.unwrap();
    assert_eq!(sched.outcome, "nothing_to_do");

    // Disconnect with forget_links removes token, revokes, and deletes sync.sqlite.
    let status = linear.disconnect(true).await.unwrap();
    assert_eq!(status.connection, "disconnected");
    assert!(status.account.is_none());
    assert_eq!(status.links.projects, 0);
    assert_eq!(status.links.tasks, 0);
    assert!(storage::load_token(linear.paths()).unwrap().is_none());
    assert!(SyncDb::open_existing(linear.paths()).unwrap().is_none());
    assert_eq!(fake.state.lock().unwrap().revoked_tokens.len(), 1);
    assert_eq!(
        storage::load_state(linear.paths())
            .unwrap()
            .connection_state,
        ConnectionState::Disconnected
    );
}
