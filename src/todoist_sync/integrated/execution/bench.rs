//! Phase 3E-5E-1: benchmark base for the Todoist integration.
//!
//! `model_tests` verify request counts in the ordinary regression and contain
//! no time limits. Timing runs only when `AM_BENCH` is set; see
//! docs/TODOIST-PERFORMANCE-PLAN.md.

use std::{
    io::Write as _,
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use chrono::Utc;

use crate::{
    notion::NotionCompletionWriter,
    todoist_sync::state::{IntentOperation, StateStore},
};

use super::*;

#[path = "bench/budget_tests.rs"]
mod budget_tests;
#[path = "bench/data.rs"]
mod data;
#[path = "bench/deadline_tests.rs"]
mod deadline_tests;
#[path = "bench/dormant_tests.rs"]
mod dormant_tests;
#[path = "bench/expect.rs"]
mod expect;
#[path = "bench/fault_tests.rs"]
mod fault_tests;
#[path = "bench/faults.rs"]
mod faults;
#[path = "bench/full_tests.rs"]
mod full_tests;
#[path = "bench/model_tests.rs"]
mod model_tests;
#[path = "bench/rate_limit_tests.rs"]
mod rate_limit_tests;
#[path = "bench/runner.rs"]
mod runner;
#[path = "bench/server.rs"]
mod server;
#[path = "bench/server_tests.rs"]
mod server_tests;

use data::{Dataset, Spec};
use runner::{JournalSampler, Op, Traffic};
use server::{Fault, Server};

const CHILD_TEST: &str = concat!(module_path!(), "::bench_child");

#[test]
fn bench_child() {
    runner::run_child();
}

/// `AM_BENCH=smoke` runs the built-in small conditions. Any other value is the
/// path of a JSON array of conditions.
#[test]
fn bench_run() {
    // Unset or empty: the ordinary regression measures nothing.
    let Some(selection) = std::env::var("AM_BENCH")
        .ok()
        .filter(|value| !value.is_empty())
    else {
        return;
    };
    let specs = if selection == "smoke" {
        smoke()
    } else {
        // Cargo runs library tests from the package root.
        let bytes = fs::read(&selection).expect("AM_BENCH specification file");
        // Windows PowerShell 5.1 writes UTF-8 with a byte order mark.
        serde_json::from_slice(bytes.strip_prefix("\u{feff}".as_bytes()).unwrap_or(&bytes))
            .expect("AM_BENCH specification JSON")
    };
    let number = |key: &str, default| {
        std::env::var(key).map_or(default, |value| value.parse::<usize>().expect("a count"))
    };
    let (warmup, samples) = (number("AM_BENCH_WARMUP", 1), number("AM_BENCH_SAMPLES", 3));
    let only = std::env::var("AM_BENCH_ONLY").ok();
    let path = std::env::var_os("AM_BENCH_OUT").map_or_else(
        || {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target/am-bench")
                .join(format!(
                    "bench-{}.jsonl",
                    Utc::now().format("%Y%m%dT%H%M%SZ")
                ))
        },
        PathBuf::from,
    );
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut output = fs::File::create(&path).unwrap();
    let environment = json!({
        "record":"environment",
        "os":std::env::consts::OS,
        "arch":std::env::consts::ARCH,
        "logical_cpus":thread::available_parallelism().map(usize::from).ok(),
        "rustc":rustc_version(),
        "profile":if cfg!(debug_assertions) { "debug" } else { "release" },
        "all_features":cfg!(feature = "synthetic-https-fixture"),
        "warmup":warmup,"samples":samples,
        "notion_request_interval_ms":0,
        "connections":"keep-alive",
        "started_at":Utc::now(),
    });
    writeln!(output, "{environment}").unwrap();
    let mut invalid = Vec::new();
    for spec in specs {
        if only.as_ref().is_some_and(|only| !spec.name.contains(only)) {
            continue;
        }
        eprintln!("benchmark {}", spec.name);
        let seeding = Instant::now();
        let dataset = data::build(&spec);
        writeln!(
            output,
            "{}",
            json!({"record":"condition","spec":spec,
                "seed_ms":seeding.elapsed().as_millis() as u64,
                "database":runner::database(dataset.directory.path())})
        )
        .unwrap();
        let mut timings = BTreeMap::<(usize, &str), Vec<[u64; 3]>>::new();
        let mut rejected = 0;
        for sample in 0..warmup + samples {
            let warm = sample < warmup;
            let run = panic::catch_unwind(AssertUnwindSafe(|| {
                run_sample(
                    &spec,
                    &dataset,
                    spec.behaviour(),
                    |server, directory, op| {
                        runner::execute_in_child(CHILD_TEST, server, directory, &spec, op)
                    },
                )
            }));
            // A sample with any problem is recorded and left out as a whole.
            let (steps, problems) = match run {
                Ok(steps) => {
                    let problems = expect::check(&spec, &steps);
                    (steps, problems)
                }
                Err(cause) => (Vec::new(), Some(vec![panic_message(&cause)])),
            };
            let validation = match &problems {
                None => "not_applicable",
                Some(problems) if problems.is_empty() => "ok",
                Some(_) => "failed",
            };
            if validation == "failed" {
                rejected += usize::from(!warm);
                invalid.push(format!("{} sample {sample}", spec.name));
                eprintln!("INVALID {} sample {sample}: {problems:?}", spec.name);
                writeln!(
                    output,
                    "{}",
                    json!({"record":"anomaly","name":spec.name,"sample":sample,
                        "warmup":warm,"problems":problems})
                )
                .unwrap();
            }
            for step in steps {
                if !warm && validation != "failed" {
                    timings.entry((step.cycle, step.kind)).or_default().push([
                        step.outcome.elapsed_us,
                        step.traffic.server_busy_us,
                        step.outcome
                            .elapsed_us
                            .saturating_sub(step.traffic.server_busy_us),
                    ]);
                }
                writeln!(
                    output,
                    "{}",
                    json!({"record":"step","name":spec.name,"sample":sample,"warmup":warm,
                        "validation":validation,"cycle":step.cycle,"step":step.kind,"outcome":step.outcome,
                        "traffic":step.traffic,"database_before":step.before,
                        "database_after":step.after,
                        "commits":step.after.change_counter - step.before.change_counter,
                        "journal_sampled_max_bytes":step.journal})
                )
                .unwrap();
            }
        }
        for ((cycle, kind), rows) in timings {
            let column = |index: usize| {
                let mut values: Vec<u64> = rows.iter().map(|row| row[index]).collect();
                values.sort_unstable();
                // Nearest rank. A p95 of fewer than 20 samples is not reported.
                let rank = |percent: usize| values[(values.len() * percent).div_ceil(100) - 1];
                json!({"p50":rank(50),"p95":(values.len() >= 20).then(|| rank(95)),
                    "max":values.last()})
            };
            writeln!(
                output,
                "{}",
                json!({"record":"summary","name":spec.name,"cycle":cycle,"step":kind,
                    "samples":rows.len(),"invalid_samples":rejected,"elapsed_us":column(0),"server_busy_us":column(1),
                    "outside_server_us":column(2)})
            )
            .unwrap();
        }
    }
    eprintln!("benchmark results: {}", path.display());
    assert!(
        invalid.is_empty(),
        "{} invalid samples, first: {:?}",
        invalid.len(),
        invalid.first()
    );
}

fn panic_message(cause: &Box<dyn std::any::Any + Send>) -> String {
    cause
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| cause.downcast_ref::<&str>().map(|text| (*text).to_owned()))
        .unwrap_or_else(|| "panic".into())
}

fn rustc_version() -> Option<String> {
    let child = crate::test_spawn_gate::spawn(
        Command::new("rustc")
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    )
    .ok()?;
    let output = child.wait_with_output().ok()?;
    String::from_utf8(output.stdout)
        .ok()
        .map(|text| text.trim().to_owned())
}

struct Step {
    cycle: usize,
    kind: &'static str,
    outcome: runner::Outcome,
    traffic: Traffic,
    before: runner::Database,
    after: runner::Database,
    journal: u64,
}

/// Start from a copy of the seeded StateStore and remote state, then dry-run and
/// apply until the plan has nothing left to do or the cycle limit is reached.
fn run_sample(
    spec: &Spec,
    dataset: &Dataset,
    behaviour: server::Behaviour,
    execute: impl Fn(&Server, &Path, &Op) -> runner::Outcome,
) -> Vec<Step> {
    let directory = tempfile::tempdir().unwrap();
    fs::copy(
        dataset.directory.path().join(DATABASE_NAME),
        directory.path().join(DATABASE_NAME),
    )
    .unwrap();
    let server = Server::start(dataset.world.clone(), behaviour);
    let step = |cycle, kind, op: &Op| {
        let before = runner::database(directory.path());
        let start = server.log_len();
        let connected = server.connections();
        let sampler = JournalSampler::start(directory.path());
        let outcome = execute(&server, directory.path(), op);
        let journal = sampler.finish();
        let mut traffic = Traffic::of(&server.log_since(start));
        traffic.connections = server.connections() - connected;
        Step {
            cycle,
            kind,
            outcome,
            traffic,
            before,
            after: runner::database(directory.path()),
            journal,
        }
    };
    let mut steps = Vec::new();
    if spec.measure_status {
        steps.push(step(0, "status", &Op::Status));
    }
    for cycle in 0..spec.max_cycles.max(1) {
        let preview = step(cycle, "dry-run", &Op::Preview);
        let unchanged = preview.outcome.phase.as_deref() == Some("unchanged");
        let apply = !unchanged || (cycle == 0 && spec.apply_unchanged);
        let next = apply.then(|| preview.outcome.hash.clone()).flatten();
        steps.push(preview);
        let Some(hash) = next else {
            break;
        };
        steps.push(step(cycle, "apply", &Op::Apply { hash }));
        if unchanged {
            break;
        }
    }
    steps
}

/// The small conditions of Phase 3E-5E-1.
fn smoke() -> Vec<Spec> {
    let spec = |name: &str| Spec {
        name: name.into(),
        ..Spec::default()
    };
    let fault = |retry_after| Fault {
        endpoint: server::TODOIST_TASK.into(),
        status: 429,
        retry_after: Some(retry_after),
        count: 1,
        ..Fault::default()
    };
    vec![
        Spec {
            courses: 2,
            unchanged: 10,
            ..spec("active10-completed0")
        },
        Spec {
            courses: 2,
            unchanged: 10,
            completed: 100,
            ..spec("active10-completed100")
        },
        Spec {
            unchanged: 9,
            update: 1,
            ..spec("update1")
        },
        Spec {
            unchanged: 10,
            create: 1,
            ..spec("create1")
        },
        Spec {
            courses: 5,
            unchanged: 10,
            completed: 4,
            notion_page_size: 3,
            todoist_page_size: 3,
            ..spec("multipage")
        },
        Spec {
            unchanged: 10,
            completed: 5,
            faults: vec![fault(0)],
            ..spec("429-retry-after-0")
        },
        Spec {
            unchanged: 10,
            completed: 5,
            faults: vec![fault(6)],
            ..spec("429-retry-after-6")
        },
        Spec {
            unchanged: 8,
            baseline_pending: 2,
            create: 1,
            ..spec("local-state-mixed")
        },
        Spec {
            courses: 1,
            unchanged: 5,
            update: 2,
            label_revocations: 1,
            limit_update: Some(2),
            ..spec("update-limit-exceeded")
        },
    ]
}
