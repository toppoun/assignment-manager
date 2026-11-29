use super::*;

#[cfg(feature = "synthetic-https-fixture")]
mod loopback;
fn config_json() -> Value {
    json!({
        "notion":{
            "assignments_data_source_id":"00000000-0000-4000-8000-000000000001",
            "courses_data_source_id":"00000000-0000-4000-8000-000000000003",
            "properties":{"title":"title","deadline":"due","course":"course","submission_url":"url","sync_key":"sync","source":"source"}
        },
        "assignment_read_properties":{
            "status":"status","priority":"priority","notes":"notes",
            "completed_status_ids":["done"],"incomplete_status_ids":["todo"]
        },
        "todoist_account_id":"SyntheticAccount", "todoist_project_id":"SyntheticProject",
        "state_directory":"todoist", "limits":{"create":2,"update":2}
    })
}

fn settings(path: &Path, json: &Value) -> Settings {
    Settings::parse(path, &serde_json::to_vec(json).unwrap()).unwrap()
}

#[test]
fn cli_requires_config_and_a_matching_form_of_apply_arguments() {
    use crate::cli::{Arguments, Command};
    let parse = |args: &[&str]| {
        Arguments::parse(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>())
    };
    assert!(parse(&["sync", "todoist", "--status"]).is_err());
    assert!(parse(&["--config", "synthetic.json", "sync", "todoist", "--apply"]).is_err());
    assert!(
        parse(&[
            "--config",
            "synthetic.json",
            "sync",
            "todoist",
            "--dry-run",
            "--enable-writes"
        ])
        .is_err()
    );
    assert!(
        parse(&[
            "--config",
            "synthetic.json",
            "sync",
            "todoist",
            "--apply",
            "--expect-plan-hash",
            "wrong"
        ])
        .is_err()
    );
    assert!(matches!(
        parse(&[
            "--config",
            "synthetic.json",
            "sync",
            "todoist",
            "--dry-run",
            "--show-plan",
            "--json"
        ])
        .unwrap()
        .command,
        Command::Todoist(Action::DryRun { detail: true })
    ));
    let hash = format!("todoist-v1:{}", "ab".repeat(32));
    assert!(matches!(
        parse(&[
            "--config",
            "synthetic.json",
            "sync",
            "todoist",
            "--apply",
            "--expect-plan-hash",
            &hash
        ])
        .unwrap()
        .command,
        Command::Todoist(Action::Apply(_))
    ));
}

#[test]
fn settings_are_independent_of_lms_and_reject_secrets_and_unrecognized_policies() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("synthetic.json");
    let mut json = config_json();
    let config = settings(&path, &json);
    assert!(!config.mapping.allow_due_clear);
    assert_eq!(config.directory, directory.path().join("todoist"));
    json["token"] = json!("synthetic-secret");
    assert!(Settings::parse(&path, &serde_json::to_vec(&json).unwrap()).is_err());
    json.as_object_mut().unwrap().remove("token");
    json["management"] = json!({"labels":"replace_all"});
    assert!(Settings::parse(&path, &serde_json::to_vec(&json).unwrap()).is_err());
    json.as_object_mut().unwrap().remove("management");
    json["assignment_read_properties"]["incomplete_status_ids"] = json!(["done"]);
    assert!(Settings::parse(&path, &serde_json::to_vec(&json).unwrap()).is_err());
}

#[test]
fn status_missing_database_and_approval_controls_do_not_load_credentials() {
    let directory = tempfile::tempdir().unwrap();
    let config = settings(&directory.path().join("synthetic.json"), &config_json());
    let no_credentials = |_: &Settings| panic!("unexpected credentials lookup");
    let no_prompt = |_: &Settings| panic!("unexpected prompt");
    assert_eq!(
        run(Action::Status, &config, no_credentials, no_prompt)
            .unwrap_err()
            .code,
        "state_missing"
    );
    assert!(!config.directory.exists());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    let (exit, status) = run(Action::Status, &config, no_credentials, no_prompt).unwrap();
    assert_eq!(exit, 0);
    assert_eq!(status["pending"], 0);
    assert_eq!(status["write_approval"], "missing");
    let hash = PlanHash::parse(&format!("todoist-v1:{}", "00".repeat(32))).unwrap();
    assert_eq!(
        run(Action::Apply(hash), &config, no_credentials, no_prompt)
            .unwrap_err()
            .code,
        "approval_missing"
    );
    let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
    approval::enable(&config).unwrap();
    drop(writer);
    assert_eq!(
        run(Action::Status, &config, no_credentials, no_prompt)
            .unwrap()
            .1["write_approval"],
        "current"
    );
    assert_eq!(
        run(Action::Disable, &config, no_credentials, no_prompt)
            .unwrap()
            .0,
        0
    );
    assert_eq!(approval::status(&config).unwrap(), ApprovalStatus::Missing);
}

#[test]
fn approval_is_scoped_to_target_directory_limits_and_policy() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("synthetic.json");
    let mut json = config_json();
    let original = settings(&path, &json);
    StateStore::initialize(&original.directory, &original.target).unwrap();
    let writer = StateStore::open_writer(&original.directory, &original.target).unwrap();
    approval::enable(&original).unwrap();
    drop(writer);
    assert_eq!(
        approval::status(&original).unwrap(),
        ApprovalStatus::Current
    );
    json["limits"]["update"] = json!(3);
    assert_eq!(
        approval::status(&settings(&path, &json)).unwrap(),
        ApprovalStatus::Stale
    );
    json["limits"]["update"] = json!(2);
    json["mapping"] = json!({"allow_due_clear":true});
    assert_eq!(
        approval::status(&settings(&path, &json)).unwrap(),
        ApprovalStatus::Stale
    );
    json.as_object_mut().unwrap().remove("mapping");
    json["todoist_project_id"] = json!("OtherProject");
    assert_eq!(
        approval::status(&settings(&path, &json)).unwrap(),
        ApprovalStatus::Stale
    );
    json["todoist_project_id"] = json!("SyntheticProject");
    json["state_directory"] = json!("restored");
    let restored = settings(&path, &json);
    StateStore::initialize(&restored.directory, &restored.target).unwrap();
    let name = "todoist-write-approval.v1.json";
    std::fs::copy(original.directory.join(name), restored.directory.join(name)).unwrap();
    assert_eq!(approval::status(&restored).unwrap(), ApprovalStatus::Stale);
}

#[test]
fn approval_issued_under_the_old_project_policy_is_stale() {
    let directory = tempfile::tempdir().unwrap();
    let config = settings(&directory.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    let _writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
    approval::enable(&config).unwrap();
    let path = config.directory.join("todoist-write-approval.v1.json");
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let policy = saved["policy"].as_str().unwrap();
    assert!(policy.starts_with("todoist-policy-v2:"));
    saved["policy"] = json!(policy.replacen("todoist-policy-v2:", "todoist-policy-v1:", 1));
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    assert_eq!(approval::status(&config).unwrap(), ApprovalStatus::Stale);
}

#[test]
fn failed_or_partial_results_keep_stable_exit_status_and_counts() {
    use assignment_manager::todoist_sync::apply::{AppliedOperation, OperationStatus};
    let report = ApplyReport {
        block: Some(RunBlock::OperationNeedsRecovery),
        planned_create: 2,
        operations: vec![AppliedOperation {
            page_id: "synthetic".into(),
            uuid: None,
            recovery: false,
            sent: true,
            unresolved_outcome: false,
            remote_succeeded: true,
            status: OperationStatus::ReadbackMismatch,
        }],
        ..ApplyReport::default()
    };
    let (exit, response) = apply_output(&report, None);
    assert_eq!(exit, 3);
    assert_eq!(response["status"], "partial");
    assert_eq!(response["counts"]["remote_succeeded"], 1);
    assert_eq!(response["counts"]["confirmed"], 0);
    assert_eq!(response.to_string().lines().count(), 1);
    assert_eq!(
        visible_text("title https://example.invalid/?synthetic-token"),
        "[redacted]"
    );
}
