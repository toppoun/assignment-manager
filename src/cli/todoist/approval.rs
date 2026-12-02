use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use assignment_manager::{
    notion::state::check_path,
    todoist_sync::{
        apply::policy_fingerprint,
        completion::API_VALIDATION_POLICY,
        integrated::{ApprovalScope, POLICY_VERSION, RECOVERY_APPROVAL_POLICY_VERSION},
        state::{DATABASE_NAME, StateWriter},
    },
};
use aws_lc_rs::digest::{SHA256, digest};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{Failure, Settings};

pub(super) use assignment_manager::todoist_sync::state::{
    LEGACY_APPROVAL_FILE as LEGACY_FILE, WRITE_APPROVAL_FILE as FILE_NAME,
};

pub(super) const SCOPES: [ApprovalScope; 6] = [
    ApprovalScope::MetadataWrite,
    ApprovalScope::CompleteTodoist,
    ApprovalScope::CompleteNotion,
    ApprovalScope::MetadataRecovery,
    ApprovalScope::TodoistCompletionRecovery,
    ApprovalScope::NotionCompletionRecovery,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ApprovalStatus {
    Missing,
    Current,
    Stale,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Context {
    canonical_database: PathBuf,
    created_seconds: u64,
    created_nanos: u32,
    policy: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    context: Context,
    approved_at: DateTime<Utc>,
    scope: ApprovalScope,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Approvals {
    version: u8,
    grants: BTreeMap<ApprovalScope, Grant>,
}

impl Default for Approvals {
    fn default() -> Self {
        Self {
            version: 2,
            grants: BTreeMap::new(),
        }
    }
}

enum Stored {
    Missing,
    Stale,
    Current(Approvals),
}

impl Context {
    fn current(config: &Settings, policy_version: &str) -> Result<Self, Failure> {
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
        let metadata_policy = policy_fingerprint(
            &config.target,
            &config.notion,
            &config.properties,
            &config.mapping,
            config.limits,
        )
        .map_err(|_| Failure::failed("approval_policy_invalid"))?;
        let common = (
            "todoist-cli-approval-v2",
            policy_version,
            API_VALIDATION_POLICY,
            metadata_policy,
            &config.target,
            &config.reader_bot_id,
            &config.completion_writer,
            config.completion_limits,
            config.directions,
        );
        // Budgets govern new writes only. Recovery contexts stay byte for byte
        // what earlier builds saved, so their grants remain current.
        let payload = if policy_version == RECOVERY_APPROVAL_POLICY_VERSION {
            serde_json::to_vec(&common)
        } else {
            serde_json::to_vec(&(common, config.budget))
        }
        .map_err(|_| Failure::failed("approval_policy_invalid"))?;
        let policy = digest(&SHA256, &payload)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Self {
            canonical_database,
            created_seconds: created.as_secs(),
            created_nanos: created.subsec_nanos(),
            policy,
        })
    }
}

fn path(directory: &Path, name: &str) -> Result<PathBuf, Failure> {
    let path = directory.join(name);
    check_path(&path).map_err(|_| Failure::failed("approval_unavailable"))?;
    Ok(path)
}

fn load(config: &Settings) -> Result<Stored, Failure> {
    let file = match File::open(path(&config.directory, FILE_NAME)?) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Stored::Missing),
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
    file.take(32_769)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::failed("approval_unavailable"))?;
    let parsed = (bytes.len() <= 32_768)
        .then(|| serde_json::from_slice::<Approvals>(&bytes).ok())
        .flatten();
    Ok(match parsed {
        Some(file) if file.version == 2 => Stored::Current(file),
        _ => Stored::Stale,
    })
}

pub(super) fn legacy_exists(config: &Settings) -> Result<bool, Failure> {
    path(&config.directory, LEGACY_FILE)?
        .try_exists()
        .map_err(|_| Failure::failed("approval_unavailable"))
}

pub(super) fn any_file(config: &Settings) -> Result<bool, Failure> {
    Ok(!matches!(load(config)?, Stored::Missing) || legacy_exists(config)?)
}

pub(super) fn status(
    config: &Settings,
) -> Result<BTreeMap<ApprovalScope, ApprovalStatus>, Failure> {
    let saved = load(config)?;
    let legacy_exists = legacy_exists(config)?;
    let contexts = if matches!(saved, Stored::Current(_)) && config.reader_bot_id.is_some() {
        Some((
            Context::current(config, POLICY_VERSION)?,
            Context::current(config, RECOVERY_APPROVAL_POLICY_VERSION)?,
        ))
    } else {
        None
    };
    Ok(SCOPES
        .into_iter()
        .map(|scope| {
            let context = contexts
                .as_ref()
                .map(|(write, recover)| if scope.is_recovery() { recover } else { write });
            let status = match &saved {
                Stored::Current(file) => match file.grants.get(&scope) {
                    Some(grant)
                        if grant.scope == scope
                            && Some(&grant.context) == context
                            && config.directions.allows(scope) =>
                    {
                        ApprovalStatus::Current
                    }
                    Some(_) => ApprovalStatus::Stale,
                    None if scope == ApprovalScope::MetadataWrite && legacy_exists => {
                        ApprovalStatus::Stale
                    }
                    None => ApprovalStatus::Missing,
                },
                Stored::Stale => ApprovalStatus::Stale,
                Stored::Missing if scope == ApprovalScope::MetadataWrite && legacy_exists => {
                    ApprovalStatus::Stale
                }
                Stored::Missing => ApprovalStatus::Missing,
            };
            (scope, status)
        })
        .collect())
}

pub(super) fn authorized(
    status: &BTreeMap<ApprovalScope, ApprovalStatus>,
) -> BTreeSet<ApprovalScope> {
    status
        .iter()
        .filter_map(|(&scope, &status)| (status == ApprovalStatus::Current).then_some(scope))
        .collect()
}

/// The caller holds the same StateStore writer used by apply.
pub(super) fn enable(
    config: &Settings,
    writer: &StateWriter,
    scope: ApprovalScope,
) -> Result<(), Failure> {
    if writer.read().target() != &config.target
        || !config.directions.allows(scope)
        || config.reader_bot_id.is_none()
    {
        return Err(Failure::blocked("approval_scope_disabled"));
    }
    let mut file = match load(config)? {
        Stored::Current(file) => file,
        _ => Approvals::default(),
    };
    file.grants.insert(
        scope,
        Grant {
            context: Context::current(
                config,
                if scope.is_recovery() {
                    RECOVERY_APPROVAL_POLICY_VERSION
                } else {
                    POLICY_VERSION
                },
            )?,
            approved_at: Utc::now(),
            scope,
        },
    );
    save(config, &file)
}

/// Call while holding the Writer lock, including during a managed restore.
pub(super) fn disable(config: &Settings, scope: Option<ApprovalScope>) -> Result<(), Failure> {
    if let Some(scope) = scope {
        match load(config)? {
            Stored::Current(mut file) => {
                if file.grants.remove(&scope).is_some() {
                    return save(config, &file);
                }
                return Ok(());
            }
            Stored::Missing => return Ok(()),
            Stored::Stale => return Err(Failure::blocked("approval_revoke_all_required")),
        }
    }
    remove(config, FILE_NAME)
}

pub(super) fn revoke_for_restore(config: &Settings) -> Result<(), Failure> {
    disable(config, None)?;
    #[cfg(test)]
    super::tests::restore::approval_revocation_checkpoint();
    remove(config, LEGACY_FILE)
}

fn remove(config: &Settings, filename: &str) -> Result<(), Failure> {
    match fs::remove_file(path(&config.directory, filename)?) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(Failure::failed("approval_disable_failed")),
    }
}

fn save(config: &Settings, approval: &Approvals) -> Result<(), Failure> {
    let mut temp = tempfile::NamedTempFile::new_in(&config.directory)
        .map_err(|_| Failure::failed("approval_save_failed"))?;
    serde_json::to_writer(temp.as_file_mut(), approval)
        .map_err(|_| Failure::failed("approval_save_failed"))?;
    temp.as_file()
        .sync_all()
        .map_err(|_| Failure::failed("approval_save_failed"))?;
    temp.persist(path(&config.directory, FILE_NAME)?)
        .map_err(|_| Failure::failed("approval_save_failed"))?;
    Ok(())
}
