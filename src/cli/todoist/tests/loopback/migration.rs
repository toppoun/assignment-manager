//! Phase 3E-5E-5A: moving from plan v5 and write policy v3, and the CLI output
//! of the full observation.

use assignment_manager::todoist::{CommandOutcome, CommandResult};
use assignment_manager::todoist_sync::{Change, UpdateFields, state::IntentState};

use super::super::{WRITE_SCOPES, as_previous_policy};
use super::*;

#[test]
fn a_previous_grant_cannot_write_and_a_previous_intent_still_recovers() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    let bridge = Bridge::start();
    let clients = |config: &Settings| bridge.clients(config);
    create_bound(&bridge, &config);
    run(
        Action::Enable(ApprovalScope::MetadataRecovery),
        &config,
        clients,
        |_| true,
    )
    .unwrap();
    as_previous_policy(&config, &WRITE_SCOPES[..1]);
    bridge.remote.lock().unwrap().title = Some("版を上げた後の更新".into());

    let plan = || {
        run(
            Action::DryRun { detail: false },
            &config,
            clients,
            no_prompt,
        )
        .unwrap()
        .1
    };
    let review = plan();
    assert_eq!(review["approvals"]["metadata_write"], "stale");
    assert_eq!(review["missing_approvals"], json!(["metadata_write"]));
    assert_eq!(review["can_apply"], false);
    let hash = IntegratedPlanHash::parse(review["plan_hash"].as_str().unwrap()).unwrap();
    let before = fs::read(database(&config)).unwrap();
    let (exit, report) = run(Action::Apply(hash), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 2);
    assert_eq!(report["error"], "approval_stale");
    assert_eq!(report["missing_approvals"], json!(["metadata_write"]));
    // A hash of the previous plan version is refused before any lookup.
    let refused = run(
        Action::UnsupportedPlanHash,
        &config,
        no_credentials,
        no_prompt,
    )
    .unwrap_err();
    assert_eq!(
        (refused.status, refused.code, refused.exit),
        ("blocked", "plan_hash_version_unsupported", 2)
    );
    assert_eq!(fs::read(database(&config)).unwrap(), before);
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 1);

    // An unresolved update left behind by the previous build.
    let uuid = "00000000-0000-4000-8000-000000000093";
    {
        let now = chrono::Utc::now();
        let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
        let managed = writer.read().binding(PAGE).unwrap().unwrap().managed;
        writer
            .prepare(
                PAGE,
                uuid,
                IntentOperation::Update {
                    task_id: "SyntheticTask".into(),
                    changes: Box::new(UpdateFields {
                        content: Some(Change {
                            before: managed.content.unwrap(),
                            after: "版を上げた後の更新".into(),
                        }),
                        due: None,
                        priority: None,
                        description: None,
                        labels: None,
                    }),
                },
                now,
            )
            .unwrap();
        writer.mark_possible_send(uuid, now).unwrap();
        writer
            .record_remote_success(
                &CommandResult {
                    uuid: uuid.into(),
                    outcome: CommandOutcome::Updated,
                },
                now,
            )
            .unwrap();
        bridge.remote.lock().unwrap().task.as_mut().unwrap()["content"] =
            json!("版を上げた後の更新");
    }
    let intent = || {
        StateStore::open_read_only(&config.directory, &config.target)
            .unwrap()
            .intent(uuid)
            .unwrap()
    };
    let saved = intent().command_json().to_owned();
    let review = plan();
    assert_eq!(review["phase"], "recovery");
    assert_eq!(review["dormancy"]["enabled"], false);
    assert_eq!(review["can_apply"], true);
    let hash = IntegratedPlanHash::parse(review["plan_hash"].as_str().unwrap()).unwrap();
    let (exit, report) = run(Action::Recover(hash), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 0, "{report}");
    assert_eq!(report["counts"]["recovered"], 1);
    assert_eq!(intent().state(), IntentState::Confirmed);
    assert_eq!(intent().command_json(), saved);
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 1);
    bridge.finish();
}

#[test]
fn full_observation_reports_classes_without_a_hash_lock_or_write() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let mut json = config_json();
    json["full_observation"] = json!({"todoist_interval_ms":50});
    let config = settings(&temp.path().join("synthetic.json"), &json);
    let bridge = Bridge::start();
    let clients = |config: &Settings| bridge.clients(config);
    create_bound(&bridge, &config);
    let approvals = fs::read(config.directory.join(approval::FILE_NAME)).unwrap();
    let before = fs::read(database(&config)).unwrap();
    let observe = |detail| {
        run(
            Action::FullObservation { detail },
            &config,
            clients,
            no_prompt,
        )
        .unwrap()
    };
    // Held by another operation: the observation takes no writer lock.
    let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
    let (exit, output) = observe(false);
    drop(writer);
    assert_eq!(exit, 0, "{output}");
    assert_eq!(output["status"], "consistent");
    assert_eq!(output["observation"], "full");
    assert_eq!(output["plan_hash"], Value::Null);
    assert_eq!(output["complete"], true);
    assert_eq!(output["error"], Value::Null);
    assert_eq!(output["counts"]["bindings"], 1);
    assert_eq!(output["counts"]["observed"], 1);
    assert_eq!(output["counts"]["by_class"], json!({"consistent":1}));
    assert_eq!(output["findings"], json!([]));
    assert!(output.get("entries").is_none());
    assert_eq!(output["budget"]["todoist"]["limit"], 10_000);
    assert_eq!(observe(true).1["entries"][0]["class"], "consistent");

    // Gone from the list and from Notion's view of completion: an anomaly.
    {
        let mut remote = bridge.remote.lock().unwrap();
        let task = remote.task.as_mut().unwrap();
        task["checked"] = json!(true);
        task["completed_at"] = json!(chrono::Utc::now());
        remote.notion_done = true;
    }
    bridge.remote.lock().unwrap().task.as_mut().unwrap()["is_deleted"] = json!(true);
    let start = bridge.remote.lock().unwrap().requests.len();
    let (exit, output) = observe(false);
    assert_eq!(exit, 6, "{output}");
    assert_eq!(output["status"], "needs_review");
    assert_eq!(output["findings"][0]["class"], "deleted");
    assert_eq!(output["counts"]["anomalies"], 1);
    // Identifiers and classes only.
    let text = output.to_string();
    assert!(!text.contains("synthetic-private") && !text.contains("合成課題"));

    // Account, project, list and the task; identity, two schemas and a query.
    let remote = bridge.remote.lock().unwrap();
    let requests = &remote.requests[start..];
    assert_eq!(requests.len(), 8, "{requests:?}");
    assert_eq!(
        output["budget"]["todoist"]["attempts"].as_u64().unwrap()
            + output["budget"]["notion"]["attempts"].as_u64().unwrap(),
        8
    );
    // Nothing that changes a remote: the only POSTs are reads.
    assert!(requests.iter().all(|(method, path)| method == "GET"
        || path == "/api/v1/sync"
        || path.ends_with("/query")));
    assert_eq!(remote.commands.len(), 1);
    drop(remote);
    assert_eq!(fs::read(database(&config)).unwrap(), before);
    assert_eq!(
        fs::read(config.directory.join(approval::FILE_NAME)).unwrap(),
        approvals
    );
    bridge.finish();
}

/// The smallest budgets stop only the full observation. A normal dry-run and
/// apply are neither spaced nor counted by its settings.
#[test]
fn full_observation_limits_do_not_apply_to_normal_synchronization() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let mut json = config_json();
    json["full_observation"] = json!({
        "todoist_interval_ms":10_000,"max_todoist_requests":1,
        "max_notion_requests":1,"deadline_seconds":60
    });
    let config = settings(&temp.path().join("synthetic.json"), &json);
    let bridge = Bridge::start();
    let clients = |config: &Settings| bridge.clients(config);
    let started = std::time::Instant::now();
    create_bound(&bridge, &config);
    bridge.remote.lock().unwrap().title = Some("上限の影響を受けない更新".into());
    let (_, review) = run(
        Action::DryRun { detail: false },
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    let hash = IntegratedPlanHash::parse(review["plan_hash"].as_str().unwrap()).unwrap();
    let (exit, applied) = run(Action::Apply(hash), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 0, "{applied}");
    assert!(started.elapsed() < Duration::from_secs(9));

    // The shared reads run out: nothing is read and the result is incomplete.
    let (exit, output) = run(
        Action::FullObservation { detail: false },
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    assert_eq!(exit, 2, "{output}");
    assert_eq!(output["status"], "incomplete");
    assert_eq!(output["complete"], false);
    assert_eq!(output["error"], "observation_budget_insufficient");
    assert_eq!(output["plan_hash"], Value::Null);
    assert_eq!(output["retry_after_seconds"], Value::Null);
    assert_eq!(output["counts"]["bindings"], 1);
    assert_eq!(output["counts"]["not_read"], 1);
    assert_eq!(output["counts"]["observed"], 0);
    assert_eq!(output["counts"]["dormancy_candidates"], Value::Null);
    assert_eq!(output["findings"][0]["class"], "not_read");
    bridge.finish();
}
