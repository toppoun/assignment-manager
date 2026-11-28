use chrono::{DateTime, Utc};

use crate::{
    notion::NotionAssignmentPage,
    todoist::{CompletedTask, CompletedTaskHistory, Task},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

pub enum TodoistCurrent<'a> {
    Active {
        task: &'a Task,
        children: Children,
        /// Required for a task assigned to a section.
        section_verified: bool,
    },
    /// An explicit positive current-state observation supplied by a verified
    /// method. History rows, flags, and a 404 cannot supply this observation.
    VerifiedComplete,
    NotFound,
    Conflict,
    OutOfScope(OutOfScope),
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Children {
    /// Verified across the relevant task tree, including completed children.
    Absent,
    Present,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutOfScope {
    Moved,
    Deleted,
    Archived,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unknown {
    Missing,
    NotFound,
    Unclassified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidenceKind {
    NotionStatus { option_id: String },
    TodoistActive,
    TodoistVerifiedComplete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

pub(super) fn observe_notion(current: Option<&NotionCurrent<'_>>) -> Observation {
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
        Some(TodoistCurrent::VerifiedComplete) => Observation::Confirmed {
            state: CompletionState::Complete,
            evidence: EvidenceKind::TodoistVerifiedComplete,
        },
        Some(TodoistCurrent::Active { .. } | TodoistCurrent::Conflict) => Observation::Conflict,
        Some(TodoistCurrent::OutOfScope(reason)) => Observation::OutOfScope(*reason),
        Some(TodoistCurrent::Failed) => Observation::ReadFailed(ReadFailure::Failed),
        Some(TodoistCurrent::NotFound) => unknown(Unknown::NotFound),
        None => unknown(Unknown::Missing),
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
