//! Completion observations, planning, and application for owned assignment bindings.

pub(super) mod hierarchy;
pub(super) mod notion_apply;
mod observation;
mod plan;
pub(super) mod todoist_apply;

pub use hierarchy::DetailConflictKind;
pub(super) use observation::observe_notion;
pub(super) use plan::{exceeded_completion_limits, may_complete, structure_hold};

pub(super) const APPROVAL_VERSION: u32 = 2;

/// Policy adopted from the Phase 3E-3 initial-send observations.
pub const API_VALIDATION_POLICY: &str = "verified_initial_completion_v1";

pub use notion_apply::{
    NotionCompletionInput, NotionCompletionProposal, NotionRecoveryAction, NotionRecoveryProposal,
    apply_notion_completion, preview_notion_completion, recover_notion_completion,
};
pub use observation::{
    Children, CompletionEvidence, CompletionState, EvidenceKind, History, NotionCurrent,
    NotionObservation, Observation, OutOfScope, Read, ReadFailure, TodoistCurrent,
    TodoistObservation, Unknown, VerifiedCompleteTask,
};
pub use plan::{
    Baseline, BaselineRecord, CompletionAction, CompletionCounts, CompletionEntry,
    CompletionExpectation, CompletionLimits, CompletionPair, CompletionPlan, CompletionPlanError,
    CompletionPlanInput, CompletionSide, ExceededCompletionLimit, Hold, NotionRead, TodoistRead,
    plan_completion,
};
pub use todoist_apply::{
    CompletionApplyError, CompletionOutcome, CompletionRecoveryObservation, CompletionSafety,
    CompletionSafetyCheck, CompletionSafetyVerifier, TodoistCompletionInput,
    TodoistCompletionOutcome, TodoistCompletionProposal, TodoistRecoveryAction,
    TodoistRecoveryProposal, apply_todoist_completion, preview_todoist_completion,
    recover_todoist_completion,
};
