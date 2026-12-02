//! Deterministic request counts of the library path, compared with the formulas
//! in docs/TODOIST-PERFORMANCE-PLAN.md. No time limits are asserted. The CLI
//! layer adds captures of its own; see `cli::todoist::tests::loopback::counts`.

use super::*;

use runner::Outcome;

/// Requests of one capture.
#[derive(Clone, Copy)]
struct Capture {
    assignments: usize,
    /// Zero when no assignment has a course relation.
    courses_read: usize,
    active: usize,
    /// Individual task reads, `K`.
    details: usize,
    ancestors: usize,
    writer: bool,
    page: (usize, usize),
}

impl Capture {
    fn new(assignments: usize, active: usize, details: usize) -> Self {
        Self {
            assignments,
            courses_read: 0,
            active,
            details,
            ancestors: 0,
            writer: false,
            page: (100, 200),
        }
    }

    /// An empty list is still one page, so `ceil` alone is not enough.
    fn pages(rows: usize, size: usize) -> usize {
        rows.div_ceil(size).max(1)
    }

    fn notion(self) -> usize {
        let courses = if self.courses_read == 0 {
            0
        } else {
            Self::pages(self.courses_read, self.page.0)
        };
        3 + Self::pages(self.assignments, self.page.0) + courses + usize::from(self.writer)
    }

    fn todoist(self) -> usize {
        2 + Self::pages(self.active, self.page.1) + self.details + self.ancestors
    }

    fn requests(self) -> (usize, usize) {
        (self.notion(), self.todoist())
    }
}

struct Run {
    spec: Spec,
    dataset: Dataset,
    server: Server,
}

impl Run {
    fn new(spec: Spec) -> Self {
        let dataset = data::build(&spec);
        let server = Server::start(dataset.world.clone(), spec.behaviour());
        Self {
            spec,
            dataset,
            server,
        }
    }

    fn step(&self, op: Op) -> (Outcome, Traffic) {
        let start = self.server.log_len();
        let outcome = runner::execute(
            self.server.address,
            self.dataset.directory.path(),
            &self.spec,
            &op,
        );
        let traffic = Traffic::of(&self.server.log_since(start));
        assert_eq!(traffic.writes_duplicate, 0);
        (outcome, traffic)
    }

    fn preview(&self, phase: &str) -> (Outcome, Traffic) {
        let (outcome, traffic) = self.step(Op::Preview);
        assert_eq!(outcome.block, None);
        assert_eq!(
            outcome.phase.as_deref(),
            Some(phase),
            "{:?}",
            outcome.counts
        );
        (outcome, traffic)
    }

    fn apply(&self, preview: &Outcome) -> (Outcome, Traffic) {
        self.step(Op::Apply {
            hash: preview.hash.clone().unwrap(),
        })
    }
}

fn requests(traffic: &Traffic) -> (usize, usize) {
    (traffic.notion_requests, traffic.todoist_requests)
}

fn add(rows: &[(usize, usize)]) -> (usize, usize) {
    rows.iter()
        .fold((0, 0), |sum, row| (sum.0 + row.0, sum.1 + row.1))
}

fn spec() -> Spec {
    Spec::default()
}

#[test]
fn capture_counts_follow_pages_and_individual_reads() {
    let run = Run::new(Spec {
        courses: 5,
        unchanged: 10,
        completed: 4,
        missing: 1,
        moved: 1,
        unlinked_completed: 2,
        unmanaged_tasks: 1,
        notion_page_size: 3,
        todoist_page_size: 3,
        ..spec()
    });
    // The six closed bindings are dormant: no individual read.
    let capture = Capture {
        courses_read: 5,
        page: (3, 3),
        ..Capture::new(18, 11, 0)
    };
    assert_eq!(capture.requests(), (11, 6));
    let (preview, traffic) = run.preview("unchanged");
    assert_eq!(requests(&traffic), capture.requests());
    assert_eq!((traffic.captures, traffic.individual_gets), (1, 0));
    assert_eq!(preview.counts["dormant"], 6);
    // An unchanged apply is one more capture.
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block, None);
    assert_eq!(requests(&traffic), capture.requests());
    assert_eq!(traffic.writes_arrived, 0);

    // A candidate that stays held restores the 5E-2 reads of every binding.
    let observed = Run::new(Spec {
        permanent_candidates: 1,
        ..run.spec.clone()
    });
    let capture = Capture {
        courses_read: 5,
        page: (3, 3),
        ..Capture::new(19, 12, 7)
    };
    let (preview, traffic) = observed.preview("unchanged");
    assert_eq!(requests(&traffic), capture.requests());
    assert_eq!((traffic.individual_gets, preview.counts["held"]), (7, 3));
}

/// Todoist requests of one dry-run with `K` completed bindings: `3` when
/// dormant, `3 + K + 1` when anything keeps the capture observing.
/// `AM_DORMANCY_COUNTS=1000,5000` measures larger numbers.
#[test]
fn only_a_dormant_capture_is_independent_of_the_completed_bindings() {
    let sizes = std::env::var("AM_DORMANCY_COUNTS").map_or_else(
        |_| vec![0, 100],
        |list| {
            list.split(',')
                .map(|count| count.parse().expect("a completed-binding count"))
                .collect()
        },
    );
    for completed in sizes {
        let base = Spec {
            unchanged: 1,
            completed,
            ..spec()
        };
        for (name, spec, expected) in [
            ("dormant", base.clone(), 3),
            (
                "completion candidate",
                Spec {
                    complete_todoist: 1,
                    ..base.clone()
                },
                4 + completed,
            ),
            (
                "unresolved intent",
                Spec {
                    unresolved: 1,
                    ..base.clone()
                },
                4 + completed,
            ),
            (
                "permanently held candidate",
                Spec {
                    permanent_candidates: 1,
                    ..base.clone()
                },
                4 + completed,
            ),
        ] {
            let run = Run::new(spec);
            let (outcome, traffic) = run.step(Op::Preview);
            assert_eq!(outcome.block, None);
            // Pages of the active list stay at one for these conditions.
            assert_eq!(traffic.todoist_requests, expected, "{name} {completed}");
            assert_eq!(outcome.dormancy, Some(name == "dormant"), "{name}");
            eprintln!(
                "dormancy counts: completed={completed} case={name} todoist={} notion={}",
                traffic.todoist_requests, traffic.notion_requests
            );
        }
    }
}

#[test]
fn empty_lists_still_cost_one_page_and_full_pages_add_none() {
    // No assignment links a course, so the courses are not queried.
    let empty = Run::new(Spec {
        courses: 3,
        ..spec()
    });
    let (_, traffic) = empty.preview("unchanged");
    assert_eq!(requests(&traffic), (4, 3));
    assert_eq!(requests(&traffic), Capture::new(0, 0, 0).requests());

    let full = Run::new(Spec {
        unchanged: 6,
        notion_page_size: 3,
        todoist_page_size: 3,
        ..spec()
    });
    let (_, traffic) = full.preview("unchanged");
    assert_eq!(requests(&traffic), (5, 4));
}

#[test]
fn one_creation_is_three_captures_a_send_and_a_readback() {
    let run = Run::new(Spec {
        unchanged: 2,
        create: 1,
        ..spec()
    });
    let capture = Capture::new(3, 2, 0);
    let (preview, traffic) = run.preview("new_writes");
    assert_eq!(requests(&traffic), capture.requests());
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block, None);
    assert_eq!(applied.counts["confirmed"], 1);
    let (n, t) = capture.requests();
    // The last capture reads the new binding, which has no baseline yet.
    assert_eq!(requests(&traffic), (3 * n, 3 * t + 1 + 2));
    assert_eq!((traffic.captures, traffic.single_observations), (3, 0));
    assert_eq!((traffic.writes_arrived, traffic.writes_applied), (1, 1));
}

#[test]
fn one_update_is_two_captures_a_send_and_a_readback() {
    let run = Run::new(Spec {
        unchanged: 1,
        update: 1,
        ..spec()
    });
    let capture = Capture::new(2, 2, 0);
    let (preview, _) = run.preview("new_writes");
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block, None);
    let (n, t) = capture.requests();
    assert_eq!(requests(&traffic), (2 * n, 2 * t + 2));
    assert_eq!(traffic.captures, 2);
}

#[test]
fn one_todoist_completion_adds_three_observations() {
    let run = Run::new(Spec {
        unchanged: 1,
        complete_todoist: 1,
        ..spec()
    });
    let capture = Capture::new(2, 2, 1);
    let observation = (2, 4);
    let (preview, traffic) = run.preview("new_writes");
    assert_eq!(requests(&traffic), capture.requests());
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block, None);
    assert_eq!(
        requests(&traffic),
        add(&[
            capture.requests(),
            capture.requests(),
            observation,
            observation,
            observation,
            (0, 1),
        ])
    );
    assert_eq!((traffic.captures, traffic.single_observations), (2, 3));
}

#[test]
fn one_notion_completion_with_ancestors_adds_three_observations_and_one_patch() {
    let run = Run::new(Spec {
        unchanged: 1,
        complete_notion: 1,
        ancestors: 2,
        ..spec()
    });
    let capture = Capture {
        writer: true,
        ancestors: 2,
        ..Capture::new(2, 1, 1)
    };
    // Writer identity, schema and page. Account, project, list, task, ancestors.
    let observation = (3, 6);
    let (preview, traffic) = run.preview("new_writes");
    assert_eq!(requests(&traffic), capture.requests());
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block, None);
    assert_eq!(
        requests(&traffic),
        add(&[
            capture.requests(),
            capture.requests(),
            observation,
            observation,
            observation,
            (1, 0),
        ])
    );
    assert_eq!((traffic.writes_arrived, traffic.writes_applied), (1, 1));
}

#[test]
fn several_writes_recapture_each_time_and_reread_created_tasks() {
    let run = Run::new(Spec {
        unchanged: 1,
        create: 2,
        update: 1,
        complete_todoist: 1,
        ..spec()
    });
    let base = Capture::new(5, 3, 1);
    let (preview, _) = run.preview("new_writes");
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block, None);
    assert_eq!(applied.counts["confirmed"], 4);
    // First capture, one before each of four writes, and one after creations.
    assert_eq!((traffic.captures, traffic.single_observations), (6, 3));
    // Created tasks read again by those captures: 0, 0, 1, 2, 2 and 2.
    let (n, t) = base.requests();
    let created_reads = 7;
    let metadata_sends_and_readbacks = 3 * 2;
    let completion = 3 * 4 + 1;
    assert_eq!(
        requests(&traffic),
        (
            6 * n + 3 * 2,
            6 * t + created_reads + metadata_sends_and_readbacks + completion
        )
    );
}

#[test]
fn local_state_applies_with_one_capture_and_no_remote_write() {
    let run = Run::new(Spec {
        unchanged: 0,
        baseline_pending: 2,
        create: 1,
        ..spec()
    });
    let capture = Capture::new(3, 2, 2);
    let (preview, traffic) = run.preview("local_state");
    assert_eq!(requests(&traffic), capture.requests());
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.counts["baseline_confirmed"], 2);
    assert_eq!(applied.counts["not_executed"], 1);
    assert_eq!(requests(&traffic), capture.requests());
    assert_eq!(traffic.writes_arrived, 0);
    run.preview("new_writes");
}

/// Before 5E-5C the remote excess also stopped the revocation. Now the local
/// stage is judged by its own limit, and only the new writes stop.
#[test]
fn exceeded_update_limit_stops_new_writes_but_not_the_label_revocation() {
    let run = Run::new(Spec {
        courses: 1,
        unchanged: 1,
        update: 2,
        label_revocations: 1,
        limit_update: Some(2),
        ..spec()
    });
    let (preview, _) = run.preview("local_state");
    // The removed label is also an update candidate.
    assert_eq!(preview.counts["update"], 3);
    assert_eq!(preview.within_limits, Some(true));
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block, None);
    assert_eq!(applied.counts["labels_revoked"], 1);
    assert_eq!((traffic.captures, traffic.writes_arrived), (1, 0));
    let before = fs::read(run.dataset.directory.path().join(DATABASE_NAME)).unwrap();
    for _ in 0..2 {
        let (preview, _) = run.preview("new_writes");
        assert_eq!(preview.counts["update"], 3);
        assert_eq!(preview.within_limits, Some(false));
        let (applied, traffic) = run.apply(&preview);
        assert_eq!(applied.block.as_deref(), Some("Limits"));
        assert_eq!((traffic.captures, traffic.writes_arrived), (1, 0));
    }
    assert_eq!(
        fs::read(run.dataset.directory.path().join(DATABASE_NAME)).unwrap(),
        before
    );
}

#[test]
fn metadata_replay_recovery_recaptures_before_the_send() {
    let run = Run::new(Spec {
        unresolved: 1,
        ..spec()
    });
    let capture = Capture::new(1, 1, 1);
    let (preview, traffic) = run.preview("recovery");
    assert_eq!(requests(&traffic), capture.requests());
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block, None);
    assert_eq!(applied.counts["confirmed"], 1);
    let (n, t) = capture.requests();
    assert_eq!(requests(&traffic), (2 * n, 2 * t + 2));
}

/// Fail the first read of `endpoint` after the write, without retries.
fn lost_readback(endpoint: &str) -> Fault {
    Fault {
        endpoint: endpoint.into(),
        status: 400,
        count: 1,
        after_write: true,
        ..Fault::default()
    }
}

#[test]
fn metadata_readback_recovery_reads_without_sending() {
    let run = Run::new(Spec {
        update: 1,
        ..spec()
    });
    let (preview, _) = run.preview("new_writes");
    run.server
        .set_faults(vec![lost_readback(server::TODOIST_TASK)]);
    let (applied, _) = run.apply(&preview);
    assert_eq!(applied.counts["readback_pending"], 1);
    run.server.set_faults(Vec::new());

    // The updated task has an unresolved intent, so it is read individually.
    let capture = Capture::new(1, 1, 1);
    let (preview, traffic) = run.preview("recovery");
    assert_eq!(requests(&traffic), capture.requests());
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block, None);
    let (n, t) = capture.requests();
    assert_eq!(requests(&traffic), (2 * n, 2 * t + 1));
    assert_eq!(traffic.writes_arrived, 0);
}

#[test]
fn todoist_completion_recovery_adds_an_observation_to_every_capture() {
    let run = Run::new(Spec {
        complete_todoist: 1,
        ..spec()
    });
    let (preview, _) = run.preview("new_writes");
    run.server
        .set_faults(vec![lost_readback(server::TODOIST_TASK)]);
    let (applied, _) = run.apply(&preview);
    assert_eq!(applied.counts["readback_pending"], 1);
    run.server.set_faults(Vec::new());

    let capture = Capture::new(1, 0, 1).requests();
    let observation = (2, 4);
    let (preview, traffic) = run.preview("recovery");
    assert_eq!(requests(&traffic), add(&[capture, observation]));
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block, None);
    assert_eq!(
        requests(&traffic),
        add(&[capture, observation, observation, observation])
    );
    assert_eq!(traffic.writes_arrived, 0);
}

#[test]
fn notion_completion_recovery_reads_without_a_second_patch() {
    let run = Run::new(Spec {
        complete_notion: 1,
        ..spec()
    });
    let (preview, _) = run.preview("new_writes");
    run.server
        .set_faults(vec![lost_readback(server::NOTION_PAGE)]);
    let (applied, _) = run.apply(&preview);
    assert_eq!(applied.counts["readback_pending"], 1);
    run.server.set_faults(Vec::new());

    let capture = Capture {
        writer: true,
        ..Capture::new(1, 0, 1)
    }
    .requests();
    let observation = (3, 4);
    let (preview, traffic) = run.preview("recovery");
    assert_eq!(requests(&traffic), add(&[capture, observation]));
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block, None);
    assert_eq!(
        requests(&traffic),
        add(&[capture, observation, observation, observation])
    );
    assert_eq!(traffic.writes_arrived, 0);
}

#[test]
fn rate_limits_and_timeouts_are_counted_as_arrivals_and_retries() {
    // The permanent candidate keeps the completed bindings observed.
    let rate_limited = |retry_after| {
        Run::new(Spec {
            completed: 3,
            permanent_candidates: 1,
            faults: vec![Fault {
                endpoint: server::TODOIST_TASK.into(),
                status: 429,
                retry_after: Some(retry_after),
                count: 1,
                ..Fault::default()
            }],
            ..spec()
        })
    };
    let capture = Capture::new(4, 1, 4);
    let (_, traffic) = rate_limited(0).preview("unchanged");
    assert_eq!(traffic.todoist_requests, capture.todoist() + 1);
    assert_eq!((traffic.retries, traffic.failed_responses), (1, 1));
    // Over the five second budget there is no retry, and the capture ends at
    // the first individual read: account, project, list and that one.
    let (outcome, traffic) = rate_limited(6).step(Op::Preview);
    assert_eq!(
        outcome.block.as_deref(),
        Some("Metadata(Todoist(RateLimited))")
    );
    assert_eq!(outcome.hash, None);
    assert_eq!((traffic.todoist_requests, traffic.retries), (4, 0));

    // A held connection exceeds the client timeout and is retried once.
    let run = Run::new(Spec {
        completed: 1,
        permanent_candidates: 1,
        client_timeout_ms: 2_000,
        faults: vec![Fault {
            endpoint: server::TODOIST_TASK.into(),
            hold_ms: 3_000,
            count: 1,
            ..Fault::default()
        }],
        ..spec()
    });
    let (preview, traffic) = run.preview("unchanged");
    assert_eq!(traffic.individual_gets, 3);
    assert_eq!(traffic.retries, 1);
    assert_eq!(preview.counts["held"], 1);
}

#[test]
fn a_rate_limited_notion_query_aborts_the_capture_after_three_attempts() {
    let run = Run::new(Spec {
        unchanged: 1,
        faults: vec![Fault {
            endpoint: server::NOTION_QUERY.into(),
            status: 429,
            retry_after: Some(0),
            count: 3,
            ..Fault::default()
        }],
        ..spec()
    });
    let (outcome, traffic) = run.step(Op::Preview);
    assert!(outcome.block.unwrap().contains("RateLimited"));
    assert_eq!(traffic.by_endpoint[server::NOTION_QUERY], 3);
    assert_eq!((traffic.retries, outcome.notion_retries), (2, 2));
    assert_eq!(traffic.by_endpoint.get(server::TODOIST_LIST), None);
}
