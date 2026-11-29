//! A read-only view of the assignments and their related courses.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::domain::Deadline;

use super::{
    NotionClient, NotionError, NotionTarget, SyncKey,
    wire::{
        checked_page_id, data_source_parent, display_text, page_property, page_relations,
        page_sync_key, property_id, read_deadline_with_offset, relation_targets, schema_property,
        uuid,
    },
};

/// Notion property IDs and explicit completion mappings for an assignment source.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AssignmentReadProperties {
    pub status: String,
    pub priority: String,
    pub notes: String,
    /// Both lists must be disjoint and every ID must exist in the status schema.
    pub completed_status_ids: Vec<String>,
    /// Schema options omitted from both lists remain unclassified.
    pub incomplete_status_ids: Vec<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct NotionReadOption {
    pub id: String,
    pub name: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct NotionCourseReference {
    pub page_id: String,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotionAssignmentDiagnostic {
    EmptyTitle,
    CompletionUnknown,
    UnresolvedCourse { page_id: String },
}

#[derive(Clone, PartialEq, Eq)]
pub struct NotionAssignmentPage {
    pub page_id: String,
    pub title: String,
    pub deadline: Option<Deadline>,
    /// The numeric offset in the source date-time. Date-only and unset dates have no offset.
    pub deadline_offset: Option<FixedOffset>,
    pub status: Option<NotionReadOption>,
    pub completed: Option<bool>,
    pub priority: Option<NotionReadOption>,
    pub courses: Vec<NotionCourseReference>,
    pub notes: String,
    pub submission_url: Option<String>,
    pub page_url: String,
    pub source: Option<NotionReadOption>,
    pub sync_key: Option<SyncKey>,
    pub last_edited_time: DateTime<Utc>,
    pub diagnostics: Vec<NotionAssignmentDiagnostic>,
}

/// All validated active pages returned by the configured assignment query.
///
/// The API queries are not atomic with respect to outside edits. Absence alone
/// cannot establish that a page was deleted, archived, moved, or completed.
pub struct NotionAssignmentSnapshot {
    pub assignments_data_source_id: String,
    pub courses_data_source_id: String,
    /// Sorted by normalized page ID.
    pub assignments: Vec<NotionAssignmentPage>,
}

#[derive(Clone)]
pub(crate) struct AssignmentCompletion {
    pub(crate) database_id: String,
    pub(crate) page_id: String,
    pub(crate) status: Option<(String, bool)>,
}

impl NotionClient {
    /// Read the configured status for one owned page, checking its current parent
    /// and status schema. No unrelated assignment properties are needed.
    pub(crate) fn read_assignment_completion(
        &self,
        data_source_id: &str,
        page_id: &str,
        properties: &AssignmentReadProperties,
    ) -> Result<AssignmentCompletion, NotionError> {
        self.read_scoped_assignment_completion(data_source_id, None, page_id, properties)
    }

    pub(super) fn read_scoped_assignment_completion(
        &self,
        data_source_id: &str,
        expected_database: Option<&str>,
        page_id: &str,
        properties: &AssignmentReadProperties,
    ) -> Result<AssignmentCompletion, NotionError> {
        let source_id = uuid(data_source_id).ok_or(NotionError::Configuration)?;
        let page_id = uuid(page_id).ok_or(NotionError::Configuration)?;
        if !property_id(&properties.status) {
            return Err(NotionError::Configuration);
        }
        let completion = completion_classification(properties)?;
        let source = self.get_data_source(&source_id)?;
        let database_id = data_source_parent(&source, &source_id)?;
        if expected_database.is_some_and(|expected| database_id != expected) {
            return Err(NotionError::IncompleteSnapshot);
        }
        let options = option_ids(source_properties(&source)?, &properties.status, "status")?;
        if completion.keys().any(|id| !options.contains(id)) {
            return Err(NotionError::SchemaMismatch);
        }
        let page = self.retrieve_page(&page_id, &[&properties.status])?;
        if checked_page_id(&page, &source_id, &database_id)? != page_id {
            return Err(NotionError::IncompleteSnapshot);
        }
        let status =
            read_option(&page, &properties.status, "status", &options)?.and_then(|option| {
                completion
                    .get(option.id.as_str())
                    .map(|&done| (option.id, done))
            });
        Ok(AssignmentCompletion {
            database_id,
            page_id,
            status,
        })
    }

    /// Read the full active assignment list using only the configured Notion sources.
    /// An error discards results from earlier pages. A successful empty list
    /// means pagination finished and returned no assignments.
    /// Date ranges and named time zones return `UnsupportedProperty`.
    /// URLs are returned as data and their destinations are never fetched.
    pub fn read_assignment_snapshot(
        &self,
        target: &NotionTarget,
        read_properties: &AssignmentReadProperties,
    ) -> Result<NotionAssignmentSnapshot, NotionError> {
        self.read_assignment_snapshot_with_parent(target, read_properties)
            .map(|(snapshot, _)| snapshot)
    }

    pub(crate) fn read_assignment_snapshot_with_parent(
        &self,
        target: &NotionTarget,
        read_properties: &AssignmentReadProperties,
    ) -> Result<(NotionAssignmentSnapshot, String), NotionError> {
        let (assignments_id, courses_id) = target.assignment_and_course_ids()?;
        let properties = &target.properties;
        let fields = properties.fields().into_iter().chain([
            (read_properties.status.as_str(), "status"),
            (read_properties.priority.as_str(), "select"),
            (read_properties.notes.as_str(), "rich_text"),
        ]);
        let mut seen_ids = HashSet::new();
        for (id, _) in fields.clone() {
            if !property_id(id) || !seen_ids.insert(id) {
                return Err(NotionError::Configuration);
            }
        }
        let completion = completion_classification(read_properties)?;

        let assignments_source = self.get_data_source(&assignments_id)?;
        let courses_source = self.get_data_source(&courses_id)?;
        let assignments_database = data_source_parent(&assignments_source, &assignments_id)?;
        let courses_database = data_source_parent(&courses_source, &courses_id)?;
        let schema = source_properties(&assignments_source)?;
        for (id, kind) in fields.clone() {
            schema_property(schema, id, kind)?;
        }
        schema_property(source_properties(&courses_source)?, "title", "title")?;
        let relation = schema_property(schema, &properties.course, "relation")?;
        if !relation_targets(relation, &courses_id, &courses_database) {
            return Err(NotionError::SchemaMismatch);
        }
        let status_options = option_ids(schema, &read_properties.status, "status")?;
        if completion.keys().any(|id| !status_options.contains(id)) {
            return Err(NotionError::SchemaMismatch);
        }
        let priority_options = option_ids(schema, &read_properties.priority, "select")?;
        let source_options = option_ids(schema, &properties.source, "select")?;

        let projection: Vec<_> = fields.map(|(id, _)| id).collect();
        let rows = self.query_data_source_pages(
            &assignments_id,
            &assignments_database,
            &projection,
            |id, page| {
                let status = read_option(page, &read_properties.status, "status", &status_options)?;
                let completed = status
                    .as_ref()
                    .and_then(|option| completion.get(option.id.as_str()).copied());
                let (deadline, deadline_offset) =
                    read_deadline_with_offset(page_property(page, &properties.deadline, "date")?)?;
                let title = display_text(page_property(page, &properties.title, "title")?)?;
                let mut diagnostics = Vec::new();
                if title.trim().is_empty() {
                    diagnostics.push(NotionAssignmentDiagnostic::EmptyTitle);
                }
                if completed.is_none() {
                    diagnostics.push(NotionAssignmentDiagnostic::CompletionUnknown);
                }
                let mut row = NotionAssignmentPage {
                    page_id: id.to_owned(),
                    title,
                    deadline,
                    deadline_offset,
                    status,
                    completed,
                    priority: read_option(
                        page,
                        &read_properties.priority,
                        "select",
                        &priority_options,
                    )?,
                    courses: Vec::new(),
                    notes: display_text(page_property(page, &read_properties.notes, "rich_text")?)?,
                    submission_url: read_submission_url(page, &properties.submission_url)?,
                    page_url: nonempty_string(&page["url"])?.to_owned(),
                    source: read_option(page, &properties.source, "select", &source_options)?,
                    sync_key: page_sync_key(page, &properties.sync_key)?,
                    last_edited_time: DateTime::parse_from_rfc3339(nonempty_string(
                        &page["last_edited_time"],
                    )?)
                    .map_err(|_| NotionError::InvalidResponse)?
                    .to_utc(),
                    diagnostics,
                };
                let (links, more) = page_relations(page, &properties.course)?;
                row.courses = self
                    .complete_relation(id, &properties.course, links, more)?
                    .into_iter()
                    .map(|page_id| NotionCourseReference {
                        page_id,
                        title: None,
                    })
                    .collect();
                Ok(row)
            },
        )?;
        let mut assignments: Vec<_> = rows.into_values().collect();
        if assignments.iter().any(|row| !row.courses.is_empty()) {
            let courses = self.query_data_source_pages(
                &courses_id,
                &courses_database,
                &["title"],
                |_, page| display_text(page_property(page, "title", "title")?),
            )?;
            for row in &mut assignments {
                for course in &mut row.courses {
                    course.title = courses
                        .get(&course.page_id)
                        .filter(|title| !title.trim().is_empty())
                        .cloned();
                    if course.title.is_none() {
                        row.diagnostics
                            .push(NotionAssignmentDiagnostic::UnresolvedCourse {
                                page_id: course.page_id.clone(),
                            });
                    }
                }
            }
        }
        assignments.sort_unstable_by(|left, right| left.page_id.cmp(&right.page_id));
        Ok((
            NotionAssignmentSnapshot {
                assignments_data_source_id: assignments_id,
                courses_data_source_id: courses_id,
                assignments,
            },
            assignments_database,
        ))
    }
}

fn completion_classification(
    properties: &AssignmentReadProperties,
) -> Result<HashMap<&str, bool>, NotionError> {
    let mut completion = HashMap::new();
    for (ids, completed) in [
        (&properties.completed_status_ids, true),
        (&properties.incomplete_status_ids, false),
    ] {
        for id in ids {
            if id.trim().is_empty() || completion.insert(id.as_str(), completed).is_some() {
                return Err(NotionError::Configuration);
            }
        }
    }
    Ok(completion)
}

fn source_properties(source: &Value) -> Result<&Map<String, Value>, NotionError> {
    source["properties"]
        .as_object()
        .ok_or(NotionError::SchemaMismatch)
}

fn option_ids<'a>(
    schema: &'a Map<String, Value>,
    id: &str,
    kind: &str,
) -> Result<HashSet<&'a str>, NotionError> {
    let options = schema_property(schema, id, kind)?["options"]
        .as_array()
        .ok_or(NotionError::SchemaMismatch)?;
    let mut ids = HashSet::new();
    for option in options {
        let id = nonempty_string(&option["id"]).map_err(|_| NotionError::SchemaMismatch)?;
        nonempty_string(&option["name"]).map_err(|_| NotionError::SchemaMismatch)?;
        if !ids.insert(id) {
            return Err(NotionError::SchemaMismatch);
        }
    }
    Ok(ids)
}

fn read_option(
    page: &Value,
    property_id: &str,
    kind: &str,
    schema_options: &HashSet<&str>,
) -> Result<Option<NotionReadOption>, NotionError> {
    let option = page_property(page, property_id, kind)?;
    if option.is_null() {
        return Ok(None);
    }
    let id = nonempty_string(&option["id"])?;
    if !schema_options.contains(id) {
        return Err(NotionError::InvalidResponse);
    }
    Ok(Some(NotionReadOption {
        id: id.to_owned(),
        name: nonempty_string(&option["name"])?.to_owned(),
    }))
}

fn read_submission_url(page: &Value, property_id: &str) -> Result<Option<String>, NotionError> {
    let value = page_property(page, property_id, "url")?;
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(nonempty_string(value)?.to_owned()))
}

fn nonempty_string(value: &Value) -> Result<&str, NotionError> {
    value
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .ok_or(NotionError::InvalidResponse)
}
