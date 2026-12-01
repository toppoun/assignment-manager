//! Phase 3E-5E-5B: what the CLI reports when a rate limit stops it.

use super::*;
use crate::cli::todoist::RateLimits;

const LIST: &str = "/api/v1/tasks";
const BLOCKED: &str = r#"{"additional_data":{"rate_limit_reason":"public_api_request_blocked"}}"#;

fn limited(path: &str, count: usize, retry_after: Option<&str>) -> Failing {
    Failing {
        path: path.into(),
        status: 429,
        retry_after: retry_after.map(str::to_owned),
        body: "{}".into(),
        skip: 0,
        count,
    }
}

/// Exit code, output and the paths requested.
fn call(bridge: &Bridge, config: &Settings, action: Action) -> (u8, Value, Vec<String>) {
    let start = bridge.remote.lock().unwrap().requests.len();
    let (exit, output) = super::super::super::run(
        action,
        config,
        |config: &Settings| bridge.clients(config),
        |config: &Settings| bridge.writer(config),
        |_, _| true,
    )
    .unwrap_or_else(Failure::response);
    let requested = bridge.remote.lock().unwrap().requests[start..]
        .iter()
        .map(|(_, path)| path.clone())
        .collect();
    (exit, output, requested)
}

fn dry_run() -> Action {
    Action::DryRun { detail: false }
}

fn fail(bridge: &Bridge, failing: Failing) {
    bridge.remote.lock().unwrap().failing = vec![failing];
}

#[test]
fn rate_limits_are_reported_with_their_service_reason_and_delay() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    let bridge = Bridge::start();
    create_bound(&bridge, &config);

    for action in [dry_run(), Action::FullObservation { detail: false }] {
        fail(&bridge, limited(LIST, 9, Some("30")));
        let (exit, output, requested) = call(&bridge, &config, action);
        assert_eq!(exit, 2, "{output}");
        assert_eq!(output["status"], "blocked");
        assert_eq!(output["error"], "todoist_rate_limited");
        assert_eq!(output["plan_hash"], Value::Null);
        assert_eq!(output["rate_limited_service"], "todoist");
        assert_eq!(output["rate_limit_reason"], "todoist_rate_limited");
        assert_eq!(output["retry_after_seconds"], 30);
        assert_eq!(output["rate_limits"].as_array().unwrap().len(), 1);
        assert_eq!(requested.iter().filter(|path| *path == LIST).count(), 1);
    }

    // A limit that a retry got past leaves no trace in the output.
    fail(&bridge, limited(LIST, 1, Some("0")));
    let (exit, output, _) = call(&bridge, &config, dry_run());
    assert_eq!(exit, 0, "{output}");
    for key in ["rate_limited_service", "retry_after_seconds", "rate_limits"] {
        assert!(output.get(key).is_none(), "{output}");
    }

    // No Retry-After and an unreadable one are reported as null.
    for header in [None, Some("soon")] {
        fail(&bridge, limited(LIST, 9, header));
        let (_, output, _) = call(&bridge, &config, dry_run());
        assert_eq!(output["rate_limited_service"], "todoist", "{output}");
        assert_eq!(output["retry_after_seconds"], Value::Null);
    }

    // A blocked Notion integration: one request, its own code.
    fail(
        &bridge,
        Failing {
            body: BLOCKED.into(),
            ..limited("/v1/users/me", 9, None)
        },
    );
    let (exit, output, requested) = call(&bridge, &config, dry_run());
    assert_eq!(exit, 2, "{output}");
    assert_eq!(output["error"], "notion_request_blocked");
    assert_eq!(output["rate_limited_service"], "notion");
    assert_eq!(output["rate_limit_reason"], "notion_request_blocked");
    assert_eq!(requested.len(), 1, "{requested:?}");
    assert!(!output.to_string().contains("public_api_request_blocked"));

    fail(&bridge, limited("/v1/users/me", 9, Some("61")));
    let (_, output, requested) = call(&bridge, &config, dry_run());
    assert_eq!(output["error"], "notion_rate_limited", "{output}");
    assert_eq!(output["retry_after_seconds"], 61);
    assert_eq!(requested.len(), 1);

    bridge.remote.lock().unwrap().failing.clear();
    bridge.finish();
    temp.close().unwrap();
}

#[test]
fn a_limited_send_is_an_unknown_outcome_that_also_names_the_limit() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    let bridge = Bridge::start();
    create_bound(&bridge, &config);
    bridge.remote.lock().unwrap().title = Some("合成課題 改".into());
    let (_, preview, _) = call(&bridge, &config, dry_run());
    let hash = IntegratedPlanHash::parse(preview["plan_hash"].as_str().unwrap()).unwrap();

    // Only the command post of `/sync` fails; the account read uses it too.
    fail(
        &bridge,
        Failing {
            path: "commands".into(),
            ..limited("", 9, Some("45"))
        },
    );
    let (exit, output, _) = call(&bridge, &config, Action::Apply(hash));
    assert_eq!(exit, 5, "{output}");
    assert_eq!(output["status"], "outcome_unknown");
    assert_eq!(output["counts"]["unknown"], 1);
    assert_eq!(output["rate_limited_service"], "todoist");
    assert_eq!(output["retry_after_seconds"], 45);

    bridge.remote.lock().unwrap().failing.clear();
    bridge.finish();
    temp.close().unwrap();
}

#[test]
fn two_limited_services_are_listed_apart_and_not_merged() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let bridge = Bridge::start();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    let clients = bridge.clients(&config).unwrap();
    let mut limits = RateLimits::default();
    limits.watch(&clients);

    let mut output = json!({});
    limits.annotate(&mut output);
    assert_eq!(output, json!({}));

    bridge.remote.lock().unwrap().failing = vec![
        limited("/api/v1/sync", 1, Some("6")),
        limited("/v1/", 1, Some("90")),
    ];
    assert!(clients.todoist.account().is_err());
    assert!(clients.notion.verify_workspace_bot(READER).is_err());
    limits.annotate(&mut output);
    assert_eq!(
        output,
        json!({
            "rate_limited_service":"multiple","rate_limit_reason":null,
            "retry_after_seconds":null,
            "rate_limits":[
                {"service":"todoist","reason":"todoist_rate_limited","retry_after_seconds":6},
                {"service":"notion","reason":"notion_rate_limited","retry_after_seconds":90},
            ],
        })
    );
    bridge.finish();
    temp.close().unwrap();
}

/// The dry-run captures a second time with the completion writer. A limit there
/// is not turned into a preview with a writer error.
#[test]
fn a_limit_in_the_writer_capture_blocks_the_dry_run() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(
        &temp.path().join("synthetic.json"),
        &with_completion(config_json()),
    );
    let bridge = Bridge::start();
    create_bound(&bridge, &config);
    {
        let mut remote = bridge.remote.lock().unwrap();
        let task = remote.task.as_mut().unwrap();
        task["checked"] = json!(true);
        task["completed_at"] = json!(chrono::Utc::now());
    }
    let (_, preview, _) = call(&bridge, &config, dry_run());
    assert_eq!(preview["plan_counts"]["complete_notion"], 1, "{preview}");

    fail(
        &bridge,
        Failing {
            skip: 1,
            ..limited("/v1/users/me", 9, Some("61"))
        },
    );
    let (exit, output, _) = call(&bridge, &config, dry_run());
    assert_eq!(exit, 2, "{output}");
    assert_eq!(output["error"], "notion_rate_limited");
    assert_eq!(output["plan_hash"], Value::Null);
    assert_eq!(output["retry_after_seconds"], 61);

    bridge.remote.lock().unwrap().failing.clear();
    bridge.finish();
    temp.close().unwrap();
}

/// A limited readback and the limited recovery after it both name the limit.
/// The intent stays until the limit has ended.
#[test]
fn limited_readbacks_and_recoveries_name_the_limit() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    let bridge = Bridge::start();
    create_bound(&bridge, &config);
    call(
        &bridge,
        &config,
        Action::Enable(ApprovalScope::MetadataRecovery),
    );
    bridge.remote.lock().unwrap().title = Some("合成課題 改".into());
    let hash_of =
        |output: &Value| IntegratedPlanHash::parse(output["plan_hash"].as_str().unwrap()).unwrap();
    let (_, preview, _) = call(&bridge, &config, dry_run());
    // Only the readback of the update reads the task by itself.
    let task = "/api/v1/tasks/SyntheticTask";
    fail(&bridge, limited(task, 9, Some("12")));
    let (exit, output, _) = call(&bridge, &config, Action::Apply(hash_of(&preview)));
    assert_eq!(exit, 3, "{output}");
    assert_eq!(output["error"], "operation_needs_recovery");
    assert_eq!(output["counts"]["readback_pending"], 1);
    assert_eq!(output["rate_limited_service"], "todoist");
    assert_eq!(output["retry_after_seconds"], 12);

    // The recovery needs that read, so its capture is abandoned.
    let (exit, output, _) = call(&bridge, &config, dry_run());
    assert_eq!(exit, 2, "{output}");
    assert_eq!(output["error"], "todoist_rate_limited");
    assert_eq!(output["retry_after_seconds"], 12);

    bridge.remote.lock().unwrap().failing.clear();
    let sent = bridge.remote.lock().unwrap().commands.len();
    let (_, preview, _) = call(&bridge, &config, dry_run());
    assert_eq!(preview["phase"], "recovery", "{preview}");
    let (exit, output, _) = call(&bridge, &config, Action::Recover(hash_of(&preview)));
    assert_eq!(exit, 0, "{output}");
    assert!(output.get("rate_limited_service").is_none(), "{output}");
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), sent);
    bridge.finish();
    temp.close().unwrap();
}
