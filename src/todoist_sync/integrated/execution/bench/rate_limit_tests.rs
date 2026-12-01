//! Phase 3E-5E-5B: where a rate limit stops a command, what is kept, and what
//! happens after the limit ends. Synthetic server only. Every step is also
//! checked by `Session::step`: no write beyond the reviewed plan and nothing
//! applied twice.

use super::faults::{ALWAYS, ATTEMPTS, Group, Record, Session, page_id, task_id};
use super::server::{self, Fault};
use super::*;
use crate::todoist_sync::state::IntentState;

const TODOIST_LIMITED: &str = "Metadata(Todoist(RateLimited))";

fn limit(endpoint: &str) -> Fault {
    Fault {
        endpoint: endpoint.into(),
        status: 429,
        retry_after: Some(0),
        count: ALWAYS,
        ..Fault::default()
    }
}

fn task_limit(task: &str) -> Fault {
    Fault {
        path: Some(format!("/tasks/{task}")),
        ..limit(server::TODOIST_TASK)
    }
}

/// Run one step and return its record and the endpoints it requested.
fn endpoints(
    session: &mut Session,
    run: impl FnOnce(&mut Session) -> Record,
) -> (Record, Vec<&'static str>) {
    let start = session.server.log_len();
    let record = run(session);
    let log = session.server.log_since(start);
    (record, log.iter().map(|entry| entry.endpoint).collect())
}

fn preview_record(session: &mut Session) -> Record {
    session.dry_run().0
}

/// Nothing follows the attempts of the first read that stayed rate limited.
fn assert_stops_at(endpoints: &[&str], limited: &str) {
    let first = endpoints
        .iter()
        .position(|found| *found == limited)
        .unwrap();
    assert_eq!(endpoints.len() - first, ATTEMPTS, "{endpoints:?}");
    assert!(
        endpoints[first..].iter().all(|found| *found == limited),
        "{endpoints:?}"
    );
}

/// Two Notion completions to be written to Todoist, one title update and one
/// completed binding that keeps being read.
fn writes() -> Spec {
    Spec {
        unchanged: 2,
        completed: 1,
        update: 2,
        ..Spec::default()
    }
}

#[test]
fn every_shared_read_stops_the_capture_at_the_limit() {
    for endpoint in [
        server::TODOIST_USER,
        server::TODOIST_PROJECT,
        server::TODOIST_LIST,
    ] {
        let spec = Spec {
            faults: vec![limit(endpoint)],
            ..writes()
        };
        let mut session = Session::new("shared-429", spec);
        let (record, requested) = endpoints(&mut session, preview_record);
        assert!(record.blocked_by(TODOIST_LIMITED), "{record:?}");
        assert_eq!(record.individual_gets, 0, "{endpoint}");
        assert_stops_at(&requested, endpoint);
    }
}

#[test]
fn an_ancestor_limit_stops_the_capture_before_any_further_read() {
    let spec = Spec {
        unchanged: 1,
        completed: 2,
        complete_notion: 1,
        ancestors: 2,
        ..Spec::default()
    };
    let ancestor = format!("{}Parent0", task_id(&spec, Group::CompleteNotion, 0));
    let mut session = Session::new("ancestor-429", spec);
    session.server.set_faults(vec![task_limit(&ancestor)]);
    let (record, requested) = endpoints(&mut session, preview_record);
    assert!(record.blocked_by(TODOIST_LIMITED), "{record:?}");
    // The failing requests are the last ones sent.
    let tail = &requested[requested.len() - ATTEMPTS..];
    assert!(tail.iter().all(|found| *found == server::TODOIST_TASK));
    assert_eq!(record.failed_responses, ATTEMPTS);
    assert_eq!(record.writes_arrived, 0);

    session.server.set_faults(Vec::new());
    assert!(session.settle(6).is_some());
}

#[test]
fn a_section_limit_stops_the_capture_and_a_section_failure_only_holds() {
    // Sections are read only for completion candidates.
    let spec = Spec {
        unchanged: 1,
        complete_todoist: 2,
        ..Spec::default()
    };
    let mut session = Session::new("section-429", spec.clone());
    let task = task_id(&spec, Group::CompleteTodoist, 0);
    session.server.edit(|world| {
        world.tasks.get_mut(&task).unwrap()["section_id"] = json!("SectionA");
    });
    session
        .server
        .set_faults(vec![limit(server::TODOIST_SECTION)]);
    let (record, requested) = endpoints(&mut session, preview_record);
    assert!(record.blocked_by(TODOIST_LIMITED), "{record:?}");
    assert_stops_at(&requested, server::TODOIST_SECTION);

    // Any other failure keeps the current policy: the capture goes on.
    session.server.set_faults(vec![Fault {
        status: 503,
        ..limit(server::TODOIST_SECTION)
    }]);
    let (record, requested) = endpoints(&mut session, preview_record);
    assert_eq!(record.block, None, "{record:?}");
    assert_eq!(record.failed_responses, ATTEMPTS);
    let last = requested
        .iter()
        .rposition(|e| *e == server::TODOIST_SECTION);
    assert!(last.unwrap() + 1 < requested.len(), "later reads continue");
}

#[test]
fn another_failure_does_not_become_a_gone_task_when_a_limit_ends_the_capture() {
    let spec = Spec {
        unchanged: 1,
        completed: 4,
        permanent_candidates: 1,
        ..Spec::default()
    };
    let broken = task_id(&spec, Group::Completed, 0);
    let limited = task_id(&spec, Group::Completed, 1);
    let faults = vec![
        Fault {
            status: 503,
            ..task_limit(&broken)
        },
        task_limit(&limited),
    ];
    let mut session = Session::new("mixed-429", Spec { faults, ..spec });
    let record = preview_record(&mut session);
    assert!(record.blocked_by(TODOIST_LIMITED), "{record:?}");
    assert_eq!(record.individual_gets, 2 * ATTEMPTS);
    assert!(record.counts.is_empty() && record.held.is_empty());
    assert_eq!((record.writes_arrived, record.commits), (0, 0));
}

/// The first write is confirmed; the capture before the second is limited.
#[test]
fn a_limit_between_writes_keeps_the_confirmed_one_and_sends_no_more() {
    let spec = Spec {
        unchanged: 2,
        update: 2,
        ..Spec::default()
    };
    let mut session = Session::new("mid-apply-429", spec);
    let (_, hash) = session.dry_run();
    // Only after the first write does the list become limited.
    session.server.set_faults(vec![Fault {
        after_write: true,
        ..limit(server::TODOIST_LIST)
    }]);
    let apply = session.apply(&hash.unwrap());
    assert!(apply.blocked_by(TODOIST_LIMITED), "{apply:?}");
    assert_eq!((apply.writes_applied, apply.writes_arrived), (1, 1));
    assert_eq!(apply.count("confirmed"), 1);
    assert_eq!(apply.count("not_executed"), 1);
    assert_eq!(apply.unresolved, 0);

    session.server.set_faults(Vec::new());
    assert!(session.settle(6).is_some());
    assert_eq!(session.applied(), 2);
}

#[test]
fn a_limit_on_the_capture_after_a_creation_leaves_the_baseline_to_the_next_cycle() {
    let spec = Spec {
        courses: 1,
        unchanged: 1,
        create: 1,
        ..Spec::default()
    };
    let mut session = Session::new("baseline-429", spec);
    let (_, hash) = session.dry_run();
    session.server.set_faults(vec![Fault {
        after_write: true,
        ..limit(server::TODOIST_LIST)
    }]);
    let apply = session.apply(&hash.unwrap());
    assert!(apply.blocked_by(TODOIST_LIMITED), "{apply:?}");
    assert_eq!((apply.count("confirmed"), apply.unresolved), (1, 0));

    session.server.set_faults(Vec::new());
    session.next_cycle();
    let (preview, apply) = session.cycle();
    assert_eq!(preview.phase.as_deref(), Some("local_state"));
    assert_eq!(apply.unwrap().writes_arrived, 0);
    assert_eq!(session.applied(), 1);
}

/// The write is applied, then every individual GET is limited: the readback
/// cannot confirm it, and recovery waits without sending.
#[test]
fn a_limited_readback_keeps_the_intent_until_the_limit_ends() {
    let spec = Spec {
        unchanged: 2,
        update: 2,
        ..Spec::default()
    };
    let mut session = Session::new("readback-429", spec);
    let (_, hash) = session.dry_run();
    session.server.set_faults(vec![Fault {
        after_write: true,
        ..limit(server::TODOIST_TASK)
    }]);
    let apply = session.apply(&hash.unwrap());
    assert!(
        apply.blocked_by("Metadata(OperationNeedsRecovery)"),
        "{apply:?}"
    );
    assert_eq!(apply.count("readback_pending"), 1);
    assert_eq!((apply.writes_applied, apply.unresolved), (1, 1));
    assert_eq!(apply.failed_responses, ATTEMPTS);

    // The recovery capture is abandoned: no judgement, no send, no change.
    session.next_cycle();
    for _ in 0..2 {
        let (preview, apply) = session.cycle();
        assert!(preview.blocked_by(TODOIST_LIMITED), "{preview:?}");
        assert!(apply.is_none());
        assert_eq!((preview.unresolved, preview.commits), (1, 0));
        assert_eq!(preview.individual_gets, ATTEMPTS);
    }

    session.server.set_faults(Vec::new());
    let (preview, apply) = session.cycle();
    assert_eq!(preview.phase.as_deref(), Some("recovery"));
    assert_eq!(apply.unwrap().writes_arrived, 0, "confirmed by reading");
    assert!(session.settle(6).is_some());
    assert_eq!(session.applied(), 2);
    assert_eq!(session.last("dry-run").unresolved, 0);
}

/// A 429 answer to the send itself does not say whether it was applied.
#[test]
fn a_limited_send_stays_unknown_with_its_uuid_and_is_not_resent_by_itself() {
    for (apply_first, completion) in [(false, false), (true, false), (false, true), (true, true)] {
        let spec = Spec {
            unchanged: 2,
            update: usize::from(!completion),
            complete_todoist: usize::from(completion),
            ..Spec::default()
        };
        let mut session = Session::new("send-429", spec);
        let (_, hash) = session.dry_run();
        session.server.set_faults(vec![Fault {
            apply_first,
            count: 1,
            ..limit(server::TODOIST_COMMANDS)
        }]);
        let apply = session.apply(&hash.unwrap());
        assert_eq!(apply.writes_arrived, 1, "no automatic resend: {apply:?}");
        // A metadata send is always left unknown. A completion that was applied
        // is confirmed only by observing it, never by the 429.
        let before = session.intents();
        if apply_first && completion {
            assert_eq!(apply.unresolved, 0, "{apply:?}");
            continue;
        }
        assert_eq!(apply.unresolved, 1, "{apply:?}");
        assert_eq!(apply.count("outcome_unknown"), 1, "{apply:?}");
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].1, IntentState::Unknown);
        session.next_cycle();
        let (preview, _) = session.dry_run();
        assert_eq!(preview.phase.as_deref(), Some("recovery"));
        assert_eq!(session.intents(), before, "same intent, same UUID");
        // After the limit the saved command is resolved once, with its UUID:
        // the update by a replay or a readback.
        if !completion {
            assert!(session.settle(6).is_some());
            assert_eq!(session.applied(), 1);
            assert!(session.intents().is_empty());
        }
    }
}

/// A blocked Notion PATCH is not known to be rejected, so it is not recorded as
/// such. An ordinary 429 keeps its previous meaning.
#[test]
fn a_blocked_notion_patch_stays_unknown_while_a_plain_429_is_rejected() {
    let spec = Spec {
        unchanged: 1,
        complete_notion: 1,
        ..Spec::default()
    };
    let blocked = json!({"additional_data":{"rate_limit_reason":"public_api_request_blocked"}});
    for (body, apply_first, status, unresolved) in [
        (None, false, "rejected", 0),
        (Some(blocked.clone()), false, "outcome_unknown", 1),
        // Applied before the blocked answer: the readback proves it.
        (Some(blocked), true, "confirmed", 0),
    ] {
        let mut session = Session::new("patch-429", spec.clone());
        let (_, hash) = session.dry_run();
        session.server.set_faults(vec![Fault {
            retry_after: None,
            body,
            apply_first,
            count: 1,
            ..limit(server::NOTION_PATCH)
        }]);
        let apply = session.apply(&hash.unwrap());
        assert_eq!(apply.count(status), 1, "{apply:?}");
        assert_eq!(apply.unresolved, unresolved, "{apply:?}");
        assert_eq!(apply.writes_arrived, 1, "{apply:?}");
        if unresolved == 1 {
            let before = session.intents();
            session.next_cycle();
            let (preview, _) = session.cycle();
            assert_eq!(preview.writes_arrived, 0);
            assert_eq!(session.intents()[0].0, before[0].0, "the intent is kept");
            // Completing the page by other means lets a readback confirm it.
            let page = page_id(&spec, Group::CompleteNotion, 0);
            session.server.edit(|world| {
                world.pages.get_mut(&page).unwrap()["properties"]["状態"]["status"] =
                    json!({"id":"done","name":"完了"});
            });
            let (preview, apply) = session.cycle();
            assert_eq!(preview.phase.as_deref(), Some("recovery"));
            assert_eq!(apply.unwrap().writes_arrived, 0);
            assert!(session.intents().is_empty(), "confirmed by reading");
        }
    }
}

/// The reads that decide a completion recovery are abandoned too, for either
/// service, and the saved intent is not marked for review.
#[test]
fn a_limited_completion_recovery_capture_changes_nothing() {
    let spec = Spec {
        unchanged: 1,
        complete_notion: 1,
        ..Spec::default()
    };
    let mut session = Session::new("completion-recovery-429", spec);
    let (_, hash) = session.dry_run();
    session.server.set_faults(vec![Fault {
        status: 503,
        retry_after: None,
        count: 1,
        ..limit(server::NOTION_PATCH)
    }]);
    session.apply(&hash.unwrap());
    let saved = session.intents();
    assert_eq!(saved.len(), 1);

    // The recovery reads the page itself, which a normal capture does not.
    for fault in [limit(server::NOTION_PAGE), task_limit("Bench000002")] {
        session.server.set_faults(vec![fault]);
        let record = preview_record(&mut session);
        let block = record.block.clone().expect("a stopped capture");
        assert!(block.contains("RateLimited"), "{block}");
        assert_eq!((record.writes_arrived, record.commits), (0, 0));
        assert_eq!(session.intents(), saved);
    }
}
