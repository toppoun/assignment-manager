//! Local completion state. Callers obtain fresh observations and authorize
//! operations before using the writer.

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::{
    todoist::{SyncCommand, Task, TaskDetail, TodoistError, valid_uuid},
    todoist_sync::{
        SyncState, SyncTarget,
        completion::{
            APPROVAL_VERSION, BaselineRecord, Children, CompletionExpectation, CompletionPair,
            CompletionSide,
            CompletionState::{Complete, Incomplete},
            NotionCurrent, NotionObservation, Read, TodoistCurrent, TodoistObservation,
            structure_hold,
        },
    },
};

use super::{
    BindingRecord, IntentRecord, IntentState, ReplayEligibility, StateError, StateStore,
    StateWriter, conversion_error, decode, encode, find_binding, intent::replay_eligibility,
    normalized_target, operation_uuid_exists, page_id_normalized, page_pending, read_time,
    sql_error, timestamp, valid_todoist_id,
};

#[cfg(test)]
use crate::todoist_sync::process_checkpoint::{
    Checkpoint, CommitBoundary, IntentTable, before_commit, reached,
};

const COMPLETE_PAIR: CompletionPair = CompletionPair {
    notion: Complete,
    todoist: Complete,
};

/// Fresh responses for the same target and binding. The caller checks Notion
/// scope and classification and records the local time of each read.
pub struct CompletionReadback<'a> {
    pub target: &'a SyncTarget,
    pub notion: NotionObservation<'a>,
    pub notion_observed_at: DateTime<Utc>,
    pub todoist_task_id: &'a str,
    pub todoist_detail: Result<&'a TaskDetail, TodoistError>,
    pub todoist_detail_observed_at: DateTime<Utc>,
    pub todoist_active_entry: Read<Option<&'a Task>>,
    pub todoist_active_observed_at: DateTime<Utc>,
    pub children: Children,
    pub section_verified: bool,
}

/// Stored evidence supports audit and comparison against a fresh read.
/// It cannot be passed back to the writer as a current observation.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompletionObservationRecord {
    pub pair: CompletionPair,
    pub notion_option_id: String,
    pub notion_observed_at: DateTime<Utc>,
    pub todoist_detail_observed_at: DateTime<Utc>,
    pub todoist_active_observed_at: DateTime<Utc>,
    pub todoist_completed_at: Option<DateTime<Utc>>,
}

impl CompletionObservationRecord {
    fn earliest(&self) -> DateTime<Utc> {
        self.notion_observed_at
            .min(self.todoist_detail_observed_at)
            .min(self.todoist_active_observed_at)
    }

    fn latest(&self) -> DateTime<Utc> {
        self.notion_observed_at
            .max(self.todoist_detail_observed_at)
            .max(self.todoist_active_observed_at)
    }

    fn validate(&self) -> Result<(), StateError> {
        timestamp(self.earliest())?;
        timestamp(self.latest())?;
        if let Some(at) = self.todoist_completed_at {
            timestamp(at)?;
        }
        if !valid_option_or_property_id(&self.notion_option_id)
            || (self.pair.todoist == Complete) != self.todoist_completed_at.is_some()
        {
            return Err(StateError::InvalidInput);
        }
        Ok(())
    }
}

/// A missing row represents a Missing baseline for an existing binding.
#[derive(Debug, PartialEq, Eq)]
pub struct AgreedCompletion {
    pub page_id: String,
    pub task_id: String,
    evidence: CompletionObservationRecord,
}

impl AgreedCompletion {
    pub fn evidence(&self) -> &CompletionObservationRecord {
        &self.evidence
    }

    pub fn confirmed_at(&self) -> DateTime<Utc> {
        self.evidence.latest()
    }

    pub fn as_plan_record(&self) -> BaselineRecord<'_> {
        BaselineRecord {
            page_id: &self.page_id,
            task_id: &self.task_id,
            state: self.evidence.pair.notion,
        }
    }
}

/// The entire completion-only operation, with its page/task in the intent
/// record. ToTodoist denotes item_complete with that task ID and the saved
/// UUID. ToNotion changes the specified property to the saved option ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "direction", rename_all = "snake_case", deny_unknown_fields)]
pub enum CompletionOperation {
    ToTodoist,
    ToNotion {
        parent_database_id: String,
        writer_bot_id: String,
        property_id: String,
        complete_option_id: String,
    },
}

impl CompletionOperation {
    fn expected_before(&self) -> CompletionPair {
        match self {
            Self::ToTodoist => CompletionPair {
                notion: Complete,
                todoist: Incomplete,
            },
            Self::ToNotion { .. } => CompletionPair {
                notion: Incomplete,
                todoist: Complete,
            },
        }
    }

    fn destination(&self) -> CompletionSide {
        match self {
            Self::ToTodoist => CompletionSide::Todoist,
            Self::ToNotion { .. } => CompletionSide::Notion,
        }
    }

    fn validate(&self, before: &CompletionObservationRecord) -> Result<(), StateError> {
        if let Self::ToNotion {
            parent_database_id,
            writer_bot_id,
            property_id,
            complete_option_id,
        } = self
            && (!valid_uuid(parent_database_id)
                || !valid_uuid(writer_bot_id)
                || !valid_option_or_property_id(property_id)
                || !valid_option_or_property_id(complete_option_id)
                || complete_option_id == &before.notion_option_id)
        {
            return Err(StateError::InvalidInput);
        }
        Ok(())
    }
}

/// Reference to a completion-specific approval checked by the caller.
/// The state store validates its shape and binds it to the immutable intent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompletionApproval {
    pub version: u32,
    pub plan_hash: String,
}

impl CompletionApproval {
    fn validate(&self) -> Result<(), StateError> {
        if self.version == 0
            || self.plan_hash.len() != 64
            || !self
                .plan_hash
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(StateError::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionRecovery {
    NotYetSent,
    TodoistReplay(ReplayEligibility),
    ReadbackOnly,
    ManualReview,
    Resolved,
}

#[derive(Debug)]
pub struct CompletionIntent {
    target: SyncTarget,
    uuid: String,
    page_id: String,
    task_id: String,
    operation: CompletionOperation,
    approval: CompletionApproval,
    before: CompletionObservationRecord,
    state: IntentState,
    prepared_at: DateTime<Utc>,
    first_possible_send_at: Option<DateTime<Utc>>,
    remote_success_at: Option<DateTime<Utc>>,
    rejected_at: Option<DateTime<Utc>>,
    confirmed_at: Option<DateTime<Utc>>,
}

impl CompletionIntent {
    pub fn target(&self) -> &SyncTarget {
        &self.target
    }
    pub fn uuid(&self) -> &str {
        &self.uuid
    }
    pub fn page_id(&self) -> &str {
        &self.page_id
    }
    pub fn task_id(&self) -> &str {
        &self.task_id
    }
    pub fn operation(&self) -> &CompletionOperation {
        &self.operation
    }
    pub fn approval(&self) -> &CompletionApproval {
        &self.approval
    }
    pub fn before(&self) -> &CompletionObservationRecord {
        &self.before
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
    pub fn remote_success_at(&self) -> Option<DateTime<Utc>> {
        self.remote_success_at
    }
    pub fn rejected_at(&self) -> Option<DateTime<Utc>> {
        self.rejected_at
    }
    pub fn confirmed_at(&self) -> Option<DateTime<Utc>> {
        self.confirmed_at
    }

    pub fn expectation(&self) -> CompletionExpectation {
        CompletionExpectation {
            before: self.operation.expected_before(),
            after: COMPLETE_PAIR,
        }
    }

    pub(in crate::todoist_sync) fn todoist_command(&self) -> Option<SyncCommand> {
        matches!(self.operation, CompletionOperation::ToTodoist).then(|| SyncCommand::Complete {
            uuid: self.uuid.clone(),
            task_id: self.task_id.clone(),
        })
    }

    /// Local bounds only. A Todoist replay still requires fresh preconditions
    /// and recovery approval. An uncertain Notion write requires readback.
    pub fn recovery(&self, now: DateTime<Utc>) -> Result<CompletionRecovery, StateError> {
        timestamp(now)?;
        Ok(match self.state {
            IntentState::Prepared => CompletionRecovery::NotYetSent,
            IntentState::MayHaveSent | IntentState::Unknown => match self.operation {
                CompletionOperation::ToTodoist => CompletionRecovery::TodoistReplay(
                    replay_eligibility(self.state, self.first_possible_send_at, now)?,
                ),
                CompletionOperation::ToNotion { .. } => CompletionRecovery::ReadbackOnly,
            },
            IntentState::RemoteSucceeded => CompletionRecovery::ReadbackOnly,
            IntentState::NeedsReview => CompletionRecovery::ManualReview,
            IntentState::Confirmed | IntentState::Failed => CompletionRecovery::Resolved,
        })
    }

    fn readback_option(&self) -> &str {
        match &self.operation {
            CompletionOperation::ToTodoist => &self.before.notion_option_id,
            CompletionOperation::ToNotion {
                complete_option_id, ..
            } => complete_option_id,
        }
    }

    fn check_before(&self, current: &CompletionObservationRecord) -> Result<(), StateError> {
        if current.pair != self.before.pair
            || current.notion_option_id != self.before.notion_option_id
            || current.todoist_completed_at != self.before.todoist_completed_at
        {
            return Err(StateError::ReadbackMismatch);
        }
        Ok(())
    }
}

/// Proof that a first possible send was durably recorded. Only the caller
/// holding this handle can record definitive rejection of that first attempt.
pub struct FirstCompletionSend<'a> {
    writer: &'a StateWriter,
    intent: CompletionIntent,
}

impl FirstCompletionSend<'_> {
    pub fn intent(&self) -> &CompletionIntent {
        &self.intent
    }

    /// The caller must have a definitive rejection. Missing responses and
    /// rejected replays leave the operation unresolved.
    pub fn reject(self, at: DateTime<Utc>) -> Result<(), StateError> {
        let rejected_at = timestamp(at)?;
        if self
            .intent
            .first_possible_send_at
            .is_some_and(|first| at < first)
        {
            return Err(StateError::InvalidTimestamp);
        }
        let changed = self
            .writer
            .store
            .conn
            .execute(
                "UPDATE completion_intents SET state='failed', rejected_at=?2
             WHERE uuid=?1 AND state='may_have_sent'",
                params![self.intent.uuid, rejected_at],
            )
            .map_err(sql_error)?;
        if changed != 1 {
            return Err(StateError::InvalidTransition);
        }
        Ok(())
    }
}

/// One SQLite read snapshot of the local inputs to integrated planning.
pub struct IntegratedState {
    pub(crate) state: SyncState,
    pub(crate) baselines: Vec<AgreedCompletion>,
    pub(crate) metadata_intents: Vec<IntentRecord>,
    pub(crate) completion_intents: Vec<CompletionIntent>,
}

impl StateStore {
    pub fn completion_baseline(
        &self,
        page_id: &str,
    ) -> Result<Option<AgreedCompletion>, StateError> {
        find_baseline(&self.conn, &page_id_normalized(page_id)?)
    }

    /// Read ownership, pending work and completion baselines in one snapshot.
    pub fn completion_plan_state(&self) -> Result<(SyncState, Vec<AgreedCompletion>), StateError> {
        let tx = self.conn.unchecked_transaction().map_err(sql_error)?;
        let state = self.plan_state_on(&tx)?;
        let baselines = Self::completion_baselines_on(&tx)?;
        tx.commit().map_err(sql_error)?;
        Ok((state, baselines))
    }

    /// Capture both kinds of unresolved intent alongside ownership and baselines.
    pub fn integrated_plan_state(&self) -> Result<IntegratedState, StateError> {
        let tx = self.conn.unchecked_transaction().map_err(sql_error)?;
        let local = IntegratedState {
            state: self.plan_state_on(&tx)?,
            baselines: Self::completion_baselines_on(&tx)?,
            metadata_intents: self.pending_intents_on(&tx)?,
            completion_intents: self.pending_completion_intents_on(&tx)?,
        };
        tx.commit().map_err(sql_error)?;
        Ok(local)
    }

    fn completion_baselines_on(conn: &Connection) -> Result<Vec<AgreedCompletion>, StateError> {
        let mut stmt = conn
            .prepare(&format!("{BASELINE_SELECT} ORDER BY page_id"))
            .map_err(sql_error)?;
        let rows = stmt.query_map([], baseline_row).map_err(sql_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql_error)
    }

    pub fn completion_intent(&self, uuid: &str) -> Result<CompletionIntent, StateError> {
        find_intent(&self.conn, &self.target, uuid)
    }

    pub fn pending_completion_intents(&self) -> Result<Vec<CompletionIntent>, StateError> {
        self.pending_completion_intents_on(&self.conn)
    }

    fn pending_completion_intents_on(
        &self,
        conn: &Connection,
    ) -> Result<Vec<CompletionIntent>, StateError> {
        let mut stmt = conn.prepare(&format!(
            "{COMPLETION_INTENT_SELECT} WHERE state NOT IN ('confirmed', 'failed') ORDER BY page_id, uuid"
        )).map_err(sql_error)?;
        let rows = stmt
            .query_map([], |row| intent_row(row, &self.target))
            .map_err(sql_error)?;
        rows.collect::<rusqlite::Result<_>>().map_err(sql_error)
    }
}

impl StateWriter {
    /// Update the baseline only when a newly observed pair agrees. Pending
    /// operation confirmation uses the separate atomic readback transition.
    pub fn agree_completion(&self, readback: CompletionReadback<'_>) -> Result<(), StateError> {
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        let binding = matching_binding(&tx, readback.notion.page_id, readback.todoist_task_id)?;
        if page_pending(&tx, &binding.page_id)? {
            return Err(StateError::PendingOperation);
        }
        let evidence = readback.evidence(&self.store.target, &binding, None)?;
        if evidence.pair.notion != evidence.pair.todoist {
            return Err(StateError::ReadbackMismatch);
        }
        after_baseline(&tx, &binding.page_id, &evidence)?;
        save_baseline(&tx, &binding, &evidence)?;
        tx.commit().map_err(sql_error)
    }

    /// Save a completion approved against an agreed incomplete baseline and
    /// a fresh read of both sides, before it can be marked for sending.
    pub fn prepare_completion(
        &self,
        uuid: &str,
        operation: CompletionOperation,
        approval: CompletionApproval,
        readback: CompletionReadback<'_>,
        at: DateTime<Utc>,
    ) -> Result<(), StateError> {
        let prepared_at = timestamp(at)?;
        if !valid_uuid(uuid) {
            return Err(StateError::InvalidInput);
        }
        approval.validate()?;
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        let binding = matching_binding(&tx, readback.notion.page_id, readback.todoist_task_id)?;
        if operation_uuid_exists(&tx, uuid, None)? {
            return Err(StateError::DuplicateUuid);
        }
        if page_pending(&tx, &binding.page_id)? {
            return Err(StateError::PendingOperation);
        }
        let baseline = incomplete_baseline(&tx, &binding.page_id)?;
        let before =
            readback.evidence(&self.store.target, &binding, Some(operation.destination()))?;
        if before.pair != operation.expected_before() {
            return Err(StateError::ReadbackMismatch);
        }
        if before.earliest() <= baseline.confirmed_at() || at < before.latest() {
            return Err(StateError::InvalidTimestamp);
        }
        operation.validate(&before)?;
        tx.execute(
            "INSERT INTO completion_intents
             (uuid, page_id, task_id, operation_json, approval_json, before_json, prepared_at, state)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'prepared')",
            params![uuid, binding.page_id, binding.task_id, encode(&operation)?, encode(&approval)?,
                encode(&before)?, prepared_at],
        ).map_err(sql_error)?;
        #[cfg(test)]
        let probe = before_commit(&tx, CommitBoundary::Prepared, IntentTable::Completion, uuid);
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

    /// Commit the first possible send before returning the immutable operation.
    /// The caller also rechecks the approval and current remote scope.
    pub fn mark_completion_possible_send(
        &self,
        uuid: &str,
        readback: CompletionReadback<'_>,
        at: DateTime<Utc>,
    ) -> Result<FirstCompletionSend<'_>, StateError> {
        let first = timestamp(at)?;
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        let mut intent = find_intent(&tx, &self.store.target, uuid)?;
        if intent.state != IntentState::Prepared || intent.approval.version != APPROVAL_VERSION {
            return Err(StateError::InvalidTransition);
        }
        let binding = intent_binding(&tx, &intent, &readback)?;
        incomplete_baseline(&tx, &binding.page_id)?;
        let current = readback.evidence(
            &self.store.target,
            &binding,
            Some(intent.operation.destination()),
        )?;
        if current.earliest() <= intent.prepared_at || at < current.latest() {
            return Err(StateError::InvalidTimestamp);
        }
        intent.check_before(&current)?;
        tx.execute(
            "UPDATE completion_intents SET state='may_have_sent', first_possible_send_at=?2 WHERE uuid=?1",
            params![uuid, first],
        ).map_err(sql_error)?;
        #[cfg(test)]
        let probe = before_commit(
            &tx,
            CommitBoundary::MayHaveSent,
            IntentTable::Completion,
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
        intent.state = IntentState::MayHaveSent;
        intent.first_possible_send_at = Some(at);
        Ok(FirstCompletionSend {
            writer: self,
            intent,
        })
    }

    /// Reload the original Todoist UUID and operation at the replay boundary.
    /// The caller must have a separate recovery approval and verify remote
    /// scope and safety. Notion writes have no replay path here.
    pub fn todoist_completion_for_replay(
        &self,
        uuid: &str,
        readback: CompletionReadback<'_>,
        now: DateTime<Utc>,
    ) -> Result<Option<CompletionIntent>, StateError> {
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        let mut intent = find_intent(&tx, &self.store.target, uuid)?;
        if intent.approval.version != APPROVAL_VERSION
            || intent.recovery(now)?
                != CompletionRecovery::TodoistReplay(ReplayEligibility::RecheckRequired)
        {
            return Ok(None);
        }
        let first = intent
            .first_possible_send_at
            .ok_or(StateError::InvalidDatabase)?;
        // Confirmation against only the active hierarchy can never authorize replay.
        if readback.children != Children::Absent {
            return Err(StateError::ReadbackMismatch);
        }
        let binding = intent_binding(&tx, &intent, &readback)?;
        incomplete_baseline(&tx, &binding.page_id)?;
        let current =
            readback.evidence(&self.store.target, &binding, Some(CompletionSide::Todoist))?;
        if current.earliest() <= first || now < current.latest() {
            return Err(StateError::InvalidTimestamp);
        }
        intent.check_before(&current)?;
        if intent.state == IntentState::MayHaveSent {
            tx.execute(
                "UPDATE completion_intents SET state='unknown' WHERE uuid=?1",
                [uuid],
            )
            .map_err(sql_error)?;
            intent.state = IntentState::Unknown;
        }
        tx.commit().map_err(sql_error)?;
        Ok(Some(intent))
    }

    pub fn mark_completion_unknown(&self, uuid: &str) -> Result<(), StateError> {
        self.transition_completion(uuid, "unknown", |state| {
            matches!(state, IntentState::MayHaveSent | IntentState::Unknown)
        })
    }

    pub fn require_completion_review(&self, uuid: &str) -> Result<(), StateError> {
        self.transition_completion(uuid, "needs_review", |state| {
            !matches!(state, IntentState::Confirmed | IntentState::Failed)
        })
    }

    fn transition_completion(
        &self,
        uuid: &str,
        to: &str,
        allowed: impl FnOnce(IntentState) -> bool,
    ) -> Result<(), StateError> {
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        if !allowed(find_intent(&tx, &self.store.target, uuid)?.state) {
            return Err(StateError::InvalidTransition);
        }
        tx.execute(
            "UPDATE completion_intents SET state=?2 WHERE uuid=?1",
            params![uuid, to],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)
    }

    /// Record an acknowledged write independently of observing its effects.
    pub fn record_completion_success(
        &self,
        uuid: &str,
        at: DateTime<Utc>,
    ) -> Result<(), StateError> {
        #[cfg(test)]
        reached(Checkpoint::BeforeReceipt);
        let received = timestamp(at)?;
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        let intent = find_intent(&tx, &self.store.target, uuid)?;
        let first = intent
            .first_possible_send_at
            .ok_or(StateError::InvalidTransition)?;
        if at < first {
            return Err(StateError::InvalidTimestamp);
        }
        if intent.remote_success_at.is_some() {
            return Ok(());
        }
        if !matches!(
            intent.state,
            IntentState::MayHaveSent | IntentState::Unknown | IntentState::NeedsReview
        ) {
            return Err(StateError::InvalidTransition);
        }
        tx.execute(
            "UPDATE completion_intents SET state='remote_succeeded', remote_success_at=?2 WHERE uuid=?1",
            params![uuid, received],
        ).map_err(sql_error)?;
        #[cfg(test)]
        let probe = before_commit(
            &tx,
            CommitBoundary::RemoteSucceeded,
            IntentTable::Completion,
            uuid,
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

    /// Atomically record agreement and resolve a possibly sent operation.
    /// An unknown result can resolve by observation without a success response.
    pub fn confirm_completion_readback(
        &self,
        uuid: &str,
        readback: CompletionReadback<'_>,
    ) -> Result<(), StateError> {
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        let intent = find_intent(&tx, &self.store.target, uuid)?;
        if !matches!(
            intent.state,
            IntentState::MayHaveSent
                | IntentState::Unknown
                | IntentState::RemoteSucceeded
                | IntentState::NeedsReview
        ) {
            return Err(StateError::InvalidTransition);
        }
        let first = intent
            .first_possible_send_at
            .ok_or(StateError::InvalidTransition)?;
        let binding = intent_binding(&tx, &intent, &readback)?;
        let evidence = readback.evidence(&self.store.target, &binding, None)?;
        if evidence.earliest() <= intent.remote_success_at.unwrap_or(first) {
            return Err(StateError::InvalidTimestamp);
        }
        if evidence.pair != COMPLETE_PAIR
            || evidence.notion_option_id != intent.readback_option()
            || (matches!(intent.operation, CompletionOperation::ToNotion { .. })
                && evidence.todoist_completed_at != intent.before.todoist_completed_at)
        {
            return Err(StateError::ReadbackMismatch);
        }
        after_baseline(&tx, &binding.page_id, &evidence)?;
        save_baseline(&tx, &binding, &evidence)?;
        tx.execute(
            "UPDATE completion_intents SET state='confirmed', confirmed_at=?2 WHERE uuid=?1",
            params![uuid, timestamp(evidence.latest())?],
        )
        .map_err(sql_error)?;
        #[cfg(test)]
        let probe = before_commit(
            &tx,
            CommitBoundary::Confirmed,
            IntentTable::Completion,
            uuid,
        );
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

impl CompletionReadback<'_> {
    fn evidence(
        self,
        target: &SyncTarget,
        binding: &BindingRecord,
        destination: Option<CompletionSide>,
    ) -> Result<CompletionObservationRecord, StateError> {
        if &normalized_target(self.target)? != target {
            return Err(StateError::ScopeMismatch);
        }
        let NotionCurrent::Status {
            state: notion,
            option_id,
        } = self.notion.current
        else {
            return Err(StateError::ReadbackMismatch);
        };
        let current = TodoistObservation::from_task_detail(
            target,
            self.todoist_task_id,
            self.todoist_detail,
            self.todoist_active_entry,
            self.children,
            self.section_verified,
        )
        .current;
        let todoist = match current {
            TodoistCurrent::Active { .. } => Incomplete,
            TodoistCurrent::VerifiedComplete(_) => Complete,
            _ => return Err(StateError::ReadbackMismatch),
        };
        let (task, children, section_verified) =
            current.task_context().ok_or(StateError::ReadbackMismatch)?;
        if destination
            .is_some_and(|side| structure_hold(task, children, section_verified, side).is_some())
        {
            return Err(StateError::ReadbackMismatch);
        }
        let evidence = CompletionObservationRecord {
            pair: CompletionPair { notion, todoist },
            notion_option_id: option_id.into(),
            notion_observed_at: self.notion_observed_at,
            todoist_detail_observed_at: self.todoist_detail_observed_at,
            todoist_active_observed_at: self.todoist_active_observed_at,
            todoist_completed_at: task.completed_at,
        };
        evidence.validate()?;
        if evidence.earliest() < binding.confirmed_at.unwrap_or(binding.linked_at) {
            return Err(StateError::InvalidTimestamp);
        }
        Ok(evidence)
    }
}

fn valid_option_or_property_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(|ch| ch.is_whitespace() || ch.is_control())
}

fn matching_binding(
    conn: &Connection,
    page_id: &str,
    task_id: &str,
) -> Result<BindingRecord, StateError> {
    find_binding(conn, &page_id_normalized(page_id)?)?
        .filter(|binding| binding.task_id == task_id)
        .ok_or(StateError::OwnershipConflict)
}

fn intent_binding(
    conn: &Connection,
    intent: &CompletionIntent,
    readback: &CompletionReadback<'_>,
) -> Result<BindingRecord, StateError> {
    let binding = matching_binding(conn, readback.notion.page_id, readback.todoist_task_id)?;
    if binding.page_id != intent.page_id || binding.task_id != intent.task_id {
        return Err(StateError::OwnershipConflict);
    }
    Ok(binding)
}

fn after_baseline(
    conn: &Connection,
    page_id: &str,
    evidence: &CompletionObservationRecord,
) -> Result<(), StateError> {
    if find_baseline(conn, page_id)?
        .is_some_and(|baseline| evidence.earliest() <= baseline.confirmed_at())
    {
        return Err(StateError::InvalidTimestamp);
    }
    Ok(())
}

fn incomplete_baseline(conn: &Connection, page_id: &str) -> Result<AgreedCompletion, StateError> {
    find_baseline(conn, page_id)?
        .filter(|baseline| baseline.evidence.pair.notion == Incomplete)
        .ok_or(StateError::ReadbackMismatch)
}

fn save_baseline(
    conn: &Connection,
    binding: &BindingRecord,
    evidence: &CompletionObservationRecord,
) -> Result<(), StateError> {
    conn.execute(
        "INSERT INTO completion_baselines (page_id, task_id, evidence_json) VALUES (?1, ?2, ?3)
         ON CONFLICT(page_id) DO UPDATE SET evidence_json=excluded.evidence_json",
        params![binding.page_id, binding.task_id, encode(evidence)?],
    )
    .map_err(sql_error)?;
    Ok(())
}

const BASELINE_SELECT: &str = "SELECT page_id, task_id, evidence_json FROM completion_baselines";
const COMPLETION_INTENT_SELECT: &str = "SELECT uuid, page_id, task_id, operation_json, approval_json,
    before_json, state, prepared_at, first_possible_send_at, remote_success_at, rejected_at, confirmed_at
    FROM completion_intents";

fn find_baseline(conn: &Connection, page_id: &str) -> Result<Option<AgreedCompletion>, StateError> {
    conn.query_row(
        &format!("{BASELINE_SELECT} WHERE page_id=?1"),
        [page_id],
        baseline_row,
    )
    .optional()
    .map_err(sql_error)
}

fn baseline_row(row: &Row<'_>) -> rusqlite::Result<AgreedCompletion> {
    let evidence: CompletionObservationRecord = decode(row.get(2)?)?;
    evidence.validate().map_err(conversion_error)?;
    if evidence.pair.notion != evidence.pair.todoist {
        return Err(conversion_error(StateError::InvalidDatabase));
    }
    Ok(AgreedCompletion {
        page_id: row.get(0)?,
        task_id: row.get(1)?,
        evidence,
    })
}

pub(super) fn find_intent(
    conn: &Connection,
    target: &SyncTarget,
    uuid: &str,
) -> Result<CompletionIntent, StateError> {
    conn.query_row(
        &format!("{COMPLETION_INTENT_SELECT} WHERE uuid=?1"),
        [uuid],
        |row| intent_row(row, target),
    )
    .optional()
    .map_err(sql_error)?
    .ok_or(StateError::IntentNotFound)
}

fn intent_row(row: &Row<'_>, target: &SyncTarget) -> rusqlite::Result<CompletionIntent> {
    let optional_time = |index| {
        row.get::<_, Option<String>>(index)?
            .map(read_time)
            .transpose()
    };
    let intent = CompletionIntent {
        target: target.clone(),
        uuid: row.get(0)?,
        page_id: row.get(1)?,
        task_id: row.get(2)?,
        operation: decode(row.get(3)?)?,
        approval: decode(row.get(4)?)?,
        before: decode(row.get(5)?)?,
        state: IntentState::parse(&row.get::<_, String>(6)?).map_err(conversion_error)?,
        prepared_at: read_time(row.get(7)?)?,
        first_possible_send_at: optional_time(8)?,
        remote_success_at: optional_time(9)?,
        rejected_at: optional_time(10)?,
        confirmed_at: optional_time(11)?,
    };
    intent.before.validate().map_err(conversion_error)?;
    intent
        .operation
        .validate(&intent.before)
        .map_err(conversion_error)?;
    intent.approval.validate().map_err(conversion_error)?;
    let first = intent.first_possible_send_at;
    if !valid_uuid(&intent.uuid)
        || page_id_normalized(&intent.page_id).ok().as_deref() != Some(&intent.page_id)
        || !valid_todoist_id(&intent.task_id)
        || intent.before.pair != intent.operation.expected_before()
        || intent.prepared_at < intent.before.latest()
        || first.is_some_and(|first| first < intent.prepared_at)
        || intent
            .remote_success_at
            .is_some_and(|at| first.is_none_or(|first| at < first))
        || intent
            .rejected_at
            .is_some_and(|at| first.is_none_or(|first| at < first))
        || intent.confirmed_at.is_some_and(|at| {
            intent
                .remote_success_at
                .or(first)
                .is_none_or(|min| at <= min)
        })
    {
        return Err(conversion_error(StateError::InvalidDatabase));
    }
    Ok(intent)
}

pub(super) fn validate_schema(conn: &Connection) -> Result<(), StateError> {
    let objects: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE
             (type='table' AND name IN ('completion_baselines', 'completion_intents'))
          OR (type='index' AND name IN ('binding_page_task', 'one_pending_completion_intent_per_page'))
          OR (type='view' AND name='pending_operations')
          OR (type='trigger' AND name IN ('immutable_completion_intent', 'retain_completion_intent',
                'metadata_intent_insert_guard', 'metadata_intent_state_guard',
                'completion_intent_insert_guard', 'completion_intent_state_guard'))",
        [], |row| row.get(0),
    ).map_err(sql_error)?;
    if objects != 11 {
        return Err(StateError::InvalidDatabase);
    }
    for query in [
        format!("{BASELINE_SELECT} LIMIT 0"),
        format!("{COMPLETION_INTENT_SELECT} LIMIT 0"),
        "SELECT page_id FROM pending_operations LIMIT 0".into(),
    ] {
        conn.prepare(&query)
            .map_err(|_| StateError::InvalidDatabase)?;
    }
    let violations = conn
        .query_row("PRAGMA foreign_key_check", [], |_| Ok(()))
        .optional()
        .map_err(sql_error)?;
    if violations.is_some() {
        return Err(StateError::InvalidDatabase);
    }
    Ok(())
}
