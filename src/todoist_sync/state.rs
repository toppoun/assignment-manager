//! Dedicated local state for a single Todoist integration target.
//!
//! Keep one configured state directory across runs. Only copy or restore the
//! database offline while the integration is stopped. See the recovery guide.

mod completion;
mod inspection;
mod intent;
mod restore;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};

use chrono::{DateTime, Datelike, SecondsFormat, Utc};
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, Row, params};
use serde::{Serialize, de::DeserializeOwned};

use crate::{domain::Deadline, notion, todoist::Task};

use super::{Binding, ManagedFields, SyncState, SyncTarget, plan::valid_todoist_id};

pub use completion::{
    AgreedCompletion, CompletionApproval, CompletionIntent, CompletionObservationRecord,
    CompletionOperation, CompletionReadback, CompletionRecovery, FirstCompletionSend,
    IntegratedState,
};
pub use inspection::{InspectedOperation, IntentInspection};
pub use intent::{
    FirstSend, FirstSendRejection, IntentOperation, IntentRecord, IntentState, ReplayEligibility,
};

pub use restore::{LEGACY_APPROVAL_FILE, RestoreGuard, RestoreStatus, WRITE_APPROVAL_FILE};

const APPLICATION_ID: i32 = 0x414d5453; // AMTS
const LEGACY_SCHEMA_VERSION: i32 = 1;
const SCHEMA_VERSION: i32 = 2;
pub const DATABASE_NAME: &str = "todoist-state.sqlite3";
const LOCK_NAME: &str = "todoist-state.lock";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum StateError {
    JournalRecoveryRequired,
    InvalidPath,
    MissingDatabase,
    AlreadyInitialized,
    Busy,
    Io,
    InvalidDatabase,
    UnsupportedVersion,
    MigrationRequired,
    ScopeMismatch,
    InvalidInput,
    InvalidTimestamp,
    Database,
    OwnershipConflict,
    PendingOperation,
    DuplicateUuid,
    IntentNotFound,
    InvalidTransition,
    ReadbackMismatch,
    RestorePending,
    RestoreStopInvalid,
    RestoreStopScopeMismatch,
    RestoreStopSaveFailed,
    RestoreSidecarPresent,
    NoRestoreStop,
    RestoreOriginalMissing,
    RestoreOriginalUnverified,
    RestoreApprovalRevokeFailed,
    RestoreStopReleaseFailed,
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Todoist state: {self:?}")
    }
}

impl Error for StateError {}

/// Read interface for an existing state database.
pub struct StateStore {
    conn: Connection,
    target: SyncTarget,
    _restore_read_lock: Option<File>,
}

/// The writer holds the directory's OS lock until it and its connection drop.
pub struct StateWriter {
    store: StateStore,
    _lock: File,
}

/// Management metadata proven by a readback. The outer option distinguishes
/// an unconfirmed field from a confirmed absence or an empty collection.
#[derive(Default)]
pub struct ConfirmedFields {
    pub content: Option<String>,
    pub due: Option<Option<Deadline>>,
    pub priority: Option<u8>,
    pub labels: Option<BTreeSet<String>>,
    pub description_line: Option<Option<String>>,
}

pub struct BindingRecord {
    pub page_id: String,
    pub task_id: String,
    pub linked_at: DateTime<Utc>,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub managed: ConfirmedFields,
}

#[derive(Serialize)]
pub struct StoreSummary {
    pub bindings: usize,
    pub intents: BTreeMap<IntentState, usize>,
}

impl StoreSummary {
    pub fn pending(&self) -> usize {
        self.intents
            .iter()
            .filter(|(state, _)| !matches!(state, IntentState::Failed | IntentState::Confirmed))
            .map(|(_, count)| count)
            .sum()
    }
}

impl StateStore {
    /// Inspect a known schema and its target without migrating or opening a writer.
    pub fn inspect_version(directory: &Path, target: &SyncTarget) -> Result<i32, StateError> {
        let target = normalized_target(target)?;
        let _lock = restore::inspection_lock(directory, &target)?;
        inspect_version_locked(directory, &target)
    }

    /// Explicitly publish a new database. An existing file is always refused.
    pub fn initialize(directory: &Path, target: &SyncTarget) -> Result<(), StateError> {
        initialize(directory, target, || Ok(()))
    }

    /// Open a preview connection without creating a database or a lock file.
    pub fn open_read_only(directory: &Path, target: &SyncTarget) -> Result<Self, StateError> {
        let target = normalized_target(target)?;
        let mut lock = restore::inspection_lock(directory, &target)?;
        let mut store = open_current(directory, target.clone(), OpenFlags::SQLITE_OPEN_READ_ONLY);
        if lock.is_none() {
            // If a restore started during the open, discard the old connection.
            lock = restore::inspection_lock(directory, &target)?;
            if lock.is_some() {
                drop(store);
                store = open_current(directory, target, OpenFlags::SQLITE_OPEN_READ_ONLY);
            }
        }
        let mut store = store?;
        store._restore_read_lock = lock;
        Ok(store)
    }

    /// Open an initialized store exclusively for apply or recovery.
    pub fn open_writer(directory: &Path, target: &SyncTarget) -> Result<StateWriter, StateError> {
        let target = normalized_target(target)?;
        let lock = lock_for_write(directory, &target)?;
        let store = open_current(directory, target, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        store
            .conn
            .pragma_update(None, "synchronous", "FULL")
            .map_err(sql_error)?;
        Ok(StateWriter { store, _lock: lock })
    }

    /// Explicitly migrate the local database under the same lock as apply.
    /// A valid v2 database is accepted without a schema change.
    pub fn migrate(directory: &Path, target: &SyncTarget) -> Result<(), StateError> {
        let target = normalized_target(target)?;
        let _lock = lock_for_write(directory, &target)?;
        let mut conn = open_connection(directory, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(sql_error)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if schema_version(&tx)? == LEGACY_SCHEMA_VERSION {
            validate_store(&tx, &target, LEGACY_SCHEMA_VERSION)?;
            tx.execute_batch(include_str!("state/schema_v2.sql"))
                .map_err(sql_error)?;
            validate_store(&tx, &target, SCHEMA_VERSION)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)
                .map_err(sql_error)?;
        } else {
            validate_store(&tx, &target, SCHEMA_VERSION)?;
        }
        tx.commit().map_err(sql_error)
    }

    pub fn target(&self) -> &SyncTarget {
        &self.target
    }

    pub fn binding(&self, page_id: &str) -> Result<Option<BindingRecord>, StateError> {
        find_binding(&self.conn, &page_id_normalized(page_id)?)
    }

    /// A consistent view of the bindings and pages blocked by unfinished intents.
    pub fn plan_state(&self) -> Result<SyncState, StateError> {
        let tx = self.conn.unchecked_transaction().map_err(sql_error)?;
        let state = self.plan_state_on(&tx)?;
        tx.commit().map_err(sql_error)?;
        Ok(state)
    }

    pub(super) fn preview_state(&self) -> Result<(SyncState, Vec<IntentRecord>), StateError> {
        let tx = self.conn.unchecked_transaction().map_err(sql_error)?;
        let state = self.plan_state_on(&tx)?;
        let intents = self.pending_intents_on(&tx)?;
        tx.commit().map_err(sql_error)?;
        Ok((state, intents))
    }

    /// Read local counters without modifying the database or claiming the writer.
    pub fn summary(&self) -> Result<StoreSummary, StateError> {
        let tx = self.conn.unchecked_transaction().map_err(sql_error)?;
        let bindings: i64 = tx
            .query_row("SELECT count(*) FROM bindings", [], |row| row.get(0))
            .map_err(sql_error)?;
        let intents = {
            let mut stmt = tx
                .prepare(
                    "SELECT state, count(*) FROM (
                         SELECT state FROM intents UNION ALL SELECT state FROM completion_intents
                     ) GROUP BY state",
                )
                .map_err(sql_error)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })
                .map_err(sql_error)?;
            rows.map(|row| {
                let (state, count) = row.map_err(sql_error)?;
                Ok((IntentState::parse(&state)?, count as usize))
            })
            .collect::<Result<_, StateError>>()?
        };
        tx.commit().map_err(sql_error)?;
        Ok(StoreSummary {
            bindings: bindings as usize,
            intents,
        })
    }

    fn plan_state_on(&self, tx: &Connection) -> Result<SyncState, StateError> {
        let bindings = {
            let mut stmt = tx
                .prepare(&format!("{BINDING_SELECT} ORDER BY page_id"))
                .map_err(sql_error)?;
            let rows = stmt.query_map([], binding_row).map_err(sql_error)?;
            rows.map(|row| {
                let BindingRecord {
                    page_id,
                    task_id,
                    managed,
                    ..
                } = row.map_err(sql_error)?;
                Ok(Binding {
                    page_id,
                    task_id,
                    managed: ManagedFields {
                        content: managed.content,
                        due: managed.due,
                        priority: managed.priority,
                        labels: managed.labels.unwrap_or_default(),
                        description_line: managed.description_line.flatten(),
                    },
                })
            })
            .collect::<Result<Vec<_>, StateError>>()?
        };
        let pending_page_ids = {
            let mut stmt = tx
                .prepare("SELECT page_id FROM pending_operations")
                .map_err(sql_error)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(sql_error)?;
            rows.collect::<rusqlite::Result<BTreeSet<_>>>()
                .map_err(sql_error)?
        };
        Ok(SyncState {
            target: self.target.clone(),
            bindings,
            pending_page_ids,
        })
    }
}

impl StateWriter {
    pub fn read(&self) -> &StateStore {
        &self.store
    }

    /// Forget claims on labels observed missing, without acquiring claims on current labels.
    pub(super) fn revoke_missing_labels(
        &self,
        page_id: &str,
        task_id: &str,
        observed: &BTreeSet<String>,
    ) -> Result<bool, StateError> {
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        let binding = find_binding(&tx, page_id)?
            .filter(|binding| binding.task_id == task_id)
            .ok_or(StateError::OwnershipConflict)?;
        let Some(previous) = binding.managed.labels else {
            return Ok(false);
        };
        let retained: BTreeSet<_> = observed.intersection(&previous).cloned().collect();
        if retained == previous {
            return Ok(false);
        }
        if page_pending(&tx, page_id)? {
            return Err(StateError::PendingOperation);
        }
        tx.execute(
            "UPDATE bindings SET managed_labels = ?2 WHERE page_id = ?1",
            params![page_id, encode(&retained)?],
        )
        .map_err(sql_error)?;
        tx.commit().map_err(sql_error)?;
        Ok(true)
    }

    /// Record an existing correspondence explicitly verified by the caller.
    /// The caller supplies proof of ownership independent of content or links.
    /// A new binding starts with every managed field unconfirmed.
    pub fn link_verified(
        &self,
        page_id: &str,
        task: &Task,
        at: DateTime<Utc>,
    ) -> Result<(), StateError> {
        let page_id = page_id_normalized(page_id)?;
        let at = timestamp(at)?;
        check_active_task(self.store.target(), task)?;
        let tx = self.store.conn.unchecked_transaction().map_err(sql_error)?;
        if page_pending(&tx, &page_id)? {
            return Err(StateError::PendingOperation);
        }
        insert_binding(&tx, &page_id, &task.id, &at)?;
        tx.commit().map_err(sql_error)
    }
}

fn initialize(
    directory: &Path,
    target: &SyncTarget,
    before_publish: impl FnOnce() -> Result<(), StateError>,
) -> Result<(), StateError> {
    let target = normalized_target(target)?;
    let path = database_path(directory)?;
    fs::create_dir_all(directory).map_err(|_| StateError::Io)?;
    let _lock = acquire_lock(directory)?;
    StateStore::check_restore_stop(directory, &target)?;
    if regular_file(&path)? {
        return Err(StateError::AlreadyInitialized);
    }
    let temp = tempfile::NamedTempFile::new_in(directory).map_err(|_| StateError::Io)?;
    let mut conn = Connection::open_with_flags(temp.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(sql_error)?;
    conn.pragma_update(None, "journal_mode", "DELETE")
        .map_err(sql_error)?;
    conn.pragma_update(None, "synchronous", "FULL")
        .map_err(sql_error)?;
    let tx = conn.transaction().map_err(sql_error)?;
    tx.execute_batch(include_str!("state/schema.sql"))
        .map_err(sql_error)?;
    tx.execute_batch(include_str!("state/schema_v2.sql"))
        .map_err(sql_error)?;
    tx.execute(
        "INSERT INTO target VALUES (1, ?1, ?2, ?3)",
        params![
            target.notion_data_source_id,
            target.todoist_account_id,
            target.todoist_project_id
        ],
    )
    .map_err(sql_error)?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)
        .map_err(sql_error)?;
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)
        .map_err(sql_error)?;
    tx.commit().map_err(sql_error)?;
    conn.close().map_err(|(_, error)| sql_error(error))?;
    temp.as_file().sync_all().map_err(|_| StateError::Io)?;
    before_publish()?;
    temp.persist_noclobber(&path).map_err(|error| {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            StateError::AlreadyInitialized
        } else {
            StateError::Io
        }
    })?;
    Ok(())
}

fn lock_for_write(directory: &Path, target: &SyncTarget) -> Result<File, StateError> {
    if !regular_file(&database_path(directory)?)? {
        StateStore::check_restore_stop(directory, target)?;
        return Err(StateError::MissingDatabase);
    }
    let lock = acquire_lock(directory)?;
    StateStore::check_restore_stop(directory, target)?;
    Ok(lock)
}

fn open_current(
    directory: &Path,
    target: SyncTarget,
    flags: OpenFlags,
) -> Result<StateStore, StateError> {
    let conn = open_connection(directory, flags)?;
    let version = schema_version(&conn)?;
    validate_store(&conn, &target, version)?;
    if version == LEGACY_SCHEMA_VERSION {
        return Err(StateError::MigrationRequired);
    }
    Ok(StateStore {
        conn,
        target,
        _restore_read_lock: None,
    })
}

fn inspect_version_locked(directory: &Path, target: &SyncTarget) -> Result<i32, StateError> {
    let conn = open_connection(directory, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let version = schema_version(&conn)?;
    validate_store(&conn, target, version)?;
    Ok(version)
}

fn open_connection(directory: &Path, flags: OpenFlags) -> Result<Connection, StateError> {
    open_database(&database_path(directory)?, flags)
}

fn open_database(path: &Path, flags: OpenFlags) -> Result<Connection, StateError> {
    if !regular_file(path)? {
        return Err(StateError::MissingDatabase);
    }
    let mut header = [0; 16];
    File::open(path)
        .map_err(|_| StateError::Io)?
        .read_exact(&mut header)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::UnexpectedEof {
                StateError::InvalidDatabase
            } else {
                StateError::Io
            }
        })?;
    if &header != b"SQLite format 3\0" {
        return Err(StateError::InvalidDatabase);
    }
    let conn = Connection::open_with_flags(path, flags).map_err(sql_error)?;
    conn.busy_timeout(Duration::from_secs(2))
        .map_err(sql_error)?;
    conn.pragma_update(None, "trusted_schema", false)
        .map_err(sql_error)?;
    conn.pragma_update(None, "foreign_keys", true)
        .map_err(sql_error)?;
    Ok(conn)
}

fn schema_version(conn: &Connection) -> Result<i32, StateError> {
    let application_id: i32 = conn
        .pragma_query_value(None, "application_id", |row| row.get(0))
        .map_err(sql_error)?;
    if application_id != APPLICATION_ID {
        return Err(StateError::InvalidDatabase);
    }
    let version: i32 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(sql_error)?;
    if !matches!(version, LEGACY_SCHEMA_VERSION | SCHEMA_VERSION) {
        return Err(StateError::UnsupportedVersion);
    }
    Ok(version)
}

fn validate_store(conn: &Connection, target: &SyncTarget, version: i32) -> Result<(), StateError> {
    let journal: String = conn
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .map_err(sql_error)?;
    let integrity: String = conn
        .pragma_query_value(None, "quick_check", |row| row.get(0))
        .map_err(sql_error)?;
    let objects: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE
         (type = 'table' AND name IN ('target', 'bindings', 'intents'))
         OR (type = 'index' AND name = 'one_pending_intent_per_page')
         OR (type = 'trigger' AND name = 'immutable_intent')",
            [],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    if journal != "delete" || integrity != "ok" || objects != 5 {
        return Err(StateError::InvalidDatabase);
    }
    let stored = conn.query_row(
        "SELECT notion_data_source_id, todoist_account_id, todoist_project_id FROM target WHERE singleton = 1",
        [], |row| Ok(SyncTarget { notion_data_source_id: row.get(0)?, todoist_account_id: row.get(1)?, todoist_project_id: row.get(2)? })
    ).map_err(|error| match error {
        rusqlite::Error::QueryReturnedNoRows => StateError::InvalidDatabase,
        other => sql_error(other),
    })?;
    if &stored != target {
        return Err(StateError::ScopeMismatch);
    }
    // Reject missing columns even if the database header and object names match.
    conn.prepare(&format!("{BINDING_SELECT} LIMIT 0"))
        .map_err(|_| StateError::InvalidDatabase)?;
    conn.prepare(&format!("{} LIMIT 0", intent::INTENT_SELECT))
        .map_err(|_| StateError::InvalidDatabase)?;
    if version == SCHEMA_VERSION {
        completion::validate_schema(conn)?;
    }
    Ok(())
}

fn database_path(directory: &Path) -> Result<PathBuf, StateError> {
    let path = directory.join(DATABASE_NAME);
    checked_path(directory)?;
    checked_path(&path)?;
    checked_path(&directory.join(format!("{DATABASE_NAME}-journal")))?;
    for suffix in ["-wal", "-shm"] {
        let sidecar = directory.join(format!("{DATABASE_NAME}{suffix}"));
        checked_path(&sidecar)?;
        if regular_file(&sidecar)? {
            return Err(StateError::InvalidDatabase);
        }
    }
    Ok(path)
}

fn checked_path(path: &Path) -> Result<(), StateError> {
    notion::state::check_path(path).map_err(|error| match error {
        notion::state::StateError::InvalidPath => StateError::InvalidPath,
        _ => StateError::Io,
    })
}

fn regular_file(path: &Path) -> Result<bool, StateError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(StateError::InvalidPath),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(StateError::Io),
    }
}

fn acquire_lock(directory: &Path) -> Result<File, StateError> {
    let path = directory.join(LOCK_NAME);
    checked_path(&path)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|_| StateError::Io)?;
    if !file.metadata().map_err(|_| StateError::Io)?.is_file() {
        return Err(StateError::InvalidPath);
    }
    #[cfg(test)]
    let attempt = crate::test_spawn_gate::lock_attempt(|| file.try_lock());
    #[cfg(not(test))]
    let attempt = file.try_lock();
    match attempt {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => {
            #[cfg(test)]
            crate::test_spawn_gate::record_busy("flock", || format!("path={}", path.display()));
            Err(StateError::Busy)
        }
        Err(TryLockError::Error(_)) => Err(StateError::Io),
    }
}

fn normalized_target(target: &SyncTarget) -> Result<SyncTarget, StateError> {
    if !valid_todoist_id(&target.todoist_account_id)
        || !valid_todoist_id(&target.todoist_project_id)
    {
        return Err(StateError::InvalidInput);
    }
    let mut normalized = target.clone();
    normalized.notion_data_source_id = page_id_normalized(&target.notion_data_source_id)?;
    Ok(normalized)
}

fn page_id_normalized(id: &str) -> Result<String, StateError> {
    notion::normalize_data_source_id(id).ok_or(StateError::InvalidInput)
}

fn check_active_task(target: &SyncTarget, task: &Task) -> Result<(), StateError> {
    if task.user_id != target.todoist_account_id || task.project_id != target.todoist_project_id {
        return Err(StateError::ScopeMismatch);
    }
    if !valid_todoist_id(&task.id)
        || !(1..=4).contains(&task.priority)
        || task.is_deleted
        || task.checked
        || task.completed_at.is_some()
        || task.parent_id.is_some()
        || task.due.as_ref().is_some_and(|due| due.is_recurring)
    {
        return Err(StateError::ReadbackMismatch);
    }
    Ok(())
}

fn sql_error(error: rusqlite::Error) -> StateError {
    #[cfg(test)]
    if matches!(&error, rusqlite::Error::SqliteFailure(code, _)
        if matches!(code.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked))
    {
        crate::test_spawn_gate::record_busy("sqlite", || format!("{error:?}"));
    }
    match error {
        rusqlite::Error::SqliteFailure(code, _)
            if code.extended_code == rusqlite::ffi::SQLITE_READONLY_ROLLBACK =>
        {
            StateError::JournalRecoveryRequired
        }
        rusqlite::Error::SqliteFailure(code, _) => match code.code {
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => StateError::Busy,
            ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => StateError::InvalidDatabase,
            _ => StateError::Database,
        },
        rusqlite::Error::InvalidQuery
        | rusqlite::Error::InvalidColumnType(..)
        | rusqlite::Error::FromSqlConversionFailure(..) => StateError::InvalidDatabase,
        _ => StateError::Database,
    }
}

fn timestamp(at: DateTime<Utc>) -> Result<String, StateError> {
    if !(1970..=9999).contains(&at.year()) {
        return Err(StateError::InvalidTimestamp);
    }
    Ok(at.to_rfc3339_opts(SecondsFormat::AutoSi, true))
}

fn read_time(value: String) -> rusqlite::Result<DateTime<Utc>> {
    let time = value.parse().map_err(conversion_error)?;
    timestamp(time).map_err(conversion_error)?;
    Ok(time)
}

fn conversion_error(error: impl Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
}

fn decode<T: DeserializeOwned>(value: String) -> rusqlite::Result<T> {
    serde_json::from_str(&value).map_err(conversion_error)
}

fn encode<T: Serialize>(value: &T) -> Result<String, StateError> {
    serde_json::to_string(value).map_err(|_| StateError::InvalidInput)
}

const BINDING_SELECT: &str = "SELECT page_id, task_id, linked_at, confirmed_at, managed_content,
    managed_due, managed_priority, managed_labels, managed_description_line FROM bindings";

fn binding_row(row: &Row<'_>) -> rusqlite::Result<BindingRecord> {
    let page_id: String = row.get(0)?;
    let task_id: String = row.get(1)?;
    if page_id_normalized(&page_id).ok().as_deref() != Some(&page_id) || !valid_todoist_id(&task_id)
    {
        return Err(conversion_error(StateError::InvalidDatabase));
    }
    let linked_at = read_time(row.get(2)?)?;
    let confirmed_at = row
        .get::<_, Option<String>>(3)?
        .map(read_time)
        .transpose()?;
    if confirmed_at.is_some_and(|at| at < linked_at) {
        return Err(conversion_error(StateError::InvalidDatabase));
    }
    Ok(BindingRecord {
        page_id,
        task_id,
        linked_at,
        confirmed_at,
        managed: ConfirmedFields {
            content: row.get(4)?,
            due: row.get::<_, Option<String>>(5)?.map(decode).transpose()?,
            priority: row.get(6)?,
            labels: row.get::<_, Option<String>>(7)?.map(decode).transpose()?,
            description_line: row.get::<_, Option<String>>(8)?.map(decode).transpose()?,
        },
    })
}

fn find_binding(conn: &Connection, page_id: &str) -> Result<Option<BindingRecord>, StateError> {
    conn.query_row(
        &format!("{BINDING_SELECT} WHERE page_id = ?1"),
        [page_id],
        binding_row,
    )
    .optional()
    .map_err(sql_error)
}

fn page_pending(conn: &Connection, page_id: &str) -> Result<bool, StateError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pending_operations WHERE page_id = ?1)",
        [page_id],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn operation_uuid_exists(
    conn: &Connection,
    uuid: &str,
    temp_id: Option<&str>,
) -> Result<bool, StateError> {
    conn.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM intents WHERE uuid IN (?1, ?2) OR temp_id IN (?1, ?2)
             UNION ALL SELECT 1 FROM completion_intents WHERE uuid IN (?1, ?2)
         )",
        params![uuid, temp_id],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn insert_binding(
    conn: &Connection,
    page_id: &str,
    task_id: &str,
    at: &str,
) -> Result<(), StateError> {
    let changed = conn.execute(
        "INSERT INTO bindings(page_id, task_id, linked_at) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
        params![page_id, task_id, at],
    ).map_err(sql_error)?;
    if changed != 1 {
        return Err(StateError::OwnershipConflict);
    }
    Ok(())
}

fn save_managed_fields(
    conn: &Connection,
    page_id: &str,
    task_id: &str,
    at: &str,
    fields: &ConfirmedFields,
) -> Result<(), StateError> {
    let changed = conn
        .execute(
            "UPDATE bindings SET confirmed_at = ?3,
            managed_content = COALESCE(?4, managed_content),
            managed_due = COALESCE(?5, managed_due),
            managed_priority = COALESCE(?6, managed_priority),
            managed_labels = COALESCE(?7, managed_labels),
            managed_description_line = COALESCE(?8, managed_description_line)
         WHERE page_id = ?1 AND task_id = ?2",
            params![
                page_id,
                task_id,
                at,
                fields.content,
                fields.due.as_ref().map(encode).transpose()?,
                fields.priority,
                fields.labels.as_ref().map(encode).transpose()?,
                fields.description_line.as_ref().map(encode).transpose()?,
            ],
        )
        .map_err(sql_error)?;
    if changed != 1 {
        return Err(StateError::OwnershipConflict);
    }
    Ok(())
}
