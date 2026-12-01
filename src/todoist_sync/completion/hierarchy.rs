use std::collections::{BTreeMap, BTreeSet};

use crate::{
    todoist::{Task, TaskDetail, TodoistClient, TodoistError},
    todoist_sync::SyncTarget,
};

use super::{Children, observation::active_agrees};

/// The published nesting limit need not be known to bound ancestor reads.
const MAX_ANCESTOR_READS: usize = 50;

pub(in crate::todoist_sync) struct ActiveHierarchy<'a> {
    target: &'a SyncTarget,
    tasks: BTreeMap<&'a str, &'a Task>,
    valid_rows: bool,
    rooted: bool,
    parents: BTreeSet<&'a str>,
}

impl<'a> ActiveHierarchy<'a> {
    pub(in crate::todoist_sync) fn new(target: &'a SyncTarget, active: &'a [Task]) -> Self {
        let tasks: BTreeMap<_, _> = active.iter().map(|task| (task.id.as_str(), task)).collect();
        let valid_rows = tasks.len() == active.len()
            && active
                .iter()
                .all(|task| in_scope(target, task) && !task.checked && task.completed_at.is_none());
        Self {
            target,
            rooted: valid_rows && valid_hierarchy(&tasks),
            valid_rows,
            tasks,
            parents: active
                .iter()
                .filter_map(|task| task.parent_id.as_deref())
                .collect(),
        }
    }

    pub(in crate::todoist_sync) fn active_task(&self, id: &str) -> Option<&'a Task> {
        self.tasks.get(id).copied()
    }

    pub(in crate::todoist_sync) fn active_children(&self, id: &str) -> Children {
        if self.parents.contains(id) {
            Children::Present
        } else if self.rooted
            && self
                .active_task(id)
                .is_some_and(|task| task.parent_id.is_none())
        {
            Children::NoActiveDescendants
        } else {
            Children::Unknown
        }
    }

    pub(in crate::todoist_sync) fn rooted(&self) -> bool {
        self.rooted
    }

    pub(in crate::todoist_sync) fn contradicts_active(
        &self,
        id: &str,
        detail: Result<&TaskDetail, TodoistError>,
    ) -> bool {
        match (self.active_task(id), detail) {
            (Some(row), Ok(detail)) => !detail.task.as_ref().is_some_and(|task| {
                !task.checked
                    && !task.is_deleted
                    && task.completed_at.is_none()
                    && active_agrees(task, row)
            }),
            (Some(_), Err(TodoistError::NotFound | TodoistError::UnexpectedResource)) => true,
            (None, Ok(detail)) => detail.task.as_ref().is_some_and(|task| {
                !task.checked && !task.is_deleted && task.completed_at.is_none()
            }),
            _ => false,
        }
    }

    pub(in crate::todoist_sync) fn verify_completed(
        &self,
        source: &Task,
        mut read_ancestor: impl FnMut(&str) -> Result<TaskDetail, TodoistError>,
    ) -> Children {
        if !self.valid_rows
            || !in_scope(self.target, source)
            || !source.checked
            || source.completed_at.is_none()
            || self.tasks.contains_key(source.id.as_str())
        {
            return Children::Unknown;
        }
        // Active ancestors are already covered by the full list. Resolve missing
        // ancestors individually so completed subtasks can also be sources.
        let mut seen = BTreeSet::from([source.id.clone()]);
        let mut completed = Vec::new();
        let mut parent = source.parent_id.clone();
        while let Some(id) = parent {
            if !seen.insert(id.clone()) {
                return Children::Unknown;
            }
            if let Some(task) = self.active_task(&id) {
                parent = task.parent_id.clone();
                continue;
            }
            if completed.len() == MAX_ANCESTOR_READS {
                return Children::Unknown;
            }
            let Ok(Some(task)) = read_ancestor(&id).map(|detail| detail.task) else {
                return Children::Unknown;
            };
            if !in_scope(self.target, &task) || !task.checked || task.completed_at.is_none() {
                return Children::Unknown;
            }
            parent = task.parent_id.clone();
            completed.push(task);
        }
        let mut tasks = self.tasks.clone();
        tasks.extend(
            std::iter::once(source)
                .chain(&completed)
                .map(|task| (task.id.as_str(), task)),
        );
        if valid_hierarchy(&tasks) {
            Children::VerifiedCompleteHierarchy
        } else {
            Children::Unknown
        }
    }
}

fn in_scope(target: &SyncTarget, task: &Task) -> bool {
    !task.is_deleted
        && task.user_id == target.todoist_account_id
        && task.project_id == target.todoist_project_id
}

fn valid_hierarchy(tasks: &BTreeMap<&str, &Task>) -> bool {
    let mut by_parent = BTreeMap::<_, Vec<_>>::new();
    let mut pending = Vec::new();
    for (&id, task) in tasks {
        if let Some(parent_id) = task.parent_id.as_deref() {
            let Some(parent) = tasks.get(parent_id) else {
                return false;
            };
            if task.section_id.is_some()
                && parent.section_id.is_some()
                && task.section_id != parent.section_id
            {
                return false;
            }
            by_parent.entry(parent_id).or_default().push(id);
        } else {
            pending.push(id);
        }
    }
    let mut reached = 0;
    while let Some(id) = pending.pop() {
        reached += 1;
        pending.extend(by_parent.remove(id).into_iter().flatten());
    }
    // A cycle leaves its entire component unreachable from a root.
    reached == tasks.len()
}

/// Whether the task's section was verified. `Ok(false)` means there was nothing
/// to read; an error means the read did not verify it.
pub(in crate::todoist_sync) fn read_section(
    client: &TodoistClient,
    target: &SyncTarget,
    task: &Task,
) -> Result<bool, TodoistError> {
    let Some(section) = task
        .section_id
        .as_deref()
        .filter(|_| in_scope(target, task))
    else {
        return Ok(false);
    };
    client
        .active_section(
            &target.todoist_project_id,
            &target.todoist_account_id,
            section,
        )
        .map(|_| true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::todoist::tests as fixture;
    use serde_json::{Value, json};

    fn completed(id: &str, parent: Option<&str>) -> Task {
        let mut row = fixture::task(id, Value::Null);
        row["checked"] = json!(true);
        row["completed_at"] = json!("2026-11-28T02:00:00Z");
        row["parent_id"] = json!(parent);
        serde_json::from_value(row).unwrap()
    }

    #[test]
    fn completed_ancestry_stops_at_the_read_limit_or_a_cycle() {
        let source = completed("Source", Some("Parent1"));
        let target = SyncTarget {
            notion_data_source_id: "00000000-0000-4000-8000-000000000001".into(),
            todoist_account_id: source.user_id.clone(),
            todoist_project_id: source.project_id.clone(),
        };
        let hierarchy = ActiveHierarchy::new(&target, &[]);
        for (root, cycle, expected, expected_reads) in [
            (
                Some(MAX_ANCESTOR_READS),
                false,
                Children::VerifiedCompleteHierarchy,
                MAX_ANCESTOR_READS,
            ),
            (
                Some(MAX_ANCESTOR_READS + 1),
                false,
                Children::Unknown,
                MAX_ANCESTOR_READS,
            ),
            (None, true, Children::Unknown, 1),
        ] {
            let mut reads = 0;
            assert_eq!(
                hierarchy.verify_completed(&source, |id| {
                    reads += 1;
                    assert_eq!(id, format!("Parent{reads}"));
                    let next = if cycle {
                        Some(source.id.clone())
                    } else {
                        (root != Some(reads)).then(|| format!("Parent{}", reads + 1))
                    };
                    Ok(TaskDetail {
                        account_id: source.user_id.clone(),
                        project_id: source.project_id.clone(),
                        task_id: id.into(),
                        task: Some(completed(id, next.as_deref())),
                    })
                }),
                expected
            );
            assert_eq!(reads, expected_reads);
        }
    }
}
