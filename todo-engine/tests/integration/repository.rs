use time::{OffsetDateTime, macros::datetime};
use todo_engine::application::error::TodoError;
use todo_engine::application::ports::{EventRepository, ListFilter, TodoRepository, TodoStore};
use todo_engine::application::service::TodoService;
use todo_engine::domain::{Actor, ItemStatus, ItemType, TodoEvent, TodoItem};
use todo_engine::infrastructure::sqlite::SqliteTodoRepository;
use todo_engine::infrastructure::sqlite::{connect, init_schema, user_version};

#[test]
fn bounded_list_pages_filter_before_limit_and_preserve_literal_search() {
    use todo_engine::application::ports::{ItemPageQuery, ItemPageScope};
    let conn = connect(":memory:").unwrap();
    init_schema(&conn).unwrap();
    let mut repo = SqliteTodoRepository::new(conn);
    for (id, title) in [
        ("01", "noise"),
        ("02", "A_%"),
        ("03", "a_%"),
        ("04", "A_% tail"),
        ("05", "A other"),
    ] {
        repo.save_item(&TodoItem::new_task(
            id,
            title,
            Actor::User,
            datetime!(2026-06-01 00:00 UTC),
        ))
        .unwrap();
    }
    let mut service = TodoService::persistent(repo);
    let query = ItemPageQuery {
        filter: ListFilter {
            query: Some("A_%".into()),
            ..Default::default()
        },
        scope: ItemPageScope::List,
        offset: 0,
        limit: 1,
    };
    let (first, next) = service.list_items_page(query.clone()).unwrap();
    assert_eq!(first[0].id, "02");
    assert_eq!(next, Some(1));
    let (second, next) = service
        .list_items_page(ItemPageQuery { offset: 1, ..query })
        .unwrap();
    assert_eq!(second[0].id, "03");
    assert_eq!(next, Some(2));
}

#[test]
fn bounded_today_and_archive_pages_filter_before_offset() {
    use todo_engine::application::ports::{ItemPageQuery, ItemPageScope};
    let conn = connect(":memory:").unwrap();
    init_schema(&conn).unwrap();
    let mut repo = SqliteTodoRepository::new(conn);
    for (id, scheduled, status) in [
        ("01", Some("2026-02-30"), ItemStatus::Active),
        ("02", Some("2026-06-02"), ItemStatus::Active),
        ("03", Some("2026-05-31T12:00:00Z"), ItemStatus::Active),
        ("04", Some("today"), ItemStatus::Active),
        ("05", None, ItemStatus::Completed),
        ("06", None, ItemStatus::Archived),
    ] {
        let mut item = TodoItem::new_task(id, id, Actor::User, datetime!(2026-06-01 00:00 UTC));
        item.scheduled = scheduled.map(str::to_string);
        item.status = status;
        repo.save_item(&item).unwrap();
    }
    let mut service = TodoService::persistent(repo);
    let (items, next) = service
        .list_items_page(ItemPageQuery {
            filter: ListFilter::default(),
            scope: ItemPageScope::Today(datetime!(2026-06-01 00:00 UTC).date()),
            offset: 1,
            limit: 1,
        })
        .unwrap();
    assert_eq!(items[0].id, "04");
    assert_eq!(next, None);
    let (items, next) = service
        .list_items_page(ItemPageQuery {
            filter: ListFilter {
                include_archived: true,
                ..Default::default()
            },
            scope: ItemPageScope::Archive,
            offset: 0,
            limit: 1,
        })
        .unwrap();
    assert_eq!(items[0].id, "05");
    assert_eq!(next, Some(1));
}

#[test]
fn bounded_page_does_not_deserialize_rows_beyond_lookahead() {
    use todo_engine::application::ports::{ItemPageQuery, ItemPageScope};
    let conn = connect(":memory:").unwrap();
    init_schema(&conn).unwrap();
    conn.execute_batch("INSERT INTO items (id, type, title, status, proposed_by, created_at, updated_at, metadata) VALUES
        ('01', 'task', 'First', 'active', 'user', '2026-06-01T00:00:00Z', '2026-06-01T00:00:00Z', '{}'),
        ('02', 'task', 'Lookahead', 'active', 'user', '2026-06-01T00:00:00Z', '2026-06-01T00:00:00Z', '{}'),
        ('03', 'task', 'Outside page', 'active', 'user', '2026-06-01T00:00:00Z', '2026-06-01T00:00:00Z', '{');").unwrap();
    let mut service = TodoService::persistent(SqliteTodoRepository::new(conn));
    let (items, next) = service
        .list_items_page(ItemPageQuery {
            filter: ListFilter::default(),
            scope: ItemPageScope::List,
            offset: 0,
            limit: 1,
        })
        .unwrap();
    assert_eq!(items[0].id, "01");
    assert_eq!(next, Some(1));
}

#[test]
fn init_schema_creates_items_and_events_tables() {
    let conn = connect(":memory:").unwrap();
    init_schema(&conn).unwrap();

    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();

    assert!(tables.contains(&"items".to_string()));
    assert!(tables.contains(&"events".to_string()));
    assert_eq!(user_version(&conn).unwrap(), 1);
}

#[test]
fn init_schema_migrates_legacy_statuses() -> Result<(), Box<dyn std::error::Error>> {
    let conn = connect(":memory:")?;
    init_schema(&conn)?;
    conn.execute_batch(
        r#"
        INSERT INTO items (id, type, title, status, proposed_by, created_at, updated_at)
        VALUES
            ('task_legacy_proposed', 'task', 'proposed', 'proposed', 'agent', '2026-06-01T00:00:00Z', '2026-06-01T00:00:00Z'),
            ('task_legacy_approved', 'task', 'approved', 'approved', 'agent', '2026-06-01T00:00:00Z', '2026-06-01T00:00:00Z'),
            ('task_legacy_someday', 'task', 'someday', 'someday', 'agent', '2026-06-01T00:00:00Z', '2026-06-01T00:00:00Z');
        "#,
    )?;

    init_schema(&conn)?;
    let mut statement = conn.prepare("SELECT status FROM items ORDER BY id")?;
    let statuses: Vec<String> = statement
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    assert_eq!(statuses, vec!["active", "active", "missed"]);

    drop(statement);
    init_schema(&conn)?;
    let mut statement = conn.prepare("SELECT status FROM items ORDER BY id")?;
    let statuses: Vec<String> = statement
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    assert_eq!(statuses, vec!["active", "active", "missed"]);
    Ok(())
}

#[test]
fn schema_rejects_null_primary_ids() {
    let conn = connect(":memory:").unwrap();
    init_schema(&conn).unwrap();

    let item_result = conn.execute(
        "INSERT INTO items (id, type, title, status, proposed_by, created_at, updated_at) VALUES (NULL, 'task', 'bad', 'proposed', 'agent', '2026-06-01T00:00:00Z', '2026-06-01T00:00:00Z')",
        [],
    );
    let event_result = conn.execute(
        "INSERT INTO events (id, at, actor, action, object_type, object_id) VALUES (NULL, '2026-06-01T00:00:00Z', 'agent', 'bad', 'task', 'task_1')",
        [],
    );

    assert!(item_result.is_err());
    assert!(event_result.is_err());
}

#[test]
fn failed_schema_init_does_not_mark_database_version() {
    let conn = connect(":memory:").unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE items (
            id TEXT NOT NULL PRIMARY KEY,
            type TEXT NOT NULL,
            title TEXT NOT NULL,
            status TEXT NOT NULL,
            routine_id TEXT,
            occurrence_key TEXT,
            proposed_by TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        INSERT INTO items (id, type, title, status, routine_id, occurrence_key, proposed_by, created_at, updated_at)
        VALUES
            ('task_1', 'task', 'one', 'proposed', 'rtn_1', '2026-06-01', 'agent', '2026-06-01T00:00:00Z', '2026-06-01T00:00:00Z'),
            ('task_2', 'task', 'two', 'proposed', 'rtn_1', '2026-06-01', 'agent', '2026-06-01T00:00:00Z', '2026-06-01T00:00:00Z');
        "#,
    )
    .unwrap();

    let result = init_schema(&conn);

    assert!(result.is_err());
    assert_eq!(user_version(&conn).unwrap(), 0);
}

#[test]
fn saving_item_and_event_persists_to_sqlite() {
    let conn = connect(":memory:").unwrap();
    init_schema(&conn).unwrap();
    let mut repo = SqliteTodoRepository::new(conn);
    let now = datetime!(2026-06-01 00:00 UTC);
    let mut item = TodoItem::new_task("task_test", "테스트", Actor::Agent, now);
    item.note = Some("간단 메모".to_string());
    item.future_occurrences = 3;

    repo.save_item(&item).unwrap();
    let fetched = repo.get_item(&item.id).unwrap().unwrap();

    assert_eq!(fetched.title, "테스트");
    assert_eq!(fetched.note.as_deref(), Some("간단 메모"));
    assert_eq!(fetched.future_occurrences, 3);
    assert_eq!(fetched.status, ItemStatus::Active);
    assert_eq!(repo.list_items(ListFilter::default()).unwrap().len(), 1);

    let event = TodoEvent {
        id: "evt_test".to_string(),
        at: OffsetDateTime::now_utc(),
        actor: Actor::Agent,
        action: "propose_task".to_string(),
        object_type: "task".to_string(),
        object_id: item.id.clone(),
        before: None,
        after: Some(serde_json::to_value(&item).unwrap()),
        reason: None,
    };
    repo.save_event(&event).unwrap();
    assert_eq!(repo.list_events_for_item(&item.id).unwrap().len(), 1);
}

#[test]
fn repository_reads_legacy_oracle_actor_as_agent() {
    let conn = connect(":memory:").unwrap();
    init_schema(&conn).unwrap();
    conn.execute_batch(
        r#"
        INSERT INTO items (id, type, title, status, proposed_by, created_at, updated_at)
        VALUES ('task_legacy_actor', 'task', 'legacy', 'active', 'oracle', '2026-06-01T00:00:00Z', '2026-06-01T00:00:00Z');
        INSERT INTO events (id, at, actor, action, object_type, object_id)
        VALUES ('evt_legacy_actor', '2026-06-01T00:00:00Z', 'oracle', 'propose_task', 'task', 'task_legacy_actor');
        "#,
    )
    .unwrap();

    let mut repo = SqliteTodoRepository::new(conn);
    let item = repo.get_item("task_legacy_actor").unwrap().unwrap();
    let events = repo.list_events_for_item("task_legacy_actor").unwrap();

    assert_eq!(item.proposed_by, Actor::Agent);
    assert_eq!(events[0].actor, Actor::Agent);
}

#[test]
fn sqlite_backed_service_persists_items_and_events() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("todo.sqlite");
    let db_path = db_path.to_str().unwrap();
    let conn = connect(db_path).unwrap();
    init_schema(&conn).unwrap();
    let repo = SqliteTodoRepository::new(conn);
    let mut service = TodoService::persistent(repo);

    let item = service
        .propose_task("저장되는 태스크", Default::default())
        .unwrap();
    service.complete(&item.id, Some("확인")).unwrap();

    let conn = connect(db_path).unwrap();
    init_schema(&conn).unwrap();
    let mut repo = SqliteTodoRepository::new(conn);

    assert_eq!(
        repo.get_item(&item.id).unwrap().unwrap().title,
        "저장되는 태스크"
    );
    assert_eq!(repo.list_events_for_item(&item.id).unwrap().len(), 2);
}

#[test]
fn persistent_service_uses_current_clock_across_instances() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("todo.sqlite");
    let db_path = db_path.to_str().unwrap();
    let before = OffsetDateTime::now_utc() - time::Duration::seconds(1);

    let conn = connect(db_path).unwrap();
    init_schema(&conn).unwrap();
    let mut first_service = TodoService::persistent(SqliteTodoRepository::new(conn));
    let first = first_service
        .propose_task("첫 저장", Default::default())
        .unwrap();

    let conn = connect(db_path).unwrap();
    init_schema(&conn).unwrap();
    let mut second_service = TodoService::persistent(SqliteTodoRepository::new(conn));
    let second = second_service
        .propose_task("둘째 저장", Default::default())
        .unwrap();
    let after = OffsetDateTime::now_utc() + time::Duration::seconds(1);

    assert!(first.created_at >= before);
    assert!(second.created_at >= before);
    assert!(first.created_at <= after);
    assert!(second.created_at <= after);
    assert_ne!(first.created_at, datetime!(2026-05-31 12:00 UTC));
    assert_ne!(second.created_at, datetime!(2026-05-31 12:00 UTC));
}

#[test]
fn duplicate_event_ids_are_rejected() {
    let conn = connect(":memory:").unwrap();
    init_schema(&conn).unwrap();
    let mut repo = SqliteTodoRepository::new(conn);
    let now = datetime!(2026-06-01 00:00 UTC);
    let event = TodoEvent {
        id: "evt_test".to_string(),
        at: now,
        actor: Actor::Agent,
        action: "propose_task".to_string(),
        object_type: "task".to_string(),
        object_id: "task_test".to_string(),
        before: None,
        after: None,
        reason: None,
    };

    repo.save_event(&event).unwrap();
    let mut changed = event.clone();
    changed.action = "rewritten".to_string();

    assert!(repo.save_event(&changed).is_err());
}

#[test]
fn item_and_event_are_saved_atomically() {
    let conn = connect(":memory:").unwrap();
    init_schema(&conn).unwrap();
    let mut repo = SqliteTodoRepository::new(conn);
    let now = datetime!(2026-06-01 00:00 UTC);
    let existing = TodoEvent {
        id: "evt_conflict".to_string(),
        at: now,
        actor: Actor::Agent,
        action: "existing".to_string(),
        object_type: "task".to_string(),
        object_id: "task_existing".to_string(),
        before: None,
        after: None,
        reason: None,
    };
    let item = TodoItem::new_task("task_conflict", "충돌", Actor::Agent, now);
    let conflicting = TodoEvent {
        object_id: item.id.clone(),
        action: "propose_task".to_string(),
        ..existing.clone()
    };

    repo.save_event(&existing).unwrap();
    assert!(repo.save_item_and_event(&item, &conflicting).is_err());

    assert!(repo.get_item(&item.id).unwrap().is_none());
}

#[test]
fn item_and_event_batches_are_saved_atomically() {
    let conn = connect(":memory:").unwrap();
    init_schema(&conn).unwrap();
    let mut store = SqliteTodoRepository::new(conn);
    let now = datetime!(2026-06-01 00:00 UTC);
    let first_item = TodoItem::new_task("task_first", "첫 번째", Actor::Agent, now);
    let second_item = TodoItem::new_task("task_second", "두 번째", Actor::Agent, now);
    let first_event = TodoEvent {
        id: "evt_first".to_string(),
        at: now,
        actor: Actor::Agent,
        action: "propose_task".to_string(),
        object_type: "task".to_string(),
        object_id: first_item.id.clone(),
        before: None,
        after: Some(serde_json::to_value(&first_item).unwrap()),
        reason: None,
    };
    let second_event = TodoEvent {
        id: "evt_second".to_string(),
        object_id: second_item.id.clone(),
        after: Some(serde_json::to_value(&second_item).unwrap()),
        ..first_event.clone()
    };

    store
        .save_items_and_events(&[
            (first_item.clone(), first_event),
            (second_item.clone(), second_event),
        ])
        .unwrap();

    assert_eq!(store.get_item("task_first").unwrap(), Some(first_item));
    assert_eq!(store.get_item("task_second").unwrap(), Some(second_item));
    assert_eq!(store.list_events_for_item("task_first").unwrap().len(), 1);
    assert_eq!(store.list_events_for_item("task_second").unwrap().len(), 1);
}

#[test]
fn item_and_event_batch_rolls_back_on_duplicate_event_id() {
    let conn = connect(":memory:").unwrap();
    init_schema(&conn).unwrap();
    let mut store = SqliteTodoRepository::new(conn);
    let now = datetime!(2026-06-01 00:00 UTC);
    let first_item = TodoItem::new_task("task_first", "첫 번째", Actor::Agent, now);
    let second_item = TodoItem::new_task("task_second", "두 번째", Actor::Agent, now);
    let first_event = TodoEvent {
        id: "evt_duplicate".to_string(),
        at: now,
        actor: Actor::Agent,
        action: "propose_task".to_string(),
        object_type: "task".to_string(),
        object_id: first_item.id.clone(),
        before: None,
        after: Some(serde_json::to_value(&first_item).unwrap()),
        reason: None,
    };
    let duplicate_id_event = TodoEvent {
        object_id: second_item.id.clone(),
        after: Some(serde_json::to_value(&second_item).unwrap()),
        ..first_event.clone()
    };

    let error = store
        .save_items_and_events(&[(first_item, first_event), (second_item, duplicate_id_event)])
        .unwrap_err();

    assert!(matches!(error, TodoError::Storage(_)));
    assert!(store.get_item("task_first").unwrap().is_none());
    assert!(store.get_item("task_second").unwrap().is_none());
    assert!(store.list_events_for_item("task_first").unwrap().is_empty());
}

#[test]
fn item_upsert_preserves_original_created_at() {
    let conn = connect(":memory:").unwrap();
    init_schema(&conn).unwrap();
    let mut repo = SqliteTodoRepository::new(conn);
    let original = datetime!(2026-06-01 00:00 UTC);
    let rewritten = datetime!(2026-06-02 00:00 UTC);
    let mut item = TodoItem::new_task("task_test", "테스트", Actor::Agent, original);

    repo.save_item(&item).unwrap();
    item.title = "수정".to_string();
    item.created_at = rewritten;
    item.updated_at = rewritten;
    repo.save_item(&item).unwrap();
    let fetched = repo.get_item(&item.id).unwrap().unwrap();

    assert_eq!(fetched.title, "수정");
    assert_eq!(fetched.created_at, original);
    assert_eq!(fetched.updated_at, rewritten);
}

#[test]
fn list_items_honors_core_filters_and_hides_archived_by_default() {
    let conn = connect(":memory:").unwrap();
    init_schema(&conn).unwrap();
    let mut repo = SqliteTodoRepository::new(conn);
    let now = datetime!(2026-06-01 00:00 UTC);
    let mut active = TodoItem::new_task("task_active", "활성", Actor::Agent, now);
    active.status = ItemStatus::Active;
    active.area_id = Some("area_1".to_string());
    let mut archived = TodoItem::new_task("task_archived", "보관", Actor::Agent, now);
    archived.status = ItemStatus::Archived;
    let mut missed = TodoItem::new_task("task_missed", "누락", Actor::Agent, now);
    missed.status = ItemStatus::Missed;
    let area = TodoItem::new("area_1", ItemType::Area, "재정", Actor::User, now);

    repo.save_item(&area).unwrap();
    repo.save_item(&active).unwrap();
    repo.save_item(&archived).unwrap();
    repo.save_item(&missed).unwrap();

    assert_eq!(repo.list_items(ListFilter::default()).unwrap().len(), 3);
    assert_eq!(
        repo.list_items(ListFilter {
            status: Some(ItemStatus::Missed),
            ..Default::default()
        })
        .unwrap()
        .iter()
        .map(|item| item.id.as_str())
        .collect::<Vec<_>>(),
        vec!["task_missed"]
    );
    assert_eq!(
        repo.list_items(ListFilter {
            status: Some(ItemStatus::Active),
            ..Default::default()
        })
        .unwrap()
        .iter()
        .map(|item| item.id.as_str())
        .collect::<Vec<_>>(),
        vec!["area_1", "task_active"]
    );
    assert_eq!(
        repo.list_items(ListFilter {
            item_type: Some(ItemType::Area),
            include_archived: true,
            ..Default::default()
        })
        .unwrap()
        .iter()
        .map(|item| item.id.as_str())
        .collect::<Vec<_>>(),
        vec!["area_1"]
    );
    assert_eq!(
        repo.list_items(ListFilter {
            area_id: Some("area_1".to_string()),
            include_archived: true,
            ..Default::default()
        })
        .unwrap()
        .iter()
        .map(|item| item.id.as_str())
        .collect::<Vec<_>>(),
        vec!["task_active"]
    );
    assert_eq!(
        repo.list_items(ListFilter {
            query: Some("활".to_string()),
            include_archived: true,
            ..Default::default()
        })
        .unwrap()
        .iter()
        .map(|item| item.id.as_str())
        .collect::<Vec<_>>(),
        vec!["task_active"]
    );
    assert_eq!(
        repo.list_items(ListFilter {
            status: Some(ItemStatus::Archived),
            ..Default::default()
        })
        .unwrap()
        .iter()
        .map(|item| item.id.as_str())
        .collect::<Vec<_>>(),
        vec!["task_archived"]
    );
}

#[test]
fn repository_writes_canonical_enum_names() {
    let dir = tempfile::TempDir::new().unwrap();
    let db_path = dir.path().join("todo.sqlite");
    let conn = connect(db_path.to_str().unwrap()).unwrap();
    init_schema(&conn).unwrap();
    let now = datetime!(2026-06-01 00:00 UTC);
    let item = TodoItem::new_task("task_enum_format", "저장 포맷 확인", Actor::Agent, now);
    let event = TodoEvent {
        id: "evt_enum_format".to_string(),
        at: now,
        actor: Actor::Agent,
        action: "propose_task".to_string(),
        object_type: item.item_type.as_str().to_string(),
        object_id: item.id.clone(),
        before: None,
        after: None,
        reason: None,
    };

    let mut repo = SqliteTodoRepository::new(conn);
    repo.save_item_and_event(&item, &event).unwrap();
    drop(repo);

    let conn = connect(db_path.to_str().unwrap()).unwrap();
    let item_row = conn
        .query_row(
            "SELECT type, status, proposed_by FROM items WHERE id = ?1",
            ["task_enum_format"],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .unwrap();
    let event_row = conn
        .query_row(
            "SELECT actor, object_type FROM events WHERE id = ?1",
            ["evt_enum_format"],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .unwrap();

    assert_eq!(
        item_row,
        (
            "task".to_string(),
            "active".to_string(),
            "agent".to_string()
        )
    );
    assert_eq!(event_row, ("agent".to_string(), "task".to_string()));
}

#[test]
fn schema_init_adds_missing_columns() {
    let conn = connect(":memory:").unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE items (
            id TEXT NOT NULL PRIMARY KEY,
            type TEXT NOT NULL,
            title TEXT NOT NULL,
            status TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        "#,
    )
    .unwrap();

    init_schema(&conn).unwrap();
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(items)")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();

    assert!(columns.contains(&"materialization_policy".to_string()));
    assert!(columns.contains(&"future_occurrences".to_string()));
    assert!(columns.contains(&"last_materialized_at".to_string()));
    assert!(columns.contains(&"note".to_string()));
    assert_eq!(user_version(&conn).unwrap(), 1);
}

#[test]
fn sqlite_round_trips_external_source_and_system_audit_events_at_schema_v1() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("linear_sync.sqlite");
    let db_str = db_path.to_str().unwrap();

    let project_source = todo_engine::domain::ExternalSource {
        system: "linear_project".to_string(),
        id: "lin-proj-1".to_string(),
    };
    let issue_source = todo_engine::domain::ExternalSource {
        system: "linear_issue".to_string(),
        id: "lin-issue-1".to_string(),
    };

    let (project_id, task_id) = {
        let conn = connect(db_str).unwrap();
        init_schema(&conn).unwrap();
        assert_eq!(user_version(&conn).unwrap(), 1);
        let mut service = TodoService::persistent(SqliteTodoRepository::new(conn));

        let project = service
            .propose_project_with_reason(
                todo_engine::application::service::ProposeProject {
                    title: "Linear Sync Project".to_string(),
                    definition_of_done: Some("Synced from Linear".to_string()),
                    actor: Actor::System,
                    external_source: Some(project_source.clone()),
                    ..Default::default()
                },
                Some("linear_sync"),
            )
            .unwrap();
        service
            .pause_as(&project.id, Actor::System, Some("linear_sync"))
            .unwrap();
        service
            .resume_as(&project.id, Actor::System, Some("linear_sync"))
            .unwrap();
        service
            .complete_as(&project.id, Actor::System, Some("linear_sync"))
            .unwrap();
        let reopened_project = service
            .reopen_as(&project.id, Actor::System, Some("linear_sync"))
            .unwrap();
        service
            .update_item_if_current_as(
                &reopened_project.id,
                todo_engine::application::service::UpdateItem {
                    title: Some("Linear Sync Project (Updated)".to_string()),
                    reason: Some("linear_sync".to_string()),
                    ..Default::default()
                },
                Some(reopened_project.updated_at),
                Actor::System,
            )
            .unwrap();

        let task = service
            .propose_task_with_reason(
                "Linear Sync Issue",
                todo_engine::application::service::ProposeTask {
                    actor: Actor::System,
                    project_id: Some(project.id.clone()),
                    external_source: Some(issue_source.clone()),
                    ..Default::default()
                },
                Some("linear_sync"),
            )
            .unwrap();
        service
            .archive_as(&task.id, Actor::System, Some("linear_sync"))
            .unwrap();

        (project.id, task.id)
    };

    // Reopen SQLite database from scratch and verify persisted state & schema version.
    let conn = connect(db_str).unwrap();
    assert_eq!(user_version(&conn).unwrap(), 1);

    let recorded_events: Vec<(String, String, Option<String>)> = conn
        .prepare("SELECT actor, action, reason FROM events ORDER BY rowid ASC")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        recorded_events,
        vec![
            (
                "system".to_string(),
                "propose_project".to_string(),
                Some("linear_sync".to_string())
            ),
            (
                "system".to_string(),
                "pause".to_string(),
                Some("linear_sync".to_string())
            ),
            (
                "system".to_string(),
                "resume".to_string(),
                Some("linear_sync".to_string())
            ),
            (
                "system".to_string(),
                "complete".to_string(),
                Some("linear_sync".to_string())
            ),
            (
                "system".to_string(),
                "reopen".to_string(),
                Some("linear_sync".to_string())
            ),
            (
                "system".to_string(),
                "update_item".to_string(),
                Some("linear_sync".to_string())
            ),
            (
                "system".to_string(),
                "propose_task".to_string(),
                Some("linear_sync".to_string())
            ),
            (
                "system".to_string(),
                "archive".to_string(),
                Some("linear_sync".to_string())
            ),
        ]
    );

    let mut service = TodoService::persistent(SqliteTodoRepository::new(conn));
    let project = service.get(&project_id).unwrap();
    assert_eq!(project.status, ItemStatus::Active);
    assert_eq!(project.title, "Linear Sync Project (Updated)");
    assert_eq!(project.external_source(), Some(project_source));

    let task = service.get(&task_id).unwrap();
    assert_eq!(task.status, ItemStatus::Archived);
    assert_eq!(task.project_id.as_deref(), Some(project_id.as_str()));
    assert_eq!(task.external_source(), Some(issue_source));
}
