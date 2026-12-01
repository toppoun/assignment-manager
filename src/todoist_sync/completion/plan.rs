use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};

use crate::todoist::{Project, Task};

use super::{
    Children, CompletionEvidence, CompletionState, History, NotionObservation, Observation, Read,
    ReadFailure, TodoistCurrent, TodoistObservation,
    observation::{observe_notion, observe_todoist},
};
use crate::todoist_sync::{
    SyncState, SyncTarget,
    plan::{canonical_notion_id, valid_todoist_id},
};

pub struct NotionRead<'a> {
    pub data_source_id: &'a str,
    pub pages: Read<&'a [NotionObservation<'a>]>,
}

pub struct TodoistRead<'a> {
    pub account_id: &'a str,
    pub project: &'a Project,
    pub tasks: Read<&'a [TodoistObservation<'a>]>,
    /// Optional diagnostic evidence, independent of the current-state read.
    pub history: Option<Read<History<'a>>>,
}

pub struct CompletionPlanInput<'a> {
    pub target: &'a SyncTarget,
    pub notion: NotionRead<'a>,
    pub todoist: TodoistRead<'a>,
    /// The caller supplies confirmed ownership and all unresolved page IDs,
    /// including metadata and future completion intents.
    pub state: &'a SyncState,
    pub baselines: &'a [BaselineRecord<'a>],
    pub limits: CompletionLimits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Baseline {
    Missing,
    Agreed(CompletionState),
}

pub struct BaselineRecord<'a> {
    pub page_id: &'a str,
    pub task_id: &'a str,
    pub state: CompletionState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompletionLimits {
    pub to_todoist: usize,
    pub to_notion: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum CompletionSide {
    Notion,
    Todoist,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompletionPair {
    pub notion: CompletionState,
    pub todoist: CompletionState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct CompletionExpectation {
    pub before: CompletionPair,
    pub after: CompletionPair,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Hold {
    NotionObservation,
    TodoistObservation,
    BothObservations,
    MissingBaseline,
    Reopened(CompletionSide),
    RecurringTask,
    HasParent,
    HasChildren,
    UnverifiedStructure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionAction {
    CompleteTodoist(CompletionExpectation),
    CompleteNotion(CompletionExpectation),
    InitializeBaseline(CompletionState),
    UpdateBaseline(CompletionState),
    Unchanged,
    Held(Hold),
    RecoverFirst,
    /// No current Todoist observation, so neither an operation nor a hold.
    Dormant,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CompletionEntry {
    pub page_id: String,
    pub task_id: String,
    pub baseline: Baseline,
    pub notion: Observation,
    pub todoist: Observation,
    pub history: Vec<CompletionEvidence>,
    pub action: CompletionAction,
}

impl CompletionEntry {
    /// An integrated scheduler must also pass the metadata plan's own checks.
    /// Serialize baseline transitions and completion work before metadata edits.
    pub fn allows_metadata_update(&self) -> bool {
        self.action == CompletionAction::Unchanged
            && matches!(
                confirmed_pair(&self.notion, &self.todoist),
                Ok(CompletionPair {
                    notion: CompletionState::Incomplete,
                    todoist: CompletionState::Incomplete,
                })
            )
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct CompletionCounts {
    pub to_todoist: usize,
    pub to_notion: usize,
    pub initialized: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub held: usize,
    pub recovery_first: usize,
    pub dormant: usize,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct ExceededCompletionLimit {
    pub direction: CompletionSide,
    pub planned: usize,
    pub limit: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CompletionPlan {
    pub target: SyncTarget,
    pub history_window: Option<std::ops::Range<DateTime<Utc>>>,
    pub history_failure: Option<ReadFailure>,
    pub entries: Vec<CompletionEntry>,
    pub counts: CompletionCounts,
    pub exceeded_limits: Vec<ExceededCompletionLimit>,
}

impl CompletionPlan {
    /// A limit violation blocks the whole completion plan. Entries are retained
    /// for review and there is no automatically selected subset.
    pub fn within_limits(&self) -> bool {
        self.exceeded_limits.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum CompletionPlanError {
    InvalidInput,
    ScopeMismatch,
    IneligibleProject,
    DuplicateOwnership,
    DuplicateNotionObservation,
    DuplicateTodoistObservation,
    DuplicateBaseline,
    BaselineWithoutMatchingBinding,
}

impl std::fmt::Display for CompletionPlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Todoist completion plan: {self:?}")
    }
}

impl std::error::Error for CompletionPlanError {}

/// Plan changes from supplied observations without remote or local I/O.
pub fn plan_completion(
    input: CompletionPlanInput<'_>,
) -> Result<CompletionPlan, CompletionPlanError> {
    let target = input.target;
    let history = input.todoist.history.as_ref().map(Read::result).transpose();
    if !canonical_notion_id(&target.notion_data_source_id)
        || !valid_todoist_id(&target.todoist_project_id)
        || !valid_todoist_id(&target.todoist_account_id)
    {
        return Err(CompletionPlanError::InvalidInput);
    }
    if input.state.target != *target
        || input.notion.data_source_id != target.notion_data_source_id
        || input.todoist.account_id != target.todoist_account_id
        || input.todoist.project.id != target.todoist_project_id
        || history
            .is_ok_and(|history| history.is_some_and(|h| h.project_id != target.todoist_project_id))
    {
        return Err(CompletionPlanError::ScopeMismatch);
    }
    if !input.todoist.project.is_active_private_project() {
        return Err(CompletionPlanError::IneligibleProject);
    }

    let mut bindings = BTreeMap::new();
    let mut owned_tasks = BTreeSet::new();
    if input
        .state
        .pending_page_ids
        .iter()
        .any(|id| !canonical_notion_id(id))
    {
        return Err(CompletionPlanError::InvalidInput);
    }
    for binding in &input.state.bindings {
        if !canonical_notion_id(&binding.page_id) || !valid_todoist_id(&binding.task_id) {
            return Err(CompletionPlanError::InvalidInput);
        }
        if bindings
            .insert(binding.page_id.as_str(), binding.task_id.as_str())
            .is_some()
            || !owned_tasks.insert(binding.task_id.as_str())
        {
            return Err(CompletionPlanError::DuplicateOwnership);
        }
    }
    let mut baselines = BTreeMap::new();
    for baseline in input.baselines {
        if bindings.get(baseline.page_id) != Some(&baseline.task_id) {
            return Err(CompletionPlanError::BaselineWithoutMatchingBinding);
        }
        if baselines
            .insert(baseline.page_id, Baseline::Agreed(baseline.state))
            .is_some()
        {
            return Err(CompletionPlanError::DuplicateBaseline);
        }
    }

    let notion_read = input.notion.pages.result();
    let todoist_read = input.todoist.tasks.result();
    let mut pages = BTreeMap::new();
    for page in notion_read.copied().unwrap_or_default() {
        if !canonical_notion_id(page.page_id) {
            return Err(CompletionPlanError::InvalidInput);
        }
        if pages.insert(page.page_id, &page.current).is_some() {
            return Err(CompletionPlanError::DuplicateNotionObservation);
        }
    }
    let mut tasks = BTreeMap::new();
    let mut observed_parents = BTreeSet::new();
    for observation in todoist_read.copied().unwrap_or_default() {
        if !valid_todoist_id(observation.task_id) {
            return Err(CompletionPlanError::InvalidInput);
        }
        if let Some((task, _, _)) = observation.current.task_context() {
            if task.id != observation.task_id
                || task.project_id != target.todoist_project_id
                || task.user_id != target.todoist_account_id
            {
                return Err(CompletionPlanError::ScopeMismatch);
            }
            if let Some(parent) = &task.parent_id {
                if !valid_todoist_id(parent) || parent == &task.id {
                    return Err(CompletionPlanError::InvalidInput);
                }
                if matches!(observation.current, TodoistCurrent::Active { .. }) {
                    observed_parents.insert(parent.as_str());
                }
            }
            if task
                .section_id
                .as_deref()
                .is_some_and(|id| !valid_todoist_id(id))
            {
                return Err(CompletionPlanError::InvalidInput);
            }
        }
        if tasks
            .insert(observation.task_id, &observation.current)
            .is_some()
        {
            return Err(CompletionPlanError::DuplicateTodoistObservation);
        }
    }

    let mut evidence_by_task = BTreeMap::<_, Vec<_>>::new();
    if let Ok(Some(history)) = history {
        for record in history
            .records
            .iter()
            .filter(|row| owned_tasks.contains(row.id.as_str()))
        {
            evidence_by_task
                .entry(record.id.as_str())
                .or_default()
                .push(CompletionEvidence::from(record));
        }
    }

    let mut counts = CompletionCounts::default();
    let mut entries = Vec::with_capacity(bindings.len());
    for (page_id, task_id) in bindings {
        let baseline = baselines.get(page_id).copied().unwrap_or(Baseline::Missing);
        let current_task = tasks.get(task_id).copied();
        let mut evidence = evidence_by_task.remove(task_id).unwrap_or_default();
        evidence.sort_unstable();
        let notion = match notion_read {
            Ok(_) => observe_notion(pages.get(page_id).copied()),
            Err(error) => Observation::ReadFailed(error),
        };
        let todoist = match todoist_read {
            Ok(_) => observe_todoist(current_task, !evidence.is_empty()),
            Err(error) => Observation::ReadFailed(error),
        };
        let action = if input.state.pending_page_ids.contains(page_id) {
            CompletionAction::RecoverFirst
        } else if matches!(current_task, Some(TodoistCurrent::Dormant)) {
            CompletionAction::Dormant
        } else {
            let action = compare(baseline, &notion, &todoist);
            let destination = match action {
                CompletionAction::CompleteTodoist(_) => Some(CompletionSide::Todoist),
                CompletionAction::CompleteNotion(_) => Some(CompletionSide::Notion),
                _ => None,
            };
            destination
                .and_then(|destination| {
                    let Some((task, mut children, section_verified)) =
                        current_task.and_then(TodoistCurrent::task_context)
                    else {
                        return Some(Hold::UnverifiedStructure);
                    };
                    if destination == CompletionSide::Todoist && observed_parents.contains(task_id)
                    {
                        children = Children::Present;
                    }
                    structure_hold(task, children, section_verified, destination)
                })
                .map_or(action, CompletionAction::Held)
        };
        match action {
            CompletionAction::CompleteTodoist(_) => counts.to_todoist += 1,
            CompletionAction::CompleteNotion(_) => counts.to_notion += 1,
            CompletionAction::InitializeBaseline(_) => counts.initialized += 1,
            CompletionAction::UpdateBaseline(_) => counts.updated += 1,
            CompletionAction::Unchanged => counts.unchanged += 1,
            CompletionAction::Held(_) => counts.held += 1,
            CompletionAction::RecoverFirst => counts.recovery_first += 1,
            CompletionAction::Dormant => counts.dormant += 1,
        }
        entries.push(CompletionEntry {
            page_id: page_id.into(),
            task_id: task_id.into(),
            baseline,
            notion,
            todoist,
            history: evidence,
            action,
        });
    }

    let exceeded_limits =
        exceeded_completion_limits(counts.to_todoist, counts.to_notion, input.limits);
    Ok(CompletionPlan {
        target: target.clone(),
        history_window: history
            .ok()
            .flatten()
            .map(|history| history.interval.clone()),
        history_failure: history.err(),
        entries,
        counts,
        exceeded_limits,
    })
}

pub(in crate::todoist_sync) fn exceeded_completion_limits(
    to_todoist: usize,
    to_notion: usize,
    limits: CompletionLimits,
) -> Vec<ExceededCompletionLimit> {
    [
        (CompletionSide::Todoist, to_todoist, limits.to_todoist),
        (CompletionSide::Notion, to_notion, limits.to_notion),
    ]
    .into_iter()
    .filter(|&(_, planned, limit)| planned > limit)
    .map(|(direction, planned, limit)| ExceededCompletionLimit {
        direction,
        planned,
        limit,
    })
    .collect()
}

fn confirmed_pair(notion: &Observation, todoist: &Observation) -> Result<CompletionPair, Hold> {
    match (notion, todoist) {
        (
            Observation::Confirmed { state: notion, .. },
            Observation::Confirmed { state: todoist, .. },
        ) => Ok(CompletionPair {
            notion: *notion,
            todoist: *todoist,
        }),
        (Observation::Confirmed { .. }, _) => Err(Hold::TodoistObservation),
        (_, Observation::Confirmed { .. }) => Err(Hold::NotionObservation),
        _ => Err(Hold::BothObservations),
    }
}

fn compare(baseline: Baseline, notion: &Observation, todoist: &Observation) -> CompletionAction {
    use CompletionAction::*;
    use CompletionState::{Complete, Incomplete};
    let before = match confirmed_pair(notion, todoist) {
        Ok(pair) => pair,
        Err(hold) => return Held(hold),
    };
    let complete_both = CompletionExpectation {
        before,
        after: CompletionPair {
            notion: Complete,
            todoist: Complete,
        },
    };
    match (baseline, before.notion, before.todoist) {
        (Baseline::Missing, left, right) if left == right => InitializeBaseline(left),
        (Baseline::Missing, _, _) => Held(Hold::MissingBaseline),
        (Baseline::Agreed(Incomplete), Incomplete, Incomplete)
        | (Baseline::Agreed(Complete), Complete, Complete) => Unchanged,
        (Baseline::Agreed(Incomplete), Complete, Complete) => UpdateBaseline(Complete),
        (Baseline::Agreed(Complete), Incomplete, Incomplete) => UpdateBaseline(Incomplete),
        (Baseline::Agreed(Incomplete), Complete, Incomplete) => CompleteTodoist(complete_both),
        (Baseline::Agreed(Incomplete), Incomplete, Complete) => CompleteNotion(complete_both),
        (Baseline::Agreed(Complete), Incomplete, Complete) => {
            Held(Hold::Reopened(CompletionSide::Notion))
        }
        (Baseline::Agreed(Complete), Complete, Incomplete) => {
            Held(Hold::Reopened(CompletionSide::Todoist))
        }
    }
}

/// Whether `compare` could still return a completion for this binding, judged
/// only from what is known before any individual GET. This is deliberately a
/// superset: a false positive only costs reads, a false negative would let
/// dormancy narrow the observation that protects a completion send. Keep it next
/// to `compare`; the exhaustive test in this module ties the two together.
pub(in crate::todoist_sync) fn may_complete(
    baseline: Baseline,
    notion: &Observation,
    listed: Option<&Task>,
    to_todoist: bool,
    to_notion: bool,
) -> bool {
    use CompletionState::{Complete, Incomplete};
    if baseline != Baseline::Agreed(Incomplete) {
        return false;
    }
    match notion {
        // CompleteTodoist needs a confirmed completion in Notion.
        Observation::Confirmed {
            state: Complete, ..
        } => to_todoist,
        // CompleteNotion needs a verified completion in Todoist, which only an
        // individual GET of an absent or marked row can establish.
        Observation::Confirmed {
            state: Incomplete, ..
        } => {
            to_notion
                && listed.is_none_or(|task| {
                    task.checked || task.is_deleted || task.completed_at.is_some()
                })
        }
        _ => false,
    }
}

#[cfg(test)]
#[path = "may_complete_tests.rs"]
mod may_complete_tests;

pub(in crate::todoist_sync) fn structure_hold(
    task: &Task,
    children: Children,
    section_verified: bool,
    destination: CompletionSide,
) -> Option<Hold> {
    if task.due.as_ref().is_some_and(|due| due.is_recurring) {
        return Some(Hold::RecurringTask);
    }
    let verified = match destination {
        CompletionSide::Todoist => {
            if task.parent_id.is_some() {
                return Some(Hold::HasParent);
            }
            if children == Children::Present {
                return Some(Hold::HasChildren);
            }
            children.permits_first_send()
        }
        CompletionSide::Notion => {
            children == Children::VerifiedCompleteHierarchy
                || (children == Children::Absent && task.parent_id.is_none())
        }
    };
    (!verified || (task.section_id.is_some() && !section_verified))
        .then_some(Hold::UnverifiedStructure)
}
