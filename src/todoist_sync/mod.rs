//! Planning and explicit application of Notion assignments to Todoist.

pub mod apply;
pub mod completion;
pub mod integrated;
mod mapping;
mod plan;
#[cfg(test)]
mod process_checkpoint;
mod recovery;
pub mod state;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::{
    domain::Deadline,
    notion::NotionAssignmentSnapshot,
    todoist::{Account, Project, Task},
};

pub use plan::plan_sync;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncTarget {
    pub notion_data_source_id: String,
    pub todoist_account_id: String,
    pub todoist_project_id: String,
}

pub struct PlanInput<'a> {
    pub target: &'a SyncTarget,
    /// Supply a snapshot only after the reader has completed all pages.
    pub notion: Option<&'a NotionAssignmentSnapshot>,
    /// Supply a snapshot only after account, project and all active pages were read.
    pub todoist: Option<TodoistSnapshot<'a>>,
    pub state: &'a SyncState,
    pub settings: &'a MappingSettings,
    pub limits: ChangeLimits,
}

pub struct TodoistSnapshot<'a> {
    pub account: &'a Account,
    pub project: &'a Project,
    pub active_tasks: &'a [Task],
    /// Positive evidence from the same account. Missing tasks do not imply a move.
    pub confirmed_moves: &'a [ConfirmedMove],
}

pub struct ConfirmedMove {
    pub task_id: String,
    pub project_id: String,
}

pub struct SyncState {
    pub target: SyncTarget,
    pub bindings: Vec<Binding>,
    pub pending_page_ids: BTreeSet<String>,
}

pub struct Binding {
    pub page_id: String,
    pub task_id: String,
    pub managed: ManagedFields,
}

#[derive(Default, serde::Serialize)]
pub struct ManagedFields {
    pub content: Option<String>,
    /// Outer None is untracked. Some(None) is a confirmed absence of a due date.
    pub due: Option<Option<Deadline>>,
    pub priority: Option<u8>,
    /// The exact app-managed Markdown line last confirmed on this task.
    pub description_line: Option<String>,
    /// Only labels previously confirmed to be managed by this integration.
    pub labels: BTreeSet<String>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MappingSettings {
    #[serde(default)]
    pub priority_by_option_id: BTreeMap<String, u8>,
    /// None leaves priority unmanaged when the Notion property is empty.
    pub empty_priority: Option<u8>,
    /// Keep disabled until clearing a due date has been verified against Todoist.
    #[serde(default)]
    pub allow_due_clear: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeLimits {
    pub create: usize,
    pub update: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct SyncPlan {
    pub target: SyncTarget,
    pub entries: Vec<PlanEntry>,
    pub counts: PlanCounts,
    pub exceeded_limits: Vec<ExceededLimit>,
}

impl SyncPlan {
    /// Approval, fresh reads and write-time checks are the caller's responsibility.
    pub fn within_limits(&self) -> bool {
        self.exceeded_limits.is_empty()
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct PlanCounts {
    pub create: usize,
    pub update: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub held: usize,
    pub held_fields: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExceededLimit {
    Create {
        planned: usize,
        limit: usize,
    },
    Update {
        planned: usize,
        limit: usize,
    },
    ProjectCapacity {
        active: usize,
        planned_creates: usize,
        limit: usize,
    },
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct PlanEntry {
    pub page_id: String,
    pub task_id: Option<String>,
    pub action: PlanAction,
    pub held_fields: Vec<HeldField>,
    /// Previously owned labels still observed under their exact names.
    /// Absence can revoke a prior claim. This observation never acquires one.
    pub observed_managed_labels: Option<BTreeSet<String>>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanAction {
    Create(CreateFields),
    Update(Box<UpdateFields>),
    Unchanged,
    Skipped(SkipReason),
    Held(HoldReason),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateFields {
    pub content: String,
    pub due: Option<Deadline>,
    pub priority: Option<u8>,
    pub description: String,
    pub labels: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateFields {
    pub content: Option<Change<String>>,
    pub due: Option<Change<Option<Deadline>>>,
    pub priority: Option<Change<u8>>,
    pub description: Option<DescriptionChange>,
    pub labels: Option<LabelChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change<T> {
    pub before: T,
    pub after: T,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DescriptionChange {
    pub value: Change<String>,
    pub managed_line_after_confirmation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelChange {
    pub value: Change<BTreeSet<String>>,
    pub managed_after_confirmation: BTreeSet<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    CompletedUnlinked,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HoldReason {
    NotionPageNotObserved,
    PendingOperation,
    CompletionUnknown,
    CompletedRequiresStateCheck,
    TaskNotObserved,
    TaskMoved,
    TaskNotActive,
    RecurringTask,
    Subtask,
    HasSubtasks,
    EmptyTitle,
    TitleTooLong,
    InvalidPageUrl,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Content,
    Due,
    Priority,
    Labels,
    Description,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct HeldField {
    pub field: Field,
    pub reason: FieldHoldReason,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldHoldReason {
    MissingBaseline,
    TodoistEdited,
    UnresolvedCourse,
    UnknownPriorityOption,
    FloatingDue,
    DueClearUnverified { candidate: Change<Option<Deadline>> },
    InvalidLabel,
    TooManyLabels,
    AmbiguousLabelOwnership,
    InvalidPageUrl,
    AmbiguousDescription,
    DescriptionTooLong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanError {
    IncompleteNotion,
    IncompleteTodoist,
    ScopeMismatch,
    IneligibleProject,
    InvalidInput,
    InvalidMappingSettings,
    DuplicateNotionPage,
    DuplicateTodoistTask,
    DuplicateOwnership,
    ConflictingTodoistLocation,
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Todoist plan: {self:?}")
    }
}

impl std::error::Error for PlanError {}
