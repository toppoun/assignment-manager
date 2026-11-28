use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, Utc};
use serde::{Deserialize, Deserializer, de};

#[derive(Deserialize)]
pub struct Account {
    pub id: String,
}

#[derive(Deserialize)]
pub struct Project {
    pub id: String,
    pub is_archived: bool,
    pub is_deleted: bool,
    pub is_frozen: bool,
    pub is_shared: bool,
    #[serde(rename = "public_key", deserialize_with = "has_public_link")]
    pub has_public_link: bool,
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
            && !self.has_public_link
            && self.workspace_id.is_none()
            && self.inbox_project == Some(false)
    }
}

fn has_public_link<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    String::deserialize(deserializer).map(|key| !key.is_empty())
}

#[derive(Clone, Deserialize)]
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
