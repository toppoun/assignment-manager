//! Read-only planning for metadata, completion, and unresolved operations.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};

use crate::{
    notion::{AssignmentReadProperties, NotionAssignmentSnapshot, NotionCompletionTarget},
    todoist::{Task, TaskDetail, TodoistError},
};

use super::{
    Change, ChangeLimits, CreateFields, ExceededLimit, HeldField, HoldReason, MappingSettings,
    PlanAction, PlanEntry, PlanError, PlanInput, SkipReason, SyncTarget, TodoistSnapshot,
    UpdateFields,
    completion::{
        Children, CompletionAction, CompletionEntry, CompletionEvidence, CompletionExpectation,
        CompletionLimits, CompletionPlanError, CompletionPlanInput, CompletionState, EvidenceKind,
        ExceededCompletionLimit, History, Hold, NotionCurrent, NotionObservation, NotionRead,
        Observation, OutOfScope, Read, ReadFailure, TodoistCurrent, TodoistObservation,
        TodoistRead, exceeded_completion_limits, hierarchy::ActiveHierarchy, observe_notion,
        plan_completion,
    },
    plan::{PROJECT_CAPACITY, exceeded_limits, valid_todoist_id},
    plan_sync,
    state::{
        CompletionApproval, CompletionOperation, IntegratedState, IntentOperation, IntentState,
    },
};

pub mod execution;

mod budget;
mod dormancy;

pub use budget::{BudgetKind, Deferral, DeferralReason, ProcessingBudget};
pub(in crate::todoist_sync) use budget::{Selection, defer, selection};
pub use dormancy::{Dormancy, DormancyBlocker, ObservationMode};
pub(in crate::todoist_sync) use dormancy::{DormancyInput, evaluate_dormancy};

pub const POLICY_VERSION: &str = "integrated-sync-v5";
pub const RECOVERY_APPROVAL_POLICY_VERSION: &str = "integrated-sync-v2";

pub struct IntegratedPlanInput<'a> {
    pub target: &'a SyncTarget,
    /// Supply only a fully read snapshot, obtained using `notion_properties`.
    pub notion: Option<&'a NotionAssignmentSnapshot>,
    /// Supply only a verified account, project and fully paginated active list.
    pub todoist: Option<TodoistSnapshot<'a>>,
    pub todoist_details: &'a [TodoistDetailObservation<'a>],
    pub history: Option<Read<History<'a>>>,
    pub local: &'a IntegratedState,
    pub settings: &'a MappingSettings,
    pub notion_properties: &'a AssignmentReadProperties,
    /// The intended Notion writer scope. Apply must independently verify it.
    pub notion_completion_target: Option<&'a NotionCompletionTarget>,
    pub limits: IntegratedLimits,
}

pub struct TodoistDetailObservation<'a> {
    pub task_id: &'a str,
    pub detail: Result<&'a TaskDetail, TodoistError>,
    /// Verified ancestry for a currently completed source. Active hierarchy
    /// evidence is computed from the full project snapshot by the planner.
    pub children: Children,
    pub section_verified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct IntegratedLimits {
    pub metadata: ChangeLimits,
    pub completion: CompletionLimits,
}

#[derive(Debug, PartialEq, Eq)]
pub struct IntegratedPlan {
    pub target: SyncTarget,
    pub policy_version: &'static str,
    pub notion_status_property_id: String,
    pub limits: IntegratedLimits,
    pub project_capacity: usize,
    pub active_tasks: usize,
    pub entries: Vec<IntegratedEntry>,
    pub history_window: Option<std::ops::Range<DateTime<Utc>>>,
    pub history_failure: Option<ReadFailure>,
    pub exceeded_metadata_limits: Vec<ExceededLimit>,
    pub exceeded_completion_limits: Vec<ExceededCompletionLimit>,
    /// How this plan decided between observing and dormancy. Reasons are for
    /// output; the plan hash covers only the mode and whether it was enabled.
    pub dormancy: Dormancy,
}

impl IntegratedPlan {
    /// Limits cover all selected new operations as a group. Recovery sends
    /// require a fresh recovery decision and their own existing phase limits.
    pub fn within_limits(&self) -> bool {
        self.exceeded_metadata_limits.is_empty() && self.exceeded_completion_limits.is_empty()
    }
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct IntegratedEntry {
    pub page_id: String,
    pub task_id: Option<String>,
    pub baseline: Option<Agreement>,
    pub notion: Observation,
    pub todoist: Option<TodoistEvidence>,
    #[serde(skip)]
    pub history: Vec<CompletionEvidence>,
    pub action: IntegratedAction,
    pub held_fields: Vec<HeldField>,
    pub observed_managed_labels: Option<BTreeSet<String>>,
}

/// Semantic baseline values. StateStore keeps the read times for freshness checks.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Agreement {
    pub state: CompletionState,
    pub notion_option_id: String,
    pub todoist_completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum DetailReason {
    MissingFromActiveList,
    MissingBaseline,
    CompletionOrReopen,
    UnresolvedOperation,
    UncertainCurrentState,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct TodoistEvidence {
    pub current: Observation,
    pub completed_at: Option<DateTime<Utc>>,
    pub recurring: Option<bool>,
    pub parent_id: Option<String>,
    pub section_id: Option<String>,
    pub children: Children,
    pub section_verified: bool,
    pub detail_supplied: bool,
    /// Reasons for an individual GET, even when a result was supplied. A
    /// failed or contradictory result must be resolved by a new observation.
    pub detail_reasons: Vec<DetailReason>,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub enum IntegratedAction {
    CreateTodoist(CreateFields),
    UpdateTodoist(Box<UpdateFields>),
    CompleteTodoist(CompletionExpectation),
    CompleteNotion {
        expectation: CompletionExpectation,
        destination: NotionCompletionTarget,
    },
    InitializeBaseline(Agreement),
    UpdateBaseline(Change<Agreement>),
    Recover(Box<RecoveryIntent>),
    Unchanged,
    Skipped(SkipReason),
    Held(IntegratedHold),
    /// Not observed by this capture. Nothing may be written, agreed, owned or
    /// recovered because of it, and it does not report the remote as healthy.
    Dormant,
    /// A candidate left out by the processing budget. It needs no approval,
    /// is not executed, and only a later preview may choose it again.
    Deferred(Deferral),
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub enum IntegratedHold {
    Metadata(HoldReason),
    MetadataFields,
    Completion(Hold),
    NotionCompletionTargetMissing,
    DirectionDisabled(ApprovalScope),
    Isolation(execution::IsolationHold),
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct RecoveryIntent {
    pub uuid: String,
    pub state: IntentState,
    pub prepared_at: DateTime<Utc>,
    pub first_possible_send_at: Option<DateTime<Utc>>,
    pub remote_success_at: Option<DateTime<Utc>>,
    pub operation: RecoveryOperation,
}

/// Recovery work to hand to the corresponding existing recovery planner. The
/// saved intent establishes what to reconcile, with no send or replay decision.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub enum RecoveryOperation {
    Metadata {
        intent: IntentOperation,
        command_json: String,
        remote_task_id: Option<String>,
    },
    Completion {
        intent: CompletionOperation,
        expectation: CompletionExpectation,
        before: Agreement,
        original_approval: CompletionApproval,
    },
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalScope {
    MetadataWrite,
    CompleteTodoist,
    CompleteNotion,
    MetadataRecovery,
    TodoistCompletionRecovery,
    NotionCompletionRecovery,
}

impl ApprovalScope {
    pub fn is_recovery(self) -> bool {
        matches!(
            self,
            Self::MetadataRecovery
                | Self::TodoistCompletionRecovery
                | Self::NotionCompletionRecovery
        )
    }
}

impl IntegratedAction {
    fn write_scope(&self) -> Option<ApprovalScope> {
        match self {
            Self::Recover(_) => None,
            action => action.approval_scope(),
        }
    }

    fn updates_baseline(&self) -> bool {
        matches!(self, Self::InitializeBaseline(_) | Self::UpdateBaseline(_))
    }

    /// Remote operations need an explicit action-specific approval. Baseline
    /// transitions need fresh readback of both sides under the StateStore writer.
    pub fn approval_scope(&self) -> Option<ApprovalScope> {
        Some(match self {
            Self::CreateTodoist(_) | Self::UpdateTodoist(_) => ApprovalScope::MetadataWrite,
            Self::CompleteTodoist(_) => ApprovalScope::CompleteTodoist,
            Self::CompleteNotion { .. } => ApprovalScope::CompleteNotion,
            Self::Recover(recovery) => match &recovery.operation {
                RecoveryOperation::Metadata { .. } => ApprovalScope::MetadataRecovery,
                RecoveryOperation::Completion { intent, .. } => match intent {
                    CompletionOperation::ToTodoist => ApprovalScope::TodoistCompletionRecovery,
                    CompletionOperation::ToNotion { .. } => ApprovalScope::NotionCompletionRecovery,
                },
            },
            Self::InitializeBaseline(_)
            | Self::UpdateBaseline(_)
            | Self::Unchanged
            | Self::Skipped(_)
            | Self::Held(_)
            | Self::Dormant
            | Self::Deferred(_) => return None,
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum IntegratedPlanError {
    Metadata(PlanError),
    Completion(CompletionPlanError),
    InvalidNotionCompletionTarget,
    InvalidTodoistDetail,
    DuplicateTodoistDetail,
    InconsistentRecoveryState,
}

impl std::fmt::Display for IntegratedPlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Integrated sync plan: {self:?}")
    }
}

impl std::error::Error for IntegratedPlanError {}

/// Build one action per Notion page from supplied reads. This performs no I/O.
/// Treat the shared list and snapshot as preview evidence. Re-read the scope,
/// action preconditions and local state before any later apply or recovery.
pub fn plan_integrated(
    input: IntegratedPlanInput<'_>,
) -> Result<IntegratedPlan, IntegratedPlanError> {
    plan_observed(input, &BTreeSet::new())
}

/// `dormant` names the owned tasks that this capture deliberately did not read.
pub(in crate::todoist_sync) fn plan_observed(
    input: IntegratedPlanInput<'_>,
    dormant: &BTreeSet<String>,
) -> Result<IntegratedPlan, IntegratedPlanError> {
    use IntegratedPlanError::*;

    let notion = input.notion.ok_or(Metadata(PlanError::IncompleteNotion))?;
    let todoist = input
        .todoist
        .ok_or(Metadata(PlanError::IncompleteTodoist))?;
    let state = &input.local.state;
    let metadata = plan_sync(PlanInput {
        target: input.target,
        notion: Some(notion),
        todoist: Some(TodoistSnapshot { ..todoist }),
        state,
        settings: input.settings,
        limits: input.limits.metadata,
    })
    .map_err(Metadata)?;

    let properties = input.notion_properties;
    let notion_destination = input
        .notion_completion_target
        .map(|target| {
            target
                .clone()
                .normalized()
                .ok()
                .filter(|target| {
                    target.data_source_id == input.target.notion_data_source_id
                        && target.status_property_id == properties.status
                        && properties
                            .completed_status_ids
                            .contains(&target.complete_option_id)
                        && !properties
                            .incomplete_status_ids
                            .contains(&target.complete_option_id)
                })
                .ok_or(InvalidNotionCompletionTarget)
        })
        .transpose()?;
    let notion_pages: Vec<_> = notion
        .assignments
        .iter()
        .map(|page| {
            let mut observation = NotionObservation::from(page);
            if let NotionCurrent::Status { state, option_id } = &observation.current {
                let completed = properties
                    .completed_status_ids
                    .iter()
                    .any(|id| id == option_id);
                let incomplete = properties
                    .incomplete_status_ids
                    .iter()
                    .any(|id| id == option_id);
                if (completed, incomplete)
                    != (
                        *state == CompletionState::Complete,
                        *state == CompletionState::Incomplete,
                    )
                {
                    observation.current = NotionCurrent::Conflict;
                }
            }
            observation
        })
        .collect();
    let pages: BTreeMap<_, _> = notion_pages
        .iter()
        .map(|page| (page.page_id, &page.current))
        .collect();
    let baselines: BTreeMap<_, _> = input
        .local
        .baselines
        .iter()
        .map(|baseline| (baseline.page_id.as_str(), baseline))
        .collect();
    let baseline_records: Vec<_> = input
        .local
        .baselines
        .iter()
        .map(|row| row.as_plan_record())
        .collect();
    let mut recovery = recovery_by_page(input.local)?;
    let bound_reads = bound_todoist_reads(
        input.target,
        &todoist,
        state,
        &pages,
        &baselines,
        input.todoist_details,
        dormant,
    )?;
    let (tasks, coverage): (Vec<_>, Vec<_>) = bound_reads.into_iter().unzip();
    let completion = plan_completion(CompletionPlanInput {
        target: input.target,
        notion: NotionRead {
            data_source_id: &notion.assignments_data_source_id,
            pages: Read::Complete(&notion_pages),
        },
        todoist: TodoistRead {
            account_id: &todoist.account.id,
            project: todoist.project,
            tasks: Read::Complete(&tasks),
            history: input.history,
        },
        state,
        baselines: &baseline_records,
        limits: input.limits.completion,
    })
    .map_err(Completion)?;
    let mut current_tasks: BTreeMap<_, _> = tasks
        .iter()
        .zip(coverage)
        .map(|(task, coverage)| (task.task_id, (&task.current, coverage)))
        .collect();
    let mut completions: BTreeMap<_, _> = completion
        .entries
        .into_iter()
        .map(|entry| (entry.page_id.clone(), entry))
        .collect();
    let (mut create, mut update, mut to_todoist, mut to_notion) = (0, 0, 0, 0);
    let entries = metadata
        .entries
        .into_iter()
        .map(|metadata| {
            let id = metadata.page_id.as_str();
            let notion = observe_notion(pages.get(id).copied());
            let baseline = baselines.get(id).map(|row| {
                let evidence = row.evidence();
                Agreement {
                    state: evidence.pair.notion,
                    notion_option_id: evidence.notion_option_id.clone(),
                    todoist_completed_at: evidence.todoist_completed_at,
                }
            });
            let work = recovery.remove(id);
            let completion = completions.remove(id);
            let evidence = completion.as_ref().map(|completion| {
                let (current, coverage) = current_tasks
                    .remove(completion.task_id.as_str())
                    .expect("each binding has a current-state observation");
                coverage.evidence(current, completion.todoist.clone())
            });
            let entry = select_action(
                metadata,
                notion,
                evidence,
                completion,
                baseline,
                work,
                notion_destination.as_ref(),
            );
            match entry.action {
                IntegratedAction::CreateTodoist(_) => create += 1,
                IntegratedAction::UpdateTodoist(_) => update += 1,
                IntegratedAction::CompleteTodoist(_) => to_todoist += 1,
                IntegratedAction::CompleteNotion { .. } => to_notion += 1,
                _ => {}
            }
            entry
        })
        .collect();
    let active_tasks = todoist.active_tasks.len();
    Ok(IntegratedPlan {
        target: input.target.clone(),
        policy_version: POLICY_VERSION,
        notion_status_property_id: properties.status.clone(),
        limits: input.limits,
        project_capacity: PROJECT_CAPACITY,
        active_tasks,
        entries,
        history_window: completion.history_window,
        history_failure: completion.history_failure,
        exceeded_metadata_limits: exceeded_limits(
            create,
            update,
            active_tasks,
            input.limits.metadata,
        ),
        exceeded_completion_limits: exceeded_completion_limits(
            to_todoist,
            to_notion,
            input.limits.completion,
        ),
        dormancy: Dormancy::default(),
    })
}

struct DetailCoverage {
    supplied: bool,
    reasons: Vec<DetailReason>,
}

impl DetailCoverage {
    fn evidence(self, task: &TodoistCurrent<'_>, current: Observation) -> TodoistEvidence {
        let context = task.task_context();
        TodoistEvidence {
            current,
            completed_at: context.and_then(|(task, _, _)| task.completed_at),
            recurring: context
                .map(|(task, _, _)| task.due.as_ref().is_some_and(|due| due.is_recurring)),
            parent_id: context.and_then(|(task, _, _)| task.parent_id.clone()),
            section_id: context.and_then(|(task, _, _)| task.section_id.clone()),
            children: context.map_or(Children::Unknown, |(_, children, _)| children),
            section_verified: context.is_some_and(|(_, _, verified)| verified),
            detail_supplied: self.supplied,
            detail_reasons: self.reasons,
        }
    }
}

fn bound_todoist_reads<'a>(
    target: &'a SyncTarget,
    todoist: &TodoistSnapshot<'a>,
    state: &'a super::SyncState,
    pages: &BTreeMap<&str, &NotionCurrent<'_>>,
    baselines: &BTreeMap<&str, &super::state::AgreedCompletion>,
    details: &[TodoistDetailObservation<'a>],
    dormant: &BTreeSet<String>,
) -> Result<Vec<(TodoistObservation<'a>, DetailCoverage)>, IntegratedPlanError> {
    let hierarchy = ActiveHierarchy::new(target, todoist.active_tasks);
    let moves: BTreeSet<_> = todoist
        .confirmed_moves
        .iter()
        .map(|row| row.task_id.as_str())
        .collect();
    let owned: BTreeSet<_> = state
        .bindings
        .iter()
        .map(|binding| binding.task_id.as_str())
        .collect();
    let mut by_id = BTreeMap::new();
    for detail in details {
        if !valid_todoist_id(detail.task_id) || !owned.contains(detail.task_id) {
            return Err(IntegratedPlanError::InvalidTodoistDetail);
        }
        if by_id.insert(detail.task_id, detail).is_some() {
            return Err(IntegratedPlanError::DuplicateTodoistDetail);
        }
    }
    let detail_conflict = details
        .iter()
        .any(|detail| hierarchy.contradicts_active(detail.task_id, detail.detail));

    Ok(state
        .bindings
        .iter()
        .map(|binding| {
            let task_id = binding.task_id.as_str();
            let page_id = binding.page_id.as_str();
            let row = hierarchy.active_task(task_id);
            if dormant.contains(task_id) {
                return (
                    TodoistObservation {
                        task_id,
                        current: TodoistCurrent::Dormant,
                    },
                    DetailCoverage {
                        supplied: false,
                        reasons: Vec::new(),
                    },
                );
            }
            let notion = pages.get(page_id).copied();
            let baseline = baselines.get(page_id).map(|row| row.evidence().pair.notion);
            let mut reasons = Vec::new();
            if row.is_none() {
                reasons.push(DetailReason::MissingFromActiveList);
            }
            if baseline.is_none() {
                reasons.push(DetailReason::MissingBaseline);
            }
            if baseline == Some(CompletionState::Complete)
                || matches!(
                    notion,
                    Some(NotionCurrent::Status {
                        state: CompletionState::Complete,
                        ..
                    })
                )
            {
                reasons.push(DetailReason::CompletionOrReopen);
            }
            if state.pending_page_ids.contains(page_id) {
                reasons.push(DetailReason::UnresolvedOperation);
            }
            if !matches!(notion, Some(NotionCurrent::Status { .. }))
                || row.is_some_and(|task| {
                    task.checked || task.is_deleted || task.completed_at.is_some()
                })
            {
                reasons.push(DetailReason::UncertainCurrentState);
            }
            let detail = by_id.get(task_id).copied();
            let mut current = match detail {
                Some(read) => {
                    let children = match row {
                        _ if detail_conflict => Children::Unknown,
                        Some(_) => hierarchy.active_children(task_id),
                        None => read.children,
                    };
                    TodoistObservation::from_task_detail(
                        target,
                        task_id,
                        read.detail,
                        Read::Complete(row),
                        children,
                        read.section_verified,
                    )
                    .current
                }
                None if moves.contains(task_id) => TodoistCurrent::OutOfScope(OutOfScope::Moved),
                None if reasons.is_empty() => TodoistCurrent::Active {
                    task: row.expect("an active row is required without an individual GET"),
                    children: Children::Unknown,
                    section_verified: false,
                },
                None => TodoistCurrent::Failed(ReadFailure::Incomplete),
            };
            let metadata_conflict = match (row, &current) {
                (Some(listed), TodoistCurrent::Active { task, .. }) => {
                    !metadata_agrees(listed, task)
                }
                _ => false,
            };
            if metadata_conflict || (moves.contains(task_id) && current.task_context().is_some()) {
                current = TodoistCurrent::Conflict;
            }
            if matches!(current, TodoistCurrent::Conflict)
                && !reasons.contains(&DetailReason::UncertainCurrentState)
            {
                reasons.push(DetailReason::UncertainCurrentState);
            }
            (
                TodoistObservation { task_id, current },
                DetailCoverage {
                    supplied: detail.is_some(),
                    reasons,
                },
            )
        })
        .collect())
}

fn metadata_agrees(listed: &Task, detail: &Task) -> bool {
    listed.content == detail.content
        && listed.description == detail.description
        && listed.due == detail.due
        && listed.priority == detail.priority
        && listed.labels.len() == detail.labels.len()
        && listed.labels.iter().collect::<BTreeSet<_>>()
            == detail.labels.iter().collect::<BTreeSet<_>>()
}

fn select_action(
    metadata: PlanEntry,
    notion: Observation,
    todoist: Option<TodoistEvidence>,
    completion: Option<CompletionEntry>,
    baseline: Option<Agreement>,
    recovery: Option<RecoveryIntent>,
    notion_destination: Option<&NotionCompletionTarget>,
) -> IntegratedEntry {
    use IntegratedAction::*;

    let mut entry = IntegratedEntry {
        page_id: metadata.page_id,
        task_id: metadata.task_id,
        baseline,
        notion,
        todoist,
        history: Vec::new(),
        action: Unchanged,
        held_fields: Vec::new(),
        observed_managed_labels: None,
    };
    let allows_metadata = completion
        .as_ref()
        .is_none_or(CompletionEntry::allows_metadata_update);
    let completion_action = completion.map(|completion| {
        entry.history = completion.history;
        completion.action
    });
    let agreement = |state| {
        let Observation::Confirmed {
            evidence: EvidenceKind::NotionStatus { option_id },
            ..
        } = &entry.notion
        else {
            unreachable!("agreement requires a known Notion status")
        };
        Agreement {
            state,
            notion_option_id: option_id.clone(),
            todoist_completed_at: entry
                .todoist
                .as_ref()
                .and_then(|evidence| evidence.completed_at),
        }
    };
    entry.action = if let Some(intent) = recovery {
        Recover(Box::new(intent))
    } else {
        match completion_action {
            Some(CompletionAction::CompleteTodoist(expectation)) => CompleteTodoist(expectation),
            Some(CompletionAction::CompleteNotion(expectation)) => match notion_destination {
                Some(destination) => CompleteNotion {
                    expectation,
                    destination: destination.clone(),
                },
                None => Held(IntegratedHold::NotionCompletionTargetMissing),
            },
            Some(CompletionAction::InitializeBaseline(state)) => {
                InitializeBaseline(agreement(state))
            }
            Some(CompletionAction::UpdateBaseline(state)) => UpdateBaseline(Change {
                before: entry
                    .baseline
                    .clone()
                    .expect("baseline update requires a prior agreement"),
                after: agreement(state),
            }),
            Some(CompletionAction::Held(reason)) => Held(IntegratedHold::Completion(reason)),
            Some(CompletionAction::RecoverFirst) => unreachable!("pending intent checked above"),
            Some(CompletionAction::Dormant) => Dormant,
            _ if allows_metadata => {
                entry.held_fields = metadata.held_fields;
                entry.observed_managed_labels = metadata.observed_managed_labels;
                match metadata.action {
                    PlanAction::Create(fields)
                        if matches!(
                            entry.notion,
                            Observation::Confirmed {
                                state: CompletionState::Incomplete,
                                ..
                            }
                        ) =>
                    {
                        CreateTodoist(fields)
                    }
                    PlanAction::Create(_) => {
                        Held(IntegratedHold::Metadata(HoldReason::CompletionUnknown))
                    }
                    PlanAction::Update(fields) => UpdateTodoist(fields),
                    PlanAction::Skipped(reason)
                        if matches!(
                            entry.notion,
                            Observation::Confirmed {
                                state: CompletionState::Complete,
                                ..
                            }
                        ) =>
                    {
                        Skipped(reason)
                    }
                    PlanAction::Skipped(_) => {
                        Held(IntegratedHold::Metadata(HoldReason::CompletionUnknown))
                    }
                    PlanAction::Held(reason) => Held(IntegratedHold::Metadata(reason)),
                    PlanAction::Unchanged if !entry.held_fields.is_empty() => {
                        Held(IntegratedHold::MetadataFields)
                    }
                    PlanAction::Unchanged => Unchanged,
                }
            }
            _ => Unchanged,
        }
    };
    entry
}

fn recovery_by_page(
    local: &IntegratedState,
) -> Result<BTreeMap<&str, RecoveryIntent>, IntegratedPlanError> {
    let metadata = local.metadata_intents.iter().map(|intent| {
        (
            intent.page_id(),
            RecoveryIntent {
                uuid: intent.uuid().into(),
                state: intent.state(),
                prepared_at: intent.prepared_at(),
                first_possible_send_at: intent.first_possible_send_at(),
                remote_success_at: intent.remote_success_at(),
                operation: RecoveryOperation::Metadata {
                    intent: intent.operation().clone(),
                    command_json: intent.command_json().into(),
                    remote_task_id: intent.remote_task_id().map(str::to_owned),
                },
            },
        )
    });
    let completion = local.completion_intents.iter().map(|intent| {
        (
            intent.page_id(),
            RecoveryIntent {
                uuid: intent.uuid().into(),
                state: intent.state(),
                prepared_at: intent.prepared_at(),
                first_possible_send_at: intent.first_possible_send_at(),
                remote_success_at: intent.remote_success_at(),
                operation: RecoveryOperation::Completion {
                    intent: intent.operation().clone(),
                    expectation: intent.expectation(),
                    before: Agreement {
                        state: intent.before().pair.notion,
                        notion_option_id: intent.before().notion_option_id.clone(),
                        todoist_completed_at: intent.before().todoist_completed_at,
                    },
                    original_approval: intent.approval().clone(),
                },
            },
        )
    });
    let mut pending = BTreeMap::new();
    let expected = &local.state.pending_page_ids;
    for (id, intent) in metadata.chain(completion) {
        if !expected.contains(id) || pending.insert(id, intent).is_some() {
            return Err(IntegratedPlanError::InconsistentRecoveryState);
        }
    }
    if pending.len() != expected.len() {
        return Err(IntegratedPlanError::InconsistentRecoveryState);
    }
    Ok(pending)
}
