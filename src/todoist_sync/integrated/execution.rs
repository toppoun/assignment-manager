//! Reviewed internal apply. The coordinator owns the writer lock across phases
//! of observation, local intent transitions, remote sends, and readback.

mod full_observation;
mod isolation;
mod preview;

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};

use crate::notion::{NotionCompletionWriter, NotionError};

use super::{
    ApprovalScope, IntegratedAction, IntegratedEntry, IntegratedPlan, IntegratedPlanError,
    ProcessingBudget, RecoveryOperation, Selection,
};
use crate::todoist_sync::{
    PlanAction, PlanEntry,
    apply::{self, AppliedOperation, MetadataWork, OperationStatus, RunBlock},
    completion::{
        CompletionApplyError, CompletionLimits, CompletionOutcome, CompletionRecoveryObservation,
        CompletionSafetyVerifier, CompletionState, EvidenceKind, NotionCompletionInput,
        NotionRecoveryAction, Observation, TodoistCompletionInput, TodoistRecoveryAction,
        notion_apply, todoist_apply,
    },
    state::{CompletionOperation, IntentState, StateError, StateStore, StateWriter},
};

#[cfg(test)]
pub(in crate::todoist_sync) use full_observation::observe_bounded;
pub use full_observation::{
    BindingObservation, FullObservationReport, FullObservationSettings, FullObservationStop,
    ObservationClass, observe_full,
};
pub use isolation::{Isolation, IsolationHold, IsolationStop};
use preview::{Capture, RecoveryPriority};
pub use preview::{
    DetailConflict, ExceededRevocationLimit, IntegratedPlanHash, RecoveryDisposition, Revocation,
};

#[derive(Clone, Copy)]
pub struct IntegratedApplyInput<'a> {
    pub metadata: apply::ApplyInput<'a>,
    pub notion_writer: Option<&'a NotionCompletionWriter<'a>>,
    pub safety: Option<&'a dyn CompletionSafetyVerifier>,
    pub completion_limits: CompletionLimits,
    pub review_policy: Option<ReviewPolicy<'a>>,
    /// Applies to new writes only. The default leaves every kind unbudgeted.
    pub budget: ProcessingBudget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WriteDirections {
    pub metadata: bool,
    pub to_todoist: bool,
    pub to_notion: bool,
}

impl Default for WriteDirections {
    fn default() -> Self {
        Self {
            metadata: true,
            to_todoist: false,
            to_notion: false,
        }
    }
}

impl WriteDirections {
    pub fn allows(self, scope: ApprovalScope) -> bool {
        match scope {
            ApprovalScope::MetadataWrite | ApprovalScope::MetadataRecovery => self.metadata,
            ApprovalScope::CompleteTodoist | ApprovalScope::TodoistCompletionRecovery => {
                self.to_todoist
            }
            ApprovalScope::CompleteNotion | ApprovalScope::NotionCompletionRecovery => {
                self.to_notion
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct ReviewPolicy<'a> {
    pub reader_bot_id: &'a str,
    pub notion_completion_target: Option<&'a crate::notion::NotionCompletionTarget>,
    pub directions: WriteDirections,
}

impl<'a> IntegratedApplyInput<'a> {
    fn completion_target(&self) -> Option<&'a crate::notion::NotionCompletionTarget> {
        match self.review_policy {
            Some(policy) => policy.notion_completion_target,
            None => self.notion_writer.map(NotionCompletionWriter::target),
        }
    }

    /// A confirmed operation was not stopped by any limit seen before it.
    fn forget_rate_limits(&self) {
        self.metadata.todoist.rate_limit_record().forget();
        self.metadata.notion.rate_limit_record().forget();
        if let Some(writer) = self.notion_writer {
            writer.rate_limit_record().forget();
        }
    }

    fn todoist_completion(&self, page_id: &'a str) -> TodoistCompletionInput<'a> {
        TodoistCompletionInput {
            notion: self.metadata.notion,
            notion_properties: self.metadata.notion_properties,
            todoist: self.metadata.todoist,
            state_directory: self.metadata.state_directory,
            target: self.metadata.target,
            page_id,
            safety: self.safety,
        }
    }

    fn notion_completion(&self, page_id: &'a str) -> Option<NotionCompletionInput<'a>> {
        Some(NotionCompletionInput {
            writer: self.notion_writer?,
            notion_properties: self.metadata.notion_properties,
            todoist: self.metadata.todoist,
            state_directory: self.metadata.state_directory,
            target: self.metadata.target,
            page_id,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IntegratedPhase {
    Recovery,
    LocalState,
    NewWrites,
    Unchanged,
}

/// An in-memory review contract. The caller must obtain both the hash and the
/// explicit scopes through its trusted approval interface.
pub struct IntegratedApproval {
    pub hash: IntegratedPlanHash,
    pub scopes: BTreeSet<ApprovalScope>,
}

pub struct IntegratedPreview {
    pub plan: IntegratedPlan,
    pub hash: IntegratedPlanHash,
    pub phase: IntegratedPhase,
    pub recovery: BTreeMap<String, RecoveryDisposition>,
    /// At most one recovery is executed before requesting another preview.
    pub selected_recovery: Option<String>,
    pub isolation: Option<Isolation>,
    pub required_scopes: BTreeSet<ApprovalScope>,
    pub recovery_metadata_limits: Vec<crate::todoist_sync::ExceededLimit>,
    pub recovery_completion_limits: Vec<crate::todoist_sync::completion::ExceededCompletionLimit>,
    pub label_revocations: Vec<Revocation>,
    /// The local safety limit: revocations are counted against `update`.
    pub exceeded_revocation_limit: Option<ExceededRevocationLimit>,
    pub budget: ProcessingBudget,
    /// Why the individual reads contradicted the active list in this capture.
    /// Diagnostic only: not hashed, and no decision reads it.
    pub detail_conflicts: Vec<DetailConflict>,
}

impl IntegratedPreview {
    /// The safety limits of the phase that would run. The local stage writes
    /// nothing remote, so only its own revocations count there; remote
    /// candidates over their limits still stop every new write.
    pub fn within_limits(&self) -> bool {
        match self.phase {
            IntegratedPhase::Recovery => {
                self.recovery_metadata_limits.is_empty()
                    && self.recovery_completion_limits.is_empty()
            }
            IntegratedPhase::LocalState => self.exceeded_revocation_limit.is_none(),
            IntegratedPhase::NewWrites | IntegratedPhase::Unchanged => self.plan.within_limits(),
        }
    }

    pub fn deferred(&self) -> usize {
        self.plan
            .entries
            .iter()
            .filter(|entry| matches!(entry.action, IntegratedAction::Deferred(_)))
            .count()
    }

    pub fn selected_recovery_sends(&self) -> usize {
        usize::from(
            self.selected_recovery
                .as_ref()
                .is_some_and(|page| self.recovery[page].sends()),
        )
    }

    /// A writer is needed to execute a Notion PATCH, or to resolve an
    /// enabled Notion recovery whose fresh writer read has not happened yet.
    pub fn needs_notion_writer(&self) -> bool {
        if self
            .required_scopes
            .contains(&ApprovalScope::CompleteNotion)
            || self
                .required_scopes
                .contains(&ApprovalScope::NotionCompletionRecovery)
        {
            return true;
        }
        if self.recovery.is_empty() {
            return false;
        }
        let selected = self.plan.entries.iter().find_map(|entry| {
            let IntegratedAction::Recover(intent) = &entry.action else {
                return None;
            };
            if self.selected_recovery.as_ref() != Some(&entry.page_id) {
                return None;
            }
            Some((
                self.recovery[&entry.page_id].priority(intent.state)?,
                &entry.page_id,
            ))
        });
        // A Notion candidate still needs its writer read if it could outrank
        // the provisional choice. No durable approval is consulted here.
        self.plan.entries.iter().any(|entry| {
            if self.recovery.get(&entry.page_id) != Some(&RecoveryDisposition::NotionWriterMissing)
            {
                return false;
            }
            let IntegratedAction::Recover(intent) = &entry.action else {
                return false;
            };
            let Some(potential) = potential_notion_recovery(intent) else {
                return false;
            };
            selected.is_none_or(|rank| (potential, &entry.page_id) < rank)
        })
    }
}

fn potential_notion_recovery(intent: &super::RecoveryIntent) -> Option<RecoveryPriority> {
    if intent.state == IntentState::Prepared {
        Some(RecoveryPriority::FirstSend)
    } else {
        intent
            .first_possible_send_at
            .map(|_| RecoveryPriority::Readback)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum IntegratedBlock {
    State(StateError),
    Metadata(RunBlock),
    Completion(CompletionApplyError),
    Notion(NotionError),
    Plan(IntegratedPlanError),
    Encoding,
    PlanChanged,
    ApprovalMissing(BTreeSet<ApprovalScope>),
    Limits,
    RecoveryHeld,
    OperationUnconfirmed,
    ApprovalDenied,
    NotionWriterMissing,
    /// Full observation settings or a processing budget outside their ranges.
    InvalidSettings,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IntegratedStatus {
    Unchanged,
    Held,
    NotExecuted,
    BaselineConfirmed,
    LabelsRevoked,
    Confirmed,
    Rejected,
    OutcomeUnknown,
    ReadbackPending,
    StateWriteFailed,
    /// The binding was not observed, which is neither unchanged nor confirmed.
    Dormant,
    /// Left out by the processing budget: not approved and not executed.
    Deferred,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct IntegratedOperationReport {
    pub page_id: String,
    pub status: IntegratedStatus,
    pub uuid: Option<String>,
    /// A live receipt or a durable record of remote success.
    pub remote_acknowledged: bool,
    /// Set for a confirmed creation whose completion baseline was read back.
    pub baseline_confirmed: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct IntegratedApplyReport {
    pub phase: Option<IntegratedPhase>,
    pub operations: Vec<IntegratedOperationReport>,
    pub block: Option<IntegratedBlock>,
    pub repreview_required: bool,
    pub isolation: Option<Isolation>,
    pub pending_by_state: BTreeMap<IntentState, usize>,
    /// Every contradiction seen by any capture of this apply, once each and in
    /// task order. Diagnostic only.
    pub detail_conflicts: Vec<DetailConflict>,
}

pub fn preview_integrated(
    input: IntegratedApplyInput<'_>,
) -> Result<IntegratedPreview, IntegratedBlock> {
    preview_at(input, &Utc::now)
}

pub(in crate::todoist_sync) fn preview_at(
    input: IntegratedApplyInput<'_>,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<IntegratedPreview, IntegratedBlock> {
    let store = StateStore::open_read_only(input.metadata.state_directory, input.metadata.target)
        .map_err(IntegratedBlock::State)?;
    Ok(Capture::read(input, &store, now, Pins::default())?.preview)
}

pub fn apply_integrated(
    input: IntegratedApplyInput<'_>,
    approval: &IntegratedApproval,
) -> IntegratedApplyReport {
    apply_at(input, approval, &Utc::now)
}

pub(in crate::todoist_sync) fn apply_at(
    input: IntegratedApplyInput<'_>,
    approval: &IntegratedApproval,
    now: &impl Fn() -> DateTime<Utc>,
) -> IntegratedApplyReport {
    apply_reviewed_at(
        input,
        &approval.hash,
        |_, _| Some(approval.scopes.clone()),
        now,
    )
}

/// The callback reads durable approvals after hash and limit validation,
/// while the same writer lock remains held through execution.
pub fn apply_integrated_reviewed(
    input: IntegratedApplyInput<'_>,
    expected: &IntegratedPlanHash,
    authorize: impl FnOnce(&StateStore, &IntegratedPreview) -> Option<BTreeSet<ApprovalScope>>,
) -> IntegratedApplyReport {
    apply_reviewed_at(input, expected, authorize, &Utc::now)
}

fn apply_reviewed_at(
    input: IntegratedApplyInput<'_>,
    expected: &IntegratedPlanHash,
    authorize: impl FnOnce(&StateStore, &IntegratedPreview) -> Option<BTreeSet<ApprovalScope>>,
    now: &impl Fn() -> DateTime<Utc>,
) -> IntegratedApplyReport {
    let mut report = IntegratedApplyReport::default();
    let mut latch = RunLatch::default();
    let result = (|| {
        let writer = StateStore::open_writer(input.metadata.state_directory, input.metadata.target)
            .map_err(IntegratedBlock::State)?;
        let first = Capture::read(input, writer.read(), now, Pins::default())?;
        latch.observe(&first);
        let preview = &first.preview;
        report.phase = Some(preview.phase);
        report.isolation = preview.isolation.clone();
        report.operations = preview
            .plan
            .entries
            .iter()
            .map(|entry| {
                let status = match entry.action {
                    IntegratedAction::Held(_) => IntegratedStatus::Held,
                    IntegratedAction::Recover(ref intent)
                        if preview
                            .recovery
                            .get(&entry.page_id)
                            .is_some_and(|decision| decision.priority(intent.state).is_none()) =>
                    {
                        IntegratedStatus::Held
                    }
                    _ if preview
                        .label_revocations
                        .iter()
                        .any(|row| row.page_id == entry.page_id) =>
                    {
                        IntegratedStatus::NotExecuted
                    }
                    IntegratedAction::Unchanged | IntegratedAction::Skipped(_) => {
                        IntegratedStatus::Unchanged
                    }
                    IntegratedAction::Dormant => IntegratedStatus::Dormant,
                    IntegratedAction::Deferred(_) => IntegratedStatus::Deferred,
                    _ => IntegratedStatus::NotExecuted,
                };
                let uuid = if let IntegratedAction::Recover(intent) = &entry.action {
                    *report.pending_by_state.entry(intent.state).or_default() += 1;
                    Some(intent.uuid.clone())
                } else {
                    None
                };
                IntegratedOperationReport {
                    page_id: entry.page_id.clone(),
                    status,
                    uuid,
                    remote_acknowledged: false,
                    baseline_confirmed: false,
                }
            })
            .collect();
        if &preview.hash != expected {
            return Err(IntegratedBlock::PlanChanged);
        }
        if !preview.within_limits() {
            return Err(IntegratedBlock::Limits);
        }
        let scopes = authorize(writer.read(), preview).ok_or(IntegratedBlock::ApprovalDenied)?;
        let missing: BTreeSet<_> = preview
            .required_scopes
            .difference(&scopes)
            .copied()
            .collect();
        if !missing.is_empty() {
            return Err(IntegratedBlock::ApprovalMissing(missing));
        }
        if preview.needs_notion_writer() && input.notion_writer.is_none() {
            return Err(IntegratedBlock::NotionWriterMissing);
        }
        report.repreview_required = preview.isolation.is_some();
        let result = match preview.phase {
            IntegratedPhase::Recovery => {
                report.repreview_required = true;
                let Some(page_id) = &preview.selected_recovery else {
                    for operation in &mut report.operations {
                        if preview.recovery.contains_key(&operation.page_id) {
                            operation.status = IntegratedStatus::Held;
                        }
                    }
                    return Err(IntegratedBlock::RecoveryHeld);
                };
                let (entry, operation) = preview
                    .plan
                    .entries
                    .iter()
                    .zip(&mut report.operations)
                    .find(|(entry, _)| &entry.page_id == page_id)
                    .expect("selected recovery is a plan entry");
                run_recovery(input, &writer, entry, &first, operation, &mut latch, now)
            }
            IntegratedPhase::LocalState => {
                report.repreview_required = true;
                apply_local(input, &writer, &first, &mut report, &mut latch, now)
            }
            IntegratedPhase::NewWrites => {
                // What is deferred needs another preview and review to run.
                report.repreview_required |= preview.deferred() != 0;
                apply_writes(input, &writer, &first, &mut report, &mut latch, now)
            }
            IntegratedPhase::Unchanged => Ok(()),
        };
        let summary = writer.read().summary().map_err(IntegratedBlock::State);
        if let Ok(summary) = &summary {
            report.pending_by_state = summary
                .intents
                .iter()
                .filter(|(state, _)| !matches!(state, IntentState::Confirmed | IntentState::Failed))
                .map(|(&state, &count)| (state, count))
                .collect();
        }
        result.and(summary.map(|_| ()))
    })();
    report.block = result.err();
    report.repreview_required |= report.block.is_some();
    report.detail_conflicts = latch.conflicts.into_iter().collect();
    report
}

#[cfg(test)]
thread_local! {
    // Removes the latch, so that a test can show what it prevents.
    pub(in crate::todoist_sync) static UNLATCHED: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
    // Chooses afresh in every capture, so that a test can show what the pinned
    // selection prevents.
    pub(in crate::todoist_sync) static UNPINNED_SELECTION: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

/// What later captures of one apply keep from its first capture.
///
/// Once one capture observes every binding, all later captures do too.
/// Otherwise the run's own completion would make a binding dormant and stop
/// the run as if something outside had changed.
///
/// The budget's selection is fixed for new writes: a later capture chooses only
/// among the reviewed candidates, so neither a confirmed write nor an outside
/// change brings in a candidate that was deferred.
#[derive(Default)]
struct RunLatch {
    pinned: bool,
    selection: Option<Selection>,
    /// Diagnostic record of the contradictions of every capture so far.
    conflicts: BTreeSet<DetailConflict>,
}

/// Inputs of a capture that an earlier capture of the same apply decided.
#[derive(Default, Clone, Copy)]
pub(super) struct Pins<'a> {
    /// An earlier capture observed every binding.
    pub(super) observe_all: bool,
    pub(super) selection: Option<&'a Selection>,
}

impl RunLatch {
    fn observe(&mut self, capture: &Capture) {
        self.pinned |= !capture.preview.plan.dormancy.enabled;
        self.conflicts
            .extend(capture.preview.detail_conflicts.iter().cloned());
        #[cfg(test)]
        if UNLATCHED.get() {
            self.pinned = false;
        }
    }

    fn capture(
        &mut self,
        input: IntegratedApplyInput<'_>,
        writer: &StateWriter,
        now: &impl Fn() -> DateTime<Utc>,
    ) -> Result<Capture, IntegratedBlock> {
        let pins = Pins {
            observe_all: self.pinned,
            selection: self.selection.as_ref(),
        };
        let capture = Capture::read(input, writer.read(), now, pins)?;
        self.observe(&capture);
        Ok(capture)
    }
}

fn apply_local(
    input: IntegratedApplyInput<'_>,
    writer: &StateWriter,
    capture: &Capture,
    report: &mut IntegratedApplyReport,
    latch: &mut RunLatch,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<(), IntegratedBlock> {
    let mut revocations = capture.preview.label_revocations.iter().peekable();
    let mut processed = BTreeSet::new();
    for (entry, operation) in capture
        .preview
        .plan
        .entries
        .iter()
        .zip(&mut report.operations)
    {
        let revokes_labels = revocations
            .peek()
            .is_some_and(|row| row.page_id == entry.page_id);
        if !entry.action.updates_baseline() && !revokes_labels {
            continue;
        }
        let fresh = capture
            .preview
            .isolation
            .as_ref()
            .map(|_| latch.capture(input, writer, now))
            .transpose()?;
        if let Some(fresh) = &fresh {
            let pending = |page: &str| !processed.contains(page);
            if !same_isolation(capture, fresh)
                || capture.active_ids != fresh.active_ids
                || fresh.preview.exceeded_revocation_limit.is_some()
                || (processed.is_empty() && fresh.preview.hash != capture.preview.hash)
                || !capture
                    .preview
                    .plan
                    .entries
                    .iter()
                    .filter(|row| pending(&row.page_id))
                    .eq(fresh
                        .preview
                        .plan
                        .entries
                        .iter()
                        .filter(|row| pending(&row.page_id)))
                || !revocations.clone().eq(fresh
                    .preview
                    .label_revocations
                    .iter()
                    .filter(|row| pending(&row.page_id)))
            {
                return Err(IntegratedBlock::PlanChanged);
            }
        }
        match &entry.action {
            IntegratedAction::InitializeBaseline(agreement)
            | IntegratedAction::UpdateBaseline(crate::todoist_sync::Change {
                after: agreement,
                ..
            }) => {
                fresh
                    .as_ref()
                    .unwrap_or(capture)
                    .agree(writer, entry, agreement)
                    .inspect_err(|_| {
                        operation.status = IntegratedStatus::StateWriteFailed;
                    })?;
                operation.status = IntegratedStatus::BaselineConfirmed;
                operation.baseline_confirmed = true;
            }
            _ if revokes_labels => {
                let revocation = revocations.next().unwrap();
                writer
                    .revoke_missing_labels(
                        &revocation.page_id,
                        &revocation.task_id,
                        &revocation.retained,
                    )
                    .map_err(|error| {
                        operation.status = IntegratedStatus::StateWriteFailed;
                        IntegratedBlock::State(error)
                    })?;
                operation.status = IntegratedStatus::LabelsRevoked;
            }
            _ => {}
        }
        processed.insert(entry.page_id.as_str());
    }
    Ok(())
}

fn run_recovery(
    input: IntegratedApplyInput<'_>,
    writer: &StateWriter,
    entry: &IntegratedEntry,
    capture: &Capture,
    report: &mut IntegratedOperationReport,
    latch: &mut RunLatch,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<(), IntegratedBlock> {
    let IntegratedAction::Recover(intent) = &entry.action else {
        return Err(IntegratedBlock::PlanChanged);
    };
    report.uuid = Some(intent.uuid.clone());
    let preview = &capture.preview;
    let matches = |observation: &CompletionRecoveryObservation| {
        matches_recovery_observation(entry, &capture.identity.notion_parent, observation)
    };
    match preview.recovery[&entry.page_id] {
        RecoveryDisposition::Metadata(decision) => {
            // Re-observe immediately before recovery dispatch and recheck the
            // decision, capacity and scope using the same capture as preview.
            let refreshed = latch.capture(input, writer, now)?;
            if refreshed.preview.hash != preview.hash {
                return Err(IntegratedBlock::PlanChanged);
            }
            let saved = writer
                .read()
                .intent(&intent.uuid)
                .map_err(IntegratedBlock::State)?;
            record_metadata(
                apply::dispatch_metadata(
                    input.metadata,
                    writer,
                    MetadataWork::Recovery(&saved, decision),
                    now,
                ),
                report,
            )
        }
        RecoveryDisposition::Todoist(decision) => {
            let result = todoist_apply::recover_locked(
                &input.todoist_completion(&entry.page_id),
                writer,
                &intent.uuid,
                |proposal| proposal.action == decision && matches(proposal.observation),
                now,
            );
            record_completion(writer, result, report)
        }
        RecoveryDisposition::Notion(decision) => {
            let result = notion_apply::recover_locked(
                &input
                    .notion_completion(&entry.page_id)
                    .ok_or(IntegratedBlock::RecoveryHeld)?,
                writer,
                &intent.uuid,
                |proposal| proposal.action == decision && matches(proposal.observation),
                now,
            );
            record_completion(writer, result, report)
        }
        _ => Err(IntegratedBlock::RecoveryHeld),
    }
}

struct CompletedWrite<'a> {
    approved: &'a IntegratedEntry,
    task_id: String,
}

fn apply_writes(
    input: IntegratedApplyInput<'_>,
    writer: &StateWriter,
    first: &Capture,
    report: &mut IntegratedApplyReport,
    latch: &mut RunLatch,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<(), IntegratedBlock> {
    let mut processed: BTreeMap<&str, CompletedWrite<'_>> = BTreeMap::new();
    let mut expected_active = first.active_ids.clone();
    if input.budget.is_enabled() {
        latch.selection = Some(super::selection(&first.preview.plan, input.budget));
    }
    #[cfg(test)]
    if UNPINNED_SELECTION.get() {
        latch.selection = None;
    }
    for (entry, operation) in first
        .preview
        .plan
        .entries
        .iter()
        .zip(&mut report.operations)
    {
        if entry.action.write_scope().is_none() {
            continue;
        }
        let fresh = latch.capture(input, writer, now)?;
        if processed.is_empty() {
            if first.preview.hash != fresh.preview.hash {
                return Err(IntegratedBlock::PlanChanged);
            }
        } else {
            verify_remaining(first, &fresh, &processed, &expected_active)?;
        }
        apply_one(input, writer, &fresh, entry, operation, now)?;
        input.forget_rate_limits();
        let bound = writer
            .read()
            .binding(&entry.page_id)
            .map_err(IntegratedBlock::State)?
            .ok_or(IntegratedBlock::PlanChanged)?;
        match entry.action {
            IntegratedAction::CreateTodoist(_) => {
                expected_active.insert(bound.task_id.clone());
            }
            IntegratedAction::CompleteTodoist(_) => {
                expected_active.remove(&bound.task_id);
            }
            _ => {}
        }
        processed.insert(
            &entry.page_id,
            CompletedWrite {
                approved: entry,
                task_id: bound.task_id,
            },
        );
    }

    if processed
        .values()
        .any(|write| matches!(write.approved.action, IntegratedAction::CreateTodoist(_)))
    {
        // Initialize only the bindings this run actually created, after the
        // last external write. A new agreement requires another preview.
        report.repreview_required = true;
        let fresh = latch.capture(input, writer, now)?;
        verify_remaining(first, &fresh, &processed, &expected_active)?;
        for (entry, operation) in fresh
            .preview
            .plan
            .entries
            .iter()
            .zip(&mut report.operations)
        {
            if processed.get(entry.page_id.as_str()).is_some_and(|write| {
                matches!(write.approved.action, IntegratedAction::CreateTodoist(_))
            }) {
                let IntegratedAction::InitializeBaseline(agreement) = &entry.action else {
                    return Err(IntegratedBlock::PlanChanged);
                };
                fresh.agree(writer, entry, agreement)?;
                operation.baseline_confirmed = true;
            }
        }
    }
    Ok(())
}

fn verify_remaining(
    initial: &Capture,
    fresh: &Capture,
    processed: &BTreeMap<&str, CompletedWrite<'_>>,
    expected_active: &BTreeSet<String>,
) -> Result<(), IntegratedBlock> {
    if !same_isolation(initial, fresh)
        || expected_active != &fresh.active_ids
        // The remote safety limits, whatever phase this capture alone would take.
        || !fresh.preview.plan.within_limits()
        || !fresh.preview.label_revocations.is_empty()
    {
        return Err(IntegratedBlock::PlanChanged);
    }
    let open = |entry: &&IntegratedEntry| !processed.contains_key(entry.page_id.as_str());
    if !initial.preview.plan.entries.iter().filter(open).eq(fresh
        .preview
        .plan
        .entries
        .iter()
        .filter(open))
    {
        return Err(IntegratedBlock::PlanChanged);
    }
    let matches_processed = fresh.preview.plan.entries.iter().filter_map(|entry| {
        let prior = processed.get(entry.page_id.as_str())?;
        Some((entry, prior))
    });
    let mut matched = 0;
    for (entry, prior) in matches_processed {
        let expected_notion = match &prior.approved.action {
            IntegratedAction::CompleteNotion { destination, .. } => Observation::Confirmed {
                state: CompletionState::Complete,
                evidence: EvidenceKind::NotionStatus {
                    option_id: destination.complete_option_id.clone(),
                },
            },
            _ => prior.approved.notion.clone(),
        };
        let complete = matches!(
            prior.approved.action,
            IntegratedAction::CompleteTodoist(_) | IntegratedAction::CompleteNotion { .. }
        );
        let Some(current) = &entry.todoist else {
            return Err(IntegratedBlock::PlanChanged);
        };
        let expected_state = if complete {
            CompletionState::Complete
        } else {
            CompletionState::Incomplete
        };
        if entry.task_id.as_deref() != Some(prior.task_id.as_str())
            || entry.notion != expected_notion
            || !matches!(current.current, Observation::Confirmed { state, .. } if state == expected_state)
            || (complete
                && !entry.baseline.as_ref().is_some_and(|baseline| {
                    baseline.state == expected_state
                        && baseline.todoist_completed_at == current.completed_at
                        && notion_option(&entry.notion) == Some(baseline.notion_option_id.as_str())
                }))
        {
            return Err(IntegratedBlock::PlanChanged);
        }
        matched += 1;
    }
    if matched != processed.len() {
        return Err(IntegratedBlock::PlanChanged);
    }
    Ok(())
}

fn same_isolation(initial: &Capture, fresh: &Capture) -> bool {
    initial.identity == fresh.identity
        && initial.preview.isolation == fresh.preview.isolation
        && initial.protected_state == fresh.protected_state
        && initial.preview.recovery == fresh.preview.recovery
        && fresh.preview.selected_recovery.is_none()
}

fn notion_option(observation: &Observation) -> Option<&str> {
    match observation {
        Observation::Confirmed {
            evidence: EvidenceKind::NotionStatus { option_id },
            ..
        } => Some(option_id),
        _ => None,
    }
}

fn matches_recovery_observation(
    entry: &IntegratedEntry,
    notion_parent: &str,
    current: &CompletionRecoveryObservation,
) -> bool {
    let known_status = match &entry.notion {
        Observation::Confirmed {
            state,
            evidence: EvidenceKind::NotionStatus { option_id },
        } => Some((option_id.as_str(), *state == CompletionState::Complete)),
        _ => None,
    };
    known_status.is_some()
        && current.notion_database_id == notion_parent
        && current
            .notion_status
            .as_ref()
            .map(|(id, done)| (id.as_str(), *done))
            == known_status
        && entry.todoist.as_ref().is_some_and(|task| {
            task.current == current.todoist
                && task.completed_at == current.completed_at
                && task.parent_id == current.parent_id
                && task.section_id == current.section_id
        })
}

fn apply_one(
    input: IntegratedApplyInput<'_>,
    writer: &StateWriter,
    checked: &Capture,
    entry: &IntegratedEntry,
    report: &mut IntegratedOperationReport,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<(), IntegratedBlock> {
    let action = match &entry.action {
        IntegratedAction::CreateTodoist(fields) => PlanAction::Create(fields.clone()),
        IntegratedAction::UpdateTodoist(fields) => PlanAction::Update(fields.clone()),
        IntegratedAction::CompleteTodoist(expectation) => {
            let result = todoist_apply::apply_locked(
                &input.todoist_completion(&entry.page_id),
                writer,
                None,
                |proposal| {
                    &proposal.expectation == expectation
                        && entry.task_id.as_deref() == Some(&proposal.task_id)
                        && notion_option(&entry.notion) == Some(&proposal.notion_status_option_id)
                        && proposal.notion_database_id == checked.identity.notion_parent
                        && entry
                            .todoist
                            .as_ref()
                            .is_some_and(|evidence| evidence.section_id == proposal.section_id)
                },
                now,
            );
            return record_completion(writer, result, report);
        }
        IntegratedAction::CompleteNotion {
            expectation,
            destination,
        } => {
            let result = notion_apply::apply_locked(
                &input
                    .notion_completion(&entry.page_id)
                    .ok_or(IntegratedBlock::PlanChanged)?,
                writer,
                None,
                |proposal| {
                    &proposal.expectation == expectation
                        && &proposal.writer_target == destination
                        && entry.task_id.as_deref() == Some(&proposal.task_id)
                        && notion_option(&entry.notion) == Some(&proposal.before_status_id)
                        && entry
                            .todoist
                            .as_ref()
                            .and_then(|evidence| evidence.completed_at)
                            == Some(proposal.todoist_completed_at)
                        && entry.todoist.as_ref().is_some_and(|evidence| {
                            evidence.parent_id == proposal.parent_id
                                && evidence.section_id == proposal.section_id
                        })
                },
                now,
            );
            return record_completion(writer, result, report);
        }
        _ => return Err(IntegratedBlock::PlanChanged),
    };
    let metadata = PlanEntry {
        page_id: entry.page_id.clone(),
        task_id: entry.task_id.clone(),
        action,
        held_fields: Vec::new(),
        observed_managed_labels: None,
    };
    record_metadata(
        apply::dispatch_metadata(input.metadata, writer, MetadataWork::New(&metadata), now),
        report,
    )
}

fn record_metadata(
    (result, outcome): (Option<AppliedOperation>, Result<(), RunBlock>),
    report: &mut IntegratedOperationReport,
) -> Result<(), IntegratedBlock> {
    if let Some(operation) = result {
        report.uuid = operation.uuid;
        report.remote_acknowledged = operation.remote_succeeded;
        report.status = match operation.status {
            OperationStatus::Confirmed => IntegratedStatus::Confirmed,
            OperationStatus::Rejected => IntegratedStatus::Rejected,
            _ if operation.unresolved_outcome => IntegratedStatus::OutcomeUnknown,
            OperationStatus::StateFailed(_) => IntegratedStatus::StateWriteFailed,
            _ if operation.remote_succeeded => IntegratedStatus::ReadbackPending,
            _ => IntegratedStatus::NotExecuted,
        };
    } else if matches!(&outcome, Err(RunBlock::State(_))) {
        report.status = IntegratedStatus::StateWriteFailed;
    }
    outcome.map_err(IntegratedBlock::Metadata)?;
    if report.status != IntegratedStatus::Confirmed {
        return Err(IntegratedBlock::OperationUnconfirmed);
    }
    Ok(())
}

fn record_completion(
    writer: &StateWriter,
    outcome: Result<CompletionOutcome, CompletionApplyError>,
    report: &mut IntegratedOperationReport,
) -> Result<(), IntegratedBlock> {
    match outcome {
        Ok(CompletionOutcome::Confirmed { uuid, acknowledged }) => {
            report.uuid = Some(uuid);
            report.remote_acknowledged = acknowledged;
            report.status = IntegratedStatus::Confirmed;
            report.baseline_confirmed = true;
            Ok(())
        }
        Ok(CompletionOutcome::Rejected { uuid }) => {
            report.uuid = Some(uuid);
            report.status = IntegratedStatus::Rejected;
            Err(IntegratedBlock::OperationUnconfirmed)
        }
        Ok(CompletionOutcome::Pending {
            uuid,
            state,
            reason,
        }) => {
            report.uuid = Some(uuid);
            report.remote_acknowledged = state == IntentState::RemoteSucceeded;
            report.status = if report.remote_acknowledged {
                IntegratedStatus::ReadbackPending
            } else {
                IntegratedStatus::OutcomeUnknown
            };
            Err(IntegratedBlock::Completion(reason))
        }
        Err(error) => {
            let pending = writer.read().pending_completion_intents();
            if let Ok(intents) = &pending
                && let Some(intent) = intents
                    .iter()
                    .find(|intent| intent.page_id() == report.page_id)
            {
                report.uuid = Some(intent.uuid().into());
                report.remote_acknowledged = intent.remote_success_at().is_some();
                report.status = if report.remote_acknowledged {
                    IntegratedStatus::ReadbackPending
                } else if intent.first_possible_send_at().is_some() {
                    IntegratedStatus::OutcomeUnknown
                } else {
                    IntegratedStatus::NotExecuted
                };
            } else if matches!(error, CompletionApplyError::State(_)) {
                report.status = IntegratedStatus::StateWriteFailed;
            }
            Err(IntegratedBlock::Completion(error))
        }
    }
}
