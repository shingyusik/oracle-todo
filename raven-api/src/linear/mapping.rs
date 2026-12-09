//! Pure mapping from Linear projects/issues to Raven projects/tasks,
//! scope checks, tag delta-merging, and base-hash tracking for user-edited fields.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::client::{LinearIssue, LinearProject};
use super::storage::{AssigneeFilter, LinearSettings, TitleFormat};

pub const EXTERNAL_SYSTEM_PROJECT: &str = "linear_project";
pub const EXTERNAL_SYSTEM_ISSUE: &str = "linear_issue";

pub const REASON_SYNC: &str = "linear_sync";
pub const REASON_ARCHIVED: &str = "linear_archived";
pub const REASON_CANCELED: &str = "linear_canceled";
pub const REASON_OUT_OF_SCOPE: &str = "linear_out_of_scope";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetProjectStatus {
    Active,
    Paused,
    Completed,
    Archived(&'static str),
}

impl TargetProjectStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Archived(_))
    }

    pub fn is_open(self) -> bool {
        matches!(self, Self::Active | Self::Paused)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetIssueStatus {
    Active,
    Completed,
    Archived(&'static str),
}

impl TargetIssueStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Archived(_))
    }

    pub fn is_open(self) -> bool {
        matches!(self, Self::Active)
    }
}

/// Stored in `links.base_hashes` to detect user edits to fields Raven allows
/// users to customize (currently `definition_of_done` on projects).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseHashes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dod: Option<String>,
}

impl BaseHashes {
    pub fn parse(raw: &str) -> Self {
        serde_json::from_str(raw).unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_owned())
    }
}

pub fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Returns true if the current Raven `definition_of_done` still matches the last-synced
/// hash (or is empty/absent), meaning Linear may safely overwrite it without clobbering
/// a user edit.
pub fn dod_matches_base(current_dod: Option<&str>, base: &BaseHashes) -> bool {
    let Some(expected_hash) = base.dod.as_deref() else {
        return false;
    };
    let Some(current) = current_dod else {
        return true;
    };
    sha256_hex(current) == expected_hash
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappedProject {
    pub title: String,
    pub definition_of_done: String,
    pub dod_hash: String,
    pub due: Option<String>,
    pub note: String,
    pub status: TargetProjectStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedProjectInfo {
    pub raven_item_id: String,
    pub is_terminal: bool,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappedIssue {
    pub title: String,
    pub note: String,
    pub due: Option<String>,
    pub priority: Option<i64>,
    pub project_id: Option<String>,
    pub linear_labels: Vec<String>,
    pub status: TargetIssueStatus,
}

/// Validates and trims an ISO `YYYY-MM-DD` date string.
pub fn sanitize_date(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.len() == 10
        && trimmed.as_bytes()[4] == b'-'
        && trimmed.as_bytes()[7] == b'-'
        && trimmed
            .bytes()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

/// Maps Linear priority (0..=4) to Raven priority (`Option<i64>`).
/// 0 (no priority) -> None; 1 (Urgent) -> 1; 2 (High) -> 3; 3 (Medium) -> 5; 4 (Low) -> 8.
pub fn map_priority(priority: i32) -> Option<i64> {
    match priority {
        1 => Some(1),
        2 => Some(3),
        3 => Some(5),
        4 => Some(8),
        _ => None,
    }
}

pub fn map_project_status(project: &LinearProject) -> TargetProjectStatus {
    if project.archived_at.is_some() || project.trashed {
        return TargetProjectStatus::Archived(REASON_ARCHIVED);
    }
    let kind = project
        .status
        .as_ref()
        .map(|s| s.kind.as_str())
        .or(project.state.as_deref())
        .unwrap_or("started")
        .trim()
        .to_ascii_lowercase();
    match kind.as_str() {
        "canceled" | "cancelled" => TargetProjectStatus::Archived(REASON_CANCELED),
        "completed" => TargetProjectStatus::Completed,
        "backlog" | "planned" | "paused" => TargetProjectStatus::Paused,
        _ => TargetProjectStatus::Active,
    }
}

pub fn map_issue_status(issue: &LinearIssue) -> TargetIssueStatus {
    if issue.archived_at.is_some() || issue.trashed {
        return TargetIssueStatus::Archived(REASON_ARCHIVED);
    }
    let kind = issue
        .state
        .as_ref()
        .map(|s| s.kind.trim().to_ascii_lowercase())
        .unwrap_or_default();
    match kind.as_str() {
        "canceled" | "cancelled" => TargetIssueStatus::Archived(REASON_CANCELED),
        "completed" => TargetIssueStatus::Completed,
        _ => TargetIssueStatus::Active,
    }
}

/// True if a Linear project falls inside the user's configured sync scope.
pub fn project_in_scope(project: &LinearProject, settings: &LinearSettings) -> bool {
    if settings.team_ids.is_empty() {
        return false;
    }
    let in_team = project
        .team_ids
        .iter()
        .any(|t| settings.team_ids.iter().any(|s| s == t));
    if !in_team {
        return false;
    }
    if !settings.project_ids.is_empty() && !settings.project_ids.iter().any(|p| p == &project.id) {
        return false;
    }
    true
}

/// True if a Linear issue falls inside the user's configured sync scope.
pub fn issue_in_scope(
    issue: &LinearIssue,
    settings: &LinearSettings,
    viewer_id: Option<&str>,
) -> bool {
    if settings.team_ids.is_empty() {
        return false;
    }
    let in_team = issue
        .team_id
        .as_deref()
        .is_some_and(|t| settings.team_ids.iter().any(|s| s == t));
    if !in_team {
        return false;
    }
    if settings.assignee_filter == AssigneeFilter::Me {
        let Some(viewer) = viewer_id else {
            return false;
        };
        if issue.assignee_id.as_deref() != Some(viewer) {
            return false;
        }
    }
    if !settings.project_ids.is_empty() {
        let in_project = issue
            .project_id
            .as_deref()
            .is_some_and(|p| settings.project_ids.iter().any(|s| s == p));
        if !in_project {
            return false;
        }
    }
    if let Some(state) = &issue.state {
        let kind = state.kind.trim().to_ascii_lowercase();
        if kind == "backlog" && !settings.include_backlog {
            return false;
        }
        if kind == "triage" && !settings.include_triage {
            return false;
        }
    }
    true
}

pub fn map_project(project: &LinearProject, settings: &LinearSettings) -> MappedProject {
    let title = {
        let trimmed = project.name.trim();
        if trimmed.is_empty() {
            project.id.clone()
        } else {
            trimmed.to_owned()
        }
    };
    let definition_of_done = project
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Synced from Linear project ({})", project.url));
    let dod_hash = sha256_hex(&definition_of_done);
    let due = sanitize_date(project.target_date.as_deref());
    let mut note = format!("Linear: {}", project.url);
    if settings.sync_description
        && let Some(desc) = project
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        note.push_str("\n\n");
        note.push_str(desc);
    }
    MappedProject {
        title,
        definition_of_done,
        dod_hash,
        due,
        note,
        status: map_project_status(project),
    }
}

pub fn normalize_labels(raw: &[String]) -> Vec<String> {
    let mut set = BTreeSet::new();
    for label in raw {
        let normalized = label.trim().to_lowercase();
        if !normalized.is_empty() {
            set.insert(normalized);
        }
    }
    set.into_iter().collect()
}

/// Delta-merges Linear labels against `prev_synced_labels` so user-added Raven tags
/// are preserved while added/removed Linear labels are reflected.
pub fn merge_tags(
    current_raven_tags: &[String],
    prev_synced_labels: &[String],
    next_linear_labels: &[String],
) -> Vec<String> {
    let prev: BTreeSet<String> = prev_synced_labels
        .iter()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let mut merged: BTreeSet<String> = current_raven_tags
        .iter()
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty() && !prev.contains(t))
        .collect();
    for label in next_linear_labels {
        let normalized = label.trim().to_lowercase();
        if !normalized.is_empty() {
            merged.insert(normalized);
        }
    }
    merged.into_iter().collect()
}

pub fn map_issue(
    issue: &LinearIssue,
    settings: &LinearSettings,
    linked_project: Option<&LinkedProjectInfo>,
) -> MappedIssue {
    let raw_title = issue.title.trim();
    let base_title = if raw_title.is_empty() {
        issue.identifier.as_str()
    } else {
        raw_title
    };
    let title = match settings.title_format {
        TitleFormat::IdentifierPrefix => format!("[{}] {base_title}", issue.identifier),
        TitleFormat::Plain => base_title.to_owned(),
    };
    let state_name = issue
        .state
        .as_ref()
        .map(|s| s.name.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown");
    let mut note = format!(
        "Linear: {} ({})\nState: {}",
        issue.url, issue.identifier, state_name
    );
    let project_id = match linked_project {
        Some(proj) if !proj.is_terminal => Some(proj.raven_item_id.clone()),
        Some(proj) => {
            note.push_str(&format!("\nLinear Project: {} (terminal)", proj.title));
            None
        }
        None => None,
    };
    if settings.sync_description
        && let Some(desc) = issue
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        note.push_str("\n\n");
        note.push_str(desc);
    }
    let linear_labels = normalize_labels(
        &issue
            .labels
            .iter()
            .map(|l| l.name.clone())
            .collect::<Vec<_>>(),
    );
    MappedIssue {
        title,
        note,
        due: sanitize_date(issue.due_date.as_deref()),
        priority: map_priority(issue.priority),
        project_id,
        linear_labels,
        status: map_issue_status(issue),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linear::client::{LinearLabel, LinearProjectStatus, LinearWorkflowState};

    fn sample_project() -> LinearProject {
        LinearProject {
            id: "proj-1".into(),
            name: "  Q4 Launch  ".into(),
            summary: Some("  Ship v2 to prod  ".into()),
            description: Some("Detailed spec".into()),
            url: "https://linear.app/acme/project/q4-launch".into(),
            target_date: Some("2026-12-31".into()),
            status: Some(LinearProjectStatus {
                id: "st-1".into(),
                name: "In Progress".into(),
                kind: "started".into(),
            }),
            state: Some("started".into()),
            updated_at: "2026-12-09T00:00:00Z".into(),
            archived_at: None,
            trashed: false,
            team_ids: vec!["team-1".into()],
        }
    }

    fn sample_issue() -> LinearIssue {
        LinearIssue {
            id: "iss-1".into(),
            identifier: "ENG-42".into(),
            title: "Fix login race".into(),
            description: Some("Repro steps here".into()),
            url: "https://linear.app/acme/issue/ENG-42".into(),
            priority: 2,
            due_date: Some("2026-12-15".into()),
            state: Some(LinearWorkflowState {
                id: "ws-1".into(),
                name: "In Progress".into(),
                kind: "started".into(),
            }),
            project_id: Some("proj-1".into()),
            team_id: Some("team-1".into()),
            assignee_id: Some("user-1".into()),
            labels: vec![
                LinearLabel {
                    id: "l1".into(),
                    name: "Bug".into(),
                },
                LinearLabel {
                    id: "l2".into(),
                    name: "Backend".into(),
                },
            ],
            updated_at: "2026-12-09T00:00:00Z".into(),
            archived_at: None,
            trashed: false,
        }
    }

    #[test]
    fn maps_project_fields_and_statuses() {
        let settings = LinearSettings::default();
        let proj = sample_project();
        let mapped = map_project(&proj, &settings);
        assert_eq!(mapped.title, "Q4 Launch");
        assert_eq!(mapped.definition_of_done, "Ship v2 to prod");
        assert_eq!(mapped.due.as_deref(), Some("2026-12-31"));
        assert_eq!(
            mapped.note,
            "Linear: https://linear.app/acme/project/q4-launch\n\nDetailed spec"
        );
        assert_eq!(mapped.status, TargetProjectStatus::Active);

        // Fallback definition_of_done when summary is empty.
        let mut no_summary = proj.clone();
        no_summary.summary = Some("   ".into());
        let mapped_fallback = map_project(&no_summary, &settings);
        assert_eq!(
            mapped_fallback.definition_of_done,
            "Synced from Linear project (https://linear.app/acme/project/q4-launch)"
        );

        // Status transitions.
        let mut paused = proj.clone();
        paused.status.as_mut().unwrap().kind = "planned".into();
        assert_eq!(map_project_status(&paused), TargetProjectStatus::Paused);

        let mut completed = proj.clone();
        completed.status.as_mut().unwrap().kind = "completed".into();
        assert_eq!(
            map_project_status(&completed),
            TargetProjectStatus::Completed
        );

        let mut canceled = proj.clone();
        canceled.status.as_mut().unwrap().kind = "canceled".into();
        assert_eq!(
            map_project_status(&canceled),
            TargetProjectStatus::Archived(REASON_CANCELED)
        );

        let mut archived = proj.clone();
        archived.archived_at = Some("2026-12-09T01:00:00Z".into());
        assert_eq!(
            map_project_status(&archived),
            TargetProjectStatus::Archived(REASON_ARCHIVED)
        );
    }

    #[test]
    fn maps_issue_fields_priorities_titles_and_terminal_project() {
        assert_eq!(map_priority(0), None);
        assert_eq!(map_priority(1), Some(1));
        assert_eq!(map_priority(2), Some(3));
        assert_eq!(map_priority(3), Some(5));
        assert_eq!(map_priority(4), Some(8));

        let mut settings = LinearSettings::default();
        let issue = sample_issue();
        let active_proj = LinkedProjectInfo {
            raven_item_id: "proj_raven_1".into(),
            is_terminal: false,
            title: "Q4 Launch".into(),
        };
        let mapped = map_issue(&issue, &settings, Some(&active_proj));
        assert_eq!(mapped.title, "[ENG-42] Fix login race");
        assert_eq!(mapped.project_id.as_deref(), Some("proj_raven_1"));
        assert_eq!(mapped.priority, Some(3));
        assert_eq!(mapped.due.as_deref(), Some("2026-12-15"));
        assert_eq!(mapped.linear_labels, vec!["backend", "bug"]);
        assert!(mapped.note.contains("State: In Progress"));
        assert!(mapped.note.contains("Repro steps here"));

        // Plain title format & sync_description = false & terminal project.
        settings.title_format = TitleFormat::Plain;
        settings.sync_description = false;
        let terminal_proj = LinkedProjectInfo {
            raven_item_id: "proj_raven_1".into(),
            is_terminal: true,
            title: "Q4 Launch".into(),
        };
        let mapped2 = map_issue(&issue, &settings, Some(&terminal_proj));
        assert_eq!(mapped2.title, "Fix login race");
        assert_eq!(mapped2.project_id, None);
        assert!(
            mapped2
                .note
                .contains("Linear Project: Q4 Launch (terminal)")
        );
        assert!(!mapped2.note.contains("Repro steps here"));
    }

    #[test]
    fn delta_merges_tags_preserving_user_tags() {
        let current = vec!["bug".into(), "my-custom".into(), "old-label".into()];
        let prev_synced = vec!["bug".into(), "old-label".into()];
        let next_linear = vec!["bug".into(), "urgent".into()];
        assert_eq!(
            merge_tags(&current, &prev_synced, &next_linear),
            vec!["bug", "my-custom", "urgent"]
        );
    }

    #[test]
    fn dod_hash_detects_user_edits() {
        let hash = sha256_hex("Original summary");
        let base = BaseHashes { dod: Some(hash) };
        assert!(dod_matches_base(Some("Original summary"), &base));
        assert!(!dod_matches_base(Some("User edited DoD"), &base));
    }

    #[test]
    fn scope_checks_respect_team_assignee_project_and_workflow_filters() {
        let mut settings = LinearSettings {
            team_ids: vec!["team-1".into()],
            assignee_filter: AssigneeFilter::Me,
            ..Default::default()
        };
        let mut issue = sample_issue();
        assert!(issue_in_scope(&issue, &settings, Some("user-1")));
        assert!(!issue_in_scope(&issue, &settings, Some("user-2")));

        settings.assignee_filter = AssigneeFilter::All;
        assert!(issue_in_scope(&issue, &settings, Some("user-2")));

        // Backlog excluded by default.
        issue.state.as_mut().unwrap().kind = "backlog".into();
        assert!(!issue_in_scope(&issue, &settings, Some("user-1")));
        settings.include_backlog = true;
        assert!(issue_in_scope(&issue, &settings, Some("user-1")));

        // Triage excluded by default.
        issue.state.as_mut().unwrap().kind = "triage".into();
        assert!(!issue_in_scope(&issue, &settings, Some("user-1")));
        settings.include_triage = true;
        assert!(issue_in_scope(&issue, &settings, Some("user-1")));
    }
}
