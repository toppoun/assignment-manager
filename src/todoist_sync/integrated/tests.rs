use chrono::Utc;

use crate::{
    notion::{AssignmentReadProperties, NotionCompletionTarget},
    todoist::{TaskDetail, TodoistError},
    todoist_sync::{
        completion::{
            Children, CompletionLimits, CompletionSide, CompletionState, Hold, NotionCurrent,
            NotionObservation, Observation, OutOfScope, Read, ReadFailure, Unknown,
        },
        integrated::*,
        state::{
            CompletionApproval, CompletionOperation, CompletionReadback, IntegratedState,
            IntentOperation, IntentState, StateStore, StateWriter,
        },
    },
};

use super::*;
use CompletionState::{Complete, Incomplete};
use IntegratedAction::*;

const OPEN: &str = "open";
const IN_PROGRESS: &str = "in-progress";
const DONE: &str = "done";
const SECOND_DONE: &str = "second-done";

fn at(hour: u32) -> DateTime<Utc> {
    format!("2026-11-28T{hour:02}:00:00Z").parse().unwrap()
}

fn notion_page(n: usize, title: &str, option: &str) -> NotionAssignmentPage {
    NotionAssignmentPage {
        status: Some(NotionReadOption {
            id: option.into(),
            name: option.into(),
        }),
        completed: Some(matches!(option, DONE | SECOND_DONE)),
        ..page(n, title)
    }
}

fn completed(task: &Task) -> Task {
    Task {
        checked: true,
        completed_at: Some(at(3)),
        ..task.clone()
    }
}

fn detail(task_id: &str, task: Option<Task>) -> TaskDetail {
    TaskDetail {
        account_id: ACCOUNT.into(),
        project_id: PROJECT.into(),
        task_id: task_id.into(),
        task,
    }
}

fn read(detail: &TaskDetail) -> TodoistDetailObservation<'_> {
    TodoistDetailObservation {
        task_id: &detail.task_id,
        detail: Ok(detail),
        children: Children::Absent,
        section_verified: true,
    }
}

struct Fixture {
    scenario: Scenario,
    properties: AssignmentReadProperties,
    writer: NotionCompletionTarget,
}

impl Fixture {
    fn new(scenario: Scenario) -> Self {
        Self {
            scenario,
            properties: AssignmentReadProperties {
                status: "status-id".into(),
                priority: "priority-id".into(),
                notes: "notes-id".into(),
                completed_status_ids: vec![DONE.into(), SECOND_DONE.into()],
                incomplete_status_ids: vec![OPEN.into(), IN_PROGRESS.into()],
            },
            writer: NotionCompletionTarget {
                data_source_id: SOURCE.into(),
                parent_database_id: id(50),
                writer_bot_id: id(51),
                status_property_id: "status-id".into(),
                complete_option_id: DONE.into(),
            },
        }
    }

    fn bound(option: &str) -> Self {
        Self::new(Scenario::bound(notion_page(1, "改題", option)))
    }

    fn local(
        &self,
        baseline: Option<CompletionState>,
        configure: impl FnOnce(&StateWriter),
    ) -> IntegratedState {
        let dir = tempfile::tempdir().unwrap();
        let target = &self.scenario.target;
        StateStore::initialize(dir.path(), target).unwrap();
        let store = StateStore::open_writer(dir.path(), target).unwrap();
        for binding in &self.scenario.state.bindings {
            let mut original = task(&binding.task_id, 1, "元の課題");
            original
                .content
                .clone_from(binding.managed.content.as_ref().unwrap());
            store
                .link_verified(&binding.page_id, &original, at(0))
                .unwrap();
            if let Some(state) = baseline {
                let (row, observed, option_id) = match state {
                    Incomplete => (Some(&original), original.clone(), OPEN),
                    Complete => (
                        None,
                        Task {
                            completed_at: Some(at(1)),
                            ..completed(&original)
                        },
                        DONE,
                    ),
                };
                let task_detail = detail(&original.id, Some(observed));
                store
                    .agree_completion(CompletionReadback {
                        target,
                        notion: NotionObservation {
                            page_id: &binding.page_id,
                            current: NotionCurrent::Status { state, option_id },
                        },
                        notion_observed_at: at(2),
                        todoist_task_id: &original.id,
                        todoist_detail: Ok(&task_detail),
                        todoist_detail_observed_at: at(2),
                        todoist_active_entry: Read::Complete(row),
                        todoist_active_observed_at: at(2),
                        children: Children::Absent,
                        section_verified: true,
                    })
                    .unwrap();
            }
        }
        configure(&store);
        drop(store);
        let mut snapshot = StateStore::open_read_only(dir.path(), target)
            .unwrap()
            .integrated_plan_state()
            .unwrap();
        // The metadata tests use synthetic previously managed values for the same bindings.
        for binding in &mut snapshot.state.bindings {
            let original = self
                .scenario
                .state
                .bindings
                .iter()
                .find(|b| b.page_id == binding.page_id)
                .unwrap();
            binding.managed = ManagedFields {
                content: original.managed.content.clone(),
                description_line: original.managed.description_line.clone(),
                ..ManagedFields::default()
            };
        }
        snapshot
    }

    fn input<'a>(
        &'a self,
        local: &'a IntegratedState,
        details: &'a [TodoistDetailObservation<'a>],
    ) -> IntegratedPlanInput<'a> {
        let plan = self.scenario.input();
        IntegratedPlanInput {
            target: plan.target,
            notion: plan.notion,
            todoist: plan.todoist,
            todoist_details: details,
            history: None,
            local,
            settings: plan.settings,
            notion_properties: &self.properties,
            notion_completion_target: Some(&self.writer),
            limits: IntegratedLimits {
                metadata: plan.limits,
                completion: CompletionLimits {
                    to_todoist: 10,
                    to_notion: 10,
                },
            },
        }
    }

    fn plan(
        &self,
        local: &IntegratedState,
        details: &[TodoistDetailObservation<'_>],
    ) -> IntegratedPlan {
        plan_integrated(self.input(local, details)).unwrap()
    }
}

#[test]
fn creates_only_valid_unlinked_notion_pages_and_leaves_manual_tasks_unbound() {
    let mut scenario = Scenario::new(vec![
        notion_page(1, "新規", OPEN),
        notion_page(2, "対象外", DONE),
        notion_page(3, " ", OPEN),
        notion_page(4, "未分類", "unknown"),
    ]);
    scenario.tasks.push(task("Manual", 1, "新規"));
    let fixture = Fixture::new(scenario);
    let local = fixture.local(None, |_| {});
    let plan = fixture.plan(&local, &[]);
    assert_eq!(plan.entries.len(), 4);
    assert_eq!(plan.active_tasks, 1);
    assert!(matches!(&plan.entries[0].action, CreateTodoist(fields) if fields.content == "新規"));
    assert_eq!(plan.entries[0].task_id, None);
    assert_eq!(
        plan.entries[0].action.approval_scope(),
        Some(ApprovalScope::MetadataWrite)
    );
    assert_eq!(
        plan.entries[1].action,
        Skipped(SkipReason::CompletedUnlinked)
    );
    assert_eq!(
        plan.entries[2].action,
        Held(IntegratedHold::Metadata(HoldReason::EmptyTitle))
    );
    assert_eq!(
        plan.entries[3].action,
        Held(IntegratedHold::Metadata(HoldReason::CompletionUnknown))
    );
}

#[test]
fn metadata_requires_unchanged_open_agreement_and_uses_the_active_list() {
    let mut fixture = Fixture::bound(OPEN);
    let local = fixture.local(Some(Incomplete), |_| {});
    let plan = fixture.plan(&local, &[]);
    let entry = &plan.entries[0];
    let UpdateTodoist(update) = &entry.action else {
        panic!("{entry:?}")
    };
    assert_eq!(update.content.as_ref().unwrap().before, "元の課題");
    assert_eq!(update.content.as_ref().unwrap().after, "改題");
    assert_eq!(
        entry.action.approval_scope(),
        Some(ApprovalScope::MetadataWrite)
    );
    let todoist = entry.todoist.as_ref().unwrap();
    assert!(!todoist.detail_supplied);
    assert!(todoist.detail_reasons.is_empty());

    fixture.scenario.tasks[0].content = "手動で変更".into();
    let plan = fixture.plan(&local, &[]);
    assert_eq!(plan.entries[0].action, Held(IntegratedHold::MetadataFields));
    assert_eq!(
        plan.entries[0].held_fields[0].reason,
        FieldHoldReason::TodoistEdited
    );
}

#[test]
fn each_completion_direction_selects_only_the_completion_action() {
    let mut fixture = Fixture::bound(DONE);
    let local = fixture.local(Some(Incomplete), |_| {});
    let active = detail("TaskA", Some(fixture.scenario.tasks[0].clone()));
    let plan = fixture.plan(&local, &[read(&active)]);
    let entry = &plan.entries[0];
    assert!(matches!(entry.action, CompleteTodoist(expected)
        if expected.before.notion == Complete && expected.before.todoist == Incomplete
            && expected.after.todoist == Complete));
    assert_eq!(
        entry.action.approval_scope(),
        Some(ApprovalScope::CompleteTodoist)
    );
    assert_eq!(
        entry.todoist.as_ref().unwrap().detail_reasons,
        [DetailReason::CompletionOrReopen]
    );

    fixture.scenario.notion.assignments[0] = notion_page(1, "改題", OPEN);
    let done = detail("TaskA", Some(completed(&fixture.scenario.tasks.remove(0))));
    let plan = fixture.plan(&local, &[read(&done)]);
    let entry = &plan.entries[0];
    assert!(
        matches!(&entry.action, CompleteNotion { expectation, destination }
        if expectation.before.notion == Incomplete && expectation.before.todoist == Complete
            && expectation.after.notion == Complete && destination.complete_option_id == DONE)
    );
    assert_eq!(
        entry.action.approval_scope(),
        Some(ApprovalScope::CompleteNotion)
    );
    assert_eq!(entry.todoist.as_ref().unwrap().completed_at, Some(at(3)));
    let reads = [read(&done)];
    let input = IntegratedPlanInput {
        notion_completion_target: None,
        ..fixture.input(&local, &reads)
    };
    assert_eq!(
        plan_integrated(input).unwrap().entries[0].action,
        Held(IntegratedHold::NotionCompletionTargetMissing)
    );
}

#[test]
fn integrated_planner_uses_the_full_active_hierarchy() {
    let mut fixture = Fixture::bound(DONE);
    let local = fixture.local(Some(Incomplete), |_| {});
    let active = detail("TaskA", Some(fixture.scenario.tasks[0].clone()));
    for children in [Children::Unknown, Children::NoActiveDescendants] {
        let plan = fixture.plan(
            &local,
            &[TodoistDetailObservation {
                children,
                ..read(&active)
            }],
        );
        assert!(matches!(plan.entries[0].action, CompleteTodoist(_)));
    }

    let mut orphan = task("Orphan", 3, "子");
    orphan.parent_id = Some("MissingAncestor".into());
    fixture.scenario.tasks.push(orphan);
    let plan = fixture.plan(&local, &[read(&active)]);
    assert_eq!(
        plan.entries[0].action,
        Held(IntegratedHold::Completion(Hold::UnverifiedStructure))
    );
}

#[test]
fn parent_child_recurring_and_unverified_section_hold_completion() {
    for reason in [
        Hold::HasParent,
        Hold::HasChildren,
        Hold::RecurringTask,
        Hold::UnverifiedStructure,
    ] {
        let mut fixture = Fixture::bound(DONE);
        let local = fixture.local(Some(Incomplete), |_| {});
        match reason {
            Hold::HasParent => fixture.scenario.tasks[0].parent_id = Some("ManualParent".into()),
            Hold::HasChildren => {
                let mut child = task("ManualChild", 3, "子");
                child.parent_id = Some("TaskA".into());
                fixture.scenario.tasks.push(child);
            }
            Hold::RecurringTask => {
                let mut recurring = due(DueDate::DateOnly(date())).unwrap();
                recurring.is_recurring = true;
                fixture.scenario.tasks[0].due = Some(recurring);
            }
            Hold::UnverifiedStructure => {
                fixture.scenario.tasks[0].section_id = Some("SectionA".into())
            }
            _ => unreachable!(),
        }
        let active = detail("TaskA", Some(fixture.scenario.tasks[0].clone()));
        let plan = fixture.plan(
            &local,
            &[TodoistDetailObservation {
                section_verified: false,
                ..read(&active)
            }],
        );
        assert_eq!(plan.entries.len(), 1);
        assert_eq!(
            plan.entries[0].action,
            Held(IntegratedHold::Completion(reason))
        );
    }
}

#[test]
fn missing_baseline_needs_detail_and_only_equal_states_initialize_it() {
    let mut fixture = Fixture::bound(OPEN);
    let local = fixture.local(None, |_| {});
    let plan = fixture.plan(&local, &[]);
    let entry = &plan.entries[0];
    assert_eq!(
        entry.action,
        Held(IntegratedHold::Completion(Hold::TodoistObservation))
    );
    assert_eq!(
        entry.todoist.as_ref().unwrap().detail_reasons,
        [DetailReason::MissingBaseline]
    );
    let active = detail("TaskA", Some(fixture.scenario.tasks[0].clone()));
    let plan = fixture.plan(&local, &[read(&active)]);
    assert!(
        matches!(&plan.entries[0].action, InitializeBaseline(agreement)
        if agreement.state == Incomplete && agreement.notion_option_id == OPEN)
    );

    fixture.scenario.notion.assignments[0] = notion_page(1, "改題", DONE);
    assert_eq!(
        fixture.plan(&local, &[read(&active)]).entries[0].action,
        Held(IntegratedHold::Completion(Hold::MissingBaseline))
    );
    let done = detail("TaskA", Some(completed(&fixture.scenario.tasks.remove(0))));
    let plan = fixture.plan(&local, &[read(&done)]);
    assert!(
        matches!(&plan.entries[0].action, InitializeBaseline(agreement)
        if agreement.state == Complete && agreement.todoist_completed_at == Some(at(3)))
    );
}

#[test]
fn agreement_changes_and_reopen_conflicts_precede_metadata() {
    let mut fixture = Fixture::bound(OPEN);
    let open = fixture.local(Some(Incomplete), |_| {});
    let closed = fixture.local(Some(Complete), |_| {});
    let active = detail("TaskA", Some(fixture.scenario.tasks[0].clone()));
    let plan = fixture.plan(&closed, &[read(&active)]);
    assert!(matches!(&plan.entries[0].action, UpdateBaseline(change)
        if change.before.state == Complete && change.after.state == Incomplete));
    fixture.scenario.notion.assignments[0] = notion_page(1, "改題", DONE);
    assert_eq!(
        fixture.plan(&closed, &[read(&active)]).entries[0].action,
        Held(IntegratedHold::Completion(Hold::Reopened(
            CompletionSide::Todoist
        )))
    );

    let done = detail("TaskA", Some(completed(&fixture.scenario.tasks.remove(0))));
    let plan = fixture.plan(&open, &[read(&done)]);
    assert!(matches!(&plan.entries[0].action, UpdateBaseline(change)
        if change.before.state == Incomplete && change.after.state == Complete));
    assert_eq!(
        fixture.plan(&closed, &[read(&done)]).entries[0].action,
        Unchanged
    );
    fixture.scenario.notion.assignments[0] = notion_page(1, "改題", OPEN);
    assert_eq!(
        fixture.plan(&closed, &[read(&done)]).entries[0].action,
        Held(IntegratedHold::Completion(Hold::Reopened(
            CompletionSide::Notion
        )))
    );
}

#[test]
fn missing_deleted_moved_and_failed_details_never_create_again() {
    let mut fixture = Fixture::bound(OPEN);
    let local = fixture.local(Some(Incomplete), |_| {});
    let mut deleted = fixture.scenario.tasks.remove(0);
    deleted.is_deleted = true;
    let deleted = detail("TaskA", Some(deleted));
    let moved = detail("TaskA", None);
    for (result, observation) in [
        (Ok(&deleted), Observation::OutOfScope(OutOfScope::Deleted)),
        (Ok(&moved), Observation::OutOfScope(OutOfScope::Moved)),
        (
            Err(TodoistError::NotFound),
            Observation::Unknown(Unknown::NotFound),
        ),
        (
            Err(TodoistError::Timeout),
            Observation::ReadFailed(ReadFailure::Failed),
        ),
    ] {
        let plan = fixture.plan(
            &local,
            &[TodoistDetailObservation {
                detail: result,
                ..read(&moved)
            }],
        );
        let entry = &plan.entries[0];
        assert_eq!(
            entry.action,
            Held(IntegratedHold::Completion(Hold::TodoistObservation))
        );
        assert_eq!(entry.todoist.as_ref().unwrap().current, observation);
        assert_eq!(
            entry.todoist.as_ref().unwrap().detail_reasons,
            [DetailReason::MissingFromActiveList]
        );
    }
    let plan = fixture.plan(&local, &[]);
    assert_eq!(
        plan.entries[0].todoist.as_ref().unwrap().current,
        Observation::ReadFailed(ReadFailure::Incomplete)
    );
}

#[test]
fn incomplete_shared_reads_and_contradictory_detail_block_writes() {
    let fixture = Fixture::bound(OPEN);
    let local = fixture.local(Some(Incomplete), |_| {});
    let input = fixture.input(&local, &[]);
    assert_eq!(
        plan_integrated(IntegratedPlanInput {
            notion: None,
            ..input
        }),
        Err(IntegratedPlanError::Metadata(PlanError::IncompleteNotion))
    );
    let input = fixture.input(&local, &[]);
    assert_eq!(
        plan_integrated(IntegratedPlanInput {
            todoist: None,
            ..input
        }),
        Err(IntegratedPlanError::Metadata(PlanError::IncompleteTodoist))
    );
    let mut edited = fixture.scenario.tasks[0].clone();
    edited.content = "GET で異なるタイトル".into();
    let edited = detail("TaskA", Some(edited));
    let done = detail("TaskA", Some(completed(&fixture.scenario.tasks[0])));
    for conflicting in [&edited, &done] {
        let plan = fixture.plan(&local, &[read(conflicting)]);
        assert_eq!(
            plan.entries[0].action,
            Held(IntegratedHold::Completion(Hold::TodoistObservation))
        );
        let evidence = plan.entries[0].todoist.as_ref().unwrap();
        assert_eq!(evidence.current, Observation::Conflict);
        assert_eq!(
            evidence.detail_reasons,
            [DetailReason::UncertainCurrentState]
        );
    }
}

#[test]
fn both_persisted_intent_types_take_priority_with_their_own_approval_scope() {
    let mut fixture = Fixture::bound(OPEN);
    fixture
        .scenario
        .notion
        .assignments
        .push(notion_page(2, "作成候補", OPEN));
    let row = &fixture.scenario.tasks[0];
    let active = detail(&row.id, Some(row.clone()));
    let local = fixture.local(Some(Incomplete), |store| {
        let metadata = fixture.scenario.plan();
        store
            .prepare(
                &id(2),
                &id(70),
                IntentOperation::Create {
                    temp_id: id(71),
                    fields: create(&metadata.entries[1]).clone(),
                },
                at(3),
            )
            .unwrap();
        store
            .prepare_completion(
                &id(72),
                CompletionOperation::ToTodoist,
                CompletionApproval {
                    version: 1,
                    plan_hash: "a".repeat(64),
                },
                CompletionReadback {
                    target: &fixture.scenario.target,
                    notion: NotionObservation {
                        page_id: &id(1),
                        current: NotionCurrent::Status {
                            state: Complete,
                            option_id: DONE,
                        },
                    },
                    notion_observed_at: at(3),
                    todoist_task_id: &row.id,
                    todoist_detail: Ok(&active),
                    todoist_detail_observed_at: at(3),
                    todoist_active_entry: Read::Complete(Some(row)),
                    todoist_active_observed_at: at(3),
                    children: Children::Absent,
                    section_verified: true,
                },
                at(4),
            )
            .unwrap();
    });
    let plan = fixture.plan(&local, &[read(&active)]);
    assert!(matches!(&plan.entries[0].action, Recover(intent)
        if intent.uuid == id(72) && intent.state == IntentState::Prepared
            && matches!(intent.operation, RecoveryOperation::Completion { intent: CompletionOperation::ToTodoist, .. })));
    assert_eq!(
        plan.entries[0].action.approval_scope(),
        Some(ApprovalScope::TodoistCompletionRecovery)
    );
    assert_eq!(
        plan.entries[0].todoist.as_ref().unwrap().detail_reasons,
        [DetailReason::UnresolvedOperation]
    );
    assert!(matches!(&plan.entries[1].action, Recover(intent)
        if intent.uuid == id(70) && matches!(intent.operation, RecoveryOperation::Metadata { .. })));
    assert_eq!(
        plan.entries[1].action.approval_scope(),
        Some(ApprovalScope::MetadataRecovery)
    );

    fixture.scenario.notion.assignments.clear();
    assert_eq!(
        fixture.plan(&local, &[]).entries[1].action,
        plan.entries[1].action
    );
}

#[test]
fn selected_operations_count_against_independent_limits_without_trimming() {
    let mut scenario = Scenario::new(vec![
        notion_page(1, "改題", OPEN),
        notion_page(2, "完了した", DONE),
        notion_page(3, "改題", OPEN),
        notion_page(4, "新規", OPEN),
    ]);
    scenario.state.bindings = vec![
        binding(1, "TaskA", "旧"),
        binding(2, "TaskB", "旧"),
        binding(3, "TaskC", "旧"),
    ];
    scenario.tasks = vec![task("TaskA", 1, "旧"), task("TaskB", 2, "旧")];
    scenario
        .tasks
        .extend((0..298).map(|n| task(&format!("Manual{n}"), 5, "手動")));
    let mut fixture = Fixture::new(scenario);
    let mut local = fixture.local(Some(Incomplete), |_| {});
    let active = detail("TaskB", Some(fixture.scenario.tasks[1].clone()));
    let mut complete = detail("TaskC", Some(completed(&task("TaskC", 3, "旧"))));
    fn plan(
        fixture: &Fixture,
        local: &IntegratedState,
        reads: &[TodoistDetailObservation<'_>],
    ) -> IntegratedPlan {
        plan_integrated(IntegratedPlanInput {
            limits: IntegratedLimits {
                metadata: ChangeLimits {
                    create: 0,
                    update: 0,
                },
                completion: CompletionLimits {
                    to_todoist: 0,
                    to_notion: 0,
                },
            },
            ..fixture.input(local, reads)
        })
        .unwrap()
    }
    let original = plan(&fixture, &local, &[read(&active), read(&complete)]);
    assert!(!original.within_limits());
    assert_eq!(
        original.exceeded_metadata_limits,
        [
            ExceededLimit::Create {
                planned: 1,
                limit: 0
            },
            ExceededLimit::Update {
                planned: 1,
                limit: 0
            },
            ExceededLimit::ProjectCapacity {
                active: 300,
                planned_creates: 1,
                limit: 300
            },
        ]
    );
    assert_eq!(original.exceeded_completion_limits.len(), 2);
    assert!(matches!(original.entries[0].action, UpdateTodoist(_)));
    assert!(matches!(original.entries[1].action, CompleteTodoist(_)));
    assert!(matches!(original.entries[2].action, CompleteNotion { .. }));
    assert!(matches!(original.entries[3].action, CreateTodoist(_)));

    fixture.scenario.notion.assignments.reverse();
    fixture.scenario.tasks.reverse();
    local.state.bindings.reverse();
    local.baselines.reverse();
    for page in &mut fixture.scenario.notion.assignments {
        page.last_edited_time = at(4);
    }
    for row in &mut fixture.scenario.tasks {
        row.updated_at = Some(at(4));
    }
    let reordered = plan(&fixture, &local, &[read(&complete), read(&active)]);
    assert_eq!(original, reordered);

    complete.task.as_mut().unwrap().completed_at = Some(at(6));
    let changed = plan(&fixture, &local, &[read(&complete), read(&active)]);
    assert_ne!(changed.entries[2], original.entries[2]);
    fixture.writer.complete_option_id = SECOND_DONE.into();
    let changed_option = plan(&fixture, &local, &[read(&complete), read(&active)]);
    assert_ne!(changed.entries[2], changed_option.entries[2]);
}

#[path = "dormancy_tests.rs"]
mod dormancy_tests;
