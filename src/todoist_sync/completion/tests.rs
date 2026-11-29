use std::collections::BTreeSet;

use crate::{
    notion::{NotionAssignmentSnapshot, NotionReadOption},
    todoist::{Account, DueDate, Project, TaskDue, tests as mock_api},
    todoist_sync::{
        Binding, ChangeLimits, HoldReason, ManagedFields, MappingSettings, PlanAction, PlanInput,
        SyncState, SyncTarget, TodoistSnapshot, plan_sync,
    },
};

use super::{super::*, *};
use CompletionAction::*;
use CompletionState::{Complete, Incomplete};

const SOURCE: &str = "00000000-0000-4000-8000-000000000100";
const COURSES: &str = "00000000-0000-4000-8000-000000000200";
const PAGE: &str = "00000000-0000-4000-8000-000000000001";
const OTHER_PAGE: &str = "00000000-0000-4000-8000-000000000002";
const PROJECT: &str = "SyntheticProject";
const ACCOUNT: &str = "SyntheticAccount";
const TASK: &str = "TaskA";
const START: &str = "2026-10-01T00:00:00Z";
const END: &str = "2026-12-01T00:00:00Z";

struct Fixture {
    state: SyncState,
    project: Project,
    task: Task,
    history: Vec<CompletedTask>,
}

fn binding(page_id: &str, task_id: &str) -> Binding {
    Binding {
        page_id: page_id.into(),
        task_id: task_id.into(),
        managed: ManagedFields {
            content: Some("Original".into()),
            ..ManagedFields::default()
        },
    }
}

impl Fixture {
    fn new() -> Self {
        Self {
            state: SyncState {
                target: SyncTarget {
                    notion_data_source_id: SOURCE.into(),
                    todoist_account_id: ACCOUNT.into(),
                    todoist_project_id: PROJECT.into(),
                },
                bindings: vec![binding(PAGE, TASK)],
                pending_page_ids: BTreeSet::new(),
            },
            project: serde_json::from_value(serde_json::json!({
                "id": PROJECT, "is_archived": false, "is_deleted": false, "is_frozen": false,
                "is_shared": false, "inbox_project": false, "public_key": "synthetic-project-invitation",
                "public_access": false, "access": {"visibility": "restricted"}
            }))
            .unwrap(),
            task: Task {
                id: TASK.into(),
                user_id: ACCOUNT.into(),
                project_id: PROJECT.into(),
                content: "Original".into(),
                description: String::new(),
                labels: vec![],
                priority: 1,
                due: None,
                checked: false,
                is_deleted: false,
                parent_id: None,
                section_id: None,
                updated_at: None,
                completed_at: None,
            },
            history: vec![],
        }
    }

    fn input<'a>(
        &'a self,
        pages: &'a [NotionObservation<'a>],
        tasks: &'a [TodoistObservation<'a>],
        baselines: &'a [BaselineRecord<'a>],
    ) -> CompletionPlanInput<'a> {
        CompletionPlanInput {
            target: &self.state.target,
            notion: NotionRead {
                data_source_id: SOURCE,
                pages: Read::Complete(pages),
            },
            todoist: TodoistRead {
                account_id: ACCOUNT,
                project: &self.project,
                tasks: Read::Complete(tasks),
                history: Some(Read::Complete(History {
                    project_id: PROJECT,
                    interval: START.parse().unwrap()..END.parse().unwrap(),
                    records: &self.history,
                })),
            },
            state: &self.state,
            baselines,
            limits: CompletionLimits {
                to_todoist: 10,
                to_notion: 10,
            },
        }
    }
}

fn notion(page_id: &str, state: CompletionState) -> NotionObservation<'_> {
    let option_id = match state {
        Complete => "SyntheticDone",
        Incomplete => "SyntheticOpen",
    };
    NotionObservation {
        page_id,
        current: NotionCurrent::Status { state, option_id },
    }
}

fn active(task: &Task) -> TodoistObservation<'_> {
    TodoistObservation {
        task_id: &task.id,
        current: TodoistCurrent::Active {
            task,
            children: Children::Absent,
            section_verified: true,
        },
    }
}

fn finished_task(task: &Task) -> Task {
    Task {
        checked: true,
        completed_at: Some(START.parse().unwrap()),
        ..task.clone()
    }
}

fn verified_complete(task: &Task) -> TodoistObservation<'_> {
    TodoistObservation {
        task_id: &task.id,
        current: TodoistCurrent::VerifiedComplete(VerifiedCompleteTask {
            task,
            children: Children::Absent,
            section_verified: true,
        }),
    }
}

fn baseline(state: CompletionState) -> BaselineRecord<'static> {
    BaselineRecord {
        page_id: PAGE,
        task_id: TASK,
        state,
    }
}

fn history_row(task_id: &str, completed_at: &str) -> CompletedTask {
    CompletedTask {
        id: task_id.into(),
        project_id: PROJECT.into(),
        completed_at: completed_at.parse().unwrap(),
        checked: false,
        is_deleted: false,
        parent_id: None,
        section_id: None,
        due: None,
    }
}

fn expectation(notion: CompletionState, todoist: CompletionState) -> CompletionExpectation {
    CompletionExpectation {
        before: CompletionPair { notion, todoist },
        after: CompletionPair {
            notion: Complete,
            todoist: Complete,
        },
    }
}

#[test]
fn all_three_way_transitions() {
    let fixture = Fixture::new();
    for (previous, left, right, expected) in [
        (
            Some(Incomplete),
            Complete,
            Incomplete,
            CompleteTodoist(expectation(Complete, Incomplete)),
        ),
        (
            Some(Incomplete),
            Incomplete,
            Complete,
            CompleteNotion(expectation(Incomplete, Complete)),
        ),
        (
            Some(Incomplete),
            Complete,
            Complete,
            UpdateBaseline(Complete),
        ),
        (Some(Incomplete), Incomplete, Incomplete, Unchanged),
        (
            Some(Complete),
            Incomplete,
            Complete,
            Held(Hold::Reopened(CompletionSide::Notion)),
        ),
        (
            Some(Complete),
            Complete,
            Incomplete,
            Held(Hold::Reopened(CompletionSide::Todoist)),
        ),
        (
            Some(Complete),
            Incomplete,
            Incomplete,
            UpdateBaseline(Incomplete),
        ),
        (Some(Complete), Complete, Complete, Unchanged),
        (None, Complete, Complete, InitializeBaseline(Complete)),
        (None, Incomplete, Incomplete, InitializeBaseline(Incomplete)),
        (None, Complete, Incomplete, Held(Hold::MissingBaseline)),
        (None, Incomplete, Complete, Held(Hold::MissingBaseline)),
    ] {
        let baselines: Vec<_> = previous.into_iter().map(baseline).collect();
        let finished = finished_task(&fixture.task);
        let tasks = [if right == Incomplete {
            active(&fixture.task)
        } else {
            verified_complete(&finished)
        }];
        let plan =
            plan_completion(fixture.input(&[notion(PAGE, left)], &tasks, &baselines)).unwrap();
        let entry = &plan.entries[0];
        assert_eq!(entry.action, expected);
        assert_eq!(
            entry.baseline,
            previous.map_or(Baseline::Missing, Baseline::Agreed)
        );
        assert_eq!(
            entry.allows_metadata_update(),
            expected == Unchanged && left == Incomplete
        );
    }
}

#[test]
fn explicit_verified_completion_has_its_own_evidence() {
    let fixture = Fixture::new();
    let finished = finished_task(&fixture.task);
    let tasks = [verified_complete(&finished)];
    let plan = plan_completion(fixture.input(
        &[notion(PAGE, Incomplete)],
        &tasks,
        &[baseline(Incomplete)],
    ))
    .unwrap();
    assert!(plan.entries[0].history.is_empty());
    assert_eq!(
        plan.entries[0].todoist,
        Observation::Confirmed {
            state: Complete,
            evidence: EvidenceKind::TodoistVerifiedComplete
        }
    );
    assert_eq!(plan.counts.to_notion, 1);
}

#[test]
fn history_flags_and_a_404_cannot_confirm_completion() {
    let mut fixture = Fixture::new();
    let mut first = history_row(TASK, START);
    first.checked = true;
    first.due = Some(TaskDue {
        date: DueDate::DateOnly("2026-10-01".parse().unwrap()),
        timezone: None,
        is_recurring: true,
    });
    let second = history_row(TASK, "2026-11-01T00:00:00Z");
    fixture.history = vec![second.clone(), first, second];
    let tasks = [TodoistObservation {
        task_id: TASK,
        current: TodoistCurrent::NotFound,
    }];
    let plan = plan_completion(fixture.input(
        &[notion(PAGE, Incomplete)],
        &tasks,
        &[baseline(Incomplete)],
    ))
    .unwrap();
    let entry = &plan.entries[0];
    assert_eq!(entry.todoist, Observation::HistoryOnly(Unknown::NotFound));
    assert_eq!(entry.history.len(), 3);
    assert!(entry.history[0].is_recurring);
    assert_eq!(entry.history[1], entry.history[2]);
    assert_eq!(entry.action, Held(Hold::TodoistObservation));
    assert_eq!(plan.counts.to_notion, 0);
}

#[test]
fn past_completion_and_current_active_can_coexist() {
    let mut fixture = Fixture::new();
    let mut row = history_row(TASK, START);
    row.is_deleted = true;
    fixture.history.push(row);
    let plan = plan_completion(fixture.input(
        &[notion(PAGE, Incomplete)],
        &[active(&fixture.task)],
        &[baseline(Incomplete)],
    ))
    .unwrap();
    let entry = &plan.entries[0];
    assert_eq!(
        entry.todoist,
        Observation::Confirmed {
            state: Incomplete,
            evidence: EvidenceKind::TodoistActive
        }
    );
    assert!(entry.history[0].is_deleted);
    assert_eq!(entry.action, Unchanged);
}

#[test]
fn absence_leaves_both_states_unknown() {
    let fixture = Fixture::new();
    let plan = plan_completion(fixture.input(&[], &[], &[baseline(Complete)])).unwrap();
    let entry = &plan.entries[0];
    assert_eq!(entry.notion, Observation::Unknown(Unknown::Missing));
    assert_eq!(entry.todoist, Observation::Unknown(Unknown::Missing));
    assert_eq!(entry.action, Held(Hold::BothObservations));
    assert!(!entry.allows_metadata_update());
}

#[test]
fn unclassified_notion_and_todoist_not_found_cannot_update_the_baseline() {
    let fixture = Fixture::new();
    let pages = [NotionObservation {
        page_id: PAGE,
        current: NotionCurrent::Unclassified,
    }];
    let tasks = [TodoistObservation {
        task_id: TASK,
        current: TodoistCurrent::NotFound,
    }];
    let plan = plan_completion(fixture.input(&pages, &tasks, &[])).unwrap();
    let entry = &plan.entries[0];
    assert_eq!(entry.notion, Observation::Unknown(Unknown::Unclassified));
    assert_eq!(entry.todoist, Observation::Unknown(Unknown::NotFound));
    assert_eq!(entry.action, Held(Hold::BothObservations));
}

#[test]
fn incoherent_active_payload_is_a_conflict() {
    let mut fixture = Fixture::new();
    fixture.task.completed_at = Some(START.parse().unwrap());
    let plan = plan_completion(fixture.input(
        &[notion(PAGE, Incomplete)],
        &[active(&fixture.task)],
        &[baseline(Incomplete)],
    ))
    .unwrap();
    assert_eq!(plan.entries[0].todoist, Observation::Conflict);
    assert_eq!(plan.entries[0].action, Held(Hold::TodoistObservation));
}

#[test]
fn a_confirmed_move_has_a_separate_outcome() {
    let fixture = Fixture::new();
    let tasks = [TodoistObservation {
        task_id: TASK,
        current: TodoistCurrent::OutOfScope(OutOfScope::Moved),
    }];
    let plan =
        plan_completion(fixture.input(&[notion(PAGE, Complete)], &tasks, &[baseline(Incomplete)]))
            .unwrap();
    assert_eq!(
        plan.entries[0].todoist,
        Observation::OutOfScope(OutOfScope::Moved)
    );
    assert_eq!(plan.entries[0].action, Held(Hold::TodoistObservation));
}

#[test]
fn incomplete_or_failed_reads_hold_changes_and_baseline_updates() {
    let fixture = Fixture::new();
    let tasks = [active(&fixture.task)];
    let pages = [notion(PAGE, Complete)];
    let baselines = [baseline(Incomplete)];
    let input = || fixture.input(&pages, &tasks, &baselines);

    let mut partial = input();
    partial.todoist.tasks = Read::Incomplete;
    let plan = plan_completion(partial).unwrap();
    assert_eq!(
        plan.entries[0].todoist,
        Observation::ReadFailed(ReadFailure::Incomplete)
    );
    assert_eq!(plan.entries[0].action, Held(Hold::TodoistObservation));

    let mut failed = input();
    failed.notion.pages = Read::Failed;
    let plan = plan_completion(failed).unwrap();
    assert_eq!(
        plan.entries[0].notion,
        Observation::ReadFailed(ReadFailure::Failed)
    );
    assert_eq!(plan.entries[0].action, Held(Hold::NotionObservation));
    assert_eq!(
        plan.counts,
        CompletionCounts {
            held: 1,
            ..CompletionCounts::default()
        }
    );

    let open_pages = [notion(PAGE, Incomplete)];
    let mut failed = fixture.input(&open_pages, &tasks, &[]);
    failed.todoist.tasks = Read::Failed;
    let plan = plan_completion(failed).unwrap();
    assert_eq!(plan.counts.initialized, 0);
    assert_eq!(plan.entries[0].action, Held(Hold::TodoistObservation));
}

#[test]
fn unfinished_operations_take_precedence_even_when_observations_fail() {
    let mut fixture = Fixture::new();
    fixture.state.pending_page_ids.insert(PAGE.into());
    let tasks = [active(&fixture.task)];
    let pages = [notion(PAGE, Complete)];
    let baselines = [baseline(Incomplete)];
    let mut input = fixture.input(&pages, &tasks, &baselines);
    input.notion.pages = Read::Failed;
    let plan = plan_completion(input).unwrap();
    assert_eq!(plan.entries[0].action, RecoverFirst);
    assert_eq!(plan.counts.recovery_first, 1);
    assert!(!plan.entries[0].allows_metadata_update());
}

#[test]
fn observations_for_manual_tasks_and_unlinked_pages_do_not_create_ownership() {
    let mut fixture = Fixture::new();
    fixture.state.bindings.clear();
    fixture.history.push(history_row(TASK, START));
    let finished = finished_task(&fixture.task);
    let tasks = [verified_complete(&finished)];
    let plan = plan_completion(fixture.input(&[notion(PAGE, Incomplete)], &tasks, &[])).unwrap();
    assert!(plan.entries.is_empty());
    assert_eq!(plan.counts, CompletionCounts::default());
}

#[test]
fn scope_validation_covers_both_services_state_history_and_active_task_identity() {
    let fixture = Fixture::new();
    let tasks = [active(&fixture.task)];
    let input = || fixture.input(&[], &tasks, &[]);
    let mut wrong = input();
    wrong.notion.data_source_id = COURSES;
    assert_eq!(
        plan_completion(wrong),
        Err(CompletionPlanError::ScopeMismatch)
    );
    let mut wrong = input();
    wrong.todoist.account_id = "Wrong";
    assert_eq!(
        plan_completion(wrong),
        Err(CompletionPlanError::ScopeMismatch)
    );
    let wrong_project = Project {
        id: "Wrong".into(),
        ..Fixture::new().project
    };
    let mut wrong = input();
    wrong.todoist.project = &wrong_project;
    assert_eq!(
        plan_completion(wrong),
        Err(CompletionPlanError::ScopeMismatch)
    );
    let shared = Project {
        is_shared: true,
        ..Fixture::new().project
    };
    let mut wrong = input();
    wrong.todoist.project = &shared;
    assert_eq!(
        plan_completion(wrong),
        Err(CompletionPlanError::IneligibleProject)
    );
    let mut wrong = input();
    if let Some(Read::Complete(history)) = &mut wrong.todoist.history {
        history.project_id = "Wrong";
    }
    assert_eq!(
        plan_completion(wrong),
        Err(CompletionPlanError::ScopeMismatch)
    );
    let other_state = SyncState {
        target: SyncTarget {
            todoist_project_id: "Wrong".into(),
            ..fixture.state.target.clone()
        },
        bindings: vec![],
        pending_page_ids: BTreeSet::new(),
    };
    let mut wrong = input();
    wrong.state = &other_state;
    assert_eq!(
        plan_completion(wrong),
        Err(CompletionPlanError::ScopeMismatch)
    );
    let foreign_task = Task {
        project_id: "Wrong".into(),
        ..fixture.task.clone()
    };
    assert_eq!(
        plan_completion(fixture.input(&[], &[active(&foreign_task)], &[])),
        Err(CompletionPlanError::ScopeMismatch)
    );
    let foreign_task = Task {
        user_id: "Wrong".into(),
        ..fixture.task.clone()
    };
    assert_eq!(
        plan_completion(fixture.input(&[], &[active(&foreign_task)], &[])),
        Err(CompletionPlanError::ScopeMismatch)
    );
    let mut wrong_id = active(&fixture.task);
    wrong_id.task_id = "Wrong";
    assert_eq!(
        plan_completion(fixture.input(&[], &[wrong_id], &[])),
        Err(CompletionPlanError::ScopeMismatch)
    );
}

#[test]
fn duplicate_ownership_and_stale_baselines_block_the_plan() {
    let mut fixture = Fixture::new();
    fixture.state.bindings.push(binding(OTHER_PAGE, TASK));
    assert_eq!(
        plan_completion(fixture.input(&[], &[], &[])),
        Err(CompletionPlanError::DuplicateOwnership)
    );
    fixture.state.bindings[1] = binding(PAGE, "TaskB");
    assert_eq!(
        plan_completion(fixture.input(&[], &[], &[])),
        Err(CompletionPlanError::DuplicateOwnership)
    );
    fixture.state.bindings.pop();
    let stale = BaselineRecord {
        task_id: "TaskB",
        ..baseline(Incomplete)
    };
    assert_eq!(
        plan_completion(fixture.input(&[], &[], &[stale])),
        Err(CompletionPlanError::BaselineWithoutMatchingBinding)
    );
    assert_eq!(
        plan_completion(fixture.input(&[], &[], &[baseline(Incomplete), baseline(Complete)])),
        Err(CompletionPlanError::DuplicateBaseline)
    );
}

#[test]
fn duplicate_current_observations_are_rejected() {
    let fixture = Fixture::new();
    assert_eq!(
        plan_completion(fixture.input(
            &[notion(PAGE, Incomplete), notion(PAGE, Complete)],
            &[],
            &[]
        )),
        Err(CompletionPlanError::DuplicateNotionObservation)
    );
    let finished = finished_task(&fixture.task);
    let complete = verified_complete(&finished);
    assert_eq!(
        plan_completion(fixture.input(&[], &[active(&fixture.task), complete], &[])),
        Err(CompletionPlanError::DuplicateTodoistObservation)
    );
}

#[test]
fn todoist_completion_requires_confirmed_plain_task_structure() {
    let mut fixture = Fixture::new();
    let decide = |fixture: &Fixture, children, section_verified| {
        let tasks = [TodoistObservation {
            task_id: TASK,
            current: TodoistCurrent::Active {
                task: &fixture.task,
                children,
                section_verified,
            },
        }];
        plan_completion(fixture.input(&[notion(PAGE, Complete)], &tasks, &[baseline(Incomplete)]))
            .unwrap()
            .entries[0]
            .action
    };
    assert_eq!(
        decide(&fixture, Children::Present, true),
        Held(Hold::HasChildren)
    );
    assert_eq!(
        decide(&fixture, Children::Unknown, true),
        Held(Hold::UnverifiedStructure)
    );
    fixture.task.section_id = Some("SectionA".into());
    assert_eq!(
        decide(&fixture, Children::Absent, false),
        Held(Hold::UnverifiedStructure)
    );
    fixture.task.parent_id = Some("ParentA".into());
    assert_eq!(
        decide(&fixture, Children::Absent, true),
        Held(Hold::HasParent)
    );
    fixture.task.parent_id = None;
    fixture.task.due = Some(TaskDue {
        date: DueDate::DateOnly("2026-11-01".parse().unwrap()),
        timezone: None,
        is_recurring: true,
    });
    assert_eq!(
        decide(&fixture, Children::Absent, true),
        Held(Hold::RecurringTask)
    );
}

#[test]
fn an_observed_unowned_child_blocks_completion_of_its_owned_parent() {
    let fixture = Fixture::new();
    let child = Task {
        id: "ManualChild".into(),
        parent_id: Some(TASK.into()),
        ..fixture.task.clone()
    };
    let plan = plan_completion(fixture.input(
        &[notion(PAGE, Complete)],
        &[active(&fixture.task), active(&child)],
        &[baseline(Incomplete)],
    ))
    .unwrap();
    assert_eq!(plan.entries.len(), 1);
    assert_eq!(plan.entries[0].action, Held(Hold::HasChildren));

    let child = finished_task(&child);
    let grandchild = Task {
        id: "ManualGrandchild".into(),
        parent_id: Some(child.id.clone()),
        ..child.clone()
    };
    let plan = plan_completion(fixture.input(
        &[notion(PAGE, Complete)],
        &[
            active(&fixture.task),
            verified_complete(&child),
            verified_complete(&grandchild),
        ],
        &[baseline(Incomplete)],
    ))
    .unwrap();
    assert!(matches!(plan.entries[0].action, CompleteTodoist(_)));
}

#[test]
fn order_independence_and_direction_limits_preserve_all_candidates() {
    let mut fixture = Fixture::new();
    fixture.state.bindings.push(binding(OTHER_PAGE, "TaskB"));
    fixture.history = vec![
        history_row(TASK, "2026-11-01T00:00:00Z"),
        history_row(TASK, START),
    ];
    let mut pages = [notion(PAGE, Complete), notion(OTHER_PAGE, Incomplete)];
    let mut baselines = [
        baseline(Incomplete),
        BaselineRecord {
            page_id: OTHER_PAGE,
            task_id: "TaskB",
            state: Incomplete,
        },
    ];
    let build = |fixture: &Fixture,
                 pages: &[NotionObservation<'_>],
                 baselines: &[BaselineRecord<'_>],
                 reverse,
                 limits| {
        let finished = Task {
            id: "TaskB".into(),
            ..finished_task(&fixture.task)
        };
        let mut tasks = [active(&fixture.task), verified_complete(&finished)];
        if reverse {
            tasks.reverse();
        }
        let mut input = fixture.input(pages, &tasks, baselines);
        input.limits = limits;
        plan_completion(input).unwrap()
    };
    let limits = CompletionLimits {
        to_todoist: 0,
        to_notion: 1,
    };
    let plan = build(&fixture, &pages, &baselines, false, limits);
    assert!(!plan.within_limits());
    assert_eq!((plan.counts.to_todoist, plan.counts.to_notion), (1, 1));
    assert_eq!(
        plan.exceeded_limits,
        [ExceededCompletionLimit {
            direction: CompletionSide::Todoist,
            planned: 1,
            limit: 0
        }]
    );
    fixture.state.bindings.reverse();
    fixture.history.reverse();
    pages.reverse();
    baselines.reverse();
    assert_eq!(plan, build(&fixture, &pages, &baselines, true, limits));
    let plan = build(
        &fixture,
        &pages,
        &baselines,
        true,
        CompletionLimits {
            to_todoist: 1,
            to_notion: 0,
        },
    );
    assert_eq!(plan.exceeded_limits[0].direction, CompletionSide::Notion);
    assert!(
        build(
            &fixture,
            &pages,
            &baselines,
            true,
            CompletionLimits {
                to_todoist: 1,
                to_notion: 1
            }
        )
        .within_limits()
    );
}

#[test]
fn integration_gate_blocks_metadata_until_completion_and_baseline_work_is_clear() {
    let fixture = Fixture::new();
    let page = NotionAssignmentPage {
        page_id: PAGE.into(),
        title: "Edited assignment".into(),
        deadline: None,
        deadline_offset: None,
        status: Some(NotionReadOption {
            id: "SyntheticOpen".into(),
            name: "Open".into(),
        }),
        completed: Some(false),
        priority: None,
        courses: vec![],
        notes: String::new(),
        submission_url: None,
        page_url: "https://www.notion.so/00000000000040008000000000000001".into(),
        source: None,
        sync_key: None,
        last_edited_time: START.parse().unwrap(),
        diagnostics: vec![],
    };
    let mut snapshot = NotionAssignmentSnapshot {
        assignments_data_source_id: SOURCE.into(),
        courses_data_source_id: COURSES.into(),
        assignments: vec![page],
    };
    let metadata = |snapshot: &NotionAssignmentSnapshot, active_tasks: &[Task]| {
        plan_sync(PlanInput {
            target: &fixture.state.target,
            notion: Some(snapshot),
            todoist: Some(TodoistSnapshot {
                account: &Account { id: ACCOUNT.into() },
                project: &fixture.project,
                active_tasks,
                confirmed_moves: &[],
            }),
            state: &fixture.state,
            settings: &MappingSettings::default(),
            limits: ChangeLimits {
                create: 10,
                update: 10,
            },
        })
        .unwrap()
    };
    let active_tasks = std::slice::from_ref(&fixture.task);
    assert!(matches!(
        metadata(&snapshot, active_tasks).entries[0].action,
        PlanAction::Update(_)
    ));
    let pages = [NotionObservation::from(&snapshot.assignments[0])];
    let tasks = [active(&fixture.task)];
    let baselines = [baseline(Incomplete)];
    let mut input = fixture.input(&pages, &tasks, &baselines);
    input.todoist.tasks = Read::Failed;
    assert!(!plan_completion(input).unwrap().entries[0].allows_metadata_update());
    assert!(
        !plan_completion(fixture.input(&pages, &tasks, &[]))
            .unwrap()
            .entries[0]
            .allows_metadata_update()
    );
    let finished = finished_task(&fixture.task);
    let complete = [verified_complete(&finished)];
    let plan = plan_completion(fixture.input(&pages, &complete, &baselines)).unwrap();
    assert!(matches!(plan.entries[0].action, CompleteNotion(_)));
    assert!(!plan.entries[0].allows_metadata_update());
    assert!(matches!(
        metadata(&snapshot, &[]).entries[0].action,
        PlanAction::Held(HoldReason::TaskNotObserved)
    ));
    snapshot.assignments[0].completed = Some(true);
    assert!(matches!(
        metadata(&snapshot, active_tasks).entries[0].action,
        PlanAction::Held(HoldReason::CompletedRequiresStateCheck)
    ));
}

fn task_json(checked: bool, completed_at: Option<&str>) -> serde_json::Value {
    use serde_json::{Value, json};
    let mut row = mock_api::task(TASK, Value::Null);
    row["user_id"] = json!(ACCOUNT);
    row["project_id"] = json!(PROJECT);
    row["checked"] = json!(checked);
    row["completed_at"] = json!(completed_at);
    row
}

const DETAIL: &str = "/api/v1/tasks/TaskA";

#[test]
fn individual_get_reconciles_incomplete_complete_reopened_and_completed_again() {
    let fixture = Fixture::new();
    let open = task_json(false, None);
    let first = "2026-10-01T08:30:00Z";
    let later = "2026-10-02T10:00:00Z";
    let (client, server) = mock_api::mock(vec![
        mock_api::reply("GET", DETAIL, open.clone()),
        mock_api::reply("GET", DETAIL, task_json(true, Some(first))),
        mock_api::reply("GET", DETAIL, open.clone()),
        mock_api::reply("GET", DETAIL, task_json(true, Some(later))),
    ]);
    let listed: Task = serde_json::from_value(open).unwrap();
    for (checked, timestamp, previous, expected) in [
        (false, None, Incomplete, Unchanged),
        (
            true,
            Some(first),
            Incomplete,
            CompleteNotion(expectation(Incomplete, Complete)),
        ),
        (
            false,
            None,
            Complete,
            Held(Hold::Reopened(CompletionSide::Todoist)),
        ),
        (
            true,
            Some(later),
            Incomplete,
            CompleteNotion(expectation(Incomplete, Complete)),
        ),
    ] {
        let detail = client.task_detail(PROJECT, TASK).unwrap();
        let tasks = [TodoistObservation::from_task_detail(
            &fixture.state.target,
            TASK,
            Ok(&detail),
            Read::Complete((!checked).then_some(&listed)),
            Children::Absent,
            true,
        )];
        let (task, _, _) = tasks[0].current.task_context().unwrap();
        assert_eq!(task.id, TASK);
        assert_eq!(task.completed_at, timestamp.map(|t| t.parse().unwrap()));
        let pages = [notion(
            PAGE,
            if previous == Complete {
                Complete
            } else {
                Incomplete
            },
        )];
        let baselines = [baseline(previous)];
        let mut input = fixture.input(&pages, &tasks, &baselines);
        input.todoist.history = if timestamp == Some(later) {
            Some(Read::Failed)
        } else {
            None
        };
        let plan = plan_completion(input).unwrap();
        assert_eq!(plan.entries[0].action, expected);
        assert_eq!(plan.history_window, None);
        assert_eq!(
            plan.history_failure,
            (timestamp == Some(later)).then_some(ReadFailure::Failed)
        );
    }
    server.finish();
}

#[test]
fn individual_get_conflicts_and_incomplete_active_reads_stay_unverified() {
    use serde_json::json;
    let fixture = Fixture::new();
    let mut wrong_parent = task_json(false, None);
    wrong_parent["parent_id"] = json!("ChangedParent");
    let (client, server) = mock_api::mock(vec![
        mock_api::reply("GET", DETAIL, task_json(true, Some(START))),
        mock_api::reply("GET", DETAIL, task_json(false, None)),
        mock_api::reply("GET", DETAIL, task_json(true, None)),
        mock_api::reply("GET", DETAIL, task_json(false, Some(START))),
        mock_api::reply("GET", DETAIL, wrong_parent),
        mock_api::reply("GET", DETAIL, task_json(true, Some(START))),
        mock_api::respond("GET", DETAIL, 403, "", String::new(), |_| {}),
    ]);
    let observations = [
        (Read::Complete(Some(&fixture.task)), Observation::Conflict),
        (Read::Complete(None), Observation::Conflict),
        (Read::Complete(None), Observation::Conflict),
        (Read::Complete(None), Observation::Conflict),
        (Read::Complete(Some(&fixture.task)), Observation::Conflict),
        (
            Read::Incomplete,
            Observation::ReadFailed(ReadFailure::Incomplete),
        ),
        (
            Read::Complete(None),
            Observation::ReadFailed(ReadFailure::Failed),
        ),
    ];
    for (list, expected) in observations {
        let detail = client.task_detail(PROJECT, TASK);
        let observation = TodoistObservation::from_task_detail(
            &fixture.state.target,
            TASK,
            detail.as_ref().map_err(|e| *e),
            list,
            Children::Absent,
            true,
        );
        assert_eq!(observe_todoist(Some(&observation.current), false), expected);
    }
    server.finish();
}

#[test]
fn missing_wrong_identity_and_moved_tasks_are_not_completion_evidence() {
    use serde_json::json;
    let fixture = Fixture::new();
    let mut moved = task_json(false, None);
    let unchanged_update = moved["updated_at"].clone();
    moved["project_id"] = json!("MoveDestination");
    assert_eq!(moved["updated_at"], unchanged_update);
    let mut deleted = task_json(true, Some(START));
    deleted["is_deleted"] = json!(true);
    let mut wrong_id = task_json(true, Some(START));
    wrong_id["id"] = json!("OtherTask");
    let mut wrong_account = task_json(true, Some(START));
    wrong_account["user_id"] = json!("OtherAccount");
    let (client, server) = mock_api::mock(vec![
        mock_api::respond("GET", DETAIL, 404, "", String::new(), |_| {}),
        mock_api::reply("GET", DETAIL, moved),
        mock_api::reply("GET", DETAIL, deleted),
        mock_api::reply("GET", DETAIL, wrong_id),
        mock_api::reply("GET", DETAIL, wrong_account),
        mock_api::respond(
            "GET",
            DETAIL,
            206,
            "",
            task_json(true, Some(START)).to_string(),
            |_| {},
        ),
    ]);
    for expected in [
        Observation::HistoryOnly(Unknown::NotFound),
        Observation::OutOfScope(OutOfScope::Moved),
        Observation::OutOfScope(OutOfScope::Deleted),
        Observation::Conflict,
        Observation::Conflict,
        Observation::ReadFailed(ReadFailure::Failed),
    ] {
        let detail = client.task_detail(PROJECT, TASK);
        if expected == Observation::OutOfScope(OutOfScope::Moved) {
            assert!(detail.as_ref().unwrap().task.is_none());
        }
        let tasks = [TodoistObservation::from_task_detail(
            &fixture.state.target,
            TASK,
            detail.as_ref().map_err(|e| *e),
            Read::Complete(None),
            Children::Absent,
            true,
        )];
        assert_eq!(observe_todoist(Some(&tasks[0].current), true), expected);
    }
    server.finish();
}

#[test]
fn recurrence_or_unverified_hierarchy_holds_automatic_completion() {
    use serde_json::json;
    let fixture = Fixture::new();
    let mut recurring = task_json(false, None);
    recurring["due"] = json!({"date":"2026-11-01","is_recurring":true});
    let listed_recurring: Task = serde_json::from_value(recurring.clone()).unwrap();
    let mut recurring_completed = recurring.clone();
    recurring_completed["checked"] = json!(true);
    recurring_completed["completed_at"] = json!(START);
    let root_completed = task_json(true, Some(START));
    let mut child_completed = root_completed.clone();
    child_completed["parent_id"] = json!("ParentTask");
    let (client, server) = mock_api::mock(vec![
        mock_api::reply("GET", DETAIL, recurring),
        mock_api::reply("GET", DETAIL, recurring_completed),
        mock_api::reply("GET", DETAIL, root_completed.clone()),
        mock_api::reply("GET", DETAIL, child_completed),
        mock_api::reply("GET", DETAIL, root_completed),
    ]);
    for (list, children, notion_state, due_state, hold) in [
        (
            Some(&listed_recurring),
            Children::Absent,
            Complete,
            Some(Incomplete),
            Hold::RecurringTask,
        ),
        (
            None,
            Children::Absent,
            Incomplete,
            None,
            Hold::TodoistObservation,
        ),
        (
            None,
            Children::Present,
            Incomplete,
            Some(Complete),
            Hold::UnverifiedStructure,
        ),
        (
            None,
            Children::Absent,
            Incomplete,
            Some(Complete),
            Hold::UnverifiedStructure,
        ),
        (
            None,
            Children::Unknown,
            Incomplete,
            Some(Complete),
            Hold::UnverifiedStructure,
        ),
    ] {
        let detail = client.task_detail(PROJECT, TASK).unwrap();
        let tasks = [TodoistObservation::from_task_detail(
            &fixture.state.target,
            TASK,
            Ok(&detail),
            Read::Complete(list),
            children,
            true,
        )];
        let plan = plan_completion(fixture.input(
            &[notion(PAGE, notion_state)],
            &tasks,
            &[baseline(Incomplete)],
        ))
        .unwrap();
        assert_eq!(plan.entries[0].action, Held(hold));
        assert_eq!(
            due_state,
            match plan.entries[0].todoist {
                Observation::Confirmed { state, .. } => Some(state),
                _ => None,
            }
        );
    }
    server.finish();
}
