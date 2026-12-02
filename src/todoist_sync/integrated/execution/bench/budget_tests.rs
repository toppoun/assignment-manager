//! Phase 3E-5E-5C: the local stage, safety limits and processing budgets.
//! Synthetic server only. Every `Session` step is also checked for safety: a
//! dry-run neither writes nor commits, and an apply never sends more remote
//! writes than its reviewed plan selected.

use super::faults::{BASE_WRITES, Group, Record, Session, budgeted, find, page_id, task_id};
use super::*;

use crate::todoist_sync::integrated::{
    BudgetKind, ProcessingBudget, Selection, defer,
    execution::{ExceededRevocationLimit, IntegratedApplyReport, UNPINNED_SELECTION},
    selection,
};

/// Completed bindings in the ordinary regression. None: completed bindings
/// only add individual GETs here, and the 100-binding measurement covers them.
const K: usize = 0;

/// The multi-cycle scenarios run one at a time: each drives many captures
/// against its own synthetic server, and together they would crowd the
/// loopback tests with tight deadlines elsewhere in the suite.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn scenario(name: &str) -> Session {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    find(name)(K)
}

/// One library command against a seeded synthetic remote.
struct Direct {
    spec: Spec,
    dataset: Dataset,
    server: Server,
}

impl Direct {
    fn new(spec: Spec) -> Self {
        let dataset = data::build(&spec);
        let server = Server::start(dataset.world.clone(), spec.behaviour());
        Self {
            spec,
            dataset,
            server,
        }
    }

    fn with_spec<T>(&self, spec: &Spec, run: impl FnOnce(IntegratedApplyInput<'_>) -> T) -> T {
        runner::with_input(
            self.server.address,
            self.dataset.directory.path(),
            spec,
            |input, _| run(input),
        )
    }

    fn preview(&self) -> IntegratedPreview {
        self.with_spec(&self.spec, |input| preview_integrated(input).unwrap())
    }

    fn apply(
        &self,
        hash: &IntegratedPlanHash,
        scopes: Option<BTreeSet<ApprovalScope>>,
    ) -> (IntegratedApplyReport, Traffic) {
        let start = self.server.log_len();
        let report = self.with_spec(&self.spec, |input| {
            apply_integrated_reviewed(input, hash, |_, preview| {
                Some(
                    scopes
                        .clone()
                        .unwrap_or_else(|| preview.required_scopes.clone()),
                )
            })
        });
        let traffic = Traffic::of(&self.server.log_since(start));
        assert_eq!(traffic.writes_duplicate, 0);
        (report, traffic)
    }

    fn database(&self) -> Vec<u8> {
        fs::read(self.dataset.directory.path().join(DATABASE_NAME)).unwrap()
    }
}

fn count(report: &IntegratedApplyReport, status: IntegratedStatus) -> usize {
    report
        .operations
        .iter()
        .filter(|operation| operation.status == status)
        .count()
}

fn deferred_pages(preview: &IntegratedPreview) -> Vec<(String, BudgetKind)> {
    preview
        .plan
        .entries
        .iter()
        .filter_map(|entry| match &entry.action {
            IntegratedAction::Deferred(deferral) => Some((entry.page_id.clone(), deferral.kind)),
            _ => None,
        })
        .collect()
}

fn kinds(preview: &IntegratedPreview) -> BTreeMap<BudgetKind, usize> {
    let mut kinds = BTreeMap::new();
    for entry in &preview.plan.entries {
        if let Some(kind) = BudgetKind::of(&entry.action) {
            *kinds.entry(kind).or_default() += 1;
        }
    }
    kinds
}

fn base() -> Spec {
    super::faults::base(K)
}

fn budget(
    create: Option<usize>,
    update: Option<usize>,
    to_todoist: Option<usize>,
    to_notion: Option<usize>,
) -> ProcessingBudget {
    ProcessingBudget {
        create,
        update,
        to_todoist,
        to_notion,
    }
}

// --- The local stage ----------------------------------------------------------

/// Revocation 1 and updates 2 with an update limit of 2: the removed label is
/// also an update candidate (3 > 2), but the revocation alone is within it.
fn remote_excess() -> Spec {
    Spec {
        courses: 1,
        unchanged: 1,
        update: 2,
        label_revocations: 1,
        limit_update: Some(2),
        ..Spec::default()
    }
}

#[test]
fn only_remote_excess_lets_the_local_stage_run_and_new_writes_stop() {
    let run = Direct::new(remote_excess());
    let preview = run.preview();
    assert_eq!(preview.phase, IntegratedPhase::LocalState);
    assert_eq!(preview.label_revocations.len(), 1);
    assert_eq!(preview.exceeded_revocation_limit, None);
    // The remote excess stays in the plan, its output and its hash.
    assert!(!preview.plan.within_limits());
    assert_eq!(
        preview.plan.exceeded_metadata_limits,
        [ExceededLimit::Update {
            planned: 3,
            limit: 2
        }]
    );
    assert!(preview.within_limits());
    assert_eq!(
        preview.required_scopes,
        BTreeSet::from([ApprovalScope::MetadataWrite])
    );
    let before = run.database();
    let (report, traffic) = run.apply(&preview.hash, None);
    assert_eq!(report.block, None);
    assert_eq!(report.phase, Some(IntegratedPhase::LocalState));
    assert_eq!(count(&report, IntegratedStatus::LabelsRevoked), 1);
    // The local stage sends nothing remote, and asks for a new preview.
    assert_eq!((traffic.writes_arrived, traffic.writes_applied), (0, 0));
    assert!(report.repreview_required);
    assert_ne!(run.database(), before);

    // The next cycle re-adds the label as a separate update, which with the
    // other two still exceeds the limit: no remote write and no local commit.
    let next = run.preview();
    assert_eq!(next.phase, IntegratedPhase::NewWrites);
    assert!(next.label_revocations.is_empty());
    assert_eq!(kinds(&next)[&BudgetKind::Update], 3);
    assert!(!next.within_limits());
    let before = run.database();
    let (report, traffic) = run.apply(&next.hash, None);
    assert_eq!(report.block, Some(IntegratedBlock::Limits));
    assert_eq!((traffic.writes_arrived, traffic.captures), (0, 1));
    assert_eq!(run.database(), before);
}

#[test]
fn revocations_over_the_update_limit_stop_the_local_stage() {
    let run = Direct::new(Spec {
        courses: 1,
        unchanged: 1,
        label_revocations: 3,
        baseline_pending: 2,
        limit_update: Some(2),
        ..Spec::default()
    });
    let preview = run.preview();
    assert_eq!(preview.phase, IntegratedPhase::LocalState);
    assert_eq!(
        preview.exceeded_revocation_limit,
        Some(ExceededRevocationLimit {
            planned: 3,
            limit: 2
        })
    );
    assert!(!preview.within_limits());
    let before = run.database();
    let (report, traffic) = run.apply(&preview.hash, None);
    assert_eq!(report.block, Some(IntegratedBlock::Limits));
    // Neither the revocations nor the baselines were written.
    assert_eq!(count(&report, IntegratedStatus::LabelsRevoked), 0);
    assert_eq!(count(&report, IntegratedStatus::BaselineConfirmed), 0);
    assert_eq!(traffic.writes_arrived, 0);
    assert_eq!(run.database(), before);
}

#[test]
fn baselines_are_not_counted_against_the_revocation_limit() {
    // Five baselines and one revocation with an update limit of 1.
    let run = Direct::new(Spec {
        courses: 1,
        unchanged: 1,
        label_revocations: 1,
        baseline_pending: 5,
        limit_update: Some(1),
        ..Spec::default()
    });
    let preview = run.preview();
    assert_eq!(preview.phase, IntegratedPhase::LocalState);
    assert_eq!(preview.exceeded_revocation_limit, None);
    let (report, traffic) = run.apply(&preview.hash, None);
    assert_eq!(report.block, None);
    assert_eq!(count(&report, IntegratedStatus::BaselineConfirmed), 5);
    assert_eq!(count(&report, IntegratedStatus::LabelsRevoked), 1);
    assert_eq!(traffic.writes_arrived, 0);
}

#[test]
fn baselines_alone_need_no_approval_and_revocations_need_metadata() {
    let run = Direct::new(remote_excess());
    let preview = run.preview();
    let before = run.database();
    let (report, traffic) = run.apply(&preview.hash, Some(BTreeSet::new()));
    assert_eq!(
        report.block,
        Some(IntegratedBlock::ApprovalMissing(BTreeSet::from([
            ApprovalScope::MetadataWrite
        ])))
    );
    assert_eq!(traffic.writes_arrived, 0);
    assert_eq!(run.database(), before);

    let baselines = Direct::new(Spec {
        unchanged: 1,
        baseline_pending: 2,
        update: 3,
        limit_update: Some(1),
        ..Spec::default()
    });
    let preview = baselines.preview();
    assert_eq!(preview.phase, IntegratedPhase::LocalState);
    assert!(preview.required_scopes.is_empty());
    let (report, traffic) = baselines.apply(&preview.hash, Some(BTreeSet::new()));
    assert_eq!(report.block, None);
    assert_eq!(count(&report, IntegratedStatus::BaselineConfirmed), 2);
    assert_eq!(traffic.writes_arrived, 0);
}

#[test]
fn a_changed_hash_stops_the_local_stage() {
    let run = Direct::new(remote_excess());
    let preview = run.preview();
    let other = run.with_spec(
        &Spec {
            limit_update: Some(1),
            ..run.spec.clone()
        },
        |input| preview_integrated(input).unwrap(),
    );
    assert_ne!(other.hash, preview.hash);
    let before = run.database();
    let (report, _) = run.apply(&other.hash, None);
    assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));
    assert_eq!(run.database(), before);
}

#[test]
fn revocation_then_readding_progresses_in_order_with_an_over_limit_cycle() {
    // 5E-3 `revocation-and-update-limit`: the local stage now runs, and the
    // new writes stop on the safety limit as intended.
    let session = scenario("revocation-and-update-limit");
    let applies = session.steps("apply");
    assert!(applies[0].phase_is("local_state"));
    assert_eq!(applies[0].count("labels_revoked"), 2);
    assert_eq!(applies[0].block, None);
    assert_eq!(applies[0].writes_arrived, 0);
    for apply in &applies[1..] {
        assert!(apply.blocked_by("Limits"), "{apply:?}");
        assert_eq!((apply.writes_arrived, apply.commits), (0, 0));
    }
}

// --- Processing budgets -------------------------------------------------------

fn mixed(budget: ProcessingBudget) -> Spec {
    Spec {
        create: 3,
        update: 3,
        complete_todoist: 3,
        complete_notion: 2,
        budget,
        ..base()
    }
}

#[test]
fn a_disabled_budget_plans_and_applies_as_before() {
    let plain = Direct::new(mixed(ProcessingBudget::default()));
    let preview = plain.preview();
    assert!(deferred_pages(&preview).is_empty());
    // A budget equal to every safety limit selects every candidate too.
    let full = plain.with_spec(
        &mixed(budget(Some(3), Some(3), Some(3), Some(2))),
        |input| preview_integrated(input).unwrap(),
    );
    assert!(deferred_pages(&full).is_empty());
    assert_eq!(full.plan.entries, preview.plan.entries);
    assert_eq!(full.required_scopes, preview.required_scopes);
    // The budget is part of the reviewed plan.
    assert_ne!(full.hash, preview.hash);
    let (report, traffic) = plain.apply(&preview.hash, None);
    assert_eq!(report.block, None);
    assert_eq!(count(&report, IntegratedStatus::Confirmed), 11);
    assert_eq!(traffic.writes_applied, 11);
    // Creations ask for a new preview as before; nothing was deferred.
    assert_eq!(count(&report, IntegratedStatus::Deferred), 0);
}

#[test]
fn each_kind_has_its_own_budget_and_the_lowest_pages_are_chosen() {
    let run = Direct::new(mixed(budget(Some(1), Some(2), None, Some(1))));
    let preview = run.preview();
    assert_eq!(preview.phase, IntegratedPhase::NewWrites);
    assert_eq!(
        kinds(&preview),
        BTreeMap::from([
            (BudgetKind::Create, 1),
            (BudgetKind::Update, 2),
            (BudgetKind::ToTodoist, 3),
            (BudgetKind::ToNotion, 1),
        ])
    );
    let spec = &run.spec;
    assert_eq!(
        deferred_pages(&preview),
        [
            (page_id(spec, Group::Create, 1), BudgetKind::Create),
            (page_id(spec, Group::Create, 2), BudgetKind::Create),
            (page_id(spec, Group::Update, 2), BudgetKind::Update),
            (
                page_id(spec, Group::CompleteNotion, 1),
                BudgetKind::ToNotion
            ),
        ]
    );
    // Deferred candidates require no approval of their own.
    assert_eq!(
        preview.required_scopes,
        BTreeSet::from([
            ApprovalScope::MetadataWrite,
            ApprovalScope::CompleteTodoist,
            ApprovalScope::CompleteNotion
        ])
    );
    let again = run.preview();
    assert_eq!(again.hash, preview.hash);
    assert_eq!(deferred_pages(&again), deferred_pages(&preview));
}

#[test]
fn deferred_candidates_need_no_scope() {
    // Only creates are budgeted. Their deferred pages need nothing, and the
    // scopes of the selected ones are unchanged.
    let run = Direct::new(Spec {
        create: 3,
        complete_todoist: 0,
        complete_notion: 0,
        budget: budget(Some(1), None, None, None),
        ..base()
    });
    let preview = run.preview();
    assert_eq!(deferred_pages(&preview).len(), 2);
    assert_eq!(
        preview.required_scopes,
        BTreeSet::from([ApprovalScope::MetadataWrite])
    );
}

#[test]
fn a_budget_cannot_avoid_an_exceeded_safety_limit() {
    let run = Direct::new(Spec {
        update: 5,
        limit_update: Some(3),
        budget: budget(None, Some(2), None, None),
        ..base()
    });
    let preview = run.preview();
    assert!(!preview.within_limits());
    // Nothing is selected while the limit is exceeded.
    assert!(deferred_pages(&preview).is_empty());
    let before = run.database();
    let (report, traffic) = run.apply(&preview.hash, None);
    assert_eq!(report.block, Some(IntegratedBlock::Limits));
    assert_eq!(traffic.writes_arrived, 0);
    assert_eq!(run.database(), before);
}

#[test]
fn an_invalid_budget_is_refused_before_any_request() {
    for invalid in [
        budget(Some(0), None, None, None),
        budget(None, Some(0), None, None),
        budget(None, None, Some(0), None),
        budget(None, None, None, Some(0)),
        // Above the safety limit of the same kind.
        budget(Some(4), None, None, None),
        budget(None, None, Some(4), None),
    ] {
        let run = Direct::new(mixed(invalid));
        let start = run.server.log_len();
        let result = run.with_spec(&run.spec, |input| preview_integrated(input).err());
        assert_eq!(
            result,
            Some(IntegratedBlock::InvalidSettings),
            "{invalid:?}"
        );
        assert!(run.server.log_since(start).is_empty());
    }
    // The boundary is valid: 1 and the safety limit itself.
    for valid in [
        budget(Some(1), Some(1), Some(1), Some(1)),
        budget(Some(3), Some(3), Some(3), Some(2)),
    ] {
        let run = Direct::new(mixed(valid));
        run.with_spec(&run.spec, |input| preview_integrated(input).unwrap());
    }
}

#[test]
fn deferred_candidates_are_reported_and_never_executed() {
    let run = Direct::new(Spec {
        update: 4,
        complete_todoist: 0,
        complete_notion: 0,
        create: 0,
        budget: budget(None, Some(2), None, None),
        ..base()
    });
    let preview = run.preview();
    let deferred = deferred_pages(&preview);
    assert_eq!(deferred.len(), 2);
    let world = run.server.world();
    let (report, traffic) = run.apply(&preview.hash, None);
    assert_eq!(report.block, None);
    assert_eq!(count(&report, IntegratedStatus::Confirmed), 2);
    assert_eq!(count(&report, IntegratedStatus::Deferred), 2);
    assert_eq!(count(&report, IntegratedStatus::Held), 0);
    assert_eq!(count(&report, IntegratedStatus::NotExecuted), 0);
    assert_eq!(traffic.writes_applied, 2);
    // Another preview is required before the deferred ones can run.
    assert!(report.repreview_required);
    let after = run.server.world();
    for index in 2..4 {
        let id = task_id(&run.spec, Group::Update, index);
        assert_eq!(after.tasks[&id], world.tasks[&id]);
    }
    // No intent was saved for a deferred candidate.
    let store = StateStore::open_read_only(run.dataset.directory.path(), &data::target()).unwrap();
    assert_eq!(store.summary().unwrap().pending(), 0);
    // The reviewed hash does not carry over to the deferred candidates: they
    // run only under a new preview and its own hash.
    let (stale, traffic) = run.apply(&preview.hash, None);
    assert_eq!(stale.block, Some(IntegratedBlock::PlanChanged));
    assert_eq!(traffic.writes_arrived, 0);
    let next = run.preview();
    assert_ne!(next.hash, preview.hash);
    assert!(deferred_pages(&next).is_empty());
    let (report, traffic) = run.apply(&next.hash, None);
    assert_eq!(report.block, None);
    assert_eq!(traffic.writes_applied, 2);
}

#[test]
fn freed_budget_is_not_refilled_within_an_apply() {
    // After the first update is confirmed, a fresh selection would take the
    // third candidate. The apply keeps its reviewed selection instead.
    let spec = Spec {
        update: 4,
        complete_todoist: 0,
        complete_notion: 0,
        create: 0,
        budget: budget(None, Some(2), None, None),
        ..base()
    };
    let run = Direct::new(spec.clone());
    let preview = run.preview();
    let (report, traffic) = run.apply(&preview.hash, None);
    assert_eq!(report.block, None);
    assert_eq!(traffic.writes_arrived, 2);

    // Without the pin, the fresh capture's choice differs from the reviewed
    // plan, and the run stops before taking it in.
    let run = Direct::new(spec);
    let preview = run.preview();
    UNPINNED_SELECTION.set(true);
    let (report, traffic) = run.apply(&preview.hash, None);
    UNPINNED_SELECTION.set(false);
    assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));
    assert_eq!(traffic.writes_arrived, 1);
}

#[test]
fn a_pinned_selection_never_takes_in_another_candidate() {
    let run = Direct::new(Spec {
        update: 4,
        complete_todoist: 0,
        complete_notion: 0,
        create: 0,
        ..base()
    });
    let mut plan = run.preview().plan;
    let first = page_id(&run.spec, Group::Update, 0);
    let pinned = Selection::from([(first.clone(), BudgetKind::Update)]);
    // Three slots are free, and still only the pinned page is chosen.
    defer(&mut plan, budget(None, Some(4), None, None), Some(&pinned));
    let chosen = selection(&plan, budget(None, Some(4), None, None));
    assert_eq!(chosen, pinned);
    // A pinned page of another kind is not chosen as an update either.
    let mut plan = run.preview().plan;
    let other = Selection::from([(first, BudgetKind::Create)]);
    defer(&mut plan, budget(None, Some(4), None, None), Some(&other));
    assert!(selection(&plan, budget(None, Some(4), None, None)).is_empty());
}

fn applies(session: &Session) -> Vec<&Record> {
    session.steps("apply")
}

#[test]
fn budgeted_cycles_progress_through_new_reviews() {
    // (scenario, budgeted kind, budget, candidates of that kind, all writes)
    // The measured `budget-semester-start` has 60 creations and a budget of
    // 20; the regression keeps the same shape at a fifth of the size.
    let semester = || {
        let _serial = SERIAL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        budgeted(
            "budget-semester-start",
            Spec {
                create: 12,
                budget: budget(Some(4), None, None, None),
                ..base()
            },
        )
    };
    let semester: &dyn Fn() -> Session = &semester;
    for (name, kind, budget, candidates, writes, run) in [
        (
            "budget-semester-start",
            "create",
            4,
            12,
            12 + BASE_WRITES - 1,
            semester,
        ),
        (
            "budget-update-8",
            "update",
            3,
            8,
            8 + BASE_WRITES - 2,
            &|| scenario("budget-update-8"),
        ),
        (
            "budget-complete-6",
            "complete_todoist",
            2,
            6,
            6 + BASE_WRITES - 2,
            &|| scenario("budget-complete-6"),
        ),
    ] {
        let (budget, candidates): (usize, usize) = (budget, candidates);
        let session = run();
        let settled = session.settled.expect(name);
        assert!(settled >= candidates.div_ceil(budget), "{name}: {settled}");
        let previews = session.steps("dry-run");
        let mut remaining = candidates;
        for preview in &previews[..candidates.div_ceil(budget)] {
            // Each cycle reviews a new plan of at most the budget.
            assert_eq!(
                preview.count(kind),
                remaining.min(budget),
                "{name}: {preview:?}"
            );
            assert_eq!(
                preview.count("deferred"),
                remaining.saturating_sub(budget),
                "{name}"
            );
            remaining = remaining.saturating_sub(budget);
        }
        for apply in applies(&session) {
            assert_eq!(apply.block, None, "{name}: {apply:?}");
        }
        assert_eq!(session.applied(), writes, "{name}");
        assert_eq!(session.records.last().unwrap().unresolved, 0);
    }
}

#[test]
fn a_mixed_budget_runs_every_kind_in_each_cycle() {
    let session = scenario("budget-mix");
    let first = &session.steps("dry-run")[0];
    for kind in ["create", "update", "complete_todoist", "complete_notion"] {
        assert_eq!(first.count(kind), 1, "{kind}: {first:?}");
    }
    assert_eq!(first.count("deferred"), 2 + 2 + 2 + 1);
    assert!(session.settled.is_some());
    assert_eq!(session.applied(), 3 + 3 + 3 + 2);
    for apply in applies(&session) {
        assert_eq!(apply.block, None, "{apply:?}");
    }
}

#[test]
fn an_outside_change_during_a_budgeted_apply_stops_it() {
    let session = scenario("budget-external-change");
    let first = &applies(&session)[0];
    assert!(first.blocked_by("PlanChanged"), "{first:?}");
    assert_eq!(first.writes_arrived, 1);
    assert!(session.settled.is_some());
    assert_eq!(session.records.last().unwrap().unresolved, 0);
}

#[test]
fn a_rate_limit_during_a_budgeted_apply_stops_and_later_resumes() {
    let session = scenario("budget-429-mid-apply");
    let first = &applies(&session)[0];
    assert!(
        first.blocked_by("Metadata(Todoist(RateLimited))"),
        "{first:?}"
    );
    assert_eq!(first.writes_arrived, 1);
    assert!(first.failed_responses > 0);
    assert!(session.settled.is_some());
}

#[test]
fn a_lost_write_during_a_budgeted_apply_is_recovered_without_the_budget() {
    let session = scenario("budget-write-lost");
    let first = &applies(&session)[0];
    assert_eq!(first.count("outcome_unknown"), 1, "{first:?}");
    let second = &session.steps("dry-run")[1];
    assert!(second.phase_is("recovery"), "{second:?}");
    assert_eq!(second.count("deferred"), 0);
    assert!(session.settled.is_some());
    assert_eq!(session.records.last().unwrap().unresolved, 0);
}

#[test]
fn a_budget_does_not_change_an_over_limit_stop() {
    let session = scenario("budget-over-limit");
    for record in &session.records {
        assert_eq!((record.writes_arrived, record.commits), (0, 0));
        if record.step == "apply" {
            assert!(record.blocked_by("Limits"));
        } else {
            assert_eq!(record.count("deferred"), 0);
        }
    }
}

/// A new Notion title for `page`, keeping its course relation.
fn retitle(world: &mut server::World, page: &str, title: &str) {
    let old = world.pages[page].clone();
    let mut row = snapshot::sync_assignment(page, title, false, None);
    row["properties"]["授業"] = old["properties"]["授業"].clone();
    world.pages.insert(page.to_owned(), row);
}

/// An outside change between the first and the second write of a budgeted
/// apply: each must stop the apply before another write, whether it touches a
/// selected candidate, a deferred one, adds one, or pushes every candidate over
/// the safety limit. Only the first, reviewed write arrives.
#[test]
fn outside_changes_between_budgeted_writes_stop_the_apply() {
    let spec = Spec {
        update: 4,
        create: 0,
        complete_todoist: 0,
        complete_notion: 0,
        limit_update: Some(4),
        budget: budget(None, Some(2), None, None),
        ..base()
    };
    type Change = fn(&Spec, &mut server::World);
    let cases: [(&str, Change); 5] = [
        ("every candidate over the safety limit", |spec, world| {
            for index in 0..3 {
                let page = page_id(spec, Group::Unchanged, index);
                retitle(world, &page, &format!("外部で変更{index}"));
            }
        }),
        ("a new candidate within the limit", |spec, world| {
            let page = page_id(spec, Group::Unchanged, 0);
            retitle(world, &page, "外部で変更");
        }),
        ("a deferred candidate removed", |spec, world| {
            world.pages.remove(&page_id(spec, Group::Update, 3));
        }),
        ("a deferred candidate changed", |spec, world| {
            let page = page_id(spec, Group::Update, 2);
            retitle(world, &page, "外部で変更");
        }),
        ("a selected candidate changed", |spec, world| {
            let page = page_id(spec, Group::Update, 1);
            retitle(world, &page, "外部で変更");
        }),
    ];
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (name, change) in cases {
        let run = Direct::new(spec.clone());
        let preview = run.preview();
        assert_eq!(deferred_pages(&preview).len(), 2, "{name}");
        let before = run.server.world();
        let edit_spec = spec.clone();
        run.server
            .edit_after_next_write(move |world| change(&edit_spec, world));
        let (report, traffic) = run.apply(&preview.hash, None);
        assert_eq!(report.block, Some(IntegratedBlock::PlanChanged), "{name}");
        assert_eq!(traffic.writes_arrived, 1, "{name}");
        assert_eq!(count(&report, IntegratedStatus::Confirmed), 1, "{name}");
        assert!(report.repreview_required, "{name}");
        // The deferred candidates were not executed.
        let after = run.server.world();
        for index in 2..4 {
            let id = task_id(&spec, Group::Update, index);
            assert_eq!(after.tasks[&id], before.tasks[&id], "{name}");
        }
        let store =
            StateStore::open_read_only(run.dataset.directory.path(), &data::target()).unwrap();
        assert_eq!(store.summary().unwrap().pending(), 0, "{name}");
        if name == "every candidate over the safety limit" {
            // The next review sees the excess over every candidate and stops.
            let next = run.preview();
            assert!(!next.within_limits(), "{name}");
            assert!(deferred_pages(&next).is_empty(), "{name}");
            let (report, traffic) = run.apply(&next.hash, None);
            assert_eq!(report.block, Some(IntegratedBlock::Limits), "{name}");
            assert_eq!(traffic.writes_arrived, 0, "{name}");
        }
    }
}

/// The same outside excess without a budget stops the same way, so the budget
/// neither hides nor adds a stop.
#[test]
fn outside_excess_stops_an_unbudgeted_apply_alike() {
    let spec = Spec {
        update: 4,
        create: 0,
        complete_todoist: 0,
        complete_notion: 0,
        limit_update: Some(4),
        ..base()
    };
    let run = Direct::new(spec.clone());
    let preview = run.preview();
    run.server.edit_after_next_write(move |world| {
        for index in 0..3 {
            let page = page_id(&spec, Group::Unchanged, index);
            retitle(world, &page, &format!("外部で変更{index}"));
        }
    });
    let (report, traffic) = run.apply(&preview.hash, None);
    assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));
    assert_eq!(traffic.writes_arrived, 1);
}

/// Completed bindings stay dormant under a budget, and a budgeted completion
/// candidate keeps dormancy off in every capture of its apply.
#[test]
fn budgets_and_dormancy_combine_without_changing_either() {
    // No completion candidate: dormant completed bindings, budgeted updates.
    let run = Direct::new(Spec {
        completed: 3,
        update: 3,
        create: 0,
        complete_todoist: 0,
        complete_notion: 0,
        budget: budget(None, Some(1), None, None),
        ..base()
    });
    let preview = run.preview();
    assert!(preview.plan.dormancy.enabled);
    let dormant = preview
        .plan
        .entries
        .iter()
        .filter(|entry| entry.action == IntegratedAction::Dormant)
        .count();
    assert_eq!(dormant, 3);
    assert_eq!(deferred_pages(&preview).len(), 2);
    let (report, traffic) = run.apply(&preview.hash, None);
    assert_eq!(report.block, None);
    assert_eq!(count(&report, IntegratedStatus::Dormant), 3);
    assert_eq!(count(&report, IntegratedStatus::Deferred), 2);
    assert_eq!(traffic.writes_applied, 1);
    // No individual GET of a dormant binding in any capture of the apply: the
    // only one is the readback of the single update.
    assert_eq!(traffic.individual_gets, 1);

    // A deferred completion candidate still disables dormancy: deferral comes
    // after the decision, which uses every candidate.
    let run = Direct::new(Spec {
        completed: 3,
        complete_todoist: 2,
        create: 0,
        update: 0,
        complete_notion: 0,
        budget: budget(None, None, Some(1), None),
        ..base()
    });
    let preview = run.preview();
    assert!(!preview.plan.dormancy.enabled);
    assert_eq!(deferred_pages(&preview).len(), 1);
    let (report, _) = run.apply(&preview.hash, None);
    assert_eq!(report.block, None);
    assert_eq!(count(&report, IntegratedStatus::Confirmed), 1);
    assert_eq!(count(&report, IntegratedStatus::Dormant), 0);
}
