use super::TodoService;
use crate::application::error::{TodoError, TodoResult};
use crate::domain::{
    Actor, EXTERNAL_SOURCE_KEY, ExternalSource, Horizon, ItemStatus, ItemType, TodoItem,
};

#[derive(Default)]
pub struct CreateArea {
    pub title: String,
    pub review_cycle: Option<String>,
    pub standard: Option<String>,
    pub note: Option<String>,
    pub tags: Vec<String>,
}

pub struct ProposeTask {
    pub actor: Actor,
    pub area: Option<String>,
    pub project_id: Option<String>,
    pub routine_id: Option<String>,
    pub due: Option<String>,
    pub scheduled: Option<String>,
    pub priority: Option<i64>,
    pub description: Option<String>,
    pub note: Option<String>,
    pub tags: Vec<String>,
    /// Stored as `metadata.external_source`; postpone follow-ups keep it.
    pub external_source: Option<ExternalSource>,
}

impl Default for ProposeTask {
    fn default() -> Self {
        Self {
            actor: Actor::Agent,
            area: None,
            project_id: None,
            routine_id: None,
            due: None,
            scheduled: None,
            priority: None,
            description: None,
            note: None,
            tags: Vec::new(),
            external_source: None,
        }
    }
}

pub struct ProposeProject {
    pub title: String,
    pub area: Option<String>,
    pub definition_of_done: Option<String>,
    pub outcome: Option<String>,
    pub due: Option<String>,
    pub actor: Actor,
    pub note: Option<String>,
    pub tags: Vec<String>,
    /// Stored as `metadata.external_source`.
    pub external_source: Option<ExternalSource>,
}

impl Default for ProposeProject {
    fn default() -> Self {
        Self {
            title: String::new(),
            area: None,
            definition_of_done: None,
            outcome: None,
            due: None,
            actor: Actor::Agent,
            note: None,
            tags: Vec::new(),
            external_source: None,
        }
    }
}

pub struct ProposeGoal {
    pub title: String,
    pub horizon: String,
    pub scheduled: String,
    pub parent_id: Option<String>,
    pub actor: Actor,
    pub note: Option<String>,
    pub tags: Vec<String>,
}

impl Default for ProposeGoal {
    fn default() -> Self {
        Self {
            title: String::new(),
            horizon: String::new(),
            scheduled: String::new(),
            parent_id: None,
            actor: Actor::Agent,
            note: None,
            tags: Vec::new(),
        }
    }
}

pub struct ProposeRoutine {
    pub title: String,
    pub area: Option<String>,
    pub project_id: Option<String>,
    pub description: Option<String>,
    pub priority: Option<i64>,
    pub actor: Actor,
    pub recurrence_rule: Option<String>,
    pub materialization_policy: String,
    pub future_occurrences: i64,
    pub note: Option<String>,
    pub tags: Vec<String>,
}

impl Default for ProposeRoutine {
    fn default() -> Self {
        Self {
            title: String::new(),
            area: None,
            project_id: None,
            description: None,
            priority: None,
            actor: Actor::Agent,
            recurrence_rule: None,
            materialization_policy: "single_open".to_string(),
            future_occurrences: crate::domain::DEFAULT_FUTURE_OCCURRENCES,
            note: None,
            tags: Vec::new(),
        }
    }
}

pub struct ProposeEvent {
    pub title: String,
    pub actor: Actor,
    pub scheduled: Option<String>,
    pub area: Option<String>,
    pub project_id: Option<String>,
    pub due: Option<String>,
    pub priority: Option<i64>,
    pub description: Option<String>,
    pub location: Option<String>,
    pub participants: Vec<String>,
    pub commitment_type: String,
    pub note: Option<String>,
    pub tags: Vec<String>,
    /// Stored as `metadata.external_source`; postpone follow-ups keep it.
    pub external_source: Option<ExternalSource>,
}

impl Default for ProposeEvent {
    fn default() -> Self {
        Self {
            title: String::new(),
            actor: Actor::Agent,
            scheduled: None,
            area: None,
            project_id: None,
            due: None,
            priority: None,
            description: None,
            location: None,
            participants: Vec::new(),
            commitment_type: "appointment".to_string(),
            note: None,
            tags: Vec::new(),
            external_source: None,
        }
    }
}

const MAX_EXTERNAL_SOURCE_FIELD_CHARS: usize = 1024;

fn external_source_value(source: ExternalSource) -> TodoResult<serde_json::Value> {
    let valid = |value: &str| {
        !value.trim().is_empty() && value.chars().count() <= MAX_EXTERNAL_SOURCE_FIELD_CHARS
    };
    if !valid(&source.system) || !valid(&source.id) {
        return Err(TodoError::Validation(
            "external_source requires a non-empty system and id".to_string(),
        ));
    }
    serde_json::to_value(source)
        .map_err(|error| TodoError::Internal(format!("failed to encode external_source: {error}")))
}

impl TodoService {
    pub fn create_area(&mut self, request: CreateArea) -> TodoResult<TodoItem> {
        super::policy::review_cycle(request.review_cycle.as_deref())?;
        let now = self.next_now();
        let mut item = TodoItem::new(
            self.next_id("area"),
            ItemType::Area,
            request.title,
            Actor::User,
            now,
        );
        item.status = ItemStatus::Active;
        item.review_cycle = request.review_cycle;
        item.standard = request.standard;
        item.note = request.note;
        item.tags = super::normalize_tags(request.tags);
        self.store_item_and_event(Actor::User, "create_area", None, item, None)
    }

    pub fn propose_task(
        &mut self,
        title: impl Into<String>,
        request: ProposeTask,
    ) -> TodoResult<TodoItem> {
        self.propose_task_with_reason(title, request, None)
    }

    /// [`Self::propose_task`] with an audit-history `reason`.
    pub fn propose_task_with_reason(
        &mut self,
        title: impl Into<String>,
        request: ProposeTask,
        reason: Option<&str>,
    ) -> TodoResult<TodoItem> {
        super::policy::priority(request.priority)?;
        super::policy::deprecated(request.description.as_deref(), None)?;
        let area_id = self.find_area(request.area)?;
        let project_id = self.ensure_relation(request.project_id, ItemType::Project, "Project")?;
        super::policy::deprecated(None, request.routine_id.as_deref())?;
        super::policy::date(request.due.as_deref(), "due", false)?;
        super::policy::date(request.scheduled.as_deref(), "scheduled", false)?;
        let external_source = request
            .external_source
            .map(external_source_value)
            .transpose()?;
        let now = self.next_now();
        let mut item = TodoItem::new_task(self.next_id("task"), title, request.actor, now);
        item.area_id = area_id;
        item.project_id = project_id;

        item.due = request.due;
        item.scheduled = request.scheduled;
        item.priority = request.priority;
        item.note = request.note;
        item.tags = super::normalize_tags(request.tags);
        if let Some(external_source) = external_source {
            item.metadata
                .insert(EXTERNAL_SOURCE_KEY.to_string(), external_source);
        }
        self.store_item_and_event(item.proposed_by, "propose_task", None, item, reason)
    }

    pub fn propose_project(&mut self, request: ProposeProject) -> TodoResult<TodoItem> {
        self.propose_project_with_reason(request, None)
    }

    /// [`Self::propose_project`] with an audit-history `reason`.
    pub fn propose_project_with_reason(
        &mut self,
        request: ProposeProject,
        reason: Option<&str>,
    ) -> TodoResult<TodoItem> {
        super::policy::date(request.due.as_deref(), "due", false)?;
        let definition_of_done = request
            .definition_of_done
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| TodoError::Policy("Project requires definition_of_done".to_owned()))?;
        let area_id = self.find_area(request.area)?;
        let external_source = request
            .external_source
            .map(external_source_value)
            .transpose()?;
        let now = self.next_now();
        let mut item = TodoItem::new(
            self.next_id("project"),
            ItemType::Project,
            request.title,
            request.actor,
            now,
        );
        item.area_id = area_id;
        item.definition_of_done = Some(definition_of_done);
        item.outcome = request.outcome;
        item.due = request.due;
        item.note = request.note;
        item.tags = super::normalize_tags(request.tags);
        if let Some(external_source) = external_source {
            item.metadata
                .insert(EXTERNAL_SOURCE_KEY.to_string(), external_source);
        }
        self.store_item_and_event(item.proposed_by, "propose_project", None, item, reason)
    }

    pub fn propose_goal(&mut self, request: ProposeGoal) -> TodoResult<TodoItem> {
        let horizon = request
            .horizon
            .parse::<Horizon>()
            .map_err(TodoError::Validation)?;
        let canonical = self.validate_goal_anchor(horizon, &request.scheduled)?;
        self.validate_goal_nesting(request.parent_id.as_deref(), horizon, None)?;

        let now = self.next_now();
        let mut item = TodoItem::new(
            self.next_id("goal"),
            ItemType::Goal,
            request.title,
            request.actor,
            now,
        );
        item.horizon = Some(horizon.as_str().to_string());
        item.scheduled = Some(canonical);
        item.parent_id = request.parent_id;
        item.note = request.note;
        item.tags = super::normalize_tags(request.tags);
        self.store_item_and_event(item.proposed_by, "propose_goal", None, item, None)
    }

    pub fn propose_routine(&mut self, request: ProposeRoutine) -> TodoResult<TodoItem> {
        let recurrence_rule = request
            .recurrence_rule
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| TodoError::Policy("Routine requires recurrence_rule".to_owned()))?;
        let now = self.next_now();
        let recurrence_rule = super::policy::recurrence(&recurrence_rule, now.date())?;
        if !matches!(
            request.materialization_policy.as_str(),
            "single_open" | "per_occurrence"
        ) {
            return Err(TodoError::Policy(format!(
                "Unsupported materialization_policy: {}",
                request.materialization_policy
            )));
        }
        let future_occurrences = super::validate_future_occurrences(request.future_occurrences)?;
        super::policy::priority(request.priority)?;
        super::policy::deprecated(request.description.as_deref(), None)?;
        let area_id = self.find_area(request.area)?;
        let project_id = self.ensure_relation(request.project_id, ItemType::Project, "Project")?;
        let mut item = TodoItem::new(
            self.next_id("rtn"),
            ItemType::Routine,
            request.title,
            request.actor,
            now,
        );
        item.area_id = area_id;
        item.project_id = project_id;
        item.priority = request.priority;
        item.recurrence_rule = Some(recurrence_rule);
        item.materialization_policy = request.materialization_policy;
        item.future_occurrences = future_occurrences;
        item.note = request.note;
        item.tags = super::normalize_tags(request.tags);
        self.store_item_and_event(item.proposed_by, "propose_routine", None, item, None)
    }

    pub fn propose_event(&mut self, request: ProposeEvent) -> TodoResult<TodoItem> {
        self.propose_event_with_reason(request, None)
    }

    /// [`Self::propose_event`] with an audit-history `reason`.
    pub fn propose_event_with_reason(
        &mut self,
        request: ProposeEvent,
        reason: Option<&str>,
    ) -> TodoResult<TodoItem> {
        let scheduled = request
            .scheduled
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| TodoError::Policy("Event requires scheduled time".to_string()))?;
        super::policy::priority(request.priority)?;
        super::policy::deprecated(request.description.as_deref(), None)?;
        let area_id = self.find_area(request.area)?;
        let project_id = self.ensure_relation(request.project_id, ItemType::Project, "Project")?;
        super::policy::date(Some(&scheduled), "scheduled", true)?;
        super::policy::date(request.due.as_deref(), "due", false)?;
        let external_source = request
            .external_source
            .map(external_source_value)
            .transpose()?;
        let now = self.next_now();
        let mut item = TodoItem::new(
            self.next_id("evt"),
            ItemType::Event,
            request.title,
            request.actor,
            now,
        );
        item.area_id = area_id;
        item.project_id = project_id;
        item.due = request.due;
        item.scheduled = Some(scheduled);
        item.priority = request.priority;
        item.note = request.note;
        item.metadata.insert(
            "commitment_type".to_string(),
            serde_json::Value::String(request.commitment_type),
        );
        item.metadata.insert(
            "schedule_kind".to_string(),
            serde_json::Value::String("external_commitment".to_string()),
        );
        item.tags = super::normalize_tags(request.tags);
        if let Some(location) = request.location {
            item.metadata
                .insert("location".to_string(), serde_json::Value::String(location));
        }
        if !request.participants.is_empty() {
            item.metadata.insert(
                "participants".to_string(),
                serde_json::Value::Array(
                    request
                        .participants
                        .into_iter()
                        .map(serde_json::Value::String)
                        .collect(),
                ),
            );
        }
        if let Some(external_source) = external_source {
            item.metadata
                .insert(EXTERNAL_SOURCE_KEY.to_string(), external_source);
        }
        self.store_item_and_event(item.proposed_by, "propose_event", None, item, reason)
    }
}
