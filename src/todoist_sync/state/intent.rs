use std::collections::BTreeSet;

use chrono::{DateTime, TimeDelta, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::{
    domain::Deadline,
    todoist::{
        CommandOutcome, CommandResult, DueChange, DueDate, FixedDue, SyncCommand, SyncError, Task,
        TaskDetails, encode_batch,
    },
    todoist_sync::{Change, CreateFields, SyncTarget, UpdateFields, mapping},
};

use super::{
    BindingRecord, ConfirmedFields, StateError, StateStore, StateWriter, check_active_task,
    conversion_error, decode, encode, find_binding, insert_binding, operation_uuid_exists,
    page_id_normalized, page_pending, read_time, save_managed_fields, sql_error, timestamp,
    valid_todoist_id,
};

#[cfg(test)]
use crate::todoist_sync::process_checkpoint::{
    Checkpoint, CommitBoundary, IntentTable, before_commit, reached,
};

pub(super) const REPLAY_WINDOW: TimeDelta = TimeDelta::days(13);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IntentOperation {
    Create {
        temp_id: String,
        fields: CreateFields,
    },
    Update {
        task_id: String,
        changes: Box<UpdateFields>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentState {
    Prepared,
    MayHaveSent,
    Unknown,
    Failed,
    RemoteSucceeded,
    Confirmed,
    NeedsReview,
}

impl IntentState {
    pub(super) fn parse(value: &str) -> Result<Self, StateError> {
        Ok(match value {
            "prepared" => Self::Prepared,
            "may_have_sent" => Self::MayHaveSent,
            "unknown" => Self::Unknown,
            "failed" => Self::Failed,
            "remote_succeeded" => Self::RemoteSucceeded,
            "confirmed" => Self::Confirmed,
            "needs_review" => Self::NeedsReview,
            _ => return Err(StateError::InvalidDatabase),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayEligibility {
    NotYetSent,
    RecheckRequired,
    ClockReversed,
    RetentionWindowClosed,
    StateDisallowsReplay,
}

pub struct IntentRecord {
    target: SyncTarget,
    uuid: String,
    page_id: String,
    operation: IntentOperation,
    command: SyncCommand,
    command_json: String,
    state: IntentState,
    prepared_at: DateTime<Utc>,
    first_possible_send_at: Option<DateTime<Utc>>,
    remote_task_id: Option<String>,
    remote_success_at: Option<DateTime<Utc>>,
    confirmed_at: Option<DateTime<Utc>>,
    failure_code: Option<i64>,
}

impl IntentRecord {
    pub fn target(&self) -> &SyncTarget {
        &self.target
    }
    pub fn uuid(&self) -> &str {
        &self.uuid
    }
    pub fn page_id(&self) -> &str {
        &self.page_id
    }
    pub fn operation(&self) -> &IntentOperation {
        &self.operation
    }
    pub fn command_json(&self) -> &str {
        &self.command_json
    }
    pub fn state(&self) -> IntentState {
        self.state
    }
    pub fn prepared_at(&self) -> DateTime<Utc> {
        self.prepared_at
    }
    pub fn first_possible_send_at(&self) -> Option<DateTime<Utc>> {
        self.first_possible_send_at
    }
    pub fn remote_task_id(&self) -> Option<&str> {
        self.remote_task_id.as_deref()
    }
    pub fn remote_success_at(&self) -> Option<DateTime<Utc>> {
        self.remote_success_at
    }
    pub fn confirmed_at(&self) -> Option<DateTime<Utc>> {
        self.confirmed_at
    }
    /// Zero means a definitive request-wide rejection. Positive values are command errors.
    pub fn failure_code(&self) -> Option<i64> {
        self.failure_code
    }

    /// Local bounds only. Recheck the current source, task, scope and ownership
    /// under a writer lock before sending the saved command again.
    pub fn replay_eligibility(&self, now: DateTime<Utc>) -> Result<ReplayEligibility, StateError> {
        replay_eligibility(self.state, self.first_possible_send_at, now)
    }

    /// Positive evidence that the task still has all the expected pre-update values.
    /// The caller also checks the current Notion page and any children or outside edits.
    pub fn matches_update_before(&self, task: &Task) -> bool {
        self.matches_update(task, Expectation::Before)
    }

    pub(in crate::todoist_sync) fn matches_update_after(&self, task: &Task) -> bool {
        self.matches_update(task, Expectation::After)
    }

    /// Check the observation without changing ownership or confirming the intent.
    pub(in crate::todoist_sync) fn readback_fields(
        &self,
        task: &Task,
        at: DateTime<Utc>,
    ) -> Result<ConfirmedFields, StateError> {
        if !matches!(
            self.state,
            IntentState::RemoteSucceeded | IntentState::NeedsReview
        ) {
            return Err(StateError::InvalidTransition);
        }
        let received = self
            .remote_success_at
            .ok_or(StateError::InvalidTransition)?;
        if at < received {
            return Err(StateError::InvalidTimestamp);
        }
        check_active_task(&self.target, task)?;
        if self.remote_task_id.as_deref() != Some(task.id.as_str()) {
            return Err(StateError::ReadbackMismatch);
        }
        self.operation.confirmed_fields(task)
    }

    pub(in crate::todoist_sync) fn check_review_binding(
        &self,
        binding: Option<&BindingRecord>,
    ) -> Result<(), StateError> {
        let binding = binding
            .filter(|binding| Some(binding.task_id.as_str()) == self.remote_task_id())
            .ok_or(StateError::ReadbackMismatch)?;
        match &self.operation {
            IntentOperation::Create { .. } if binding.confirmed_at.is_none() => {
                self.operation.validate(&self.page_id, None)
            }
            IntentOperation::Create { .. } => Err(StateError::ReadbackMismatch),
            IntentOperation::Update { .. } => self.operation.validate(&self.page_id, Some(binding)),
        }
        .map_err(|_| StateError::ReadbackMismatch)
    }

    fn matches_update(&self, task: &Task, expectation: Expectation) -> bool {
        let IntentOperation::Update { task_id, changes } = &self.operation else {
            return false;
        };
        task.id == *task_id
            && check_active_task(&self.target, task).is_ok()
            && matches_update_fields(changes, task, expectation)
    }
}

pub(super) fn replay_eligibility(
    state: IntentState,
    first_possible_send_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<ReplayEligibility, StateError> {
    timestamp(now)?;
    if state == IntentState::Prepared {
        return Ok(ReplayEligibility::NotYetSent);
    }
    if !matches!(state, IntentState::MayHaveSent | IntentState::Unknown) {
        return Ok(ReplayEligibility::StateDisallowsReplay);
    }
    let first = first_possible_send_at.ok_or(StateError::InvalidDatabase)?;
    Ok(if now < first {
        ReplayEligibility::ClockReversed
    } else if now - first >= REPLAY_WINDOW {
        ReplayEligibility::RetentionWindowClosed
    } else {
        ReplayEligibility::RecheckRequired
    })
}

/// Proof that the writer durably marked the first possible send. A known
/// rejection may terminate the intent only with this non-replayable handle.
pub struct FirstSend<'a> {
    writer: &'a StateWriter,
    record: IntentRecord,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstSendRejection<'a> {
    Request(SyncError),
    Command(&'a CommandResult),
}

impl FirstSend<'_> {
    pub fn command(&self) -> &SyncCommand {
        &self.record.command
    }

    /// Record a definitive rejection of this first attempt. A timeout, a lost
    /// response, or a failed replay does not provide this evidence.
    pub fn reject(self, evidence: FirstSendRejection<'_>) -> Result<(), StateError> {
        let code = match evidence {
            FirstSendRejection::Request(SyncError::Rejected(_)) => 0,
            FirstSendRejection::Command(CommandResult {
                uuid,
                outcome: CommandOutcome::Rejected { error_code },
            }) if uuid == &self.record.uuid && *error_code > 0 => {
                i64::try_from(*error_code).map_err(|_| StateError::InvalidInput)?
            }
            _ => return Err(StateError::InvalidInput),
        };
        let tx = self
            .writer
            .store
            .conn
            .unchecked_transaction()
            .map_err(sql_error)?;
        let changed = tx.execute(
            "UPDATE intents SET state='failed', failure_code=?2 WHERE uuid=?1 AND state='may_have_sent'",
            params![self.record.uuid, code],
        ).map_err(sql_error)?;
        if changed != 1 {
            return Err(StateError::InvalidTransition);
        }
        tx.commit().map_err(sql_error)
    }
}

impl StateStore {
    pub fn intent(&self, uuid: &str) -> Result<IntentRecord, StateError> {
        find_intent(&self.conn, &self.target, uuid)
    }

    pub fn pending_intents(&self) -> Result<Vec<IntentRecord>, StateError> {
        self.pending_intents_on(&self.conn)
    }

    pub(super) fn pending_intents_on(
        &self,
        conn: &Connection,
    ) -> Result<Vec<IntentRecord>, StateError> {
        let mut stmt = conn
            .prepare(&format!(
                "{INTENT_SELECT} WHERE state NOT IN ('confirmed', 'failed') ORDER BY page_id, uuid"
            ))
            .map_err(sql_error)?;
        let rows = stmt
            .query_map([], |row| intent_row(row, &self.target))
            .map_err(sql_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql_error)
    }
}

impl StateWriter {
    /// The apply layer has to recheck remote state and approval before calling this.
    /// Reload the immutable command and check the time bound at the send boundary.
    pub(in crate::todoist_sync) fn command_for_replay(
        &self,
        uuid: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<SyncCommand>, StateError> {
        let intent = self.read().intent(uuid)?;
        Ok(
            (intent.replay_eligibility(now)? == ReplayEligibility::RecheckRequired)
                .then_some(intent.command),
        )
    }

    /// Save the exact command payload and expectations before it can be sent.
    pub fn prepare(
        &self,
        page_id: &str,
        uuid: &str,
        operation: IntentOperation,
        at: DateTime<Utc>,
    ) -> Result<(), StateError> {
        let page_id = page_id_normalized(page_id)?;
        let command = operation.command(uuid, self.store.target());
        let command_json = encode_batch(&[command]).map_err(|_| StateError::InvalidInput)?;
        let prepared_at = timestamp(at)?;
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        let (kind, temp_id, task_id) = operation.identifiers();
        if operation_uuid_exists(&tx, uuid, temp_id)? {
            return Err(StateError::DuplicateUuid);
        }
        if page_pending(&tx, &page_id)? {
            return Err(StateError::PendingOperation);
        }
        let binding = find_binding(&tx, &page_id)?;
        operation.validate(&page_id, binding.as_ref())?;
        if binding.is_some_and(|binding| at < binding.confirmed_at.unwrap_or(binding.linked_at)) {
            return Err(StateError::InvalidTimestamp);
        }
        tx.execute(
            "INSERT INTO intents (uuid, page_id, kind, temp_id, target_task_id, operation_json, command_json, prepared_at, state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'prepared')",
            params![uuid, page_id, kind, temp_id, task_id, encode(&operation)?, command_json, prepared_at],
        ).map_err(sql_error)?;
        #[cfg(test)]
        let probe = before_commit(&tx, CommitBoundary::Prepared, IntentTable::Metadata, uuid);
        let commit = tx.commit();
        #[cfg(test)]
        if let Some(probe) = probe {
            probe.record(&commit);
        }
        commit.map_err(sql_error)?;
        #[cfg(test)]
        reached(Checkpoint::Prepared);
        Ok(())
    }

    /// Commit the first possible send before handing the caller the command.
    pub fn mark_possible_send(
        &self,
        uuid: &str,
        at: DateTime<Utc>,
    ) -> Result<FirstSend<'_>, StateError> {
        let first = timestamp(at)?;
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        let mut record = find_intent(&tx, self.store.target(), uuid)?;
        if record.state != IntentState::Prepared {
            return Err(StateError::InvalidTransition);
        }
        if at < record.prepared_at {
            return Err(StateError::InvalidTimestamp);
        }
        tx.execute(
            "UPDATE intents SET state='may_have_sent', first_possible_send_at=?2 WHERE uuid=?1",
            params![uuid, first],
        )
        .map_err(sql_error)?;
        #[cfg(test)]
        let probe = before_commit(
            &tx,
            CommitBoundary::MayHaveSent,
            IntentTable::Metadata,
            uuid,
        );
        let commit = tx.commit();
        #[cfg(test)]
        if let Some(probe) = probe {
            probe.record(&commit);
        }
        commit.map_err(sql_error)?;
        #[cfg(test)]
        reached(Checkpoint::MayHaveSent);
        record.state = IntentState::MayHaveSent;
        record.first_possible_send_at = Some(at);
        Ok(FirstSend {
            writer: self,
            record,
        })
    }

    pub fn mark_unknown(&self, uuid: &str) -> Result<(), StateError> {
        self.transition(uuid, "unknown", |state| {
            matches!(state, IntentState::MayHaveSent | IntentState::Unknown)
        })
    }

    pub fn require_review(&self, uuid: &str) -> Result<(), StateError> {
        self.transition(uuid, "needs_review", |state| {
            !matches!(state, IntentState::Confirmed | IntentState::Failed)
        })
    }

    fn transition(
        &self,
        uuid: &str,
        to: &str,
        allowed: impl FnOnce(IntentState) -> bool,
    ) -> Result<(), StateError> {
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        if !allowed(find_intent(&tx, self.store.target(), uuid)?.state) {
            return Err(StateError::InvalidTransition);
        }
        tx.execute(
            "UPDATE intents SET state=?2 WHERE uuid=?1",
            params![uuid, to],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)
    }

    /// Store one successful command's result, independently of other commands
    /// in the batch. A create's binding and intent state commit together.
    pub fn record_remote_success(
        &self,
        result: &CommandResult,
        at: DateTime<Utc>,
    ) -> Result<(), StateError> {
        #[cfg(test)]
        reached(Checkpoint::BeforeReceipt);
        let received_at = timestamp(at)?;
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        let record = find_intent(&tx, self.store.target(), &result.uuid)?;
        let (task_id, create) = match (&record.operation, &result.outcome) {
            (IntentOperation::Create { .. }, CommandOutcome::Created { task_id }) => {
                (task_id.as_str(), true)
            }
            (IntentOperation::Update { task_id, .. }, CommandOutcome::Updated) => {
                (task_id.as_str(), false)
            }
            _ => return Err(StateError::InvalidInput),
        };
        if !valid_todoist_id(task_id) {
            return Err(StateError::InvalidInput);
        }
        if let Some(existing) = &record.remote_task_id {
            return if existing == task_id {
                Ok(())
            } else {
                Err(StateError::OwnershipConflict)
            };
        }
        if !matches!(
            record.state,
            IntentState::MayHaveSent | IntentState::Unknown | IntentState::NeedsReview
        ) {
            return Err(StateError::InvalidTransition);
        }
        let first = record
            .first_possible_send_at
            .ok_or(StateError::InvalidTransition)?;
        if at < first {
            return Err(StateError::InvalidTimestamp);
        }
        if create {
            insert_binding(&tx, &record.page_id, task_id, &received_at)?;
        } else if find_binding(&tx, &record.page_id)?
            .is_none_or(|binding| binding.task_id != task_id)
        {
            return Err(StateError::OwnershipConflict);
        }
        tx.execute(
            "UPDATE intents SET state='remote_succeeded', remote_task_id=?2, remote_success_at=?3 WHERE uuid=?1",
            params![record.uuid, task_id, received_at],
        ).map_err(sql_error)?;
        #[cfg(test)]
        let probe = before_commit(
            &tx,
            CommitBoundary::RemoteSucceeded,
            IntentTable::Metadata,
            &result.uuid,
        );
        let commit = tx.commit();
        #[cfg(test)]
        if let Some(probe) = probe {
            probe.record(&commit);
        }
        commit.map_err(sql_error)?;
        #[cfg(test)]
        reached(Checkpoint::AfterReceipt);
        Ok(())
    }

    /// Check the fresh task against every sent field before advancing baselines.
    pub fn confirm_readback(
        &self,
        uuid: &str,
        task: &Task,
        at: DateTime<Utc>,
    ) -> Result<(), StateError> {
        let confirmed_at = timestamp(at)?;
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        let record = find_intent(&tx, self.store.target(), uuid)?;
        let managed = record.readback_fields(task, at)?;
        if record.state == IntentState::NeedsReview {
            record.check_review_binding(find_binding(&tx, &record.page_id)?.as_ref())?;
        }
        save_managed_fields(&tx, &record.page_id, &task.id, &confirmed_at, &managed)?;
        tx.execute(
            "UPDATE intents SET state='confirmed', confirmed_at=?2 WHERE uuid=?1",
            params![uuid, confirmed_at],
        )
        .map_err(sql_error)?;
        #[cfg(test)]
        let probe = before_commit(&tx, CommitBoundary::Confirmed, IntentTable::Metadata, uuid);
        let commit = tx.commit();
        #[cfg(test)]
        if let Some(probe) = probe {
            probe.record(&commit);
        }
        commit.map_err(sql_error)?;
        #[cfg(test)]
        reached(Checkpoint::Confirmed);
        Ok(())
    }
}

impl IntentOperation {
    fn identifiers(&self) -> (&'static str, Option<&str>, Option<&str>) {
        match self {
            Self::Create { temp_id, .. } => ("create", Some(temp_id), None),
            Self::Update { task_id, .. } => ("update", None, Some(task_id)),
        }
    }

    fn command(&self, uuid: &str, target: &SyncTarget) -> SyncCommand {
        match self {
            Self::Create { temp_id, fields } => SyncCommand::Add {
                uuid: uuid.to_owned(),
                temp_id: temp_id.clone(),
                project_id: target.todoist_project_id.clone(),
                content: fields.content.clone(),
                details: TaskDetails {
                    description: Some(fields.description.clone()),
                    labels: Some(fields.labels.iter().cloned().collect()),
                    priority: fields.priority,
                    due: fields
                        .due
                        .as_ref()
                        .map_or(DueChange::Unchanged, |value| wire_due(Some(value))),
                },
            },
            Self::Update { task_id, changes } => SyncCommand::Update {
                uuid: uuid.to_owned(),
                task_id: task_id.clone(),
                content: changes.content.as_ref().map(|change| change.after.clone()),
                details: TaskDetails {
                    description: changes
                        .description
                        .as_ref()
                        .map(|change| change.value.after.clone()),
                    labels: changes
                        .labels
                        .as_ref()
                        .map(|change| change.value.after.iter().cloned().collect()),
                    priority: changes.priority.as_ref().map(|change| change.after),
                    due: changes.due.as_ref().map_or(DueChange::Unchanged, |change| {
                        wire_due(change.after.as_ref())
                    }),
                },
            },
        }
    }

    fn validate(&self, page_id: &str, binding: Option<&BindingRecord>) -> Result<(), StateError> {
        match self {
            Self::Create { fields, .. } => {
                if binding.is_some() {
                    return Err(StateError::OwnershipConflict);
                }
                if !mapping::is_page_link_line(&fields.description, page_id) {
                    return Err(StateError::InvalidInput);
                }
            }
            Self::Update { task_id, changes } => {
                let binding = binding
                    .filter(|binding| binding.task_id == *task_id)
                    .ok_or(StateError::OwnershipConflict)?;
                check_change(&changes.content, binding.managed.content.as_ref())?;
                check_change(&changes.priority, binding.managed.priority.as_ref())?;
                check_change(&changes.due, binding.managed.due.as_ref())?;
                if let Some(change) = &changes.description {
                    if !mapping::is_page_link_line(&change.managed_line_after_confirmation, page_id)
                    {
                        return Err(StateError::InvalidInput);
                    }
                    let expected = mapping::description_change(
                        &change.value.before,
                        binding
                            .managed
                            .description_line
                            .as_ref()
                            .and_then(|line| line.as_deref()),
                        change.managed_line_after_confirmation.clone(),
                        page_id,
                    )
                    .map_err(|_| StateError::InvalidInput)?;
                    if expected.as_ref() != Some(change) {
                        return Err(StateError::InvalidInput);
                    }
                }
                if let Some(change) = &changes.labels {
                    let before: Vec<_> = change.value.before.iter().cloned().collect();
                    let empty = Default::default();
                    let expected = mapping::label_change(
                        &before,
                        binding.managed.labels.as_ref().unwrap_or(&empty),
                        &change.managed_after_confirmation,
                    )
                    .map_err(|_| StateError::InvalidInput)?;
                    if expected.as_ref() != Some(change) {
                        return Err(StateError::InvalidInput);
                    }
                }
            }
        }
        Ok(())
    }

    fn confirmed_fields(&self, task: &Task) -> Result<ConfirmedFields, StateError> {
        match self {
            Self::Create { fields, .. } => {
                if task.content != fields.content
                    || task.description != fields.description
                    || !matches_due(task, &fields.due)
                    || fields
                        .priority
                        .is_some_and(|priority| priority != task.priority)
                    || !matches_labels(task, &fields.labels)
                {
                    return Err(StateError::ReadbackMismatch);
                }
                Ok(ConfirmedFields {
                    content: Some(fields.content.clone()),
                    due: Some(fields.due.clone()),
                    priority: fields.priority,
                    labels: Some(fields.labels.clone()),
                    description_line: Some(Some(fields.description.clone())),
                })
            }
            Self::Update { changes, .. } => {
                if !matches_update_fields(changes, task, Expectation::After) {
                    return Err(StateError::ReadbackMismatch);
                }
                Ok(ConfirmedFields {
                    content: changes.content.as_ref().map(|change| change.after.clone()),
                    due: changes.due.as_ref().map(|change| change.after.clone()),
                    priority: changes.priority.as_ref().map(|change| change.after),
                    labels: changes
                        .labels
                        .as_ref()
                        .map(|change| change.managed_after_confirmation.clone()),
                    description_line: changes
                        .description
                        .as_ref()
                        .map(|change| Some(change.managed_line_after_confirmation.clone())),
                })
            }
        }
    }
}

fn check_change<T: PartialEq>(
    change: &Option<Change<T>>,
    managed: Option<&T>,
) -> Result<(), StateError> {
    if let Some(change) = change
        && (Some(&change.before) != managed || change.before == change.after)
    {
        return Err(StateError::InvalidInput);
    }
    Ok(())
}

fn wire_due(deadline: Option<&Deadline>) -> DueChange {
    match deadline {
        None => DueChange::Clear,
        Some(Deadline::DateOnly(date)) => DueChange::Set(FixedDue::DateOnly(*date)),
        Some(Deadline::DateTime(at)) => DueChange::Set(FixedDue::DateTime(*at)),
    }
}

fn matches_due(task: &Task, expected: &Option<Deadline>) -> bool {
    match (task.due.as_ref().map(|due| &due.date), expected) {
        (None, None) => true,
        (Some(DueDate::DateOnly(observed)), Some(Deadline::DateOnly(expected))) => {
            observed == expected
        }
        (Some(DueDate::Fixed(observed)), Some(Deadline::DateTime(expected))) => {
            observed.to_utc() == *expected
        }
        _ => false,
    }
}

fn matches_labels(task: &Task, expected: &BTreeSet<String>) -> bool {
    let observed: BTreeSet<_> = task.labels.iter().collect();
    observed.len() == task.labels.len() && observed.into_iter().eq(expected.iter())
}

enum Expectation {
    Before,
    After,
}

impl Expectation {
    fn value<'a, T>(&self, change: &'a Change<T>) -> &'a T {
        match self {
            Self::Before => &change.before,
            Self::After => &change.after,
        }
    }
}

fn matches_update_fields(changes: &UpdateFields, task: &Task, expected: Expectation) -> bool {
    changes
        .content
        .as_ref()
        .is_none_or(|change| &task.content == expected.value(change))
        && changes
            .due
            .as_ref()
            .is_none_or(|change| matches_due(task, expected.value(change)))
        && changes
            .priority
            .as_ref()
            .is_none_or(|change| &task.priority == expected.value(change))
        && changes
            .description
            .as_ref()
            .is_none_or(|change| &task.description == expected.value(&change.value))
        && changes
            .labels
            .as_ref()
            .is_none_or(|change| matches_labels(task, expected.value(&change.value)))
}

pub(super) const INTENT_SELECT: &str = "SELECT uuid, page_id, kind, temp_id, target_task_id,
    operation_json, command_json, state, prepared_at, first_possible_send_at,
    remote_task_id, remote_success_at, confirmed_at, failure_code FROM intents";

pub(super) fn find_intent(
    conn: &Connection,
    target: &SyncTarget,
    uuid: &str,
) -> Result<IntentRecord, StateError> {
    conn.query_row(&format!("{INTENT_SELECT} WHERE uuid=?1"), [uuid], |row| {
        intent_row(row, target)
    })
    .optional()
    .map_err(sql_error)?
    .ok_or(StateError::IntentNotFound)
}

fn intent_row(row: &Row<'_>, target: &SyncTarget) -> rusqlite::Result<IntentRecord> {
    let uuid: String = row.get(0)?;
    let page_id: String = row.get(1)?;
    let kind: String = row.get(2)?;
    let temp_id: Option<String> = row.get(3)?;
    let target_task: Option<String> = row.get(4)?;
    let operation: IntentOperation = decode(row.get(5)?)?;
    let command_json: String = row.get(6)?;
    let state = IntentState::parse(&row.get::<_, String>(7)?).map_err(conversion_error)?;
    let prepared_at = read_time(row.get(8)?)?;
    let first_possible_send_at = row
        .get::<_, Option<String>>(9)?
        .map(read_time)
        .transpose()?;
    let remote_task_id: Option<String> = row.get(10)?;
    let remote_success_at = row
        .get::<_, Option<String>>(11)?
        .map(read_time)
        .transpose()?;
    let confirmed_at = row
        .get::<_, Option<String>>(12)?
        .map(read_time)
        .transpose()?;
    let failure_code = row.get(13)?;
    let command = operation.command(&uuid, target);
    if page_id_normalized(&page_id).ok().as_deref() != Some(&page_id)
        || operation.identifiers() != (kind.as_str(), temp_id.as_deref(), target_task.as_deref())
        || first_possible_send_at.is_some_and(|at| at < prepared_at)
        || remote_success_at.is_some_and(|at| first_possible_send_at.is_none_or(|first| at < first))
        || confirmed_at.is_some_and(|at| remote_success_at.is_none_or(|remote| at < remote))
        || remote_task_id
            .as_deref()
            .is_some_and(|id| !valid_todoist_id(id))
        || encode_batch(std::slice::from_ref(&command)).ok().as_deref() != Some(&command_json)
    {
        return Err(conversion_error(StateError::InvalidDatabase));
    }
    Ok(IntentRecord {
        target: target.clone(),
        uuid,
        page_id,
        operation,
        command,
        command_json,
        state,
        prepared_at,
        first_possible_send_at,
        remote_task_id,
        remote_success_at,
        confirmed_at,
        failure_code,
    })
}
