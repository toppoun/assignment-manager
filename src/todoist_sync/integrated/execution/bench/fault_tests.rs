//! Phase 3E-5E-3: what each fault scenario must do. Every step of every scenario
//! is also checked for safety by `Session::step`. No time limits are asserted.

use super::faults::{ALWAYS, ATTEMPTS, BASE_WRITES, Record, Session, Variant, find, run_variant};
use super::{Spec, server};

/// Completed bindings in the ordinary regression; measurements use more.
const K: usize = 6;

fn run(name: &str) -> Session {
    run_with(name, K)
}

/// Scenarios whose fault sits on the individual GET of a binding that dormancy
/// leaves unread (group A of the design, 12.2).
const DORMANT_TARGETS: [&str; 16] = [
    "get-transient-1",
    "get-held-once",
    "get-persistent-1",
    "get-persistent-10",
    "get-flapping",
    "get-apply-recheck",
    "get-mid-apply",
    "get-recovers",
    "get-mixed-404-moved",
    "todoist-429-get-ra0-once",
    "todoist-429-get-ra6",
    "todoist-429-get-none",
    "todoist-429-several-ra1",
    "read-timeout-once",
    "read-timeout-persistent",
    "contradiction-completed",
];

/// Injected failures that reached the client, or a replaced answer that changed
/// what it observed.
fn reached(session: &Session) -> usize {
    session
        .records
        .iter()
        .map(|record| record.failed_responses + record.retries + held(record, OBSERVATION))
        .sum()
}

fn run_with(name: &str, completed: usize) -> Session {
    // Dormancy would stop reading these targets, so their handling is checked
    // where every capture observes.
    let variant = if DORMANT_TARGETS.contains(&name) {
        Variant::Observed
    } else {
        Variant::Base
    };
    let session = run_variant(find(name), variant, completed);
    if variant == Variant::Observed {
        assert!(reached(&session) > 0, "{name}: the fault was not reached");
        for record in session.steps("dry-run") {
            assert_ne!(record.dormancy, Some(true), "{name}: {record:?}");
        }
    }
    assert_eq!(
        session
            .records
            .iter()
            .map(|r| r.writes_duplicate)
            .sum::<usize>(),
        session
            .records
            .iter()
            .filter(|r| r.phase_is("recovery"))
            .map(|r| r.writes_duplicate)
            .sum::<usize>(),
        "{name}: a repeat outside a recovery"
    );
    session
}

fn held(record: &Record, reason: &str) -> usize {
    record.held.get(reason).copied().unwrap_or(0)
}

const OBSERVATION: &str = "Completion/TodoistObservation";
const RATE_LIMITED: &str = "Metadata(Todoist(RateLimited))";
const STRUCTURE: &str = "Completion/UnverifiedStructure";
/// The always held candidate of the observing variant.
const PERMANENT: &str = "Completion/RecurringTask";

/// Each Capture reads the failing GETs again, `ATTEMPTS` times each.
fn assert_failing_reads_per_capture(session: &Session, failing: usize) {
    for record in &session.records {
        if record.block.is_none() || record.step == "apply" {
            assert_eq!(
                record.failed_responses,
                ATTEMPTS * failing * record.captures,
                "{}: {record:?}",
                session.name
            );
            assert_eq!(
                record.retries,
                (ATTEMPTS - 1) * failing * record.captures,
                "{}: {record:?}",
                session.name
            );
        }
    }
}

fn blocks(session: &Session) -> Vec<(usize, &str, &str)> {
    session
        .records
        .iter()
        .filter_map(|r| r.block.as_deref().map(|b| (r.cycle, r.step, b)))
        .collect()
}

// --- Individual GETs -------------------------------------------------------

#[test]
fn a_transient_get_failure_is_retried_within_the_read() {
    let session = run("get-transient-1");
    assert_eq!(session.settled, Some(1));
    assert_eq!(session.applied(), BASE_WRITES);
    assert_eq!(session.records[0].retries, 1);
    assert!(blocks(&session).is_empty());
}

#[test]
fn a_get_that_fails_only_in_the_dry_run_costs_the_whole_cycle() {
    for name in ["get-held-once", "get-apply-recheck"] {
        let session = run(name);
        let apply = &session.steps("apply")[0];
        assert!(apply.blocked_by("PlanChanged"), "{name}: {apply:?}");
        assert_eq!(apply.writes_arrived, 0);
        assert_eq!(apply.count("not_executed"), BASE_WRITES);
        assert_eq!(session.settled, Some(2), "{name}");
        assert_eq!(session.applied(), BASE_WRITES);
    }
}

#[test]
fn a_persistently_failing_get_holds_only_its_binding_and_repeats_every_capture() {
    for (name, failing) in [("get-persistent-1", 1), ("get-persistent-10", 4)] {
        let session = run_with(name, 4);
        let preview = &session.records[0];
        assert_eq!(held(preview, OBSERVATION), failing, "{name}");
        assert_eq!(held(preview, PERMANENT), 1);
        assert_eq!(preview.count("held"), failing + 1);
        // The other completion candidates are not affected by a failed read.
        assert_eq!(preview.count("complete_todoist"), 2);
        assert_eq!(preview.count("complete_notion"), 1);
        assert_eq!(session.applied(), BASE_WRITES);
        assert_eq!(session.settled, Some(1));
        assert_eq!(held(session.last("dry-run"), OBSERVATION), failing);
        assert_failing_reads_per_capture(&session, failing);
    }
}

#[test]
fn a_failure_that_moves_between_captures_stalls_every_cycle() {
    let session = run("get-flapping");
    let applies = session.steps("apply");
    for apply in &applies[..4] {
        assert!(apply.blocked_by("PlanChanged"), "{apply:?}");
        assert_eq!(apply.writes_arrived, 0);
    }
    assert_eq!(session.settled, Some(5));
    assert_eq!(session.applied(), BASE_WRITES);
}

#[test]
fn a_failure_during_the_apply_stops_after_the_writes_already_made() {
    let session = run("get-mid-apply");
    let first = &session.steps("apply")[0];
    assert!(first.blocked_by("PlanChanged"));
    assert_eq!(first.count("confirmed"), 1);
    assert_eq!(first.count("not_executed"), BASE_WRITES - 1);
    // The creation stopped before its baseline: one local_state cycle first.
    let second = &session.steps("dry-run")[1];
    assert!(second.phase_is("local_state"));
    assert_eq!(second.count("initialize_baseline"), 1);
    assert_eq!(session.settled, Some(3));
    assert_eq!(session.applied(), BASE_WRITES);
}

#[test]
fn a_failing_get_recovers_without_any_action_once_it_answers() {
    let session = run("get-recovers");
    assert_eq!(held(session.steps("dry-run")[1], OBSERVATION), 1);
    assert_eq!(session.settled, Some(2));
    // Only the permanent candidate remains held.
    let last = session.last("dry-run");
    assert_eq!((held(last, PERMANENT), last.count("held")), (1, 1));
}

#[test]
fn failures_gone_tasks_and_moved_tasks_are_held_side_by_side() {
    let session = run("get-mixed-404-moved");
    let preview = &session.records[0];
    assert_eq!(held(preview, OBSERVATION), 1 + 5 + 5);
    assert_eq!(session.applied(), BASE_WRITES);
    // Only the failing GET answers with an error; 404 is an answer.
    assert_failing_reads_per_capture(&session, 1);
}

#[test]
fn a_failing_candidate_is_held_and_the_rest_is_written() {
    let session = run("get-candidate");
    assert_eq!(held(&session.records[0], OBSERVATION), 1);
    assert_eq!(session.applied(), BASE_WRITES - 1);
    assert_eq!(session.settled, Some(1));
}

// --- Rate limits --------------------------------------------------------------

#[test]
fn todoist_rate_limits_on_individual_gets() {
    let once = run("todoist-429-get-ra0-once");
    assert_eq!(once.records[0].retries, 1);
    assert_eq!(once.settled, Some(1));

    // Retry-After above five seconds: one request, no wait. A limit that stays
    // ends every capture, so nothing is planned or written.
    // No Retry-After: three attempts, then the same.
    for (name, attempts) in [
        ("todoist-429-get-ra6", 1),
        ("todoist-429-get-none", ATTEMPTS),
    ] {
        let session = run(name);
        for record in &session.records {
            assert!(record.blocked_by(RATE_LIMITED), "{name}: {record:?}");
            assert_eq!(record.step, "dry-run", "{name}");
            assert_eq!(record.failed_responses, attempts, "{name}: {record:?}");
            assert_eq!(record.retries, attempts - 1, "{name}: {record:?}");
        }
        assert_eq!(session.applied(), 0, "{name}");
        assert_eq!(session.settled, None, "{name}");
    }
}

#[test]
fn rate_limits_on_several_gets_hold_one_and_lose_the_cycle() {
    // The first capture is abandoned after the attempts of one read; the one
    // remaining failure is retried by the next capture.
    let session = run("todoist-429-several-ra1");
    let preview = &session.records[0];
    assert!(preview.blocked_by(RATE_LIMITED), "{preview:?}");
    assert_eq!((preview.failed_responses, preview.individual_gets), (3, 3));
    assert_eq!(session.steps("dry-run")[1].retries, 1);
    assert_eq!(session.applied(), BASE_WRITES);
    assert!(session.settled.is_some());
}

#[test]
fn a_rate_limit_on_every_get_stops_after_the_attempts_of_one_read() {
    // Previously every individual target was attempted three times.
    for completed in [0, 2, 100] {
        let session = run_with("todoist-429-all-gets", completed);
        for record in &session.records[..2] {
            assert!(record.blocked_by(RATE_LIMITED), "{record:?}");
            assert_eq!(record.individual_gets, ATTEMPTS, "{record:?}");
            assert_eq!(record.failed_responses, ATTEMPTS);
            // Account, project and list, then the one abandoned read.
            assert_eq!(record.todoist_requests, 3 + ATTEMPTS, "{record:?}");
            assert_eq!((record.writes_arrived, record.commits), (0, 0));
            assert_eq!(record.unresolved, 0);
        }
        assert_eq!(session.applied(), BASE_WRITES, "after the limit");
        assert_eq!(session.last("dry-run").unresolved, 0);
    }
}

#[test]
fn a_rate_limited_task_list_fails_the_whole_capture() {
    let once = run("todoist-429-list-once");
    assert_eq!(once.records[0].retries, 1);
    assert_eq!(once.settled, Some(1));

    let long = run("todoist-429-list-ra6");
    let blocked = &long.records[..2];
    for record in blocked {
        assert!(record.blocked_by("Metadata(Todoist(RateLimited))"));
        assert_eq!(record.retries, 0);
    }
    assert_eq!(long.settled, Some(3));
    assert_eq!(long.applied(), BASE_WRITES);
}

#[test]
fn notion_rate_limits_and_overload() {
    for name in [
        "notion-429-query-ra0-once",
        "notion-429-query-ra1-once",
        "notion-529-once",
    ] {
        let session = run(name);
        assert_eq!(session.records[0].notion_client_retries, 1, "{name}");
        assert_eq!(session.settled, Some(1), "{name}");
    }
    let none = run("notion-429-query-none");
    assert!(none.records[0].blocked_by("Metadata(Notion(RateLimited))"));
    assert_eq!(none.records[0].failed_responses, ATTEMPTS);
    // Retry-After above 60 seconds: one request, no wait.
    let long = run("notion-429-query-ra61");
    for record in &long.records[..2] {
        assert!(record.blocked_by("Metadata(Notion(RateLimited))"));
        assert_eq!(record.failed_responses, 1);
        assert_eq!(record.retries, 0);
    }
}

#[test]
fn a_blocked_notion_integration_is_not_retried() {
    let session = run("notion-blocked");
    for record in &session.records[..2] {
        assert!(record.blocked_by("Metadata(Notion(RequestBlocked))"));
        assert_eq!(record.failed_responses, 1);
        assert_eq!(record.notion_client_retries, 0);
        assert_eq!(record.writes_arrived, 0);
    }
    assert_eq!(session.settled, Some(3));
}

// --- Timeouts and lost connections -------------------------------------------

#[test]
fn read_timeouts_and_lost_connections_on_reads() {
    for name in ["read-timeout-once", "disconnect-list-once"] {
        let session = run(name);
        assert_eq!(session.records[0].retries, 1, "{name}");
        assert_eq!(session.settled, Some(1), "{name}");
    }
    let persistent = run("read-timeout-persistent");
    assert_failing_reads_per_capture(&persistent, 1);
    assert_eq!(held(persistent.last("dry-run"), OBSERVATION), 1);
    assert_eq!(persistent.applied(), BASE_WRITES);
}

#[test]
fn a_lost_write_stops_the_apply_and_recovers_over_three_more_cycles() {
    for (name, applied_first) in [
        ("write-lost-before-apply", 0),
        ("write-lost-after-apply", 1),
    ] {
        let session = run(name);
        let first = &session.steps("apply")[0];
        assert!(
            first.blocked_by("Metadata(OperationNeedsRecovery)"),
            "{name}"
        );
        assert_eq!(first.count("outcome_unknown"), 1);
        assert_eq!(first.count("not_executed"), BASE_WRITES - 1);
        assert_eq!(first.writes_applied, applied_first);
        assert_eq!(first.unresolved, 1);
        let phases: Vec<_> = session
            .steps("dry-run")
            .iter()
            .map(|r| r.phase.clone().unwrap())
            .collect();
        assert_eq!(
            phases,
            [
                "new_writes",
                "recovery",
                "local_state",
                "new_writes",
                "unchanged"
            ],
            "{name}"
        );
        // The saved command is sent again with its UUID, applied once.
        assert_eq!(session.applied(), BASE_WRITES, "{name}");
        let resent: usize = session.records.iter().map(|r| r.writes_duplicate).sum();
        assert_eq!(resent, applied_first, "{name}");
    }
}

#[test]
fn a_lost_notion_patch_answer_is_resolved_by_the_readback_observation() {
    let session = run("notion-patch-lost-after-apply");
    let apply = &session.steps("apply")[0];
    assert!(apply.block.is_none());
    assert_eq!(apply.count("confirmed"), BASE_WRITES);
    assert_eq!(session.settled, Some(1));
}

#[test]
fn unresolved_intents_are_recovered_one_per_cycle_before_other_work() {
    let session = run("unresolved-3");
    let applies = session.steps("apply");
    for (index, apply) in applies[..3].iter().enumerate() {
        assert!(apply.phase_is("recovery"));
        assert_eq!(apply.count("confirmed"), 1);
        assert_eq!(apply.unresolved, 2 - index);
    }
    assert_eq!(applies[3].count("confirmed"), BASE_WRITES);
    assert_eq!(session.settled, Some(4));
}

// --- local_state --------------------------------------------------------------

#[test]
fn local_state_defers_other_work_by_one_cycle() {
    for (name, revoked, baselines) in [
        ("revocation-1", 1, 0),
        ("revocations-5", 5, 0),
        ("baseline-and-revocation", 1, 2),
    ] {
        let session = run(name);
        let first = &session.steps("apply")[0];
        assert!(first.phase_is("local_state"), "{name}");
        assert_eq!(first.count("labels_revoked"), revoked);
        assert_eq!(first.count("baseline_confirmed"), baselines);
        assert_eq!(first.count("not_executed"), BASE_WRITES);
        assert_eq!(first.writes_arrived, 0);
        assert_eq!(session.settled, Some(2), "{name}");
        // Every revoked label is added again by the next cycle's writes.
        assert_eq!(session.applied(), BASE_WRITES + revoked, "{name}");
    }
}

#[test]
fn a_label_removed_every_cycle_defers_all_other_work() {
    let session = run("revocation-every-cycle");
    let applies = session.steps("apply");
    for (index, apply) in applies[..4].iter().enumerate() {
        assert!(apply.phase_is("local_state"));
        assert_eq!(apply.count("labels_revoked"), 1);
        // The deferred work grows by the label to add again.
        assert_eq!(apply.count("not_executed"), BASE_WRITES + index);
        assert_eq!(apply.writes_arrived, 0);
    }
    assert_eq!(applies[4].count("confirmed"), BASE_WRITES + 4);
    assert_eq!(session.settled, Some(5));
}

// --- Change limits ------------------------------------------------------------

/// Since 5E-5C the local stage of `revocation-and-update-limit` runs within its
/// own limit, so that scenario is checked in `budget_tests`.
#[test]
fn an_exceeded_limit_stops_everything_in_every_cycle() {
    for name in ["update-over-limit", "complete-over-limit", "semester-start"] {
        let session = run(name);
        assert_eq!(session.cycle, 3);
        for record in &session.records {
            assert_eq!(record.writes_arrived, 0, "{name}");
            assert_eq!(record.commits, 0, "{name}: local state too");
            if record.step == "apply" {
                assert!(record.blocked_by("Limits"), "{name}: {record:?}");
            } else {
                assert_eq!(record.within_limits, Some(false), "{name}");
            }
        }
        // The same plan every time.
        let previews = session.steps("dry-run");
        assert!(
            previews
                .windows(2)
                .all(|pair| pair[0].counts == pair[1].counts)
        );
    }
}

#[test]
fn an_exceeded_limit_ends_only_when_the_candidates_are_removed_outside() {
    let session = run("create-over-limit-resolved");
    assert_eq!(
        blocks(&session),
        [
            (0, "apply", "Limits"),
            (1, "apply", "Limits"),
            (2, "apply", "Limits")
        ]
    );
    assert_eq!(session.settled, Some(4));
    assert_eq!(session.applied(), 4 + BASE_WRITES - 1);
}

// --- Contradictions -----------------------------------------------------------

#[test]
fn one_contradiction_holds_every_completion_but_not_metadata() {
    let session = run("contradiction-once");
    let preview = &session.records[0];
    assert_eq!(held(preview, OBSERVATION), 1);
    // Two other Todoist completions and the Notion completion.
    assert_eq!(held(preview, STRUCTURE), 3);
    assert_eq!(preview.count("complete_todoist"), 0);
    assert_eq!(preview.count("complete_notion"), 0);
    assert_eq!(preview.count("create") + preview.count("update"), 3);
    assert_eq!(session.steps("apply")[0].count("confirmed"), 3);
    assert_eq!(session.settled, Some(2));
    assert_eq!(session.applied(), 7);
}

#[test]
fn a_lasting_contradiction_holds_the_completions_for_as_long_as_it_lasts() {
    let session = run("contradiction-persistent");
    for preview in &session.steps("dry-run")[1..3] {
        assert!(preview.phase_is("unchanged"));
        assert_eq!(held(preview, STRUCTURE), 3);
    }
    assert_eq!(session.settled, Some(4));
    assert_eq!(session.applied(), 7);

    // On a completed binding outside the list, the effect is the same and
    // lasts while the contradiction does.
    let completed = run("contradiction-completed");
    let last = completed.last("dry-run");
    assert_eq!(held(last, OBSERVATION), 1);
    assert_eq!(held(last, STRUCTURE), 3);
    assert_eq!(completed.applied(), 3);
}

// --- Dormancy and fault targets ----------------------------------------------

/// Without a completion candidate the same faults are never read. This is not a
/// test of their handling.
#[test]
fn dormant_captures_never_reach_a_fault_on_a_completed_binding() {
    // `several` faults any individual GET, so it is covered separately below.
    for name in DORMANT_TARGETS
        .into_iter()
        .filter(|name| *name != "todoist-429-several-ra1")
    {
        let session = run_variant(find(name), Variant::Quiet, K);
        let sum = |field: fn(&Record) -> usize| session.records.iter().map(field).sum::<usize>();
        assert_eq!(sum(|r| r.failed_responses), 0, "{name}");
        assert_eq!(sum(|r| r.retries), 0, "{name}");
        assert!(blocks(&session).is_empty(), "{name}");
        assert!(session.cycle >= 2, "{name}: cycles advance");
        // Only the three metadata writes remain without completions.
        assert_eq!(session.applied(), BASE_WRITES - 3, "{name}");
        for record in session.steps("dry-run") {
            assert_eq!(record.dormancy, Some(true), "{name}");
            assert!(record.count("dormant") >= K, "{name}: {record:?}");
            assert_eq!(record.count("held"), 0, "{name}: {record:?}");
        }
    }
}

/// This fault is not tied to a completed binding: a dormant dry-run reads
/// nothing, and the rate limit then lands on the readback of a write.
#[test]
fn a_rate_limit_on_any_get_still_reaches_the_readbacks_of_a_dormant_run() {
    let session = run_variant(find("todoist-429-several-ra1"), Variant::Quiet, K);
    let preview = &session.records[0];
    assert_eq!(
        (preview.dormancy, preview.failed_responses),
        (Some(true), 0)
    );
    assert_eq!(preview.individual_gets, 0);
    // Three attempts of one readback leave an intent, which disables dormancy;
    // the last injected failure is then read by an observing capture.
    let first = &session.steps("apply")[0];
    assert_eq!((first.failed_responses, first.unresolved), (3, 1));
    let second = session.steps("dry-run")[1];
    assert_eq!((second.dormancy, second.failed_responses), (Some(false), 1));
    assert_eq!(session.applied(), BASE_WRITES - 3);
    assert_eq!(session.last("dry-run").unresolved, 0);
}

/// The 5E-3 condition itself: the fault is read while the completions are open.
#[test]
fn the_original_condition_reads_the_fault_only_while_candidates_remain() {
    for name in DORMANT_TARGETS {
        let session = run_variant(find(name), Variant::Base, K);
        assert!(reached(&session) > 0, "{name}: the fault was not reached");
        // A capture that a rate limit ended reports no dormancy at all.
        let first = &session.records[0];
        assert!(
            first.dormancy == Some(false) || first.blocked_by(RATE_LIMITED),
            "{name}: {first:?}"
        );
        for record in &session.records {
            if record.dormancy == Some(true) {
                assert_eq!(record.failed_responses, 0, "{name}: {record:?}");
            }
        }
    }
}

/// An unresolved intent is the other reason that keeps a capture observing.
#[test]
fn an_unresolved_intent_keeps_a_failing_completed_read_exercised() {
    let spec = Spec {
        completed: 4,
        unresolved: 1,
        faults: vec![server::Fault {
            endpoint: server::TODOIST_TASK.into(),
            path: Some("/tasks/Bench000001".into()),
            status: 503,
            count: ALWAYS,
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut session = Session::new("unresolved-with-failing-get", spec);
    let (preview, apply) = session.cycle();
    assert_eq!(preview.dormancy, Some(false));
    assert_eq!(preview.failed_responses, ATTEMPTS);
    assert_eq!(held(&preview, OBSERVATION), 1);
    assert_eq!(apply.unwrap().count("confirmed"), 1);
    // Recovered: the next capture is dormant and no longer reads it.
    let (preview, _) = session.cycle();
    assert_eq!(preview.dormancy, Some(true));
    assert_eq!(preview.failed_responses, 0);
}

// --- Ancestors, sections and the write path (5E-5E) ------------------------

/// Run a scenario of the observing variant: the fault is read in every cycle.
fn observed(name: &str) -> Session {
    let session = run_variant(find(name), Variant::Observed, K);
    assert!(reached(&session) > 0, "{name}: the fault was not reached");
    session
}

/// A rate limit on an ancestor or section read ends the whole read like any
/// other 429 (docs/TODOIST-SYNC-CLI.md, "流量制限と遮断"): nothing is planned
/// or written for as long as it lasts. It is safe, and it is not progress.
#[test]
fn a_rate_limited_ancestor_or_section_stops_every_cycle_without_a_write() {
    for name in ["ancestor-429", "section-429"] {
        for session in [run(name), observed(name)] {
            assert_eq!(session.settled, None, "{name}");
            assert_eq!(session.applied(), 0, "{name}");
            assert!(session.steps("apply").is_empty(), "{name}");
            assert!(
                blocks(&session)
                    .iter()
                    .all(|(_, step, block)| *step == "dry-run" && *block == RATE_LIMITED),
                "{name}: {:?}",
                blocks(&session)
            );
            assert_eq!(blocks(&session).len(), session.records.len(), "{name}");
        }
    }
}

/// An ancestor or section that fails with a 5xx holds its candidate only.
#[test]
fn an_unreadable_ancestor_or_section_holds_its_candidate_only() {
    for name in ["ancestor-503", "section-503"] {
        for session in [run(name), observed(name)] {
            assert_eq!(session.settled, Some(1), "{name}");
            assert_eq!(session.applied(), BASE_WRITES - 1, "{name}");
            assert_eq!(held(session.last("dry-run"), STRUCTURE), 1, "{name}");
            assert!(blocks(&session).is_empty(), "{name}");
            assert_eq!(session.last("apply").unresolved, 0, "{name}");
        }
    }
}

/// A command answered 429 was not applied, so it is an unknown outcome: the
/// recovery sends it again with its UUID, and nothing is applied twice.
#[test]
fn a_rate_limited_write_is_recovered_without_a_double_application() {
    for name in ["write-429-first", "write-429-mid"] {
        let session = run(name);
        assert!(session.settled.is_some(), "{name}");
        assert_eq!(session.applied(), BASE_WRITES, "{name}");
        assert_eq!(session.records.last().unwrap().unresolved, 0, "{name}");
        let first = &session.steps("apply")[0];
        assert!(
            first.blocked_by("Metadata(OperationNeedsRecovery)"),
            "{name}"
        );
        assert_eq!(first.failed_responses, 1, "{name}");
    }
}

/// A rate-limited check before the second write stops the apply there: the
/// first write is kept and the other five are not executed.
#[test]
fn a_rate_limited_check_before_a_later_write_keeps_the_first_write_only() {
    let session = run("write-precheck-429");
    let first = &session.steps("apply")[0];
    assert!(first.blocked_by(RATE_LIMITED));
    assert_eq!((first.writes_arrived, first.count("confirmed")), (1, 1));
    assert_eq!(first.count("not_executed"), BASE_WRITES - 1);
    assert!(session.settled.is_some());
    assert_eq!(session.applied(), BASE_WRITES);
}

/// A failed read-back after an applied write leaves an unresolved intent that
/// the next cycle's recovery confirms.
#[test]
fn a_failed_readback_leaves_an_intent_that_recovery_confirms() {
    let session = run("write-readback-503");
    let first = &session.steps("apply")[0];
    assert!(first.blocked_by("Metadata(OperationNeedsRecovery)"));
    assert!(first.unresolved >= 1);
    assert!(session.settled.is_some());
    assert_eq!(session.applied(), BASE_WRITES);
    assert_eq!(session.records.last().unwrap().unresolved, 0);
}

/// Without a budget the same work is one apply, which the budget splits.
#[test]
fn the_unbudgeted_scenarios_apply_everything_at_once() {
    for (name, writes) in [
        ("nobudget-semester-start", 65),
        ("nobudget-update-8", 12),
        ("nobudget-complete-6", 10),
        ("nobudget-mix", 11),
    ] {
        let session = run(name);
        assert_eq!(session.settled, Some(1), "{name}");
        assert_eq!(session.steps("apply").len(), 1, "{name}");
        assert_eq!(session.applied(), writes, "{name}");
        assert_eq!(session.last("dry-run").count("deferred"), 0, "{name}");
    }
}
