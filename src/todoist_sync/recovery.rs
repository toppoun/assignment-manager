use chrono::{DateTime, Utc};

use crate::{
    domain::Deadline,
    todoist::{DueDate, TaskDue},
};

use super::{
    MappingSettings, PlanAction, SyncState,
    apply::{ChangeKind, Observation, RecoveryHold},
    plan::recovery_action,
    state::{IntentOperation, IntentRecord, IntentState, ReplayEligibility},
};

pub(super) fn recheck(
    intent: &IntentRecord,
    observation: &Observation,
    state: &SyncState,
    settings: &MappingSettings,
    now: DateTime<Utc>,
) -> Result<ChangeKind, RecoveryHold> {
    let replay = match intent.replay_eligibility(now) {
        Ok(ReplayEligibility::NotYetSent) if now >= intent.prepared_at() => false,
        Ok(ReplayEligibility::RecheckRequired) => true,
        Ok(ReplayEligibility::RetentionWindowClosed) => return Err(RecoveryHold::ReplayExpired),
        Ok(ReplayEligibility::StateDisallowsReplay) => return Err(RecoveryHold::ManualReview),
        _ => return Err(RecoveryHold::InvalidClock),
    };
    if intent.target() != &state.target || !state.pending_page_ids.contains(intent.page_id()) {
        return Err(RecoveryHold::CurrentPlanDiffers);
    }
    let page = observation
        .notion
        .assignments
        .iter()
        .find(|page| page.page_id == intent.page_id())
        .ok_or(RecoveryHold::NotionPageNotObserved)?;
    let binding = state
        .bindings
        .iter()
        .find(|binding| binding.page_id == page.page_id);
    match intent.operation() {
        IntentOperation::Create { fields, .. } if binding.is_none() => {
            if matches!(recovery_action(page, None, settings), PlanAction::Create(current) if *fields == current)
            {
                Ok(ChangeKind::Create)
            } else {
                Err(RecoveryHold::CurrentPlanDiffers)
            }
        }
        IntentOperation::Update { task_id, changes } => {
            let binding = binding
                .filter(|binding| binding.task_id == *task_id)
                .ok_or(RecoveryHold::CurrentPlanDiffers)?;
            let task = observation
                .tasks
                .iter()
                .find(|task| task.id == *task_id)
                .ok_or(RecoveryHold::TaskNotObserved)?;
            let has_subtasks = observation
                .tasks
                .iter()
                .any(|child| child.parent_id.as_deref() == Some(task_id));
            let before;
            let expected_task = if intent.matches_update_before(task) {
                task
            } else if replay && intent.matches_update_after(task) {
                // An independently edited task can have the same final fields. Never
                // acquire ownership of a label or description from that observation.
                if changes.labels.is_some() || changes.description.is_some() {
                    return Err(RecoveryHold::AfterObservedWithoutReceipt);
                }
                before = {
                    let mut task = task.clone();
                    if let Some(change) = &changes.content {
                        task.content.clone_from(&change.before);
                    }
                    if let Some(change) = &changes.priority {
                        task.priority = change.before;
                    }
                    if let Some(change) = &changes.due {
                        task.due = change.before.as_ref().map(|deadline| TaskDue {
                            date: match deadline {
                                Deadline::DateOnly(date) => DueDate::DateOnly(*date),
                                Deadline::DateTime(instant) => {
                                    DueDate::Fixed(instant.fixed_offset())
                                }
                            },
                            timezone: None,
                            is_recurring: false,
                        });
                    }
                    task
                };
                &before
            } else {
                return Err(RecoveryHold::TaskExpectationsDiffer);
            };
            if matches!(
                recovery_action(page, Some((binding, expected_task, has_subtasks)), settings),
                PlanAction::Update(current) if *changes == current,
            ) {
                Ok(ChangeKind::Update)
            } else {
                Err(RecoveryHold::CurrentPlanDiffers)
            }
        }
        IntentOperation::Create { .. } => Err(RecoveryHold::CurrentPlanDiffers),
    }
}

pub(super) fn may_have_sent(intent: &IntentRecord) -> bool {
    matches!(
        intent.state(),
        IntentState::MayHaveSent | IntentState::Unknown
    )
}
