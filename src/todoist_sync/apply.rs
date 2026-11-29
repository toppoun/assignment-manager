//! Explicit apply with approval and write-time revalidation. This module never writes to Notion.

use std::{collections::BTreeSet, path::Path, slice};

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::{
    notion::{
        AssignmentReadProperties, NotionAssignmentSnapshot, NotionClient, NotionError,
        NotionTarget, normalize_data_source_id,
    },
    todoist::{Account, CommandOutcome, Project, Task, TodoistClient, TodoistError},
};

use super::{
    ChangeLimits, ExceededLimit, MappingSettings, PlanAction, PlanEntry, PlanError, PlanInput,
    SyncPlan, SyncState, SyncTarget, TodoistSnapshot,
    plan::exceeded_limits,
    plan_sync, recovery,
    state::{
        FirstSendRejection, IntentOperation, IntentRecord, IntentState, StateError, StateStore,
        StateWriter,
    },
};

mod reviewed;
#[cfg(test)]
mod tests;
pub use reviewed::{
    PlanHash, Preview, PreviewPhase, RecoveryDecision, RecoveryPreview, apply_reviewed,
    policy_fingerprint, preview, verify_target, verify_target_parent,
};

#[derive(Clone, Copy)]
pub struct ApplyInput<'a> {
    pub notion: &'a NotionClient,
    pub notion_target: &'a NotionTarget,
    pub notion_properties: &'a AssignmentReadProperties,
    pub todoist: &'a TodoistClient,
    /// An exclusively dedicated and explicitly initialized state directory.
    pub state_directory: &'a Path,
    pub target: &'a SyncTarget,
    pub settings: &'a MappingSettings,
    pub limits: ChangeLimits,
}

/// The caller authorizes precisely this proposal. Recovery and new writes are
/// approved independently because the former can change the latter's plan.
pub enum ApplyProposal<'a> {
    Recovery {
        plan: &'a SyncPlan,
        sends: &'a [RecoverySend<'a>],
    },
    NewChanges(&'a SyncPlan),
}

pub struct RecoverySend<'a> {
    pub intent: &'a IntentRecord,
    pub kind: ChangeKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Create,
    Update,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Succeeded,
    Unchanged,
    Blocked,
    Partial,
    OutcomeUnknown,
    NeedsReview,
    Busy,
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RunBlock {
    ScopeMismatch,
    IneligibleProject,
    State(StateError),
    Notion(NotionError),
    Todoist(TodoistError),
    Plan(PlanError),
    Limits(Vec<ExceededLimit>),
    ApprovalDenied,
    PlanHashMismatch,
    PlanEncoding,
    PlanChanged,
    Entropy,
    OperationNeedsRecovery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryHold {
    NotProcessed,
    ManualReview,
    ReplayExpired,
    InvalidClock,
    NotionPageNotObserved,
    TaskNotObserved,
    CurrentPlanDiffers,
    TaskExpectationsDiffer,
    AfterObservedWithoutReceipt,
    ReadbackNotObserved,
    ReadbackFailed(TodoistError),
    ReadbackMismatch,
}

#[derive(Debug, PartialEq, Eq)]
pub enum OperationStatus {
    NotSent,
    Confirmed,
    Rejected,
    Unknown,
    ReadbackFailed(TodoistError),
    ReadbackMismatch,
    StateFailed(StateError),
    Deferred(RecoveryHold),
}

#[derive(Debug)]
pub struct AppliedOperation {
    pub page_id: String,
    pub uuid: Option<String>,
    pub recovery: bool,
    pub sent: bool,
    /// An earlier dispatch might have succeeded even when this run sent nothing.
    pub unresolved_outcome: bool,
    /// Whether the authenticated API response proved success, including past success.
    /// Local persistence may still have failed.
    pub remote_succeeded: bool,
    pub status: OperationStatus,
}

#[derive(Debug, Default)]
pub struct ApplyReport {
    pub block: Option<RunBlock>,
    pub operations: Vec<AppliedOperation>,
    pub planned_create: usize,
    pub planned_update: usize,
    pub held_rows: usize,
    pub held_fields: usize,
    pub repreview_required: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ApplyCounts {
    pub sent: usize,
    pub remote_succeeded: usize,
    pub confirmed: usize,
    pub rejected: usize,
    pub unknown: usize,
    pub recovered: usize,
    /// Deferred operations plus other held plan rows. Field holds are reported separately.
    pub held: usize,
}

impl ApplyReport {
    pub fn counts(&self) -> ApplyCounts {
        let mut counts = ApplyCounts {
            held: self.held_rows,
            ..ApplyCounts::default()
        };
        for operation in &self.operations {
            counts.sent += usize::from(operation.sent);
            counts.remote_succeeded += usize::from(operation.remote_succeeded);
            counts.unknown += usize::from(operation.unresolved_outcome);
            match operation.status {
                OperationStatus::Confirmed => {
                    counts.confirmed += 1;
                    counts.recovered += usize::from(operation.recovery);
                }
                OperationStatus::Rejected => counts.rejected += 1,
                OperationStatus::Unknown => {}
                _ => counts.held += 1,
            }
        }
        counts
    }

    pub fn status(&self) -> RunStatus {
        let counts = self.counts();
        if matches!(self.block, Some(RunBlock::State(StateError::Busy)))
            && self.operations.is_empty()
        {
            RunStatus::Busy
        } else if counts.unknown != 0 {
            RunStatus::OutcomeUnknown
        } else if counts.remote_succeeded != 0
            && (self.block.is_some() || counts.rejected != 0 || counts.held != 0)
        {
            RunStatus::Partial
        } else if matches!(
            self.block,
            Some(
                RunBlock::ScopeMismatch
                    | RunBlock::IneligibleProject
                    | RunBlock::Limits(_)
                    | RunBlock::ApprovalDenied
                    | RunBlock::PlanHashMismatch
                    | RunBlock::PlanChanged
            )
        ) {
            RunStatus::Blocked
        } else if self.block.is_some() || counts.rejected != 0 {
            RunStatus::Failed
        } else if counts.held != 0 || self.held_fields != 0 {
            RunStatus::NeedsReview
        } else if counts.confirmed != 0 {
            RunStatus::Succeeded
        } else {
            RunStatus::Unchanged
        }
    }
}

/// Acquire the writer for the run, recover pending intents, then apply an
/// approved current plan. Approvals must be supplied explicitly. Observations
/// made immediately before dispatch cannot prevent concurrent external edits.
pub fn apply(input: ApplyInput<'_>, approve: impl FnMut(ApplyProposal<'_>) -> bool) -> ApplyReport {
    apply_at(input, approve, &Utc::now)
}

fn apply_at<'a>(
    input: ApplyInput<'a>,
    mut approve: impl FnMut(ApplyProposal<'_>) -> bool,
    now: &'a dyn Fn() -> DateTime<Utc>,
) -> ApplyReport {
    let writer = match StateStore::open_writer(input.state_directory, input.target) {
        Ok(writer) => writer,
        Err(error) => {
            return ApplyReport {
                block: Some(RunBlock::State(error)),
                ..ApplyReport::default()
            };
        }
    };
    let mut run = Execution::new(input, &writer, now);
    run.report.block = run.execute(&mut approve).err();
    // Keep unsent pending operations visible when a budget, approval, or earlier
    // operation interrupted the run. Do not obscure the original failure.
    if run.report.block.is_some() {
        run.report_unprocessed();
    }
    run.report
}

pub(super) struct Observation {
    pub(super) notion: NotionAssignmentSnapshot,
    pub(super) notion_parent: String,
    pub(super) account: Account,
    pub(super) project: Project,
    pub(super) tasks: Vec<Task>,
}

impl Observation {
    pub(super) fn read(input: &ApplyInput<'_>, target: &SyncTarget) -> Result<Self, RunBlock> {
        if normalize_data_source_id(&input.notion_target.assignments_data_source_id).as_deref()
            != Some(target.notion_data_source_id.as_str())
        {
            return Err(RunBlock::ScopeMismatch);
        }
        let account = input.todoist.account().map_err(RunBlock::Todoist)?;
        if account.id != target.todoist_account_id {
            return Err(RunBlock::ScopeMismatch);
        }
        let project = input
            .todoist
            .project(&target.todoist_project_id)
            .map_err(RunBlock::Todoist)?;
        if !project.is_active_private_project() {
            return Err(RunBlock::IneligibleProject);
        }
        let (notion, notion_parent) = input
            .notion
            .read_assignment_snapshot_with_parent(input.notion_target, input.notion_properties)
            .map_err(RunBlock::Notion)?;
        let tasks = input
            .todoist
            .active_tasks(&target.todoist_project_id)
            .map_err(RunBlock::Todoist)?;
        Ok(Self {
            notion,
            notion_parent,
            account,
            project,
            tasks,
        })
    }

    fn plan(&self, input: &ApplyInput<'_>, state: &SyncState) -> Result<SyncPlan, RunBlock> {
        plan_sync(PlanInput {
            target: &state.target,
            notion: Some(&self.notion),
            todoist: Some(TodoistSnapshot {
                account: &self.account,
                project: &self.project,
                active_tasks: &self.tasks,
                confirmed_moves: &[],
            }),
            state,
            settings: input.settings,
            limits: input.limits,
        })
        .map_err(RunBlock::Plan)
    }
}

#[derive(Default)]
struct Writes {
    create: usize,
    update: usize,
}

impl Writes {
    fn add(&mut self, kind: ChangeKind) {
        match kind {
            ChangeKind::Create => self.create += 1,
            ChangeKind::Update => self.update += 1,
        }
    }
}

struct Execution<'a> {
    input: ApplyInput<'a>,
    writer: &'a StateWriter,
    now: &'a dyn Fn() -> DateTime<Utc>,
    report: ApplyReport,
    attempted: Writes,
    processed: BTreeSet<String>,
}

impl<'a> Execution<'a> {
    fn new(
        input: ApplyInput<'a>,
        writer: &'a StateWriter,
        now: &'a dyn Fn() -> DateTime<Utc>,
    ) -> Self {
        Self {
            input,
            writer,
            now,
            report: ApplyReport::default(),
            attempted: Writes::default(),
            processed: BTreeSet::new(),
        }
    }
}

// The integrated coordinator holds the same writer and has matched the exact
// entry against the latest observation. Keep command preparation/send/readback
// on the original metadata execution path.
pub(super) fn dispatch_metadata(
    input: ApplyInput<'_>,
    writer: &StateWriter,
    work: MetadataWork<'_>,
    now: &dyn Fn() -> DateTime<Utc>,
) -> (Option<AppliedOperation>, Result<(), RunBlock>) {
    let mut execution = Execution::new(input, writer, now);
    let result = match work {
        MetadataWork::New(entry) => execution.dispatch_entry(entry),
        MetadataWork::Recovery(intent, RecoveryDecision::Send(kind)) => {
            execution.dispatch(intent, kind, true, now())
        }
        MetadataWork::Recovery(intent, RecoveryDecision::Readback) => {
            let mut operation = execution.operation(intent, true);
            operation.remote_succeeded = true;
            let result = intent
                .remote_task_id()
                .ok_or(RunBlock::State(StateError::InvalidDatabase))
                .and_then(|task_id| execution.read_back(&mut operation, intent.uuid(), task_id));
            execution.report.operations.push(operation);
            result
        }
        MetadataWork::Recovery(_, RecoveryDecision::Hold(_)) => Err(RunBlock::PlanChanged),
    };
    (execution.report.operations.pop(), result)
}

pub(super) enum MetadataWork<'a> {
    New(&'a PlanEntry),
    Recovery(&'a IntentRecord, RecoveryDecision),
}

impl Execution<'_> {
    fn execute(
        &mut self,
        approve: &mut impl FnMut(ApplyProposal<'_>) -> bool,
    ) -> Result<(), RunBlock> {
        let mut view = self.observe()?;
        let pending = self
            .writer
            .read()
            .pending_intents()
            .map_err(RunBlock::State)?;
        let mut recovered_local_state = false;
        self.plan(&view)?;
        for intent in pending
            .iter()
            .filter(|intent| intent.state() == IntentState::RemoteSucceeded)
        {
            let task = intent
                .remote_task_id()
                .ok_or(RunBlock::State(StateError::InvalidDatabase))?;
            let mut operation = self.operation(intent, true);
            operation.remote_succeeded = true;
            let result = self.read_back(&mut operation, intent.uuid(), task);
            recovered_local_state |= operation.status == OperationStatus::Confirmed;
            self.processed.insert(intent.page_id().to_owned());
            self.report.operations.push(operation);
            result?;
        }
        if recovered_local_state {
            view = self.observe()?;
        }
        let (state, plan) = self.plan(&view)?;
        let mut sendable = Vec::new();
        for intent in pending
            .iter()
            .filter(|intent| intent.state() != IntentState::RemoteSucceeded)
        {
            match recovery::recheck(intent, &view, &state, self.input.settings, (self.now)()) {
                Ok(kind) => sendable.push(RecoverySend { intent, kind }),
                Err(reason) => self.defer(intent, reason)?,
            }
        }
        self.note_plan(&plan, &sendable);
        self.check_limits(&view, &plan, &sendable)?;

        if !sendable.is_empty() {
            if !approve(ApplyProposal::Recovery {
                plan: &plan,
                sends: &sendable,
            }) {
                return Err(RunBlock::ApprovalDenied);
            }
            for (index, send) in sendable.iter().enumerate() {
                view = self.observe()?;
                let (state, fresh_plan) = self.plan(&view)?;
                self.check_limits(&view, &fresh_plan, &sendable[index..])?;
                // Each command is checked again immediately before send, including children,
                // course names, label/description values, capacity and current ownership.
                let now = (self.now)();
                if let Err(reason) =
                    recovery::recheck(send.intent, &view, &state, self.input.settings, now)
                {
                    self.defer(send.intent, reason)?;
                    return Err(RunBlock::PlanChanged);
                }
                self.dispatch(send.intent, send.kind, true, now)?;
                self.processed.insert(send.intent.page_id().to_owned());
            }
            view = self.observe()?;
        }

        let (_, plan) = self.plan(&view)?;
        self.note_plan(&plan, &[]);
        self.check_limits(&view, &plan, &[])?;
        let sends: Vec<_> = writes(&plan).collect();
        if sends.is_empty() {
            return Ok(());
        }
        if !approve(ApplyProposal::NewChanges(&plan)) {
            return Err(RunBlock::ApprovalDenied);
        }
        for (index, entry) in sends.iter().enumerate() {
            view = self.observe()?;
            let (_, refreshed) = self.plan(&view)?;
            self.check_limits(&view, &refreshed, &[])?;
            if !writes(&refreshed).eq(sends[index..].iter().copied()) {
                return Err(RunBlock::PlanChanged);
            }
            self.dispatch_entry(entry)?;
        }
        Ok(())
    }

    fn dispatch_entry(&mut self, entry: &PlanEntry) -> Result<(), RunBlock> {
        let (kind, operation) = match &entry.action {
            PlanAction::Create(fields) => (
                ChangeKind::Create,
                IntentOperation::Create {
                    temp_id: random_uuid()?,
                    fields: fields.clone(),
                },
            ),
            PlanAction::Update(changes) => (
                ChangeKind::Update,
                IntentOperation::Update {
                    task_id: entry.task_id.clone().ok_or(RunBlock::PlanChanged)?,
                    changes: changes.clone(),
                },
            ),
            _ => unreachable!("write entries only"),
        };
        let uuid = random_uuid()?;
        let now = (self.now)();
        self.writer
            .prepare(&entry.page_id, &uuid, operation, now)
            .map_err(RunBlock::State)?;
        let intent = self.writer.read().intent(&uuid).map_err(RunBlock::State)?;
        self.dispatch(&intent, kind, false, (self.now)())?;
        self.processed.insert(entry.page_id.clone());
        Ok(())
    }

    fn observe(&self) -> Result<Observation, RunBlock> {
        Observation::read(&self.input, self.writer.read().target())
    }

    fn plan(&self, view: &Observation) -> Result<(SyncState, SyncPlan), RunBlock> {
        let mut state = self.writer.read().plan_state().map_err(RunBlock::State)?;
        let compute = |state: &SyncState| view.plan(&self.input, state);
        let mut plan = compute(&state)?;
        let mut revoked = false;
        for entry in &plan.entries {
            if let (Some(task_id), Some(observed)) =
                (&entry.task_id, &entry.observed_managed_labels)
            {
                revoked |= self
                    .writer
                    .revoke_missing_labels(&entry.page_id, task_id, observed)
                    .map_err(RunBlock::State)?;
            }
        }
        if revoked {
            state = self.writer.read().plan_state().map_err(RunBlock::State)?;
            plan = compute(&state)?;
        }
        self.filter_processed(&mut plan, view.tasks.len());
        Ok((state, plan))
    }

    fn filter_processed(&self, plan: &mut SyncPlan, active: usize) {
        // Never schedule a second operation for a page already dealt with in this run.
        plan.entries
            .retain(|entry| !self.processed.contains(&entry.page_id));
        plan.counts.create = writes(plan)
            .filter(|e| matches!(e.action, PlanAction::Create(_)))
            .count();
        plan.counts.update = writes(plan)
            .filter(|e| matches!(e.action, PlanAction::Update(_)))
            .count();
        plan.counts.held = plan
            .entries
            .iter()
            .filter(|e| matches!(e.action, PlanAction::Held(_)))
            .count();
        plan.counts.unchanged = plan
            .entries
            .iter()
            .filter(|e| matches!(e.action, PlanAction::Unchanged))
            .count();
        plan.counts.skipped = plan
            .entries
            .iter()
            .filter(|e| matches!(e.action, PlanAction::Skipped(_)))
            .count();
        plan.counts.held_fields = plan
            .entries
            .iter()
            .map(|entry| entry.held_fields.len())
            .sum();
        plan.exceeded_limits = exceeded_limits(
            plan.counts.create,
            plan.counts.update,
            active,
            self.input.limits,
        );
    }

    fn note_plan(&mut self, plan: &SyncPlan, recovery: &[RecoverySend<'_>]) {
        let mut writes = self.recovery_writes(recovery);
        writes.create += plan.counts.create;
        writes.update += plan.counts.update;
        self.report.planned_create = writes.create;
        self.report.planned_update = writes.update;
        self.report.held_rows = plan
            .entries
            .iter()
            .filter(|entry| {
                matches!(entry.action, PlanAction::Held(_))
                    && !self
                        .report
                        .operations
                        .iter()
                        .any(|op| op.page_id == entry.page_id)
                    && !recovery
                        .iter()
                        .any(|send| send.intent.page_id() == entry.page_id)
            })
            .count();
        self.report.held_fields = plan.counts.held_fields;
    }

    fn recovery_writes(&self, recovery: &[RecoverySend<'_>]) -> Writes {
        let mut writes = Writes {
            create: self.attempted.create,
            update: self.attempted.update,
        };
        for send in recovery {
            writes.add(send.kind);
        }
        writes
    }

    fn check_limits(
        &self,
        view: &Observation,
        plan: &SyncPlan,
        recovery: &[RecoverySend<'_>],
    ) -> Result<(), RunBlock> {
        self.check_write_limits(
            view.tasks.len(),
            plan.counts.create,
            plan.counts.update,
            recovery,
        )
    }

    fn check_write_limits(
        &self,
        active: usize,
        creates: usize,
        updates: usize,
        recovery: &[RecoverySend<'_>],
    ) -> Result<(), RunBlock> {
        let writes = self.recovery_writes(recovery);
        let mut limits = exceeded_limits(
            writes.create + creates,
            writes.update + updates,
            active,
            self.input.limits,
        );
        // Actual attempts use the run allowance, whereas current capacity only needs
        // to fit the remaining commands. The fresh listing accounts for previous sends.
        limits.retain(|limit| !matches!(limit, ExceededLimit::ProjectCapacity { .. }));
        let remaining_creates = writes.create - self.attempted.create + creates;
        limits.extend(exceeded_limits(
            remaining_creates,
            0,
            active,
            ChangeLimits {
                create: usize::MAX,
                update: usize::MAX,
            },
        ));
        if limits.is_empty() {
            Ok(())
        } else {
            Err(RunBlock::Limits(limits))
        }
    }

    fn operation(&self, intent: &IntentRecord, recovery: bool) -> AppliedOperation {
        AppliedOperation {
            page_id: intent.page_id().into(),
            uuid: Some(intent.uuid().into()),
            recovery,
            sent: false,
            unresolved_outcome: intent.first_possible_send_at().is_some()
                && intent.remote_task_id().is_none(),
            remote_succeeded: false,
            status: OperationStatus::NotSent,
        }
    }

    fn defer(&mut self, intent: &IntentRecord, reason: RecoveryHold) -> Result<(), RunBlock> {
        let mut operation = self.operation(intent, true);
        operation.status = OperationStatus::Deferred(reason);
        self.report.operations.push(operation);
        if recovery::may_have_sent(intent)
            && matches!(
                reason,
                RecoveryHold::ReplayExpired | RecoveryHold::InvalidClock
            )
        {
            self.writer
                .require_review(intent.uuid())
                .map_err(RunBlock::State)?;
        }
        Ok(())
    }

    fn report_unprocessed(&mut self) {
        if let Ok(pending) = self.writer.read().pending_intents() {
            for intent in pending {
                if !self
                    .report
                    .operations
                    .iter()
                    .any(|op| op.page_id == intent.page_id())
                {
                    let mut operation = self.operation(&intent, true);
                    operation.remote_succeeded = intent.remote_task_id().is_some();
                    operation.status = OperationStatus::Deferred(RecoveryHold::NotProcessed);
                    self.report.operations.push(operation);
                }
            }
        }
    }

    fn dispatch(
        &mut self,
        intent: &IntentRecord,
        kind: ChangeKind,
        recovery: bool,
        now: DateTime<Utc>,
    ) -> Result<(), RunBlock> {
        let mut operation = self.operation(intent, recovery);
        let result = self.send(&mut operation, intent, kind, now);
        if let Err(RunBlock::State(error)) = &result
            && !matches!(
                operation.status,
                OperationStatus::Unknown | OperationStatus::StateFailed(_)
            )
        {
            operation.status = OperationStatus::StateFailed(*error);
        }
        self.report.operations.push(operation);
        result
    }

    fn send(
        &mut self,
        operation: &mut AppliedOperation,
        intent: &IntentRecord,
        kind: ChangeKind,
        now: DateTime<Utc>,
    ) -> Result<(), RunBlock> {
        let (first, command) = if intent.state() == IntentState::Prepared {
            let first = self
                .writer
                .mark_possible_send(intent.uuid(), now)
                .map_err(|error| {
                    operation.status = OperationStatus::StateFailed(error);
                    RunBlock::State(error)
                })?;
            (Some(first), None)
        } else {
            let command = self
                .writer
                .command_for_replay(intent.uuid(), now)
                .map_err(RunBlock::State)?;
            (None, command)
        };
        let command = first
            .as_ref()
            .map(|send| send.command())
            .or(command.as_ref())
            .ok_or(RunBlock::PlanChanged)?;
        operation.sent = true;
        operation.unresolved_outcome = true;
        operation.status = OperationStatus::Unknown;
        self.attempted.add(kind);
        let response = self.input.todoist.send_commands(slice::from_ref(command));
        let result = match response {
            Ok(mut results) if results.len() == 1 && results[0].uuid == intent.uuid() => {
                results.remove(0)
            }
            Err(error @ crate::todoist::SyncError::Rejected(_)) if first.is_some() => {
                operation.unresolved_outcome = false;
                operation.status = OperationStatus::Rejected;
                first
                    .unwrap()
                    .reject(FirstSendRejection::Request(error))
                    .map_err(RunBlock::State)?;
                return Ok(());
            }
            _ => return self.unknown(intent),
        };
        let task_id = match (&result.outcome, intent.operation()) {
            (CommandOutcome::Created { task_id }, IntentOperation::Create { .. })
            | (CommandOutcome::Updated, IntentOperation::Update { task_id, .. }) => task_id,
            (CommandOutcome::Rejected { .. }, _) if first.is_some() => {
                operation.unresolved_outcome = false;
                operation.status = OperationStatus::Rejected;
                first
                    .unwrap()
                    .reject(FirstSendRejection::Command(&result))
                    .map_err(RunBlock::State)?;
                return Ok(());
            }
            _ => return self.unknown(intent),
        };
        operation.unresolved_outcome = false;
        operation.remote_succeeded = true;
        if let Err(error) = self.writer.record_remote_success(&result, (self.now)()) {
            operation.status = OperationStatus::StateFailed(error);
            return Err(RunBlock::State(error));
        }
        self.read_back(operation, intent.uuid(), task_id)?;
        if operation.status == OperationStatus::Confirmed {
            Ok(())
        } else {
            Err(RunBlock::OperationNeedsRecovery)
        }
    }

    fn unknown(&self, intent: &IntentRecord) -> Result<(), RunBlock> {
        self.writer
            .mark_unknown(intent.uuid())
            .map_err(RunBlock::State)?;
        Err(RunBlock::OperationNeedsRecovery)
    }

    fn read_back(
        &self,
        operation: &mut AppliedOperation,
        uuid: &str,
        task_id: &str,
    ) -> Result<(), RunBlock> {
        let project = &self.writer.read().target().todoist_project_id;
        operation.status = match self.input.todoist.active_task(project, task_id) {
            Err(error) => OperationStatus::ReadbackFailed(error),
            Ok(task) => match self.writer.confirm_readback(uuid, &task, (self.now)()) {
                Ok(()) => OperationStatus::Confirmed,
                Err(StateError::ReadbackMismatch | StateError::ScopeMismatch) => {
                    OperationStatus::ReadbackMismatch
                }
                Err(error) => {
                    operation.status = OperationStatus::StateFailed(error);
                    return Err(RunBlock::State(error));
                }
            },
        };
        Ok(())
    }
}

fn writes(plan: &SyncPlan) -> impl Iterator<Item = &PlanEntry> {
    plan.entries
        .iter()
        .filter(|entry| matches!(entry.action, PlanAction::Create(_) | PlanAction::Update(_)))
}

pub(super) fn random_uuid() -> Result<String, RunBlock> {
    let mut bytes = [0u8; 16];
    aws_lc_rs::rand::fill(&mut bytes).map_err(|_| RunBlock::Entropy)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let value = u128::from_be_bytes(bytes);
    Ok(format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        value >> 96,
        (value >> 80) & 0xffff,
        (value >> 64) & 0xffff,
        (value >> 48) & 0xffff,
        value & 0xffff_ffff_ffff,
    ))
}
