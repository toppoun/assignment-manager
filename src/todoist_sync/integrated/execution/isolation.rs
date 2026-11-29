use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::{
    todoist::Task,
    todoist_sync::{
        integrated::IntegratedHold,
        mapping::linked_page_id,
        state::{IntegratedState, IntentOperation},
    },
};

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolationStop {
    IncompleteHierarchy,
    UnverifiedIntentTask,
    InconsistentIntentBinding,
    HistoricalTodoistCompletion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolationHold {
    ProjectStopped,
    UnconfirmedCreate,
    ProtectedDependency,
    UnverifiedHierarchy,
    UnverifiedOwnership,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum OperationKind {
    Create,
    Update,
    CompleteTodoist,
    CompleteNotion,
    InitializeBaseline,
    UpdateBaseline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct HeldOperation {
    operation: Option<OperationKind>,
    label_revocation: bool,
    reason: IsolationHold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum IntentProtection {
    UnconfirmedCreate,
    KnownCreate,
    MetadataUpdate,
    TodoistCompletion,
    NotionCompletion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ProtectedIntent {
    uuid: String,
    temp_id: Option<String>,
    task_id: Option<String>,
    state: IntentState,
    reason: IntentProtection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct TaskScope {
    root_id: String,
    parent_id: Option<String>,
    section_id: Option<String>,
    completed_at: Option<DateTime<Utc>>,
    recurring: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Isolation {
    intents: BTreeMap<String, ProtectedIntent>,
    pub(super) protected_pages: BTreeSet<String>,
    protected_tasks: BTreeMap<String, TaskScope>,
    blocked_operations: BTreeMap<String, HeldOperation>,
    pub(super) creates_blocked: bool,
    pub stop: Option<IsolationStop>,
}

/// The complete active tree is the minimum evidence for isolation. Previously
/// fetched completed tasks can establish additional ancestry without new reads.
pub(super) fn isolate<'a>(
    local: &IntegratedState,
    plan: &mut IntegratedPlan,
    active: &'a [Task],
    completed: impl Iterator<Item = &'a Task>,
    rooted: bool,
) -> Isolation {
    let target = &local.state.target;
    let mut tasks: BTreeMap<_, _> = active.iter().map(|task| (task.id.as_str(), task)).collect();
    for task in completed.filter(|task| {
        task.checked
            && task.completed_at.is_some()
            && !task.is_deleted
            && task.user_id == target.todoist_account_id
            && task.project_id == target.todoist_project_id
    }) {
        tasks.entry(&task.id).or_insert(task);
    }
    let scopes: BTreeMap<_, _> = tasks
        .iter()
        .filter_map(|(&id, task)| {
            Some((
                id,
                TaskScope {
                    root_id: root(&tasks, task)?.to_owned(),
                    parent_id: task.parent_id.clone(),
                    section_id: task.section_id.clone(),
                    completed_at: task.completed_at,
                    recurring: task.due.as_ref().is_some_and(|due| due.is_recurring),
                },
            ))
        })
        .collect();
    let bindings: BTreeMap<_, _> = local
        .state
        .bindings
        .iter()
        .map(|binding| (binding.page_id.as_str(), binding))
        .collect();
    let mut isolation = Isolation {
        intents: BTreeMap::new(),
        protected_pages: local.state.pending_page_ids.clone(),
        protected_tasks: BTreeMap::new(),
        blocked_operations: BTreeMap::new(),
        creates_blocked: false,
        stop: (!rooted).then_some(IsolationStop::IncompleteHierarchy),
    };
    for intent in &local.metadata_intents {
        let (task, temp, reason) = match intent.operation() {
            IntentOperation::Create { temp_id, .. } => (
                intent.remote_task_id(),
                Some(temp_id.clone()),
                if intent.remote_task_id().is_some() {
                    IntentProtection::KnownCreate
                } else {
                    IntentProtection::UnconfirmedCreate
                },
            ),
            IntentOperation::Update { task_id, .. } => (
                Some(task_id.as_str()),
                None,
                IntentProtection::MetadataUpdate,
            ),
        };
        isolation.creates_blocked |= task.is_none();
        isolation.intents.insert(
            intent.page_id().to_owned(),
            ProtectedIntent {
                uuid: intent.uuid().to_owned(),
                temp_id: temp,
                task_id: task.map(str::to_owned),
                state: intent.state(),
                reason,
            },
        );
    }
    for intent in &local.completion_intents {
        let to_todoist = matches!(intent.operation(), CompletionOperation::ToTodoist);
        // The v2 store has no historical descendant list. A fresh tree cannot
        // prove the footprint of an item_complete that may already have run.
        if to_todoist && intent.first_possible_send_at().is_some() {
            isolation
                .stop
                .get_or_insert(IsolationStop::HistoricalTodoistCompletion);
        }
        isolation.intents.insert(
            intent.page_id().to_owned(),
            ProtectedIntent {
                uuid: intent.uuid().to_owned(),
                temp_id: None,
                task_id: Some(intent.task_id().to_owned()),
                state: intent.state(),
                reason: if to_todoist {
                    IntentProtection::TodoistCompletion
                } else {
                    IntentProtection::NotionCompletion
                },
            },
        );
    }
    for entry in &plan.entries {
        let Some(intent) = isolation.intents.get(&entry.page_id) else {
            continue;
        };
        if intent.task_id != entry.task_id {
            isolation
                .stop
                .get_or_insert(IsolationStop::InconsistentIntentBinding);
        } else if let Some(id) = &intent.task_id {
            if !verified_task(entry, &scopes) {
                isolation
                    .stop
                    .get_or_insert(IsolationStop::UnverifiedIntentTask);
            }
            // A known create is charged by the visible list, or reserves all
            // creates while absent. Existing bindings never estimate capacity.
            isolation.creates_blocked |= intent.reason == IntentProtection::KnownCreate
                && scopes
                    .get(id.as_str())
                    .is_none_or(|scope| scope.completed_at.is_some());
        }
    }

    // Binding and managed-link edges form a bipartite graph of pages and task
    // trees. Links only enlarge the protected set; ownership comes from SQLite.
    let mut by_page = BTreeMap::<String, BTreeSet<&str>>::new();
    let mut by_root = BTreeMap::<&str, BTreeSet<String>>::new();
    let mut add_edge = |page: String, task: &str| {
        by_page
            .entry(page.clone())
            .or_default()
            .insert(tasks.get(task).map_or("", |row| row.id.as_str()));
        if let Some(scope) = scopes.get(task) {
            by_root.entry(&scope.root_id).or_default().insert(page);
        }
    };
    for binding in bindings.values() {
        add_edge(binding.page_id.clone(), &binding.task_id);
        if let Some(page) = binding
            .managed
            .description_line
            .as_deref()
            .and_then(linked_page_id)
            && page != binding.page_id
        {
            add_edge(page, &binding.task_id);
        }
    }
    for task in tasks.values() {
        for page in task.description.lines().filter_map(linked_page_id) {
            add_edge(page, &task.id);
        }
    }
    let mut pending: Vec<_> = isolation.protected_pages.iter().cloned().collect();
    let mut protected_roots = BTreeSet::new();
    while let Some(page) = pending.pop() {
        for task in by_page.get(&page).into_iter().flatten() {
            let Some(scope) = scopes.get(task) else {
                isolation
                    .stop
                    .get_or_insert(IsolationStop::IncompleteHierarchy);
                continue;
            };
            if protected_roots.insert(scope.root_id.as_str()) {
                for related in &by_root[scope.root_id.as_str()] {
                    if isolation.protected_pages.insert(related.clone()) {
                        pending.push(related.clone());
                    }
                }
            }
        }
    }
    for (id, scope) in &scopes {
        if protected_roots.contains(scope.root_id.as_str()) {
            isolation
                .protected_tasks
                .insert((*id).to_owned(), scope.clone());
        }
    }

    for entry in &mut plan.entries {
        let operation = match entry.action {
            IntegratedAction::CreateTodoist(_) => Some(OperationKind::Create),
            IntegratedAction::UpdateTodoist(_) => Some(OperationKind::Update),
            IntegratedAction::CompleteTodoist(_) => Some(OperationKind::CompleteTodoist),
            IntegratedAction::CompleteNotion { .. } => Some(OperationKind::CompleteNotion),
            IntegratedAction::InitializeBaseline(_) => Some(OperationKind::InitializeBaseline),
            IntegratedAction::UpdateBaseline(_) => Some(OperationKind::UpdateBaseline),
            _ => None,
        };
        let revokes_labels = entry
            .observed_managed_labels
            .as_ref()
            .is_some_and(|labels| {
                bindings
                    .get(entry.page_id.as_str())
                    .is_some_and(|binding| *labels != binding.managed.labels)
            });
        if operation.is_none() && !revokes_labels {
            continue;
        }
        let reason = if isolation.stop.is_some() {
            Some(IsolationHold::ProjectStopped)
        } else if isolation.protected_pages.contains(&entry.page_id) {
            Some(IsolationHold::ProtectedDependency)
        } else if operation == Some(OperationKind::Create) {
            if isolation.creates_blocked {
                Some(IsolationHold::UnconfirmedCreate)
            } else if by_page.contains_key(&entry.page_id) {
                Some(IsolationHold::UnverifiedOwnership)
            } else {
                None
            }
        } else if !verified_task(entry, &scopes) {
            Some(IsolationHold::UnverifiedHierarchy)
        } else {
            None
        };
        if let Some(reason) = reason {
            isolation.blocked_operations.insert(
                entry.page_id.clone(),
                HeldOperation {
                    operation,
                    label_revocation: revokes_labels,
                    reason,
                },
            );
            entry.action = IntegratedAction::Held(IntegratedHold::Isolation(reason));
            entry.observed_managed_labels = None;
        }
    }
    isolation
}

fn root<'a>(tasks: &BTreeMap<&'a str, &'a Task>, mut task: &'a Task) -> Option<&'a str> {
    let mut visited = BTreeSet::new();
    while let Some(parent_id) = &task.parent_id {
        if !visited.insert(task.id.as_str()) {
            return None;
        }
        let parent = tasks.get(parent_id.as_str())?;
        if let (Some(a), Some(b)) = (&task.section_id, &parent.section_id)
            && a != b
        {
            return None;
        }
        task = parent;
    }
    Some(&task.id)
}

fn verified_task(entry: &IntegratedEntry, scopes: &BTreeMap<&str, TaskScope>) -> bool {
    let Some((scope, evidence)) = entry
        .task_id
        .as_deref()
        .and_then(|id| scopes.get(id))
        .zip(entry.todoist.as_ref())
    else {
        return false;
    };
    matches!(evidence.current, Observation::Confirmed { .. })
        && scope.parent_id == evidence.parent_id
        && scope.section_id == evidence.section_id
        && scope.completed_at == evidence.completed_at
        && Some(scope.recurring) == evidence.recurring
}
