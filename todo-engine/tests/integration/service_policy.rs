use todo_engine::application::error::TodoError;
use todo_engine::application::service::{
    CreateArea, ProposeEvent, ProposeProject, ProposeRoutine, ProposeTask, TodoService,
};
use todo_engine::domain::{Actor, ExternalSource, ItemStatus, ItemType, terminal_status};

#[test]
fn miss_task_records_missed_status_without_archiving() {
    let mut service = TodoService::in_memory();
    let task = service
        .propose_task(
            "놓친 작업",
            ProposeTask {
                scheduled: Some("2026-07-25".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    let event_count = service.events().len();

    let missed = service
        .miss(&task.id, "2026-07-25", Some("마감 시간을 놓침"))
        .unwrap();

    assert_eq!(missed.status, ItemStatus::Missed);
    assert!(missed.archived_at.is_none());
    assert_eq!(missed.scheduled.as_deref(), Some("2026-07-25"));
    assert_eq!(
        service.events()[event_count..]
            .iter()
            .map(|event| event.action.as_str())
            .collect::<Vec<_>>(),
        vec!["miss"]
    );
    assert_eq!(
        service.events()[event_count].reason.as_deref(),
        Some("마감 시간을 놓침")
    );
}

#[test]
fn area_titles_resolve_in_service() {
    let mut service = TodoService::in_memory();
    let area = service
        .create_area(CreateArea {
            title: "재정".to_string(),
            review_cycle: None,
            standard: None,
            note: None,
            tags: Vec::new(),
        })
        .unwrap();

    let task = service
        .propose_task(
            "DB 확인",
            ProposeTask {
                actor: Actor::User,
                area: Some("재정".to_string()),
                ..Default::default()
            },
        )
        .unwrap();

    assert_eq!(task.area_id.as_deref(), Some(area.id.as_str()));
}

#[test]
fn agent_task_is_active_on_creation() {
    let mut service = TodoService::in_memory();
    let item = service
        .propose_task("앱 열고 DB 확인", Default::default())
        .unwrap();

    assert_eq!(item.status, ItemStatus::Active);
}

#[test]
fn area_creation_is_active_and_cannot_complete() {
    let mut service = TodoService::in_memory();
    let area = service
        .create_area(CreateArea {
            title: "재정".to_string(),
            review_cycle: Some("weekly".to_string()),
            standard: None,
            note: None,
            tags: Vec::new(),
        })
        .unwrap();

    assert_eq!(area.item_type, ItemType::Area);
    assert_eq!(area.status, ItemStatus::Active);
    assert!(!terminal_status(area.status));

    let error = service.complete(&area.id, None).unwrap_err();
    assert_eq!(
        error,
        TodoError::Policy("Areas cannot be completed; archive them".to_string())
    );
}

#[test]
fn project_creation_requires_definition_of_done() {
    for definition_of_done in [None, Some("   ".to_string())] {
        let error = TodoService::in_memory()
            .propose_project(ProposeProject {
                title: "Project".to_string(),
                definition_of_done,
                ..Default::default()
            })
            .unwrap_err();

        assert_eq!(error.to_string(), "Project requires definition_of_done");
    }
}

#[test]
fn project_creation_trims_definition_and_is_active_for_every_actor() {
    for actor in [Actor::User, Actor::Agent] {
        let project = TodoService::in_memory()
            .propose_project(ProposeProject {
                title: "Project".to_string(),
                definition_of_done: Some("  Ship when tests pass  ".to_string()),
                actor,
                ..Default::default()
            })
            .unwrap();

        assert_eq!(
            project.definition_of_done.as_deref(),
            Some("Ship when tests pass")
        );
        assert_eq!(project.status, ItemStatus::Active);
    }
}

#[test]
fn routine_creation_requires_recurrence_rule() {
    for recurrence_rule in [None, Some("   ".to_string())] {
        let error = TodoService::in_memory()
            .propose_routine(ProposeRoutine {
                title: "Routine".to_string(),
                recurrence_rule,
                ..Default::default()
            })
            .unwrap_err();

        assert_eq!(error.to_string(), "Routine requires recurrence_rule");
    }
}

#[test]
fn routine_creation_trims_rule_and_is_active_for_every_actor() {
    for actor in [Actor::User, Actor::Agent] {
        let routine = TodoService::in_memory()
            .propose_routine(ProposeRoutine {
                title: "Routine".to_string(),
                recurrence_rule: Some("  RRULE:FREQ=DAILY  ".to_string()),
                actor,
                ..Default::default()
            })
            .unwrap();

        assert_eq!(routine.recurrence_rule.as_deref(), Some("RRULE:FREQ=DAILY"));
        assert_eq!(routine.status, ItemStatus::Active);
    }
}

#[test]
fn generated_routine_task_is_active_and_returns_to_active_after_resume() {
    let mut service = TodoService::in_memory();
    let routine = service
        .propose_routine(ProposeRoutine {
            title: "Daily review".to_string(),
            recurrence_rule: Some("daily".to_string()),
            actor: Actor::User,
            ..Default::default()
        })
        .unwrap();
    let task = service
        .materialize_routine(&routine.id, "2026-05-31", None)
        .unwrap()
        .remove(0);

    assert_eq!(task.status, ItemStatus::Active);
    service.pause(&routine.id, None).unwrap();
    assert_eq!(service.get(&task.id).unwrap().status, ItemStatus::Waiting);
    service.resume(&routine.id, None).unwrap();
    assert_eq!(service.get(&task.id).unwrap().status, ItemStatus::Active);
}

#[test]
fn completing_terminal_item_is_rejected() {
    let mut service = TodoService::in_memory();
    let item = service
        .propose_task(
            "완료",
            ProposeTask {
                actor: Actor::User,
                ..Default::default()
            },
        )
        .unwrap();

    service.complete(&item.id, None).unwrap();
    let error = service.complete(&item.id, None).unwrap_err();

    assert_eq!(
        error,
        TodoError::Policy("Already terminal: completed".to_string())
    );
}

#[test]
fn completed_task_can_be_reopened() {
    let mut service = TodoService::in_memory();
    let task = service
        .propose_task(
            "다시 할 일",
            ProposeTask {
                actor: Actor::User,
                ..Default::default()
            },
        )
        .unwrap();
    let completed = service.complete(&task.id, None).unwrap();
    assert!(completed.completed_at.is_some());

    let reopened = service.reopen(&task.id, Some("체크 해제")).unwrap();

    assert_eq!(reopened.status, ItemStatus::Active);
    assert!(reopened.completed_at.is_none());
    assert!(reopened.updated_at > completed.updated_at);
    assert_eq!(service.events().last().unwrap().action, "reopen");
    assert_eq!(
        service.events().last().unwrap().reason.as_deref(),
        Some("체크 해제")
    );
}

#[test]
fn completed_event_can_be_reopened() {
    let mut service = TodoService::in_memory();
    let event = service
        .propose_event(ProposeEvent {
            title: "다시 여는 일정".to_string(),
            actor: Actor::User,
            scheduled: Some("2026-07-14T10:00:00Z".to_string()),
            ..Default::default()
        })
        .unwrap();
    let completed = service.complete(&event.id, None).unwrap();

    let reopened = service.reopen(&event.id, Some("체크 해제")).unwrap();

    assert_eq!(reopened.item_type, ItemType::Event);
    assert_eq!(reopened.status, ItemStatus::Active);
    assert!(reopened.completed_at.is_none());
    assert!(reopened.updated_at > completed.updated_at);
    assert_eq!(service.events().last().unwrap().action, "reopen");
    assert_eq!(
        service.events().last().unwrap().reason.as_deref(),
        Some("체크 해제")
    );
}

#[test]
fn reopen_rejects_non_completed_task() {
    let mut service = TodoService::in_memory();
    let task = service
        .propose_task(
            "진행 중",
            ProposeTask {
                actor: Actor::User,
                ..Default::default()
            },
        )
        .unwrap();

    let error = service.reopen(&task.id, None).unwrap_err();

    assert_eq!(
        error,
        TodoError::Policy("Cannot reopen task in status active".to_string())
    );
}

#[test]
fn reopen_rejects_non_completed_event() {
    let mut service = TodoService::in_memory();
    let event = service
        .propose_event(ProposeEvent {
            title: "진행 중 일정".to_string(),
            actor: Actor::User,
            scheduled: Some("2026-07-14T10:00:00Z".to_string()),
            ..Default::default()
        })
        .unwrap();

    let error = service.reopen(&event.id, None).unwrap_err();

    assert_eq!(
        error,
        TodoError::Policy("Cannot reopen event in status active".to_string())
    );
}

#[test]
fn reopen_rejects_completed_unsupported_item() {
    let mut service = TodoService::in_memory();
    let project = service
        .propose_project(ProposeProject {
            title: "완료된 프로젝트".to_string(),
            area: None,
            definition_of_done: Some("Done when verified".to_owned()),
            outcome: None,
            due: None,
            actor: Actor::User,
            note: None,
            tags: Vec::new(),
            external_source: None,
        })
        .unwrap();
    service.complete(&project.id, None).unwrap();

    let error = service.reopen(&project.id, None).unwrap_err();

    assert_eq!(
        error,
        TodoError::Policy("Only completed tasks and events can be reopened".to_string())
    );
}

#[test]
fn update_item_changes_core_fields_and_records_event() {
    let mut service = TodoService::in_memory();
    let item = service.propose_task("옛 제목", Default::default()).unwrap();

    let updated = service
        .update_item(
            &item.id,
            todo_engine::application::service::UpdateItem {
                title: Some("새 제목".to_string()),
                note: Some("설명".to_string()),
                due: Some("2026-05-31".to_string()),
                scheduled: Some("2026-05-31".to_string()),
                priority: Some(3),
                reason: Some("정리".to_string()),
                ..Default::default()
            },
        )
        .unwrap();

    assert_eq!(updated.title, "새 제목");
    assert_eq!(updated.note.as_deref(), Some("설명"));
    assert_eq!(updated.due.as_deref(), Some("2026-05-31"));
    assert_eq!(updated.scheduled.as_deref(), Some("2026-05-31"));
    assert_eq!(updated.priority, Some(3));
    assert_eq!(service.events().last().unwrap().action, "update_item");
}

#[test]
fn update_item_empty_relation_clears_project() {
    let mut service = TodoService::in_memory();
    let project = service
        .propose_project(ProposeProject {
            title: "정리".to_string(),
            area: None,
            definition_of_done: Some("완료".to_string()),
            outcome: None,
            due: None,
            actor: Actor::User,
            note: None,
            tags: Vec::new(),
            external_source: None,
        })
        .unwrap();
    let task = service
        .propose_task(
            "검증",
            ProposeTask {
                actor: Actor::User,
                project_id: Some(project.id),
                ..Default::default()
            },
        )
        .unwrap();

    let updated = service
        .update_item(
            &task.id,
            todo_engine::application::service::UpdateItem {
                project_id: Some(String::new()),
                ..Default::default()
            },
        )
        .unwrap();

    assert_eq!(updated.project_id, None);
}

#[test]
fn update_rejects_terminal_items_and_invalid_materialization_policy() {
    let mut service = TodoService::in_memory();
    let item = service.propose_task("완료", Default::default()).unwrap();
    service.complete(&item.id, None).unwrap();

    let error = service
        .update_item(
            &item.id,
            todo_engine::application::service::UpdateItem {
                title: Some("수정".to_string()),
                ..Default::default()
            },
        )
        .unwrap_err();

    assert_eq!(
        error,
        TodoError::Policy("Cannot update terminal item: completed".to_string())
    );

    let item = service.propose_task("정책", Default::default()).unwrap();
    let error = service
        .update_item(
            &item.id,
            todo_engine::application::service::UpdateItem {
                materialization_policy: Some("many".to_string()),
                ..Default::default()
            },
        )
        .unwrap_err();

    assert_eq!(
        error,
        TodoError::Validation("routine fields is unsupported on task".into())
    );
}

#[test]
fn list_items_status_filter_can_show_terminal_items() {
    let mut service = TodoService::in_memory();
    let item = service.propose_task("보관", Default::default()).unwrap();
    service.archive(&item.id, None).unwrap();

    let archived = service
        .list_items(todo_engine::application::ports::ListFilter {
            status: Some(ItemStatus::Archived),
            ..Default::default()
        })
        .unwrap();

    assert_eq!(
        archived
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec![item.id]
    );
}

#[test]
fn relationships_must_reference_expected_item_types() {
    let mut service = TodoService::in_memory();
    let area = service
        .create_area(CreateArea {
            title: "재정".to_string(),
            review_cycle: None,
            standard: None,
            note: None,
            tags: Vec::new(),
        })
        .unwrap();
    let project = service
        .propose_project(ProposeProject {
            title: "정리".to_string(),
            area: None,
            definition_of_done: Some("완료".to_string()),
            outcome: None,
            due: None,
            actor: Actor::User,
            note: None,
            tags: Vec::new(),
            external_source: None,
        })
        .unwrap();
    let task = service.propose_task("검증", Default::default()).unwrap();

    let error = service
        .propose_task(
            "잘못된 프로젝트",
            ProposeTask {
                project_id: Some(area.id.clone()),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert_eq!(
        error,
        TodoError::Policy(format!("Project must be project: {}", area.id))
    );

    let error = service
        .update_item(
            &task.id,
            todo_engine::application::service::UpdateItem {
                routine_id: Some(project.id.clone()),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert_eq!(
        error,
        TodoError::Validation("routine_id is assigned only by routine materialization".into())
    );
}

#[test]
fn postpone_task_preserves_business_fields_and_emits_paired_audit_events() {
    let mut service = TodoService::in_memory();
    let area = service
        .create_area(CreateArea {
            title: "업무".to_string(),
            review_cycle: None,
            standard: None,
            note: None,
            tags: Vec::new(),
        })
        .unwrap();
    let project = service
        .propose_project(ProposeProject {
            title: "출시".to_string(),
            area: Some(area.id.clone()),
            definition_of_done: Some("배포 완료".to_string()),
            actor: Actor::User,
            ..Default::default()
        })
        .unwrap();
    let task = service
        .propose_task(
            "릴리스 확인",
            ProposeTask {
                actor: Actor::Agent,
                area: Some(area.id.clone()),
                project_id: Some(project.id.clone()),
                due: Some("2026-06-30".to_string()),
                scheduled: Some("2026-05-31".to_string()),
                priority: Some(2),
                description: None,
                note: Some("배포 창 확인".to_string()),
                tags: vec!["release".to_string(), "urgent".to_string()],
                ..Default::default()
            },
        )
        .unwrap();
    let event_count = service.events().len();

    let (source, follow_up) = service
        .postpone(&task.id, "2026-06-01", "2026-05-31", Some("다음 날 처리"))
        .unwrap();

    assert_eq!(source.status, ItemStatus::Missed);
    assert_eq!(source.scheduled.as_deref(), Some("2026-05-31"));
    assert!(source.archived_at.is_none());
    assert_eq!(source.metadata["postponed_to"], follow_up.id);
    assert_eq!(follow_up.item_type, ItemType::Task);
    assert_eq!(follow_up.status, ItemStatus::Active);
    assert_eq!(follow_up.title, task.title);
    assert_eq!(follow_up.description, task.description);
    assert_eq!(follow_up.note, task.note);
    assert_eq!(follow_up.tags, task.tags);
    assert_eq!(follow_up.priority, task.priority);
    assert_eq!(follow_up.area_id, task.area_id);
    assert_eq!(follow_up.project_id, task.project_id);
    assert_eq!(follow_up.parent_id, task.parent_id);
    assert_eq!(follow_up.due, task.due);
    assert_eq!(follow_up.scheduled.as_deref(), Some("2026-06-01"));
    assert!(follow_up.routine_id.is_none());
    assert!(follow_up.occurrence_key.is_none());
    assert_ne!(
        follow_up.metadata.get("generated_by"),
        Some(&serde_json::json!("routine"))
    );
    assert!(follow_up.completed_at.is_none());
    assert!(follow_up.archived_at.is_none());
    assert_eq!(follow_up.metadata["postponed_from"], task.id);
    assert_eq!(
        service.events()[event_count..]
            .iter()
            .map(|event| event.action.as_str())
            .collect::<Vec<_>>(),
        vec!["postpone", "postpone_follow_up"]
    );
    assert!(
        service.events()[event_count..]
            .iter()
            .all(|event| event.reason.as_deref() == Some("다음 날 처리"))
    );
}

#[test]
fn postpone_event_keeps_event_fields_and_changes_only_its_schedule() {
    let mut service = TodoService::in_memory();
    let event = service
        .propose_event(ProposeEvent {
            title: "고객 미팅".to_string(),
            actor: Actor::User,
            scheduled: Some("2026-05-31T10:00:00Z".to_string()),
            due: Some("2026-06-07".to_string()),
            priority: Some(1),
            description: None,
            location: Some("회의실 A".to_string()),
            participants: vec!["민수".to_string()],
            commitment_type: "appointment".to_string(),
            note: Some("자료 준비".to_string()),
            tags: vec!["customer".to_string()],
            ..Default::default()
        })
        .unwrap();

    let (source, follow_up) = service
        .postpone(&event.id, "2026-06-01", "2026-05-31", None)
        .unwrap();

    assert_eq!(source.status, ItemStatus::Missed);
    assert_eq!(source.scheduled.as_deref(), Some("2026-05-31T10:00:00Z"));
    assert_eq!(follow_up.item_type, ItemType::Event);
    assert_eq!(follow_up.status, ItemStatus::Active);
    assert_eq!(follow_up.scheduled.as_deref(), Some("2026-06-01"));
    assert_eq!(follow_up.due, event.due);
    assert_eq!(follow_up.description, event.description);
    assert_eq!(follow_up.note, event.note);
    assert_eq!(follow_up.tags, event.tags);
    assert_eq!(follow_up.metadata["location"], "회의실 A");
    assert_eq!(follow_up.metadata["participants"][0], "민수");
    assert_eq!(follow_up.metadata["postponed_from"], event.id);
}

#[test]
fn postponing_a_follow_up_builds_a_three_item_chain() {
    let mut service = TodoService::in_memory();
    let original = service
        .propose_task(
            "연쇄 연기",
            ProposeTask {
                scheduled: Some("2026-05-31".to_string()),
                ..Default::default()
            },
        )
        .unwrap();

    let (first_source, first_follow_up) = service
        .postpone(&original.id, "2026-06-01", "2026-05-31", None)
        .unwrap();
    let (second_source, second_follow_up) = service
        .postpone(&first_follow_up.id, "2026-06-02", "2026-06-01", None)
        .unwrap();

    assert_eq!(first_source.status, ItemStatus::Missed);
    assert_eq!(first_source.metadata["postponed_to"], first_follow_up.id);
    assert_eq!(second_source.status, ItemStatus::Missed);
    assert_eq!(second_source.scheduled.as_deref(), Some("2026-06-01"));
    assert_eq!(second_source.metadata["postponed_from"], original.id);
    assert_eq!(second_source.metadata["postponed_to"], second_follow_up.id);
    assert_eq!(
        second_follow_up.metadata["postponed_from"],
        first_follow_up.id
    );
    assert_eq!(second_follow_up.scheduled.as_deref(), Some("2026-06-02"));
}

#[test]
fn miss_and_postpone_reject_non_active_tasks() {
    let mut service = TodoService::in_memory();
    let waiting = service
        .propose_task(
            "잠시 멈춘 일",
            ProposeTask {
                scheduled: Some("2026-05-31".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    let waiting = service.archive(&waiting.id, None).unwrap();
    let completed = service
        .propose_task("완료한 일", Default::default())
        .unwrap();
    let completed = service.complete(&completed.id, None).unwrap();

    for item in [waiting, completed] {
        assert_eq!(
            service.miss(&item.id, "2026-05-31", None).unwrap_err(),
            TodoError::Policy(format!(
                "Cannot miss item in status {}",
                item.status.as_str()
            ))
        );
        assert_eq!(
            service
                .postpone(&item.id, "2026-06-01", "2026-05-31", None)
                .unwrap_err(),
            TodoError::Policy(format!(
                "Cannot postpone item in status {}",
                item.status.as_str()
            ))
        );
    }
}

#[test]
fn postpone_rejects_invalid_or_non_future_dates() {
    let mut service = TodoService::in_memory();
    let task = service
        .propose_task("날짜 검증", Default::default())
        .unwrap();

    for (target, today) in [("not-a-date", "2026-05-31"), ("2026-06-01", "not-a-date")] {
        assert!(matches!(
            service.postpone(&task.id, target, today, None),
            Err(TodoError::Validation(_))
        ));
    }
    for target in ["2026-05-31", "2026-05-30"] {
        assert_eq!(
            service
                .postpone(&task.id, target, "2026-05-31", None)
                .unwrap_err(),
            TodoError::Validation(
                "Postpone target date must be later than today unless the source is overdue"
                    .to_string()
            )
        );
    }
}

#[test]
fn postpone_allows_today_for_overdue_work() {
    let mut service = TodoService::in_memory();
    let task = service
        .propose_task(
            "Overdue work",
            ProposeTask {
                scheduled: Some("2026-05-30".to_string()),
                ..Default::default()
            },
        )
        .unwrap();

    let (_, follow_up) = service
        .postpone(&task.id, "2026-05-31", "2026-05-31", None)
        .unwrap();

    assert_eq!(follow_up.scheduled.as_deref(), Some("2026-05-31"));
}

#[test]
fn postpone_rejects_terminal_sources() {
    let mut service = TodoService::in_memory();
    let completed = service.propose_task("완료", Default::default()).unwrap();
    let completed = service.complete(&completed.id, None).unwrap();
    let cancelled = service.propose_task("취소", Default::default()).unwrap();
    let cancelled = service.archive(&cancelled.id, None).unwrap();
    let dropped = service.propose_task("중단", Default::default()).unwrap();
    let dropped = service.archive(&dropped.id, None).unwrap();
    let archived = service.propose_task("보관", Default::default()).unwrap();
    let archived = service.archive(&archived.id, None).unwrap();
    let postponed = service
        .propose_task("이미 연기", Default::default())
        .unwrap();
    let (postponed, _) = service
        .postpone(&postponed.id, "2026-06-01", "2026-05-31", None)
        .unwrap();

    for item in [completed, cancelled, dropped, archived, postponed] {
        assert_eq!(
            service
                .postpone(&item.id, "2026-06-01", "2026-05-31", None)
                .unwrap_err(),
            TodoError::Policy(format!(
                "Cannot postpone item in status {}",
                item.status.as_str()
            ))
        );
    }
}

#[test]
fn miss_and_postpone_reject_unsupported_item_types() {
    let mut service = TodoService::in_memory();
    let area = service
        .create_area(CreateArea {
            title: "영역".to_string(),
            review_cycle: None,
            standard: None,
            note: None,
            tags: Vec::new(),
        })
        .unwrap();
    let project = service
        .propose_project(ProposeProject {
            title: "프로젝트".to_string(),
            definition_of_done: Some("완료".to_string()),
            ..Default::default()
        })
        .unwrap();
    let routine = service
        .propose_routine(ProposeRoutine {
            title: "루틴".to_string(),
            recurrence_rule: Some("daily".to_string()),
            ..Default::default()
        })
        .unwrap();

    for item in [area, project, routine] {
        assert_eq!(
            service.miss(&item.id, "2026-05-31", None).unwrap_err(),
            TodoError::Policy("Only tasks and events can be missed".to_string())
        );
        assert_eq!(
            service
                .postpone(&item.id, "2026-06-01", "2026-05-31", None)
                .unwrap_err(),
            TodoError::Policy("Only tasks and events can be postponed".to_string())
        );
    }
}

fn google_source() -> ExternalSource {
    ExternalSource {
        system: "google_calendar".to_string(),
        id: "primary/abc123".to_string(),
    }
}

fn linear_source(system: &str, id: &str) -> ExternalSource {
    ExternalSource {
        system: system.to_string(),
        id: id.to_string(),
    }
}

#[test]
fn propose_event_stores_external_source_in_metadata() {
    let mut service = TodoService::in_memory();
    let event = service
        .propose_event(ProposeEvent {
            title: "외부 일정".to_string(),
            actor: Actor::System,
            scheduled: Some("2026-07-14T10:00:00+09:00".to_string()),
            external_source: Some(google_source()),
            ..Default::default()
        })
        .unwrap();

    assert_eq!(
        event.metadata["external_source"],
        serde_json::json!({"system": "google_calendar", "id": "primary/abc123"})
    );
    assert_eq!(event.external_source(), Some(google_source()));
    let stored = service.get(&event.id).unwrap();
    assert_eq!(stored.external_source(), Some(google_source()));
}

#[test]
fn propose_task_and_project_store_external_source_in_metadata() {
    let mut service = TodoService::in_memory();
    let project_source = linear_source("linear_project", "proj-uuid-1");
    let task_source = linear_source("linear_issue", "issue-uuid-1");

    let project = service
        .propose_project_with_reason(
            ProposeProject {
                title: "Linear 프로젝트".to_string(),
                definition_of_done: Some("완료".to_string()),
                actor: Actor::System,
                external_source: Some(project_source.clone()),
                ..Default::default()
            },
            Some("linear_sync"),
        )
        .unwrap();
    let task = service
        .propose_task_with_reason(
            "Linear 이슈",
            ProposeTask {
                actor: Actor::System,
                project_id: Some(project.id.clone()),
                external_source: Some(task_source.clone()),
                ..Default::default()
            },
            Some("linear_sync"),
        )
        .unwrap();

    assert_eq!(
        project.metadata["external_source"],
        serde_json::json!({"system": "linear_project", "id": "proj-uuid-1"})
    );
    assert_eq!(project.external_source(), Some(project_source.clone()));
    assert_eq!(
        service.get(&project.id).unwrap().external_source(),
        Some(project_source)
    );

    assert_eq!(
        task.metadata["external_source"],
        serde_json::json!({"system": "linear_issue", "id": "issue-uuid-1"})
    );
    assert_eq!(task.external_source(), Some(task_source.clone()));
    assert_eq!(
        service.get(&task.id).unwrap().external_source(),
        Some(task_source)
    );
}

#[test]
fn propose_without_external_source_has_no_metadata_key() {
    let mut service = TodoService::in_memory();
    let event = service
        .propose_event(ProposeEvent {
            title: "내부 일정".to_string(),
            actor: Actor::User,
            scheduled: Some("2026-07-14".to_string()),
            ..Default::default()
        })
        .unwrap();
    let project = service
        .propose_project(ProposeProject {
            title: "내부 프로젝트".to_string(),
            definition_of_done: Some("완료".to_string()),
            actor: Actor::User,
            ..Default::default()
        })
        .unwrap();
    let task = service
        .propose_task(
            "내부 할 일",
            ProposeTask {
                actor: Actor::User,
                ..Default::default()
            },
        )
        .unwrap();

    for item in [event, project, task] {
        assert!(!item.metadata.contains_key("external_source"));
        assert_eq!(item.external_source(), None);
    }
}

#[test]
fn propose_rejects_blank_or_oversized_external_source_fields() {
    let mut service = TodoService::in_memory();
    let too_long = "a".repeat(1025);
    for (system, id) in [
        ("", "x"),
        ("google_calendar", " "),
        ("  ", ""),
        (too_long.as_str(), "x"),
        ("linear_issue", too_long.as_str()),
    ] {
        let source = ExternalSource {
            system: system.to_string(),
            id: id.to_string(),
        };
        let event_err = service
            .propose_event(ProposeEvent {
                title: "잘못된 출처".to_string(),
                actor: Actor::System,
                scheduled: Some("2026-07-14".to_string()),
                external_source: Some(source.clone()),
                ..Default::default()
            })
            .unwrap_err();
        assert!(
            matches!(event_err, TodoError::Validation(_)),
            "event {system:?}/{id:?}"
        );

        let project_err = service
            .propose_project(ProposeProject {
                title: "잘못된 프로젝트".to_string(),
                definition_of_done: Some("완료".to_string()),
                actor: Actor::System,
                external_source: Some(source.clone()),
                ..Default::default()
            })
            .unwrap_err();
        assert!(
            matches!(project_err, TodoError::Validation(_)),
            "project {system:?}/{id:?}"
        );

        let task_err = service
            .propose_task(
                "잘못된 할 일",
                ProposeTask {
                    actor: Actor::System,
                    external_source: Some(source),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(
            matches!(task_err, TodoError::Validation(_)),
            "task {system:?}/{id:?}"
        );
    }
}

#[test]
fn postpone_event_and_task_copy_external_source_to_follow_up() {
    let mut service = TodoService::in_memory();
    let event = service
        .propose_event(ProposeEvent {
            title: "가져온 일정".to_string(),
            actor: Actor::System,
            scheduled: Some("2026-05-31T10:00:00+09:00".to_string()),
            external_source: Some(google_source()),
            ..Default::default()
        })
        .unwrap();

    let (source, follow_up) = service
        .postpone(&event.id, "2026-06-01", "2026-05-31", None)
        .unwrap();

    assert_eq!(source.external_source(), Some(google_source()));
    assert_eq!(follow_up.external_source(), Some(google_source()));
    assert_eq!(follow_up.metadata["postponed_from"], event.id);

    let issue_source = linear_source("linear_issue", "issue-42");
    let task = service
        .propose_task(
            "가져온 이슈",
            ProposeTask {
                actor: Actor::System,
                scheduled: Some("2026-05-31".to_string()),
                external_source: Some(issue_source.clone()),
                ..Default::default()
            },
        )
        .unwrap();
    let (task_source, task_follow_up) = service
        .postpone(&task.id, "2026-06-01", "2026-05-31", None)
        .unwrap();
    assert_eq!(task_source.external_source(), Some(issue_source.clone()));
    assert_eq!(task_follow_up.external_source(), Some(issue_source));
}

#[test]
fn external_source_ignores_malformed_metadata() {
    let mut service = TodoService::in_memory();
    let mut event = service
        .propose_event(ProposeEvent {
            title: "형식 오류".to_string(),
            actor: Actor::User,
            scheduled: Some("2026-07-14".to_string()),
            ..Default::default()
        })
        .unwrap();
    event
        .metadata
        .insert("external_source".to_string(), serde_json::json!("oops"));
    assert_eq!(event.external_source(), None);
}

#[test]
fn system_can_reopen_completed_project_while_user_and_agent_cannot() {
    let mut service = TodoService::in_memory();
    let project = service
        .propose_project_with_reason(
            ProposeProject {
                title: "Linear 프로젝트".to_string(),
                definition_of_done: Some("완료".to_string()),
                actor: Actor::System,
                external_source: Some(linear_source("linear_project", "proj-reopen")),
                ..Default::default()
            },
            Some("linear_sync"),
        )
        .unwrap();
    let child_task = service
        .propose_task(
            "하위 이슈",
            ProposeTask {
                actor: Actor::System,
                project_id: Some(project.id.clone()),
                ..Default::default()
            },
        )
        .unwrap();

    let completed = service
        .complete_as(&project.id, Actor::System, Some("linear_sync"))
        .unwrap();
    assert_eq!(completed.status, ItemStatus::Completed);

    // User and Agent are still rejected.
    for actor in [Actor::User, Actor::Agent] {
        let error = service.reopen_as(&project.id, actor, None).unwrap_err();
        assert_eq!(
            error,
            TodoError::Policy("Only completed tasks and events can be reopened".to_string())
        );
    }

    // System can reopen completed Project without breaking project_id links.
    let reopened = service
        .reopen_as(&project.id, Actor::System, Some("linear_sync"))
        .unwrap();
    assert_eq!(reopened.status, ItemStatus::Active);
    assert!(reopened.completed_at.is_none());
    assert!(reopened.updated_at > completed.updated_at);
    assert_eq!(
        service.get(&child_task.id).unwrap().project_id.as_deref(),
        Some(project.id.as_str())
    );

    // Non-completed Project is rejected even for System.
    let active_err = service
        .reopen_as(&project.id, Actor::System, Some("linear_sync"))
        .unwrap_err();
    assert_eq!(
        active_err,
        TodoError::Policy("Cannot reopen project in status active".to_string())
    );

    let archived = service
        .archive_as(&project.id, Actor::System, Some("linear_sync"))
        .unwrap();
    assert_eq!(archived.status, ItemStatus::Archived);
    let archived_err = service
        .reopen_as(&project.id, Actor::System, Some("linear_sync"))
        .unwrap_err();
    assert_eq!(
        archived_err,
        TodoError::Policy("Cannot reopen project in status archived".to_string())
    );
}

#[test]
fn system_reopen_still_rejects_non_project_unsupported_item_types() {
    let mut service = TodoService::in_memory();
    let routine = service
        .propose_routine(ProposeRoutine {
            title: "루틴".to_string(),
            recurrence_rule: Some("daily".to_string()),
            ..Default::default()
        })
        .unwrap();
    service
        .complete_as(&routine.id, Actor::System, Some("linear_sync"))
        .unwrap();

    let error = service
        .reopen_as(&routine.id, Actor::System, Some("linear_sync"))
        .unwrap_err();
    assert_eq!(
        error,
        TodoError::Policy("Only completed tasks and events can be reopened".to_string())
    );
}
