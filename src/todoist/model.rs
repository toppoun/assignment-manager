use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, Utc};
use serde::{Deserialize, Deserializer, de};

use super::TodoistError;

#[derive(Deserialize)]
pub struct Account {
    pub id: String,
}

/// Visibility derived from the API's access settings, independently of sharing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectVisibility {
    Private,
    Public,
    Team,
    Unknown,
}

#[derive(Debug, Deserialize)]
#[serde(from = "WireProject")]
pub struct Project {
    pub id: String,
    pub is_archived: bool,
    pub is_deleted: bool,
    pub is_frozen: bool,
    pub is_shared: bool,
    pub visibility: ProjectVisibility,
    pub workspace_id: Option<String>,
    pub inbox_project: Option<bool>,
}

impl Project {
    /// Whether the response identifies an active, unshared personal project outside Inbox.
    pub fn is_active_private_project(&self) -> bool {
        !self.is_archived
            && !self.is_deleted
            && !self.is_frozen
            && !self.is_shared
            && self.visibility == ProjectVisibility::Private
            && self.workspace_id.is_none()
            && self.inbox_project == Some(false)
    }
}

#[derive(Deserialize)]
struct WireProject {
    id: String,
    is_archived: bool,
    is_deleted: bool,
    is_frozen: bool,
    is_shared: bool,
    workspace_id: Option<String>,
    inbox_project: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_public_access")]
    public_access: PublicAccess,
    access: Option<WireAccess>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireAccess {
    Object(#[serde(deserialize_with = "deserialize_access_object")] AccessSetting),
    Invalid(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
struct AccessSetting {
    visibility: String,
}

fn deserialize_access_object<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<AccessSetting, D::Error> {
    struct AccessObject;

    impl<'de> de::Visitor<'de> for AccessObject {
        type Value = AccessSetting;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a project access object")
        }

        fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
            AccessSetting::deserialize(de::value::MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_map(AccessObject)
}

#[derive(Default)]
enum PublicAccess {
    #[default]
    Omitted,
    Public,
    NotPublic,
    Invalid,
}

fn deserialize_public_access<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<PublicAccess, D::Error> {
    Ok(
        match serde_json::Value::deserialize(deserializer)?.as_bool() {
            Some(true) => PublicAccess::Public,
            Some(false) => PublicAccess::NotPublic,
            None => PublicAccess::Invalid,
        },
    )
}

impl From<WireProject> for Project {
    fn from(wire: WireProject) -> Self {
        use ProjectVisibility::{Private, Public, Team, Unknown};

        // Personal-project responses can omit public_access or access.
        // Require explicit restrictive evidence from at least one source.
        // public_key is ignored by the wire model and never retained.
        let visibility = wire.access.map(|access| match access {
            WireAccess::Object(access) => match access.visibility.as_str() {
                "restricted" => Private,
                "public" => Public,
                "team" => Team,
                _ => Unknown,
            },
            WireAccess::Invalid(_) => Unknown,
        });
        let visibility = match (visibility, wire.public_access) {
            (_, PublicAccess::Invalid)
            | (Some(Unknown), _)
            | (Some(Private | Team), PublicAccess::Public)
            | (Some(Public), PublicAccess::NotPublic) => Unknown,
            (Some(visibility), _) => visibility,
            (None, PublicAccess::Public) => Public,
            (None, PublicAccess::NotPublic) if wire.workspace_id.is_none() => Private,
            (None, _) => Unknown,
        };
        Self {
            id: wire.id,
            is_archived: wire.is_archived,
            is_deleted: wire.is_deleted,
            is_frozen: wire.is_frozen,
            is_shared: wire.is_shared,
            visibility,
            workspace_id: wire.workspace_id,
            inbox_project: wire.inbox_project,
        }
    }
}

#[derive(Clone, Deserialize, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub user_id: String,
    pub project_id: String,
    pub content: String,
    pub description: String,
    pub labels: Vec<String>,
    pub priority: u8,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub due: Option<TaskDue>,
    pub checked: bool,
    pub is_deleted: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub parent_id: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub section_id: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub completed_at: Option<DateTime<Utc>>,
}

/// A validated HTTP 200 from the individual task endpoint.
#[derive(Clone)]
pub struct TaskDetail {
    pub(crate) account_id: String,
    pub(crate) project_id: String,
    pub(crate) task_id: String,
    /// Empty when the matching task was observed in a different project.
    pub(crate) task: Option<Task>,
}

/// A row from the completion history endpoint. One task may have multiple rows.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CompletedTask {
    pub id: String,
    pub project_id: String,
    pub completed_at: DateTime<Utc>,
    pub checked: bool,
    pub is_deleted: bool,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub parent_id: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub section_id: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub due: Option<TaskDue>,
}

impl CompletedTask {
    pub(super) fn validate(
        &self,
        project_id: &str,
        since: DateTime<Utc>,
        until: DateTime<Utc>,
    ) -> Result<(), TodoistError> {
        if !valid_id(&self.id)
            || !valid_id(&self.project_id)
            || self.parent_id.as_deref().is_some_and(|id| !valid_id(id))
            || self.section_id.as_deref().is_some_and(|id| !valid_id(id))
            || !(since..until).contains(&self.completed_at)
        {
            return Err(TodoistError::InvalidResponse);
        }
        if self.project_id != project_id {
            return Err(TodoistError::UnexpectedResource);
        }
        Ok(())
    }
}

/// All pages for a specific project and completion interval, in response order.
/// Pagination completion does not establish snapshot isolation or retention.
#[derive(Debug, PartialEq, Eq)]
pub struct CompletedTaskHistory {
    project_id: String,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    records: Vec<CompletedTask>,
}

impl CompletedTaskHistory {
    pub(super) fn new(
        project_id: &str,
        since: DateTime<Utc>,
        until: DateTime<Utc>,
        records: Vec<CompletedTask>,
    ) -> Self {
        Self {
            project_id: project_id.to_owned(),
            since,
            until,
            records,
        }
    }

    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    pub fn interval(&self) -> std::ops::Range<DateTime<Utc>> {
        self.since..self.until
    }

    pub fn records(&self) -> &[CompletedTask] {
        &self.records
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DueDate {
    DateOnly(NaiveDate),
    Fixed(DateTime<FixedOffset>),
    Floating(NaiveDateTime),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskDue {
    pub date: DueDate,
    pub timezone: Option<String>,
    pub is_recurring: bool,
}

impl<'de> Deserialize<'de> for TaskDue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct WireDue {
            date: String,
            timezone: Option<String>,
            is_recurring: bool,
        }
        let wire = WireDue::deserialize(deserializer)?;
        let unsupported = || de::Error::custom("invalid or unsupported Todoist due date");
        let date = if let Ok(instant) = DateTime::parse_from_rfc3339(&wire.date) {
            DueDate::Fixed(instant)
        } else if wire.timezone.is_some() {
            return Err(unsupported());
        } else if let Ok(date) = wire.date.parse::<NaiveDate>() {
            DueDate::DateOnly(date)
        } else {
            DueDate::Floating(
                wire.date
                    .parse::<NaiveDateTime>()
                    .map_err(|_| unsupported())?,
            )
        };
        Ok(Self {
            date,
            timezone: wire.timezone,
            is_recurring: wire.is_recurring,
        })
    }
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with("tmp-")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}
