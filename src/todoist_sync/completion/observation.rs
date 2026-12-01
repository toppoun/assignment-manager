use chrono::{DateTime, Utc};

use crate::{
    notion::NotionAssignmentPage,
    todoist::{CompletedTask, CompletedTaskHistory, Task, TaskDetail, TodoistError},
    todoist_sync::SyncTarget,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionState {
    Incomplete,
    Complete,
}

/// Coverage of a read. Incomplete and failed reads carry no partial results.
pub enum Read<T> {
    Complete(T),
    Incomplete,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum ReadFailure {
    Incomplete,
    Failed,
}

impl<T> Read<T> {
    pub(super) fn result(&self) -> Result<&T, ReadFailure> {
        match self {
            Self::Complete(value) => Ok(value),
            Self::Incomplete => Err(ReadFailure::Incomplete),
            Self::Failed => Err(ReadFailure::Failed),
        }
    }
}

/// A completed pagination run for a known project and time interval.
/// This only establishes the coverage of the read.
pub struct History<'a> {
    pub(super) project_id: &'a str,
    pub(super) interval: std::ops::Range<DateTime<Utc>>,
    pub(super) records: &'a [CompletedTask],
}

impl<'a> From<&'a CompletedTaskHistory> for History<'a> {
    fn from(history: &'a CompletedTaskHistory) -> Self {
        Self {
            project_id: history.project_id(),
            interval: history.interval(),
            records: history.records(),
        }
    }
}

pub struct NotionObservation<'a> {
    pub page_id: &'a str,
    pub current: NotionCurrent<'a>,
}

impl<'a> From<&'a NotionAssignmentPage> for NotionObservation<'a> {
    fn from(page: &'a NotionAssignmentPage) -> Self {
        Self {
            page_id: &page.page_id,
            current: match (page.completed, &page.status) {
                (Some(completed), Some(status)) if !status.id.trim().is_empty() => {
                    NotionCurrent::Status {
                        state: if completed {
                            CompletionState::Complete
                        } else {
                            CompletionState::Incomplete
                        },
                        option_id: &status.id,
                    }
                }
                _ => NotionCurrent::Unclassified,
            },
        }
    }
}

pub enum NotionCurrent<'a> {
    Status {
        state: CompletionState,
        option_id: &'a str,
    },
    Unclassified,
    Conflict,
    OutOfScope(OutOfScope),
    Failed,
}

pub struct TodoistObservation<'a> {
    pub task_id: &'a str,
    pub current: TodoistCurrent<'a>,
}

impl<'a> TodoistObservation<'a> {
    /// Reconcile an owned task's individual read with its entry in the fully
    /// paginated active list for the same authenticated account and project.
    /// A complete read with no matching row is represented by `Complete(None)`.
    pub fn from_task_detail(
        target: &SyncTarget,
        task_id: &'a str,
        detail: Result<&'a TaskDetail, TodoistError>,
        active_entry: Read<Option<&Task>>,
        children: Children,
        section_verified: bool,
    ) -> Self {
        let current = reconcile_task(
            target,
            task_id,
            detail,
            active_entry,
            children,
            section_verified,
        );
        Self { task_id, current }
    }
}

pub enum TodoistCurrent<'a> {
    /// Current incomplete state from an active task observation.
    Active {
        task: &'a Task,
        children: Children,
        /// Required for a task assigned to a section.
        section_verified: bool,
    },
    VerifiedComplete(VerifiedCompleteTask<'a>),
    Unclassified,
    NotFound,
    Conflict,
    OutOfScope(OutOfScope),
    Failed(ReadFailure),
    /// Not read by this capture. This is no evidence of any remote state and
    /// never stands for a verified completion.
    Dormant,
}

/// A current completed task corroborated by an individual GET and the active
/// list. The fields also preserve eligibility evidence for the pure planner.
pub struct VerifiedCompleteTask<'a> {
    pub(super) task: &'a Task,
    pub(super) children: Children,
    pub(super) section_verified: bool,
}

impl<'a> TodoistCurrent<'a> {
    pub(in crate::todoist_sync) fn task_context(&self) -> Option<(&'a Task, Children, bool)> {
        match self {
            Self::Active {
                task,
                children,
                section_verified,
            }
            | Self::VerifiedComplete(VerifiedCompleteTask {
                task,
                children,
                section_verified,
            }) => Some((task, *children, *section_verified)),
            _ => None,
        }
    }
}

fn reconcile_task<'a>(
    target: &SyncTarget,
    task_id: &str,
    detail: Result<&'a TaskDetail, TodoistError>,
    active_entry: Read<Option<&Task>>,
    children: Children,
    section_verified: bool,
) -> TodoistCurrent<'a> {
    let active = active_entry.result().copied();
    let listed = active.is_ok_and(|row| row.is_some());
    let detail = match detail {
        Ok(detail) => detail,
        Err(TodoistError::NotFound) if listed => return TodoistCurrent::Conflict,
        Err(TodoistError::NotFound) => return TodoistCurrent::NotFound,
        Err(TodoistError::UnexpectedResource) => return TodoistCurrent::Conflict,
        Err(_) => return TodoistCurrent::Failed(ReadFailure::Failed),
    };
    if detail.task_id != task_id
        || detail.project_id != target.todoist_project_id
        || detail.account_id != target.todoist_account_id
    {
        return TodoistCurrent::Conflict;
    }
    let Some(task) = detail.task.as_ref() else {
        return if listed {
            TodoistCurrent::Conflict
        } else {
            TodoistCurrent::OutOfScope(OutOfScope::Moved)
        };
    };
    if task.is_deleted {
        return if listed {
            TodoistCurrent::Conflict
        } else {
            TodoistCurrent::OutOfScope(OutOfScope::Deleted)
        };
    }
    let active = match active {
        Ok(row) => row,
        Err(error) => return TodoistCurrent::Failed(error),
    };
    match (task.checked, task.completed_at, active) {
        (false, None, Some(row)) if active_agrees(task, row) => TodoistCurrent::Active {
            task,
            children,
            section_verified,
        },
        (true, Some(_), None) if is_recurring(task) => TodoistCurrent::Unclassified,
        (true, Some(_), None) => TodoistCurrent::VerifiedComplete(VerifiedCompleteTask {
            task,
            children,
            section_verified,
        }),
        _ => TodoistCurrent::Conflict,
    }
}

fn is_recurring(task: &Task) -> bool {
    task.due.as_ref().is_some_and(|due| due.is_recurring)
}

pub(super) fn active_agrees(detail: &Task, row: &Task) -> bool {
    row.id == detail.id
        && row.project_id == detail.project_id
        && row.user_id == detail.user_id
        && !row.checked
        && !row.is_deleted
        && row.completed_at.is_none()
        && row.parent_id == detail.parent_id
        && row.section_id == detail.section_id
        && is_recurring(row) == is_recurring(detail)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Children {
    /// Verified across the relevant task tree, including completed children.
    Absent,
    Present,
    Unknown,
    /// No unfinished descendants in a fully validated active hierarchy.
    NoActiveDescendants,
    /// The completed source and its ancestry were reconciled for a Notion write.
    VerifiedCompleteHierarchy,
}

impl Children {
    pub(in crate::todoist_sync) fn permits_first_send(self) -> bool {
        matches!(self, Self::Absent | Self::NoActiveDescendants)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum OutOfScope {
    Moved,
    Deleted,
    Archived,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Unknown {
    Missing,
    NotFound,
    Unclassified,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum EvidenceKind {
    NotionStatus { option_id: String },
    TodoistActive,
    TodoistVerifiedComplete,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub enum Observation {
    Confirmed {
        state: CompletionState,
        evidence: EvidenceKind,
    },
    HistoryOnly(Unknown),
    Conflict,
    Unknown(Unknown),
    OutOfScope(OutOfScope),
    ReadFailed(ReadFailure),
    /// Todoist was not observed for this binding. It confirms nothing.
    Dormant,
}

/// A projected history row. Repeated rows, including rows at the same instant,
/// are preserved. The time and flags describe the row's historical evidence.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CompletionEvidence {
    pub completed_at: DateTime<Utc>,
    pub checked: bool,
    pub is_deleted: bool,
    pub is_recurring: bool,
    pub parent_id: Option<String>,
    pub section_id: Option<String>,
}

impl From<&CompletedTask> for CompletionEvidence {
    fn from(task: &CompletedTask) -> Self {
        Self {
            completed_at: task.completed_at,
            checked: task.checked,
            is_deleted: task.is_deleted,
            is_recurring: task.due.as_ref().is_some_and(|due| due.is_recurring),
            parent_id: task.parent_id.clone(),
            section_id: task.section_id.clone(),
        }
    }
}

pub(in crate::todoist_sync) fn observe_notion(current: Option<&NotionCurrent<'_>>) -> Observation {
    match current {
        Some(NotionCurrent::Status { state, option_id }) if !option_id.trim().is_empty() => {
            Observation::Confirmed {
                state: *state,
                evidence: EvidenceKind::NotionStatus {
                    option_id: (*option_id).into(),
                },
            }
        }
        Some(NotionCurrent::Status { .. } | NotionCurrent::Unclassified) => {
            Observation::Unknown(Unknown::Unclassified)
        }
        Some(NotionCurrent::Conflict) => Observation::Conflict,
        Some(NotionCurrent::OutOfScope(reason)) => Observation::OutOfScope(*reason),
        Some(NotionCurrent::Failed) => Observation::ReadFailed(ReadFailure::Failed),
        None => Observation::Unknown(Unknown::Missing),
    }
}

pub(super) fn observe_todoist(
    current: Option<&TodoistCurrent<'_>>,
    has_history: bool,
) -> Observation {
    let unknown = |reason| {
        if has_history {
            Observation::HistoryOnly(reason)
        } else {
            Observation::Unknown(reason)
        }
    };
    match current {
        Some(TodoistCurrent::Active { task, .. })
            if !task.checked && !task.is_deleted && task.completed_at.is_none() =>
        {
            Observation::Confirmed {
                state: CompletionState::Incomplete,
                evidence: EvidenceKind::TodoistActive,
            }
        }
        Some(TodoistCurrent::VerifiedComplete(_)) => Observation::Confirmed {
            state: CompletionState::Complete,
            evidence: EvidenceKind::TodoistVerifiedComplete,
        },
        Some(TodoistCurrent::Active { .. } | TodoistCurrent::Conflict) => Observation::Conflict,
        Some(TodoistCurrent::OutOfScope(reason)) => Observation::OutOfScope(*reason),
        Some(TodoistCurrent::Failed(error)) => Observation::ReadFailed(*error),
        Some(TodoistCurrent::NotFound) => unknown(Unknown::NotFound),
        Some(TodoistCurrent::Unclassified) => unknown(Unknown::Unclassified),
        // History cannot stand in for the observation that was not made.
        Some(TodoistCurrent::Dormant) => Observation::Dormant,
        None => unknown(Unknown::Missing),
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
