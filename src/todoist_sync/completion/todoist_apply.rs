//! Explicit single-task application of an approved Notion → Todoist completion.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use aws_lc_rs::digest::{SHA256, digest};
use chrono::{DateTime, Utc};

use crate::{
    notion::{AssignmentCompletion, AssignmentReadProperties, NotionClient, NotionError},
    todoist::{
        Account, CommandOutcome, Project, SyncError, Task, TaskDetail, TodoistClient, TodoistError,
    },
    todoist_sync::{
        Binding, SyncState, SyncTarget,
        apply::random_uuid,
        state::{
            AgreedCompletion, BindingRecord, CompletionApproval, CompletionIntent,
            CompletionOperation, CompletionReadback, CompletionRecovery, DATABASE_NAME,
            IntentState, ReplayEligibility, StateError, StateStore, StateWriter,
        },
    },
};

use super::{
    Children, CompletionAction, CompletionExpectation, CompletionLimits, CompletionPlanError,
    CompletionPlanInput, CompletionSide, CompletionState, Hold, NotionCurrent, NotionObservation,
    NotionRead, Read, TodoistCurrent, TodoistObservation, TodoistRead, plan_completion,
};

const APPROVAL_VERSION: u32 = 1;

#[cfg(test)]
const ACTIVE_DESCENDANTS_FIXTURE_DOMAIN: &str = "todoist-completion-active-descendants-fixture";

pub struct TodoistCompletionInput<'a> {
    pub notion: &'a NotionClient,
    pub notion_properties: &'a AssignmentReadProperties,
    pub todoist: &'a TodoistClient,
    pub state_directory: &'a Path,
    pub target: &'a SyncTarget,
    pub page_id: &'a str,
    /// Independent proof for facts unavailable from the active-list REST API.
    pub safety: Option<&'a dyn CompletionSafetyVerifier>,
    #[cfg(test)]
    pub(in crate::todoist_sync) active_descendants_fixture: bool,
}

impl TodoistCompletionInput<'_> {
    fn approval_domain(&self) -> Result<&'static str, CompletionApplyError> {
        #[cfg(test)]
        if self.active_descendants_fixture {
            return if self.todoist.is_loopback_fixture() {
                Ok(ACTIVE_DESCENDANTS_FIXTURE_DOMAIN)
            } else {
                Err(CompletionApplyError::ScopeMismatch)
            };
        }
        Ok("todoist-completion")
    }
}

pub struct CompletionSafetyCheck<'a> {
    pub target: &'a SyncTarget,
    pub page_id: &'a str,
    pub task_id: &'a str,
    pub section_id: Option<&'a str>,
    pub first_possible_send_at: Option<DateTime<Utc>>,
    pub checked_at: DateTime<Utc>,
}

pub struct CompletionSafety {
    /// Must cover completed and archived descendants as well as active ones.
    pub children: Children,
    pub section_verified: bool,
    /// Requires authoritative coverage of state changes from the first possible
    /// send through this check, including manual completions and reopenings.
    pub no_intervening_completion_or_reopen: bool,
}

impl Default for CompletionSafety {
    fn default() -> Self {
        Self {
            children: Children::Unknown,
            section_verified: false,
            no_intervening_completion_or_reopen: false,
        }
    }
}

/// A positive result must be based on independent, current evidence for this
/// exact scope. A user's approval, history gaps and updated_at do not supply it.
pub trait CompletionSafetyVerifier {
    fn verify(&self, check: CompletionSafetyCheck<'_>) -> CompletionSafety;
}

#[derive(Debug)]
pub struct TodoistCompletionProposal {
    pub target: SyncTarget,
    pub notion_database_id: String,
    pub notion_status_property_id: String,
    pub notion_status_option_id: String,
    pub page_id: String,
    pub task_id: String,
    pub section_id: Option<String>,
    pub expectation: CompletionExpectation,
    pub approval: CompletionApproval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum TodoistRecoveryAction {
    Readback,
    FirstSend,
    Replay,
    Review(CompletionApplyError),
}

pub struct TodoistRecoveryProposal<'a> {
    pub intent: &'a CompletionIntent,
    pub action: TodoistRecoveryAction,
    pub observation: &'a CompletionRecoveryObservation,
}

/// Semantically relevant current values independently read by recovery.
#[derive(Debug, PartialEq, Eq)]
pub struct CompletionRecoveryObservation {
    pub notion_database_id: String,
    pub notion_status: Option<(String, bool)>,
    pub todoist: super::Observation,
    pub completed_at: Option<DateTime<Utc>>,
    pub parent_id: Option<String>,
    pub section_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum CompletionApplyError {
    State(StateError),
    Notion(NotionError),
    Todoist(TodoistError),
    Plan(CompletionPlanError),
    Held(Hold),
    MissingBinding,
    PendingOperation,
    ScopeMismatch,
    IneligibleProject,
    NotCompletionCandidate,
    ApprovalMismatch,
    ApprovalDenied,
    Changed,
    ReadbackNotConfirmed,
    ClockReversed,
    RetentionWindowClosed,
    ReplaySafetyUnverified,
    Entropy,
}

impl std::fmt::Display for CompletionApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Completion sync: {self:?}")
    }
}

impl std::error::Error for CompletionApplyError {}

impl From<StateError> for CompletionApplyError {
    fn from(error: StateError) -> Self {
        Self::State(error)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum CompletionOutcome {
    Confirmed {
        uuid: String,
        acknowledged: bool,
    },
    Rejected {
        uuid: String,
    },
    Pending {
        uuid: String,
        state: IntentState,
        reason: CompletionApplyError,
    },
}

pub type TodoistCompletionOutcome = CompletionOutcome;

pub fn preview_todoist_completion(
    input: &TodoistCompletionInput<'_>,
) -> Result<TodoistCompletionProposal, CompletionApplyError> {
    let store = StateStore::open_read_only(input.state_directory, input.target)?;
    let local = Local::load(input.state_directory, input.page_id, &store, None)?;
    let remote = observe(input, &local, None, &Utc::now)?;
    remote.proposal(input, &local)
}

/// Apply a freshly verified, explicitly approved single-task proposal.
pub fn apply_todoist_completion(
    input: &TodoistCompletionInput<'_>,
    expected: &CompletionApproval,
    approve: impl FnOnce(&TodoistCompletionProposal) -> bool,
) -> Result<TodoistCompletionOutcome, CompletionApplyError> {
    apply_at(input, expected, approve, &Utc::now)
}

fn apply_at(
    input: &TodoistCompletionInput<'_>,
    expected: &CompletionApproval,
    approve: impl FnOnce(&TodoistCompletionProposal) -> bool,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<TodoistCompletionOutcome, CompletionApplyError> {
    let writer = StateStore::open_writer(input.state_directory, input.target)?;
    apply_locked(input, &writer, Some(expected), approve, now)
}

pub(in crate::todoist_sync) fn apply_locked(
    input: &TodoistCompletionInput<'_>,
    writer: &StateWriter,
    expected: Option<&CompletionApproval>,
    approve: impl FnOnce(&TodoistCompletionProposal) -> bool,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<TodoistCompletionOutcome, CompletionApplyError> {
    let local = Local::load(input.state_directory, input.page_id, writer.read(), None)?;
    let observed = observe(input, &local, None, now)?;
    let proposal = observed.proposal(input, &local)?;
    if expected.is_some_and(|expected| &proposal.approval != expected) {
        return Err(CompletionApplyError::ApprovalMismatch);
    }
    if !approve(&proposal) {
        return Err(CompletionApplyError::ApprovalDenied);
    }
    let uuid = random_uuid().map_err(|_| CompletionApplyError::Entropy)?;
    writer.prepare_completion(
        &uuid,
        CompletionOperation::ToTodoist,
        proposal.approval,
        observed.readback(&local),
        now(),
    )?;
    let intent = writer.read().completion_intent(&uuid)?;
    let fresh = observe(input, &local, None, now)?;
    send_first(input, writer, &local, &intent, &fresh, now)
}

/// Recover one existing Todoist intent, with a separate approval for the
/// freshly determined recovery action. Recovery never allocates another UUID.
pub fn recover_todoist_completion(
    input: &TodoistCompletionInput<'_>,
    uuid: &str,
    approve: impl FnOnce(TodoistRecoveryProposal<'_>) -> bool,
) -> Result<TodoistCompletionOutcome, CompletionApplyError> {
    recover_at(input, uuid, approve, &Utc::now)
}

fn recover_at(
    input: &TodoistCompletionInput<'_>,
    uuid: &str,
    approve: impl FnOnce(TodoistRecoveryProposal<'_>) -> bool,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<TodoistCompletionOutcome, CompletionApplyError> {
    let writer = StateStore::open_writer(input.state_directory, input.target)?;
    recover_locked(input, &writer, uuid, approve, now)
}

fn recovery_intent(
    input: &TodoistCompletionInput<'_>,
    store: &StateStore,
    uuid: &str,
) -> Result<CompletionIntent, CompletionApplyError> {
    let intent = store.completion_intent(uuid)?;
    if !matches!(intent.operation(), CompletionOperation::ToTodoist)
        || crate::notion::normalize_data_source_id(input.page_id).as_deref()
            != Some(intent.page_id())
    {
        return Err(CompletionApplyError::ScopeMismatch);
    }
    Ok(intent)
}

pub(in crate::todoist_sync) fn preview_recovery(
    input: &TodoistCompletionInput<'_>,
    store: &StateStore,
    uuid: &str,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<(TodoistRecoveryAction, CompletionRecoveryObservation), CompletionApplyError> {
    let intent = recovery_intent(input, store, uuid)?;
    let local = Local::load(input.state_directory, input.page_id, store, Some(&intent))?;
    let observed = observe(input, &local, intent.first_possible_send_at(), now)?;
    Ok((
        recovery_action(input, &local, &intent, &observed, now())?,
        observed.recovery_observation(&local),
    ))
}

pub(in crate::todoist_sync) fn recover_locked(
    input: &TodoistCompletionInput<'_>,
    writer: &StateWriter,
    uuid: &str,
    approve: impl FnOnce(TodoistRecoveryProposal<'_>) -> bool,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<TodoistCompletionOutcome, CompletionApplyError> {
    let intent = recovery_intent(input, writer.read(), uuid)?;
    match intent.state() {
        IntentState::Confirmed => return Ok(confirmed(&intent)),
        IntentState::Failed => return Ok(TodoistCompletionOutcome::Rejected { uuid: uuid.into() }),
        _ => {}
    }
    let local = Local::load(
        input.state_directory,
        input.page_id,
        writer.read(),
        Some(&intent),
    )?;
    let observed = observe(input, &local, intent.first_possible_send_at(), now)?;
    let action = recovery_action(input, &local, &intent, &observed, now())?;
    let observation = observed.recovery_observation(&local);
    if !approve(TodoistRecoveryProposal {
        intent: &intent,
        action,
        observation: &observation,
    }) {
        return Err(CompletionApplyError::ApprovalDenied);
    }
    let fresh = observe(input, &local, intent.first_possible_send_at(), now)?;
    if recovery_action(input, &local, &intent, &fresh, now())? != action
        || fresh.recovery_observation(&local) != observation
    {
        return Err(CompletionApplyError::Changed);
    }
    match action {
        TodoistRecoveryAction::Readback => confirm(writer, &local, &intent, &fresh),
        TodoistRecoveryAction::FirstSend => send_first(input, writer, &local, &intent, &fresh, now),
        TodoistRecoveryAction::Replay => {
            let replay = writer
                .todoist_completion_for_replay(uuid, fresh.readback(&local), now())?
                .ok_or(CompletionApplyError::Changed)?;
            let command = replay
                .todoist_command()
                .ok_or(CompletionApplyError::ScopeMismatch)?;
            let result = input.todoist.send_commands(&[command]);
            // A failed replay says nothing about the original outcome.
            finish_send(
                input,
                writer,
                &local,
                &replay,
                acknowledged(uuid, &result),
                now,
            )
        }
        TodoistRecoveryAction::Review(reason) => {
            writer.require_completion_review(uuid)?;
            Ok(pending(uuid, IntentState::NeedsReview, reason))
        }
    }
}

fn recovery_action(
    input: &TodoistCompletionInput<'_>,
    local: &Local,
    intent: &CompletionIntent,
    remote: &Remote,
    now: DateTime<Utc>,
) -> Result<TodoistRecoveryAction, CompletionApplyError> {
    use TodoistRecoveryAction::{FirstSend, Readback, Replay, Review};
    if intent.first_possible_send_at().is_some() && remote.matches_after(local, intent) {
        return Ok(match remote.check_approval(input, local, intent) {
            Ok(()) => Readback,
            Err(reason) => Review(reason),
        });
    }
    let reason = match intent.recovery(now)? {
        CompletionRecovery::ReadbackOnly | CompletionRecovery::ManualReview => {
            CompletionApplyError::ReadbackNotConfirmed
        }
        CompletionRecovery::TodoistReplay(ReplayEligibility::RetentionWindowClosed) => {
            CompletionApplyError::RetentionWindowClosed
        }
        CompletionRecovery::TodoistReplay(ReplayEligibility::ClockReversed) => {
            CompletionApplyError::ClockReversed
        }
        CompletionRecovery::NotYetSent
        | CompletionRecovery::TodoistReplay(ReplayEligibility::RecheckRequired) => {
            if let Err(reason) = remote
                .proposal(input, local)
                .and_then(|_| remote.check_approval(input, local, intent))
            {
                reason
            } else if intent.state() == IntentState::Prepared {
                return Ok(FirstSend);
            } else if remote.safety.children == Children::Absent
                && remote.safety.no_intervening_completion_or_reopen
            {
                return Ok(Replay);
            } else {
                CompletionApplyError::ReplaySafetyUnverified
            }
        }
        _ => CompletionApplyError::ReadbackNotConfirmed,
    };
    Ok(Review(reason))
}

fn send_first(
    input: &TodoistCompletionInput<'_>,
    writer: &StateWriter,
    local: &Local,
    intent: &CompletionIntent,
    fresh: &Remote,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<TodoistCompletionOutcome, CompletionApplyError> {
    fresh.proposal(input, local)?;
    fresh.check_approval(input, local, intent)?;
    let first =
        writer.mark_completion_possible_send(intent.uuid(), fresh.readback(local), now())?;
    let command = first
        .intent()
        .todoist_command()
        .ok_or(CompletionApplyError::ScopeMismatch)?;
    let result = input.todoist.send_commands(&[command]);
    let uuid = intent.uuid();
    let rejected = matches!(result, Err(SyncError::Rejected(_)))
        || matches!(&result, Ok(results) if matches!(results.as_slice(),
            [entry] if entry.uuid == uuid && matches!(entry.outcome, CommandOutcome::Rejected { .. })));
    if rejected {
        first.reject(now())?;
        return Ok(TodoistCompletionOutcome::Rejected { uuid: uuid.into() });
    }
    finish_send(
        input,
        writer,
        local,
        first.intent(),
        acknowledged(uuid, &result),
        now,
    )
}

fn acknowledged(
    uuid: &str,
    result: &Result<Vec<crate::todoist::CommandResult>, SyncError>,
) -> bool {
    matches!(result, Ok(results) if matches!(results.as_slice(),
        [entry] if entry.uuid == uuid && entry.outcome == CommandOutcome::Completed))
}

fn finish_send(
    input: &TodoistCompletionInput<'_>,
    writer: &StateWriter,
    local: &Local,
    intent: &CompletionIntent,
    acknowledged: bool,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<TodoistCompletionOutcome, CompletionApplyError> {
    let uuid = intent.uuid();
    if acknowledged {
        writer.record_completion_success(uuid, now())?;
    } else {
        writer.mark_completion_unknown(uuid)?;
    }
    let saved = writer.read().completion_intent(uuid)?;
    let current = match observe(input, local, saved.first_possible_send_at(), now) {
        Ok(remote) => remote,
        Err(reason) => return Ok(pending(uuid, saved.state(), reason)),
    };
    if !current.matches_after(local, &saved) {
        return Ok(pending(
            uuid,
            saved.state(),
            CompletionApplyError::ReadbackNotConfirmed,
        ));
    }
    if let Err(reason) = current.check_approval(input, local, &saved) {
        return Ok(pending(uuid, saved.state(), reason));
    }
    confirm(writer, local, &saved, &current)
}

fn confirm(
    writer: &StateWriter,
    local: &Local,
    intent: &CompletionIntent,
    remote: &Remote,
) -> Result<TodoistCompletionOutcome, CompletionApplyError> {
    writer.confirm_completion_readback(intent.uuid(), remote.readback(local))?;
    Ok(confirmed(intent))
}

pub(super) fn confirmed(intent: &CompletionIntent) -> CompletionOutcome {
    TodoistCompletionOutcome::Confirmed {
        uuid: intent.uuid().into(),
        acknowledged: intent.remote_success_at().is_some(),
    }
}

pub(super) fn pending(
    uuid: &str,
    state: IntentState,
    reason: CompletionApplyError,
) -> CompletionOutcome {
    TodoistCompletionOutcome::Pending {
        uuid: uuid.into(),
        state,
        reason,
    }
}

pub(super) struct Local {
    pub(super) target: SyncTarget,
    pub(super) binding: BindingRecord,
    pub(super) baseline: Option<AgreedCompletion>,
    pub(super) database: (PathBuf, SystemTime),
}

impl Local {
    pub(super) fn load(
        state_directory: &Path,
        page_id: &str,
        store: &StateStore,
        intent: Option<&CompletionIntent>,
    ) -> Result<Self, CompletionApplyError> {
        let binding = store
            .binding(page_id)?
            .ok_or(CompletionApplyError::MissingBinding)?;
        let (state, baselines) = store.completion_plan_state()?;
        if let Some(intent) = intent {
            if intent.page_id() != binding.page_id
                || intent.task_id() != binding.task_id
                || !state.pending_page_ids.contains(&binding.page_id)
            {
                return Err(CompletionApplyError::ScopeMismatch);
            }
        } else if state.pending_page_ids.contains(&binding.page_id) {
            return Err(CompletionApplyError::PendingOperation);
        }
        let path =
            fs::canonicalize(state_directory.join(DATABASE_NAME)).map_err(|_| StateError::Io)?;
        let created = fs::metadata(&path)
            .and_then(|metadata| metadata.created())
            .map_err(|_| StateError::Io)?;
        Ok(Self {
            target: state.target,
            baseline: baselines
                .into_iter()
                .find(|baseline| baseline.page_id == binding.page_id),
            binding,
            database: (path, created),
        })
    }
}

pub(super) struct Remote {
    account: Account,
    project: Project,
    active: Option<Task>,
    active_at: DateTime<Utc>,
    detail: Result<TaskDetail, TodoistError>,
    detail_at: DateTime<Utc>,
    pub(super) notion: AssignmentCompletion,
    notion_at: DateTime<Utc>,
    safety: CompletionSafety,
    approval_domain: &'static str,
}

pub(super) struct RemoteRead<'a> {
    pub(super) todoist: &'a TodoistClient,
    pub(super) safety: Option<&'a dyn CompletionSafetyVerifier>,
    pub(super) destination: CompletionSide,
    pub(super) approval_domain: &'static str,
}

fn observe(
    input: &TodoistCompletionInput<'_>,
    local: &Local,
    first_possible_send_at: Option<DateTime<Utc>>,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<Remote, CompletionApplyError> {
    let (remote, ()) = observe_completion(
        RemoteRead {
            todoist: input.todoist,
            safety: input.safety,
            destination: CompletionSide::Todoist,
            approval_domain: input.approval_domain()?,
        },
        local,
        first_possible_send_at,
        || {
            input
                .notion
                .read_assignment_completion(
                    &local.target.notion_data_source_id,
                    &local.binding.page_id,
                    input.notion_properties,
                )
                .map(|notion| (notion, ()))
        },
        now,
    )?;
    Ok(remote)
}

pub(super) fn observe_completion<T>(
    read: RemoteRead<'_>,
    local: &Local,
    first_possible_send_at: Option<DateTime<Utc>>,
    read_notion: impl FnOnce() -> Result<(AssignmentCompletion, T), NotionError>,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<(Remote, T), CompletionApplyError> {
    let account = read
        .todoist
        .account()
        .map_err(CompletionApplyError::Todoist)?;
    if account.id != local.target.todoist_account_id {
        return Err(CompletionApplyError::ScopeMismatch);
    }
    let project = read
        .todoist
        .project(&local.target.todoist_project_id)
        .map_err(CompletionApplyError::Todoist)?;
    if !project.is_active_private_project() {
        return Err(CompletionApplyError::IneligibleProject);
    }
    let active_at = now();
    let active_tasks = read
        .todoist
        .active_tasks(&project.id)
        .map_err(CompletionApplyError::Todoist)?;
    let detail_at = now();
    let detail = read
        .todoist
        .task_detail(&project.id, &local.binding.task_id);
    let notion_at = now();
    let (notion, notion_context) = read_notion().map_err(CompletionApplyError::Notion)?;
    let checked_at = now();
    if !(active_at <= detail_at && detail_at <= notion_at && notion_at <= checked_at) {
        return Err(CompletionApplyError::ClockReversed);
    }
    let mut safety = match (
        read.safety,
        detail.as_ref().ok().and_then(|detail| detail.task.as_ref()),
    ) {
        (Some(verifier), Some(task))
            if task.checked == (read.destination == CompletionSide::Notion)
                && !task.is_deleted
                && task.parent_id.is_none()
                && !task.due.as_ref().is_some_and(|due| due.is_recurring)
                && task.user_id == account.id =>
        {
            verifier.verify(CompletionSafetyCheck {
                target: &local.target,
                page_id: &local.binding.page_id,
                task_id: &task.id,
                section_id: task.section_id.as_deref(),
                first_possible_send_at,
                checked_at,
            })
        }
        _ => CompletionSafety::default(),
    };
    if active_tasks
        .iter()
        .any(|task| task.parent_id.as_deref() == Some(&local.binding.task_id))
    {
        safety.children = Children::Present;
    }
    #[cfg(test)]
    if read.approval_domain == ACTIVE_DESCENDANTS_FIXTURE_DOMAIN
        && safety.children != Children::Present
    {
        let active_evidence =
            active_descendants(&active_tasks, &local.target, &local.binding.task_id);
        // Preserve full-tree proof for replay only when the active graph also agrees.
        if active_evidence != Children::NoActiveDescendants || safety.children != Children::Absent {
            safety.children = active_evidence;
        }
    }
    let active = active_tasks
        .into_iter()
        .find(|task| task.id == local.binding.task_id);
    Ok((
        Remote {
            account,
            project,
            active,
            active_at,
            detail,
            detail_at,
            notion,
            notion_at,
            safety,
            approval_domain: read.approval_domain,
        },
        notion_context,
    ))
}

#[cfg(test)]
fn active_descendants(tasks: &[Task], target: &SyncTarget, task_id: &str) -> Children {
    use std::collections::HashMap;

    let mut by_parent: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut pending = Vec::new();
    let mut target_is_root = false;
    // active_tasks has already validated unique IDs and project coverage.
    for task in tasks {
        if task.user_id != target.todoist_account_id
            || task.project_id != target.todoist_project_id
            || task.checked
            || task.is_deleted
            || task.completed_at.is_some()
        {
            return Children::Unknown;
        }
        if let Some(parent) = task.parent_id.as_deref() {
            by_parent.entry(parent).or_default().push(&task.id);
        } else {
            let is_target = task.id == task_id;
            target_is_root |= is_target;
            pending.push((task.id.as_str(), is_target));
        }
    }

    let mut reached = 0;
    let mut has_descendants = false;
    while let Some((id, under_target)) = pending.pop() {
        reached += 1;
        if let Some(children) = by_parent.remove(id) {
            has_descendants |= under_target;
            pending.extend(children.into_iter().map(|child| (child, under_target)));
        }
    }
    if has_descendants {
        Children::Present
    } else if !target_is_root || reached != tasks.len() {
        // An omitted ancestor or a cycle leaves at least one row without a root.
        Children::Unknown
    } else {
        Children::NoActiveDescendants
    }
}

impl Remote {
    pub(super) fn recovery_observation(&self, local: &Local) -> CompletionRecoveryObservation {
        let todoist = self.todoist_observation(local);
        let task = todoist.current.task_context().map(|(task, _, _)| task);
        CompletionRecoveryObservation {
            notion_database_id: self.notion.database_id.clone(),
            notion_status: self.notion.status.clone(),
            todoist: super::observation::observe_todoist(Some(&todoist.current), false),
            completed_at: task.and_then(|task| task.completed_at),
            parent_id: task.and_then(|task| task.parent_id.clone()),
            section_id: task.and_then(|task| task.section_id.clone()),
        }
    }

    fn notion_observation(&self) -> NotionObservation<'_> {
        NotionObservation {
            page_id: &self.notion.page_id,
            current: self.notion.status.as_ref().map_or(
                NotionCurrent::Unclassified,
                |(option, done)| NotionCurrent::Status {
                    option_id: option,
                    state: if *done {
                        CompletionState::Complete
                    } else {
                        CompletionState::Incomplete
                    },
                },
            ),
        }
    }

    pub(super) fn todoist_observation<'a>(&'a self, local: &'a Local) -> TodoistObservation<'a> {
        TodoistObservation::from_task_detail(
            &local.target,
            &local.binding.task_id,
            self.detail.as_ref().map_err(|err| *err),
            Read::Complete(self.active.as_ref()),
            self.safety.children,
            self.safety.section_verified,
        )
    }

    pub(super) fn readback<'a>(&'a self, local: &'a Local) -> CompletionReadback<'a> {
        CompletionReadback {
            target: &local.target,
            notion: self.notion_observation(),
            notion_observed_at: self.notion_at,
            todoist_task_id: &local.binding.task_id,
            todoist_detail: self.detail.as_ref().map_err(|err| *err),
            todoist_detail_observed_at: self.detail_at,
            todoist_active_entry: Read::Complete(self.active.as_ref()),
            todoist_active_observed_at: self.active_at,
            children: self.safety.children,
            section_verified: self.safety.section_verified,
        }
    }

    fn matches_after(&self, local: &Local, intent: &CompletionIntent) -> bool {
        self.notion
            .status
            .as_ref()
            .is_some_and(|(option, done)| *done && option == &intent.before().notion_option_id)
            && matches!(self.todoist_observation(local).current, TodoistCurrent::VerifiedComplete(complete)
                if complete.task.parent_id.is_none())
            && self.safety.children != Children::Present
    }

    pub(super) fn expectation(
        &self,
        local: &Local,
        destination: CompletionSide,
    ) -> Result<CompletionExpectation, CompletionApplyError> {
        let state = SyncState {
            target: local.target.clone(),
            bindings: vec![Binding {
                page_id: local.binding.page_id.clone(),
                task_id: local.binding.task_id.clone(),
                managed: Default::default(),
            }],
            // Local::load already excluded conflicting work. Recovery evaluates
            // the existing intent as the only eligible operation for this page.
            pending_page_ids: BTreeSet::new(),
        };
        let baselines: Vec<_> = local
            .baseline
            .iter()
            .map(AgreedCompletion::as_plan_record)
            .collect();
        let notion = [self.notion_observation()];
        let todoist = [self.todoist_observation(local)];
        let plan = plan_completion(CompletionPlanInput {
            target: &local.target,
            notion: NotionRead {
                data_source_id: &local.target.notion_data_source_id,
                pages: Read::Complete(&notion),
            },
            todoist: TodoistRead {
                account_id: &self.account.id,
                project: &self.project,
                tasks: Read::Complete(&todoist),
                history: None,
            },
            state: &state,
            baselines: &baselines,
            limits: CompletionLimits {
                to_todoist: usize::from(destination == CompletionSide::Todoist),
                to_notion: usize::from(destination == CompletionSide::Notion),
            },
        })
        .map_err(CompletionApplyError::Plan)?;
        match (destination, plan.entries[0].action) {
            (CompletionSide::Todoist, CompletionAction::CompleteTodoist(expectation))
            | (CompletionSide::Notion, CompletionAction::CompleteNotion(expectation)) => {
                Ok(expectation)
            }
            (_, CompletionAction::Held(reason)) => Err(CompletionApplyError::Held(reason)),
            _ => Err(CompletionApplyError::NotCompletionCandidate),
        }
    }

    fn proposal(
        &self,
        input: &TodoistCompletionInput<'_>,
        local: &Local,
    ) -> Result<TodoistCompletionProposal, CompletionApplyError> {
        let expectation = self.expectation(local, CompletionSide::Todoist)?;
        let (option, section_id) = self.approval_fields(local)?;
        Ok(TodoistCompletionProposal {
            target: local.target.clone(),
            notion_database_id: self.notion.database_id.clone(),
            notion_status_property_id: input.notion_properties.status.clone(),
            notion_status_option_id: option.into(),
            page_id: local.binding.page_id.clone(),
            task_id: local.binding.task_id.clone(),
            section_id: section_id.map(str::to_owned),
            expectation,
            approval: self.approval(input, local)?,
        })
    }

    fn approval_fields<'a>(
        &'a self,
        local: &'a Local,
    ) -> Result<(&'a str, Option<&'a str>), CompletionApplyError> {
        let (option, _) = self
            .notion
            .status
            .as_ref()
            .ok_or(CompletionApplyError::Changed)?;
        let (task, _, _) = self
            .todoist_observation(local)
            .current
            .task_context()
            .ok_or(CompletionApplyError::Changed)?;
        Ok((option, task.section_id.as_deref()))
    }

    fn check_approval(
        &self,
        input: &TodoistCompletionInput<'_>,
        local: &Local,
        intent: &CompletionIntent,
    ) -> Result<(), CompletionApplyError> {
        if &self.approval(input, local)? != intent.approval() {
            return Err(CompletionApplyError::ApprovalMismatch);
        }
        Ok(())
    }

    fn approval(
        &self,
        input: &TodoistCompletionInput<'_>,
        local: &Local,
    ) -> Result<CompletionApproval, CompletionApplyError> {
        let (option, section) = self.approval_fields(local)?;
        let properties = input.notion_properties;
        let completed: BTreeSet<_> = properties.completed_status_ids.iter().collect();
        let incomplete: BTreeSet<_> = properties.incomplete_status_ids.iter().collect();
        approval_hash(
            APPROVAL_VERSION,
            (
                self.approval_domain,
                APPROVAL_VERSION,
                "item_complete",
                &local.database,
                &local.target,
                &local.binding.page_id,
                &local.binding.task_id,
                local.binding.linked_at,
                local.baseline.as_ref().map(AgreedCompletion::evidence),
                &self.notion.database_id,
                &properties.status,
                completed,
                incomplete,
                option,
                section,
            ),
        )
    }
}

pub(super) fn approval_hash(
    version: u32,
    scope: impl serde::Serialize,
) -> Result<CompletionApproval, CompletionApplyError> {
    let encoded = serde_json::to_vec(&scope).map_err(|_| CompletionApplyError::Changed)?;
    let plan_hash = digest(&SHA256, &encoded)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(CompletionApproval { version, plan_hash })
}

#[cfg(test)]
#[path = "todoist_apply_tests.rs"]
mod tests;
