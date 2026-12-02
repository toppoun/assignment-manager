//! Phase 3E-5E-5E-1: the full observation's deadline against responses that
//! never finish. Synthetic server only. Every read endpoint of the full
//! observation meets every kind of slow, silent or broken answer, while the
//! clients' own timeout (30 s) is far longer than the deadline and each piece
//! of a trickling body arrives well inside it, so that only the deadline can
//! end the run.
//!
//! Wall-clock assertions are loose on purpose: the deadline is 1.2 s and a run
//! must end within 6 s more. A scheduling delay cannot fail them, while a
//! response that outlived the deadline (the longest hold here is 30 s) would.

use super::faults::{Group, task_id};
use super::*;
use crate::todoist_sync::integrated::execution::{
    FullObservationReport, FullObservationSettings, FullObservationStop, ObservationClass,
    observe_bounded,
};

const DEADLINE: Duration = Duration::from_millis(1_200);
const SLACK: Duration = Duration::from_secs(6);
const LONG: u64 = 30_000;

fn settings() -> FullObservationSettings {
    FullObservationSettings {
        todoist_interval_ms: 0,
        ..FullObservationSettings::default()
    }
}

fn spec() -> Spec {
    Spec {
        unchanged: 1,
        completed: 2,
        complete_todoist: 2,
        complete_notion: 1,
        ancestors: 2,
        // Longer than the deadline, so that nothing but the deadline ends it.
        client_timeout_ms: LONG,
        ..Spec::default()
    }
}

/// A fault target: the endpoint and, for one task's reads, the path's end.
type Target = (&'static str, Option<String>);

fn targets(spec: &Spec) -> Vec<(&'static str, Target)> {
    let ancestor = format!("{}Parent0", task_id(spec, Group::CompleteNotion, 0));
    vec![
        ("notion-me", (server::NOTION_ME, None)),
        (
            "notion-assignments-schema",
            (server::NOTION_ASSIGNMENTS_SCHEMA, None),
        ),
        (
            "notion-courses-schema",
            (server::NOTION_COURSES_SCHEMA, None),
        ),
        ("notion-query", (server::NOTION_QUERY, None)),
        ("todoist-account", (server::TODOIST_USER, None)),
        ("todoist-project", (server::TODOIST_PROJECT, None)),
        ("todoist-list", (server::TODOIST_LIST, None)),
        ("todoist-task", (server::TODOIST_TASK, None)),
        (
            "todoist-ancestor",
            (server::TODOIST_TASK, Some(format!("/tasks/{ancestor}"))),
        ),
        ("todoist-section", (server::TODOIST_SECTION, None)),
    ]
}

#[derive(Clone, Copy, Debug)]
enum Shape {
    /// Nothing is sent for 30 s.
    Silent,
    /// The status line comes after 30 s.
    LateHeaders,
    /// A genuine 200 answer, one byte per 200 ms.
    TricklingSuccess,
    /// An error answer with a long body, one byte per 200 ms.
    TricklingError(u16),
    /// Headers and a few bytes, then the connection closes.
    Cut,
}

fn fault(shape: Shape, (endpoint, path): &Target) -> Fault {
    let padded = Some(json!({"message": "x".repeat(600)}));
    let base = Fault {
        endpoint: (*endpoint).into(),
        path: path.clone(),
        count: usize::MAX,
        status: 200,
        apply_first: true,
        ..Fault::default()
    };
    match shape {
        Shape::Silent => Fault {
            status: 0,
            hold_ms: LONG,
            ..base
        },
        Shape::LateHeaders => Fault {
            header_ms: LONG,
            ..base
        },
        Shape::TricklingSuccess => Fault {
            drip_ms: 200,
            ..base
        },
        Shape::TricklingError(status) => Fault {
            status,
            drip_ms: 200,
            body: padded,
            ..base
        },
        Shape::Cut => Fault {
            drip_ms: 20,
            cut_after: 8,
            ..base
        },
    }
}

struct Outcome {
    elapsed: Duration,
    result: Result<FullObservationReport, String>,
    reached: usize,
    traffic: Traffic,
    late_arrivals: usize,
}

impl Outcome {
    fn summary(&self) -> String {
        match &self.result {
            Err(block) => format!("Err({block})"),
            Ok(report) => format!("stop={:?} classes={:?}", report.stop, report.by_class()),
        }
    }
}

fn run(spec: &Spec, faults: Vec<Fault>, settings: FullObservationSettings) -> Outcome {
    let dataset = data::build(spec);
    let server = Server::start(dataset.world.clone(), spec.behaviour());
    let section_task = task_id(spec, Group::CompleteTodoist, 0);
    server.edit(|world| {
        world.tasks.get_mut(&section_task).unwrap()["section_id"] = json!("SectionA");
    });
    server.set_faults(faults.clone());
    let database = || fs::read(dataset.directory.path().join(DATABASE_NAME)).unwrap();
    let before = database();
    let start = server.log_len();
    let started = Instant::now();
    let result = runner::with_input(
        server.address,
        dataset.directory.path(),
        spec,
        |input, _| observe_bounded(input, settings, DEADLINE),
    );
    let elapsed = started.elapsed();
    let at_return = server.log_len();
    // Anything the run still had in flight or queued would arrive now.
    thread::sleep(Duration::from_millis(700));
    let late_arrivals = server.log_len() - at_return;
    let log = server.log_since(start);
    let traffic = Traffic::of(&log);
    assert_eq!(traffic.writes_arrived, 0, "no change request");
    assert_eq!(database(), before, "the database is unchanged");
    let reached = log
        .iter()
        .filter(|entry| faults.iter().any(|fault| fault.endpoint == entry.endpoint))
        .count();
    Outcome {
        elapsed,
        result: result.map_err(|block| format!("{block:?}")),
        reached,
        traffic,
        late_arrivals,
    }
}

/// The invariants of every case, whatever the answer was.
fn check(name: &str, shape: Shape, outcome: &Outcome, settings: FullObservationSettings) {
    let label = format!("{name} / {shape:?}: {}", outcome.summary());
    assert!(
        outcome.elapsed < DEADLINE + SLACK,
        "{label}: took {:?}",
        outcome.elapsed
    );
    assert!(outcome.reached > 0, "{label}: the fault was never reached");
    assert_eq!(outcome.late_arrivals, 0, "{label}: a request after the end");
    match &outcome.result {
        // A failed shared read is a failed capture. It is no observation.
        Err(_) => {}
        Ok(report) => {
            // An incomplete observation is never a complete one.
            assert!(!report.complete(), "{label}");
            assert!(
                report.todoist_attempts <= settings.max_todoist_requests
                    && report.notion_attempts <= settings.max_notion_requests,
                "{label}"
            );
            assert!(
                outcome.traffic.todoist_requests <= report.todoist_attempts
                    && outcome.traffic.notion_requests <= report.notion_attempts,
                "{label}: more arrivals than admitted attempts"
            );
            // The reason is reported, and nothing is counted as read.
            let unread = report.bindings.iter().any(|row| {
                matches!(
                    row.class,
                    ObservationClass::NotRead | ObservationClass::ReadFailed
                )
            });
            assert!(
                report.stop.is_some() || unread,
                "{label}: neither a stop nor an unread binding"
            );
        }
    }
}

fn matrix(shape: Shape) {
    let spec = spec();
    let mut summary = Vec::new();
    for (name, target) in targets(&spec) {
        let outcome = run(&spec, vec![fault(shape, &target)], settings());
        check(name, shape, &outcome, settings());
        // The trickling and silent answers outlast the deadline, so a run that
        // stops must say why, or have failed as a capture.
        if matches!(
            shape,
            Shape::Silent | Shape::LateHeaders | Shape::TricklingSuccess
        ) {
            let label = format!("{name} / {shape:?}: {}", outcome.summary());
            if let Ok(report) = &outcome.result {
                assert!(
                    report.stop == Some(FullObservationStop::DeadlineExceeded)
                        || report
                            .bindings
                            .iter()
                            .any(|row| row.class == ObservationClass::ReadFailed),
                    "{label}"
                );
            }
        }
        summary.push(format!(
            "{name:<26} {:>5} ms  requests N{}/T{}  {}",
            outcome.elapsed.as_millis(),
            outcome.traffic.notion_requests,
            outcome.traffic.todoist_requests,
            outcome.summary()
        ));
    }
    println!("DEADLINE-MATRIX {shape:?}\n  {}", summary.join("\n  "));
}

#[test]
fn a_silent_server_does_not_outlast_the_deadline() {
    matrix(Shape::Silent);
}

#[test]
fn late_headers_do_not_outlast_the_deadline() {
    matrix(Shape::LateHeaders);
}

#[test]
fn a_trickling_success_body_does_not_outlast_the_deadline() {
    matrix(Shape::TricklingSuccess);
}

#[test]
fn a_trickling_error_body_does_not_outlast_the_deadline() {
    for status in [429, 503] {
        matrix(Shape::TricklingError(status));
    }
}

#[test]
fn a_connection_cut_inside_the_body_is_a_failed_read() {
    matrix(Shape::Cut);
}

/// A Retry-After beyond the remaining time is not waited for, and spacing or
/// the budget running out together with the deadline stops the run at once.
#[test]
fn waits_spacing_and_budgets_yield_to_the_deadline() {
    let spec = spec();
    let task = (server::TODOIST_TASK, None);
    let cases: Vec<(&str, Vec<Fault>, FullObservationSettings)> = vec![
        (
            "todoist retry-after beyond the deadline",
            vec![Fault {
                status: 429,
                retry_after: Some(4),
                apply_first: false,
                hold_ms: 0,
                ..fault(Shape::Silent, &task)
            }],
            settings(),
        ),
        (
            "notion retry-after beyond the deadline",
            vec![Fault {
                status: 429,
                retry_after: Some(4),
                apply_first: false,
                hold_ms: 0,
                ..fault(Shape::Silent, &(server::NOTION_QUERY, None))
            }],
            settings(),
        ),
        (
            "spacing longer than the deadline",
            vec![Fault {
                status: 503,
                apply_first: false,
                hold_ms: 0,
                ..fault(Shape::Silent, &task)
            }],
            FullObservationSettings {
                todoist_interval_ms: 5_000,
                ..settings()
            },
        ),
        (
            "budget and deadline together",
            vec![fault(Shape::Silent, &task)],
            FullObservationSettings {
                max_todoist_requests: 6,
                ..settings()
            },
        ),
    ];
    for (name, faults, settings) in cases {
        let outcome = run(&spec, faults, settings);
        assert!(
            outcome.elapsed < DEADLINE + SLACK,
            "{name}: took {:?}",
            outcome.elapsed
        );
        assert_eq!(outcome.late_arrivals, 0, "{name}");
        if let Ok(report) = &outcome.result {
            assert!(!report.complete(), "{name}: {}", outcome.summary());
        }
        println!(
            "DEADLINE-WAITS {name}: {} ms, N{}/T{}, {}",
            outcome.elapsed.as_millis(),
            outcome.traffic.notion_requests,
            outcome.traffic.todoist_requests,
            outcome.summary()
        );
    }
}
