use std::path::{Path, PathBuf};

use assignment_manager::{
    notion::{
        AssignmentReadProperties, NotionCompletionTarget, NotionTarget, normalize_data_source_id,
    },
    todoist_sync::{
        ChangeLimits, MappingSettings, SyncTarget,
        completion::CompletionLimits,
        integrated::{
            IntegratedLimits, ProcessingBudget,
            execution::{FullObservationSettings, ReviewPolicy, WriteDirections},
        },
    },
};
use serde::Deserialize;

use crate::cli::config::{ConfigError, read_bytes};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileSettings {
    notion: NotionTarget,
    assignment_read_properties: AssignmentReadProperties,
    todoist_account_id: String,
    todoist_project_id: String,
    state_directory: PathBuf,
    limits: ChangeLimits,
    #[serde(default)]
    notion_reader_bot_id: Option<String>,
    #[serde(default)]
    notion_completion_writer: Option<WriterSettings>,
    #[serde(default)]
    completion_limits: CompletionLimits,
    #[serde(default)]
    directions: WriteDirections,
    #[serde(default)]
    mapping: MappingSettings,
    #[serde(default)]
    management: Management,
    /// Not part of the approval context: the full observation never writes.
    #[serde(default)]
    full_observation: FullObservationSettings,
    /// Part of the write approval context and of the plan hash.
    #[serde(default)]
    budget: ProcessingBudget,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriterSettings {
    bot_id: String,
    parent_database_id: String,
    complete_option_id: String,
}

// Enumerating the supported policies lets config declare them explicitly and
// reject unknown alternatives. Their versioned semantics are hashed by apply.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Management {
    #[serde(default, rename = "title")]
    _title: Title,
    #[serde(default, rename = "labels")]
    _labels: Labels,
    #[serde(default, rename = "description")]
    _description: Description,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum Title {
    #[default]
    SingleCoursePrefix,
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum Labels {
    #[default]
    PreserveManual,
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum Description {
    #[default]
    NotionLinkOnly,
}

pub(super) struct Settings {
    pub notion: NotionTarget,
    pub properties: AssignmentReadProperties,
    pub target: SyncTarget,
    pub directory: PathBuf,
    pub limits: ChangeLimits,
    pub mapping: MappingSettings,
    pub reader_bot_id: Option<String>,
    pub completion_writer: Option<NotionCompletionTarget>,
    pub completion_limits: CompletionLimits,
    pub directions: WriteDirections,
    pub full_observation: FullObservationSettings,
    pub budget: ProcessingBudget,
}

impl Settings {
    pub fn read(path: &Path) -> Result<Self, ConfigError> {
        Self::parse(path, &read_bytes(path)?)
    }

    pub(super) fn parse(path: &Path, bytes: &[u8]) -> Result<Self, ConfigError> {
        let mut raw: FileSettings =
            serde_json::from_slice(bytes).map_err(|_| ConfigError::Invalid)?;
        if raw.notion.course_rules.is_some()
            || !raw.full_observation.is_valid()
            || !raw.budget.is_valid(IntegratedLimits {
                metadata: raw.limits,
                completion: raw.completion_limits,
            })
            || raw.state_directory.as_os_str().is_empty()
            || !valid_id(&raw.todoist_account_id)
            || !valid_id(&raw.todoist_project_id)
            || raw
                .mapping
                .priority_by_option_id
                .iter()
                .any(|(id, p)| id.trim().is_empty() || !(1..=4).contains(p))
            || raw
                .mapping
                .empty_priority
                .is_some_and(|p| !(1..=4).contains(&p))
        {
            return Err(ConfigError::Invalid);
        }
        let _ = raw.management;
        let assignments = raw
            .notion
            .validated_id()
            .map_err(|_| ConfigError::Invalid)?;
        raw.notion
            .assignments_data_source_id
            .clone_from(&assignments);
        raw.notion.courses_data_source_id =
            normalize_data_source_id(&raw.notion.courses_data_source_id)
                .ok_or(ConfigError::Invalid)?;
        let props = &raw.notion.properties;
        let read = &raw.assignment_read_properties;
        let mut ids = std::collections::BTreeSet::new();
        for id in [
            &props.title,
            &props.deadline,
            &props.course,
            &props.submission_url,
            &props.sync_key,
            &props.source,
            &read.status,
            &read.priority,
            &read.notes,
        ] {
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_graphic()) || !ids.insert(id) {
                return Err(ConfigError::Invalid);
            }
        }
        ids.clear();
        if read
            .completed_status_ids
            .iter()
            .chain(&read.incomplete_status_ids)
            .any(|id| {
                id.is_empty()
                    || id.len() > 256
                    || id.chars().any(|ch| ch.is_control() || ch.is_whitespace())
                    || !ids.insert(id)
            })
        {
            return Err(ConfigError::Invalid);
        }
        let reader_bot_id = raw
            .notion_reader_bot_id
            .as_ref()
            .map(|id| normalize_data_source_id(id).ok_or(ConfigError::Invalid))
            .transpose()?;
        let completion_writer = raw
            .notion_completion_writer
            .map(|writer| {
                let writer = NotionCompletionTarget {
                    data_source_id: assignments.clone(),
                    parent_database_id: writer.parent_database_id,
                    writer_bot_id: writer.bot_id,
                    status_property_id: read.status.clone(),
                    complete_option_id: writer.complete_option_id,
                }
                .normalized()
                .map_err(|_| ConfigError::Invalid)?;
                if reader_bot_id
                    .as_ref()
                    .is_none_or(|id| id == &writer.writer_bot_id)
                    || !read
                        .completed_status_ids
                        .contains(&writer.complete_option_id)
                {
                    return Err(ConfigError::Invalid);
                }
                Ok(writer)
            })
            .transpose()?;
        if ((raw.directions.to_todoist || raw.directions.to_notion)
            && (reader_bot_id.is_none()
                || read.completed_status_ids.is_empty()
                || read.incomplete_status_ids.is_empty()))
            || (raw.directions.to_todoist && raw.completion_limits.to_todoist == 0)
            || (raw.directions.to_notion
                && (raw.completion_limits.to_notion == 0 || completion_writer.is_none()))
        {
            return Err(ConfigError::Invalid);
        }
        let path = std::path::absolute(path).map_err(|_| ConfigError::Invalid)?;
        let directory = path
            .parent()
            .ok_or(ConfigError::Invalid)?
            .join(raw.state_directory);
        assignment_manager::notion::state::check_path(&directory)
            .map_err(|_| ConfigError::Invalid)?;
        Ok(Self {
            notion: raw.notion,
            properties: raw.assignment_read_properties,
            target: SyncTarget {
                notion_data_source_id: assignments,
                todoist_account_id: raw.todoist_account_id,
                todoist_project_id: raw.todoist_project_id,
            },
            directory,
            limits: raw.limits,
            mapping: raw.mapping,
            reader_bot_id,
            completion_writer,
            completion_limits: raw.completion_limits,
            directions: raw.directions,
            full_observation: raw.full_observation,
            budget: raw.budget,
        })
    }

    pub fn review_policy(&self) -> Option<ReviewPolicy<'_>> {
        Some(ReviewPolicy {
            reader_bot_id: self.reader_bot_id.as_deref()?,
            notion_completion_target: self.completion_writer.as_ref(),
            directions: self.directions,
        })
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with("tmp-")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
