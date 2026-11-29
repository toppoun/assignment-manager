use crate::todoist_sync::integrated::{
    IntegratedHold,
    execution::{IntegratedApplyReport, IsolationHold, IsolationStop},
};

use super::*;

const NEW_PAGE: &str = "00000000-0000-4000-8000-000000000010";

fn hold_update(case: &Case) -> String {
    let task = seed_task(case, PAGE_A, 21, true);
    save_metadata(
        case,
        PAGE_A,
        1,
        IntentOperation::Update {
            task_id: task.clone(),
            changes: Box::new(UpdateFields {
                content: Some(Change {
                    before: TITLE.into(),
                    after: NEW_TITLE.into(),
                }),
                ..UpdateFields::default()
            }),
        },
        IntentState::NeedsReview,
    );
    task
}

fn outcome<'a>(report: &'a IntegratedApplyReport, page: &str) -> &'a IntegratedStatus {
    &report
        .operations
        .iter()
        .find(|entry| entry.page_id == page)
        .unwrap()
        .status
}

#[test]
fn isolation_continues_baseline_metadata_both_completions_and_create() {
    let case = case(vec![
        row(PAGE_A, TITLE, false),
        row(SECOND, NEW_TITLE, false),
        row(MANUAL, TITLE, true),
        row(EXTRA, TITLE, false),
        row(HEALTHY, TITLE, false),
        row(NEW_PAGE, NEW_TITLE, false),
    ]);
    let protected = hold_update(&case);
    let updated = seed_task(&case, SECOND, 22, true);
    let to_todoist = seed_task(&case, MANUAL, 23, true);
    let to_notion = seed_task(&case, EXTRA, 24, true);
    complete_source(&case, &to_notion);
    let missing_baseline = seed_task(&case, HEALTHY, 25, false);
    let pending = pending_except(&case, HEALTHY);
    let baseline = case
        .scenario
        .read()
        .completion_baseline(PAGE_A)
        .unwrap()
        .unwrap();

    with_input(&case, NORMAL, |input| {
        let now = clock(time() + TimeDelta::hours(1));
        let detail = input
            .metadata
            .todoist
            .task_detail(PROJECT, &missing_baseline)
            .unwrap();
        case.scenario
            .writer()
            .confirm_readback(&id(25), detail.task.as_ref().unwrap(), now())
            .unwrap();
        let local = preview_integrated_at(input, &now).unwrap();
        assert_eq!(local.phase, IntegratedPhase::LocalState);
        assert!(local.isolation.as_ref().unwrap().stop.is_none());
        let report = apply_integrated_at(input, &approve(&local), &now);
        assert_eq!(report.block, None);
        assert_eq!(
            outcome(&report, HEALTHY),
            &IntegratedStatus::BaselineConfirmed
        );
        assert!(case.commands().is_empty());

        let writes = preview_integrated_at(input, &now).unwrap();
        assert_eq!(writes.phase, IntegratedPhase::NewWrites);
        assert_eq!(
            writes.required_scopes,
            [
                ApprovalScope::MetadataWrite,
                ApprovalScope::CompleteTodoist,
                ApprovalScope::CompleteNotion
            ]
            .into()
        );
        let report = apply_integrated_at(input, &approve(&writes), &now);
        assert_eq!(report.block, None, "{report:?}");
        assert!(report.repreview_required);
        assert_eq!(
            report.pending_by_state,
            [(IntentState::NeedsReview, 1)].into()
        );
        assert_eq!(outcome(&report, PAGE_A), &IntegratedStatus::Held);
        for page in [SECOND, MANUAL, EXTRA, NEW_PAGE] {
            assert_eq!(outcome(&report, page), &IntegratedStatus::Confirmed);
        }
    });
    assert_eq!(pending_except(&case, HEALTHY), pending);
    assert_eq!(
        case.scenario
            .read()
            .completion_baseline(PAGE_A)
            .unwrap()
            .unwrap(),
        baseline
    );
    assert_eq!(
        case.binding(PAGE_A).unwrap().managed.content.as_deref(),
        Some(TITLE)
    );
    assert_eq!(case.binding(PAGE_A).unwrap().task_id, protected);
    assert_eq!(case.binding(SECOND).unwrap().task_id, updated);
    assert_eq!(case.binding(MANUAL).unwrap().task_id, to_todoist);
    assert_eq!(case.binding(EXTRA).unwrap().task_id, to_notion);
    assert_eq!(
        case.commands()
            .iter()
            .map(|command| command["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["item_update", "item_complete", "item_add"]
    );
    assert_eq!(case.server.patch_log().len(), 1);
    case.assert_storage_integrity();
}

#[test]
fn isolation_reserves_creation_with_two_unknown_ids_and_preserves_copied_links() {
    let case = case(vec![
        row(PAGE_A, TITLE, false),
        row(SECOND, TITLE, false),
        row(MANUAL, NEW_TITLE, false),
        row(EXTRA, NEW_TITLE, false),
        row(HEALTHY, NEW_TITLE, false),
    ]);
    for (page, number) in [(PAGE_A, 1), (SECOND, 2)] {
        save_metadata(
            &case,
            page,
            number,
            create(page, number),
            IntentState::NeedsReview,
        );
    }
    let copied = seed_task(&case, MANUAL, 23, true);
    let independent = seed_task(&case, EXTRA, 24, true);
    let mut manual = todoist_mock::task("Unbound", Value::Null);
    manual["description"] = json!(link(PAGE_A));
    {
        let mut remote = case.scenario.remote.lock().unwrap();
        remote.tasks.insert("Unbound".into(), manual);
        remote.tasks.get_mut(&copied).unwrap()["description"] =
            json!(format!("{}\n{}", link(MANUAL), link(SECOND)));
    }
    let pending = pending_except(&case, "");
    with_input(&case, NORMAL, |input| {
        let now = clock(time() + TimeDelta::hours(1));
        let before_reads = case.server.request_count();
        let preview = preview_integrated_at(input, &now).unwrap();
        assert_eq!(case.server.request_count() - before_reads, 8);
        assert_eq!(preview.phase, IntegratedPhase::NewWrites);
        let isolation = serde_json::to_value(preview.isolation.as_ref().unwrap()).unwrap();
        assert_eq!(isolation["creates_blocked"], true);
        assert_eq!(
            isolation["blocked_operations"][MANUAL]["operation"],
            "update"
        );
        assert_eq!(
            isolation["blocked_operations"][HEALTHY]["operation"],
            "create"
        );
        assert!(isolation["protected_tasks"]["Unbound"].is_object());
        assert_eq!(isolation["intents"][SECOND]["temp_id"], id(102));
        for (page, reason) in [
            (MANUAL, IsolationHold::ProtectedDependency),
            (HEALTHY, IsolationHold::UnconfirmedCreate),
        ] {
            assert_eq!(
                preview
                    .plan
                    .entries
                    .iter()
                    .find(|row| row.page_id == page)
                    .unwrap()
                    .action,
                IntegratedAction::Held(IntegratedHold::Isolation(reason))
            );
        }
        let report = apply_integrated_at(input, &approve(&preview), &now);
        assert_eq!(report.block, None);
        assert_eq!(outcome(&report, EXTRA), &IntegratedStatus::Confirmed);
        assert_eq!(outcome(&report, MANUAL), &IntegratedStatus::Held);
    });
    assert_eq!(case.commands().len(), 1);
    assert_eq!(case.commands()[0]["args"]["id"], independent);
    assert!(case.binding(PAGE_A).is_none());
    assert!(case.binding(SECOND).is_none());
    assert!(case.binding(HEALTHY).is_none());
    assert_eq!(pending_except(&case, ""), pending);
}

#[test]
fn isolation_protects_related_tree_and_rejects_scope_change_or_missing_parent() {
    let case = case(vec![
        row(PAGE_A, TITLE, false),
        row(SECOND, NEW_TITLE, false),
        row(MANUAL, NEW_TITLE, false),
    ]);
    let protected = hold_update(&case);
    let related = seed_task(&case, SECOND, 22, true);
    let healthy = seed_task(&case, MANUAL, 23, true);
    {
        let mut remote = case.scenario.remote.lock().unwrap();
        remote.tasks.get_mut(&protected).unwrap()["parent_id"] = json!(related);
        let mut child = todoist_mock::task("ProtectedChild", Value::Null);
        child["parent_id"] = json!(protected);
        remote.tasks.insert("ProtectedChild".into(), child);
    }
    let pending = pending_except(&case, "");
    with_input(&case, NORMAL, |input| {
        let preview = preview_integrated(input).unwrap();
        let scope = serde_json::to_value(preview.isolation.as_ref().unwrap()).unwrap();
        assert_eq!(
            scope["protected_tasks"]["ProtectedChild"]["root_id"],
            related
        );
        assert!(
            scope["protected_pages"]
                .as_array()
                .unwrap()
                .contains(&json!(SECOND))
        );
        assert_eq!(preview.phase, IntegratedPhase::NewWrites);
        let report = apply_integrated_reviewed(input, &preview.hash, |_, checked| {
            let mut child = todoist_mock::task("AddedChild", Value::Null);
            child["parent_id"] = json!(healthy);
            case.scenario
                .remote
                .lock()
                .unwrap()
                .tasks
                .insert("AddedChild".into(), child);
            Some(checked.required_scopes.clone())
        });
        assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));
        assert!(report.repreview_required);
        case.scenario
            .remote
            .lock()
            .unwrap()
            .tasks
            .get_mut("ProtectedChild")
            .unwrap()["parent_id"] = json!("MissingParent");
        let stopped = preview_integrated(input).unwrap();
        assert_eq!(
            stopped.isolation.unwrap().stop,
            Some(IsolationStop::IncompleteHierarchy)
        );
    });
    assert_eq!(pending_except(&case, ""), pending);
    assert!(case.commands().is_empty());
}

#[test]
fn isolation_hash_cannot_start_ordinary_work_after_readback_becomes_eligible() {
    let case = case(vec![
        row(PAGE_A, TITLE, false),
        row(SECOND, NEW_TITLE, false),
    ]);
    let receipt_task = seed_task(&case, PAGE_A, 21, false);
    seed_task(&case, SECOND, 22, true);
    case.scenario
        .remote
        .lock()
        .unwrap()
        .tasks
        .get_mut(&receipt_task)
        .unwrap()["content"] = json!(NEW_TITLE);
    let pending = pending_except(&case, "");
    with_input(&case, NORMAL, |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(preview.phase, IntegratedPhase::NewWrites);
        case.scenario
            .remote
            .lock()
            .unwrap()
            .tasks
            .get_mut(&receipt_task)
            .unwrap()["content"] = json!(TITLE);
        assert_eq!(
            apply_integrated(input, &approve(&preview)).block,
            Some(IntegratedBlock::PlanChanged)
        );
        let recovery = preview_integrated(input).unwrap();
        assert_eq!(recovery.selected_recovery.as_deref(), Some(PAGE_A));
        assert!(recovery.isolation.is_none());
        let approval = IntegratedApproval {
            hash: recovery.hash,
            scopes: [ApprovalScope::MetadataWrite].into(),
        };
        assert_eq!(
            apply_integrated(input, &approval).block,
            Some(IntegratedBlock::ApprovalMissing(
                [ApprovalScope::MetadataRecovery].into()
            ))
        );
    });
    assert_eq!(pending_except(&case, ""), pending);
    assert!(case.commands().is_empty());
}

#[test]
fn isolation_process_restart_prioritizes_new_intent_and_preserves_original() {
    let case = case(vec![
        row(PAGE_A, TITLE, false),
        row(SECOND, NEW_TITLE, false),
        row(MANUAL, TITLE, false),
    ]);
    let protected = hold_update(&case);
    let updated = seed_task(&case, SECOND, 22, true);
    let existing = pending_except(&case, SECOND);
    let plan = case.preview();
    assert_eq!(plan["phase"], "new_writes");
    case.run_plan(
        &plan,
        false,
        plan["scopes"].clone(),
        Some(Stop::Local(Checkpoint::AfterReceipt)),
    );
    let status = case
        .server
        .run(&case.scenario, case.directions, Action::Status, None);
    assert_eq!(status["pending"], 2);
    assert_eq!(pending_except(&case, SECOND), existing);
    let commands = case.commands();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0]["args"]["id"], updated);
    let uuid = commands[0]["uuid"].as_str().unwrap();
    assert_eq!(
        case.scenario.read().intent(uuid).unwrap().state(),
        IntentState::RemoteSucceeded
    );
    let recovery = case.preview();
    assert_eq!(recovery["selected"], SECOND);
    assert_eq!(
        case.run_plan(&plan, false, plan["scopes"].clone(), None)["block"],
        "PlanChanged"
    );
    case.finish_recovery(&recovery, uuid, true, false);
    assert_eq!(case.commands(), commands);
    assert!(case.binding(MANUAL).is_none());
    assert_eq!(case.binding(PAGE_A).unwrap().task_id, protected);
    assert_eq!(pending_except(&case, SECOND), existing);
    assert_eq!(case.preview()["phase"], "new_writes");
    case.assert_storage_integrity();
}

#[test]
fn isolation_counts_the_full_write_batch_and_rechecks_between_operations() {
    let case = case(vec![
        row(PAGE_A, NEW_TITLE, false),
        row(SECOND, NEW_TITLE, false),
        row(MANUAL, NEW_TITLE, false),
        row(HEALTHY, NEW_TITLE, false),
    ]);
    save_metadata(&case, PAGE_A, 1, create(PAGE_A, 1), IntentState::Unknown);
    let first = seed_task(&case, SECOND, 22, true);
    let later = seed_task(&case, MANUAL, 23, true);
    let saved = pending_except(&case, "");
    let mut limits = NORMAL;
    limits.metadata.create = 0;
    limits.metadata.update = 1;
    with_input(&case, limits, |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(preview.phase, IntegratedPhase::NewWrites);
        assert_eq!(
            preview.plan.exceeded_metadata_limits,
            [crate::todoist_sync::ExceededLimit::Update {
                planned: 2,
                limit: 1
            }]
        );
        assert_eq!(
            apply_integrated(input, &approve(&preview)).block,
            Some(IntegratedBlock::Limits)
        );
    });
    assert!(case.commands().is_empty());

    with_input(&case, NORMAL, |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(preview.phase, IntegratedPhase::NewWrites);
        case.server
            .replace_after_next_write(row(PAGE_A, TITLE, false));
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));
        assert!(report.repreview_required);
        assert_eq!(outcome(&report, SECOND), &IntegratedStatus::Confirmed);
        assert_eq!(outcome(&report, MANUAL), &IntegratedStatus::NotExecuted);
        assert_eq!(
            preview_integrated(input)
                .unwrap()
                .selected_recovery
                .as_deref(),
            Some(PAGE_A)
        );
    });
    assert_eq!(case.commands().len(), 1);
    assert_eq!(case.commands()[0]["args"]["id"], first);
    assert_eq!(
        case.scenario.remote.lock().unwrap().tasks[&later]["content"],
        TITLE
    );
    assert!(case.binding(HEALTHY).is_none());
    assert_eq!(pending_except(&case, ""), saved);
}
