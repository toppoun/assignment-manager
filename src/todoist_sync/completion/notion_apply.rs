//! Explicit single-page status application from a verified Todoist completion.

use std::{collections::BTreeSet, path::Path};

use chrono::{DateTime, Utc};

use crate::{
    notion::{
        AssignmentReadProperties, CompletionPatchOutcome, NotionCompletionTarget,
        NotionCompletionWriter, VerifiedCompletionPage, normalize_data_source_id,
    },
    todoist::{Task, TodoistClient},
    todoist_sync::{
        SyncTarget,
        apply::random_uuid,
        state::{
            AgreedCompletion, CompletionApproval, CompletionIntent, CompletionOperation,
            IntentState, StateStore, StateWriter,
        },
    },
};

use super::{
    APPROVAL_VERSION, CompletionApplyError, CompletionExpectation, CompletionOutcome,
    CompletionSide, TodoistCurrent, structure_hold,
    todoist_apply::{
        CompletionRecoveryObservation, LEGACY_APPROVAL_VERSION, Local, Remote, RemoteRead,
        approval_hash, confirmed, observe_completion, pending,
    },
};

const APPROVAL_DOMAIN: &str = "notion-completion";

pub struct NotionCompletionInput<'a> {
    pub writer: &'a NotionCompletionWriter<'a>,
    pub notion_properties: &'a AssignmentReadProperties,
    pub todoist: &'a TodoistClient,
    pub state_directory: &'a Path,
    pub target: &'a SyncTarget,
    pub page_id: &'a str,
}

#[derive(Debug)]
pub struct NotionCompletionProposal {
    pub target: SyncTarget,
    pub writer_target: NotionCompletionTarget,
    pub page_id: String,
    pub task_id: String,
    pub before_status_id: String,
    pub todoist_completed_at: DateTime<Utc>,
    pub parent_id: Option<String>,
    pub section_id: Option<String>,
    pub expectation: CompletionExpectation,
    pub approval: CompletionApproval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum NotionRecoveryAction {
    Readback,
    FirstSend,
    Review(CompletionApplyError),
}

pub struct NotionRecoveryProposal<'a> {
    pub intent: &'a CompletionIntent,
    pub action: NotionRecoveryAction,
    pub observation: &'a CompletionRecoveryObservation,
}

pub fn preview_notion_completion(
    input: &NotionCompletionInput<'_>,
) -> Result<NotionCompletionProposal, CompletionApplyError> {
    let store = StateStore::open_read_only(input.state_directory, input.target)?;
    let local = load_local(input, &store, None)?;
    let (current, _) = observe(input, &local, &Utc::now)?;
    proposal(input, &local, &current)
}

/// Apply exactly one fresh, reviewed Notion status proposal.
pub fn apply_notion_completion(
    input: &NotionCompletionInput<'_>,
    expected: &CompletionApproval,
    approve: impl FnOnce(&NotionCompletionProposal) -> bool,
) -> Result<CompletionOutcome, CompletionApplyError> {
    apply_at(input, expected, approve, &Utc::now)
}

fn apply_at(
    input: &NotionCompletionInput<'_>,
    expected: &CompletionApproval,
    approve: impl FnOnce(&NotionCompletionProposal) -> bool,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<CompletionOutcome, CompletionApplyError> {
    let state = StateStore::open_writer(input.state_directory, input.target)?;
    apply_locked(input, &state, Some(expected), approve, now)
}

pub(in crate::todoist_sync) fn apply_locked(
    input: &NotionCompletionInput<'_>,
    state: &StateWriter,
    expected: Option<&CompletionApproval>,
    approve: impl FnOnce(&NotionCompletionProposal) -> bool,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<CompletionOutcome, CompletionApplyError> {
    let local = load_local(input, state.read(), None)?;
    let (current, _) = observe(input, &local, now)?;
    let proposal = proposal(input, &local, &current)?;
    if expected.is_some_and(|expected| &proposal.approval != expected) {
        return Err(CompletionApplyError::ApprovalMismatch);
    }
    if !approve(&proposal) {
        return Err(CompletionApplyError::ApprovalDenied);
    }
    let uuid = random_uuid().map_err(|_| CompletionApplyError::Entropy)?;
    state.prepare_completion(
        &uuid,
        operation(input.writer.target()),
        proposal.approval,
        current.readback(&local),
        now(),
    )?;
    let saved = state.read().completion_intent(&uuid)?;
    let fresh = observe(input, &local, now)?;
    send_first(input, state, &local, &saved, fresh, now)
}

/// Resolve a possibly sent PATCH by observation. An intent still in Prepared
/// can be authorized for its first send. There is no Notion replay action.
pub fn recover_notion_completion(
    input: &NotionCompletionInput<'_>,
    uuid: &str,
    approve: impl FnOnce(NotionRecoveryProposal<'_>) -> bool,
) -> Result<CompletionOutcome, CompletionApplyError> {
    recover_at(input, uuid, approve, &Utc::now)
}

fn recover_at(
    input: &NotionCompletionInput<'_>,
    uuid: &str,
    approve: impl FnOnce(NotionRecoveryProposal<'_>) -> bool,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<CompletionOutcome, CompletionApplyError> {
    let state = StateStore::open_writer(input.state_directory, input.target)?;
    recover_locked(input, &state, uuid, approve, now)
}

fn recovery_intent(
    input: &NotionCompletionInput<'_>,
    store: &StateStore,
    uuid: &str,
) -> Result<CompletionIntent, CompletionApplyError> {
    let intent = store.completion_intent(uuid)?;
    if intent.operation() != &operation(input.writer.target())
        || normalize_data_source_id(input.page_id).as_deref() != Some(intent.page_id())
        || store.target().notion_data_source_id != input.writer.target().data_source_id
    {
        return Err(CompletionApplyError::ScopeMismatch);
    }
    Ok(intent)
}

pub(in crate::todoist_sync) fn preview_recovery(
    input: &NotionCompletionInput<'_>,
    store: &StateStore,
    uuid: &str,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<(NotionRecoveryAction, CompletionRecoveryObservation), CompletionApplyError> {
    let intent = recovery_intent(input, store, uuid)?;
    let local = load_local(input, store, Some(&intent))?;
    let (observed, _) = observe(input, &local, now)?;
    Ok((
        recovery_action(input, &local, &intent, &observed),
        observed.recovery_observation(&local),
    ))
}

pub(in crate::todoist_sync) fn recover_locked(
    input: &NotionCompletionInput<'_>,
    state: &StateWriter,
    uuid: &str,
    approve: impl FnOnce(NotionRecoveryProposal<'_>) -> bool,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<CompletionOutcome, CompletionApplyError> {
    let intent = recovery_intent(input, state.read(), uuid)?;
    match intent.state() {
        IntentState::Confirmed => return Ok(confirmed(&intent)),
        IntentState::Failed => return Ok(CompletionOutcome::Rejected { uuid: uuid.into() }),
        _ => {}
    }
    let local = load_local(input, state.read(), Some(&intent))?;
    let (observed, _) = observe(input, &local, now)?;
    let action = recovery_action(input, &local, &intent, &observed);
    let observation = observed.recovery_observation(&local);
    if !approve(NotionRecoveryProposal {
        intent: &intent,
        action,
        observation: &observation,
    }) {
        return Err(CompletionApplyError::ApprovalDenied);
    }
    let fresh = observe(input, &local, now)?;
    if recovery_action(input, &local, &intent, &fresh.0) != action
        || fresh.0.recovery_observation(&local) != observation
    {
        return Err(CompletionApplyError::Changed);
    }
    match action {
        NotionRecoveryAction::Readback => confirm(state, &local, &intent, &fresh.0),
        NotionRecoveryAction::FirstSend => send_first(input, state, &local, &intent, fresh, now),
        NotionRecoveryAction::Review(reason) => {
            state.require_completion_review(uuid)?;
            Ok(pending(uuid, IntentState::NeedsReview, reason))
        }
    }
}

fn recovery_action(
    input: &NotionCompletionInput<'_>,
    local: &Local,
    intent: &CompletionIntent,
    remote: &Remote,
) -> NotionRecoveryAction {
    if intent.state() == IntentState::Prepared {
        match check_before(input, local, intent, remote) {
            Ok(()) => NotionRecoveryAction::FirstSend,
            Err(reason) => NotionRecoveryAction::Review(reason),
        }
    } else if intent.first_possible_send_at().is_some() {
        match check_after(input, local, intent, remote) {
            Ok(()) => NotionRecoveryAction::Readback,
            Err(reason) => NotionRecoveryAction::Review(reason),
        }
    } else {
        NotionRecoveryAction::Review(CompletionApplyError::ReadbackNotConfirmed)
    }
}

fn send_first(
    input: &NotionCompletionInput<'_>,
    state: &StateWriter,
    local: &Local,
    intent: &CompletionIntent,
    (remote, page): (Remote, VerifiedCompletionPage<'_>),
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<CompletionOutcome, CompletionApplyError> {
    check_before(input, local, intent, &remote)?;
    let patch = page
        .prepare_patch(&intent.before().notion_option_id)
        .map_err(CompletionApplyError::Notion)?;
    let uuid = intent.uuid();
    let first = state.mark_completion_possible_send(uuid, remote.readback(local), now())?;
    let uncertainty = match patch.send() {
        CompletionPatchOutcome::Acknowledged => {
            state.record_completion_success(uuid, now())?;
            None
        }
        CompletionPatchOutcome::Rejected => {
            first.reject(now())?;
            return Ok(CompletionOutcome::Rejected { uuid: uuid.into() });
        }
        CompletionPatchOutcome::Unknown(error) => {
            state.mark_completion_unknown(uuid)?;
            Some(CompletionApplyError::Notion(error))
        }
    };
    let saved = state.read().completion_intent(uuid)?;
    let (current, _) = match observe(input, local, now) {
        Ok(observed) => observed,
        Err(reason) => return Ok(pending(uuid, saved.state(), reason)),
    };
    if let Err(reason) = check_after(input, local, &saved, &current) {
        return Ok(pending(uuid, saved.state(), uncertainty.unwrap_or(reason)));
    }
    confirm(state, local, &saved, &current)
}

fn confirm(
    state: &StateWriter,
    local: &Local,
    intent: &CompletionIntent,
    remote: &Remote,
) -> Result<CompletionOutcome, CompletionApplyError> {
    state.confirm_completion_readback(intent.uuid(), remote.readback(local))?;
    Ok(confirmed(intent))
}

fn load_local(
    input: &NotionCompletionInput<'_>,
    store: &StateStore,
    intent: Option<&CompletionIntent>,
) -> Result<Local, CompletionApplyError> {
    if store.target().notion_data_source_id != input.writer.target().data_source_id {
        return Err(CompletionApplyError::ScopeMismatch);
    }
    Local::load(input.state_directory, input.page_id, store, intent)
}

fn observe<'a>(
    input: &'a NotionCompletionInput<'_>,
    local: &Local,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<(Remote, VerifiedCompletionPage<'a>), CompletionApplyError> {
    observe_completion(
        RemoteRead {
            todoist: input.todoist,
            safety: None,
            destination: CompletionSide::Notion,
        },
        local,
        None,
        || {
            let page = input
                .writer
                .observe(&local.binding.page_id, input.notion_properties)?;
            Ok((page.observation().clone(), page))
        },
        now,
    )
}

fn operation(target: &NotionCompletionTarget) -> CompletionOperation {
    CompletionOperation::ToNotion {
        parent_database_id: target.parent_database_id.clone(),
        writer_bot_id: target.writer_bot_id.clone(),
        property_id: target.status_property_id.clone(),
        complete_option_id: target.complete_option_id.clone(),
    }
}

fn proposal(
    input: &NotionCompletionInput<'_>,
    local: &Local,
    remote: &Remote,
) -> Result<NotionCompletionProposal, CompletionApplyError> {
    let expectation = remote.expectation(local, CompletionSide::Notion)?;
    let (option, _) = remote
        .notion
        .status
        .as_ref()
        .ok_or(CompletionApplyError::Changed)?;
    let source = completed_source(local, remote).ok_or(CompletionApplyError::Changed)?;
    let todoist_completed_at = source.completed_at.ok_or(CompletionApplyError::Changed)?;
    Ok(NotionCompletionProposal {
        target: local.target.clone(),
        writer_target: input.writer.target().clone(),
        page_id: local.binding.page_id.clone(),
        task_id: local.binding.task_id.clone(),
        before_status_id: option.clone(),
        todoist_completed_at,
        parent_id: source.parent_id.clone(),
        section_id: source.section_id.clone(),
        expectation,
        approval: approval(input, local, option, source, APPROVAL_VERSION)?,
    })
}

fn check_before(
    input: &NotionCompletionInput<'_>,
    local: &Local,
    intent: &CompletionIntent,
    remote: &Remote,
) -> Result<(), CompletionApplyError> {
    if intent.operation() != &operation(input.writer.target()) {
        return Err(CompletionApplyError::ScopeMismatch);
    }
    let fresh = proposal(input, local, remote)?;
    if &fresh.approval != intent.approval()
        || fresh.before_status_id != intent.before().notion_option_id
        || Some(fresh.todoist_completed_at) != intent.before().todoist_completed_at
    {
        return Err(CompletionApplyError::ApprovalMismatch);
    }
    Ok(())
}

fn check_after(
    input: &NotionCompletionInput<'_>,
    local: &Local,
    intent: &CompletionIntent,
    remote: &Remote,
) -> Result<(), CompletionApplyError> {
    let source =
        completed_source(local, remote).ok_or(CompletionApplyError::ReadbackNotConfirmed)?;
    if source.completed_at != intent.before().todoist_completed_at
        || !remote.notion.status.as_ref().is_some_and(|(option, done)| {
            *done && option == &input.writer.target().complete_option_id
        })
    {
        return Err(CompletionApplyError::ReadbackNotConfirmed);
    }
    let version = intent.approval().version;
    if !matches!(version, LEGACY_APPROVAL_VERSION | APPROVAL_VERSION)
        || (version == LEGACY_APPROVAL_VERSION && source.parent_id.is_some())
        || &approval(
            input,
            local,
            &intent.before().notion_option_id,
            source,
            version,
        )? != intent.approval()
    {
        return Err(CompletionApplyError::ApprovalMismatch);
    }
    Ok(())
}

fn completed_source<'a>(local: &'a Local, remote: &'a Remote) -> Option<&'a Task> {
    match remote.todoist_observation(local).current {
        TodoistCurrent::VerifiedComplete(complete)
            if structure_hold(
                complete.task,
                complete.children,
                complete.section_verified,
                CompletionSide::Notion,
            )
            .is_none() =>
        {
            Some(complete.task)
        }
        _ => None,
    }
}

fn approval(
    input: &NotionCompletionInput<'_>,
    local: &Local,
    before_status: &str,
    source: &Task,
    version: u32,
) -> Result<CompletionApproval, CompletionApplyError> {
    let properties = input.notion_properties;
    let completed: BTreeSet<_> = properties.completed_status_ids.iter().collect();
    let incomplete: BTreeSet<_> = properties.incomplete_status_ids.iter().collect();
    let scope = (
        APPROVAL_DOMAIN,
        version,
        "patch_status",
        &local.database,
        &local.target,
        &local.binding.page_id,
        &local.binding.task_id,
        local.binding.linked_at,
        local.baseline.as_ref().map(AgreedCompletion::evidence),
        input.writer.target(),
        completed,
        incomplete,
        before_status,
        source.section_id.as_deref(),
        source.completed_at,
    );
    if version == LEGACY_APPROVAL_VERSION {
        approval_hash(version, scope)
    } else {
        approval_hash(version, (scope, source.parent_id.as_deref()))
    }
}

#[cfg(test)]
#[path = "notion_apply_tests.rs"]
mod tests;
