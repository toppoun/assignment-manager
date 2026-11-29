use std::{
    collections::{HashMap, HashSet},
    error::Error,
    fmt,
};

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, Visitor},
};
use serde_json::Value;

use super::{TodoistClient, TodoistError, client::check_id, model::valid_id};

const MAX_COMMANDS: usize = 100;

/// Writable dates are non-recurring. A time is sent as an absolute UTC instant.
pub enum FixedDue {
    DateOnly(NaiveDate),
    DateTime(DateTime<Utc>),
}

#[derive(Default)]
pub enum DueChange {
    #[default]
    Unchanged,
    Clear,
    Set(FixedDue),
}

impl Serialize for DueChange {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Date {
            date: String,
        }
        let date = match self {
            Self::Unchanged | Self::Clear => return serializer.serialize_none(),
            Self::Set(FixedDue::DateOnly(date)) => date.format("%Y-%m-%d").to_string(),
            Self::Set(FixedDue::DateTime(date)) => {
                date.to_rfc3339_opts(SecondsFormat::AutoSi, true)
            }
        };
        Date { date }.serialize(serializer)
    }
}

/// Editable metadata. Omit a value to preserve it. An empty description or
/// label list clears that field. Use `DueChange::Clear` for an explicit null.
#[derive(Default, Serialize)]
pub struct TaskDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<u8>,
    #[serde(skip_serializing_if = "is_unchanged")]
    pub due: DueChange,
}

fn is_unchanged(due: &DueChange) -> bool {
    matches!(due, DueChange::Unchanged)
}

/// The caller supplies a canonical lowercase UUID and, for Add, a distinct
/// temporary UUID. Retain them with the exact payload to reconcile a lost reply.
///
/// ```compile_fail
/// use assignment_manager::todoist::SyncCommand;
/// let _ = SyncCommand::Delete { uuid: String::new(), task_id: String::new() };
/// ```
pub enum SyncCommand {
    Add {
        uuid: String,
        temp_id: String,
        project_id: String,
        content: String,
        details: TaskDetails,
    },
    Update {
        uuid: String,
        task_id: String,
        content: Option<String>,
        details: TaskDetails,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum CommandOutcome {
    Created { task_id: String },
    Updated,
    Rejected { error_code: u64 },
    Unknown,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CommandResult {
    pub uuid: String,
    pub outcome: CommandOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncError {
    InvalidBatch,
    Rejected(TodoistError),
    OutcomeUnknown(TodoistError),
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Todoist Sync: {self:?}")
    }
}

impl Error for SyncError {}

impl TodoistClient {
    /// Send one batch exactly once and return command outcomes in request order.
    /// Check account, project, and task ownership before calling this transport.
    /// The caller owns any durable intent and recovery. A successful UUID can
    /// be replayed only within Todoist's documented retention guarantee.
    pub fn send_commands(&self, commands: &[SyncCommand]) -> Result<Vec<CommandResult>, SyncError> {
        let batch = encode_batch(commands)?;
        let response: SyncResponse = self
            .send_once(self.sync_request().form(&[("commands", batch)]))
            .map_err(|failure| match failure.error {
                TodoistError::InvalidInput => SyncError::InvalidBatch,
                TodoistError::Http(400) | TodoistError::Unauthorized | TodoistError::Forbidden => {
                    SyncError::Rejected(failure.error)
                }
                _ => SyncError::OutcomeUnknown(failure.error),
            })?;
        response.outcomes(commands)
    }
}

impl SyncCommand {
    fn uuid(&self) -> &str {
        match self {
            Self::Add { uuid, .. } | Self::Update { uuid, .. } => uuid,
        }
    }

    fn temp_id(&self) -> Option<&str> {
        match self {
            Self::Add { temp_id, .. } => Some(temp_id),
            Self::Update { .. } => None,
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireCommand<'a> {
    ItemAdd {
        uuid: &'a str,
        temp_id: &'a str,
        args: AddArgs<'a>,
    },
    ItemUpdate {
        uuid: &'a str,
        args: UpdateArgs<'a>,
    },
}

#[derive(Serialize)]
struct AddArgs<'a> {
    project_id: &'a str,
    content: &'a str,
    auto_parse_labels: bool,
    #[serde(flatten)]
    details: &'a TaskDetails,
}

#[derive(Serialize)]
struct UpdateArgs<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<&'a str>,
    #[serde(flatten)]
    details: &'a TaskDetails,
}

pub(crate) fn encode_batch(commands: &[SyncCommand]) -> Result<String, SyncError> {
    if commands.is_empty() || commands.len() > MAX_COMMANDS {
        return Err(SyncError::InvalidBatch);
    }
    let mut ids = HashSet::new();
    let mut wire = Vec::with_capacity(commands.len());
    for command in commands {
        let uuid = command.uuid();
        if !valid_uuid(uuid) || !ids.insert(uuid) {
            return Err(SyncError::InvalidBatch);
        }
        let (content, details, command) = match command {
            SyncCommand::Add {
                temp_id,
                project_id,
                content,
                details,
                ..
            } => {
                check_id(project_id).map_err(|_| SyncError::InvalidBatch)?;
                if !valid_uuid(temp_id) || !ids.insert(temp_id) {
                    return Err(SyncError::InvalidBatch);
                }
                let args = AddArgs {
                    project_id,
                    content,
                    auto_parse_labels: false,
                    details,
                };
                (
                    Some(content.as_str()),
                    details,
                    WireCommand::ItemAdd {
                        uuid,
                        temp_id,
                        args,
                    },
                )
            }
            SyncCommand::Update {
                task_id,
                content,
                details,
                ..
            } => {
                check_id(task_id).map_err(|_| SyncError::InvalidBatch)?;
                let content = content.as_deref();
                if content.is_none()
                    && details.description.is_none()
                    && details.labels.is_none()
                    && details.priority.is_none()
                    && is_unchanged(&details.due)
                {
                    return Err(SyncError::InvalidBatch);
                }
                let args = UpdateArgs {
                    id: task_id,
                    content,
                    details,
                };
                (content, details, WireCommand::ItemUpdate { uuid, args })
            }
        };
        if content.is_some_and(|value| value.trim().is_empty() || value.chars().count() > 500)
            || details
                .description
                .as_ref()
                .is_some_and(|value| value.chars().count() > 16_383)
            || details.labels.as_ref().is_some_and(|labels| {
                labels.len() > 100
                    || labels
                        .iter()
                        .any(|label| label.trim().is_empty() || label.chars().count() > 60)
            })
            || details
                .priority
                .is_some_and(|priority| !(1..=4).contains(&priority))
        {
            return Err(SyncError::InvalidBatch);
        }
        wire.push(command);
    }
    serde_json::to_string(&wire).map_err(|_| SyncError::InvalidBatch)
}

pub(crate) fn valid_uuid(uuid: &str) -> bool {
    uuid.len() == 36
        && uuid.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

#[derive(Deserialize)]
struct SyncResponse {
    sync_status: Option<UniqueObject>,
    temp_id_mapping: Option<UniqueObject>,
}

impl SyncResponse {
    fn outcomes(self, commands: &[SyncCommand]) -> Result<Vec<CommandResult>, SyncError> {
        let statuses = self.sync_status.map(|object| object.0).unwrap_or_default();
        let mappings = self
            .temp_id_mapping
            .map(|object| object.0)
            .unwrap_or_default();
        let uuids: HashSet<_> = commands.iter().map(SyncCommand::uuid).collect();
        let temporary_ids: HashSet<_> = commands.iter().filter_map(SyncCommand::temp_id).collect();
        if statuses.keys().any(|key| !uuids.contains(key.as_str()))
            || mappings
                .keys()
                .any(|key| !temporary_ids.contains(key.as_str()))
        {
            return Err(SyncError::OutcomeUnknown(TodoistError::InvalidResponse));
        }
        let mut mapped_tasks = HashSet::new();
        let duplicate_tasks: HashSet<_> = mappings
            .values()
            .filter_map(Value::as_str)
            .filter(|id| !mapped_tasks.insert(*id))
            .collect();
        Ok(commands
            .iter()
            .map(|command| {
                let uuid = command.uuid().to_owned();
                let status = statuses.get(&uuid);
                let mapping = command.temp_id().and_then(|id| mappings.get(id));
                let outcome = match status {
                    Some(status) if status.as_str() == Some("ok") => {
                        if command.temp_id().is_none() {
                            CommandOutcome::Updated
                        } else if let Some(id) = mapping
                            .and_then(Value::as_str)
                            .filter(|id| valid_id(id) && !duplicate_tasks.contains(id))
                        {
                            CommandOutcome::Created {
                                task_id: id.to_owned(),
                            }
                        } else {
                            CommandOutcome::Unknown
                        }
                    }
                    Some(status) if mapping.is_none() => {
                        match status
                            .get("error_code")
                            .and_then(Value::as_u64)
                            .filter(|code| *code != 0)
                        {
                            Some(error_code) => CommandOutcome::Rejected { error_code },
                            None => CommandOutcome::Unknown,
                        }
                    }
                    _ => CommandOutcome::Unknown,
                };
                CommandResult { uuid, outcome }
            })
            .collect())
    }
}

/// Keep duplicate response keys visible instead of allowing last-value-wins parsing.
struct UniqueObject(HashMap<String, Value>);

impl<'de> Deserialize<'de> for UniqueObject {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct UniqueObjectVisitor;

        impl<'de> Visitor<'de> for UniqueObjectVisitor {
            type Value = UniqueObject;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object with unique keys")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = HashMap::new();
                while let Some((key, value)) = map.next_entry()? {
                    if entries.insert(key, value).is_some() {
                        return Err(de::Error::custom("duplicate key in Todoist Sync response"));
                    }
                }
                Ok(UniqueObject(entries))
            }
        }

        deserializer.deserialize_map(UniqueObjectVisitor)
    }
}
