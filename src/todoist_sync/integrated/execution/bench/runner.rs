//! Run one dry-run or apply against the synthetic server and measure it.
//! Benchmarks run each step in a child process, like one CLI command, so that
//! peak memory excludes the server and the data generator.

use std::{
    io::{Read as _, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::notion::NotionClient;
use crate::todoist::TodoistClient;

use super::data::{Spec, target};
use super::server::{self, Entry, READER_TOKEN, Server, WRITER_TOKEN};
use super::*;

pub(super) const REQUEST_ENV: &str = "AM_BENCH_CHILD_REQUEST";
const CHILD_TIMEOUT: Duration = Duration::from_secs(1_800);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) enum Op {
    /// What `status` does with the StateStore: open it read-only and count.
    Status,
    Preview,
    Apply {
        hash: String,
    },
}

#[derive(Serialize, Deserialize)]
struct Request {
    address: std::net::SocketAddr,
    directory: PathBuf,
    spec: Spec,
    op: Op,
}

/// What the synchronization itself reported.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Outcome {
    pub(super) elapsed_us: u64,
    /// Duration of the apply call. A stand-in for the Writer lock holding time,
    /// which also includes the work before the lock is taken.
    pub(super) lock_us: Option<u64>,
    pub(super) phase: Option<String>,
    pub(super) hash: Option<String>,
    pub(super) block: Option<String>,
    pub(super) within_limits: Option<bool>,
    /// Preview only: whether completed bindings could be left unobserved.
    #[serde(default)]
    pub(super) dormancy: Option<bool>,
    /// Planned actions of a preview, or operation statuses of an apply.
    pub(super) counts: BTreeMap<String, usize>,
    /// Reasons of the held entries of a preview, by variant names only.
    #[serde(default)]
    pub(super) held: BTreeMap<String, usize>,
    /// Apply only: whether a new preview is required, and unresolved intents.
    #[serde(default)]
    pub(super) repreview_required: Option<bool>,
    #[serde(default)]
    pub(super) pending: BTreeMap<String, usize>,
    pub(super) notion_logical_reads: usize,
    pub(super) notion_retries: usize,
    pub(super) peak_memory_bytes: Option<u64>,
    pub(super) start_peak_memory_bytes: Option<u64>,
}

/// Perform one step in the current process.
pub(super) fn execute(
    address: std::net::SocketAddr,
    directory: &Path,
    spec: &Spec,
    op: &Op,
) -> Outcome {
    let start_peak_memory_bytes = peak_memory_bytes();
    if matches!(op, Op::Status) {
        let started = Instant::now();
        let summary = StateStore::open_read_only(directory, &target())
            .unwrap()
            .summary()
            .unwrap();
        return Outcome {
            elapsed_us: started.elapsed().as_micros() as u64,
            counts: BTreeMap::from([("bindings".into(), summary.bindings)]),
            start_peak_memory_bytes,
            peak_memory_bytes: peak_memory_bytes(),
            ..Outcome::default()
        };
    }
    with_input(address, directory, spec, |input, clients| {
        let mut outcome = perform(input, op);
        for client in clients {
            let (reads, retries) = client.read_counts();
            outcome.notion_logical_reads += reads;
            outcome.notion_retries += retries;
        }
        outcome.start_peak_memory_bytes = start_peak_memory_bytes;
        outcome.peak_memory_bytes = peak_memory_bytes();
        outcome
    })
}

/// The product input of one command against the synthetic server, and the two
/// Notion clients for their counts.
pub(super) fn with_input<T>(
    address: std::net::SocketAddr,
    directory: &Path,
    spec: &Spec,
    run: impl FnOnce(IntegratedApplyInput<'_>, [&NotionClient; 2]) -> T,
) -> T {
    let timeout = Duration::from_millis(spec.client_timeout_ms);
    let reader: NotionClient = notion_mock::loopback_client(address, READER_TOKEN, timeout);
    let writer_client = notion_mock::loopback_client(address, WRITER_TOKEN, timeout);
    let todoist = TodoistClient::for_mock(address, todoist_mock::TOKEN, timeout).unwrap();
    let notion_target = notion_mock::target();
    let properties = snapshot::read_properties();
    let target = target();
    let settings = MappingSettings::default();
    // Like the CLI, supply the Completion Writer only when this condition needs it.
    let writer = (spec.to_notion && spec.complete_notion > 0).then(|| {
        NotionCompletionWriter::new(
            &writer_client,
            NotionCompletionTarget {
                data_source_id: target.notion_data_source_id.clone(),
                parent_database_id: PARENT.into(),
                writer_bot_id: OTHER_BOT.into(),
                status_property_id: "private".into(),
                complete_option_id: "done".into(),
            },
        )
        .unwrap()
    });
    let input = IntegratedApplyInput {
        metadata: ApplyInput {
            notion: &reader,
            notion_target: &notion_target,
            notion_properties: &properties,
            todoist: &todoist,
            state_directory: directory,
            target: &target,
            settings: &settings,
            limits: spec.limits(),
        },
        notion_writer: writer.as_ref(),
        safety: None,
        completion_limits: spec.completion_limits(),
        budget: spec.budget,
        review_policy: Some(ReviewPolicy {
            reader_bot_id: BOT,
            notion_completion_target: writer.as_ref().map(NotionCompletionWriter::target),
            directions: WriteDirections {
                metadata: true,
                to_todoist: spec.to_todoist,
                to_notion: spec.to_notion,
            },
        }),
    };
    run(input, [&reader, &writer_client])
}

fn perform(input: IntegratedApplyInput<'_>, op: &Op) -> Outcome {
    let mut outcome = Outcome::default();
    let started = Instant::now();
    match op {
        Op::Status => unreachable!("returned above"),
        Op::Preview => match preview_integrated(input) {
            Ok(preview) => {
                outcome.elapsed_us = started.elapsed().as_micros() as u64;
                outcome.phase = Some(name(&preview.phase));
                outcome.hash = Some(preview.hash.as_str().into());
                outcome.within_limits = Some(preview.within_limits());
                outcome.dormancy = Some(preview.plan.dormancy.enabled);
                for entry in &preview.plan.entries {
                    let kind = match &entry.action {
                        IntegratedAction::CreateTodoist(_) => "create",
                        IntegratedAction::UpdateTodoist(_) => "update",
                        IntegratedAction::CompleteTodoist(_) => "complete_todoist",
                        IntegratedAction::CompleteNotion { .. } => "complete_notion",
                        IntegratedAction::InitializeBaseline(_) => "initialize_baseline",
                        IntegratedAction::UpdateBaseline(_) => "update_baseline",
                        IntegratedAction::Recover(_) => "recover",
                        IntegratedAction::Unchanged => "unchanged",
                        IntegratedAction::Skipped(_) => "skipped",
                        IntegratedAction::Held(hold) => {
                            let reason = hold_label(&serde_json::to_value(hold).unwrap(), 3);
                            *outcome.held.entry(reason).or_default() += 1;
                            "held"
                        }
                        IntegratedAction::Dormant => "dormant",
                        IntegratedAction::Deferred(_) => "deferred",
                    };
                    *outcome.counts.entry(kind.into()).or_default() += 1;
                }
                if !preview.label_revocations.is_empty() {
                    outcome
                        .counts
                        .insert("label_revocation".into(), preview.label_revocations.len());
                }
            }
            Err(block) => outcome.block = Some(format!("{block:?}")),
        },
        Op::Apply { hash } => {
            let hash = IntegratedPlanHash::parse(hash).unwrap();
            let report = apply_integrated_reviewed(input, &hash, |_, preview| {
                Some(preview.required_scopes.clone())
            });
            let elapsed = started.elapsed().as_micros() as u64;
            outcome.elapsed_us = elapsed;
            outcome.lock_us = Some(elapsed);
            outcome.phase = report.phase.as_ref().map(name);
            outcome.block = report.block.as_ref().map(|block| format!("{block:?}"));
            for operation in &report.operations {
                *outcome.counts.entry(name(&operation.status)).or_default() += 1;
            }
            outcome.repreview_required = Some(report.repreview_required);
            for (state, count) in &report.pending_by_state {
                outcome.pending.insert(format!("{state:?}"), *count);
            }
        }
    }
    if outcome.elapsed_us == 0 {
        outcome.elapsed_us = started.elapsed().as_micros() as u64;
    }
    outcome
}

/// `Completion/TodoistObservation` for nested enum variants. Field values are
/// not included, so no identifiers or titles reach the output.
fn hold_label(value: &Value, depth: usize) -> String {
    match value {
        Value::String(variant) => variant.clone(),
        Value::Object(map) if map.len() == 1 => {
            let (variant, inner) = map.iter().next().unwrap();
            let nested = match inner {
                Value::String(_) | Value::Object(_) if depth > 1 => hold_label(inner, depth - 1),
                _ => String::new(),
            };
            let variant_like = |text: &str| text.starts_with(|c: char| c.is_ascii_uppercase());
            if variant_like(variant) && variant_like(&nested) {
                format!("{variant}/{nested}")
            } else if variant_like(variant) {
                variant.clone()
            } else {
                "other".into()
            }
        }
        _ => "other".into(),
    }
}

fn name(value: &impl Serialize) -> String {
    serde_json::to_value(value)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

/// The child entry point. Without a request it does nothing.
pub(super) fn run_child() {
    let Some(path) = std::env::var_os(REQUEST_ENV).map(PathBuf::from) else {
        return;
    };
    let request: Request = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let outcome = execute(
        request.address,
        &request.directory,
        &request.spec,
        &request.op,
    );
    fs::write(
        path.with_extension("result"),
        serde_json::to_vec(&outcome).unwrap(),
    )
    .unwrap();
}

/// Run one step in a new process of this test binary.
pub(super) fn execute_in_child(
    child_test: &str,
    server: &Server,
    directory: &Path,
    spec: &Spec,
    op: &Op,
) -> Outcome {
    let exchange = tempfile::tempdir().unwrap();
    let path = exchange.path().join("request.json");
    let request = Request {
        address: server.address,
        directory: directory.to_owned(),
        spec: spec.clone(),
        op: op.clone(),
    };
    fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
    let (_, test) = child_test.split_once("::").unwrap();
    let mut child = crate::test_spawn_gate::spawn(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(REQUEST_ENV, &path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit()),
    )
    .unwrap();
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > CHILD_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            panic!("benchmark child did not finish");
        }
        thread::sleep(Duration::from_millis(5));
    };
    assert!(status.success(), "benchmark child failed: {status}");
    serde_json::from_slice(&fs::read(path.with_extension("result")).unwrap()).unwrap()
}

#[derive(Debug, Clone, Default, Serialize)]
pub(super) struct Traffic {
    /// TCP connections accepted while this step ran. Set by the caller.
    pub(super) connections: usize,
    pub(super) notion_requests: usize,
    pub(super) todoist_requests: usize,
    pub(super) by_endpoint: BTreeMap<String, usize>,
    /// Counted by the courses schema read, which each capture performs once.
    pub(super) captures: usize,
    /// Assignment schema reads outside a capture.
    pub(super) single_observations: usize,
    /// Every individual task GET, including readbacks.
    pub(super) individual_gets: usize,
    pub(super) retries: usize,
    pub(super) failed_responses: usize,
    /// Mutating requests that arrived, applied and applied again.
    pub(super) writes_arrived: usize,
    pub(super) writes_applied: usize,
    pub(super) writes_duplicate: usize,
    /// Time the server spent on requests, including injected latency.
    pub(super) server_busy_us: u64,
    pub(super) server_busy_by_endpoint_us: BTreeMap<String, u64>,
}

impl Traffic {
    pub(super) fn of(log: &[Entry]) -> Self {
        let mut traffic = Self::default();
        for entry in log {
            if entry.notion() {
                traffic.notion_requests += 1;
            } else {
                traffic.todoist_requests += 1;
            }
            *traffic
                .by_endpoint
                .entry(entry.endpoint.into())
                .or_default() += 1;
            traffic.retries += usize::from(entry.retry);
            traffic.failed_responses += usize::from(entry.status != 200 && entry.status != 404);
            traffic.writes_arrived += usize::from(entry.mutating);
            traffic.writes_applied += usize::from(entry.applied);
            traffic.writes_duplicate += usize::from(entry.duplicate);
            traffic.server_busy_us += entry.busy_us;
            *traffic
                .server_busy_by_endpoint_us
                .entry(entry.endpoint.into())
                .or_default() += entry.busy_us;
        }
        let count = |label: &str| traffic.by_endpoint.get(label).copied().unwrap_or(0);
        traffic.captures = count(server::NOTION_COURSES_SCHEMA);
        traffic.single_observations = count(server::NOTION_ASSIGNMENTS_SCHEMA)
            .saturating_sub(count(server::NOTION_COURSES_SCHEMA));
        traffic.individual_gets = count(server::TODOIST_TASK);
        traffic
    }
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct Database {
    pub(super) bytes: u64,
    /// SQLite header change counter: one per committed write transaction in
    /// rollback journal mode.
    pub(super) change_counter: u32,
    pub(super) bindings: i64,
    pub(super) intents: BTreeMap<String, i64>,
    /// Intents whose first possible send was recorded before sending.
    pub(super) journaled_sends: i64,
}

pub(super) fn database(directory: &Path) -> Database {
    let path = directory.join(DATABASE_NAME);
    let mut header = [0; 4];
    let mut file = fs::File::open(&path).unwrap();
    file.seek(SeekFrom::Start(24)).unwrap();
    file.read_exact(&mut header).unwrap();
    drop(file);
    let connection =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let scalar = |sql: &str| -> i64 { connection.query_row(sql, [], |row| row.get(0)).unwrap() };
    let mut intents = BTreeMap::new();
    for table in ["intents", "completion_intents"] {
        intents.insert(
            table.to_owned(),
            scalar(&format!("SELECT count(*) FROM {table}")),
        );
    }
    Database {
        bytes: fs::metadata(&path).unwrap().len(),
        change_counter: u32::from_be_bytes(header),
        bindings: scalar("SELECT count(*) FROM bindings"),
        intents,
        journaled_sends: scalar(
            "SELECT (SELECT count(*) FROM intents WHERE first_possible_send_at IS NOT NULL)
                  + (SELECT count(*) FROM completion_intents WHERE first_possible_send_at IS NOT NULL)",
        ),
    }
}

/// Poll the directory entry of the rollback journal. Short-lived journals can be
/// missed, so the maximum is a lower bound.
pub(super) struct JournalSampler {
    stop: Arc<AtomicBool>,
    largest: Arc<AtomicU64>,
    worker: thread::JoinHandle<()>,
}

impl JournalSampler {
    pub(super) fn start(directory: &Path) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let largest = Arc::new(AtomicU64::new(0));
        let (done, size, directory) = (stop.clone(), largest.clone(), directory.to_owned());
        let worker = thread::spawn(move || {
            let journal = format!("{DATABASE_NAME}-journal");
            while !done.load(Ordering::Relaxed) {
                // A directory listing does not open the journal itself.
                for entry in fs::read_dir(&directory).into_iter().flatten().flatten() {
                    if entry.file_name().to_str() == Some(journal.as_str())
                        && let Ok(metadata) = entry.metadata()
                    {
                        size.fetch_max(metadata.len(), Ordering::Relaxed);
                    }
                }
                thread::sleep(Duration::from_millis(1));
            }
        });
        Self {
            stop,
            largest,
            worker,
        }
    }

    pub(super) fn finish(self) -> u64 {
        self.stop.store(true, Ordering::Relaxed);
        self.worker.join().unwrap();
        self.largest.load(Ordering::Relaxed)
    }
}

#[cfg(windows)]
fn peak_memory_bytes() -> Option<u64> {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        page_fault_count: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged_pool: usize,
        quota_paged_pool: usize,
        quota_peak_non_paged_pool: usize,
        quota_non_paged_pool: usize,
        pagefile: usize,
        peak_pagefile: usize,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            counters: *mut Counters,
            size: u32,
        ) -> i32;
    }
    let mut counters = Counters {
        size: size_of::<Counters>() as u32,
        ..Counters::default()
    };
    // SAFETY: the pseudo handle needs no release, and `counters` is a writable
    // structure of the declared size.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.size) };
    (ok != 0).then_some(counters.peak_working_set as u64)
}

#[cfg(target_os = "linux")]
fn peak_memory_bytes() -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib * 1024)
}

#[cfg(target_os = "macos")]
fn peak_memory_bytes() -> Option<u64> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: `getrusage` fills the provided structure on success.
    let code = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    // SAFETY: initialized when the call succeeded.
    (code == 0).then(|| unsafe { usage.assume_init() }.ru_maxrss as u64)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn peak_memory_bytes() -> Option<u64> {
    None
}
