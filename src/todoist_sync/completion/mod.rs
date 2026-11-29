//! Pure completion observations and planning for owned assignment bindings.

mod observation;
mod plan;
mod todoist_apply;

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
    CompletionApplyError, CompletionSafety, CompletionSafetyCheck, CompletionSafetyVerifier,
    TodoistCompletionInput, TodoistCompletionOutcome, TodoistCompletionProposal,
    TodoistRecoveryAction, TodoistRecoveryProposal, apply_todoist_completion,
    preview_todoist_completion, recover_todoist_completion,
};
