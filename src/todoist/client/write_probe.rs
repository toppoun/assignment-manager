//! Single-send completion diagnostics for freshly created test tasks.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::{Value, json};

use crate::todoist::{CommandOutcome, CommandResult, SyncCommand, SyncError};

use super::*;

const TEST_PROJECT: &str = "AssignmentManager Test";
const TEST_TASK_PREFIX: &str = "AM3E3-";

/// Scope of the example's interactive write. All descendants must be declared
/// from the UI, including those that were already completed.
pub struct CompletionWriteProbe<'a> {
    account: &'a str,
    project: &'a str,
    target: &'a str,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    open: BTreeSet<&'a str>,
    completed: BTreeSet<&'a str>,
    descendants: BTreeSet<&'a str>,
}

impl<'a> CompletionWriteProbe<'a> {
    pub fn new(
        account: &'a str,
        project: &'a str,
        target: &'a str,
        history: std::ops::Range<DateTime<Utc>>,
        open: &[&'a str],
        completed: &[&'a str],
    ) -> Result<Self, TodoistError> {
        for id in [account, project, target]
            .into_iter()
            .chain(open.iter().chain(completed).copied())
        {
            check_id(id)?;
        }
        let descendants: BTreeSet<_> = open.iter().chain(completed).copied().collect();
        if !valid_completion_window(history.start, history.end)
            || descendants.len() != open.len() + completed.len()
            || descendants.contains(target)
        {
            return Err(TodoistError::InvalidInput);
        }
        Ok(Self {
            account,
            project,
            target,
            since: history.start,
            until: history.end,
            open: open.iter().copied().collect(),
            completed: completed.iter().copied().collect(),
            descendants,
        })
    }

    /// Use a dedicated client so the request delta belongs only to this run.
    /// The approval callback receives the same sanitized scope recorded in the report.
    pub fn run(&self, client: &TodoistClient, approve: impl FnOnce(&Value) -> bool) -> Value {
        let started = Instant::now();
        let count = client.requests.load(Ordering::Relaxed);
        let mut report = json!({
            "account_id": self.account,
            "project_id": self.project,
            "task_id": self.target,
            "since": self.since,
            "until": self.until,
            "declared_open_descendants": self.open,
            "declared_completed_descendants": self.completed,
            "command_uuid": null,
            "api_response": {"status": "not_sent"},
        });
        let status = self.execute(client, approve, &mut report);
        report["status"] = json!(status);
        report["api_requests"] = json!(client.requests.load(Ordering::Relaxed) - count);
        report["elapsed_ms"] = json!(started.elapsed().as_millis());
        report
    }

    fn execute(
        &self,
        client: &TodoistClient,
        approve: impl FnOnce(&Value) -> bool,
        report: &mut Value,
    ) -> &'static str {
        let before = self.capture(client, false);
        report["before"] = self.describe(&before);
        if let Err(problem) = self.check_before(&before) {
            report["reason"] = json!(problem);
            return "blocked";
        }
        let Some(uuid) = command_uuid() else {
            report["reason"] = json!("entropy_unavailable");
            return "blocked";
        };
        report["command_uuid"] = json!(uuid);
        if !approve(report) {
            return "cancelled";
        }

        let recheck = self.capture(client, false);
        if let Err(problem) = self.check_before(&recheck) {
            report["recheck"] = self.describe(&recheck);
            report["reason"] = json!(problem);
            return "blocked";
        }
        if before != recheck {
            report["recheck"] = self.describe(&recheck);
            report["reason"] = json!("changed_after_approval");
            return "blocked";
        }
        if !self.history_covers_now() {
            report["reason"] = json!("history_window_not_current");
            return "blocked";
        }

        let command = SyncCommand::Complete {
            uuid: uuid.clone(),
            task_id: self.target.into(),
        };
        let attempt = client.send_commands(&[command]);
        let (send_status, response) = command_response(attempt, &uuid);
        report["api_response"] = response;

        // Read back once even when the outcome is unknown. No result can trigger a resend.
        let after = self.capture(client, true);
        report["after"] = self.describe(&after);
        let readback = self.compare_after(&before, &after, send_status);
        report["readback"] = json!(readback);
        match send_status {
            "ok" if !readback.complete => "readback_failed",
            "ok" if readback.unexpected_change == Some(true) => "unexpected_change",
            "ok" => "confirmed",
            status => status,
        }
    }

    fn history_covers_now(&self) -> bool {
        (self.since..self.until).contains(&Utc::now())
    }

    fn ids(&self) -> impl Iterator<Item = &'a str> + '_ {
        std::iter::once(self.target).chain(self.descendants.iter().copied())
    }

    fn capture(&self, client: &TodoistClient, readback: bool) -> Snapshot {
        let mut snapshot = Snapshot::default();
        if !self.history_covers_now() {
            snapshot
                .issues
                .push(Issue::new("history_window_not_current", None, None));
            return snapshot;
        }
        if let Err(issue) = self.verify_scope(client) {
            snapshot.issues.push(issue);
            return snapshot;
        }

        match client.active_tasks(self.project) {
            Ok(rows) => {
                snapshot.active = Some(rows.into_iter().map(|row| (row.id.clone(), row)).collect())
            }
            Err(error) => snapshot
                .issues
                .push(Issue::new("active_list", None, Some(error))),
        }
        match client.completed_tasks(self.project, self.since, self.until) {
            Ok(history) => {
                let mut by_id: BTreeMap<String, Vec<CompletedTask>> = BTreeMap::new();
                for row in history.records() {
                    by_id.entry(row.id.clone()).or_default().push(row.clone());
                }
                for rows in by_id.values_mut() {
                    rows.sort_by_key(|row| row.completed_at);
                }
                snapshot.history = Some(by_id);
            }
            Err(error) => snapshot
                .issues
                .push(Issue::new("completed_history", None, Some(error))),
        }

        // Before sending, listings must establish project membership before
        // any individual GET. Readback uses the IDs verified before the send
        // and keeps individual evidence even if a listing now fails.
        if !readback && !snapshot.issues.is_empty() {
            return snapshot;
        }
        for id in self.ids() {
            if !readback
                && !snapshot
                    .active
                    .as_ref()
                    .is_some_and(|active| active.contains_key(id))
                && snapshot.history_rows(id).iter().all(|row| row.is_deleted)
            {
                snapshot
                    .issues
                    .push(Issue::new("task_absent_from_project", Some(id), None));
                continue;
            }
            match client.task_detail(self.project, id) {
                Ok(detail) => match detail.task {
                    Some(task) if detail.account_id == self.account => {
                        snapshot.details.insert(id.into(), task);
                    }
                    _ => snapshot
                        .issues
                        .push(Issue::new("task_scope_mismatch", Some(id), None)),
                },
                Err(error) => {
                    snapshot
                        .issues
                        .push(Issue::new("task_detail", Some(id), Some(error)))
                }
            }
        }

        let sections: BTreeSet<_> = snapshot
            .details
            .values()
            .filter_map(|task| task.section_id.as_deref())
            .collect();
        for id in sections {
            match self.read_section(client, id) {
                Ok(section) => {
                    snapshot.sections.insert(id.into(), section);
                }
                Err(error) => snapshot
                    .issues
                    .push(Issue::new("section", Some(id), Some(error))),
            }
        }
        snapshot
    }

    fn verify_scope(&self, client: &TodoistClient) -> Result<(), Issue> {
        let account = client
            .account()
            .map_err(|error| Issue::new("account", None, Some(error)))?;
        if account.id != self.account {
            return Err(Issue::new("account_mismatch", None, None));
        }
        #[derive(Deserialize)]
        struct TestProject {
            name: String,
            #[serde(flatten)]
            project: Project,
        }
        let response: TestProject = client
            .read(Instant::now() + READ_BUDGET, || {
                client.request(Method::GET, &["projects", self.project], &[])
            })
            .map_err(|error| Issue::new("project", None, Some(error)))?;
        if response.project.id != self.project {
            return Err(Issue::new("project_mismatch", None, None));
        }
        if response.name != TEST_PROJECT || !response.project.is_active_private_project() {
            return Err(Issue::new("ineligible_test_project", None, None));
        }
        Ok(())
    }

    fn read_section(&self, client: &TodoistClient, id: &str) -> Result<Section, TodoistError> {
        let section: Section = client.read(Instant::now() + READ_BUDGET, || {
            client.request(Method::GET, &["sections", id], &[])
        })?;
        if section.id != id
            || section.project_id != self.project
            || section.user_id != self.account
            || section.is_archived
            || section.is_deleted
        {
            return Err(TodoistError::UnexpectedResource);
        }
        Ok(section)
    }

    fn check_before(&self, snapshot: &Snapshot) -> Result<(), &'static str> {
        if !snapshot.issues.is_empty() {
            return Err("scope_or_read_failed");
        }
        let active = snapshot.active.as_ref().ok_or("incomplete_active_list")?;
        let hierarchy = snapshot.hierarchy(self.target)?;
        if hierarchy
            .iter()
            .any(|id| active.contains_key(*id) && !self.open.contains(*id))
        {
            return Err("unapproved_open_descendants");
        }
        if hierarchy != self.descendants {
            return Err("descendants_mismatch");
        }
        for id in self.ids() {
            let task = snapshot.details.get(id).ok_or("missing_task")?;
            if !is_test_task(task) {
                return Err("ineligible_test_task");
            }
            if id == self.target && task.parent_id.is_some() {
                return Err("target_has_parent");
            }
            if !snapshot.state_matches(id, self.completed.contains(id)) {
                return Err("task_state_or_history_mismatch");
            }
        }
        Ok(())
    }

    fn describe(&self, snapshot: &Snapshot) -> Value {
        let rows: Vec<_> = self.ids().map(|id| {
            let task = snapshot.details.get(id);
            json!({
                "id": id,
                "individual": task.map(|task| json!({
                    "parent_id": task.parent_id,
                    "section_id": task.section_id,
                    "is_recurring": is_recurring(task),
                    "checked": task.checked,
                    "is_deleted": task.is_deleted,
                    "completed_at": task.completed_at,
                    "updated_at": task.updated_at,
                })),
                "in_active_list": snapshot.active.as_ref().map(|active| active.contains_key(id)),
                "history_matches": snapshot.history.as_ref().map(|_| snapshot.history_rows(id).len()),
            })
        }).collect();
        json!({
            "tasks": rows,
            "observed_descendants": snapshot.hierarchy(self.target).ok().map(|ids| {
                ids.into_iter().map(|id| json!({
                    "id": id,
                    "in_active_list": snapshot.active.as_ref().is_some_and(|active| active.contains_key(id)),
                })).collect::<Vec<_>>()
            }),
            "verified_sections": snapshot.sections.keys().collect::<Vec<_>>(),
            "issues": snapshot.issues
        })
    }

    fn compare_after(&self, before: &Snapshot, after: &Snapshot, send_status: &str) -> Readback {
        let complete = after.issues.is_empty()
            && after.active.is_some()
            && after.history.is_some()
            && after.details.len() == before.details.len();
        let completed_descendant_times_preserved = self
            .completed
            .iter()
            .map(|&id| {
                (
                    id.to_owned(),
                    after.details.get(id).map(|row| {
                        let old = &before.details[id];
                        old.completed_at == row.completed_at && old.updated_at == row.updated_at
                    }),
                )
            })
            .collect();
        let other_project_rows_changed = before.other_rows_changed(after);
        let unexpected_change = complete.then(|| {
            let hierarchy_changed =
                !matches!(after.hierarchy(self.target), Ok(ids) if ids == self.descendants);
            if hierarchy_changed
                || other_project_rows_changed == Some(true)
                || before.sections != after.sections
            {
                return true;
            }
            let target_checked = after.details[self.target].checked;
            self.ids().any(|id| {
                let old = &before.details[id];
                let new = &after.details[id];
                if self.completed.contains(id) || send_status == "rejected" {
                    return old != new
                        || before.history_rows(id) != after.history_rows(id)
                        || !after.state_matches(id, old.checked);
                }
                // When the response was lost either the original state or
                // the approved completion can be fully and consistently observed.
                if send_status != "ok"
                    && !target_checked
                    && old == new
                    && after.state_matches(id, false)
                {
                    return false;
                }
                (send_status != "ok" && !target_checked)
                    || !after.state_matches(id, true)
                    || !same_task_fields(old, new)
            })
        });
        Readback {
            complete,
            unexpected_change,
            other_project_rows_changed,
            completed_descendant_times_preserved,
        }
    }
}

#[derive(Default, PartialEq, Eq)]
struct Snapshot {
    details: BTreeMap<String, Task>,
    active: Option<BTreeMap<String, Task>>,
    history: Option<BTreeMap<String, Vec<CompletedTask>>>,
    sections: BTreeMap<String, Section>,
    issues: Vec<Issue>,
}

impl Snapshot {
    fn history_rows(&self, id: &str) -> &[CompletedTask] {
        self.history
            .as_ref()
            .and_then(|history| history.get(id))
            .map_or(&[], Vec::as_slice)
    }

    fn state_matches(&self, id: &str, done: bool) -> bool {
        let (Some(task), Some(active), Some(_)) =
            (self.details.get(id), &self.active, &self.history)
        else {
            return false;
        };
        if task.is_deleted || task.checked != done {
            return false;
        }
        match (
            done,
            task.completed_at,
            active.get(id),
            self.history_rows(id),
        ) {
            (false, None, Some(listed), []) => listed == task,
            (true, Some(at), None, [record]) => {
                !record.is_deleted
                    && record.completed_at == at
                    && record.parent_id == task.parent_id
                    && record.section_id == task.section_id
                    && record.due == task.due
            }
            _ => false,
        }
    }

    fn hierarchy(&self, target: &str) -> Result<BTreeSet<&str>, &'static str> {
        let active = self.active.as_ref().ok_or("incomplete_active_list")?;
        let history = self
            .history
            .as_ref()
            .ok_or("incomplete_completed_history")?;
        let mut parents: BTreeMap<&str, BTreeSet<Option<&str>>> = BTreeMap::new();
        for row in active.values() {
            parents
                .entry(&row.id)
                .or_default()
                .insert(row.parent_id.as_deref());
        }
        for row in history.values().flatten().filter(|row| !row.is_deleted) {
            parents
                .entry(&row.id)
                .or_default()
                .insert(row.parent_id.as_deref());
        }
        let mut children: BTreeMap<Option<&str>, Vec<&str>> = BTreeMap::new();
        for (&id, parent_ids) in &parents {
            for &parent in parent_ids {
                children.entry(parent).or_default().push(id);
            }
        }

        // An active row with an unresolved chain could hide behind an omitted
        // completed ancestor. Require every active row to reach a known root.
        let mut rooted = BTreeSet::new();
        let mut pending = children.get(&None).cloned().unwrap_or_default();
        while let Some(id) = pending.pop() {
            if parents[id].len() == 1 && rooted.insert(id) {
                pending.extend(children.get(&Some(id)).into_iter().flatten().copied());
            }
        }
        if active.keys().any(|id| !rooted.contains(id.as_str())) || !rooted.contains(target) {
            return Err("inconsistent_hierarchy");
        }

        let mut descendants = BTreeSet::new();
        let mut pending = children.get(&Some(target)).cloned().unwrap_or_default();
        while let Some(id) = pending.pop() {
            if parents[id].len() != 1 || !descendants.insert(id) {
                return Err("inconsistent_hierarchy");
            }
            pending.extend(children.get(&Some(id)).into_iter().flatten().copied());
        }
        Ok(descendants)
    }

    fn other_rows_changed(&self, after: &Self) -> Option<bool> {
        let ids = &self.details;
        let same_active = self
            .active
            .as_ref()?
            .iter()
            .filter(|(id, _)| !ids.contains_key(*id))
            .eq(after
                .active
                .as_ref()?
                .iter()
                .filter(|(id, _)| !ids.contains_key(*id)));
        let same_history = self
            .history
            .as_ref()?
            .iter()
            .filter(|(id, _)| !ids.contains_key(*id))
            .eq(after
                .history
                .as_ref()?
                .iter()
                .filter(|(id, _)| !ids.contains_key(*id)));
        Some(!same_active || !same_history)
    }
}

fn is_recurring(task: &Task) -> bool {
    task.due.as_ref().is_some_and(|due| due.is_recurring)
}

fn is_test_task(task: &Task) -> bool {
    task.content.starts_with(TEST_TASK_PREFIX)
        && !task.description.contains("[Notionで開く](")
        && !task.is_deleted
        && !is_recurring(task)
}

fn same_task_fields(before: &Task, after: &Task) -> bool {
    before.parent_id == after.parent_id
        && before.section_id == after.section_id
        && before.content == after.content
        && before.description == after.description
        && before.labels == after.labels
        && before.priority == after.priority
        && before.due == after.due
}

#[derive(Deserialize, PartialEq, Eq)]
struct Section {
    id: String,
    user_id: String,
    project_id: String,
    updated_at: Option<DateTime<Utc>>,
    is_archived: bool,
    is_deleted: bool,
}

#[derive(Serialize, PartialEq, Eq)]
struct Issue {
    check: &'static str,
    id: Option<String>,
    error: Option<TodoistError>,
}

impl Issue {
    fn new(check: &'static str, id: Option<&str>, error: Option<TodoistError>) -> Self {
        Self {
            check,
            id: id.map(str::to_owned),
            error,
        }
    }
}

#[derive(Serialize)]
struct Readback {
    complete: bool,
    unexpected_change: Option<bool>,
    other_project_rows_changed: Option<bool>,
    completed_descendant_times_preserved: BTreeMap<String, Option<bool>>,
}

fn command_uuid() -> Option<String> {
    let mut bytes = [0; 16];
    aws_lc_rs::rand::fill(&mut bytes).ok()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = format!("{:032x}", u128::from_be_bytes(bytes));
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

fn command_response(
    result: Result<Vec<CommandResult>, SyncError>,
    uuid: &str,
) -> (&'static str, Value) {
    match result {
        Ok(results) => match results.as_slice() {
            [CommandResult { uuid: id, outcome }] if id == uuid => match outcome {
                CommandOutcome::Completed => ("ok", json!({"status": "ok"})),
                CommandOutcome::Rejected { error_code } => (
                    "rejected",
                    json!({"status": "rejected", "command_error_code": error_code}),
                ),
                _ => ("outcome_unknown", json!({"status": "outcome_unknown"})),
            },
            _ => ("outcome_unknown", json!({"status": "outcome_unknown"})),
        },
        Err(SyncError::Rejected(error)) => {
            ("rejected", json!({"status": "rejected", "error": error}))
        }
        Err(SyncError::OutcomeUnknown(error)) => (
            "outcome_unknown",
            json!({"status": "outcome_unknown", "error": error}),
        ),
        Err(SyncError::InvalidBatch) => (
            "blocked",
            json!({"status": "not_sent", "error": "invalid_batch"}),
        ),
    }
}
