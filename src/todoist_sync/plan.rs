use std::collections::{BTreeMap, BTreeSet};

use crate::{
    domain::Deadline,
    notion::{NotionAssignmentPage, normalize_data_source_id},
    todoist::{DueDate, Task},
};

use super::{
    Binding, Change, ChangeLimits, CreateFields, ExceededLimit, Field, FieldHoldReason, HeldField,
    HoldReason, ManagedFields, MappingSettings, PlanAction, PlanCounts, PlanEntry, PlanError,
    PlanInput, SkipReason, SyncPlan, UpdateFields, mapping,
};

pub(super) const PROJECT_CAPACITY: usize = 300;

/// Compute a deterministic preview from complete observations and explicit bindings.
pub fn plan_sync(input: PlanInput<'_>) -> Result<SyncPlan, PlanError> {
    let notion = input.notion.ok_or(PlanError::IncompleteNotion)?;
    let todoist = input.todoist.ok_or(PlanError::IncompleteTodoist)?;
    let target = input.target;
    if !canonical_notion_id(&target.notion_data_source_id)
        || !valid_todoist_id(&target.todoist_account_id)
        || !valid_todoist_id(&target.todoist_project_id)
    {
        return Err(PlanError::InvalidInput);
    }
    if notion.assignments_data_source_id != target.notion_data_source_id
        || todoist.account.id != target.todoist_account_id
        || todoist.project.id != target.todoist_project_id
        || input.state.target != *target
    {
        return Err(PlanError::ScopeMismatch);
    }
    if !todoist.project.is_active_private_project() {
        return Err(PlanError::IneligibleProject);
    }
    let settings = input.settings;
    if settings
        .priority_by_option_id
        .iter()
        .any(|(key, priority)| key.trim().is_empty() || !(1..=4).contains(priority))
        || settings
            .empty_priority
            .is_some_and(|priority| !(1..=4).contains(&priority))
    {
        return Err(PlanError::InvalidMappingSettings);
    }

    let mut pages = BTreeMap::new();
    for page in &notion.assignments {
        if !canonical_notion_id(&page.page_id) {
            return Err(PlanError::InvalidInput);
        }
        if pages.insert(page.page_id.as_str(), Some(page)).is_some() {
            return Err(PlanError::DuplicateNotionPage);
        }
    }
    let mut tasks = BTreeMap::new();
    let mut parents = BTreeSet::new();
    for task in todoist.active_tasks {
        if task.project_id != target.todoist_project_id || task.user_id != target.todoist_account_id
        {
            return Err(PlanError::ScopeMismatch);
        }
        if !valid_todoist_id(&task.id) || !(1..=4).contains(&task.priority) {
            return Err(PlanError::InvalidInput);
        }
        if tasks.insert(task.id.as_str(), task).is_some() {
            return Err(PlanError::DuplicateTodoistTask);
        }
        if let Some(parent) = task.parent_id.as_deref() {
            if !valid_todoist_id(parent) {
                return Err(PlanError::InvalidInput);
            }
            parents.insert(parent);
        }
    }
    let mut moved = BTreeSet::new();
    for observation in todoist.confirmed_moves {
        let id = observation.task_id.as_str();
        if !valid_todoist_id(id) || !valid_todoist_id(&observation.project_id) {
            return Err(PlanError::InvalidInput);
        }
        if observation.project_id == target.todoist_project_id
            || tasks.contains_key(id)
            || !moved.insert(id)
        {
            return Err(PlanError::ConflictingTodoistLocation);
        }
    }
    let mut bindings = BTreeMap::new();
    let mut owned_tasks = BTreeSet::new();
    for binding in &input.state.bindings {
        if !canonical_notion_id(&binding.page_id) || !valid_todoist_id(&binding.task_id) {
            return Err(PlanError::InvalidInput);
        }
        if bindings.insert(binding.page_id.as_str(), binding).is_some()
            || !owned_tasks.insert(binding.task_id.as_str())
        {
            return Err(PlanError::DuplicateOwnership);
        }
    }
    let pending = &input.state.pending_page_ids;
    if pending.iter().any(|id| !canonical_notion_id(id)) {
        return Err(PlanError::InvalidInput);
    }
    // Include bindings and interests whose pages were absent from the read.
    for id in bindings
        .keys()
        .copied()
        .chain(pending.iter().map(String::as_str))
    {
        pages.entry(id).or_insert(None);
    }
    let mut counts = PlanCounts::default();
    let entries = pages
        .into_iter()
        .map(|(id, page)| {
            let binding = bindings.get(id).copied();
            let task_id = binding.map(|binding| binding.task_id.as_str());
            let mut entry = PlanEntry {
                page_id: id.to_owned(),
                task_id: task_id.map(str::to_owned),
                action: PlanAction::Unchanged,
                held_fields: Vec::new(),
                observed_managed_labels: None,
            };
            entry.action = match page {
                None => PlanAction::Held(HoldReason::NotionPageNotObserved),
                Some(_) if pending.contains(id) => PlanAction::Held(HoldReason::PendingOperation),
                Some(page) => {
                    let existing = if let Some(binding) = binding {
                        let id = binding.task_id.as_str();
                        if moved.contains(id) {
                            Existing::Moved
                        } else if let Some(task) = tasks.get(id) {
                            Existing::Observed(task, &binding.managed, parents.contains(id))
                        } else {
                            Existing::Missing
                        }
                    } else {
                        Existing::Unlinked
                    };
                    plan_page(page, existing, settings, &mut entry)
                }
            };
            match &entry.action {
                PlanAction::Create(_) => counts.create += 1,
                PlanAction::Update(_) => counts.update += 1,
                PlanAction::Unchanged => counts.unchanged += 1,
                PlanAction::Skipped(_) => counts.skipped += 1,
                PlanAction::Held(_) => counts.held += 1,
            }
            counts.held_fields += entry.held_fields.len();
            entry
        })
        .collect();

    let exceeded_limits = exceeded_limits(
        counts.create,
        counts.update,
        todoist.active_tasks.len(),
        input.limits,
    );
    Ok(SyncPlan {
        target: target.clone(),
        entries,
        counts,
        exceeded_limits,
    })
}

pub(super) fn exceeded_limits(
    create: usize,
    update: usize,
    active: usize,
    limits: ChangeLimits,
) -> Vec<ExceededLimit> {
    let mut exceeded_limits = Vec::new();
    if create > limits.create {
        exceeded_limits.push(ExceededLimit::Create {
            planned: create,
            limit: limits.create,
        });
    }
    if update > limits.update {
        exceeded_limits.push(ExceededLimit::Update {
            planned: update,
            limit: limits.update,
        });
    }
    if create > PROJECT_CAPACITY.saturating_sub(active) {
        exceeded_limits.push(ExceededLimit::ProjectCapacity {
            active,
            planned_creates: create,
            limit: PROJECT_CAPACITY,
        });
    }
    exceeded_limits
}

enum Existing<'a> {
    Unlinked,
    Missing,
    Moved,
    Observed(&'a Task, &'a ManagedFields, bool),
}

/// Re-evaluate a pending intent against an already validated full observation.
pub(super) fn recovery_action(
    page: &NotionAssignmentPage,
    existing: Option<(&Binding, &Task, bool)>,
    settings: &MappingSettings,
) -> PlanAction {
    let mut entry = PlanEntry {
        page_id: page.page_id.clone(),
        task_id: existing.map(|(binding, _, _)| binding.task_id.clone()),
        action: PlanAction::Unchanged,
        held_fields: Vec::new(),
        observed_managed_labels: None,
    };
    let existing = existing.map_or(Existing::Unlinked, |(binding, task, has_subtasks)| {
        Existing::Observed(task, &binding.managed, has_subtasks)
    });
    plan_page(page, existing, settings, &mut entry)
}

fn plan_page(
    page: &NotionAssignmentPage,
    existing: Existing<'_>,
    settings: &MappingSettings,
    entry: &mut PlanEntry,
) -> PlanAction {
    match page.completed {
        None => return PlanAction::Held(HoldReason::CompletionUnknown),
        Some(true) if matches!(existing, Existing::Unlinked) => {
            return PlanAction::Skipped(SkipReason::CompletedUnlinked);
        }
        Some(true) => return PlanAction::Held(HoldReason::CompletedRequiresStateCheck),
        Some(false) => {}
    }
    let content = match mapping::content(page) {
        Ok(content) => content,
        Err(reason) => return PlanAction::Held(reason),
    };
    match existing {
        Existing::Missing => PlanAction::Held(HoldReason::TaskNotObserved),
        Existing::Moved => PlanAction::Held(HoldReason::TaskMoved),
        Existing::Unlinked => {
            let Ok(description) = mapping::page_link(page) else {
                return PlanAction::Held(HoldReason::InvalidPageUrl);
            };
            let priority =
                collect_field(entry, Field::Priority, mapping::priority(page, settings)).flatten();
            let labels = collect_field(entry, Field::Labels, mapping::course_labels(page))
                .unwrap_or_default();
            PlanAction::Create(CreateFields {
                content,
                description,
                labels,
                priority,
                due: page.deadline.clone(),
            })
        }
        Existing::Observed(task, managed, has_subtasks) => {
            if task.checked || task.is_deleted || task.completed_at.is_some() {
                return PlanAction::Held(HoldReason::TaskNotActive);
            }
            if task.due.as_ref().is_some_and(|due| due.is_recurring) {
                return PlanAction::Held(HoldReason::RecurringTask);
            }
            if task.parent_id.is_some() {
                return PlanAction::Held(HoldReason::Subtask);
            }
            if has_subtasks {
                return PlanAction::Held(HoldReason::HasSubtasks);
            }
            plan_update(page, task, managed, settings, entry, content)
        }
    }
}

fn plan_update(
    page: &NotionAssignmentPage,
    task: &Task,
    managed: &ManagedFields,
    settings: &MappingSettings,
    entry: &mut PlanEntry,
    content: String,
) -> PlanAction {
    let content = collect_field(
        entry,
        Field::Content,
        compare(&task.content, content, managed.content.as_ref()),
    )
    .flatten();
    let due = collect_field(entry, Field::Due, due_change(page, task, managed, settings)).flatten();
    let priority = collect_field(
        entry,
        Field::Priority,
        mapping::priority(page, settings).and_then(|desired| {
            desired.map_or(Ok(None), |priority| {
                compare(&task.priority, priority, managed.priority.as_ref())
            })
        }),
    )
    .flatten();
    entry.observed_managed_labels = mapping::observed_owned_labels(&task.labels, &managed.labels);
    let labels = collect_field(
        entry,
        Field::Labels,
        mapping::course_labels(page)
            .and_then(|desired| mapping::label_change(&task.labels, &managed.labels, &desired)),
    )
    .flatten();
    let description = collect_field(
        entry,
        Field::Description,
        mapping::page_link(page).and_then(|desired| {
            mapping::description_change(
                &task.description,
                managed.description_line.as_deref(),
                desired,
                &page.page_id,
            )
        }),
    )
    .flatten();
    if content.is_none()
        && due.is_none()
        && priority.is_none()
        && labels.is_none()
        && description.is_none()
    {
        PlanAction::Unchanged
    } else {
        PlanAction::Update(Box::new(UpdateFields {
            content,
            due,
            priority,
            description,
            labels,
        }))
    }
}

fn due_change(
    page: &NotionAssignmentPage,
    task: &Task,
    managed: &ManagedFields,
    settings: &MappingSettings,
) -> Result<Option<Change<Option<Deadline>>>, FieldHoldReason> {
    let current = task
        .due
        .as_ref()
        .map(|due| match due.date {
            DueDate::DateOnly(date) => Ok(Deadline::DateOnly(date)),
            DueDate::Fixed(instant) => Ok(Deadline::DateTime(instant.to_utc())),
            DueDate::Floating(_) => Err(FieldHoldReason::FloatingDue),
        })
        .transpose()?;
    let change = compare(&current, page.deadline.clone(), managed.due.as_ref())?;
    match change {
        Some(candidate) if candidate.after.is_none() && !settings.allow_due_clear => {
            Err(FieldHoldReason::DueClearUnverified { candidate })
        }
        change => Ok(change),
    }
}

fn compare<T: Clone + PartialEq>(
    current: &T,
    desired: T,
    baseline: Option<&T>,
) -> Result<Option<Change<T>>, FieldHoldReason> {
    if *current == desired {
        return Ok(None);
    }
    let baseline = baseline.ok_or(FieldHoldReason::MissingBaseline)?;
    if baseline != current {
        return Err(FieldHoldReason::TodoistEdited);
    }
    Ok(Some(Change {
        before: current.clone(),
        after: desired,
    }))
}

fn collect_field<T>(
    entry: &mut PlanEntry,
    field: Field,
    result: Result<T, FieldHoldReason>,
) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(reason) => {
            entry.held_fields.push(HeldField { field, reason });
            None
        }
    }
}

pub(super) fn canonical_notion_id(id: &str) -> bool {
    normalize_data_source_id(id).as_deref() == Some(id)
}

pub(super) fn valid_todoist_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with("tmp-")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}
