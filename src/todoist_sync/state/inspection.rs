use super::{
    CompletionOperation, IntentOperation, IntentState, ReplayEligibility, StateError, StateStore,
    completion, find_binding,
    intent::{self, REPLAY_WINDOW, replay_eligibility},
    sql_error,
};
use crate::{todoist::valid_uuid, todoist_sync::SyncTarget};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::path::Path;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectedOperation {
    MetadataCreate,
    MetadataUpdate,
    CompleteTodoist,
    CompleteNotion,
}

/// Local evidence only. Intentionally omits command payloads and remote observations.
#[derive(Serialize)]
pub struct IntentInspection {
    pub uuid: String,
    pub operation: InspectedOperation,
    pub state: IntentState,
    pub notion_page_id: String,
    pub todoist_task_id: Option<String>,
    pub first_possible_send_at: Option<DateTime<Utc>>,
    pub remote_success_at: Option<DateTime<Utc>>,
    pub replay_deadline: Option<DateTime<Utc>>,
    pub replay_eligibility: Option<ReplayEligibility>,
    pub saved_completion_approval_version: Option<u32>,
    pub binding_matches: Option<bool>,
    pub unresolved: bool,
}

impl StateStore {
    pub fn inspect_intent(
        directory: &Path,
        target: &SyncTarget,
        uuid: &str,
        now: DateTime<Utc>,
    ) -> Result<IntentInspection, StateError> {
        if !valid_uuid(uuid) {
            return Err(StateError::InvalidInput);
        }
        let store = Self::open_read_only(directory, target)?;
        let tx = store.conn.unchecked_transaction().map_err(sql_error)?;
        let (operation, state, page, task, first, receipt, approval) =
            match intent::find_intent(&tx, store.target(), uuid) {
                Ok(record) => {
                    let (operation, task) = match record.operation() {
                        IntentOperation::Create { .. } => {
                            (InspectedOperation::MetadataCreate, record.remote_task_id())
                        }
                        IntentOperation::Update { task_id, .. } => {
                            (InspectedOperation::MetadataUpdate, Some(task_id.as_str()))
                        }
                    };
                    (
                        operation,
                        record.state(),
                        record.page_id().to_owned(),
                        task.map(str::to_owned),
                        record.first_possible_send_at(),
                        record.remote_success_at(),
                        None,
                    )
                }
                Err(StateError::IntentNotFound) => {
                    let record = completion::find_intent(&tx, store.target(), uuid)?;
                    let operation = match record.operation() {
                        CompletionOperation::ToTodoist => InspectedOperation::CompleteTodoist,
                        CompletionOperation::ToNotion { .. } => InspectedOperation::CompleteNotion,
                    };
                    (
                        operation,
                        record.state(),
                        record.page_id().to_owned(),
                        Some(record.task_id().to_owned()),
                        record.first_possible_send_at(),
                        record.remote_success_at(),
                        Some(record.approval().version),
                    )
                }
                Err(error) => return Err(error),
            };
        let binding = find_binding(&tx, &page)?;
        tx.commit().map_err(sql_error)?;
        let replay = !matches!(operation, InspectedOperation::CompleteNotion);
        Ok(IntentInspection {
            uuid: uuid.to_owned(),
            operation,
            state,
            notion_page_id: page,
            binding_matches: task
                .as_deref()
                .map(|task| binding.as_ref().is_some_and(|bound| bound.task_id == task)),
            todoist_task_id: task,
            first_possible_send_at: first,
            remote_success_at: receipt,
            replay_deadline: first
                .filter(|_| replay)
                .and_then(|at| at.checked_add_signed(REPLAY_WINDOW)),
            replay_eligibility: replay
                .then(|| replay_eligibility(state, first, now))
                .transpose()?,
            saved_completion_approval_version: approval,
            unresolved: !matches!(state, IntentState::Confirmed | IntentState::Failed),
        })
    }
}
