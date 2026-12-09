use super::{ItemEventWrite, TodoService, format_time, generated_by_routine, parse_day};
use crate::application::error::{TodoError, TodoResult};
use crate::domain::{Actor, ItemStatus, ItemType, TodoItem, terminal_status};

struct MissedSourcePreparation<'a> {
    source: TodoItem,
    follow_up_id: Option<String>,
    writes: Vec<ItemEventWrite<'a>>,
}

impl TodoService {
    pub fn pause(&mut self, item_id: &str, reason: Option<&str>) -> TodoResult<TodoItem> {
        self.pause_as(item_id, Actor::User, reason)
    }

    /// [`Self::pause`] recorded in the audit history as `actor`.
    pub fn pause_as(
        &mut self,
        item_id: &str,
        actor: Actor,
        reason: Option<&str>,
    ) -> TodoResult<TodoItem> {
        let mut item = self.get(item_id)?;
        let before = Some(serde_json::to_value(&item).map_err(|error| {
            TodoError::Internal(format!("failed to snapshot item before pause: {error}"))
        })?);
        if matches!(item.item_type, ItemType::Area | ItemType::Task) {
            return Err(TodoError::Policy(
                "pause is unsupported for area and task items".to_string(),
            ));
        }
        if terminal_status(item.status) {
            return Err(TodoError::Policy(format!(
                "Cannot pause terminal item: {}",
                item.status.as_str()
            )));
        }

        let now = self.next_now();
        item.status = ItemStatus::Paused;
        item.updated_at = now;
        let paused = self.store_item_and_event(actor, "pause", before, item, reason)?;
        if paused.item_type == ItemType::Routine {
            self.cascade_routine_generated_tasks(
                actor,
                &paused.id,
                ItemStatus::Waiting,
                "routine_pause_generated_task",
                reason,
                None,
            )?;
        }
        Ok(paused)
    }

    pub fn resume(&mut self, item_id: &str, reason: Option<&str>) -> TodoResult<TodoItem> {
        self.resume_as(item_id, Actor::User, reason)
    }

    /// [`Self::resume`] recorded in the audit history as `actor`.
    pub fn resume_as(
        &mut self,
        item_id: &str,
        actor: Actor,
        reason: Option<&str>,
    ) -> TodoResult<TodoItem> {
        let mut item = self.get(item_id)?;
        let before = Some(serde_json::to_value(&item).map_err(|error| {
            TodoError::Internal(format!("failed to snapshot item before resume: {error}"))
        })?);
        if item.item_type == ItemType::Area {
            return Err(TodoError::Policy(
                "Areas are ongoing and are active at creation; do not resume them".to_string(),
            ));
        }
        if terminal_status(item.status) {
            return Err(TodoError::Policy(format!(
                "Cannot resume terminal item: {}",
                item.status.as_str()
            )));
        }
        if item.status != ItemStatus::Paused {
            return Err(TodoError::Policy(format!(
                "Cannot resume item in status {}",
                item.status.as_str()
            )));
        }
        if item.item_type == ItemType::Routine && item.recurrence_rule.is_none() {
            return Err(TodoError::Policy(
                "Routine requires recurrence_rule before resume".to_string(),
            ));
        }

        let now = self.next_now();
        item.status = ItemStatus::Active;
        item.updated_at = now;
        let resumed = self.store_item_and_event(actor, "resume", before, item, reason)?;
        if resumed.item_type == ItemType::Routine {
            self.cascade_routine_generated_tasks(
                actor,
                &resumed.id,
                ItemStatus::Active,
                "routine_resume_generated_task",
                reason,
                Some(ItemStatus::Waiting),
            )?;
            self.fill_routine_to_target(&resumed.id, resumed.updated_at.date())?;
            return self.get(&resumed.id);
        }
        Ok(resumed)
    }

    pub fn postpone(
        &mut self,
        item_id: &str,
        target_date: &str,
        today: &str,
        reason: Option<&str>,
    ) -> TodoResult<(TodoItem, TodoItem)> {
        let target_date = parse_day(target_date)?;
        let today = parse_day(today)?;
        let overdue = target_date == today
            && self
                .get(item_id)?
                .scheduled
                .as_deref()
                .and_then(|value| value.get(..10))
                .and_then(|value| parse_day(value).ok())
                .is_some_and(|scheduled| scheduled < today);
        if target_date < today || (target_date == today && !overdue) {
            return Err(TodoError::Validation(
                "Postpone target date must be later than today unless the source is overdue"
                    .to_string(),
            ));
        }

        let mut preparation =
            self.prepare_missed_source(item_id, today, "postpone", reason, true)?;
        let mut follow_up = preparation.source.clone();
        follow_up.id = preparation
            .follow_up_id
            .take()
            .expect("postpone preparation must create a follow-up id");
        let now = preparation.source.updated_at;

        follow_up.status = ItemStatus::Active;
        follow_up.scheduled = Some(target_date.to_string());
        follow_up.routine_id = None;
        follow_up.occurrence_key = None;
        follow_up.completed_at = None;
        follow_up.archived_at = None;
        follow_up.last_materialized_at = None;
        follow_up.created_at = now;
        follow_up.updated_at = now;
        follow_up.metadata.remove("generated_by");
        follow_up.metadata.remove("postponed_to");
        follow_up.metadata.insert(
            "postponed_from".to_string(),
            serde_json::Value::String(preparation.source.id.clone()),
        );

        preparation.writes.insert(
            1,
            (Actor::User, "postpone_follow_up", None, follow_up, reason),
        );
        let stored = self.store_items_and_events(preparation.writes)?;
        let source = stored[0].clone();
        let follow_up = stored[1].clone();
        Ok((source, follow_up))
    }

    pub fn miss(
        &mut self,
        item_id: &str,
        today: &str,
        reason: Option<&str>,
    ) -> TodoResult<TodoItem> {
        let today = parse_day(today)?;
        let preparation = self.prepare_missed_source(item_id, today, "miss", reason, false)?;
        Ok(self.store_items_and_events(preparation.writes)?.remove(0))
    }

    fn prepare_missed_source<'a>(
        &mut self,
        item_id: &str,
        today: time::Date,
        action: &'a str,
        reason: Option<&'a str>,
        create_follow_up: bool,
    ) -> TodoResult<MissedSourcePreparation<'a>> {
        let mut source = self.get(item_id)?;
        let (unsupported_message, status_verb) = match action {
            "miss" => ("Only tasks and events can be missed", "miss"),
            "postpone" => ("Only tasks and events can be postponed", "postpone"),
            _ => unreachable!("missed source preparation only supports miss and postpone"),
        };
        if !matches!(source.item_type, ItemType::Task | ItemType::Event) {
            return Err(TodoError::Policy(unsupported_message.to_string()));
        }
        if source.status != ItemStatus::Active {
            return Err(TodoError::Policy(format!(
                "Cannot {status_verb} item in status {}",
                source.status.as_str()
            )));
        }

        let follow_up_id = create_follow_up.then(|| {
            self.next_id(match source.item_type {
                ItemType::Task => "task",
                ItemType::Event => "evt",
                _ => unreachable!("missed source item type checked above"),
            })
        });
        let before = Some(serde_json::to_value(&source).map_err(|error| {
            TodoError::Internal(format!("failed to snapshot item before {action}: {error}"))
        })?);
        let now = self.next_now();
        source.status = ItemStatus::Missed;
        source.archived_at = None;
        source.updated_at = now;
        if let Some(follow_up_id) = &follow_up_id {
            source.metadata.insert(
                "postponed_to".to_string(),
                serde_json::Value::String(follow_up_id.clone()),
            );
        }

        let mut writes = vec![(Actor::User, action, before, source.clone(), reason)];
        writes.extend(self.prepare_missed_routine_writes(&source, today, reason)?);
        Ok(MissedSourcePreparation {
            source,
            follow_up_id,
            writes,
        })
    }

    pub fn complete(&mut self, item_id: &str, reason: Option<&str>) -> TodoResult<TodoItem> {
        self.complete_as(item_id, Actor::User, reason)
    }

    /// [`Self::complete`] recorded in the audit history as `actor`.
    pub fn complete_as(
        &mut self,
        item_id: &str,
        actor: Actor,
        reason: Option<&str>,
    ) -> TodoResult<TodoItem> {
        let mut item = self.get(item_id)?;
        let before = Some(serde_json::to_value(&item).map_err(|error| {
            TodoError::Internal(format!("failed to snapshot item before complete: {error}"))
        })?);
        if item.item_type == ItemType::Area {
            return Err(TodoError::Policy(
                "Areas cannot be completed; archive them".to_string(),
            ));
        }
        if terminal_status(item.status) {
            return Err(TodoError::Policy(format!(
                "Already terminal: {}",
                item.status.as_str()
            )));
        }

        let now = self.next_now();
        item.status = ItemStatus::Completed;
        item.completed_at = Some(now);
        item.updated_at = now;
        let item = self.store_item_and_event(actor, "complete", before, item, reason)?;
        self.record_generated_task_occurrence(&item, actor, reason)?;
        if let (true, Some(routine_id)) = (generated_by_routine(&item), item.routine_id.as_deref())
        {
            self.fill_routine_to_target(routine_id, item.updated_at.date())?;
        }
        Ok(item)
    }

    pub fn reopen(&mut self, item_id: &str, reason: Option<&str>) -> TodoResult<TodoItem> {
        self.reopen_as(item_id, Actor::User, reason)
    }

    /// [`Self::reopen`] recorded in the audit history as `actor`.
    ///
    /// `Actor::System` may also reopen completed [`ItemType::Project`] items so external
    /// sync sources can reopen a project without breaking `project_id` links.
    pub fn reopen_as(
        &mut self,
        item_id: &str,
        actor: Actor,
        reason: Option<&str>,
    ) -> TodoResult<TodoItem> {
        let mut item = self.get(item_id)?;
        let before = Some(serde_json::to_value(&item).map_err(|error| {
            TodoError::Internal(format!("failed to snapshot item before reopen: {error}"))
        })?);
        let allowed = matches!(item.item_type, ItemType::Task | ItemType::Event)
            || (actor == Actor::System && item.item_type == ItemType::Project);
        if !allowed {
            return Err(TodoError::Policy(
                "Only completed tasks and events can be reopened".to_string(),
            ));
        }
        if item.status != ItemStatus::Completed {
            return Err(TodoError::Policy(format!(
                "Cannot reopen {} in status {}",
                item.item_type.as_str(),
                item.status.as_str()
            )));
        }

        let now = self.next_now();
        item.status = ItemStatus::Active;
        item.completed_at = None;
        item.updated_at = now;
        self.store_item_and_event(actor, "reopen", before, item, reason)
    }

    pub fn archive(&mut self, item_id: &str, reason: Option<&str>) -> TodoResult<TodoItem> {
        self.archive_as(item_id, Actor::User, reason)
    }

    /// [`Self::archive`] recorded in the audit history as `actor`.
    pub fn archive_as(
        &mut self,
        item_id: &str,
        actor: Actor,
        reason: Option<&str>,
    ) -> TodoResult<TodoItem> {
        let archived =
            self.set_terminal_status(item_id, ItemStatus::Archived, "archive", actor, reason)?;
        self.record_generated_task_occurrence(&archived, actor, reason)?;
        if archived.item_type == ItemType::Routine {
            self.cascade_routine_generated_tasks(
                actor,
                &archived.id,
                ItemStatus::Archived,
                "routine_archive_generated_task",
                reason,
                None,
            )?;
            return self.get(&archived.id);
        }
        Ok(archived)
    }

    pub(super) fn cascade_routine_generated_tasks(
        &mut self,
        actor: Actor,
        routine_id: &str,
        status: ItemStatus,
        action: &str,
        reason: Option<&str>,
        from_status: Option<ItemStatus>,
    ) -> TodoResult<Vec<TodoItem>> {
        let tasks = self.generated_tasks_for_routine(routine_id)?;
        let mut changed = Vec::new();
        for task in tasks {
            if terminal_status(task.status) {
                continue;
            }
            if from_status.is_some_and(|expected| task.status != expected) {
                continue;
            }
            changed.push(self.transition_generated_task(actor, task, status, action, reason)?);
        }
        Ok(changed)
    }

    pub(super) fn transition_generated_task(
        &mut self,
        actor: Actor,
        mut task: TodoItem,
        status: ItemStatus,
        action: &str,
        reason: Option<&str>,
    ) -> TodoResult<TodoItem> {
        let before = Some(serde_json::to_value(&task).map_err(|error| {
            TodoError::Internal(format!("failed to snapshot item before {action}: {error}"))
        })?);
        let now = self.next_now();
        task.status = status;
        task.updated_at = now;
        if terminal_status(status) {
            task.archived_at = Some(now);
            if status == ItemStatus::Completed {
                task.completed_at = Some(now);
            }
        }
        let task = self.store_item_and_event(actor, action, before, task, reason)?;
        self.record_generated_task_occurrence(&task, actor, reason)?;
        Ok(task)
    }

    pub(super) fn record_generated_task_occurrence(
        &mut self,
        task: &TodoItem,
        actor: Actor,
        reason: Option<&str>,
    ) -> TodoResult<()> {
        let Some((before, routine)) = self.prepare_generated_task_occurrence(task)? else {
            return Ok(());
        };
        self.store_item_and_event(
            actor,
            &format!("routine_occurrence_{}", task.status.as_str()),
            before,
            routine,
            reason,
        )?;
        Ok(())
    }

    pub(super) fn prepare_generated_task_occurrence(
        &mut self,
        task: &TodoItem,
    ) -> TodoResult<Option<(Option<serde_json::Value>, TodoItem)>> {
        if task.item_type != ItemType::Task
            || task.routine_id.is_none()
            || task.occurrence_key.is_none()
            || !generated_by_routine(task)
        {
            return Ok(None);
        }
        let routine_id = task.routine_id.as_ref().expect("checked routine_id");
        let occurrence_key = task
            .occurrence_key
            .as_ref()
            .expect("checked occurrence_key")
            .clone();
        let mut routine = self.get(routine_id)?;
        let before = Some(serde_json::to_value(&routine).map_err(|error| {
            TodoError::Internal(format!(
                "failed to snapshot routine before occurrence update: {error}"
            ))
        })?);
        let mut metadata = routine.metadata.clone();
        let mut occurrences = metadata
            .remove("occurrences")
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default();
        let mut occurrence = serde_json::Map::new();
        occurrence.insert(
            "status".to_string(),
            serde_json::Value::String(task.status.as_str().to_string()),
        );
        occurrence.insert(
            "task_id".to_string(),
            serde_json::Value::String(task.id.clone()),
        );
        occurrence.insert(
            "at".to_string(),
            serde_json::Value::String(format_time(task.updated_at)?),
        );
        if let Some(scheduled) = &task.scheduled {
            occurrence.insert(
                "scheduled".to_string(),
                serde_json::Value::String(scheduled.clone()),
            );
        }
        occurrences.insert(
            occurrence_key.clone(),
            serde_json::Value::Object(occurrence.clone()),
        );
        let mut last_occurrence = occurrence;
        last_occurrence.insert(
            "occurrence_key".to_string(),
            serde_json::Value::String(occurrence_key),
        );
        metadata.insert(
            "occurrences".to_string(),
            serde_json::Value::Object(occurrences),
        );
        metadata.insert(
            "last_occurrence".to_string(),
            serde_json::Value::Object(last_occurrence),
        );
        routine.metadata = metadata;
        routine.updated_at = self.next_now();
        Ok(Some((before, routine)))
    }
}
