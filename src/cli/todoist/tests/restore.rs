use std::{fs, io::Read, sync::mpsc, thread};

use super::{
    journal::{database, interrupt_sql, journal_path, pause_test_child},
    *,
};

const STOP: &str = "todoist-restore-stop.v1.json";
const LEGACY_ORIGINAL: &str = "todoist-pre-restore.sqlite3";

fn original(config: &Settings) -> PathBuf {
    let record: Value =
        serde_json::from_slice(&fs::read(config.directory.join(STOP)).unwrap()).unwrap();
    config.directory.join(format!(
        "todoist-pre-restore.{}.sqlite3",
        record["restore_id"].as_str().unwrap(),
    ))
}
const REVOCATION_CHILD: &str = "ASSIGNMENT_MANAGER_RESTORE_REVOCATION_TEST";

fn local(action: Action, config: &Settings) -> Result<Response, Failure> {
    run(action, config, no_credentials, no_prompt)
}

fn assert_stopped(config: &Settings, reason: &str) {
    for action in [
        Action::Initialize,
        Action::Migrate,
        Action::Apply(hash()),
        Action::Recover(hash()),
        Action::Enable(ApprovalScope::MetadataWrite),
        Action::Enable(ApprovalScope::MetadataRecovery),
    ] {
        assert_eq!(local(action, config).unwrap_err().code, reason);
    }
}

#[test]
fn restore_stop_prepares_a_missing_database_and_survives_grant_removal() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let directory = tempfile::tempdir().unwrap();
    let config = settings(&directory.path().join("synthetic.json"), &config_json());
    assert!(!config.directory.exists());
    assert_eq!(
        local(Action::BeginRestore(None), &config).unwrap().1["status"],
        "restore_pending"
    );
    let stop = config.directory.join(STOP);
    let record = fs::read(&stop).unwrap();
    assert!(!database(&config).exists());
    let (code, status) = local(Action::Status, &config).unwrap();
    assert_eq!(code, 2);
    assert_eq!(status["error"], "state_missing");
    assert_eq!(status["restore_stop"], "restore_pending");
    assert_eq!(status["can_apply"], false);
    assert_stopped(&config, "restore_pending");
    local(Action::Disable(None), &config).unwrap();
    assert_eq!(fs::read(&stop).unwrap(), record);

    let backup_dir = tempfile::tempdir().unwrap();
    StateStore::initialize(backup_dir.path(), &config.target).unwrap();
    let backup = backup_dir
        .path()
        .join(assignment_manager::todoist_sync::state::DATABASE_NAME);
    let copy = fs::read(&backup).unwrap();
    assert_eq!(
        local(Action::BeginRestore(Some(backup.clone())), &config)
            .unwrap()
            .1["database_replaced"],
        true
    );
    assert_eq!(fs::read(database(&config)).unwrap(), copy);
    assert_eq!(fs::read(backup).unwrap(), copy);
    assert_eq!(fs::read(&stop).unwrap(), record);
    assert!(!original(&config).exists());
    assert_stopped(&config, "restore_pending");
    let (_, cancelled) = local(Action::CancelRestore, &config).unwrap();
    assert_eq!(cancelled["error"], "restore_original_missing");
    assert_eq!(fs::read(stop).unwrap(), record);
}

#[test]
fn restore_stop_rejects_corrupt_mismatched_and_unwritable_records() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let directory = tempfile::tempdir().unwrap();
    let config = settings(&directory.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    let db = database(&config);
    let before = fs::read(&db).unwrap();
    let stop = config.directory.join(STOP);
    let (code, result) = local(Action::BeginRestore(Some(db.clone())), &config).unwrap();
    assert_eq!(code, 2);
    assert_eq!(result["restore_stop"], "restore_pending");
    let proper = fs::read(&stop).unwrap();
    let mut wrong: Value = serde_json::from_slice(&proper).unwrap();
    wrong["target"]["todoist_project_id"] = json!("DifferentProject");
    for (bytes, reason) in [
        (Vec::new(), "restore_stop_invalid"),
        (vec![b' '; 4097], "restore_stop_invalid"),
        (b"{\"version\":1}".to_vec(), "restore_stop_invalid"),
        (
            serde_json::to_vec(&wrong).unwrap(),
            "restore_stop_scope_mismatch",
        ),
    ] {
        fs::write(&stop, &bytes).unwrap();
        assert_stopped(&config, reason);
        assert_eq!(
            local(Action::BeginRestore(Some(db.clone())), &config)
                .unwrap()
                .1["error"],
            reason
        );
        assert_eq!(
            local(Action::Status, &config).unwrap().1["restore_stop"],
            reason
        );
        assert_eq!(
            local(Action::CancelRestore, &config).unwrap().1["error"],
            reason
        );
        local(Action::Disable(None), &config).unwrap();
        assert_eq!(fs::read(&stop).unwrap(), bytes);
        assert_eq!(fs::read(&db).unwrap(), before);
    }
    fs::remove_file(&stop).unwrap();
    fs::create_dir(&stop).unwrap();
    assert_eq!(
        local(Action::BeginRestore(Some(db.clone())), &config)
            .unwrap()
            .1["error"],
        "restore_stop_invalid"
    );
    assert_eq!(fs::read(&db).unwrap(), before);
}

#[test]
fn restore_stop_checks_source_scope_and_journals_before_replacement() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let directory = tempfile::tempdir().unwrap();
    let config = settings(&directory.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    let before = fs::read(database(&config)).unwrap();
    let backup_dir = tempfile::tempdir().unwrap();
    let mut target = config.target.clone();
    target.todoist_project_id = "DifferentProject".into();
    StateStore::initialize(backup_dir.path(), &target).unwrap();
    let backup = backup_dir
        .path()
        .join(assignment_manager::todoist_sync::state::DATABASE_NAME);
    let (_, result) = local(Action::BeginRestore(Some(backup.clone())), &config).unwrap();
    assert_eq!(result["error"], "scope_mismatch");
    assert_eq!(result["restore_stop"], "restore_pending");
    let sidecar = backup_dir.path().join(format!(
        "{}-wal",
        assignment_manager::todoist_sync::state::DATABASE_NAME
    ));
    fs::write(&sidecar, b"offline fixture sidecar").unwrap();
    let (_, result) = local(Action::BeginRestore(Some(backup)), &config).unwrap();
    assert_eq!(result["error"], "restore_sidecar_present");
    assert_eq!(fs::read(database(&config)).unwrap(), before);
    assert!(!original(&config).exists());
}

#[test]
fn restore_stop_allows_offline_hot_journal_rollback_without_clearing_the_record() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let directory = tempfile::tempdir().unwrap();
    let config = settings(&directory.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    let initial = fs::read(database(&config)).unwrap();
    local(Action::BeginRestore(None), &config).unwrap();
    let stop = config.directory.join(STOP);
    let record = fs::read(&stop).unwrap();
    interrupt_sql(
        &config,
        "UPDATE target SET todoist_project_id='Uncommitted'",
    );
    assert_stopped(&config, "restore_pending");
    assert!(journal_path(&config).is_file());
    let (_, result) = local(Action::Status, &config).unwrap();
    assert_eq!(result["error"], "state_journal_recovery_required");
    assert_eq!(result["restore_stop"], "restore_pending");
    let (_, cancelled) = local(Action::CancelRestore, &config).unwrap();
    assert_eq!(cancelled["error"], "restore_sidecar_present");
    assert_eq!(fs::read(&stop).unwrap(), record);
    local(Action::Disable(None), &config).unwrap();
    assert!(!journal_path(&config).exists());
    assert_eq!(fs::read(database(&config)).unwrap(), initial);
    assert_eq!(fs::read(&stop).unwrap(), record);
    assert_stopped(&config, "restore_pending");
    assert_eq!(
        local(Action::CancelRestore, &config).unwrap().1["status"],
        "restore_cancelled"
    );
    assert_eq!(fs::read(database(&config)).unwrap(), initial);
    assert!(!stop.exists());
}

pub(in super::super) fn approval_revocation_checkpoint() {
    if let Some(directory) = std::env::var_os(REVOCATION_CHILD) {
        fs::write(Path::new(&directory).join("revoking"), []).unwrap();
        let result = std::io::stdin().read_exact(&mut [0]);
        panic!("restore test parent disappeared or released the child: {result:?}");
    }
}

#[test]
fn restore_stop_revocation_child() {
    let Some(directory) = std::env::var_os(REVOCATION_CHILD) else {
        return;
    };
    let config = settings(
        &Path::new(&directory).join("synthetic.json"),
        &config_json(),
    );
    local(Action::BeginRestore(None), &config).unwrap();
    panic!("restore test expected the parent to kill the child");
}

#[test]
fn restore_stop_survives_a_kill_between_revoking_the_two_approval_files() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
    for scope in [
        ApprovalScope::MetadataWrite,
        ApprovalScope::MetadataRecovery,
    ] {
        approval::enable(&config, &writer, scope).unwrap();
    }
    drop(writer);
    let legacy = config.directory.join(approval::LEGACY_FILE);
    fs::write(&legacy, "synthetic legacy approval").unwrap();
    let before = fs::read(database(&config)).unwrap();
    let mut child = pause_test_child(
        "cli::todoist::tests::restore::restore_stop_revocation_child",
        REVOCATION_CHILD,
        temp.path(),
        &temp.path().join("revoking"),
    );
    assert!(!config.directory.join(approval::FILE_NAME).exists());
    assert!(legacy.is_file());
    assert_stopped(&config, "restore_pending");
    assert_eq!(
        local(Action::Disable(None), &config).unwrap().1["error"],
        "target_busy"
    );
    child.kill_and_check();
    assert_stopped(&config, "restore_pending");
    assert_eq!(fs::read(database(&config)).unwrap(), before);
    assert!(legacy.is_file());
    local(Action::BeginRestore(None), &config).unwrap();
    assert!(!legacy.exists());
    assert_stopped(&config, "restore_pending");
}

#[test]
fn restore_stop_serializes_with_an_approval_issuer() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    // Pause between taking the approval writer and saving the grant. The same
    // lock remains held across the production identity check and confirmation.
    let (ready_tx, ready_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    thread::scope(|scope| {
        let config = &config;
        scope.spawn(move || {
            let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
            ready_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            approval::enable(config, &writer, ApprovalScope::MetadataRecovery).unwrap();
        });
        ready_rx.recv().unwrap();
        assert_eq!(
            local(Action::BeginRestore(None), config).unwrap_err().code,
            "target_busy"
        );
        assert!(!config.directory.join(STOP).exists());
        release_tx.send(()).unwrap();
    });
    assert_eq!(
        approval::status(&config).unwrap()[&ApprovalScope::MetadataRecovery],
        ApprovalStatus::Current
    );
    local(Action::BeginRestore(None), &config).unwrap();
    assert_eq!(
        approval::status(&config).unwrap()[&ApprovalScope::MetadataRecovery],
        ApprovalStatus::Missing
    );
    assert_stopped(&config, "restore_pending");
}

#[cfg(unix)]
#[test]
fn restore_stop_failure_to_save_cannot_touch_the_db_or_approvals() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
    approval::enable(&config, &writer, ApprovalScope::MetadataWrite).unwrap();
    drop(writer);
    let db = database(&config);
    let initial = fs::read(&db).unwrap();
    let approval = config.directory.join(approval::FILE_NAME);
    let grants = fs::read(&approval).unwrap();
    let original_permissions = config.directory.metadata().unwrap().permissions();
    fs::set_permissions(&config.directory, fs::Permissions::from_mode(0o500)).unwrap();
    if tempfile::NamedTempFile::new_in(&config.directory).is_ok() {
        // Root can still write the directory on some Unix platforms.
        fs::set_permissions(&config.directory, original_permissions).unwrap();
        return;
    }
    let result = local(Action::BeginRestore(Some(db.clone())), &config);
    fs::set_permissions(&config.directory, original_permissions).unwrap();
    assert_eq!(result.unwrap_err().code, "restore_stop_save_failed");
    assert_eq!(fs::read(db).unwrap(), initial);
    assert_eq!(fs::read(approval).unwrap(), grants);
    assert!(!config.directory.join(STOP).exists());
}

#[test]
fn restore_stop_rejects_a_substituted_preserved_database_on_retry() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    let backup_dir = tempfile::tempdir().unwrap();
    StateStore::initialize(&config.directory, &config.target).unwrap();
    StateStore::initialize(backup_dir.path(), &config.target).unwrap();
    let backup = backup_dir
        .path()
        .join(assignment_manager::todoist_sync::state::DATABASE_NAME);
    local(Action::BeginRestore(Some(backup.clone())), &config).unwrap();
    fs::write(original(&config), "damaged preserved image").unwrap();
    let db = fs::read(database(&config)).unwrap();
    let (_, result) = local(Action::BeginRestore(Some(backup)), &config).unwrap();
    assert_eq!(result["error"], "restore_stop_invalid");
    assert_eq!(result["restore_stop"], "restore_pending");
    assert_eq!(fs::read(database(&config)).unwrap(), db);
    assert_stopped(&config, "restore_pending");
}

#[test]
fn cancel_restore_rejects_a_hot_db_at_stop_creation() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    let original_bytes = fs::read(database(&config)).unwrap();
    let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
    approval::enable(&config, &writer, ApprovalScope::MetadataWrite).unwrap();
    drop(writer);
    let grants = config.directory.join(approval::FILE_NAME);
    let original_grants = fs::read(&grants).unwrap();

    interrupt_sql(
        &config,
        "UPDATE target SET todoist_project_id='Uncommitted'",
    );
    assert_eq!(
        local(Action::BeginRestore(None), &config).unwrap_err().code,
        "restore_sidecar_present"
    );
    assert!(journal_path(&config).is_file());
    assert!(!config.directory.join(STOP).exists());
    assert_eq!(fs::read(&grants).unwrap(), original_grants);
    local(Action::Disable(None), &config).unwrap();
    assert!(!journal_path(&config).exists());
    local(Action::BeginRestore(None), &config).unwrap();
    assert_eq!(fs::read(original(&config)).unwrap(), original_bytes);
    assert_eq!(
        local(Action::CancelRestore, &config).unwrap().1["status"],
        "restore_cancelled"
    );
    assert_eq!(fs::read(database(&config)).unwrap(), original_bytes);
}

#[test]
fn cancel_restore_rejects_absent_substituted_or_unsound_originals() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    assert_eq!(
        local(Action::CancelRestore, &config).unwrap_err().code,
        "restore_not_started"
    );
    local(Action::BeginRestore(None), &config).unwrap();
    let preserved = original(&config);
    let good = fs::read(&preserved).unwrap();
    let active = fs::read(database(&config)).unwrap();
    let stop = config.directory.join(STOP);
    let record = fs::read(&stop).unwrap();

    fs::remove_file(&preserved).unwrap();
    fs::write(config.directory.join(LEGACY_ORIGINAL), &good).unwrap();
    assert_eq!(
        local(Action::CancelRestore, &config).unwrap().1["error"],
        "restore_original_missing"
    );
    fs::write(&preserved, b"not SQLite").unwrap();
    assert_eq!(
        local(Action::CancelRestore, &config).unwrap().1["error"],
        "restore_stop_invalid"
    );
    assert_eq!(fs::read(&stop).unwrap(), record);
    assert_eq!(fs::read(database(&config)).unwrap(), active);

    // Inject a corrupt copy and matching digest to exercise SQLite validation
    // independently of the checksum safeguard.
    let install_test_digest = || {
        let mut fake: Value = serde_json::from_slice(&record).unwrap();
        let bytes = fs::read(&preserved).unwrap();
        let checksum: String = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &bytes)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        fake["original"]["sha256"] = json!(checksum);
        fs::write(&stop, serde_json::to_vec(&fake).unwrap()).unwrap();
    };
    install_test_digest();
    assert_eq!(
        local(Action::CancelRestore, &config).unwrap().1["error"],
        "state_invalid"
    );
    assert_eq!(fs::read(database(&config)).unwrap(), active);

    // A structurally readable DB can still have broken foreign keys.
    fs::write(&preserved, &good).unwrap();
    {
        let conn = rusqlite::Connection::open(&preserved).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys=OFF;
             CREATE TABLE synthetic_fk_probe (page_id TEXT REFERENCES bindings(page_id));
             INSERT INTO synthetic_fk_probe VALUES ('missing');",
        )
        .unwrap();
        let integrity: String = conn
            .pragma_query_value(None, "integrity_check", |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
    }
    install_test_digest();
    assert_eq!(
        local(Action::CancelRestore, &config).unwrap().1["error"],
        "state_invalid"
    );
    assert_eq!(fs::read(database(&config)).unwrap(), active);

    // An earlier format stays blocked even if its fixed-name file has the
    // exact digest. It had no per-session, journal-free capture.
    let mut legacy: Value = serde_json::from_slice(&record).unwrap();
    legacy["version"] = json!(1);
    legacy.as_object_mut().unwrap().remove("restore_id");
    fs::write(&stop, serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert_eq!(
        local(Action::CancelRestore, &config).unwrap().1["error"],
        "restore_original_unverified"
    );
    assert_stopped(&config, "restore_pending");
    fs::write(&stop, record).unwrap();
    fs::write(&preserved, good).unwrap();
    assert_eq!(
        local(Action::CancelRestore, &config).unwrap().1["status"],
        "restore_cancelled"
    );
    assert!(!stop.exists());
}

#[test]
fn cancel_restore_preserves_stop_if_approval_revocation_fails() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    local(Action::BeginRestore(None), &config).unwrap();
    let legacy = config.directory.join(approval::LEGACY_FILE);
    fs::create_dir(&legacy).unwrap();
    let (_, result) = local(Action::CancelRestore, &config).unwrap();
    assert_eq!(result["error"], "restore_approval_revoke_failed");
    assert_eq!(result["restore_stop"], "restore_pending");
    assert_stopped(&config, "restore_pending");
    fs::remove_dir(legacy).unwrap();
    assert_eq!(
        local(Action::CancelRestore, &config).unwrap().1["status"],
        "restore_cancelled"
    );
}

#[test]
fn cancel_restore_before_replacement_revokes_current_grants_and_scopes_each_original() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
    for scope in approval::SCOPES {
        if config.directions.allows(scope) {
            approval::enable(&config, &writer, scope).unwrap();
        }
    }
    drop(writer);
    let db = database(&config);
    let active = fs::read(&db).unwrap();
    let grants = config.directory.join(approval::FILE_NAME);
    let before = fs::read(&grants).unwrap();
    let legacy = config.directory.join(approval::LEGACY_FILE);
    let stop = config.directory.join(STOP);

    local(Action::BeginRestore(None), &config).unwrap();
    let first = original(&config);
    let record = fs::read(&stop).unwrap();
    local(Action::BeginRestore(None), &config).unwrap();
    assert_eq!(fs::read(&stop).unwrap(), record);
    assert_eq!(original(&config), first);
    fs::write(&grants, before).unwrap();
    fs::write(&legacy, "synthetic old grant").unwrap();
    let statuses = approval::status(&config).unwrap();
    assert_eq!(
        statuses[&ApprovalScope::MetadataWrite],
        ApprovalStatus::Current
    );
    assert_eq!(
        statuses[&ApprovalScope::MetadataRecovery],
        ApprovalStatus::Current
    );
    let (code, success) = local(Action::CancelRestore, &config).unwrap();
    assert_eq!(code, 0, "{success}");
    assert_eq!(success["repreview_required"], true);
    assert_eq!(fs::read(&db).unwrap(), active);
    assert!(!grants.exists() && !legacy.exists() && !stop.exists());
    assert_eq!(fs::read(&first).unwrap(), active);

    local(Action::BeginRestore(None), &config).unwrap();
    let second = original(&config);
    assert_ne!(second, first);
    fs::remove_file(&second).unwrap();
    assert_eq!(
        local(Action::CancelRestore, &config).unwrap().1["error"],
        "restore_original_missing"
    );
    assert_stopped(&config, "restore_pending");
    local(Action::BeginRestore(None), &config).unwrap();
    assert_eq!(original(&config), second);
    assert_eq!(
        local(Action::CancelRestore, &config).unwrap().1["status"],
        "restore_cancelled"
    );
    assert_eq!(fs::read(&first).unwrap(), active);
}
