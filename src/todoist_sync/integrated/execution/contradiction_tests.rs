//! Phase 3E-5E-1: contradictory observations on the integrated execution path.
//!
//! The scripted Todoist server rejects an unexpected extra request, so each
//! exact script also records that no capture reads a contradicting task again.

use super::*;

use crate::todoist_sync::completion::Hold;
use crate::todoist_sync::integrated::IntegratedHold;
use crate::todoist_sync::integrated::execution::DetailConflict;

#[derive(Clone, Copy, Debug)]
enum Contradiction {
    /// Listed as active, but the individual read says completed.
    ListedButCompleted,
    /// Listed as active, but the individual read has another parent.
    ListedWithOtherParent,
    /// Listed as active, but the individual read is not found.
    ListedButNotFound,
    /// Absent from the complete list, but the individual read says active.
    UnlistedButActive,
}

const ALL: [Contradiction; 4] = [
    Contradiction::ListedButCompleted,
    Contradiction::ListedWithOtherParent,
    Contradiction::ListedButNotFound,
    Contradiction::UnlistedButActive,
];

impl Contradiction {
    /// A Notion completion makes a listed task an individual-read candidate.
    /// An unlisted task is read individually in either state.
    fn notion_done(self) -> bool {
        !matches!(self, Self::UnlistedButActive)
    }
}

fn scenario() -> Scenario {
    let case = Scenario::new();
    case.seed_binding(TITLE, None, None);
    open_baseline(&case);
    case
}

/// One capture whose individual read disagrees with its own active list.
fn contradicting_capture(script: &mut Fixture<'_>, rows: &[Value], kind: Contradiction) {
    let open = script.case.remote.lock().unwrap().tasks[TASK].clone();
    let mut completed = open.clone();
    completed["checked"] = json!(true);
    completed["completed_at"] = json!("2026-11-28T02:05:00Z");
    if matches!(kind, Contradiction::UnlistedButActive) {
        // The list is built from the remote state when the request arrives.
        let hidden = completed.clone();
        script.capture(rows, &[]);
        let list = script.todoist.exchanges.pop().unwrap();
        let remote = script.case.remote.clone();
        script
            .todoist
            .exchanges
            .push(Box::new(move |request, stream| {
                remote.lock().unwrap().tasks.insert(TASK.into(), hidden);
                list(request, stream);
                remote.lock().unwrap().tasks.insert(TASK.into(), open);
            }));
        script.todoist.readback(TASK_PATH);
        return;
    }
    script.capture(rows, &[]);
    let detail = match kind {
        Contradiction::ListedButCompleted => todoist_mock::reply("GET", TASK_PATH, completed),
        Contradiction::ListedWithOtherParent => {
            let mut moved = open;
            moved["parent_id"] = json!("OtherParent");
            todoist_mock::reply("GET", TASK_PATH, moved)
        }
        Contradiction::ListedButNotFound => {
            todoist_mock::respond("GET", TASK_PATH, 404, "", "{}".into(), |_| {})
        }
        Contradiction::UnlistedButActive => unreachable!("handled above"),
    };
    script.todoist.exchanges.push(detail);
}

fn database(case: &Scenario) -> Vec<u8> {
    fs::read(case.directory.path().join(DATABASE_NAME)).unwrap()
}

#[test]
fn a_contradicting_detail_is_held_without_a_second_read_write_or_state_change() {
    for kind in ALL {
        let case = scenario();
        let before = database(&case);
        let rows = [row(PAGE_A, TITLE, kind.notion_done())];
        let mut script = Fixture::new(&case);
        // One preview capture and one apply capture: 4 + 4 Todoist requests.
        contradicting_capture(&mut script, &rows, kind);
        contradicting_capture(&mut script, &rows, kind);
        script.run((8, 8), |input| {
            let preview = preview_integrated(input).unwrap();
            let [entry] = preview.plan.entries.as_slice() else {
                panic!("{kind:?}: expected one entry");
            };
            assert_eq!(
                entry.action,
                IntegratedAction::Held(IntegratedHold::Completion(Hold::TodoistObservation)),
                "{kind:?}"
            );
            assert_eq!(
                entry.todoist.as_ref().unwrap().current,
                crate::todoist_sync::completion::Observation::Conflict,
                "{kind:?}"
            );
            assert_eq!(preview.phase, IntegratedPhase::Unchanged, "{kind:?}");
            assert!(preview.required_scopes.is_empty(), "{kind:?}");
            let report = apply_integrated(input, &approve(&preview));
            assert_eq!(report.block, None, "{kind:?}");
            assert_eq!(report.operations[0].status, IntegratedStatus::Held);
        });
        assert!(case.remote.lock().unwrap().commands.is_empty(), "{kind:?}");
        assert_eq!(database(&case), before, "{kind:?}");
    }
}

#[test]
fn a_contradiction_before_the_first_send_stops_the_approved_completion() {
    // The preview and the apply capture agree. The recapture before the write
    // contradicts itself, so the approved completion must not be prepared.
    let case = scenario();
    let before = database(&case);
    let rows = [row(PAGE_A, TITLE, true)];
    let mut script = Fixture::new(&case);
    script.capture(&rows, &[TASK_PATH]);
    script.capture(&rows, &[TASK_PATH]);
    contradicting_capture(&mut script, &rows, Contradiction::ListedButCompleted);
    script.run((12, 12), |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(
            preview.required_scopes,
            BTreeSet::from([ApprovalScope::CompleteTodoist])
        );
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));
        assert!(report.repreview_required);
        assert_eq!(report.operations[0].status, IntegratedStatus::NotExecuted);
    });
    assert!(case.remote.lock().unwrap().commands.is_empty());
    assert_eq!(database(&case), before);
    assert_eq!(case.read().summary().unwrap().pending(), 0);
}

#[test]
fn a_later_preview_observes_again_and_releases_a_transient_contradiction() {
    let case = scenario();
    let rows = [row(PAGE_A, TITLE, true)];
    let mut script = Fixture::new(&case);
    contradicting_capture(&mut script, &rows, Contradiction::ListedButCompleted);
    script.capture(&rows, &[TASK_PATH]);
    script.run((8, 8), |input| {
        let held = preview_integrated(input).unwrap();
        assert_eq!(held.phase, IntegratedPhase::Unchanged);
        let released = preview_integrated(input).unwrap();
        assert_eq!(released.phase, IntegratedPhase::NewWrites);
        assert_ne!(held.hash, released.hash);
    });
    assert!(case.remote.lock().unwrap().commands.is_empty());
}

#[test]
fn a_rate_limited_detail_read_is_retried_as_transport_only_and_ends_the_capture() {
    // The only bounded re-read inside a capture is the transport retry: three
    // attempts for 429 with `Retry-After: 0`. A limit that remains makes no plan.
    let case = scenario();
    let before = database(&case);
    let rows = [row(PAGE_A, TITLE, true)];
    let mut script = Fixture::new(&case);
    script.capture(&rows, &[]);
    for _ in 0..3 {
        script.todoist.exchanges.push(todoist_mock::respond(
            "GET",
            TASK_PATH,
            429,
            "Retry-After: 0\r\n",
            "{}".into(),
            |_| {},
        ));
    }
    script.run((4, 6), |input| {
        assert_eq!(
            preview_integrated(input).err(),
            Some(IntegratedBlock::Metadata(
                crate::todoist_sync::apply::RunBlock::Todoist(
                    crate::todoist::TodoistError::RateLimited
                )
            ))
        );
    });
    assert!(case.remote.lock().unwrap().commands.is_empty());
    assert_eq!(database(&case), before);
}

// --- Phase 5E-5D: the cause of a contradiction is shown, nothing else changes --

fn expected_kind(kind: Contradiction) -> crate::todoist_sync::completion::DetailConflictKind {
    use crate::todoist_sync::completion::DetailConflictKind::*;
    match kind {
        Contradiction::ListedButCompleted => ListedButCompleted,
        Contradiction::ListedWithOtherParent => ListedAttributesDiffer,
        Contradiction::ListedButNotFound => ListedButNotFound,
        Contradiction::UnlistedButActive => UnlistedButActive,
    }
}

#[test]
fn each_contradiction_names_its_task_and_kind_in_the_preview_and_the_apply_report() {
    for kind in ALL {
        let case = scenario();
        let before = database(&case);
        let rows = [row(PAGE_A, TITLE, kind.notion_done())];
        let mut script = Fixture::new(&case);
        // The same exact script as the safety test: 4 + 4 Todoist requests.
        contradicting_capture(&mut script, &rows, kind);
        contradicting_capture(&mut script, &rows, kind);
        script.run((8, 8), |input| {
            let expected = vec![DetailConflict {
                task_id: TASK.into(),
                kind: expected_kind(kind),
            }];
            let preview = preview_integrated(input).unwrap();
            assert_eq!(preview.detail_conflicts, expected, "{kind:?}");
            // The decision is the one the safety test pins.
            assert_eq!(
                preview.plan.entries[0].action,
                IntegratedAction::Held(IntegratedHold::Completion(Hold::TodoistObservation)),
                "{kind:?}"
            );
            let report = apply_integrated(input, &approve(&preview));
            assert_eq!(report.block, None, "{kind:?}");
            assert_eq!(report.detail_conflicts, expected, "{kind:?}");
        });
        assert!(case.remote.lock().unwrap().commands.is_empty(), "{kind:?}");
        assert_eq!(database(&case), before, "{kind:?}");
    }
}

#[test]
fn a_contradiction_found_by_a_recapture_during_apply_is_reported_as_the_cause() {
    // The same script as the stopped-completion safety test.
    let case = scenario();
    let before = database(&case);
    let rows = [row(PAGE_A, TITLE, true)];
    let mut script = Fixture::new(&case);
    script.capture(&rows, &[TASK_PATH]);
    script.capture(&rows, &[TASK_PATH]);
    contradicting_capture(&mut script, &rows, Contradiction::ListedButCompleted);
    script.run((12, 12), |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(preview.detail_conflicts, []);
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));
        assert_eq!(
            report.detail_conflicts,
            [DetailConflict {
                task_id: TASK.into(),
                kind: crate::todoist_sync::completion::DetailConflictKind::ListedButCompleted,
            }]
        );
    });
    assert!(case.remote.lock().unwrap().commands.is_empty());
    assert_eq!(database(&case), before);
}

#[test]
fn without_a_contradiction_nothing_is_reported_and_a_released_one_disappears() {
    let case = scenario();
    let rows = [row(PAGE_A, TITLE, true)];
    let mut script = Fixture::new(&case);
    contradicting_capture(&mut script, &rows, Contradiction::ListedButCompleted);
    script.capture(&rows, &[TASK_PATH]);
    script.run((8, 8), |input| {
        let held = preview_integrated(input).unwrap();
        assert_eq!(held.detail_conflicts.len(), 1);
        assert_eq!(held.phase, IntegratedPhase::Unchanged);
        let released = preview_integrated(input).unwrap();
        assert_eq!(released.detail_conflicts, []);
        assert_eq!(released.phase, IntegratedPhase::NewWrites);
    });
}

#[test]
fn conflicts_are_ordered_by_task_then_kind_and_never_repeat() {
    use crate::todoist_sync::completion::DetailConflictKind::*;
    let conflict = |task: &str, kind| DetailConflict {
        task_id: task.into(),
        kind,
    };
    let mut conflicts = BTreeSet::new();
    for (task, kind) in [
        ("Task9", ListedButNotFound),
        ("Task1", UnlistedButActive),
        ("Task1", ListedButCompleted),
        ("Task9", ListedButNotFound),
        ("Task1", UnlistedButActive),
    ] {
        conflicts.insert(conflict(task, kind));
    }
    assert_eq!(
        conflicts.into_iter().collect::<Vec<_>>(),
        [
            conflict("Task1", ListedButCompleted),
            conflict("Task1", UnlistedButActive),
            conflict("Task9", ListedButNotFound),
        ]
    );
}

#[test]
fn the_diagnostic_serializes_ids_and_kinds_only() {
    let value = serde_json::to_value(DetailConflict {
        task_id: TASK.into(),
        kind: crate::todoist_sync::completion::DetailConflictKind::ListedButNotFound,
    })
    .unwrap();
    assert_eq!(value, json!({"task_id":TASK,"kind":"listed_but_not_found"}));
}

/// Two bound tasks that Notion shows as done, so that both are individual-read
/// candidates. `TaskA` always contradicts the list; `TaskB` either also does
/// (not found) or reads cleanly.
fn two_task_capture(script: &mut Fixture<'_>, rows: &[Value], second_contradicts: bool) {
    let open = script.case.remote.lock().unwrap().tasks[TASK].clone();
    let mut completed = open;
    completed["checked"] = json!(true);
    completed["completed_at"] = json!("2026-11-28T02:05:00Z");
    script.capture(rows, &[]);
    script
        .todoist
        .exchanges
        .push(todoist_mock::reply("GET", TASK_PATH, completed));
    if second_contradicts {
        script.todoist.exchanges.push(todoist_mock::respond(
            "GET",
            SECOND_TASK_PATH,
            404,
            "",
            "{}".into(),
            |_| {},
        ));
    } else {
        script.todoist.readback(SECOND_TASK_PATH);
    }
}

#[test]
fn several_contradictions_in_one_capture_are_ordered_and_hold_every_completion() {
    use crate::todoist_sync::completion::DetailConflictKind::*;
    for (second_contradicts, expected) in [
        (
            true,
            vec![("TaskA", ListedButCompleted), ("TaskB", ListedButNotFound)],
        ),
        // An unrelated, clean completion candidate is still held, and only the
        // contradicting task is named.
        (false, vec![("TaskA", ListedButCompleted)]),
    ] {
        let case = super::external_change_tests::bound_pair();
        let before = database(&case);
        let commands = case.remote.lock().unwrap().commands.len();
        let rows = [row(PAGE_A, TITLE, true), row(MANUAL, "別の課題", true)];
        let mut script = Fixture::new(&case);
        // A preview capture and an apply capture, scripted exactly: any
        // further request would be refused by the scripted servers.
        two_task_capture(&mut script, &rows, second_contradicts);
        two_task_capture(&mut script, &rows, second_contradicts);
        let counts = (script.notion.len(), script.todoist.exchanges.len());
        script.run(counts, |input| {
            let expected: Vec<_> = expected
                .iter()
                .map(|(task, kind)| DetailConflict {
                    task_id: (*task).into(),
                    kind: *kind,
                })
                .collect();
            let preview = preview_integrated(input).unwrap();
            assert_eq!(preview.detail_conflicts, expected);
            assert_eq!(preview.phase, IntegratedPhase::Unchanged);
            for entry in &preview.plan.entries {
                // The contradicting task is held for its observation; a clean
                // one only because its children became unknown capture-wide.
                let named = preview
                    .detail_conflicts
                    .iter()
                    .any(|row| Some(&row.task_id) == entry.task_id.as_ref());
                let reason = if named {
                    Hold::TodoistObservation
                } else {
                    Hold::UnverifiedStructure
                };
                assert_eq!(
                    entry.action,
                    IntegratedAction::Held(IntegratedHold::Completion(reason)),
                    "{:?}",
                    entry.task_id
                );
            }
            let report = apply_integrated(input, &approve(&preview));
            assert_eq!(report.block, None);
            assert_eq!(report.detail_conflicts, expected);
            // No title, description, token or body is part of the diagnostic.
            let text = serde_json::to_string(&report.detail_conflicts).unwrap();
            assert!(!text.contains(TITLE) && !text.contains("別の課題"));
        });
        assert_eq!(case.remote.lock().unwrap().commands.len(), commands);
        assert_eq!(database(&case), before);
    }
}
