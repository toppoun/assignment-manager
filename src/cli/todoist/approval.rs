use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use assignment_manager::{
    notion::state::check_path,
    todoist_sync::{apply::policy_fingerprint, state::DATABASE_NAME},
};
use serde::{Deserialize, Serialize};

use super::{Failure, Settings};

const FILE_NAME: &str = "todoist-write-approval.v1.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ApprovalStatus {
    Missing,
    Current,
    Stale,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Approval {
    version: u8,
    canonical_database: PathBuf,
    created_seconds: u64,
    created_nanos: u32,
    policy: String,
}

impl Approval {
    fn current(config: &Settings) -> Result<Self, Failure> {
        let path = config.directory.join(DATABASE_NAME);
        check_path(&path).map_err(|_| Failure::failed("state_identity_unavailable"))?;
        let canonical_database = path
            .canonicalize()
            .map_err(|_| Failure::failed("state_identity_unavailable"))?;
        let created = fs::metadata(&canonical_database)
            .and_then(|meta| meta.created())
            .map_err(|_| Failure::failed("state_identity_unavailable"))?
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Failure::failed("state_identity_unavailable"))?;
        let policy = policy_fingerprint(
            &config.target,
            &config.notion,
            &config.properties,
            &config.mapping,
            config.limits,
        )
        .map_err(|_| Failure::failed("approval_policy_invalid"))?;
        Ok(Self {
            version: 1,
            canonical_database,
            created_seconds: created.as_secs(),
            created_nanos: created.subsec_nanos(),
            policy,
        })
    }
}

fn path(directory: &Path) -> Result<PathBuf, Failure> {
    let path = directory.join(FILE_NAME);
    check_path(&path).map_err(|_| Failure::failed("approval_unavailable"))?;
    Ok(path)
}

pub(super) fn status(config: &Settings) -> Result<ApprovalStatus, Failure> {
    let file = match File::open(path(&config.directory)?) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(ApprovalStatus::Missing);
        }
        Err(_) => return Err(Failure::failed("approval_unavailable")),
    };
    if !file
        .metadata()
        .map_err(|_| Failure::failed("approval_unavailable"))?
        .is_file()
    {
        return Err(Failure::failed("approval_unavailable"));
    }
    let mut bytes = Vec::new();
    file.take(16_385)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::failed("approval_unavailable"))?;
    let Some(stored) = (bytes.len() <= 16_384)
        .then(|| serde_json::from_slice::<Approval>(&bytes).ok())
        .flatten()
    else {
        return Ok(ApprovalStatus::Stale);
    };
    Ok(if stored == Approval::current(config)? {
        ApprovalStatus::Current
    } else {
        ApprovalStatus::Stale
    })
}

/// Called with the state writer held so revocation cannot race an apply.
pub(super) fn enable(config: &Settings) -> Result<(), Failure> {
    let mut temp = tempfile::NamedTempFile::new_in(&config.directory)
        .map_err(|_| Failure::failed("approval_save_failed"))?;
    serde_json::to_writer(temp.as_file_mut(), &Approval::current(config)?)
        .map_err(|_| Failure::failed("approval_save_failed"))?;
    temp.as_file()
        .sync_all()
        .map_err(|_| Failure::failed("approval_save_failed"))?;
    temp.persist(path(&config.directory)?)
        .map_err(|_| Failure::failed("approval_save_failed"))?;
    Ok(())
}

pub(super) fn disable(config: &Settings) -> Result<(), Failure> {
    match fs::remove_file(path(&config.directory)?) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(Failure::failed("approval_disable_failed")),
    }
}
