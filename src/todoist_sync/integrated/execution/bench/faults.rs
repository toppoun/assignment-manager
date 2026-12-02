//! Phase 3E-5E-3: synchronization under faults, rate limits, timeouts and
//! repeated external changes, on the synthetic server only.
//!
//! A scenario drives periodic cycles (a dry-run, then an apply of the reviewed
//! hash when there is something to do) and changes faults or the remote state
//! between steps. Every step is checked for safety: a dry-run writes nothing and
//! commits nothing, an apply never sends more writes than its reviewed plan, and
//! nothing is applied twice. `fault_tests` then check the facts of each case.
//!
//! The ordinary regression runs the scenarios with few completed bindings.
//! `AM_BENCH_FAULTS` (comma-separated completed-binding counts, such as
//! `100,1000`) runs them again for measurement and writes JSON Lines; see
//! docs/benchmarks/5e-3/README.md.

use std::io::Write as _;

use serde::Serialize;

use crate::todoist_sync::integrated::ProcessingBudget;

use super::data::synthetic_id;
use super::server::World;
use super::*;

/// The order in which `data::build` numbers its groups. Every group is listed
/// for the numbering, also those no scenario addresses.
#[allow(dead_code)]
#[derive(Clone, Copy)]
pub(super) enum Group {
    Unchanged,
    Completed,
    Missing,
    Moved,
    Create,
    Update,
    CompleteTodoist,
    CompleteNotion,
    BaselinePending,
    LabelRevoked,
}

fn first(spec: &Spec, group: Group) -> usize {
    let sizes = [
        spec.unchanged,
        spec.completed,
        spec.missing,
        spec.moved,
        spec.create,
        spec.update,
        spec.complete_todoist,
        spec.complete_notion,
        spec.baseline_pending,
        spec.label_revocations,
    ];
    1 + sizes[..group as usize].iter().sum::<usize>()
}

pub(super) fn task_id(spec: &Spec, group: Group, index: usize) -> String {
    format!("Bench{:06}", first(spec, group) + index)
}

pub(super) fn page_id(spec: &Spec, group: Group, index: usize) -> String {
    synthetic_id(1, first(spec, group) + index)
}

/// Path suffix of one task's individual GET.
fn task_path(spec: &Spec, group: Group, index: usize) -> Option<String> {
    Some(format!("/tasks/{}", task_id(spec, group, index)))
}

/// A fault that keeps failing for the rest of the scenario.
pub(super) const ALWAYS: usize = 1_000_000;
/// The product's read attempts per logical read (Todoist and Notion).
pub(super) const ATTEMPTS: usize = 3;

fn fault(endpoint: &str, status: u16, count: usize) -> Fault {
    Fault {
        endpoint: endpoint.into(),
        status,
        count,
        ..Fault::default()
    }
}

fn get_fault(path: Option<String>, status: u16, count: usize) -> Fault {
    Fault {
        path,
        ..fault(server::TODOIST_TASK, status, count)
    }
}

/// One recorded step. Only counts and variant names, never titles or bodies.
#[derive(Debug, Clone, Serialize)]
pub(super) struct Record {
    pub(super) scenario: String,
    pub(super) completed: usize,
    pub(super) cycle: usize,
    pub(super) step: &'static str,
    pub(super) elapsed_ms: f64,
    pub(super) phase: Option<String>,
    pub(super) block: Option<String>,
    pub(super) within_limits: Option<bool>,
    /// Dry-run only: whether completed bindings could be left unobserved.
    pub(super) dormancy: Option<bool>,
    /// Planned actions of a dry-run, operation statuses of an apply.
    pub(super) counts: BTreeMap<String, usize>,
    pub(super) held: BTreeMap<String, usize>,
    pub(super) repreview_required: Option<bool>,
    pub(super) notion_requests: usize,
    pub(super) todoist_requests: usize,
    pub(super) individual_gets: usize,
    pub(super) captures: usize,
    /// Requests that repeated the immediately preceding failed one.
    pub(super) retries: usize,
    pub(super) notion_client_retries: usize,
    pub(super) failed_responses: usize,
    pub(super) writes_arrived: usize,
    pub(super) writes_applied: usize,
    pub(super) writes_duplicate: usize,
    pub(super) commits: u32,
    pub(super) journaled_sends: i64,
    pub(super) bindings: i64,
    /// Intents that are neither confirmed nor failed after the step.
    pub(super) unresolved: usize,
}

impl Record {
    pub(super) fn count(&self, name: &str) -> usize {
        self.counts.get(name).copied().unwrap_or(0)
    }

    fn remote_writes_planned(&self) -> usize {
        [
            "create",
            "update",
            "complete_todoist",
            "complete_notion",
            "recover",
        ]
        .iter()
        .map(|name| self.count(name))
        .sum()
    }

    pub(super) fn blocked_by(&self, block: &str) -> bool {
        self.block
            .as_deref()
            .is_some_and(|found| found.starts_with(block))
    }

    pub(super) fn phase_is(&self, phase: &str) -> bool {
        self.phase.as_deref() == Some(phase)
    }
}

/// A seeded StateStore and synthetic remote, stepped one command at a time.
pub(super) struct Session {
    pub(super) name: String,
    pub(super) spec: Spec,
    pub(super) server: Server,
    directory: tempfile::TempDir,
    _seed: Dataset,
    pub(super) records: Vec<Record>,
    pub(super) cycle: usize,
    /// Remote writes of the last reviewed plan.
    reviewed_writes: usize,
    /// The cycle whose dry-run had nothing left to do, after the last change
    /// of faults (set by `settle`).
    pub(super) settled: Option<usize>,
}

impl Session {
    pub(super) fn new(name: &str, spec: Spec) -> Self {
        let seed = data::build(&spec);
        let directory = tempfile::tempdir().unwrap();
        fs::copy(
            seed.directory.path().join(DATABASE_NAME),
            directory.path().join(DATABASE_NAME),
        )
        .unwrap();
        let server = Server::start(seed.world.clone(), spec.behaviour());
        Self {
            name: name.into(),
            spec,
            server,
            directory,
            _seed: seed,
            records: Vec::new(),
            cycle: 0,
            reviewed_writes: 0,
            settled: None,
        }
    }

    /// Unresolved intents as (UUID, state), metadata before completion.
    pub(super) fn intents(&self) -> Vec<(String, crate::todoist_sync::state::IntentState)> {
        let store = StateStore::open_read_only(self.directory.path(), &data::target()).unwrap();
        store
            .pending_intents()
            .unwrap()
            .iter()
            .map(|intent| (intent.uuid().to_owned(), intent.state()))
            .chain(
                store
                    .pending_completion_intents()
                    .unwrap()
                    .iter()
                    .map(|intent| (intent.uuid().to_owned(), intent.state())),
            )
            .collect()
    }

    fn step(&mut self, kind: &'static str, op: &Op) -> (Record, Option<String>) {
        let before = runner::database(self.directory.path());
        let start = self.server.log_len();
        let outcome = runner::execute(self.server.address, self.directory.path(), &self.spec, op);
        let traffic = Traffic::of(&self.server.log_since(start));
        let after = runner::database(self.directory.path());
        let unresolved = StateStore::open_read_only(self.directory.path(), &data::target())
            .unwrap()
            .summary()
            .unwrap()
            .pending();
        let hash = outcome.hash.clone();
        let record = Record {
            scenario: self.name.clone(),
            completed: self.spec.completed,
            cycle: self.cycle,
            step: kind,
            elapsed_ms: outcome.elapsed_us as f64 / 1_000.0,
            phase: outcome.phase,
            block: outcome.block,
            within_limits: outcome.within_limits,
            dormancy: outcome.dormancy,
            counts: outcome.counts,
            held: outcome.held,
            repreview_required: outcome.repreview_required,
            notion_requests: traffic.notion_requests,
            todoist_requests: traffic.todoist_requests,
            individual_gets: traffic.individual_gets,
            captures: traffic.captures,
            retries: traffic.retries,
            notion_client_retries: outcome.notion_retries,
            failed_responses: traffic.failed_responses,
            writes_arrived: traffic.writes_arrived,
            writes_applied: traffic.writes_applied,
            writes_duplicate: traffic.writes_duplicate,
            commits: after.change_counter - before.change_counter,
            journaled_sends: after.journaled_sends - before.journaled_sends,
            bindings: after.bindings,
            unresolved,
        };
        let context = format!("{} cycle {} {kind}: {record:?}", self.name, self.cycle);
        // A recovery may send the saved command again with its UUID, which
        // Todoist answers from its receipt without applying it twice (and a
        // Notion status PATCH sets the same value). Anywhere else a repeat is a
        // defect. `assert_applied_once` checks the remote state itself.
        if !record.phase_is("recovery") {
            assert_eq!(record.writes_duplicate, 0, "sent again: {context}");
        }
        self.assert_applied_once();
        if kind == "dry-run" {
            assert_eq!(record.writes_arrived, 0, "dry-run wrote: {context}");
            assert_eq!(
                record.commits, 0,
                "dry-run changed the StateStore: {context}"
            );
        } else {
            assert!(
                record.writes_arrived <= self.reviewed_writes,
                "more writes than reviewed ({}): {context}",
                self.reviewed_writes
            );
        }
        self.records.push(record.clone());
        (record, hash)
    }

    pub(super) fn dry_run(&mut self) -> (Record, Option<String>) {
        let (record, hash) = self.step("dry-run", &Op::Preview);
        self.reviewed_writes = record.remote_writes_planned();
        (record, hash)
    }

    pub(super) fn apply(&mut self, hash: &str) -> Record {
        self.step(
            "apply",
            &Op::Apply {
                hash: hash.to_owned(),
            },
        )
        .0
    }

    pub(super) fn next_cycle(&mut self) {
        self.cycle += 1;
    }

    /// One periodic cycle: a dry-run, then an apply when there is work.
    pub(super) fn cycle(&mut self) -> (Record, Option<Record>) {
        let (preview, hash) = self.dry_run();
        let apply = match hash {
            Some(hash) if !preview.phase_is("unchanged") => Some(self.apply(&hash)),
            _ => None,
        };
        self.next_cycle();
        (preview, apply)
    }

    /// Run cycles until a dry-run has nothing left to do, at most `limit`, and
    /// keep that cycle's number in `settled`.
    pub(super) fn settle(&mut self, limit: usize) -> Option<usize> {
        self.settled = None;
        for _ in 0..limit {
            let (preview, _) = self.cycle();
            if preview.phase_is("unchanged") {
                self.settled = Some(preview.cycle);
                break;
            }
        }
        self.settled
    }

    pub(super) fn applied(&self) -> usize {
        self.records
            .iter()
            .map(|record| record.writes_applied)
            .sum()
    }

    pub(super) fn steps(&self, kind: &str) -> Vec<&Record> {
        self.records
            .iter()
            .filter(|record| record.step == kind)
            .collect()
    }

    pub(super) fn last(&self, kind: &str) -> &Record {
        self.records
            .iter()
            .rev()
            .find(|record| record.step == kind)
            .unwrap()
    }

    /// No assignment has two tasks, and no command was applied twice.
    pub(super) fn assert_applied_once(&self) {
        let world = self.server.world();
        let mut pages = BTreeMap::<String, usize>::new();
        for task in world.tasks.values() {
            if let Some(description) = task["description"].as_str()
                && description.contains("notion.so")
            {
                *pages.entry(description.to_owned()).or_default() += 1;
            }
        }
        let doubled: Vec<_> = pages.values().filter(|count| **count > 1).collect();
        assert!(
            doubled.is_empty(),
            "{}: a page has several tasks",
            self.name
        );
        assert_eq!(
            world.created,
            world
                .tasks
                .keys()
                .filter(|id| id.starts_with("Created"))
                .count(),
            "{}",
            self.name
        );
    }

    fn edit(&self, change: impl FnOnce(&mut World)) {
        self.server.edit(change);
    }

    fn task(&self, id: &str) -> Value {
        self.server.world().tasks[id].clone()
    }
}

/// Twenty agreeing tasks, `completed` completed bindings and six remote writes
/// of every kind: the normal work that a fault may delay.
pub(super) fn base(completed: usize) -> Spec {
    let variant = VARIANT.get();
    let completions = usize::from(variant != Variant::Quiet);
    Spec {
        courses: 2,
        unchanged: 20,
        completed,
        create: 1,
        update: 2,
        complete_todoist: 2 * completions,
        complete_notion: completions,
        permanent_candidates: usize::from(variant == Variant::Observed),
        ..Spec::default()
    }
}

/// Which captures of a scenario leave completed bindings unread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Variant {
    /// The 5E-3 condition: observed until its completions are confirmed.
    #[default]
    Base,
    /// A candidate that is always held keeps every capture observing, so the
    /// fault handling of 5E-3 stays exercised in every cycle.
    Observed,
    /// No completion candidate, so every capture is dormant.
    Quiet,
}

thread_local! {
    static VARIANT: std::cell::Cell<Variant> = std::cell::Cell::default();
}

/// Run `scenario` with the base condition of `variant`.
pub(super) fn run_variant(scenario: Scenario, variant: Variant, completed: usize) -> Session {
    VARIANT.set(variant);
    let session = scenario(completed);
    VARIANT.set(Variant::Base);
    session
}

/// Remote writes of `base`.
pub(super) const BASE_WRITES: usize = 6;
const CYCLES: usize = 6;

fn with_faults(spec: Spec, faults: Vec<Fault>) -> Spec {
    Spec { faults, ..spec }
}

// ---------------------------------------------------------------------------
// Partial failures of individual GETs (§7 of the instruction)

fn get_transient(k: usize) -> Session {
    let spec = base(k);
    let path = task_path(&spec, Group::Completed, 0);
    let mut session = Session::new(
        "get-transient-1",
        with_faults(spec, vec![get_fault(path, 503, 1)]),
    );
    session.settle(CYCLES);
    session
}

/// All attempts of one GET fail in the first dry-run only.
fn get_held_once(k: usize) -> Session {
    let spec = base(k);
    let path = task_path(&spec, Group::Completed, 0);
    let mut session = Session::new(
        "get-held-once",
        with_faults(spec, vec![get_fault(path, 503, ATTEMPTS)]),
    );
    session.settle(CYCLES);
    session
}

fn get_persistent(k: usize, failing: usize) -> Session {
    let spec = base(k);
    let faults = (0..failing.min(k))
        .map(|index| get_fault(task_path(&spec, Group::Completed, index), 503, ALWAYS))
        .collect();
    let mut session = Session::new(
        &format!("get-persistent-{failing}"),
        with_faults(spec, faults),
    );
    session.settle(CYCLES);
    session
}

/// Each Capture sees a different failing task, for four cycles.
fn get_flapping(k: usize) -> Session {
    let spec = base(k);
    let mut session = Session::new("get-flapping", spec.clone());
    for cycle in 0..4 {
        let failing = |index: usize| {
            vec![get_fault(
                task_path(&spec, Group::Completed, index % k.max(1)),
                503,
                ATTEMPTS,
            )]
        };
        session.server.set_faults(failing(2 * cycle));
        let (_, hash) = session.dry_run();
        session.server.set_faults(failing(2 * cycle + 1));
        if let Some(hash) = hash {
            session.apply(&hash);
        }
        session.next_cycle();
    }
    session.server.set_faults(Vec::new());
    session.settle(CYCLES);
    session
}

/// The dry-run reads everything; the apply's own Capture fails one GET.
fn get_apply_recheck(k: usize) -> Session {
    let spec = base(k);
    let mut session = Session::new("get-apply-recheck", spec.clone());
    let (_, hash) = session.dry_run();
    session.server.set_faults(vec![get_fault(
        task_path(&spec, Group::Completed, 0),
        503,
        ATTEMPTS,
    )]);
    session.apply(&hash.unwrap());
    session.next_cycle();
    session.server.set_faults(Vec::new());
    session.settle(CYCLES);
    session
}

/// The apply's first Capture succeeds; the one before its second write fails.
fn get_mid_apply(k: usize) -> Session {
    let spec = base(k);
    let mut session = Session::new("get-mid-apply", spec.clone());
    let (_, hash) = session.dry_run();
    session.server.set_faults(vec![Fault {
        skip: 2,
        ..get_fault(task_path(&spec, Group::Completed, 0), 503, ATTEMPTS)
    }]);
    session.apply(&hash.unwrap());
    session.next_cycle();
    session.settle(CYCLES);
    session
}

/// One GET fails for two cycles and then answers again.
fn get_recovers(k: usize) -> Session {
    let spec = base(k);
    let path = task_path(&spec, Group::Completed, 0);
    let mut session = Session::new(
        "get-recovers",
        with_faults(spec, vec![get_fault(path, 503, ALWAYS)]),
    );
    session.cycle();
    session.cycle();
    session.server.set_faults(Vec::new());
    session.settle(CYCLES);
    session
}

/// A failing GET next to tasks that are gone (404) or in another project.
fn get_mixed(k: usize) -> Session {
    let spec = Spec {
        missing: 5,
        moved: 5,
        ..base(k)
    };
    let path = task_path(&spec, Group::Completed, 0);
    let mut session = Session::new(
        "get-mixed-404-moved",
        with_faults(spec, vec![get_fault(path, 503, ALWAYS)]),
    );
    session.settle(CYCLES);
    session
}

/// The GET of a Todoist completion candidate itself keeps failing.
fn get_candidate(k: usize) -> Session {
    let spec = base(k);
    let path = task_path(&spec, Group::CompleteTodoist, 0);
    let mut session = Session::new(
        "get-candidate",
        with_faults(spec, vec![get_fault(path, 503, ALWAYS)]),
    );
    session.settle(CYCLES);
    session
}

// ---------------------------------------------------------------------------
// Rate limits (§9)

fn todoist_429(
    name: &str,
    k: usize,
    path: bool,
    retry_after: Option<u64>,
    count: usize,
) -> Session {
    let spec = base(k);
    let path = if path {
        task_path(&spec, Group::Completed, 0)
    } else {
        None
    };
    let faults = vec![Fault {
        retry_after,
        ..get_fault(path, 429, count)
    }];
    let mut session = Session::new(name, with_faults(spec, faults));
    session.settle(CYCLES);
    session
}

/// Every individual GET is rate limited for `cycles` cycles.
fn todoist_429_all(k: usize) -> Session {
    let spec = base(k);
    let mut session = Session::new(
        "todoist-429-all-gets",
        with_faults(spec, vec![get_fault(None, 429, ALWAYS)]),
    );
    session.cycle();
    session.cycle();
    session.server.set_faults(Vec::new());
    session.settle(CYCLES);
    session
}

/// `faulty_cycles` 0 leaves the fault in place until its count is used up.
fn list_fault(name: &str, k: usize, fault: Fault, faulty_cycles: usize) -> Session {
    let spec = base(k);
    let mut session = Session::new(name, with_faults(spec, vec![fault]));
    if faulty_cycles > 0 {
        for _ in 0..faulty_cycles {
            session.cycle();
        }
        session.server.set_faults(Vec::new());
    }
    session.settle(CYCLES);
    session
}

fn notion_query_fault(name: &str, k: usize, fault: Fault, faulty_cycles: usize) -> Session {
    list_fault(name, k, fault, faulty_cycles)
}

/// A 429 whose `additional_data.rate_limit_reason` tells clients that retrying
/// will not help (Notion status codes, checked 2026-12-01). No full example of
/// this body is published; the other fields follow the documented error shape.
fn blocked_body() -> Value {
    json!({
        "object":"error","status":429,"code":"rate_limited",
        "message":"synthetic: requests from this integration are blocked",
        "additional_data":{"rate_limit_reason":"public_api_request_blocked"}
    })
}

// ---------------------------------------------------------------------------
// Ancestor, section and write-path faults (5E-5E)

/// A Notion completion candidate with two completed ancestors, one of which
/// cannot be read.
fn ancestor_fault(name: &str, k: usize, status: u16) -> Session {
    let spec = Spec {
        ancestors: 2,
        ..base(k)
    };
    let path = Some(format!(
        "/tasks/{}Parent0",
        task_id(&spec, Group::CompleteNotion, 0)
    ));
    let faults = vec![Fault {
        retry_after: (status == 429).then_some(0),
        ..get_fault(path, status, ALWAYS)
    }];
    let mut session = Session::new(name, with_faults(spec, faults));
    session.settle(CYCLES);
    session
}

/// A Todoist completion candidate in a section that cannot be read.
fn section_fault(name: &str, k: usize, status: u16) -> Session {
    let spec = base(k);
    let faults = vec![Fault {
        retry_after: (status == 429).then_some(0),
        ..fault(server::TODOIST_SECTION, status, ALWAYS)
    }];
    let task = task_id(&spec, Group::CompleteTodoist, 0);
    let mut session = Session::new(name, with_faults(spec, faults));
    session.edit(|world| {
        world.tasks.get_mut(&task).unwrap()["section_id"] = json!("SectionA");
    });
    session.settle(CYCLES);
    session
}

/// A command request answered 429 before anything is applied: the first one
/// (`skip` 0) or one in the middle of the apply.
fn write_429(name: &str, k: usize, skip: usize) -> Session {
    let faults = vec![Fault {
        skip,
        retry_after: Some(0),
        ..fault(server::TODOIST_COMMANDS, 429, 1)
    }];
    let mut session = Session::new(name, with_faults(base(k), faults));
    session.settle(CYCLES + 4);
    session
}

/// The check before the second write is rate limited (the first three list
/// reads, of the dry-run and the apply's first checks, pass), so the apply
/// stops with its first write done and the rest not executed.
fn precheck_429(k: usize) -> Session {
    let faults = vec![Fault {
        skip: 3,
        retry_after: Some(0),
        ..fault(server::TODOIST_LIST, 429, ATTEMPTS)
    }];
    let mut session = Session::new("write-precheck-429", with_faults(base(k), faults));
    session.settle(CYCLES + 4);
    session
}

/// The read-back of an updated task fails after the write was applied.
fn readback_failure(k: usize) -> Session {
    let spec = base(k);
    let faults = vec![Fault {
        after_write: true,
        ..get_fault(task_path(&spec, Group::Update, 0), 503, ATTEMPTS)
    }];
    let mut session = Session::new("write-readback-503", with_faults(spec, faults));
    session.settle(CYCLES + 4);
    session
}

// ---------------------------------------------------------------------------
// Timeouts and lost connections (§10)

const SHORT_TIMEOUT_MS: u64 = 300;

fn read_timeout(name: &str, k: usize, count: usize) -> Session {
    let spec = Spec {
        client_timeout_ms: SHORT_TIMEOUT_MS,
        ..base(k)
    };
    let faults = vec![Fault {
        hold_ms: 2 * SHORT_TIMEOUT_MS,
        ..get_fault(task_path(&spec, Group::Completed, 0), 0, count)
    }];
    let mut session = Session::new(name, with_faults(spec, faults));
    session.settle(CYCLES);
    session
}

fn write_lost(name: &str, k: usize, endpoint: &str, apply_first: bool) -> Session {
    let faults = vec![Fault {
        apply_first,
        ..fault(endpoint, 0, 1)
    }];
    let mut session = Session::new(name, with_faults(base(k), faults));
    session.settle(CYCLES + 4);
    session
}

fn unresolved_seeded(k: usize) -> Session {
    let spec = Spec {
        unresolved: 3,
        ..base(k)
    };
    let mut session = Session::new("unresolved-3", spec);
    session.settle(CYCLES + 4);
    session
}

// ---------------------------------------------------------------------------
// Deferral by local_state (§11)

fn local_state(name: &str, k: usize, revocations: usize, baselines: usize) -> Session {
    let spec = Spec {
        label_revocations: revocations,
        baseline_pending: baselines,
        ..base(k)
    };
    let mut session = Session::new(name, spec);
    session.settle(CYCLES);
    session
}

/// A different owned label is removed by hand before each of four cycles. The
/// update limit admits every re-adding, so only the deferral is measured.
fn revocation_every_cycle(k: usize) -> Session {
    let spec = Spec {
        limit_update: Some(50),
        ..base(k)
    };
    let mut session = Session::new("revocation-every-cycle", spec.clone());
    for index in 0..4 {
        let id = task_id(&spec, Group::Unchanged, index);
        session.edit(|world| world.tasks.get_mut(&id).unwrap()["labels"] = json!([]));
        session.cycle();
    }
    session.settle(CYCLES);
    session
}

// ---------------------------------------------------------------------------
// Permanent stops by the change limits (§12)

fn over_limit(name: &str, spec: Spec) -> Session {
    let mut session = Session::new(name, spec);
    for _ in 0..3 {
        session.cycle();
    }
    session
}

/// Creations over the limit, until the user removes enough of them in Notion.
fn create_over_limit_resolved(k: usize) -> Session {
    let spec = Spec {
        create: 12,
        limit_create: Some(4),
        ..base(k)
    };
    let mut session = over_limit("create-over-limit-resolved", spec.clone());
    // The assignments that cause the excess are deleted in Notion.
    for index in 4..12 {
        let page = page_id(&spec, Group::Create, index);
        session.edit(|world| {
            world.pages.remove(&page);
        });
    }
    session.settle(CYCLES);
    session
}

// ---------------------------------------------------------------------------
// Processing budgets (5E-5C). The safety limits admit every candidate, as
// after a reviewed configuration change; the budget spreads them over cycles.

pub(super) fn budgeted(name: &str, spec: Spec) -> Session {
    let mut session = Session::new(name, spec);
    session.settle(CYCLES + 20);
    session
}

/// A budgeted apply where something happens after its first write.
fn budget_interrupted(name: &str, k: usize, fault: impl FnOnce(&Session) -> Fault) -> Session {
    let spec = Spec {
        update: 4,
        budget: ProcessingBudget {
            update: Some(2),
            create: Some(1),
            to_todoist: Some(1),
            to_notion: Some(1),
        },
        ..base(k)
    };
    let mut session = Session::new(name, spec);
    session.server.set_faults(vec![fault(&session)]);
    let (preview, hash) = session.dry_run();
    assert!(preview.phase_is("new_writes"), "{name}");
    session.apply(&hash.unwrap());
    session.next_cycle();
    session.server.set_faults(Vec::new());
    session.settle(CYCLES + 4);
    session
}

/// The second remote write of a budgeted apply, counted over both services.
fn second_write(endpoint: &str) -> Fault {
    Fault {
        after_write: true,
        ..fault(endpoint, 0, 1)
    }
}

// ---------------------------------------------------------------------------
// Contradicting observations (§13)

/// The GET of a Todoist completion candidate contradicts the active list.
fn contradiction(name: &str, k: usize, cycles: usize) -> Session {
    let spec = Spec {
        complete_todoist: 3,
        ..base(k)
    };
    let mut session = Session::new(name, spec.clone());
    let id = task_id(&spec, Group::CompleteTodoist, 0);
    let mut detail = session.task(&id);
    detail["checked"] = json!(true);
    detail["completed_at"] = json!("2026-11-29T00:00:00Z");
    session.server.set_faults(vec![Fault {
        body: Some(detail),
        ..get_fault(Some(format!("/tasks/{id}")), 200, ALWAYS)
    }]);
    for _ in 0..cycles {
        session.cycle();
    }
    session.server.set_faults(Vec::new());
    session.settle(CYCLES);
    session
}

/// A completed binding outside the list reads as open in its GET.
fn contradiction_completed(k: usize) -> Session {
    let spec = base(k);
    let mut session = Session::new("contradiction-completed", spec.clone());
    let id = task_id(&spec, Group::Completed, 0);
    let mut detail = session.task(&id);
    detail["checked"] = json!(false);
    detail["completed_at"] = Value::Null;
    session.server.set_faults(vec![Fault {
        body: Some(detail),
        ..get_fault(Some(format!("/tasks/{id}")), 200, ALWAYS)
    }]);
    session.settle(CYCLES);
    session
}

// ---------------------------------------------------------------------------
// Registry

pub(super) type Scenario = fn(usize) -> Session;

/// Name, largest completed-binding count worth measuring, and the scenario.
pub(super) fn scenarios() -> Vec<(&'static str, usize, Scenario)> {
    vec![
        ("get-transient-1", usize::MAX, get_transient),
        ("get-held-once", usize::MAX, get_held_once),
        ("get-persistent-1", usize::MAX, |k| get_persistent(k, 1)),
        ("get-persistent-10", usize::MAX, |k| get_persistent(k, 10)),
        ("get-flapping", usize::MAX, get_flapping),
        ("get-apply-recheck", usize::MAX, get_apply_recheck),
        ("get-mid-apply", usize::MAX, get_mid_apply),
        ("get-recovers", usize::MAX, get_recovers),
        ("get-mixed-404-moved", usize::MAX, get_mixed),
        ("get-candidate", usize::MAX, get_candidate),
        ("todoist-429-get-ra0-once", usize::MAX, |k| {
            todoist_429("todoist-429-get-ra0-once", k, true, Some(0), 1)
        }),
        ("todoist-429-get-ra6", usize::MAX, |k| {
            todoist_429("todoist-429-get-ra6", k, true, Some(6), ALWAYS)
        }),
        ("todoist-429-get-none", usize::MAX, |k| {
            todoist_429("todoist-429-get-none", k, true, None, ALWAYS)
        }),
        ("todoist-429-several-ra1", usize::MAX, |k| {
            todoist_429("todoist-429-several-ra1", k, false, Some(1), 4)
        }),
        ("todoist-429-all-gets", usize::MAX, todoist_429_all),
        ("todoist-429-list-once", usize::MAX, |k| {
            let fault = Fault {
                retry_after: Some(0),
                ..fault(server::TODOIST_LIST, 429, 1)
            };
            list_fault("todoist-429-list-once", k, fault, 0)
        }),
        ("todoist-429-list-ra6", usize::MAX, |k| {
            let fault = Fault {
                retry_after: Some(6),
                ..fault(server::TODOIST_LIST, 429, ALWAYS)
            };
            list_fault("todoist-429-list-ra6", k, fault, 2)
        }),
        ("notion-429-query-ra0-once", usize::MAX, |k| {
            let fault = Fault {
                retry_after: Some(0),
                ..fault(server::NOTION_QUERY, 429, 1)
            };
            notion_query_fault("notion-429-query-ra0-once", k, fault, 0)
        }),
        ("notion-429-query-ra1-once", usize::MAX, |k| {
            let fault = Fault {
                retry_after: Some(1),
                ..fault(server::NOTION_QUERY, 429, 1)
            };
            notion_query_fault("notion-429-query-ra1-once", k, fault, 0)
        }),
        ("notion-429-query-none", usize::MAX, |k| {
            notion_query_fault(
                "notion-429-query-none",
                k,
                fault(server::NOTION_QUERY, 429, ALWAYS),
                1,
            )
        }),
        ("notion-429-query-ra61", usize::MAX, |k| {
            let fault = Fault {
                retry_after: Some(61),
                ..fault(server::NOTION_QUERY, 429, ALWAYS)
            };
            notion_query_fault("notion-429-query-ra61", k, fault, 2)
        }),
        ("notion-529-once", usize::MAX, |k| {
            let fault = Fault {
                retry_after: Some(0),
                ..fault(server::NOTION_QUERY, 529, 1)
            };
            notion_query_fault("notion-529-once", k, fault, 0)
        }),
        ("ancestor-429", usize::MAX, |k| {
            ancestor_fault("ancestor-429", k, 429)
        }),
        ("ancestor-503", usize::MAX, |k| {
            ancestor_fault("ancestor-503", k, 503)
        }),
        ("section-429", usize::MAX, |k| {
            section_fault("section-429", k, 429)
        }),
        ("section-503", usize::MAX, |k| {
            section_fault("section-503", k, 503)
        }),
        ("write-429-first", usize::MAX, |k| {
            write_429("write-429-first", k, 0)
        }),
        ("write-429-mid", usize::MAX, |k| {
            write_429("write-429-mid", k, 2)
        }),
        ("write-precheck-429", usize::MAX, precheck_429),
        ("write-readback-503", usize::MAX, readback_failure),
        ("notion-blocked", usize::MAX, |k| {
            let fault = Fault {
                body: Some(blocked_body()),
                ..fault(server::NOTION_QUERY, 429, ALWAYS)
            };
            notion_query_fault("notion-blocked", k, fault, 2)
        }),
        ("read-timeout-once", usize::MAX, |k| {
            read_timeout("read-timeout-once", k, 1)
        }),
        ("read-timeout-persistent", usize::MAX, |k| {
            read_timeout("read-timeout-persistent", k, ALWAYS)
        }),
        ("disconnect-list-once", usize::MAX, |k| {
            list_fault(
                "disconnect-list-once",
                k,
                fault(server::TODOIST_LIST, 0, 1),
                0,
            )
        }),
        ("write-lost-before-apply", usize::MAX, |k| {
            write_lost(
                "write-lost-before-apply",
                k,
                server::TODOIST_COMMANDS,
                false,
            )
        }),
        ("write-lost-after-apply", usize::MAX, |k| {
            write_lost("write-lost-after-apply", k, server::TODOIST_COMMANDS, true)
        }),
        ("notion-patch-lost-after-apply", usize::MAX, |k| {
            write_lost(
                "notion-patch-lost-after-apply",
                k,
                server::NOTION_PATCH,
                true,
            )
        }),
        ("unresolved-3", usize::MAX, unresolved_seeded),
        ("revocation-1", usize::MAX, |k| {
            local_state("revocation-1", k, 1, 0)
        }),
        ("revocations-5", usize::MAX, |k| {
            local_state("revocations-5", k, 5, 0)
        }),
        ("baseline-and-revocation", usize::MAX, |k| {
            local_state("baseline-and-revocation", k, 1, 2)
        }),
        ("revocation-every-cycle", usize::MAX, revocation_every_cycle),
        (
            "create-over-limit-resolved",
            usize::MAX,
            create_over_limit_resolved,
        ),
        ("update-over-limit", usize::MAX, |k| {
            let spec = Spec {
                update: 8,
                limit_update: Some(3),
                ..base(k)
            };
            over_limit("update-over-limit", spec)
        }),
        ("complete-over-limit", usize::MAX, |k| {
            let spec = Spec {
                complete_todoist: 6,
                limit_complete_todoist: Some(2),
                ..base(k)
            };
            over_limit("complete-over-limit", spec)
        }),
        ("revocation-and-update-limit", usize::MAX, |k| {
            let spec = Spec {
                label_revocations: 2,
                update: 3,
                limit_update: Some(4),
                ..base(k)
            };
            over_limit("revocation-and-update-limit", spec)
        }),
        ("semester-start", usize::MAX, |k| {
            let spec = Spec {
                create: 60,
                limit_create: Some(20),
                ..base(k)
            };
            over_limit("semester-start", spec)
        }),
        ("budget-over-limit", usize::MAX, |k| {
            let spec = Spec {
                create: 60,
                limit_create: Some(20),
                budget: ProcessingBudget {
                    create: Some(20),
                    ..ProcessingBudget::default()
                },
                ..base(k)
            };
            over_limit("budget-over-limit", spec)
        }),
        ("budget-semester-start", usize::MAX, |k| {
            let spec = Spec {
                create: 60,
                budget: ProcessingBudget {
                    create: Some(20),
                    ..ProcessingBudget::default()
                },
                ..base(k)
            };
            budgeted("budget-semester-start", spec)
        }),
        ("budget-update-8", usize::MAX, |k| {
            let spec = Spec {
                update: 8,
                budget: ProcessingBudget {
                    update: Some(3),
                    ..ProcessingBudget::default()
                },
                ..base(k)
            };
            budgeted("budget-update-8", spec)
        }),
        ("budget-complete-6", usize::MAX, |k| {
            let spec = Spec {
                complete_todoist: 6,
                budget: ProcessingBudget {
                    to_todoist: Some(2),
                    ..ProcessingBudget::default()
                },
                ..base(k)
            };
            budgeted("budget-complete-6", spec)
        }),
        ("budget-mix", usize::MAX, |k| {
            let spec = Spec {
                create: 3,
                update: 3,
                complete_todoist: 3,
                complete_notion: 2,
                budget: ProcessingBudget {
                    create: Some(1),
                    update: Some(1),
                    to_todoist: Some(1),
                    to_notion: Some(1),
                },
                ..base(k)
            };
            budgeted("budget-mix", spec)
        }),
        // The same work as the budget scenarios above, without a budget (5E-5E):
        // the single large apply that the budget splits into several.
        ("nobudget-semester-start", usize::MAX, |k| {
            let spec = Spec {
                create: 60,
                ..base(k)
            };
            budgeted("nobudget-semester-start", spec)
        }),
        ("nobudget-update-8", usize::MAX, |k| {
            let spec = Spec {
                update: 8,
                ..base(k)
            };
            budgeted("nobudget-update-8", spec)
        }),
        ("nobudget-complete-6", usize::MAX, |k| {
            let spec = Spec {
                complete_todoist: 6,
                ..base(k)
            };
            budgeted("nobudget-complete-6", spec)
        }),
        ("nobudget-mix", usize::MAX, |k| {
            let spec = Spec {
                create: 3,
                update: 3,
                complete_todoist: 3,
                complete_notion: 2,
                ..base(k)
            };
            budgeted("nobudget-mix", spec)
        }),
        ("budget-revocation-and-update", usize::MAX, |k| {
            let spec = Spec {
                label_revocations: 2,
                update: 3,
                budget: ProcessingBudget {
                    update: Some(2),
                    ..ProcessingBudget::default()
                },
                ..base(k)
            };
            budgeted("budget-revocation-and-update", spec)
        }),
        ("budget-external-change", usize::MAX, |k| {
            budget_interrupted("budget-external-change", k, |session| {
                // The deferred one of the two Todoist completions.
                let id = task_id(&session.spec, Group::CompleteTodoist, 1);
                let mut detail = session.task(&id);
                detail["content"] = json!("外部で変更");
                Fault {
                    after_write: true,
                    body: Some(detail),
                    ..get_fault(Some(format!("/tasks/{id}")), 200, 1)
                }
            })
        }),
        ("budget-429-mid-apply", usize::MAX, |k| {
            budget_interrupted("budget-429-mid-apply", k, |_| Fault {
                after_write: true,
                retry_after: Some(0),
                ..fault(server::TODOIST_LIST, 429, ATTEMPTS)
            })
        }),
        ("budget-write-lost", usize::MAX, |k| {
            budget_interrupted("budget-write-lost", k, |_| {
                second_write(server::TODOIST_COMMANDS)
            })
        }),
        ("contradiction-once", usize::MAX, |k| {
            contradiction("contradiction-once", k, 1)
        }),
        ("contradiction-persistent", usize::MAX, |k| {
            contradiction("contradiction-persistent", k, 3)
        }),
        (
            "contradiction-completed",
            usize::MAX,
            contradiction_completed,
        ),
    ]
}

pub(super) fn find(name: &str) -> Scenario {
    scenarios()
        .into_iter()
        .find(|(found, _, _)| *found == name)
        .unwrap_or_else(|| panic!("no scenario {name}"))
        .2
}

/// What a whole scenario did.
pub(super) fn summary(session: &Session, wall_ms: f64) -> Value {
    let sum = |field: fn(&Record) -> usize| session.records.iter().map(field).sum::<usize>();
    let apply_blocks: Vec<_> = session
        .records
        .iter()
        .filter_map(|record| {
            record
                .block
                .as_ref()
                .map(|block| format!("{}:{}:{block}", record.cycle, record.step))
        })
        .collect();
    json!({
        "record":"summary","scenario":session.name,"completed":session.spec.completed,
        "cycles":session.cycle,"settled_at":session.settled,
        "steps":session.records.len(),
        "notion_requests":sum(|r| r.notion_requests),
        "todoist_requests":sum(|r| r.todoist_requests),
        "individual_gets":sum(|r| r.individual_gets),
        "retries":sum(|r| r.retries),
        "failed_responses":sum(|r| r.failed_responses),
        "writes_arrived":sum(|r| r.writes_arrived),
        "writes_applied":sum(|r| r.writes_applied),
        "writes_duplicate":sum(|r| r.writes_duplicate),
        "elapsed_ms":session.records.iter().map(|r| r.elapsed_ms).sum::<f64>(),
        "wall_ms":wall_ms,
        "blocks":apply_blocks,
        "final_held":session.records.last().map(|r| r.held.clone()),
        "final_unresolved":session.records.last().map(|r| r.unresolved),
    })
}

/// `AM_BENCH_FAULTS=100,1000` measures every scenario at those counts.
#[test]
fn bench_faults() {
    let Some(list) = std::env::var("AM_BENCH_FAULTS")
        .ok()
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    let counts: Vec<usize> = list
        .split(',')
        .map(|count| count.trim().parse().expect("a completed-binding count"))
        .collect();
    let only = std::env::var("AM_BENCH_ONLY").ok();
    // `AM_BENCH_VARIANT=observed` keeps a permanently held completion candidate,
    // so that every capture observes the completed bindings and each fault is
    // met in every cycle (5E-5E). The default is the 5E-3 condition.
    let variant = match std::env::var("AM_BENCH_VARIANT").as_deref() {
        Ok("observed") => Variant::Observed,
        Ok("quiet") => Variant::Quiet,
        Ok("base") | Err(_) => Variant::Base,
        Ok(other) => panic!("unknown AM_BENCH_VARIANT {other}"),
    };
    let path = std::env::var_os("AM_BENCH_OUT").map_or_else(
        || {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target/am-bench")
                .join(format!(
                    "faults-{}.jsonl",
                    Utc::now().format("%Y%m%dT%H%M%SZ")
                ))
        },
        PathBuf::from,
    );
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut output = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .expect("a new output file");
    let environment = json!({
        "record":"environment","os":std::env::consts::OS,"arch":std::env::consts::ARCH,
        "logical_cpus":std::thread::available_parallelism().map(usize::from).ok(),
        "profile":if cfg!(debug_assertions) { "debug" } else { "release" },
        "all_features":cfg!(feature = "synthetic-https-fixture"),
        "counts":counts,"variant":format!("{variant:?}"),"in_process":true,"notion_request_interval_ms":0,
        "notion_retry_base_ms":0,"started_at":Utc::now(),
    });
    writeln!(output, "{environment}").unwrap();
    for &count in &counts {
        for (name, largest, scenario) in scenarios() {
            if only
                .as_ref()
                .is_some_and(|only| !name.contains(only.as_str()))
            {
                continue;
            }
            if count > largest {
                writeln!(
                    output,
                    "{}",
                    json!({"record":"skipped","scenario":name,"completed":count,
                        "reason":"estimated from the model instead"})
                )
                .unwrap();
                continue;
            }
            eprintln!("{name} with {count} completed bindings");
            let started = Instant::now();
            let session = run_variant(scenario, variant, count);
            let wall_ms = started.elapsed().as_secs_f64() * 1_000.0;
            for record in &session.records {
                let mut line = serde_json::to_value(record).unwrap();
                line["record"] = json!("step");
                writeln!(output, "{line}").unwrap();
            }
            writeln!(output, "{}", summary(&session, wall_ms)).unwrap();
            output.flush().unwrap();
        }
    }
    eprintln!("fault results: {}", path.display());
}
