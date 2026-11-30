//! A managed restore keeps the sync writer disabled independently of the DB.

use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use aws_lc_rs::digest::{Context, SHA256};
use rusqlite::OpenFlags;
use serde::{Deserialize, Serialize};
use tempfile::{NamedTempFile, TempPath};

use crate::{todoist::valid_uuid, todoist_sync::apply::random_uuid};

use super::{
    LOCK_NAME, SCHEMA_VERSION, StateError, StateStore, SyncTarget, acquire_lock, checked_path,
    database_path, inspect_version_locked, normalized_target, open_current, open_database,
    regular_file, schema_version, validate_store,
};

const STOP_NAME: &str = "todoist-restore-stop.v1.json";
const LEGACY_ORIGINAL_NAME: &str = "todoist-pre-restore.sqlite3";
const LAST_CANCEL_NAME: &str = "todoist-restore-last-cancel.v1";
pub const WRITE_APPROVAL_FILE: &str = "todoist-write-approval.v2.json";
pub const LEGACY_APPROVAL_FILE: &str = "todoist-write-approval.v1.json";
const STOP_LIMIT: u64 = 4096;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StopRecord {
    version: u8,
    target: SyncTarget,
    original: OriginalDatabase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restore_id: Option<String>,
}

impl StopRecord {
    fn original_path(&self, directory: &Path) -> PathBuf {
        match &self.restore_id {
            Some(id) => directory.join(format!("todoist-pre-restore.{id}.sqlite3")),
            None => directory.join(LEGACY_ORIGINAL_NAME),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum OriginalDatabase {
    Missing,
    Sha256(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreStatus {
    Clear,
    Pending,
    Invalid,
    ScopeMismatch,
}

/// Holds the ordinary Writer lock without exposing a sync writer.
pub struct RestoreGuard {
    directory: PathBuf,
    record: StopRecord,
    _lock: File,
}

impl StateStore {
    pub fn restore_status(directory: &Path, target: &SyncTarget) -> RestoreStatus {
        match normalized_target(target).and_then(|target| read_stop(directory, &target)) {
            Ok(None) => RestoreStatus::Clear,
            Ok(Some(_)) => RestoreStatus::Pending,
            Err(StateError::RestoreStopScopeMismatch) => RestoreStatus::ScopeMismatch,
            Err(_) => RestoreStatus::Invalid,
        }
    }

    /// Early check for callers that perform read-only preflight before opening a writer.
    /// All sync writers check again while holding the lock.
    pub fn check_restore_stop(directory: &Path, target: &SyncTarget) -> Result<(), StateError> {
        match read_stop(directory, &normalized_target(target)?)? {
            None => Ok(()),
            Some(_) => Err(StateError::RestorePending),
        }
    }

    pub fn begin_restore(
        directory: &Path,
        target: &SyncTarget,
    ) -> Result<RestoreGuard, StateError> {
        let target = normalized_target(target)?;
        checked_path(directory)?;
        create_restore_directory(directory)?;
        let lock = acquire_lock(directory)?;
        let stop = directory.join(STOP_NAME);
        let existing = read_stop(directory, &target)?;
        let replace = existing.is_some();
        let record = if let Some(record) = existing {
            record
        } else {
            let db = database_path(directory)?;
            require_no_sidecars(&db)?;
            let original = if regular_file(&db)? {
                validate_original(&db, &target)?;
                let hash = database_digest(&db)?;
                require_no_sidecars(&db)?;
                OriginalDatabase::Sha256(hash)
            } else {
                OriginalDatabase::Missing
            };
            let record = StopRecord {
                version: 2,
                target,
                original,
                restore_id: Some(random_uuid().map_err(|_| StateError::RestoreStopSaveFailed)?),
            };
            let preserved = record.original_path(directory);
            checked_path(&preserved)?;
            if regular_file(&preserved)? {
                return Err(StateError::RestoreStopInvalid);
            }
            record
        };
        let save = || -> io::Result<()> {
            let mut temp = NamedTempFile::new_in(directory)?;
            serde_json::to_writer(&mut temp, &record)?;
            publish(temp, &stop, replace)
        };
        save().map_err(|_| StateError::RestoreStopSaveFailed)?;
        #[cfg(test)]
        reached(Checkpoint::RestoreStopSaved);
        Ok(RestoreGuard {
            directory: directory.into(),
            record,
            _lock: lock,
        })
    }

    /// Reinstall only the original DB bound to the active restore session.
    pub fn cancel_restore(directory: &Path, target: &SyncTarget) -> Result<(), StateError> {
        let target = normalized_target(target)?;
        checked_path(directory)?;
        if !regular_file(&directory.join(STOP_NAME)).map_err(|_| StateError::RestoreStopInvalid)? {
            return Err(StateError::NoRestoreStop);
        }
        let lock = acquire_lock(directory)?;
        let record = read_stop(directory, &target)?.ok_or(StateError::NoRestoreStop)?;
        RestoreGuard {
            directory: directory.into(),
            record,
            _lock: lock,
        }
        .cancel()
    }

    /// Bind plans to the last cancellation without changing hashes for stores
    /// that have never cancelled a restore.
    pub(in crate::todoist_sync) fn last_restore_cancellation(
        directory: &Path,
    ) -> Result<Option<String>, StateError> {
        let path = directory.join(LAST_CANCEL_NAME);
        checked_path(&path)?;
        if !regular_file(&path)? {
            return Ok(None);
        }
        let mut id = String::new();
        File::open(path)
            .and_then(|file| file.take(37).read_to_string(&mut id))
            .map_err(|_| StateError::Io)?;
        if !valid_uuid(&id) {
            return Err(StateError::InvalidDatabase);
        }
        Ok(Some(id))
    }

    /// Revoke grants under the Writer lock. SQLite may roll back a hot journal,
    /// but the callback has no access to a DB writer or the stop record.
    pub fn with_approval_revocation<T>(
        directory: &Path,
        target: &SyncTarget,
        revoke: impl FnOnce() -> T,
    ) -> Result<T, StateError> {
        let target = normalized_target(target)?;
        checked_path(directory)?;
        if !directory.is_dir() {
            return Err(StateError::MissingDatabase);
        }
        let _lock = acquire_lock(directory)?;
        let status = Self::restore_status(directory, &target);
        if status == RestoreStatus::Clear
            || (status == RestoreStatus::Pending
                && matches!(
                    inspect_version_locked(directory, &target),
                    Err(StateError::JournalRecoveryRequired)
                ))
        {
            open_current(directory, target, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        }
        Ok(revoke())
    }
}

impl RestoreGuard {
    /// Keep a byte-exact original for this session, even if the operator
    /// pauses before supplying a backup to install.
    pub fn preserve_original(&self) -> Result<(), StateError> {
        let destination = database_path(&self.directory)?;
        require_no_sidecars(&destination)?;
        let original = self.record.original_path(&self.directory);
        checked_path(&original)?;
        require_no_sidecars(&original)?;
        let original_exists = regular_file(&original)?;
        if let OriginalDatabase::Sha256(expected) = &self.record.original {
            if original_exists {
                if database_digest(&original)? != *expected {
                    return Err(StateError::RestoreStopInvalid);
                }
                // Retry after a process exit during publication. A replacement
                // can start only after the preserved DB has been synchronized.
                OpenOptions::new()
                    .write(true)
                    .open(&original)
                    .and_then(|file| file.sync_all())
                    .and_then(|()| sync_parent(&original))
                    .map_err(|_| StateError::Io)?;
            } else {
                let original_copy = stage_copy(&destination, &self.directory)?;
                if database_digest(original_copy.path())? != *expected {
                    return Err(StateError::RestoreStopInvalid);
                }
                publish(original_copy, &original, false).map_err(|_| StateError::Io)?;
            }
        } else if original_exists {
            return Err(StateError::RestoreStopInvalid);
        }

        Ok(())
    }

    fn cancel(self) -> Result<(), StateError> {
        let OriginalDatabase::Sha256(expected) = &self.record.original else {
            return Err(StateError::RestoreOriginalMissing);
        };
        // v1 recorded a digest before checking for every SQLite sidecar and
        // used an unscoped file. It remains stopped without cancellation proof.
        if self.record.restore_id.is_none() {
            return Err(StateError::RestoreOriginalUnverified);
        }
        let original = self.record.original_path(&self.directory);
        checked_path(&original)?;
        require_no_sidecars(&original)?;
        if !regular_file(&original)? {
            return Err(StateError::RestoreOriginalMissing);
        }
        let destination = database_path(&self.directory)?;
        require_no_sidecars(&destination)?;
        let live_exists = regular_file(&destination)?;
        if live_exists {
            inspect_version_locked(&self.directory, &self.record.target)?;
        }
        let staged = stage_copy(&original, &self.directory)?;
        require_no_sidecars(&original)?;
        if database_digest(staged.path())? != *expected {
            return Err(StateError::RestoreStopInvalid);
        }
        validate_original(staged.path(), &self.record.target)?;

        #[cfg(test)]
        reached(Checkpoint::CancelBeforeReplace);
        publish(staged, &destination, live_exists).map_err(|_| StateError::Io)?;
        #[cfg(test)]
        reached(Checkpoint::CancelAfterReplace);
        {
            let conn = open_database(&destination, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            #[cfg(test)]
            reached(Checkpoint::CancelValidating);
            validate_original_connection(&conn, &self.record.target)?;
        }
        require_no_sidecars(&destination)?;
        if database_digest(&destination)? != *expected {
            return Err(StateError::RestoreStopInvalid);
        }
        self.revoke_approvals()?;
        #[cfg(test)]
        reached(Checkpoint::CancelGrantsRevoked);

        // Publish the new plan identity while still stopped, so even a file
        // system that preserves birth timestamps cannot accept old hashes.
        let generation = self.directory.join(LAST_CANCEL_NAME);
        checked_path(&generation)?;
        let replace = regular_file(&generation)?;
        let mut temp = NamedTempFile::new_in(&self.directory).map_err(|_| StateError::Io)?;
        let id = random_uuid().map_err(|_| StateError::Io)?;
        temp.write_all(id.as_bytes()).map_err(|_| StateError::Io)?;
        publish(temp, &generation, replace).map_err(|_| StateError::Io)?;

        #[cfg(test)]
        reached(Checkpoint::CancelBeforeRelease);
        release_stop(&self.directory.join(STOP_NAME))?;
        #[cfg(test)]
        reached(Checkpoint::CancelAfterRelease);
        Ok(())
    }

    fn revoke_approvals(&self) -> Result<(), StateError> {
        let revoke = || -> Result<(), StateError> {
            for name in [WRITE_APPROVAL_FILE, LEGACY_APPROVAL_FILE] {
                let path = self.directory.join(name);
                checked_path(&path)?;
                if regular_file(&path)? {
                    retire(&path).map_err(|_| StateError::Io)?;
                }
            }
            for name in [WRITE_APPROVAL_FILE, LEGACY_APPROVAL_FILE] {
                if regular_file(&self.directory.join(name))? {
                    return Err(StateError::Io);
                }
            }
            sync_parent(&self.directory.join(STOP_NAME)).map_err(|_| StateError::Io)
        };
        revoke().map_err(|_| StateError::RestoreApprovalRevokeFailed)
    }

    /// Publish only the offline backup DB. Preserve the prior live DB once
    /// and leave the stop in place across replacement, validation and retries.
    pub fn install_backup(&self, source: &Path) -> Result<(), StateError> {
        checked_path(source)?;
        require_no_sidecars(source)?;
        let destination = database_path(&self.directory)?;
        require_no_sidecars(&destination)?;
        let live_exists = regular_file(&destination)?;
        if live_exists {
            if source.canonicalize().map_err(|_| StateError::Io)?
                == destination.canonicalize().map_err(|_| StateError::Io)?
            {
                return Err(StateError::InvalidInput);
            }
            inspect_version_locked(&self.directory, &self.record.target)?;
        }

        // Validate the exact bytes that will be published. The source is never
        // opened by SQLite or modified, and must remain offline while copied.
        let staged = stage_copy(source, &self.directory)?;
        require_no_sidecars(source)?;
        validate_backup(staged.path(), &self.record.target)?;

        self.preserve_original()?;

        #[cfg(test)]
        reached(Checkpoint::RestoreBeforeReplace);
        publish(staged, &destination, live_exists).map_err(|_| StateError::Io)?;
        #[cfg(test)]
        reached(Checkpoint::RestoreAfterReplace);
        let conn = open_database(&destination, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        #[cfg(test)]
        reached(Checkpoint::RestoreValidating);
        validate_current(&conn, &self.record.target)
    }
}

/// Once a stop is published, readers share the existing lock so that an
/// inspection cannot open the old DB while another process replaces it.
pub(super) fn inspection_lock(
    directory: &Path,
    target: &SyncTarget,
) -> Result<Option<File>, StateError> {
    if matches!(read_stop(directory, target), Ok(None)) {
        return Ok(None);
    }
    let path = directory.join(LOCK_NAME);
    checked_path(&path)?;
    if !regular_file(&path)? {
        return Ok(None);
    }
    let lock = File::open(&path).map_err(|_| StateError::Io)?;
    #[cfg(test)]
    let attempt = crate::test_spawn_gate::lock_attempt(|| lock.try_lock_shared());
    #[cfg(not(test))]
    let attempt = lock.try_lock_shared();
    match attempt {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => {
            #[cfg(test)]
            crate::test_spawn_gate::record_busy("flock_shared", || {
                format!("path={}", path.display())
            });
            Err(StateError::Busy)
        }
        Err(TryLockError::Error(_)) => Err(StateError::Io),
    }
}

fn read_stop(directory: &Path, target: &SyncTarget) -> Result<Option<StopRecord>, StateError> {
    let path = directory.join(STOP_NAME);
    checked_path(&path).map_err(|_| StateError::RestoreStopInvalid)?;
    if !regular_file(&path).map_err(|_| StateError::RestoreStopInvalid)? {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    File::open(&path)
        .and_then(|file| file.take(STOP_LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|_| StateError::RestoreStopInvalid)?;
    if bytes.len() as u64 > STOP_LIMIT {
        return Err(StateError::RestoreStopInvalid);
    }
    let record: StopRecord =
        serde_json::from_slice(&bytes).map_err(|_| StateError::RestoreStopInvalid)?;
    let known_format = match (record.version, &record.restore_id) {
        (1, None) => true,
        (2, Some(id)) => valid_uuid(id),
        _ => false,
    };
    if !known_format
        || normalized_target(&record.target).ok().as_ref() != Some(&record.target)
        || matches!(&record.original, OriginalDatabase::Sha256(hash) if
            hash.len() != 64
            || !hash.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()))
    {
        return Err(StateError::RestoreStopInvalid);
    }
    if &record.target != target {
        return Err(StateError::RestoreStopScopeMismatch);
    }
    Ok(Some(record))
}

fn require_no_sidecars(path: &Path) -> Result<(), StateError> {
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        let sidecar = Path::new(&sidecar);
        checked_path(sidecar)?;
        if regular_file(sidecar)? {
            return Err(StateError::RestoreSidecarPresent);
        }
    }
    Ok(())
}

fn validate_original(path: &Path, target: &SyncTarget) -> Result<(), StateError> {
    let conn = open_database(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    validate_original_connection(&conn, target)
}

fn validate_original_connection(
    conn: &rusqlite::Connection,
    target: &SyncTarget,
) -> Result<(), StateError> {
    validate_current(conn, target)?;
    let check: String = conn
        .pragma_query_value(None, "integrity_check", |row| row.get(0))
        .map_err(super::sql_error)?;
    if check != "ok" {
        return Err(StateError::InvalidDatabase);
    }
    Ok(())
}

fn validate_backup(path: &Path, target: &SyncTarget) -> Result<(), StateError> {
    let conn = open_database(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    validate_current(&conn, target)
}

fn validate_current(conn: &rusqlite::Connection, target: &SyncTarget) -> Result<(), StateError> {
    let version = schema_version(conn)?;
    if version != SCHEMA_VERSION {
        return Err(StateError::MigrationRequired);
    }
    validate_store(conn, target, version)?;
    let violations = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
            [],
            |row| row.get::<_, bool>(0),
        )
        .map_err(super::sql_error)?;
    if violations {
        return Err(StateError::InvalidDatabase);
    }
    Ok(())
}

fn database_digest(path: &Path) -> Result<String, StateError> {
    let mut file = File::open(path).map_err(|_| StateError::Io)?;
    let mut digest = Context::new(&SHA256);
    let mut buffer = [0; 16 * 1024];
    loop {
        let len = file.read(&mut buffer).map_err(|_| StateError::Io)?;
        if len == 0 {
            break;
        }
        digest.update(&buffer[..len]);
    }
    Ok(digest
        .finish()
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn stage_copy(source: &Path, directory: &Path) -> Result<NamedTempFile, StateError> {
    if !regular_file(source)? {
        return Err(StateError::MissingDatabase);
    }
    let mut input = File::open(source).map_err(|_| StateError::Io)?;
    let mut staged = NamedTempFile::new_in(directory).map_err(|_| StateError::Io)?;
    io::copy(&mut input, &mut staged).map_err(|_| StateError::Io)?;
    Ok(staged)
}

fn create_restore_directory(directory: &Path) -> Result<(), StateError> {
    let missing: Vec<_> = directory
        .ancestors()
        .take_while(|path| !path.is_dir())
        .collect();
    fs::create_dir_all(directory).map_err(|_| StateError::Io)?;
    for path in missing.into_iter().rev() {
        sync_parent(path).map_err(|_| StateError::Io)?;
    }
    Ok(())
}

fn publish(mut temp: NamedTempFile, destination: &Path, replace: bool) -> io::Result<()> {
    temp.flush()?;
    temp.as_file().sync_all()?;
    atomic_move(temp, destination, replace)?;
    sync_parent(destination)
}

/// Remove a name by moving the file aside on the same volume. Until the
/// returned handle is dropped it can be put back without rewriting its bytes.
fn retire(path: &Path) -> io::Result<TempPath> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let retired = NamedTempFile::new_in(parent)?.into_temp_path();
    rename_file(path, &retired, true)?;
    Ok(retired)
}

fn release_stop(path: &Path) -> Result<(), StateError> {
    let retired = retire(path).map_err(|_| StateError::RestoreStopReleaseFailed)?;
    if sync_parent(path).is_err() {
        // Keep the stop active if committing its removal failed. Preserve the
        // record for inspection if the filesystem won't let us rename it back.
        if rename_file(&retired, path, false).is_ok() {
            let _ = sync_parent(path);
        } else {
            let _ = retired.keep();
        }
        return Err(StateError::RestoreStopReleaseFailed);
    }
    Ok(())
}

#[cfg(not(windows))]
fn rename_file(source: &Path, destination: &Path, replace: bool) -> io::Result<()> {
    if replace {
        fs::rename(source, destination)
    } else {
        fs::hard_link(source, destination)?;
        fs::remove_file(source)
    }
}

#[cfg(not(windows))]
fn atomic_move(temp: NamedTempFile, destination: &Path, replace: bool) -> io::Result<()> {
    if replace {
        temp.persist(destination)?;
    } else {
        temp.persist_noclobber(destination)?;
    }
    Ok(())
}

#[cfg(windows)]
fn atomic_move(temp: NamedTempFile, destination: &Path, replace: bool) -> io::Result<()> {
    rename_file(&temp.into_temp_path(), destination, replace)
}

#[cfg(windows)]
fn rename_file(source: &Path, destination: &Path, replace: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    let source = source.canonicalize()?;
    let parent = destination
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)?
        .canonicalize()?;
    let destination = parent.join(destination.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let source = wide(&source);
    let destination = wide(&destination);
    let flags = if replace {
        MOVEFILE_WRITE_THROUGH | MOVEFILE_REPLACE_EXISTING
    } else {
        MOVEFILE_WRITE_THROUGH
    };
    // Both paths are NUL-terminated, with the staged file on the destination volume.
    if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), flags) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn sync_parent(path: &Path) -> io::Result<()> {
    File::open(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?.sync_all()
}

#[cfg(windows)]
fn sync_parent(_: &Path) -> io::Result<()> {
    // File publication uses a write-through rename on Windows.
    Ok(())
}

#[cfg(test)]
use crate::todoist_sync::process_checkpoint::{Checkpoint, reached};
