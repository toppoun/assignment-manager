//! Phase 3E-5E-1: request counts of the CLI path, including the captures the CLI
//! adds around the library. One synthetic assignment, no course relation.
//!
//! The Notion completion PATCH cannot run here: the product permits it only for
//! the real origin outside the library's own tests. Its apply count is verified
//! in the library tests.

use super::*;

/// (Notion, Todoist) requests received while running `action`.
fn counted(bridge: &Bridge, config: &Settings, action: Action) -> ((usize, usize), Value) {
    let start = bridge.remote.lock().unwrap().requests.len();
    let (_, output) = super::super::super::run(
        action,
        config,
        |config: &Settings| bridge.clients(config),
        |config: &Settings| bridge.writer(config),
        |_, _| true,
    )
    .unwrap();
    let remote = bridge.remote.lock().unwrap();
    let requests = &remote.requests[start..];
    let notion = requests
        .iter()
        .filter(|(_, path)| path.starts_with("/v1/"))
        .count();
    ((notion, requests.len() - notion), output)
}

fn dry_run(bridge: &Bridge, config: &Settings) -> ((usize, usize), IntegratedPlanHash, Value) {
    let (counts, output) = counted(bridge, config, Action::DryRun { detail: false });
    let hash = IntegratedPlanHash::parse(output["plan_hash"].as_str().unwrap()).unwrap();
    (counts, hash, output)
}

#[test]
fn cli_counts_include_the_additional_capture_when_notion_writes_are_enabled() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    // One capture: identity, two schemas and one query. Account, project, list.
    const CAPTURE: (usize, usize) = (4, 3);
    for to_notion in [false, true] {
        // `to_notion` adds one capture to every apply, even without changes.
        let extra = usize::from(to_notion);
        let times = |captures: usize| (captures * CAPTURE.0, captures * CAPTURE.1);
        let temp = tempfile::tempdir().unwrap();
        let json = if to_notion {
            with_completion(config_json())
        } else {
            config_json()
        };
        let config = settings(&temp.path().join("synthetic.json"), &json);
        let bridge = Bridge::start();
        let (_, _) = counted(&bridge, &config, Action::Initialize);
        counted(
            &bridge,
            &config,
            Action::Enable(ApprovalScope::MetadataWrite),
        );
        assert_eq!(counted(&bridge, &config, Action::Status).0, (0, 0));

        // Create one task: the apply is two library captures plus the final one,
        // which reads the new task, then one send and one readback.
        let (counts, hash, _) = dry_run(&bridge, &config);
        assert_eq!(counts, CAPTURE);
        let (counts, output) = counted(&bridge, &config, Action::Apply(hash));
        assert_eq!(output["status"], "succeeded", "{output}");
        let (n, t) = times(extra + 3);
        assert_eq!(counts, (n, t + 1 + 2));

        // No change.
        let (counts, hash, preview) = dry_run(&bridge, &config);
        assert_eq!(preview["phase"], "unchanged");
        assert_eq!(counts, CAPTURE);
        let (counts, _) = counted(&bridge, &config, Action::Apply(hash));
        assert_eq!(counts, times(extra + 1));

        // Update one title.
        bridge.remote.lock().unwrap().title = Some("合成課題 改".into());
        let (counts, hash, _) = dry_run(&bridge, &config);
        assert_eq!(counts, CAPTURE);
        let (counts, output) = counted(&bridge, &config, Action::Apply(hash));
        assert_eq!(output["status"], "succeeded", "{output}");
        let (n, t) = times(extra + 2);
        assert_eq!(counts, (n, t + 2));
        bridge.finish();
        temp.close().unwrap();
    }
}

#[test]
fn cli_completion_counts_and_notion_writer_previews() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(
        &temp.path().join("synthetic.json"),
        &with_completion(config_json()),
    );
    let bridge = Bridge::start();
    create_bound(&bridge, &config);
    counted(
        &bridge,
        &config,
        Action::Enable(ApprovalScope::CompleteTodoist),
    );

    // Notion to Todoist. A completion candidate is read individually.
    bridge.remote.lock().unwrap().notion_done = true;
    let (counts, hash, _) = dry_run(&bridge, &config);
    assert_eq!(counts, (4, 4));
    let (counts, output) = counted(&bridge, &config, Action::Apply(hash));
    assert_eq!(output["status"], "succeeded", "{output}");
    // Three captures (one added by the CLI), three observations and one send.
    assert_eq!(counts, (3 * 4 + 3 * 2, 3 * 4 + 3 * 4 + 1));

    // Completed on both sides, the binding is dormant: no individual read.
    let (counts, _, preview) = dry_run(&bridge, &config);
    assert_eq!(preview["phase"], "unchanged");
    assert_eq!(preview["plan_counts"]["dormant"], 1);
    assert_eq!(preview["dormancy"]["enabled"], true);
    assert_eq!(counts, (4, 3));

    // Both sides reopen: a local baseline update.
    {
        let mut remote = bridge.remote.lock().unwrap();
        remote.notion_done = false;
        let task = remote.task.as_mut().unwrap();
        task["checked"] = json!(false);
        task["completed_at"] = Value::Null;
    }
    let (counts, hash, preview) = dry_run(&bridge, &config);
    assert_eq!(preview["phase"], "local_state");
    assert_eq!(counts, (4, 4));
    let (counts, output) = counted(&bridge, &config, Action::Apply(hash));
    assert_eq!(output["status"], "succeeded", "{output}");
    assert_eq!(counts, (2 * 4, 2 * 4));

    // Todoist to Notion: the dry-run captures twice, the second with the writer.
    {
        let mut remote = bridge.remote.lock().unwrap();
        let task = remote.task.as_mut().unwrap();
        task["checked"] = json!(true);
        task["completed_at"] = json!(chrono::Utc::now());
    }
    let (counts, _, preview) = dry_run(&bridge, &config);
    assert_eq!(preview["plan_counts"]["complete_notion"], 1);
    assert_eq!(counts, (4 + 5, 4 + 4));
    bridge.finish();
    temp.close().unwrap();
}

#[test]
fn cli_recovery_counts_a_metadata_readback() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    use assignment_manager::todoist::{CommandOutcome, CommandResult};

    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    let bridge = Bridge::start();
    create_bound(&bridge, &config);
    counted(
        &bridge,
        &config,
        Action::Enable(ApprovalScope::MetadataRecovery),
    );
    bridge.remote.lock().unwrap().title = Some("合成課題 改".into());
    let (_, hash, _) = dry_run(&bridge, &config);
    // Leave an acknowledged but unconfirmed update.
    let uuid = "00000000-0000-4000-8000-000000000091";
    {
        let now = chrono::Utc::now();
        let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
        let before = writer
            .read()
            .binding(PAGE)
            .unwrap()
            .unwrap()
            .managed
            .content;
        writer
            .prepare(
                PAGE,
                uuid,
                IntentOperation::Update {
                    task_id: "SyntheticTask".into(),
                    changes: Box::new(assignment_manager::todoist_sync::UpdateFields {
                        content: Some(assignment_manager::todoist_sync::Change {
                            before: before.unwrap(),
                            after: "合成課題 改".into(),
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
        bridge.remote.lock().unwrap().task.as_mut().unwrap()["content"] = json!("合成課題 改");
    }
    drop(hash);
    let (counts, hash, preview) = dry_run(&bridge, &config);
    assert_eq!(preview["phase"], "recovery");
    assert_eq!(counts, (4, 4));
    let (counts, output) = counted(&bridge, &config, Action::Recover(hash));
    assert_eq!(output["counts"]["recovered"], 1, "{output}");
    // The apply capture, the recapture before recovery and one readback.
    assert_eq!(counts, (2 * 4, 2 * 4 + 1));
    bridge.finish();
    temp.close().unwrap();
}
