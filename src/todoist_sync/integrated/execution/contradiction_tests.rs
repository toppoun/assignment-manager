//! Phase 3E-5E-1: contradictory observations on the integrated execution path.
//!
//! The scripted Todoist server rejects an unexpected extra request, so each
//! exact script also records that no capture reads a contradicting task again.

use super::*;

use crate::todoist_sync::completion::Hold;
use crate::todoist_sync::integrated::IntegratedHold;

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
fn a_rate_limited_detail_read_is_retried_as_transport_only_and_then_held() {
    // The only bounded re-read inside a capture is the transport retry: three
    // attempts for 429 with `Retry-After: 0`. The capture itself continues.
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
        let preview = preview_integrated(input).unwrap();
        assert_eq!(preview.phase, IntegratedPhase::Unchanged);
        assert_eq!(
            preview.plan.entries[0].action,
            IntegratedAction::Held(IntegratedHold::Completion(Hold::TodoistObservation))
        );
        assert_eq!(
            preview.plan.entries[0].todoist.as_ref().unwrap().current,
            crate::todoist_sync::completion::Observation::ReadFailed(
                crate::todoist_sync::completion::ReadFailure::Failed
            )
        );
    });
    assert!(case.remote.lock().unwrap().commands.is_empty());
    assert_eq!(database(&case), before);
}
