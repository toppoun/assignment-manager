use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use assignment_manager::todoist_sync::state::DATABASE_NAME;
use rusqlite::{Connection, OpenFlags};

use super::*;

#[path = "../../../todoist_sync/hot_journal_fixture.rs"]
mod hot_journal_fixture;

const CHILD_ENV: &str = "ASSIGNMENT_MANAGER_TODOIST_CLI_JOURNAL_TEST";
const CHANGE_TARGET: &str = "UPDATE target SET todoist_project_id='UncommittedProject'";

pub(super) fn journal_path(config: &Settings) -> PathBuf {
    config.directory.join(format!("{DATABASE_NAME}-journal"))
}

pub(super) fn database(config: &Settings) -> PathBuf {
    config.directory.join(DATABASE_NAME)
}

pub(super) struct ChildGuard(Child);

impl ChildGuard {
    fn wait_with_stdin_open(&mut self) -> std::io::Result<ExitStatus> {
        // Child::wait closes its stdin before reaping the process.
        let stdin = self.0.stdin.take();
        let status = self.0.wait();
        drop(stdin);
        status
    }

    pub(super) fn kill_and_check(&mut self) {
        self.0.kill().unwrap();
        let status = self.wait_with_stdin_open().unwrap();
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(status.signal(), Some(libc::SIGKILL), "{status}");
        }
        #[cfg(not(target_os = "macos"))]
        assert!(!status.success(), "{status}");
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.wait_with_stdin_open();
    }
}

fn pause_child(config: &Settings, instruction: &str) -> (ChildGuard, tempfile::TempDir) {
    let control = tempfile::tempdir_in(&config.directory).unwrap();
    let sql_path = control.path().join("pending.sql");
    fs::write(&sql_path, instruction).unwrap();
    let name = concat!(module_path!(), "::journal_spill_child");
    let child = pause_test_child(
        name.split_once("::").unwrap().1,
        CHILD_ENV,
        &sql_path,
        &control.path().join("flushed"),
    );
    (child, control)
}

pub(super) fn pause_test_child(
    name: &str,
    variable: &str,
    value: &Path,
    marker: &Path,
) -> ChildGuard {
    let mut child = ChildGuard(
        crate::cli::test_lock_scope::spawn(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture"])
                .env(variable, value)
                .stdin(Stdio::piped())
                .stdout(Stdio::null()),
        )
        .unwrap(),
    );
    let start = Instant::now();
    while !marker.is_file() {
        assert!(child.0.try_wait().unwrap().is_none(), "child exited early");
        assert!(start.elapsed() < Duration::from_secs(10), "child timed out");
        thread::sleep(Duration::from_millis(5));
    }
    child
}

pub(super) fn interrupt_sql(config: &Settings, sql: &str) {
    let (mut child, _control) = pause_child(config, sql);
    child.kill_and_check();
    assert!(fs::metadata(journal_path(config)).unwrap().len() > 512);
    let conn =
        Connection::open_with_flags(database(config), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let error = conn
        .pragma_query_value(None, "application_id", |row| row.get::<_, i32>(0))
        .unwrap_err();
    assert!(matches!(error, rusqlite::Error::SqliteFailure(code, _)
        if code.extended_code == rusqlite::ffi::SQLITE_READONLY_ROLLBACK));
}

#[test]
fn journal_spill_child() {
    let Some(path) = std::env::var_os(CHILD_ENV) else {
        return;
    };
    let path = Path::new(&path);
    let control = path.parent().unwrap();
    let instruction = fs::read_to_string(path).unwrap();
    if instruction == "hold writer lock" {
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(control.parent().unwrap().join("todoist-state.lock"))
            .unwrap();
        lock.try_lock().unwrap();
        fs::write(control.join("flushed"), []).unwrap();
        let _ = std::io::stdin().read_exact(&mut [0]);
        return;
    }
    let conn = Connection::open_with_flags(
        control.parent().unwrap().join(DATABASE_NAME),
        OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    assert_eq!(
        conn.pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0))
            .unwrap(),
        "delete"
    );
    conn.pragma_update(None, "synchronous", "FULL").unwrap();
    conn.pragma_update(None, "foreign_keys", true).unwrap();
    let tx = conn.unchecked_transaction().unwrap();
    tx.execute_batch(&instruction).unwrap();
    hot_journal_fixture::spill_and_wait(&tx, &control.join("flushed"));
}

#[test]
fn cli_hot_journal_preflight_and_offline_disablement() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    {
        let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
        approval::enable(&config, &writer, ApprovalScope::MetadataWrite).unwrap();
    }
    let original = fs::read(database(&config)).unwrap();
    interrupt_sql(&config, CHANGE_TARGET);
    let journal = fs::read(journal_path(&config)).unwrap();
    assert_ne!(fs::read(database(&config)).unwrap(), original);
    for action in [
        Action::Status,
        Action::InspectIntent(READER.into()),
        Action::DryRun { detail: false },
    ] {
        assert_eq!(
            run(action, &config, no_credentials, no_prompt)
                .unwrap_err()
                .code,
            "state_journal_recovery_required"
        );
        assert_eq!(fs::read(journal_path(&config)).unwrap(), journal);
    }
    for action in [Action::Apply(hash()), Action::Recover(hash())] {
        let after_repair = |_: &Settings| {
            assert!(!journal_path(&config).exists());
            assert_eq!(fs::read(database(&config)).unwrap(), original);
            assert_eq!(
                approval::status(&config).unwrap()[&ApprovalScope::MetadataWrite],
                ApprovalStatus::Current
            );
            Err(Failure::blocked("fixture_stop_before_credentials"))
        };
        assert_eq!(
            run(action, &config, after_repair, no_prompt)
                .unwrap_err()
                .code,
            "fixture_stop_before_credentials"
        );
        interrupt_sql(&config, CHANGE_TARGET);
    }
    assert_eq!(
        run(Action::Disable(None), &config, no_credentials, no_prompt)
            .unwrap()
            .0,
        0
    );
    assert!(!journal_path(&config).exists());
    assert_eq!(fs::read(database(&config)).unwrap(), original);
    let (_, status) = run(Action::Status, &config, no_credentials, no_prompt).unwrap();
    assert_eq!(status["write_approval"], "missing");
    temp.close().unwrap();
}

#[test]
fn cli_hot_journal_respects_writer_held_by_another_process() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    interrupt_sql(&config, CHANGE_TARGET);
    let dirty = fs::read(database(&config)).unwrap();
    let journal = fs::read(journal_path(&config)).unwrap();
    let (holder, control) = pause_child(&config, "hold writer lock");
    assert_eq!(
        run(
            Action::InspectIntent(READER.into()),
            &config,
            no_credentials,
            no_prompt
        )
        .unwrap_err()
        .code,
        "state_journal_recovery_required",
    );
    for action in [
        Action::Apply(hash()),
        Action::Recover(hash()),
        Action::Disable(None),
    ] {
        let error = run(action, &config, no_credentials, no_prompt).unwrap_err();
        assert_eq!((error.exit, error.code), (4, "target_busy"));
        assert_eq!(fs::read(database(&config)).unwrap(), dirty);
        assert_eq!(fs::read(journal_path(&config)).unwrap(), journal);
    }
    drop(holder);
    drop(control);
    let lock = config.directory.join("todoist-state.lock");
    let saved_lock = config.directory.join("original.lock");
    fs::rename(&lock, &saved_lock).unwrap();
    fs::create_dir(&lock).unwrap();
    let error = run(Action::Recover(hash()), &config, no_credentials, no_prompt).unwrap_err();
    assert_eq!(
        (error.exit, error.code),
        (1, "state_journal_recovery_failed")
    );
    assert_eq!(fs::read(database(&config)).unwrap(), dirty);
    assert_eq!(fs::read(journal_path(&config)).unwrap(), journal);
    fs::remove_dir(&lock).unwrap();
    fs::rename(&saved_lock, &lock).unwrap();
    run(Action::Disable(None), &config, no_credentials, no_prompt).unwrap();
    assert!(!journal_path(&config).exists());
    temp.close().unwrap();
}

#[test]
fn cli_journal_fallback_leaves_cold_journal_untouched_and_fails_closed() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    StateStore::initialize(&config.directory, &config.target).unwrap();
    let journal = journal_path(&config);
    let cold = vec![0_u8; 1024];
    fs::write(&journal, &cold).unwrap();
    assert_eq!(
        run(Action::Status, &config, no_credentials, no_prompt)
            .unwrap()
            .0,
        0
    );
    let (holder, control) = pause_child(&config, "hold writer lock");
    let credentials_gate = |_: &Settings| Err(Failure::blocked("fixture_stop_before_credentials"));
    assert_eq!(
        run(Action::Apply(hash()), &config, credentials_gate, no_prompt)
            .unwrap_err()
            .code,
        "fixture_stop_before_credentials",
        "cold journal must not trigger an early Writer open"
    );
    drop(holder);
    drop(control);
    assert_eq!(fs::read(&journal).unwrap(), cold);

    let mut other = config_json();
    other["todoist_project_id"] = json!("DifferentProject");
    let wrong = settings(&temp.path().join("synthetic.json"), &other);
    assert_eq!(
        run(Action::Apply(hash()), &wrong, no_credentials, no_prompt)
            .unwrap_err()
            .code,
        "scope_mismatch"
    );
    assert_eq!(fs::read(&journal).unwrap(), cold);
    // SQLite is left to clear the cold journal on the next real transaction.
    interrupt_sql(&config, CHANGE_TARGET);
    assert_eq!(
        run(Action::Recover(hash()), &wrong, no_credentials, no_prompt)
            .unwrap_err()
            .code,
        "scope_mismatch"
    );
    assert!(!journal.exists());
    let db = database(&config);
    {
        let conn = Connection::open(&db).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
    }
    assert!(!journal.exists());
    interrupt_sql(&config, CHANGE_TARGET);
    assert_eq!(
        run(Action::Recover(hash()), &config, no_credentials, no_prompt)
            .unwrap_err()
            .code,
        "state_version_unsupported"
    );
    assert!(!journal.exists());
    assert_eq!(
        run(Action::Disable(None), &config, no_credentials, no_prompt)
            .unwrap_err()
            .code,
        "state_version_unsupported"
    );

    let damaged = b"corrupt test fixture - invalid SQLite header";
    fs::write(&db, damaged).unwrap();
    assert_eq!(
        run(Action::Apply(hash()), &config, no_credentials, no_prompt)
            .unwrap_err()
            .code,
        "state_invalid"
    );
    assert_eq!(fs::read(&db).unwrap(), damaged);
    temp.close().unwrap();
}
