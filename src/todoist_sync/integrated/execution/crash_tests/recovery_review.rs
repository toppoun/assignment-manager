use std::cell::Cell;

use chrono::TimeDelta;

use crate::todoist_sync::{
    LabelChange, UpdateFields,
    completion::{
        CompletionApplyError, CompletionSide, NotionCompletionInput, NotionRecoveryAction,
        TodoistCompletionInput, TodoistRecoveryAction, preview_notion_completion,
        preview_todoist_completion,
    },
    integrated::IntegratedLimits,
    state::{CompletionApproval, CompletionOperation},
};

use super::*;

#[path = "isolation_tests.rs"]
mod isolation_tests;

#[path = "restore_tests.rs"]
mod restore_tests;

const EXTRA: &str = "00000000-0000-4000-8000-000000000008";
const HEALTHY: &str = "00000000-0000-4000-8000-000000000009";
const NORMAL: IntegratedLimits = IntegratedLimits {
    metadata: ChangeLimits {
        create: 5,
        update: 5,
    },
    completion: CompletionLimits {
        to_todoist: 5,
        to_notion: 5,
    },
};

fn id(number: u16) -> String {
    format!("00000000-0000-4000-8000-{number:012x}")
}

fn case(rows: Vec<Value>) -> Case {
    Case::new(
        Scenario::new(),
        rows,
        WriteDirections {
            metadata: true,
            to_todoist: true,
            to_notion: true,
        },
    )
}

fn with_input<T>(
    case: &Case,
    limits: IntegratedLimits,
    run: impl FnOnce(IntegratedApplyInput<'_>) -> T,
) -> T {
    let (notion, writer_client, todoist) = case.server.clients();
    let scenario = &case.scenario;
    let writer = NotionCompletionWriter::new(
        &writer_client,
        NotionCompletionTarget {
            data_source_id: scenario.target.notion_data_source_id.clone(),
            parent_database_id: PARENT.into(),
            writer_bot_id: OTHER_BOT.into(),
            status_property_id: "private".into(),
            complete_option_id: "done".into(),
        },
    )
    .unwrap();
    let properties = snapshot::read_properties();
    run(IntegratedApplyInput {
        metadata: ApplyInput {
            notion: &notion,
            notion_target: &scenario.notion_target,
            notion_properties: &properties,
            todoist: &todoist,
            state_directory: scenario.directory.path(),
            target: &scenario.target,
            settings: &scenario.settings,
            limits: limits.metadata,
        },
        notion_writer: Some(&writer),
        safety: None,
        completion_limits: limits.completion,
        review_policy: Some(ReviewPolicy {
            reader_bot_id: BOT,
            notion_completion_target: Some(writer.target()),
            directions: case.directions,
        }),
        budget: Default::default(),
    })
}

fn clock(start: DateTime<Utc>) -> impl Fn() -> DateTime<Utc> {
    let next = Cell::new(start);
    move || {
        let at = next.get();
        next.set(at + TimeDelta::milliseconds(1));
        at
    }
}

fn create(page: &str, number: u16) -> IntentOperation {
    IntentOperation::Create {
        temp_id: id(number + 100),
        fields: fields(page, TITLE),
    }
}

fn save_metadata(
    case: &Case,
    page: &str,
    number: u16,
    operation: IntentOperation,
    state: IntentState,
) {
    let writer = case.scenario.writer();
    let uuid = id(number);
    writer.prepare(page, &uuid, operation, time()).unwrap();
    if state == IntentState::Unknown || state == IntentState::NeedsReview {
        writer.mark_possible_send(&uuid, time()).unwrap();
        writer.mark_unknown(&uuid).unwrap();
        if state == IntentState::NeedsReview {
            writer.require_review(&uuid).unwrap();
        }
    } else {
        assert_eq!(state, IntentState::Prepared);
    }
}

// Seed the same durable receipt and task as the normal create path. The
// confirmation and baseline can be left pending for the readback control.
fn seed_task(case: &Case, page: &str, number: u16, confirm: bool) -> String {
    let task_id = format!("Task{number}");
    let uuid = id(number);
    let mut json = todoist_mock::task(&task_id, Value::Null);
    json["content"] = json!(TITLE);
    json["description"] = json!(link(page));
    json["labels"] = json!([]);
    let task: Task = serde_json::from_value(json.clone()).unwrap();
    let writer = case.scenario.writer();
    writer
        .prepare(page, &uuid, create(page, number), time())
        .unwrap();
    writer.mark_possible_send(&uuid, time()).unwrap();
    writer
        .record_remote_success(
            &CommandResult {
                uuid: uuid.clone(),
                outcome: CommandOutcome::Created {
                    task_id: task_id.clone(),
                },
            },
            time(),
        )
        .unwrap();
    if confirm {
        writer.confirm_readback(&uuid, &task, time()).unwrap();
        let detail = TaskDetail {
            account_id: ACCOUNT.into(),
            project_id: PROJECT.into(),
            task_id: task_id.clone(),
            task: Some(task),
        };
        writer
            .agree_completion(readback(
                &case.scenario.target,
                page,
                &detail,
                false,
                time(),
            ))
            .unwrap();
    }
    case.scenario
        .remote
        .lock()
        .unwrap()
        .tasks
        .insert(task_id.clone(), json);
    task_id
}

fn readback<'a>(
    target: &'a SyncTarget,
    page: &'a str,
    detail: &'a TaskDetail,
    notion_done: bool,
    at: DateTime<Utc>,
) -> CompletionReadback<'a> {
    let task = detail.task.as_ref().unwrap();
    CompletionReadback {
        target,
        notion: NotionObservation {
            page_id: page,
            current: NotionCurrent::Status {
                state: if notion_done {
                    CompletionState::Complete
                } else {
                    CompletionState::Incomplete
                },
                option_id: if notion_done { "done" } else { "todo" },
            },
        },
        notion_observed_at: at,
        todoist_task_id: &task.id,
        todoist_detail: Ok(detail),
        todoist_detail_observed_at: at,
        todoist_active_entry: Read::Complete((!task.checked).then_some(task)),
        todoist_active_observed_at: at,
        children: if task.checked {
            Children::VerifiedCompleteHierarchy
        } else {
            Children::NoActiveDescendants
        },
        section_verified: true,
    }
}

fn seed_completion(
    case: &Case,
    page: &str,
    task_id: &str,
    number: u16,
    direction: CompletionSide,
    legacy: bool,
    state: IntentState,
) {
    let to_notion = direction == CompletionSide::Notion;
    let task: Task =
        serde_json::from_value(case.scenario.remote.lock().unwrap().tasks[task_id].clone())
            .unwrap();
    let detail = TaskDetail {
        account_id: ACCOUNT.into(),
        project_id: PROJECT.into(),
        task_id: task_id.into(),
        task: Some(task),
    };
    let (operation, approval) = with_input(case, NORMAL, |input| {
        let metadata = input.metadata;
        if to_notion {
            let writer = input.notion_writer.unwrap();
            let target = writer.target();
            let proposal = preview_notion_completion(&NotionCompletionInput {
                writer,
                notion_properties: metadata.notion_properties,
                todoist: metadata.todoist,
                state_directory: metadata.state_directory,
                target: metadata.target,
                page_id: page,
            })
            .unwrap();
            (
                CompletionOperation::ToNotion {
                    parent_database_id: target.parent_database_id.clone(),
                    writer_bot_id: target.writer_bot_id.clone(),
                    property_id: target.status_property_id.clone(),
                    complete_option_id: target.complete_option_id.clone(),
                },
                proposal.approval,
            )
        } else {
            let proposal = preview_todoist_completion(&TodoistCompletionInput {
                notion: metadata.notion,
                notion_properties: metadata.notion_properties,
                todoist: metadata.todoist,
                state_directory: metadata.state_directory,
                target: metadata.target,
                page_id: page,
                safety: None,
            })
            .unwrap();
            (CompletionOperation::ToTodoist, proposal.approval)
        }
    });
    // A persisted v1 intent represents historical data. The normal sender
    // cannot create one today, and this test expects no send or readback.
    let approval = if legacy {
        CompletionApproval {
            version: 1,
            ..approval
        }
    } else {
        approval
    };
    let observed = time() + TimeDelta::minutes(10);
    let input = |at| readback(&case.scenario.target, page, &detail, !to_notion, at);
    let writer = case.scenario.writer();
    let uuid = id(number);
    writer
        .prepare_completion(
            &uuid,
            operation,
            approval,
            input(observed),
            observed + TimeDelta::seconds(1),
        )
        .unwrap();
    if state == IntentState::Unknown {
        writer
            .mark_completion_possible_send(
                &uuid,
                input(observed + TimeDelta::seconds(2)),
                observed + TimeDelta::seconds(3),
            )
            .unwrap();
        writer.mark_completion_unknown(&uuid).unwrap();
    } else {
        assert_eq!(state, IntentState::Prepared);
    }
}

fn complete_source(case: &Case, task_id: &str) {
    let mut remote = case.scenario.remote.lock().unwrap();
    let task = remote.tasks.get_mut(task_id).unwrap();
    task["checked"] = json!(true);
    task["completed_at"] = json!(time() + TimeDelta::minutes(5));
}

#[derive(Debug, Clone, Copy)]
enum Stalled {
    CreateDrift,
    UpdateWithoutReceipt,
    TodoistCompletion,
    NotionCompletion,
    Expired,
    ClockReversed,
    Legacy,
    Moved,
    Deleted,
    Reopened,
    NeedsReview,
}

fn stalled_fixture(stalled: Stalled) -> (Case, RecoveryDisposition, DateTime<Utc>, IntentState) {
    use CompletionApplyError::{ApprovalMismatch, ReadbackNotConfirmed, ReplaySafetyUnverified};
    use Stalled::*;
    let to_todoist = matches!(stalled, TodoistCompletion | Legacy);
    let case = case(vec![
        row(
            PAGE_A,
            if matches!(stalled, CreateDrift) {
                NEW_TITLE
            } else {
                TITLE
            },
            to_todoist,
        ),
        row(EXTRA, "正常な課題 A", false),
        row(HEALTHY, "正常な課題 B", false),
    ]);
    let mut now = time() + TimeDelta::hours(1);
    let mut state = IntentState::Unknown;
    let reason = match stalled {
        CreateDrift | Expired | ClockReversed | NeedsReview => {
            let reason = match stalled {
                CreateDrift => RecoveryHold::CurrentPlanDiffers,
                Expired => {
                    now = time() + TimeDelta::days(13);
                    RecoveryHold::ReplayExpired
                }
                ClockReversed => {
                    now = time() - TimeDelta::seconds(10);
                    RecoveryHold::InvalidClock
                }
                NeedsReview => {
                    state = IntentState::NeedsReview;
                    RecoveryHold::ManualReview
                }
                _ => unreachable!(),
            };
            save_metadata(&case, PAGE_A, 1, create(PAGE_A, 1), state);
            RecoveryDisposition::Metadata(RecoveryDecision::Hold(reason))
        }
        UpdateWithoutReceipt | Moved | Deleted => {
            let task = seed_task(&case, PAGE_A, 21, true);
            let mut changes = UpdateFields::default();
            let reason = if matches!(stalled, UpdateWithoutReceipt) {
                let labels = BTreeSet::from(["科目".into()]);
                changes.labels = Some(LabelChange {
                    value: Change {
                        before: BTreeSet::new(),
                        after: labels.clone(),
                    },
                    managed_after_confirmation: labels,
                });
                case.scenario
                    .remote
                    .lock()
                    .unwrap()
                    .tasks
                    .get_mut(&task)
                    .unwrap()["labels"] = json!(["科目"]);
                RecoveryHold::AfterObservedWithoutReceipt
            } else {
                changes.content = Some(Change {
                    before: TITLE.into(),
                    after: NEW_TITLE.into(),
                });
                let mut remote = case.scenario.remote.lock().unwrap();
                let task = remote.tasks.get_mut(&task).unwrap();
                if matches!(stalled, Moved) {
                    task["project_id"] = json!("OtherProject");
                } else {
                    task["is_deleted"] = json!(true);
                }
                RecoveryHold::CurrentPlanDiffers
            };
            save_metadata(
                &case,
                PAGE_A,
                1,
                IntentOperation::Update {
                    task_id: task,
                    changes: Box::new(changes),
                },
                state,
            );
            RecoveryDisposition::Metadata(RecoveryDecision::Hold(reason))
        }
        TodoistCompletion | NotionCompletion | Legacy | Reopened => {
            let task = seed_task(&case, PAGE_A, 21, true);
            if !to_todoist {
                complete_source(&case, &task);
            }
            let legacy = matches!(stalled, Legacy);
            if legacy {
                state = IntentState::Prepared;
            }
            let side = if to_todoist {
                CompletionSide::Todoist
            } else {
                CompletionSide::Notion
            };
            seed_completion(&case, PAGE_A, &task, 1, side, legacy, state);
            if matches!(stalled, Reopened) {
                let mut remote = case.scenario.remote.lock().unwrap();
                let task = remote.tasks.get_mut(&task).unwrap();
                task["checked"] = json!(false);
                task["completed_at"] = Value::Null;
            }
            if to_todoist {
                let reason = if legacy {
                    ApprovalMismatch
                } else {
                    ReplaySafetyUnverified
                };
                RecoveryDisposition::Todoist(TodoistRecoveryAction::Review(reason))
            } else {
                RecoveryDisposition::Notion(NotionRecoveryAction::Review(ReadbackNotConfirmed))
            }
        }
    };
    (case, reason, now, state)
}

#[test]
fn stalled_intents_retain_their_state_and_only_independent_creation_is_planned() {
    use Stalled::*;
    for stalled in [
        CreateDrift,
        UpdateWithoutReceipt,
        TodoistCompletion,
        NotionCompletion,
        Expired,
        ClockReversed,
        Legacy,
        Moved,
        Deleted,
        Reopened,
        NeedsReview,
    ] {
        let (case, reason, now, state) = stalled_fixture(stalled);
        let eligible_creates = matches!(
            stalled,
            UpdateWithoutReceipt | NotionCompletion | Legacy | Reopened
        );
        let database = case.scenario.directory.path().join(DATABASE_NAME);
        let before = fs::read(&database).unwrap();
        let mut last_hash = None;
        with_input(&case, NORMAL, |input| {
            for _ in 0..3 {
                let preview = preview_integrated_at(input, &clock(now)).unwrap();
                assert_eq!(
                    preview.phase,
                    if eligible_creates {
                        IntegratedPhase::NewWrites
                    } else {
                        IntegratedPhase::Recovery
                    },
                    "{stalled:?}"
                );
                assert_eq!(preview.selected_recovery, None);
                assert!(preview.within_limits());
                assert_eq!(
                    preview
                        .required_scopes
                        .contains(&ApprovalScope::MetadataWrite),
                    eligible_creates
                );
                assert_eq!(
                    preview.recovery,
                    BTreeMap::from([(PAGE_A.into(), reason)]),
                    "{stalled:?}"
                );
                let IntegratedAction::Recover(intent) = &preview.plan.entries[0].action else {
                    panic!("expected the stored intent");
                };
                assert_eq!(intent.state, state);
                assert!(preview.plan.entries[1..].iter().all(|entry| matches!(
                    entry.action,
                    IntegratedAction::CreateTodoist(_)
                ) == eligible_creates));
                let report = apply_integrated_at(
                    input,
                    &IntegratedApproval {
                        hash: preview.hash.clone(),
                        scopes: BTreeSet::new(),
                    },
                    &clock(now),
                );
                assert_eq!(
                    report.block,
                    Some(if eligible_creates {
                        IntegratedBlock::ApprovalMissing([ApprovalScope::MetadataWrite].into())
                    } else {
                        IntegratedBlock::RecoveryHeld
                    }),
                    "{stalled:?}"
                );
                assert!(report.repreview_required);
                assert_eq!(report.operations[0].status, IntegratedStatus::Held);
                assert!(report.operations[1..].iter().all(|entry| entry.status
                    == if eligible_creates {
                        IntegratedStatus::NotExecuted
                    } else {
                        IntegratedStatus::Held
                    }));
                if let Some(previous) = last_hash.replace(preview.hash.clone()) {
                    assert_eq!(previous, preview.hash);
                }
            }
        });
        assert_eq!(fs::read(database).unwrap(), before, "{stalled:?}");
        assert!(case.commands().is_empty());
        assert!(case.server.patch_log().is_empty());
        eprintln!(
            "{stalled:?}: no recovery selection, {reason:?}, state={state:?}, planned creates={eligible_creates}"
        );
    }
}

fn pending_except(case: &Case, excluded: &str) -> Vec<Value> {
    let state = case.scenario.read().integrated_plan_state().unwrap();
    state
        .metadata_intents
        .iter()
        .filter(|intent| intent.page_id() != excluded)
        .map(|intent| {
            json!([
                intent.uuid(),
                intent.state(),
                intent.command_json(),
                intent.first_possible_send_at(),
                intent.remote_success_at()
            ])
        })
        .chain(
            state
                .completion_intents
                .iter()
                .filter(|intent| intent.page_id() != excluded)
                .map(|intent| {
                    json!([
                        intent.uuid(),
                        intent.state(),
                        intent.operation(),
                        intent.approval(),
                        intent.before(),
                        intent.first_possible_send_at(),
                        intent.remote_success_at()
                    ])
                }),
        )
        .collect()
}

fn assert_readback_allowed(
    case: &Case,
    limits: IntegratedLimits,
    check: impl FnOnce(&IntegratedPreview),
) {
    let unaffected = pending_except(case, PAGE_A);
    with_input(case, limits, |input| {
        let now = clock(time() + TimeDelta::hours(1));
        let preview = preview_integrated_at(input, &now).unwrap();
        assert_eq!(preview.phase, IntegratedPhase::Recovery);
        assert_eq!(preview.selected_recovery.as_deref(), Some(PAGE_A));
        assert_eq!(
            preview.recovery[PAGE_A],
            RecoveryDisposition::Metadata(RecoveryDecision::Readback)
        );
        assert!(preview.within_limits());
        assert_eq!(preview.selected_recovery_sends(), 0);
        assert!(preview.recovery_metadata_limits.is_empty());
        assert!(preview.recovery_completion_limits.is_empty());
        check(&preview);
        let repeated = preview_integrated_at(input, &now).unwrap();
        assert_eq!(preview.hash, repeated.hash);
        let report = apply_integrated_at(input, &approve(&preview), &now);
        assert_eq!(report.block, None);
        assert_eq!(report.operations[0].status, IntegratedStatus::Confirmed);
        assert!(report.repreview_required);
    });
    assert_eq!(pending_except(case, PAGE_A), unaffected);
    assert_eq!(
        case.scenario.read().intent(&id(21)).unwrap().state(),
        IntentState::Confirmed
    );
    assert!(case.commands().is_empty());
    assert!(case.server.patch_log().is_empty());
}

#[test]
fn unavailable_acknowledged_task_is_held_and_later_readback_can_finish() {
    let case = case(vec![
        row(PAGE_A, TITLE, false),
        row(SECOND, TITLE, false),
        row(EXTRA, "正常な課題 A", false),
        row(HEALTHY, "正常な課題 B", false),
    ]);
    let missing = seed_task(&case, PAGE_A, 21, false);
    seed_task(&case, SECOND, 22, false);
    case.scenario
        .remote
        .lock()
        .unwrap()
        .tasks
        .remove(&missing)
        .unwrap();
    let unaffected = pending_except(&case, SECOND);
    with_input(&case, NORMAL, |input| {
        let now = clock(time() + TimeDelta::hours(1));
        let before = case.server.request_count();
        let preview = preview_integrated_at(input, &now).unwrap();
        // Reader + writer identity, two Notion schemas and one query; Todoist
        // account, project, active list and the two existing individual reads.
        assert_eq!(case.server.request_count() - before, 10);
        assert_eq!(preview.selected_recovery.as_deref(), Some(SECOND));
        assert!(matches!(
            preview.recovery[PAGE_A],
            RecoveryDisposition::Metadata(RecoveryDecision::Hold(RecoveryHold::ReadbackFailed(_)))
        ));
        assert_eq!(
            preview.recovery[SECOND],
            RecoveryDisposition::Metadata(RecoveryDecision::Readback)
        );
        let report = apply_integrated_at(input, &approve(&preview), &now);
        assert_eq!(report.block, None);
        assert_eq!(report.operations[0].status, IntegratedStatus::Held);
        assert_eq!(report.operations[1].status, IntegratedStatus::Confirmed);
        assert!(
            report.operations[2..]
                .iter()
                .all(|entry| entry.status == IntegratedStatus::NotExecuted)
        );
        assert!(report.repreview_required);
        let next = preview_integrated_at(input, &now).unwrap();
        assert_eq!(next.phase, IntegratedPhase::Recovery);
        assert!(next.selected_recovery.is_none());
    });
    assert_eq!(pending_except(&case, SECOND), unaffected);
    assert!(case.commands().is_empty());
    assert!(case.server.patch_log().is_empty());
}

fn assert_normal_writes_limited(case: &Case, limits: IntegratedLimits) {
    with_input(case, limits, |input| {
        // Complete the preceding create's baseline initialization so the
        // next preview is genuinely the new-writes phase.
        let at = time() + TimeDelta::hours(2);
        let now = clock(at + TimeDelta::seconds(1));
        let metadata = input.metadata;
        let detail = metadata.todoist.task_detail(PROJECT, "Task21").unwrap();
        case.scenario
            .writer()
            .agree_completion(readback(metadata.target, PAGE_A, &detail, false, at))
            .unwrap();
        let prior = fs::read(case.scenario.directory.path().join(DATABASE_NAME)).unwrap();
        let preview = preview_integrated_at(input, &now).unwrap();
        assert_eq!(preview.phase, IntegratedPhase::NewWrites);
        assert!(!preview.within_limits());
        let report = apply_integrated_at(input, &approve(&preview), &now);
        assert_eq!(report.block, Some(IntegratedBlock::Limits));
        assert_eq!(
            fs::read(case.scenario.directory.path().join(DATABASE_NAME)).unwrap(),
            prior
        );
    });
    assert!(case.commands().is_empty());
    assert!(case.server.patch_log().is_empty());
}

#[test]
fn unselected_metadata_sends_and_holds_do_not_consume_readback_limit() {
    for update in [false, true] {
        let case = case(vec![
            row(PAGE_A, TITLE, false),
            row(SECOND, if update { NEW_TITLE } else { TITLE }, false),
            row(MANUAL, if update { NEW_TITLE } else { TITLE }, false),
            row(EXTRA, NEW_TITLE, false),
            row(HEALTHY, "通常作成", false),
        ]);
        seed_task(&case, PAGE_A, 21, false);
        for (page, number, state) in [
            (SECOND, 2, IntentState::Prepared),
            (MANUAL, 3, IntentState::Unknown),
        ] {
            let operation = if update {
                let task_id = seed_task(&case, page, number + 20, true);
                IntentOperation::Update {
                    task_id,
                    changes: Box::new(UpdateFields {
                        content: Some(Change {
                            before: TITLE.into(),
                            after: NEW_TITLE.into(),
                        }),
                        ..UpdateFields::default()
                    }),
                }
            } else {
                create(page, number)
            };
            save_metadata(&case, page, number, operation, state);
        }
        save_metadata(&case, EXTRA, 4, create(EXTRA, 4), IntentState::NeedsReview);
        let mut limits = NORMAL;
        let kind = if update {
            limits.metadata.update = 0;
            ChangeKind::Update
        } else {
            limits.metadata.create = 1;
            ChangeKind::Create
        };
        assert_readback_allowed(&case, limits, |preview| {
            assert!(preview.plan.within_limits());
            for page in [SECOND, MANUAL] {
                assert_eq!(
                    preview.recovery[page],
                    RecoveryDisposition::Metadata(RecoveryDecision::Send(kind))
                );
            }
            assert_eq!(
                preview.recovery[EXTRA],
                RecoveryDisposition::Metadata(RecoveryDecision::Hold(RecoveryHold::ManualReview))
            );
        });
    }
}

#[test]
fn background_metadata_limits_allow_readback_but_still_block_normal_plan() {
    use crate::todoist_sync::ExceededLimit;
    for update in [false, true] {
        let case = case(vec![
            row(PAGE_A, TITLE, false),
            row(SECOND, NEW_TITLE, false),
            row(MANUAL, NEW_TITLE, false),
        ]);
        seed_task(&case, PAGE_A, 21, false);
        if update {
            seed_task(&case, SECOND, 22, true);
            seed_task(&case, MANUAL, 23, true);
        }
        let mut limits = NORMAL;
        let expected = if update {
            limits.metadata.update = 1;
            ExceededLimit::Update {
                planned: 2,
                limit: 1,
            }
        } else {
            limits.metadata.create = 1;
            ExceededLimit::Create {
                planned: 2,
                limit: 1,
            }
        };
        assert_readback_allowed(&case, limits, |preview| {
            assert_eq!(preview.recovery.len(), 1);
            assert_eq!(preview.plan.exceeded_metadata_limits, [expected]);
        });
        assert_normal_writes_limited(&case, limits);
    }
}

#[test]
fn completion_limits_are_diagnostic_for_background_and_ignore_unselected_first_sends() {
    use crate::todoist_sync::completion::ExceededCompletionLimit;
    for (direction, background) in [
        (CompletionSide::Todoist, true),
        (CompletionSide::Notion, true),
        (CompletionSide::Todoist, false),
        (CompletionSide::Notion, false),
    ] {
        let to_todoist = direction == CompletionSide::Todoist;
        let case = case(vec![
            row(PAGE_A, TITLE, false),
            row(SECOND, TITLE, to_todoist),
            row(MANUAL, TITLE, to_todoist),
            row(HEALTHY, "通常作成", false),
        ]);
        seed_task(&case, PAGE_A, 21, false);
        let tasks = [
            (SECOND, 2, seed_task(&case, SECOND, 22, true)),
            (MANUAL, 3, seed_task(&case, MANUAL, 23, true)),
        ];
        if !to_todoist {
            for (_, _, task) in &tasks {
                complete_source(&case, task);
            }
        }
        let mut limits = NORMAL;
        if to_todoist {
            limits.completion.to_todoist = 1;
        } else {
            limits.completion.to_notion = 1;
        }
        let expected = ExceededCompletionLimit {
            direction,
            planned: 2,
            limit: 1,
        };
        if background {
            assert_readback_allowed(&case, limits, |preview| {
                assert_eq!(preview.recovery.len(), 1);
                assert_eq!(preview.plan.exceeded_completion_limits, [expected]);
            });
            assert_normal_writes_limited(&case, limits);
            continue;
        }
        for (page, number, task) in &tasks {
            seed_completion(
                &case,
                page,
                task,
                *number,
                direction,
                false,
                IntentState::Prepared,
            );
        }
        assert_readback_allowed(&case, limits, |preview| {
            assert!(preview.plan.within_limits());
            let decision = if to_todoist {
                RecoveryDisposition::Todoist(TodoistRecoveryAction::FirstSend)
            } else {
                RecoveryDisposition::Notion(NotionRecoveryAction::FirstSend)
            };
            assert_eq!(preview.recovery[SECOND], decision);
            assert_eq!(preview.recovery[MANUAL], decision);
        });
    }
}

#[test]
fn recovery_selection_prefers_readback_then_first_send_and_charges_only_the_selected_send() {
    use crate::todoist_sync::ExceededLimit;

    let case = case(vec![
        row(PAGE_A, TITLE, false),
        row(SECOND, TITLE, false),
        row(MANUAL, TITLE, false),
    ]);
    save_metadata(&case, PAGE_A, 1, create(PAGE_A, 1), IntentState::Unknown);
    save_metadata(&case, SECOND, 2, create(SECOND, 2), IntentState::Prepared);
    seed_task(&case, MANUAL, 23, false);
    let mut limits = NORMAL;
    limits.metadata.create = 0;
    let protected = pending_except(&case, MANUAL);
    with_input(&case, limits, |input| {
        let now = clock(time() + TimeDelta::hours(1));
        let preview = preview_integrated_at(input, &now).unwrap();
        assert_eq!(preview.selected_recovery.as_deref(), Some(MANUAL));
        assert!(preview.within_limits());
        assert_eq!(preview.selected_recovery_sends(), 0);
        let report = apply_integrated_at(input, &approve(&preview), &now);
        assert_eq!(report.block, None);
        assert!(report.repreview_required);
    });
    assert_eq!(pending_except(&case, MANUAL), protected);
    assert!(case.commands().is_empty());

    let assert_zero_blocks = |page: &str| {
        let protected = pending_except(&case, "");
        let commands = case.commands();
        with_input(&case, limits, |input| {
            let now = clock(time() + TimeDelta::hours(2));
            let preview = preview_integrated_at(input, &now).unwrap();
            assert_eq!(preview.selected_recovery.as_deref(), Some(page));
            assert_eq!(preview.selected_recovery_sends(), 1);
            assert_eq!(
                preview.recovery_metadata_limits,
                [ExceededLimit::Create {
                    planned: 1,
                    limit: 0
                }]
            );
            assert!(!preview.within_limits());
            assert_eq!(
                apply_integrated_at(input, &approve(&preview), &now).block,
                Some(IntegratedBlock::Limits)
            );
        });
        assert_eq!(pending_except(&case, ""), protected);
        assert_eq!(case.commands(), commands);
    };
    assert_zero_blocks(SECOND);
    let replay = pending_except(&case, SECOND);
    let mut one_write = limits;
    one_write.metadata.create = 1;
    for (page, number) in [(SECOND, 2), (PAGE_A, 1)] {
        let intent = case.scenario.read().intent(&id(number)).unwrap();
        let commands: Vec<Value> = serde_json::from_str(intent.command_json()).unwrap();
        let count = case.commands().len();
        with_input(&case, one_write, |input| {
            let now = clock(time() + TimeDelta::hours(3));
            let preview = preview_integrated_at(input, &now).unwrap();
            assert_eq!(preview.selected_recovery.as_deref(), Some(page));
            assert_eq!(preview.selected_recovery_sends(), 1);
            assert!(preview.within_limits());
            let report = apply_integrated_at(input, &approve(&preview), &now);
            assert_eq!(report.block, None);
            assert!(report.repreview_required);
        });
        assert_eq!(&case.commands()[count..], commands);
        if page == SECOND {
            assert_eq!(pending_except(&case, SECOND), replay);
            assert_zero_blocks(PAGE_A);
        }
    }
    assert!(case.server.patch_log().is_empty());
}

#[test]
fn recovery_selection_rejects_new_priority_lost_readback_and_incomplete_listing() {
    let case = case(vec![row(PAGE_A, TITLE, false), row(SECOND, TITLE, false)]);
    let early = seed_task(&case, PAGE_A, 21, false);
    let later = seed_task(&case, SECOND, 22, false);
    case.scenario.writer().require_review(&id(21)).unwrap();
    let hidden = case
        .scenario
        .remote
        .lock()
        .unwrap()
        .tasks
        .remove(&early)
        .unwrap();
    let protected = pending_except(&case, "");
    with_input(&case, NORMAL, |input| {
        let later_plan = preview_integrated(input).unwrap();
        assert_eq!(later_plan.selected_recovery.as_deref(), Some(SECOND));
        case.scenario
            .remote
            .lock()
            .unwrap()
            .tasks
            .insert(early, hidden);
        let early_plan = preview_integrated(input).unwrap();
        assert_eq!(early_plan.selected_recovery.as_deref(), Some(PAGE_A));
        assert_ne!(early_plan.hash, later_plan.hash);
        assert_eq!(
            apply_integrated(input, &approve(&later_plan)).block,
            Some(IntegratedBlock::PlanChanged)
        );

        let report = apply_integrated_reviewed(input, &early_plan.hash, |_, checked| {
            // The selected readback becomes impossible after the Writer's first capture.
            case.scenario
                .remote
                .lock()
                .unwrap()
                .tasks
                .get_mut("Task21")
                .unwrap()["content"] = json!(NEW_TITLE);
            Some(checked.required_scopes.clone())
        });
        assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));
        assert!(report.repreview_required);
        let fresh = preview_integrated(input).unwrap();
        assert_eq!(fresh.selected_recovery.as_deref(), Some(SECOND));
        assert_eq!(
            fresh.recovery[PAGE_A],
            RecoveryDisposition::Metadata(RecoveryDecision::Hold(RecoveryHold::ReadbackMismatch))
        );
        assert!(
            case.scenario
                .remote
                .lock()
                .unwrap()
                .tasks
                .contains_key(&later)
        );

        *case.server.complete_active_lists_left.lock().unwrap() = Some(0);
        let incomplete =
            || IntegratedBlock::Metadata(RunBlock::Todoist(TodoistError::IncompleteList));
        assert_eq!(preview_integrated(input).err(), Some(incomplete()));
        assert_eq!(
            apply_integrated(input, &approve(&fresh)).block,
            Some(incomplete())
        );
    });
    assert_eq!(pending_except(&case, ""), protected);
    assert!(case.commands().is_empty());
    assert!(case.server.patch_log().is_empty());
}

#[test]
fn recovery_selection_requires_notion_readback_approval_ahead_of_approved_metadata_send() {
    let case = case(vec![row(PAGE_A, TITLE, false), row(SECOND, TITLE, false)]);
    save_metadata(&case, PAGE_A, 1, create(PAGE_A, 1), IntentState::Prepared);
    let task = seed_task(&case, SECOND, 22, true);
    complete_source(&case, &task);
    seed_completion(
        &case,
        SECOND,
        &task,
        2,
        CompletionSide::Notion,
        false,
        IntentState::Unknown,
    );
    case.server
        .pages
        .lock()
        .unwrap()
        .insert(SECOND.into(), row(SECOND, TITLE, true));
    let protected = pending_except(&case, "");
    with_input(&case, NORMAL, |input| {
        let now = clock(time() + TimeDelta::hours(1));
        let provisional = preview_integrated_at(
            IntegratedApplyInput {
                notion_writer: None,
                ..input
            },
            &now,
        )
        .unwrap();
        assert_eq!(provisional.selected_recovery.as_deref(), Some(PAGE_A));
        assert!(provisional.needs_notion_writer());
        let checked = preview_integrated_at(input, &now).unwrap();
        assert_eq!(checked.selected_recovery.as_deref(), Some(SECOND));
        assert_eq!(
            checked.recovery[SECOND],
            RecoveryDisposition::Notion(NotionRecoveryAction::Readback)
        );
        assert_eq!(checked.selected_recovery_sends(), 0);
        let approval = IntegratedApproval {
            hash: checked.hash,
            scopes: [ApprovalScope::MetadataRecovery].into(),
        };
        assert_eq!(
            apply_integrated_at(input, &approval, &now).block,
            Some(IntegratedBlock::ApprovalMissing(
                [ApprovalScope::NotionCompletionRecovery].into()
            ))
        );
        *case.server.complete_active_lists_left.lock().unwrap() = Some(1);
        assert_eq!(
            apply_integrated_at(input, &approval, &now).block,
            Some(IntegratedBlock::Completion(CompletionApplyError::Todoist(
                TodoistError::IncompleteList
            )))
        );
    });
    assert_eq!(pending_except(&case, ""), protected);
    assert!(case.commands().is_empty());
    assert!(case.server.patch_log().is_empty());
}

#[test]
fn needs_review_requires_the_receipt_binding_and_exact_managed_fields() {
    for (field, changed) in [
        ("labels", json!(["外部ラベル"])),
        ("description", json!("外部説明")),
        ("project_id", json!("OtherProject")),
        ("parent_id", json!("OtherParent")),
        ("is_deleted", json!(true)),
    ] {
        let case = case(vec![row(PAGE_A, TITLE, false)]);
        let task_id = seed_task(&case, PAGE_A, 21, false);
        let uuid = id(21);
        case.scenario.writer().require_review(&uuid).unwrap();
        with_input(&case, NORMAL, |input| {
            let good = preview_integrated(input).unwrap();
            assert_eq!(good.selected_recovery.as_deref(), Some(PAGE_A));
            case.scenario
                .remote
                .lock()
                .unwrap()
                .tasks
                .get_mut(&task_id)
                .unwrap()[field] = changed;
            let report = apply_integrated(input, &approve(&good));
            assert_eq!(report.block, Some(IntegratedBlock::PlanChanged), "{field}");
            let next = preview_integrated(input).unwrap();
            assert!(next.selected_recovery.is_none(), "{field}");
            assert_eq!(
                case.scenario.read().intent(&uuid).unwrap().state(),
                IntentState::NeedsReview
            );
            assert!(case.binding(PAGE_A).unwrap().confirmed_at.is_none());
        });
        assert!(case.commands().is_empty());
        assert!(case.server.patch_log().is_empty());
    }

    let case = case(vec![row(PAGE_A, TITLE, false)]);
    seed_task(&case, PAGE_A, 21, false);
    let uuid = id(21);
    case.scenario.writer().require_review(&uuid).unwrap();
    case.scenario
        .connection()
        .execute(
            "UPDATE bindings SET task_id = 'OtherTask' WHERE page_id = ?1",
            [PAGE_A],
        )
        .unwrap();
    with_input(&case, NORMAL, |input| {
        let preview = preview_integrated(input).unwrap();
        assert!(preview.selected_recovery.is_none());
        assert_eq!(
            preview.recovery[PAGE_A],
            RecoveryDisposition::Metadata(RecoveryDecision::Hold(RecoveryHold::ReadbackMismatch)),
        );
    });
    assert_eq!(
        case.scenario.read().intent(&uuid).unwrap().state(),
        IntentState::NeedsReview
    );
    assert!(case.commands().is_empty());
    assert!(case.server.patch_log().is_empty());
}

#[test]
fn needs_review_readback_keeps_other_unresolved_intents_and_requires_a_fresh_plan() {
    let case = case(vec![row(PAGE_A, TITLE, false), row(SECOND, TITLE, false)]);
    let task_id = seed_task(&case, PAGE_A, 21, false);
    let uuid = id(21);
    case.scenario.writer().require_review(&uuid).unwrap();
    save_metadata(
        &case,
        SECOND,
        22,
        create(SECOND, 22),
        IntentState::NeedsReview,
    );
    let protected = pending_except(&case, PAGE_A);
    with_input(&case, NORMAL, |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(preview.selected_recovery.as_deref(), Some(PAGE_A));
        assert_eq!(
            preview.recovery[SECOND],
            RecoveryDisposition::Metadata(RecoveryDecision::Hold(RecoveryHold::ManualReview))
        );
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, None);
        assert!(report.repreview_required);
        assert_eq!(report.operations[0].uuid.as_deref(), Some(uuid.as_str()));
        let binding = case.binding(PAGE_A).unwrap();
        let intent = case.scenario.read().intent(&uuid).unwrap();
        assert_eq!(intent.state(), IntentState::Confirmed);
        assert_eq!(binding.task_id, task_id);
        assert_eq!(binding.managed.content.as_deref(), Some(TITLE));
        assert_eq!(binding.confirmed_at, intent.confirmed_at());
        assert_eq!(pending_except(&case, PAGE_A), protected);
        assert_eq!(
            apply_integrated(input, &approve(&preview)).block,
            Some(IntegratedBlock::PlanChanged)
        );
    });
    assert!(case.commands().is_empty());
    assert!(case.server.patch_log().is_empty());
}
