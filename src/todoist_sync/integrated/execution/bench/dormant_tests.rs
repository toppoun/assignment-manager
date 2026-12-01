//! Phase 3E-5E-5A: dormancy across a whole dry-run and apply, on the synthetic
//! server only.

use super::faults::{Group, page_id, task_id};
use super::runner::Outcome;
use super::*;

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

    fn preview(&self) -> (Outcome, Traffic) {
        let (outcome, traffic) = self.step(Op::Preview);
        assert_eq!(outcome.block, None);
        assert_eq!(traffic.writes_arrived, 0);
        (outcome, traffic)
    }

    fn apply(&self, preview: &Outcome) -> (Outcome, Traffic) {
        self.step(Op::Apply {
            hash: preview.hash.clone().unwrap(),
        })
    }

    fn database(&self) -> Vec<u8> {
        fs::read(self.dataset.directory.path().join(DATABASE_NAME)).unwrap()
    }

    /// The Notion query answer after `edit`, injected from the first write on.
    fn change_notion_after_first_write(&self, edit: impl FnOnce(&mut server::World)) {
        let mut world = self.server.world();
        edit(&mut world);
        self.server.set_faults(vec![Fault {
            endpoint: server::NOTION_QUERY.into(),
            path: Some(format!(
                "{}/query",
                notion_mock::target().assignments_data_source_id
            )),
            status: 200,
            body: Some(json!({
                "object":"list","results":world.pages.values().collect::<Vec<_>>(),
                "has_more":false,"next_cursor":null
            })),
            after_write: true,
            count: usize::MAX,
            ..Fault::default()
        }]);
    }
}

fn complete_in_notion(world: &mut server::World, page: &str) {
    world.pages.get_mut(page).unwrap()["properties"]["状態"]["status"] =
        json!({"id":"done","name":"完了"});
}

fn count(outcome: &Outcome, name: &str) -> usize {
    outcome.counts.get(name).copied().unwrap_or(0)
}

fn dormant_spec() -> Spec {
    Spec {
        unchanged: 3,
        completed: 5,
        missing: 2,
        moved: 2,
        ..Spec::default()
    }
}

#[test]
fn an_unchanged_cycle_reads_no_completed_binding_and_confirms_none() {
    let run = Run::new(dormant_spec());
    let before = run.database();
    let (first, traffic) = run.preview();
    assert_eq!(first.dormancy, Some(true));
    assert_eq!(first.phase.as_deref(), Some("unchanged"));
    // Gone and moved tasks are not read either, so they are not held.
    assert_eq!((traffic.individual_gets, traffic.todoist_requests), (0, 3));
    assert_eq!(
        (count(&first, "dormant"), count(&first, "unchanged")),
        (9, 3)
    );
    assert_eq!(count(&first, "held"), 0);

    let (second, _) = run.preview();
    assert_eq!(second.hash, first.hash);
    let (applied, traffic) = run.apply(&first);
    assert_eq!(applied.block, None);
    assert_eq!(
        (count(&applied, "dormant"), count(&applied, "unchanged")),
        (9, 3)
    );
    assert_eq!(count(&applied, "confirmed") + count(&applied, "held"), 0);
    assert_eq!((traffic.individual_gets, traffic.writes_arrived), (0, 0));
    assert_eq!(run.database(), before);
}

#[test]
fn metadata_writes_and_their_own_intents_keep_dormancy() {
    let run = Run::new(Spec {
        unchanged: 1,
        completed: 5,
        create: 1,
        update: 2,
        ..Spec::default()
    });
    let (preview, _) = run.preview();
    assert_eq!(
        (preview.dormancy, count(&preview, "dormant")),
        (Some(true), 5)
    );
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block, None);
    assert_eq!(count(&applied, "confirmed"), 3);
    // Only the readbacks and the new binding's own baseline are individual
    // reads: no completed binding is read by any capture of the run.
    assert_eq!(traffic.captures, 5);
    let readbacks = 3;
    let created_reread = 3;
    assert_eq!(traffic.individual_gets, readbacks + created_reread);
    let (after, traffic) = run.preview();
    assert_eq!(after.phase.as_deref(), Some("unchanged"));
    assert_eq!((count(&after, "dormant"), traffic.individual_gets), (5, 0));
}

#[test]
fn a_run_with_a_completion_stays_without_dormancy_until_it_ends() {
    let spec = Spec {
        completed: 3,
        create: 1,
        complete_todoist: 1,
        ..Spec::default()
    };
    let run = Run::new(spec.clone());
    let (preview, traffic) = run.preview();
    assert_eq!(preview.dormancy, Some(false));
    // The same reads as without dormancy: three completed and the candidate.
    assert_eq!(
        (traffic.individual_gets, count(&preview, "dormant")),
        (4, 0)
    );
    let (applied, _) = run.apply(&preview);
    assert_eq!(applied.block, None, "{applied:?}");
    assert_eq!(count(&applied, "confirmed"), 2);
    // The next command decides again, and the completion is dormant too.
    let (after, traffic) = run.preview();
    assert_eq!(after.dormancy, Some(true));
    assert_eq!((count(&after, "dormant"), traffic.individual_gets), (4, 0));

    // Control: without the latch the run's own completion becomes dormant in
    // the last capture, which then looks like an outside change.
    let run = Run::new(spec);
    let (preview, _) = run.preview();
    crate::todoist_sync::integrated::execution::UNLATCHED.set(true);
    let (applied, _) = run.apply(&preview);
    crate::todoist_sync::integrated::execution::UNLATCHED.set(false);
    assert_eq!(applied.block.as_deref(), Some("PlanChanged"));
    assert_eq!(count(&applied, "confirmed"), 2);
}

#[test]
fn several_completions_in_one_run_need_no_new_preview_in_between() {
    let run = Run::new(Spec {
        completed: 3,
        complete_todoist: 2,
        complete_notion: 2,
        create: 1,
        update: 1,
        ..Spec::default()
    });
    let (preview, _) = run.preview();
    assert_eq!(preview.dormancy, Some(false));
    let (applied, _) = run.apply(&preview);
    assert_eq!(applied.block, None, "{applied:?}");
    assert_eq!(count(&applied, "confirmed"), 6);
}

#[test]
fn a_candidate_of_a_disabled_direction_keeps_dormancy_and_stays_held() {
    let run = Run::new(Spec {
        completed: 3,
        complete_todoist: 1,
        to_todoist: false,
        ..Spec::default()
    });
    let (preview, traffic) = run.preview();
    assert_eq!(preview.dormancy, Some(true));
    assert_eq!(
        (count(&preview, "dormant"), traffic.individual_gets),
        (3, 1)
    );
    assert_eq!(preview.held["DirectionDisabled"], 1);
    assert_eq!(count(&preview, "complete_todoist"), 0);
}

#[test]
fn a_candidate_appearing_after_the_review_stops_before_any_write() {
    let spec = Spec {
        unchanged: 2,
        completed: 3,
        update: 1,
        ..Spec::default()
    };
    let run = Run::new(spec.clone());
    let (preview, _) = run.preview();
    assert_eq!(preview.dormancy, Some(true));
    let page = page_id(&spec, Group::Unchanged, 0);
    run.server.edit(|world| complete_in_notion(world, &page));
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block.as_deref(), Some("PlanChanged"));
    assert_eq!(traffic.writes_arrived, 0);
    // The apply observed everything once the candidate existed.
    assert_eq!(traffic.individual_gets, 4);
}

#[test]
fn a_candidate_appearing_mid_apply_stops_the_remaining_writes() {
    let spec = Spec {
        unchanged: 2,
        completed: 3,
        update: 2,
        ..Spec::default()
    };
    let run = Run::new(spec.clone());
    let (preview, _) = run.preview();
    let page = page_id(&spec, Group::Unchanged, 0);
    run.change_notion_after_first_write(|world| complete_in_notion(world, &page));
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block.as_deref(), Some("PlanChanged"));
    assert_eq!(
        (
            count(&applied, "confirmed"),
            count(&applied, "not_executed")
        ),
        (1, 1)
    );
    // The new candidate was never sent.
    assert_eq!(traffic.writes_arrived, 1);
    assert!(run.server.world().tasks[&task_id(&spec, Group::Unchanged, 0)]["checked"] == false);
}

#[test]
fn an_unresolved_intent_observes_every_binding_through_its_recovery() {
    let spec = Spec {
        completed: 3,
        missing: 1,
        unresolved: 1,
        ..Spec::default()
    };
    let run = Run::new(spec);
    let (preview, traffic) = run.preview();
    assert_eq!(preview.phase.as_deref(), Some("recovery"));
    assert_eq!(preview.dormancy, Some(false));
    assert_eq!(
        (count(&preview, "dormant"), traffic.individual_gets),
        (0, 5)
    );
    let (applied, traffic) = run.apply(&preview);
    assert_eq!(applied.block, None);
    assert_eq!(traffic.captures, 2);
    // Both captures and the readback.
    assert_eq!(traffic.individual_gets, 2 * 5 + 1);
    let (after, traffic) = run.preview();
    assert_eq!(after.dormancy, Some(true));
    assert_eq!((count(&after, "dormant"), traffic.individual_gets), (4, 0));
}

#[test]
fn a_local_state_apply_uses_the_same_decision_as_its_preview() {
    let run = Run::new(Spec {
        completed: 3,
        baseline_pending: 2,
        ..Spec::default()
    });
    let (preview, traffic) = run.preview();
    assert_eq!(preview.phase.as_deref(), Some("local_state"));
    assert_eq!(
        (preview.dormancy, count(&preview, "dormant")),
        (Some(true), 3)
    );
    assert_eq!(traffic.individual_gets, 2);
    let (applied, _) = run.apply(&preview);
    assert_eq!(applied.block, None);
    assert_eq!(count(&applied, "baseline_confirmed"), 2);
    assert_eq!(count(&applied, "dormant"), 3);
    assert_eq!(run.preview().0.phase.as_deref(), Some("unchanged"));
}

/// The immutable columns of every completion intent, plus the saved state.
fn completion_intents(run: &Run) -> Vec<(Vec<String>, String)> {
    let connection = rusqlite::Connection::open_with_flags(
        run.dataset.directory.path().join(DATABASE_NAME),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut statement = connection
        .prepare(
            "SELECT uuid, page_id, task_id, operation_json, approval_json, before_json,
                    prepared_at, state FROM completion_intents ORDER BY uuid",
        )
        .unwrap();
    statement
        .query_map([], |row| {
            let columns = (0..7)
                .map(|index| row.get(index))
                .collect::<Result<_, _>>()?;
            Ok((columns, row.get(7)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// A completion intent carries its own approval, which names no integrated
/// policy or plan version. Only the recovery scope is granted here, as when
/// every write grant is stale after the update.
#[test]
fn saved_completion_intents_recover_unchanged_with_only_the_recovery_scope() {
    use crate::todoist_sync::integrated::ApprovalScope;

    for (spec, endpoint, scope) in [
        (
            Spec {
                completed: 2,
                complete_todoist: 1,
                ..Spec::default()
            },
            server::TODOIST_TASK,
            ApprovalScope::TodoistCompletionRecovery,
        ),
        (
            Spec {
                completed: 2,
                complete_notion: 1,
                ..Spec::default()
            },
            server::NOTION_PAGE,
            ApprovalScope::NotionCompletionRecovery,
        ),
    ] {
        let run = Run::new(spec);
        let (preview, _) = run.preview();
        run.server.set_faults(vec![Fault {
            endpoint: endpoint.into(),
            status: 400,
            count: 1,
            after_write: true,
            ..Fault::default()
        }]);
        assert_eq!(count(&run.apply(&preview).0, "readback_pending"), 1);
        run.server.set_faults(Vec::new());
        let saved = completion_intents(&run);
        assert_eq!(saved.len(), 1);
        assert!(
            saved[0].0[4].contains("\"version\":2"),
            "{:?}",
            saved[0].0[4]
        );
        assert_ne!(saved[0].1, "confirmed");

        let start = run.server.log_len();
        runner::with_input(
            run.server.address,
            run.dataset.directory.path(),
            &run.spec,
            |input, _| {
                let review = preview_integrated(input).unwrap();
                assert_eq!(review.phase, IntegratedPhase::Recovery);
                assert!(!review.plan.dormancy.enabled);
                assert_eq!(review.required_scopes, BTreeSet::from([scope]));
                let report = apply_integrated_reviewed(input, &review.hash, |_, _| {
                    Some(BTreeSet::from([scope]))
                });
                assert_eq!(report.block, None);
            },
        );
        let traffic = Traffic::of(&run.server.log_since(start));
        assert_eq!(traffic.writes_arrived, 0, "{scope:?}");
        let after = completion_intents(&run);
        assert_eq!(after[0].0, saved[0].0, "{scope:?}");
        assert_eq!(after[0].1, "confirmed");
    }
}
