//! Read-only observations for the standalone completion diagnostic example.

use chrono::TimeDelta;
use serde_json::{Value, json};

use super::*;

/// One approved test project, one task ID, and an explicit UTC history window.
/// The snapshot is diagnostic evidence only.
pub struct CompletionProbe<'a> {
    account_id: &'a str,
    project_id: &'a str,
    task_id: Option<&'a str>,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    page_size: u16,
}

impl<'a> CompletionProbe<'a> {
    pub fn new(
        account_id: &'a str,
        project_id: &'a str,
        task_id: Option<&'a str>,
        since: DateTime<Utc>,
        until: DateTime<Utc>,
        page_size: u16,
    ) -> Result<Self, TodoistError> {
        for id in [account_id, project_id].into_iter().chain(task_id) {
            check_id(id)?;
        }
        // One extra second lets an operator compare the server's boundary with
        // the local calendar-month guard, without opening up unbounded windows.
        if since >= until
            || !(1..=9999).contains(&until.year())
            || !(1..=50).contains(&page_size)
            || !(valid_completion_window(since, until)
                || until
                    .checked_sub_signed(TimeDelta::seconds(1))
                    .is_some_and(|edge| valid_completion_window(since, edge)))
        {
            return Err(TodoistError::InvalidInput);
        }
        Ok(Self {
            account_id,
            project_id,
            task_id,
            since,
            until,
            page_size,
        })
    }

    /// Verify the configured scope first. The user-resource POST sends only
    /// the existing account read. All task requests are GETs.
    pub fn observe(&self, client: &TodoistClient) -> Result<Value, TodoistError> {
        if client.account()?.id != self.account_id {
            return Err(TodoistError::UnexpectedResource);
        }
        let project = client.project(self.project_id)?;
        if !project.is_active_private_project() {
            return Err(TodoistError::UnexpectedResource);
        }
        let started_at = Utc::now();
        let active = self.observe_list(client, ListKind::Active);
        let individual = self
            .task_id
            .map(|task_id| self.observe_task(client, task_id));
        let completed = self.observe_list(client, ListKind::Completed);
        Ok(json!({
            "account_id": self.account_id,
            "project_id": self.project_id,
            "project_visibility": project.visibility,
            "task_id": self.task_id,
            "since": self.since,
            "until": self.until,
            "limit": self.page_size,
            "started_at": started_at,
            "finished_at": Utc::now(),
            "active": active,
            "individual": individual,
            "completed": completed
        }))
    }

    fn observe_task(&self, client: &TodoistClient, task_id: &str) -> Value {
        let read = client.retry_read(
            Instant::now() + READ_BUDGET,
            || client.request(Method::GET, &["tasks", task_id], &[]),
            |request| client.send_body(request),
        );
        let (status, body) = match read {
            Ok(success) => success,
            Err(error) => return error_report(error),
        };
        let Ok(raw) = serde_json::from_slice::<Value>(&body) else {
            return json!({"http_status": status, "result": "invalid_json"});
        };
        if raw["id"].as_str() != Some(task_id) {
            return json!({"http_status": status, "result": "unmatched_task_id", "id_shape": shape(raw.get("id"))});
        }
        if raw["project_id"].as_str() != Some(self.project_id) {
            return json!({"http_status": status, "result": "project_not_confirmed", "project_id_shape": shape(raw.get("project_id"))});
        }
        let accepted = serde_json::from_slice::<Task>(&body)
            .is_ok_and(|task| validate_task(&task, self.project_id).is_ok());
        json!({"http_status": status, "result": "observed", "client_accepts": accepted, "row": project_row(&raw)})
    }

    fn observe_list(&self, client: &TodoistClient, kind: ListKind) -> Value {
        let from = self.since.to_rfc3339_opts(SecondsFormat::AutoSi, true);
        let to = self.until.to_rfc3339_opts(SecondsFormat::AutoSi, true);
        let limit = self.page_size.to_string();
        let deadline = Instant::now() + READ_BUDGET;
        let mut seen_cursors = HashSet::new();
        let mut seen_active_ids = HashSet::new();
        let mut cursor = None::<String>;
        let mut pages = Vec::new();
        let mut matched = 0;
        let mut strict =
            matches!(kind, ListKind::Active) || valid_completion_window(self.since, self.until);
        let mut stop = "page_limit";
        for _ in 0..MAX_LIST_PAGES {
            let read = client.retry_read(
                deadline,
                || {
                    let mut query =
                        vec![("project_id", self.project_id), ("limit", limit.as_str())];
                    if matches!(kind, ListKind::Completed) {
                        query.extend([("since", from.as_str()), ("until", to.as_str())]);
                    }
                    if let Some(cursor) = &cursor {
                        query.push(("cursor", cursor));
                    }
                    client.request(Method::GET, kind.path(), &query)
                },
                |request| client.send_body(request),
            );
            let (status, body) = match read {
                Ok(success) => success,
                Err(error) => {
                    pages.push(error_report(error));
                    stop = "read_failed";
                    break;
                }
            };
            let Ok(raw) = serde_json::from_slice::<Value>(&body) else {
                pages.push(json!({"http_status": status, "result": "invalid_json"}));
                stop = "invalid_json";
                break;
            };
            let key = kind.array_key();
            let items = raw.get(key).and_then(Value::as_array);
            let next = raw.get("next_cursor");
            let foreign_project = items.is_some_and(|rows| {
                rows.iter().any(|row| {
                    row["project_id"]
                        .as_str()
                        .is_some_and(|id| id != self.project_id)
                })
            });
            let page_check = self.check_page(kind, &body, &mut seen_active_ids);
            strict &= page_check.is_ok();
            let rows: Vec<_> = items
                .into_iter()
                .flatten()
                .filter(|row| {
                    self.task_id
                        .is_some_and(|id| row["id"].as_str() == Some(id))
                        && row["project_id"].as_str() == Some(self.project_id)
                })
                .map(project_row)
                .collect();
            matched += rows.len();
            pages.push(json!({
                "http_status": status,
                "array": key,
                "array_shape": shape(raw.get(key)),
                "row_count": items.map(Vec::len),
                "cursor_shape": shape(next),
                "client_page_check": page_check.err(),
                "rows": rows,
            }));
            if foreign_project {
                stop = "unexpected_project";
                break;
            }
            if items.is_none_or(|rows| rows.len() > usize::from(self.page_size)) {
                stop = "invalid_array_or_limit";
                break;
            }
            match next {
                None => {
                    stop = "cursor_omitted";
                    break;
                }
                Some(Value::Null) => {
                    stop = "explicit_null";
                    break;
                }
                Some(Value::String(value)) => {
                    match check_next_cursor(value.clone(), &mut seen_cursors) {
                        Ok(next) => cursor = Some(next),
                        Err(_) => {
                            stop = "invalid_or_repeated_cursor";
                            break;
                        }
                    }
                }
                _ => {
                    stop = "invalid_cursor_type";
                    break;
                }
            }
        }
        json!({
            "pages": pages,
            "stop": stop,
            "matching_rows_in_observed_pages": matched,
            "client_accepts": strict && (stop == "explicit_null"
                || (stop == "cursor_omitted" && matches!(kind, ListKind::Completed))),
        })
    }

    fn check_page(
        &self,
        kind: ListKind,
        body: &[u8],
        seen_active_ids: &mut HashSet<String>,
    ) -> Result<(), &'static str> {
        match kind {
            ListKind::Active => {
                let page = serde_json::from_slice::<ActivePage>(body)
                    .map_err(|_| "active_model_or_envelope")?;
                for task in page.results {
                    validate_task(&task, self.project_id).map_err(|_| "invalid_active_row")?;
                    if !seen_active_ids.insert(task.id) {
                        return Err("duplicate_active_id");
                    }
                }
            }
            ListKind::Completed => {
                let page = serde_json::from_slice::<CompletedPage>(body)
                    .map_err(|_| "completed_model_or_envelope")?;
                for task in page.items {
                    task.validate(self.project_id, self.since, self.until)
                        .map_err(|_| "invalid_completed_row_scope_id_or_time")?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum ListKind {
    Active,
    Completed,
}

impl ListKind {
    fn path(self) -> &'static [&'static str] {
        match self {
            Self::Active => &["tasks"],
            Self::Completed => &["tasks", "completed", "by_completion_date"],
        }
    }

    fn array_key(self) -> &'static str {
        match self {
            Self::Active => "results",
            Self::Completed => "items",
        }
    }
}

fn error_report(error: TodoistError) -> Value {
    let status = match error {
        TodoistError::Unauthorized => Some(401),
        TodoistError::Forbidden => Some(403),
        TodoistError::NotFound => Some(404),
        TodoistError::RateLimited => Some(429),
        TodoistError::Http(status) => Some(status),
        _ => None,
    };
    json!({"http_status": status, "error": format!("{error:?}")})
}

fn shape(value: Option<&Value>) -> &'static str {
    match value {
        None => "omitted",
        Some(Value::Null) => "null",
        Some(Value::String(_)) => "string",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn project_row(raw: &Value) -> Value {
    let date = |key| {
        raw[key].as_str().and_then(|value| {
            DateTime::parse_from_rfc3339(value)
                .ok()
                .map(|instant| instant.to_utc())
        })
    };
    let fields = [
        "checked",
        "is_deleted",
        "completed_at",
        "updated_at",
        "due",
        "parent_id",
        "section_id",
    ]
    .into_iter()
    .map(|key| (key.into(), json!(shape(raw.get(key)))))
    .collect::<serde_json::Map<_, _>>();
    json!({
        "checked": raw["checked"].as_bool(),
        "is_deleted": raw["is_deleted"].as_bool(),
        "completed_at": date("completed_at"),
        "updated_at": date("updated_at"),
        "is_recurring": raw["due"]["is_recurring"].as_bool(),
        "field_shapes": fields,
    })
}
