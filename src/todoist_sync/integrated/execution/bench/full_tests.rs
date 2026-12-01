//! Phase 3E-5E-5A: the full observation's classes, counts, budget, spacing and
//! deadline, on the synthetic server only.

use super::faults::{Group, page_id, task_id};
use super::*;
use crate::todoist_sync::integrated::execution::{
    FullObservationReport, FullObservationSettings, FullObservationStop, ObservationClass,
    observe_bounded,
};

use ObservationClass::*;

struct Run {
    spec: Spec,
    dataset: Dataset,
    server: Server,
}

/// No spacing and ample budgets, so that each test changes only what it checks.
fn unlimited() -> FullObservationSettings {
    FullObservationSettings {
        todoist_interval_ms: 0,
        ..FullObservationSettings::default()
    }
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

    fn database(&self) -> Vec<u8> {
        fs::read(self.dataset.directory.path().join(DATABASE_NAME)).unwrap()
    }

    fn observe_for(
        &self,
        settings: FullObservationSettings,
        deadline: Duration,
    ) -> (FullObservationReport, Traffic) {
        let before = self.database();
        let start = self.server.log_len();
        let report = runner::with_input(
            self.server.address,
            self.dataset.directory.path(),
            &self.spec,
            |input, _| observe_bounded(input, settings, deadline),
        )
        .unwrap();
        // A held or abandoned request may still be arriving.
        let traffic = Traffic::of(&self.server.log_since(start));
        assert_eq!(traffic.writes_arrived, 0);
        assert_eq!(self.database(), before);
        // Every arrival was counted and stayed within its budget.
        assert!(traffic.todoist_requests <= report.todoist_attempts);
        assert!(traffic.notion_requests <= report.notion_attempts);
        assert!(report.todoist_attempts <= settings.max_todoist_requests);
        assert!(report.notion_attempts <= settings.max_notion_requests);
        let by_class = report.by_class();
        let count = |class| by_class.get(&class).copied().unwrap_or(0);
        assert_eq!(by_class.values().sum::<usize>(), report.bindings.len());
        assert!(count(ReadFailed) + count(NotRead) + report.anomalies() <= report.bindings.len());
        (report, traffic)
    }

    fn observe(&self, settings: FullObservationSettings) -> (FullObservationReport, Traffic) {
        self.observe_for(settings, Duration::from_secs(60))
    }
}

fn classes(
    report: &FullObservationReport,
    page: &str,
) -> (ObservationClass, Vec<ObservationClass>) {
    let row = report
        .bindings
        .iter()
        .find(|row| row.page_id == page)
        .unwrap();
    (row.class, row.flags.clone())
}

#[test]
fn every_binding_takes_its_highest_class_and_lists_the_others() {
    let spec = Spec {
        unchanged: 2,
        completed: 8,
        missing: 1,
        moved: 1,
        update: 1,
        ..Spec::default()
    };
    let run = Run::new(spec.clone());
    let task = |group, index| task_id(&spec, group, index);
    let page = |group, index| page_id(&spec, group, index);
    run.server.edit(|world| {
        use Group::Completed;
        let mut edit = |index, change: &dyn Fn(&mut Value)| {
            change(world.tasks.get_mut(&task(Completed, index)).unwrap());
        };
        edit(1, &|row| row["is_deleted"] = json!(true));
        // Reopened in another project.
        edit(2, &|row| {
            row["project_id"] = json!("OtherProject");
            row["checked"] = json!(false);
            row["completed_at"] = Value::Null;
        });
        // Reopened in this project, so listed again.
        edit(3, &|row| {
            row["checked"] = json!(false);
            row["completed_at"] = Value::Null;
        });
        // Reopened in Notion.
        let reopened = world.pages.get_mut(&page(Completed, 4)).unwrap();
        reopened["properties"]["状態"]["status"] = json!({"id":"todo","name":"未着手"});
        world.pages.remove(&page(Completed, 5));
        // Held: a Notion completion of a recurring task is never agreed.
        let recurring = world.tasks.get_mut(&task(Completed, 6)).unwrap();
        recurring["due"] = json!({"date":"2026-12-01","is_recurring":true});
    });
    let contradicting = {
        let mut row = run.server.world().tasks[&task(Group::Completed, 7)].clone();
        row["checked"] = json!(false);
        row["completed_at"] = Value::Null;
        row
    };
    run.server.set_faults(vec![
        Fault {
            endpoint: server::TODOIST_TASK.into(),
            path: Some(format!("/tasks/{}", task(Group::Completed, 7))),
            status: 200,
            body: Some(contradicting),
            count: usize::MAX,
            ..Fault::default()
        },
        Fault {
            endpoint: server::TODOIST_TASK.into(),
            path: Some(format!("/tasks/{}", task(Group::Completed, 0))),
            status: 503,
            count: usize::MAX,
            ..Fault::default()
        },
    ]);
    let (report, traffic) = run.observe(unlimited());
    let of = |group, index| classes(&report, &page(group, index));
    use Group::{Completed, Missing, Moved as MovedGroup, Unchanged, Update};
    assert_eq!(of(Completed, 0), (ReadFailed, vec![]));
    assert_eq!(of(Completed, 1), (Deleted, vec![]));
    assert_eq!(of(Completed, 2), (Moved, vec![Reopened]));
    assert_eq!(of(Completed, 3), (Reopened, vec![]));
    assert_eq!(of(Completed, 4), (Reopened, vec![]));
    assert_eq!(of(Completed, 5), (NotionMissing, vec![]));
    assert_eq!(of(Completed, 6).0, Held);
    // The contradicting answer also reads as open, which stays visible.
    assert_eq!(of(Completed, 7), (Conflict, vec![Reopened]));
    assert_eq!(of(Missing, 0), (NotFound, vec![]));
    assert_eq!(of(MovedGroup, 0), (Moved, vec![]));
    assert_eq!(of(Unchanged, 0), (Consistent, vec![]));
    assert_eq!(of(Update, 0), (PendingSync, vec![]));
    assert!(!report.complete());
    assert_eq!(report.stop, None);
    assert_eq!(report.bindings.len(), 13);
    // Three attempts for the failing read, one for each other read.
    assert_eq!(traffic.by_endpoint[server::TODOIST_TASK], 10 + 2);
}

#[test]
fn a_clean_store_is_consistent_and_counts_its_dormancy_candidates() {
    let spec = Spec {
        unchanged: 2,
        completed: 4,
        ..Spec::default()
    };
    let run = Run::new(spec);
    let (report, traffic) = run.observe(unlimited());
    assert!(report.complete());
    assert_eq!(report.anomalies(), 0);
    assert_eq!(report.by_class()[&Consistent], 6);
    assert_eq!(report.dormancy_candidates, Some(4));
    assert_eq!((traffic.individual_gets, report.todoist_attempts), (4, 7));
    assert_eq!(report.todoist_planned, Some(7));
    assert_eq!(report.notion_attempts, traffic.notion_requests);
}

#[test]
fn a_task_gone_from_the_endpoint_is_reported_without_stopping_normal_cycles() {
    let run = Run::new(Spec {
        missing: 3,
        ..Spec::default()
    });
    let (report, _) = run.observe(unlimited());
    // Reported as not found, never as deleted.
    assert_eq!(report.by_class(), BTreeMap::from([(NotFound, 3)]));
    assert!(report.complete());
}

#[test]
fn an_insufficient_budget_sends_no_individual_read() {
    let run = Run::new(Spec {
        completed: 5,
        ..Spec::default()
    });
    // Account, project and list leave two for five individual reads.
    let (report, traffic) = run.observe(FullObservationSettings {
        max_todoist_requests: 5,
        ..unlimited()
    });
    assert_eq!(report.stop, Some(FullObservationStop::BudgetInsufficient));
    assert_eq!(report.todoist_planned, Some(8));
    assert_eq!(traffic.individual_gets, 0);
    assert_eq!(report.by_class(), BTreeMap::from([(NotRead, 5)]));
    assert_eq!(report.dormancy_candidates, Some(5));

    // The shared reads themselves run out.
    for settings in [
        FullObservationSettings {
            max_todoist_requests: 2,
            ..unlimited()
        },
        FullObservationSettings {
            max_notion_requests: 2,
            ..unlimited()
        },
    ] {
        let (report, traffic) = run.observe(settings);
        assert_eq!(report.stop, Some(FullObservationStop::BudgetInsufficient));
        assert_eq!(report.by_class(), BTreeMap::from([(NotRead, 5)]));
        assert_eq!(report.dormancy_candidates, None);
        assert_eq!(traffic.individual_gets, 0);
        assert!(!report.complete());
    }
}

#[test]
fn retries_spend_the_budget_and_the_rest_stays_unread() {
    let spec = Spec {
        completed: 4,
        ..Spec::default()
    };
    let run = Run::new(spec.clone());
    run.server.set_faults(vec![Fault {
        endpoint: server::TODOIST_TASK.into(),
        path: Some(format!("/tasks/{}", task_id(&spec, Group::Completed, 0))),
        status: 503,
        count: 2,
        ..Fault::default()
    }]);
    // Exactly the planned number: the two retries leave two bindings unread.
    let (report, traffic) = run.observe(FullObservationSettings {
        max_todoist_requests: 7,
        ..unlimited()
    });
    assert_eq!(report.stop, Some(FullObservationStop::BudgetExhausted));
    assert_eq!(traffic.todoist_requests, 7);
    assert_eq!(
        report.by_class(),
        BTreeMap::from([(Consistent, 2), (NotRead, 2)])
    );
}

#[test]
fn a_read_cut_by_the_budget_after_sending_is_failed_rather_than_unread() {
    let spec = Spec {
        completed: 1,
        ..Spec::default()
    };
    let run = Run::new(spec);
    run.server.set_faults(vec![Fault {
        endpoint: server::TODOIST_TASK.into(),
        status: 503,
        count: usize::MAX,
        ..Fault::default()
    }]);
    let (report, traffic) = run.observe(FullObservationSettings {
        max_todoist_requests: 4,
        ..unlimited()
    });
    assert_eq!(traffic.individual_gets, 1);
    assert_eq!(report.by_class(), BTreeMap::from([(ReadFailed, 1)]));
    assert_eq!(report.stop, Some(FullObservationStop::BudgetExhausted));
}

#[test]
fn a_lasting_rate_limit_stops_the_remaining_reads() {
    for (retry_after, attempts) in [(0, 3), (6, 1)] {
        let spec = Spec {
            completed: 4,
            ..Spec::default()
        };
        let run = Run::new(spec.clone());
        run.server.set_faults(vec![Fault {
            endpoint: server::TODOIST_TASK.into(),
            path: Some(format!("/tasks/{}", task_id(&spec, Group::Completed, 1))),
            status: 429,
            retry_after: Some(retry_after),
            count: usize::MAX,
            ..Fault::default()
        }]);
        let (report, traffic) = run.observe(unlimited());
        assert_eq!(report.stop, Some(FullObservationStop::RateLimited));
        assert_eq!(report.retry_after, Some(Duration::from_secs(retry_after)));
        assert_eq!(traffic.individual_gets, 1 + attempts);
        assert_eq!(
            report.by_class(),
            BTreeMap::from([(Consistent, 1), (ReadFailed, 1), (NotRead, 2)])
        );
        assert!(!report.bindings.iter().any(|row| row.class == NotFound));
    }
}

#[test]
fn the_spacing_also_applies_to_retries() {
    let run = Run::new(Spec {
        completed: 2,
        faults: vec![Fault {
            endpoint: server::TODOIST_TASK.into(),
            status: 503,
            count: 1,
            ..Fault::default()
        }],
        ..Spec::default()
    });
    let interval = Duration::from_millis(120);
    let started = Instant::now();
    let (report, _) = run.observe(FullObservationSettings {
        todoist_interval_ms: 120,
        ..unlimited()
    });
    assert_eq!(report.todoist_attempts, 6);
    assert!(started.elapsed() >= 5 * interval);
    assert!(report.complete());
}

#[test]
fn no_request_starts_after_the_deadline() {
    let run = Run::new(Spec {
        completed: 40,
        ..Spec::default()
    });
    let (report, traffic) = run.observe_for(unlimited(), Duration::ZERO);
    assert_eq!(report.stop, Some(FullObservationStop::DeadlineExceeded));
    assert_eq!((report.todoist_attempts, report.notion_attempts), (0, 0));
    assert_eq!(traffic.todoist_requests + traffic.notion_requests, 0);
    assert_eq!(report.by_class(), BTreeMap::from([(NotRead, 40)]));

    // Spacing of 100 ms over a one second deadline ends well before all reads.
    let deadline = Duration::from_secs(1);
    let started = Instant::now();
    let (report, traffic) = run.observe_for(
        FullObservationSettings {
            todoist_interval_ms: 100,
            ..unlimited()
        },
        deadline,
    );
    assert!(started.elapsed() < deadline + Duration::from_secs(2));
    assert_eq!(report.stop, Some(FullObservationStop::DeadlineExceeded));
    assert!(traffic.individual_gets < 10);
    assert!(report.by_class()[&NotRead] >= 30);
}

#[test]
fn a_held_response_is_bounded_by_the_deadline() {
    let run = Run::new(Spec {
        completed: 3,
        faults: vec![Fault {
            endpoint: server::TODOIST_TASK.into(),
            hold_ms: 20_000,
            count: usize::MAX,
            ..Fault::default()
        }],
        ..Spec::default()
    });
    let started = Instant::now();
    let (report, _) = run.observe_for(unlimited(), Duration::from_secs(1));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(
        report.by_class(),
        BTreeMap::from([(ReadFailed, 1), (NotRead, 2)])
    );
    assert_eq!(report.stop, Some(FullObservationStop::DeadlineExceeded));
}

#[test]
fn ancestors_and_pages_are_counted_by_the_same_gate() {
    let run = Run::new(Spec {
        courses: 5,
        unchanged: 7,
        completed: 2,
        complete_notion: 1,
        ancestors: 3,
        notion_page_size: 3,
        todoist_page_size: 3,
        ..Spec::default()
    });
    let (report, traffic) = run.observe(unlimited());
    // Without faults every attempt arrives, whatever the endpoint.
    assert_eq!(report.todoist_attempts, traffic.todoist_requests);
    assert_eq!(report.notion_attempts, traffic.notion_requests);
    assert_eq!(traffic.individual_gets, 3 + 3);
    assert_eq!(traffic.by_endpoint[server::TODOIST_LIST], 3);
    // The estimate reserves fifty ancestors for the one candidate.
    assert_eq!(report.todoist_planned, Some(2 + 3 + 3 + 50));
}

/// A failure of the shared reads is that of a normal capture: no report, and
/// no individual read. Its Retry-After is not passed on yet (5E-5B).
#[test]
fn a_failed_shared_read_ends_without_a_report() {
    for (endpoint, status) in [(server::TODOIST_LIST, 429), (server::TODOIST_LIST, 503)] {
        let run = Run::new(Spec {
            completed: 3,
            faults: vec![Fault {
                endpoint: endpoint.into(),
                status,
                retry_after: Some(0),
                count: usize::MAX,
                ..Fault::default()
            }],
            ..Spec::default()
        });
        let start = run.server.log_len();
        let result = runner::with_input(
            run.server.address,
            run.dataset.directory.path(),
            &run.spec,
            |input, _| observe_bounded(input, unlimited(), Duration::from_secs(60)),
        );
        assert!(result.is_err(), "{status}");
        let traffic = Traffic::of(&run.server.log_since(start));
        assert_eq!(traffic.individual_gets, 0);
        assert_eq!(traffic.by_endpoint[endpoint], 3);
    }
}

#[test]
fn an_unanswered_ancestor_leaves_its_binding_unconfirmed() {
    for (status, stop) in [(503, None), (429, Some(FullObservationStop::RateLimited))] {
        let spec = Spec {
            complete_notion: 1,
            ancestors: 2,
            ..Spec::default()
        };
        let run = Run::new(spec.clone());
        let task = task_id(&spec, Group::CompleteNotion, 0);
        run.server.set_faults(vec![Fault {
            endpoint: server::TODOIST_TASK.into(),
            path: Some(format!("/tasks/{task}Parent1")),
            status,
            retry_after: (status == 429).then_some(0),
            count: usize::MAX,
            ..Fault::default()
        }]);
        let (report, _) = run.observe(unlimited());
        assert_eq!(
            report.by_class(),
            BTreeMap::from([(ReadFailed, 1)]),
            "{status}"
        );
        assert_eq!(report.anomalies(), 0);
        assert_eq!(report.stop, stop);
        assert!(!report.complete());
    }
    // An ancestor that is gone is an answer: held, as in a normal capture.
    let spec = Spec {
        complete_notion: 1,
        ancestors: 1,
        ..Spec::default()
    };
    let run = Run::new(spec.clone());
    let task = task_id(&spec, Group::CompleteNotion, 0);
    run.server.edit(|world| {
        world.tasks.remove(&format!("{task}Parent0"));
    });
    let (report, _) = run.observe(unlimited());
    assert_eq!(report.by_class(), BTreeMap::from([(Held, 1)]));
    assert!(report.complete());
}

#[test]
fn a_delay_that_a_retry_satisfied_is_not_reported() {
    let run = Run::new(Spec {
        completed: 1,
        faults: vec![
            Fault {
                endpoint: server::NOTION_QUERY.into(),
                status: 429,
                retry_after: Some(1),
                count: 1,
                ..Fault::default()
            },
            Fault {
                endpoint: server::TODOIST_TASK.into(),
                status: 429,
                retry_after: Some(0),
                count: 1,
                ..Fault::default()
            },
        ],
        ..Spec::default()
    });
    let (report, _) = run.observe(unlimited());
    assert!(report.complete());
    assert_eq!(report.retry_after, None);
}

#[test]
fn settings_outside_their_ranges_are_refused_before_any_request() {
    let run = Run::new(Spec {
        completed: 1,
        ..Spec::default()
    });
    let result = runner::with_input(
        run.server.address,
        run.dataset.directory.path(),
        &run.spec,
        |input, _| {
            crate::todoist_sync::integrated::execution::observe_full(
                input,
                FullObservationSettings {
                    deadline_seconds: u64::MAX,
                    ..FullObservationSettings::default()
                },
            )
        },
    );
    assert!(matches!(
        result,
        Err(crate::todoist_sync::integrated::execution::IntegratedBlock::InvalidSettings)
    ));
    assert_eq!(run.server.log_len(), 0);
}

/// Observe with a fresh set of clients and keep the Todoist limit they saw.
fn limited_run(
    run: &Run,
) -> (
    Result<FullObservationReport, crate::todoist_sync::integrated::execution::IntegratedBlock>,
    Option<crate::RateLimit>,
) {
    runner::with_input(
        run.server.address,
        run.dataset.directory.path(),
        &run.spec,
        |input, _| {
            let record = input.metadata.todoist.rate_limit_record();
            let report = observe_bounded(input, unlimited(), Duration::from_secs(60));
            (report, record.get())
        },
    )
}

fn rate_limit(endpoint: &str, path: Option<String>, retry_after: Option<u64>) -> Fault {
    Fault {
        endpoint: endpoint.into(),
        path,
        status: 429,
        retry_after,
        count: usize::MAX,
        ..Fault::default()
    }
}

#[test]
fn a_limit_on_a_shared_read_keeps_its_delay() {
    let run = Run::new(Spec {
        completed: 2,
        ..Spec::default()
    });
    run.server
        .set_faults(vec![rate_limit(server::TODOIST_LIST, None, Some(30))]);
    let (report, limit) = limited_run(&run);
    assert_eq!(
        report.err(),
        Some(
            crate::todoist_sync::integrated::execution::IntegratedBlock::Metadata(
                crate::todoist_sync::apply::RunBlock::Todoist(
                    crate::todoist::TodoistError::RateLimited
                )
            )
        )
    );
    assert_eq!(limit.unwrap().retry_after, Some(Duration::from_secs(30)));
}

/// The reported delay is that of the limit that stopped the run, not of one a
/// retry got past.
#[test]
fn only_the_stopping_limit_gives_the_delay() {
    let spec = Spec {
        completed: 3,
        ..Spec::default()
    };
    let path = |index| {
        Some(format!(
            "/tasks/{}",
            task_id(&spec, Group::Completed, index)
        ))
    };
    let run = Run::new(spec.clone());
    run.server.set_faults(vec![
        Fault {
            count: 1,
            ..rate_limit(server::TODOIST_TASK, path(0), Some(1))
        },
        rate_limit(server::TODOIST_TASK, path(1), None),
    ]);
    let (report, _) = limited_run(&run);
    let report = report.unwrap();
    assert_eq!(report.stop, Some(FullObservationStop::RateLimited));
    assert_eq!(report.retry_after, None);
    assert_eq!(report.by_class()[&ReadFailed], 1);
    assert_eq!(report.by_class()[&NotRead], 1);
}

/// A section that could not be read leaves its binding unconfirmed.
#[test]
fn an_unanswered_section_read_is_not_a_confirmed_binding() {
    for (status, retry_after) in [(503, None), (429, Some(30))] {
        let spec = Spec {
            unchanged: 1,
            complete_todoist: 2,
            ..Spec::default()
        };
        let run = Run::new(spec.clone());
        let task = task_id(&spec, Group::CompleteTodoist, 0);
        run.server.edit(|world| {
            world.tasks.get_mut(&task).unwrap()["section_id"] = json!("SectionA");
        });
        run.server.set_faults(vec![Fault {
            status,
            ..rate_limit(server::TODOIST_SECTION, None, retry_after)
        }]);
        let (report, _) = limited_run(&run);
        let report = report.unwrap();
        let page = page_id(&spec, Group::CompleteTodoist, 0);
        assert_eq!(classes(&report, &page).0, ReadFailed, "{status}");
        assert!(!report.complete());
        if status == 429 {
            assert_eq!(report.stop, Some(FullObservationStop::RateLimited));
            assert_eq!(report.retry_after, Some(Duration::from_secs(30)));
        } else {
            assert_eq!(report.stop, None);
            assert_eq!(report.by_class().get(&NotRead), None);
        }
    }
}
