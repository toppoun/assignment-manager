use super::*;

use assignment_manager::todoist_sync::integrated::ProcessingBudget;

mod journal;
#[cfg(feature = "synthetic-https-fixture")]
mod loopback;
pub(super) mod restore;

const READER: &str = "00000000-0000-4000-8000-000000000010";
const WRITER: &str = "00000000-0000-4000-8000-000000000011";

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
        "notion_reader_bot_id":READER,
        "todoist_account_id":"SyntheticAccount", "todoist_project_id":"SyntheticProject",
        "state_directory":"todoist", "limits":{"create":2,"update":2}
    })
}

fn with_completion(mut json: Value) -> Value {
    json["directions"] = json!({"to_todoist":true,"to_notion":true});
    json["completion_limits"] = json!({"to_todoist":2,"to_notion":2});
    json["notion_completion_writer"] = json!({
        "bot_id":WRITER,
        "parent_database_id":"00000000-0000-4000-8000-000000000002",
        "complete_option_id":"done"
    });
    json
}

fn settings(path: &Path, json: &Value) -> Settings {
    Settings::parse(path, &serde_json::to_vec(json).unwrap()).unwrap()
}

fn run(
    action: Action,
    config: &Settings,
    clients: impl FnOnce(&Settings) -> Result<Clients, Failure>,
    confirm: impl FnOnce(&Settings) -> bool,
) -> Result<Response, Failure> {
    super::run(
        action,
        config,
        clients,
        |_| panic!("unexpected completion writer lookup"),
        |config, _| confirm(config),
    )
}

fn no_credentials(_: &Settings) -> Result<Clients, Failure> {
    panic!("unexpected credential lookup")
}

fn no_prompt(_: &Settings) -> bool {
    panic!("unexpected prompt")
}

fn hash() -> IntegratedPlanHash {
    IntegratedPlanHash::parse(&format!("todoist-integrated-v7:{}", "00".repeat(32))).unwrap()
}

#[test]
fn cli_requires_config_and_rejects_legacy_hash_and_old_apply_spelling() {
    use crate::cli::{Arguments, Command};
    let parse = |words: &[&str]| {
        Arguments::parse(
            &words
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>(),
        )
    };
    assert!(parse(&["sync", "todoist", "--status"]).is_err());
    let prefix = ["--config", "synthetic.json", "sync", "todoist"];
    for options in [
        vec!["--apply"],
        vec!["--dry-run", "--enable-writes"],
        vec!["--apply", "--expect-plan-hash", "wrong"],
        vec![
            "--apply",
            "--expect-plan-hash",
            &format!("todoist-v1:{}", "ab".repeat(32)),
        ],
        vec![
            "--apply",
            "--expect-plan-hash",
            &format!("todoist-integrated-v1:{}", "ab".repeat(32)),
        ],
        vec![
            "--apply",
            "--expect-plan-hash",
            &format!("todoist-integrated-v2:{}", "ab".repeat(32)),
        ],
        vec![
            "--recover",
            "--expect-plan-hash",
            &format!("todoist-integrated-v2:{}", "ab".repeat(32)),
        ],
        vec![
            "--apply",
            "--expect-plan-hash",
            &format!("todoist-integrated-v3:{}", "ab".repeat(32)),
        ],
        vec![
            "--recover",
            "--expect-plan-hash",
            &format!("todoist-integrated-v3:{}", "ab".repeat(32)),
        ],
        vec!["--enable-writes", "--scope", "all"],
        vec!["--sync", "--allow-write"],
    ] {
        assert!(parse(&[prefix.as_slice(), &options].concat()).is_err());
    }
    assert!(matches!(
        parse(&[prefix.as_slice(), &["--dry-run", "--show-plan", "--json"]].concat())
            .unwrap()
            .command,
        Command::Todoist(Action::DryRun { detail: true })
    ));
    let hash = hash();
    assert!(matches!(
        parse(
            &[
                prefix.as_slice(),
                &["--apply", "--expect-plan-hash", hash.as_str()]
            ]
            .concat()
        )
        .unwrap()
        .command,
        Command::Todoist(Action::Apply(_))
    ));
    assert!(matches!(
        parse(
            &[
                prefix.as_slice(),
                &["--recover", "--expect-plan-hash", hash.as_str(), "--human"]
            ]
            .concat()
        )
        .unwrap()
        .command,
        Command::Todoist(Action::Human(_))
    ));
    assert!(matches!(
        Action::parse(&["--status", "--intent", READER, "--human"]),
        Some(Action::Human(action)) if *action == Action::InspectIntent(READER.into())
    ));
    assert!(Action::parse(&["--dry-run", "--intent", READER]).is_none());
    let old = format!("todoist-integrated-v4:{}", "00".repeat(32));
    assert!(Action::parse(&["--recover", "--expect-plan-hash", &old]).is_none());
    // The previous versions are recognized only to be refused by name.
    for version in ["v5", "v6"] {
        let superseded = format!("todoist-integrated-{version}:{}", "00".repeat(32));
        assert!(IntegratedPlanHash::parse(&superseded).is_none());
        for operation in ["--apply", "--recover"] {
            assert_eq!(
                Action::parse(&[operation, "--expect-plan-hash", &superseded]),
                Some(Action::UnsupportedPlanHash)
            );
        }
        let truncated = format!("todoist-integrated-{version}:00");
        assert!(Action::parse(&["--apply", "--expect-plan-hash", &truncated]).is_none());
    }
    assert_eq!(
        Action::parse(&["--full-observation"]),
        Some(Action::FullObservation { detail: false })
    );
    assert_eq!(
        Action::parse(&["--full-observation", "--show-plan"]),
        Some(Action::FullObservation { detail: true })
    );
    for combined in [
        ["--full-observation", "--dry-run"],
        ["--dry-run", "--full-observation"],
    ] {
        assert!(Action::parse(&combined).is_none());
    }
    assert_eq!(Action::parse(&["--migrate-state"]), Some(Action::Migrate));
}

#[test]
fn settings_accept_legacy_schema_with_completion_disabled_and_reject_incomplete_completion() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("synthetic.json");
    let mut legacy = config_json();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("notion_reader_bot_id");
    let parsed = settings(&path, &legacy);
    assert_eq!(parsed.reader_bot_id, None);
    assert!(
        !parsed.directions.to_todoist && !parsed.directions.to_notion && parsed.directions.metadata
    );
    assert_eq!(parsed.directory, directory.path().join("todoist"));
    assert!(!parsed.mapping.allow_due_clear);

    let valid = with_completion(config_json());
    assert!(settings(&path, &valid).directions.to_notion);
    for invalid in [
        ("token", json!("synthetic-secret")),
        ("management", json!({"labels":"replace_all"})),
        ("completion_limits", json!({"to_todoist":1})),
        ("directions", json!({"to_notion":"true"})),
        ("notion_completion_writer", json!({"bot_id":WRITER})),
        ("notion_reader_bot_id", json!(WRITER)),
        ("notion_reader_bot_id", Value::Null),
    ] {
        let mut candidate = valid.clone();
        candidate[invalid.0] = invalid.1;
        assert!(
            Settings::parse(&path, &serde_json::to_vec(&candidate).unwrap()).is_err(),
            "{}",
            invalid.0
        );
    }
    let mut invalid = valid.clone();
    invalid["notion_completion_writer"]["complete_option_id"] = json!("unknown");
    assert!(Settings::parse(&path, &serde_json::to_vec(&invalid).unwrap()).is_err());
    let mut invalid = valid;
    invalid["assignment_read_properties"]["incomplete_status_ids"] = json!(["done"]);
    assert!(Settings::parse(&path, &serde_json::to_vec(&invalid).unwrap()).is_err());
}

#[test]
fn status_and_revocation_are_offline_and_legacy_approval_remains_stale() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let directory = tempfile::tempdir().unwrap();
    let config = settings(&directory.path().join("synthetic.json"), &config_json());
    assert_eq!(
        run(Action::Status, &config, no_credentials, no_prompt)
            .unwrap_err()
            .code,
        "state_missing"
    );
    assert!(!config.directory.exists());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    let (_, state) = run(Action::Status, &config, no_credentials, no_prompt).unwrap();
    assert_eq!(state["schema_version"], 2);
    assert_eq!(state["write_approval"], "missing");
    std::fs::write(
        config.directory.join(approval::LEGACY_FILE),
        r#"{"version":1}"#,
    )
    .unwrap();
    let (_, state) = run(Action::Status, &config, no_credentials, no_prompt).unwrap();
    assert_eq!(state["write_approval"], "stale");
    assert_eq!(state["legacy_approval_ignored"], true);
    assert!(approval::authorized(&approval::status(&config).unwrap()).is_empty());
    assert_eq!(
        run(
            Action::Enable(ApprovalScope::CompleteTodoist),
            &config,
            no_credentials,
            no_prompt
        )
        .unwrap_err()
        .code,
        "approval_scope_disabled"
    );
    assert_eq!(
        run(Action::Disable(None), &config, no_credentials, no_prompt)
            .unwrap()
            .0,
        0
    );
}

#[test]
fn scoped_approval_is_bound_to_policy_authentication_target_and_database() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("synthetic.json");
    let json = with_completion(config_json());
    let original = settings(&path, &json);
    StateStore::initialize(&original.directory, &original.target).unwrap();
    let writer = StateStore::open_writer(&original.directory, &original.target).unwrap();
    for scope in approval::SCOPES {
        approval::enable(&original, &writer, scope).unwrap();
    }
    drop(writer);
    let statuses = approval::status(&original).unwrap();
    assert_eq!(approval::authorized(&statuses).len(), 6);
    let filename = original.directory.join(approval::FILE_NAME);
    let saved: Value = serde_json::from_slice(&std::fs::read(&filename).unwrap()).unwrap();
    assert_eq!(saved["version"], 2);
    assert!(saved["grants"]["complete_todoist"]["approved_at"].is_string());
    let metadata_policy = apply::policy_fingerprint(
        &original.target,
        &original.notion,
        &original.properties,
        &original.mapping,
        original.limits,
    )
    .unwrap();
    let old_policy = serde_json::to_vec(&(
        "todoist-cli-approval-v2",
        "integrated-sync-v1",
        metadata_policy,
        &original.target,
        &original.reader_bot_id,
        &original.completion_writer,
        original.completion_limits,
        original.directions,
    ))
    .unwrap();
    let old_digest: String = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &old_policy)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut old_grants = saved.clone();
    for grant in old_grants["grants"].as_object_mut().unwrap().values_mut() {
        grant["context"]["policy"] = json!(old_digest);
    }
    std::fs::write(&filename, serde_json::to_vec(&old_grants).unwrap()).unwrap();
    assert!(
        approval::status(&original)
            .unwrap()
            .values()
            .all(|status| *status == ApprovalStatus::Stale)
    );
    std::fs::write(&filename, serde_json::to_vec(&saved).unwrap()).unwrap();

    let mut edit = json.clone();
    edit["completion_limits"]["to_notion"] = json!(3);
    assert!(approval::authorized(&approval::status(&settings(&path, &edit)).unwrap()).is_empty());
    edit = json.clone();
    edit["notion_reader_bot_id"] = json!("00000000-0000-4000-8000-000000000099");
    assert!(approval::authorized(&approval::status(&settings(&path, &edit)).unwrap()).is_empty());
    edit = json;
    edit["state_directory"] = json!("restored");
    let restored = settings(&path, &edit);
    StateStore::initialize(&restored.directory, &restored.target).unwrap();
    std::fs::copy(filename, restored.directory.join(approval::FILE_NAME)).unwrap();
    assert!(approval::authorized(&approval::status(&restored).unwrap()).is_empty());

    run(
        Action::Disable(Some(ApprovalScope::CompleteNotion)),
        &original,
        no_credentials,
        no_prompt,
    )
    .unwrap();
    let statuses = approval::status(&original).unwrap();
    assert_eq!(
        statuses[&ApprovalScope::CompleteNotion],
        ApprovalStatus::Missing
    );
    assert_eq!(
        statuses[&ApprovalScope::NotionCompletionRecovery],
        ApprovalStatus::Current
    );
    assert_eq!(approval::authorized(&statuses).len(), 5);

    let writer = StateStore::open_writer(&original.directory, &original.target).unwrap();
    assert_eq!(
        run(Action::Disable(None), &original, no_credentials, no_prompt)
            .unwrap_err()
            .exit,
        4
    );
    assert_eq!(
        run(
            Action::Enable(ApprovalScope::MetadataWrite),
            &original,
            no_credentials,
            no_prompt
        )
        .unwrap_err()
        .exit,
        4
    );
    drop(writer);
    run(Action::Disable(None), &original, no_credentials, no_prompt).unwrap();
    assert!(approval::authorized(&approval::status(&original).unwrap()).is_empty());
}

#[test]
fn migration_is_explicit_preserves_bindings_and_intents_and_refuses_unknown_schema() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    use assignment_manager::todoist_sync::CreateFields;
    use rusqlite::{Connection, params};

    const PAGE: &str = "00000000-0000-4000-8000-000000000020";
    const NEW_PAGE: &str = "00000000-0000-4000-8000-000000000021";
    const UUID: &str = "00000000-0000-4000-8000-000000000022";
    const TEMP: &str = "00000000-0000-4000-8000-000000000023";
    const DATE: &str = "2026-11-28T00:00:00.000000000Z";

    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    std::fs::create_dir(&config.directory).unwrap();
    let path = config
        .directory
        .join(assignment_manager::todoist_sync::state::DATABASE_NAME);
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "application_id", 0x414d5453)
        .unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    conn.execute_batch(include_str!("../../todoist_sync/state/schema.sql"))
        .unwrap();
    let target = &config.target;
    conn.execute(
        "INSERT INTO target VALUES(1, ?1, ?2, ?3)",
        params![
            &target.notion_data_source_id,
            &target.todoist_account_id,
            &target.todoist_project_id
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO bindings(page_id, task_id, linked_at) VALUES(?1, 'BoundTask', ?2)",
        params![PAGE, DATE],
    )
    .unwrap();
    let description = format!(
        "[Notionで開く](https://www.notion.so/{})",
        NEW_PAGE.replace('-', "")
    );
    let create = CreateFields {
        content: "合成".into(),
        due: None,
        priority: None,
        labels: Default::default(),
        description: description.clone(),
    };
    let command = format!(
        r#"[{{"type":"item_add","uuid":"{UUID}","temp_id":"{TEMP}","args":{{"project_id":{},"content":"合成","auto_parse_labels":false,"description":{},"labels":[]}}}}]"#,
        json!(target.todoist_project_id),
        json!(description),
    );
    let operation = IntentOperation::Create {
        temp_id: TEMP.into(),
        fields: create,
    };
    conn.execute(
        "INSERT INTO intents(uuid,page_id,kind,temp_id,operation_json,command_json,prepared_at,state)
         VALUES(?1,?2,'create',?3,?4,?5,?6,'prepared')",
        params![UUID,NEW_PAGE,TEMP,serde_json::to_string(&operation).unwrap(),command,DATE],
    ).unwrap();
    drop(conn);
    let before = std::fs::read(&path).unwrap();
    let (exit, status) = run(Action::Status, &config, no_credentials, no_prompt).unwrap();
    assert_eq!(exit, 2);
    assert_eq!(status["schema_version"], 1);
    assert_eq!(
        run(
            Action::DryRun { detail: true },
            &config,
            no_credentials,
            no_prompt
        )
        .unwrap_err()
        .code,
        "state_migration_required"
    );
    assert_eq!(
        run(Action::Apply(hash()), &config, no_credentials, no_prompt)
            .unwrap_err()
            .code,
        "state_migration_required"
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let (_, result) = run(Action::Migrate, &config, no_credentials, no_prompt).unwrap();
    assert_eq!(result["schema_before"], 1);
    assert_eq!(result["schema_version"], 2);
    assert_eq!(result["bindings"], 1);
    assert_eq!(result["pending"], 1);
    let store = StateStore::open_read_only(&config.directory, target).unwrap();
    let pending = store.pending_intents().unwrap();
    assert_eq!(pending[0].uuid(), UUID);
    assert_eq!(store.binding(PAGE).unwrap().unwrap().task_id, "BoundTask");
    assert!(store.completion_baseline(PAGE).unwrap().is_none());
    drop(store);
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    assert_eq!(
        run(Action::Migrate, &config, no_credentials, no_prompt)
            .unwrap_err()
            .code,
        "state_version_unsupported"
    );
    assert_eq!(
        conn.pragma_query_value(None, "user_version", |row| row.get::<_, i32>(0))
            .unwrap(),
        99
    );
}

#[test]
fn result_codes_distinguish_partial_unknown_and_manual_review() {
    use assignment_manager::todoist_sync::integrated::execution::IntegratedOperationReport;
    let entry = |status, remote_acknowledged| IntegratedOperationReport {
        page_id: "synthetic".into(),
        status,
        uuid: None,
        remote_acknowledged,
        baseline_confirmed: false,
    };
    let report = IntegratedApplyReport {
        block: Some(IntegratedBlock::OperationUnconfirmed),
        operations: vec![entry(IntegratedStatus::ReadbackPending, true)],
        ..Default::default()
    };
    let (exit, response) = apply_output(&report, None);
    assert_eq!(exit, 3);
    assert_eq!(response["counts"]["remote_succeeded"], 1);
    assert_eq!(response["counts"]["confirmed"], 0);
    let report = IntegratedApplyReport {
        operations: vec![entry(IntegratedStatus::OutcomeUnknown, false)],
        ..report
    };
    assert_eq!(apply_output(&report, None).0, 5);
    let report = IntegratedApplyReport {
        block: Some(IntegratedBlock::RecoveryHeld),
        operations: vec![entry(IntegratedStatus::Held, false)],
        ..Default::default()
    };
    let (exit, response) = apply_output(&report, None);
    assert_eq!(exit, 6);
    assert_eq!(response["status"], "needs_review");
    assert_eq!(response["counts"]["needs_review"], 1);
    assert_eq!(
        serde_json::from_str::<Value>(&format!("{response:#}")).unwrap(),
        response
    );
    assert_eq!(
        visible_text("title https://example.invalid/?synthetic-token"),
        "[redacted]"
    );
}

/// Phase 5E-5D: the cause of a contradiction is shown as identifiers and kinds
/// only, and it changes neither the status nor the exit code.
#[test]
fn apply_output_shows_contradiction_causes_without_changing_the_result() {
    use assignment_manager::todoist_sync::completion::DetailConflictKind;
    use assignment_manager::todoist_sync::integrated::execution::DetailConflict;
    let stopped = IntegratedApplyReport {
        block: Some(IntegratedBlock::PlanChanged),
        ..Default::default()
    };
    let (exit, plain) = apply_output(&stopped, None);
    assert_eq!(plain["detail_conflicts"], json!([]));
    let report = IntegratedApplyReport {
        detail_conflicts: vec![
            DetailConflict {
                task_id: "1111111111".into(),
                kind: DetailConflictKind::ListedButCompleted,
            },
            DetailConflict {
                task_id: "2222222222".into(),
                kind: DetailConflictKind::UnlistedButActive,
            },
        ],
        ..stopped
    };
    let (with_exit, with) = apply_output(&report, None);
    assert_eq!(exit, with_exit);
    assert_eq!(
        with["detail_conflicts"],
        json!([
            {"task_id":"1111111111","kind":"listed_but_completed"},
            {"task_id":"2222222222","kind":"unlisted_but_active"},
        ])
    );
    let mut without = with.clone();
    without["detail_conflicts"] = json!([]);
    assert_eq!(without, plain);
}

/// Phase 3E-5C-3: a configuration edited after approval (for example by a
/// later process) cannot reuse grants issued under the previous settings.
#[test]
fn approvals_do_not_cover_changed_directions_limits_target_or_writer() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("synthetic.json");
    let json = with_completion(config_json());
    let original = settings(&path, &json);
    StateStore::initialize(&original.directory, &original.target).unwrap();
    let writer = StateStore::open_writer(&original.directory, &original.target).unwrap();
    for scope in approval::SCOPES {
        approval::enable(&original, &writer, scope).unwrap();
    }
    drop(writer);
    let granted = std::fs::read(original.directory.join(approval::FILE_NAME)).unwrap();
    type Edit = (&'static str, fn(&mut Value));
    let edits: [Edit; 6] = [
        ("direction", |json| {
            json["directions"]["to_notion"] = json!(false)
        }),
        ("create_limit", |json| json["limits"]["create"] = json!(3)),
        ("update_limit", |json| json["limits"]["update"] = json!(1)),
        ("project", |json| {
            json["todoist_project_id"] = json!("SyntheticOtherProject");
        }),
        ("account", |json| {
            json["todoist_account_id"] = json!("SyntheticOtherAccount");
        }),
        ("writer_bot", |json| {
            json["notion_completion_writer"]["bot_id"] =
                json!("00000000-0000-4000-8000-000000000012");
        }),
    ];
    for (label, edit) in edits {
        let mut changed = json.clone();
        edit(&mut changed);
        let statuses = approval::status(&settings(&path, &changed)).unwrap();
        assert!(approval::authorized(&statuses).is_empty(), "{label}");
        assert!(
            statuses
                .values()
                .all(|status| *status == ApprovalStatus::Stale),
            "{label}"
        );
        // Evaluating a changed configuration neither rewrites nor revokes grants.
        assert_eq!(
            std::fs::read(original.directory.join(approval::FILE_NAME)).unwrap(),
            granted,
            "{label}"
        );
    }
    assert_eq!(
        approval::authorized(&approval::status(&original).unwrap()).len(),
        6
    );
}

/// The approval context an earlier build computed: no budget in its payload.
fn previous_context(config: &Settings, policy_version: &str) -> String {
    let metadata = apply::policy_fingerprint(
        &config.target,
        &config.notion,
        &config.properties,
        &config.mapping,
        config.limits,
    )
    .unwrap();
    let payload = serde_json::to_vec(&(
        "todoist-cli-approval-v2",
        policy_version,
        assignment_manager::todoist_sync::completion::API_VALIDATION_POLICY,
        metadata,
        &config.target,
        &config.reader_bot_id,
        &config.completion_writer,
        config.completion_limits,
        config.directions,
    ))
    .unwrap();
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &payload)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The grants an `integrated-sync-v3` build would have saved for this setup.
fn as_previous_policy(config: &Settings, scopes: &[ApprovalScope]) {
    as_policy(config, scopes, "integrated-sync-v3");
}

fn as_policy(config: &Settings, scopes: &[ApprovalScope], policy_version: &str) {
    let digest = previous_context(config, policy_version);
    let path = config.directory.join(approval::FILE_NAME);
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for scope in scopes {
        let key = serde_json::to_value(scope).unwrap();
        saved["grants"][key.as_str().unwrap()]["context"]["policy"] = json!(digest);
    }
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
}

const WRITE_SCOPES: [ApprovalScope; 3] = [
    ApprovalScope::MetadataWrite,
    ApprovalScope::CompleteTodoist,
    ApprovalScope::CompleteNotion,
];

/// Scope by scope removal clears previous grants, which is what makes both the
/// update and the rollback procedure safe. A grant left behind shows as stale,
/// never as missing.
#[test]
fn previous_write_grants_are_stale_and_removed_scope_by_scope() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let directory = tempfile::tempdir().unwrap();
    let config = settings(
        &directory.path().join("synthetic.json"),
        &with_completion(config_json()),
    );
    StateStore::initialize(&config.directory, &config.target).unwrap();
    let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
    for scope in approval::SCOPES {
        approval::enable(&config, &writer, scope).unwrap();
    }
    drop(writer);
    as_previous_policy(&config, &WRITE_SCOPES);
    let status = |scope| approval::status(&config).unwrap()[&scope];
    for scope in approval::SCOPES {
        let expected = if scope.is_recovery() {
            approval::ApprovalStatus::Current
        } else {
            approval::ApprovalStatus::Stale
        };
        assert_eq!(status(scope), expected, "{scope:?}");
    }
    assert!(
        approval::authorized(&approval::status(&config).unwrap())
            .iter()
            .all(|scope| scope.is_recovery())
    );

    // Enabling one scope renews only that one.
    let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
    approval::enable(&config, &writer, ApprovalScope::MetadataWrite).unwrap();
    drop(writer);
    assert_eq!(
        status(ApprovalScope::MetadataWrite),
        approval::ApprovalStatus::Current
    );
    assert_eq!(
        status(ApprovalScope::CompleteTodoist),
        approval::ApprovalStatus::Stale
    );

    for (removed, scope) in WRITE_SCOPES.into_iter().enumerate() {
        run(
            Action::Disable(Some(scope)),
            &config,
            no_credentials,
            no_prompt,
        )
        .unwrap();
        assert_eq!(status(scope), approval::ApprovalStatus::Missing);
        // The others stay visible until removed themselves.
        for later in &WRITE_SCOPES[removed + 1..] {
            assert_ne!(status(*later), approval::ApprovalStatus::Missing);
        }
    }
    let saved: Value =
        serde_json::from_slice(&std::fs::read(config.directory.join(approval::FILE_NAME)).unwrap())
            .unwrap();
    assert_eq!(saved["grants"].as_object().unwrap().len(), 3);
    for scope in approval::SCOPES
        .into_iter()
        .filter(|scope| scope.is_recovery())
    {
        assert_eq!(status(scope), approval::ApprovalStatus::Current);
    }
}

/// Grants of the two previous write policies are stale. Recovery grants keep
/// the exact context earlier builds saved, so they stay current.
#[test]
fn previous_write_policies_are_stale_and_recovery_contexts_are_unchanged() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let directory = tempfile::tempdir().unwrap();
    let config = settings(
        &directory.path().join("synthetic.json"),
        &with_completion(config_json()),
    );
    StateStore::initialize(&config.directory, &config.target).unwrap();
    let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
    for scope in approval::SCOPES {
        approval::enable(&config, &writer, scope).unwrap();
    }
    drop(writer);
    let saved: Value =
        serde_json::from_slice(&std::fs::read(config.directory.join(approval::FILE_NAME)).unwrap())
            .unwrap();
    let recovery = previous_context(&config, "integrated-sync-v2");
    for scope in [
        "metadata_recovery",
        "todoist_completion_recovery",
        "notion_completion_recovery",
    ] {
        assert_eq!(
            saved["grants"][scope]["context"]["policy"],
            json!(recovery),
            "{scope}"
        );
    }
    // A write grant now also covers the budget, so it differs from v4's.
    assert_ne!(
        saved["grants"]["metadata_write"]["context"]["policy"],
        json!(previous_context(&config, POLICY_VERSION))
    );
    for version in ["integrated-sync-v3", "integrated-sync-v4"] {
        as_policy(&config, &WRITE_SCOPES, version);
        let status = approval::status(&config).unwrap();
        for scope in approval::SCOPES {
            let expected = if scope.is_recovery() {
                approval::ApprovalStatus::Current
            } else {
                approval::ApprovalStatus::Stale
            };
            assert_eq!(status[&scope], expected, "{version} {scope:?}");
        }
    }
}

#[test]
fn budget_settings_have_bounds_and_belong_to_the_write_approval() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("synthetic.json");
    // Unset by default: every kind behaves as before.
    assert_eq!(
        settings(&path, &with_completion(config_json())).budget,
        ProcessingBudget::default()
    );
    let parse = |value: Value| {
        let mut json = with_completion(config_json());
        json["budget"] = value;
        Settings::parse(&path, &serde_json::to_vec(&json).unwrap())
    };
    // Limits are 2 for every kind in this configuration.
    for name in ["create", "update", "to_todoist", "to_notion"] {
        for value in [1, 2] {
            assert!(parse(json!({name:value})).is_ok(), "{name} {value}");
        }
        for value in [json!(0), json!(3), json!(-1), json!(1.5), json!("1")] {
            assert!(parse(json!({name:value})).is_err(), "{name} {value}");
        }
        assert!(parse(json!({name:null})).is_ok(), "{name} null");
    }
    assert!(parse(json!({"unknown":1})).is_err());
    assert!(parse(json!({})).is_ok());
    // A direction that is off has no limit, so no budget either.
    let mut off = config_json();
    off["budget"] = json!({"to_todoist":1});
    assert!(Settings::parse(&path, &serde_json::to_vec(&off).unwrap()).is_err());

    let original = settings(&path, &with_completion(config_json()));
    StateStore::initialize(&original.directory, &original.target).unwrap();
    let writer = StateStore::open_writer(&original.directory, &original.target).unwrap();
    for scope in approval::SCOPES {
        approval::enable(&original, &writer, scope).unwrap();
    }
    drop(writer);
    for budget in [
        json!({"update":1}),
        json!({"create":2}),
        json!({"to_notion":1}),
    ] {
        let changed = parse(budget.clone()).unwrap();
        let status = approval::status(&changed).unwrap();
        for scope in approval::SCOPES {
            let expected = if scope.is_recovery() {
                approval::ApprovalStatus::Current
            } else {
                approval::ApprovalStatus::Stale
            };
            assert_eq!(status[&scope], expected, "{budget} {scope:?}");
        }
    }
    // The same budget again is the same approval context.
    assert_eq!(
        approval::authorized(&approval::status(&parse(json!({})).unwrap()).unwrap()).len(),
        6
    );
}

#[test]
fn full_observation_settings_have_bounds_and_stay_out_of_the_approval() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("synthetic.json");
    let defaults = settings(&path, &config_json()).full_observation;
    assert_eq!(
        (
            defaults.todoist_interval_ms,
            defaults.max_todoist_requests,
            defaults.max_notion_requests,
            defaults.deadline_seconds
        ),
        (200, 10_000, 1_000, 3_600)
    );
    let parse = |value: Value| {
        let mut json = config_json();
        json["full_observation"] = value;
        Settings::parse(&path, &serde_json::to_vec(&json).unwrap())
    };
    for (name, lowest, highest) in [
        ("todoist_interval_ms", 50_u64, 10_000_u64),
        ("max_todoist_requests", 1, 50_000),
        ("max_notion_requests", 1, 5_000),
        ("deadline_seconds", 60, 14_400),
    ] {
        for value in [lowest, highest] {
            assert!(parse(json!({name:value})).is_ok(), "{name} {value}");
        }
        for value in [lowest - 1, highest + 1] {
            assert!(parse(json!({name:value})).is_err(), "{name} {value}");
        }
    }
    assert!(parse(json!({"unknown":1})).is_err());

    let original = settings(&path, &config_json());
    StateStore::initialize(&original.directory, &original.target).unwrap();
    let writer = StateStore::open_writer(&original.directory, &original.target).unwrap();
    approval::enable(&original, &writer, ApprovalScope::MetadataWrite).unwrap();
    drop(writer);
    let changed = parse(json!({"todoist_interval_ms":1_000})).unwrap();
    assert_eq!(
        approval::status(&changed).unwrap()[&ApprovalScope::MetadataWrite],
        approval::ApprovalStatus::Current
    );
}
