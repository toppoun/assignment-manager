//! `may_complete` must cover every case in which `compare` returns a completion,
//! over everything the planner could still learn from an individual GET.

use serde_json::{Value, json};

use super::*;
use crate::todoist::tests as fixture;
use crate::todoist_sync::completion::{EvidenceKind, OutOfScope, Unknown};

fn notion_observations() -> Vec<Observation> {
    let confirmed = |state| Observation::Confirmed {
        state,
        evidence: EvidenceKind::NotionStatus {
            option_id: "option".into(),
        },
    };
    vec![
        confirmed(CompletionState::Complete),
        confirmed(CompletionState::Incomplete),
        Observation::Conflict,
        Observation::Unknown(Unknown::Missing),
        Observation::Unknown(Unknown::Unclassified),
        Observation::OutOfScope(OutOfScope::Moved),
        Observation::ReadFailed(ReadFailure::Failed),
    ]
}

fn row(checked: bool, deleted: bool, completed: bool) -> Task {
    let mut row = fixture::task("Listed", Value::Null);
    row["checked"] = json!(checked);
    row["is_deleted"] = json!(deleted);
    if completed {
        row["completed_at"] = json!("2026-11-28T02:00:00Z");
    }
    serde_json::from_value(row).unwrap()
}

/// Every Todoist observation that can follow from one listed row. A verified
/// completion exists only for a task that is absent from the active list
/// (`reconcile_task`), and an active one only for a listed or just read task.
fn todoist_observations(listed: Option<&Task>) -> Vec<Observation> {
    let confirmed = |state, evidence| Observation::Confirmed { state, evidence };
    let mut observations = vec![
        Observation::Conflict,
        Observation::Unknown(Unknown::Missing),
        Observation::Unknown(Unknown::NotFound),
        Observation::Unknown(Unknown::Unclassified),
        Observation::HistoryOnly(Unknown::NotFound),
        Observation::OutOfScope(OutOfScope::Moved),
        Observation::OutOfScope(OutOfScope::Deleted),
        Observation::ReadFailed(ReadFailure::Failed),
        Observation::ReadFailed(ReadFailure::Incomplete),
        Observation::Dormant,
    ];
    if listed.is_some() {
        observations.push(confirmed(
            CompletionState::Incomplete,
            EvidenceKind::TodoistActive,
        ));
    } else {
        observations.push(confirmed(
            CompletionState::Complete,
            EvidenceKind::TodoistVerifiedComplete,
        ));
    }
    observations
}

#[test]
fn may_complete_covers_every_completion_that_compare_can_return() {
    let rows: Vec<Option<Task>> = std::iter::once(None)
        .chain((0..8).map(|bits| Some(row(bits & 1 != 0, bits & 2 != 0, bits & 4 != 0))))
        .collect();
    let baselines = [
        Baseline::Missing,
        Baseline::Agreed(CompletionState::Complete),
        Baseline::Agreed(CompletionState::Incomplete),
    ];
    let (mut completions, mut skipped_safely) = (0, 0);
    for listed in &rows {
        for baseline in baselines {
            for notion in notion_observations() {
                for to_todoist in [false, true] {
                    for to_notion in [false, true] {
                        let possible =
                            may_complete(baseline, &notion, listed.as_ref(), to_todoist, to_notion);
                        for todoist in todoist_observations(listed.as_ref()) {
                            // A disabled direction cannot send, so only an
                            // enabled one must be covered.
                            let sendable = match compare(baseline, &notion, &todoist) {
                                CompletionAction::CompleteTodoist(_) => to_todoist,
                                CompletionAction::CompleteNotion(_) => to_notion,
                                _ => false,
                            };
                            completions += usize::from(sendable);
                            assert!(
                                !sendable || possible,
                                "{baseline:?} {notion:?} {todoist:?} {to_todoist} {to_notion}"
                            );
                        }
                        skipped_safely += usize::from(!possible);
                        if !to_todoist && !to_notion {
                            assert!(!possible);
                        }
                        if baseline != Baseline::Agreed(CompletionState::Incomplete) {
                            assert!(!possible);
                        }
                    }
                }
            }
        }
    }
    assert!(completions > 0 && skipped_safely > 0);
}

#[test]
fn an_open_listed_task_is_a_candidate_only_for_a_notion_completion() {
    let open = row(false, false, false);
    let notion = |state| Observation::Confirmed {
        state,
        evidence: EvidenceKind::NotionStatus {
            option_id: "option".into(),
        },
    };
    let baseline = Baseline::Agreed(CompletionState::Incomplete);
    // No individual GET is made for this row, so it cannot turn out completed.
    assert!(!may_complete(
        baseline,
        &notion(CompletionState::Incomplete),
        Some(&open),
        true,
        true
    ));
    assert!(may_complete(
        baseline,
        &notion(CompletionState::Complete),
        Some(&open),
        true,
        false
    ));
    for marked in [
        None,
        Some(row(true, false, false)),
        Some(row(false, true, false)),
        Some(row(false, false, true)),
    ] {
        assert!(may_complete(
            baseline,
            &notion(CompletionState::Incomplete),
            marked.as_ref(),
            false,
            true
        ));
    }
}
