use crate::todoist_sync::process_checkpoint::{
    CommitBoundary, CommitFault, CommitWitness, intent_snapshot,
};

use super::{
    fixture::{file_digest, journal_path},
    *,
};

fn create_case(rows: Vec<Value>) -> Case {
    Case::new(Scenario::new(), rows, WriteDirections::default())
}

fn child(case: &Case, action: Action) -> Value {
    case.server
        .run(&case.scenario, case.directions, action, None)
}

fn new_plan_with_fault(case: &Case, fault: CommitFault) -> Value {
    let preview = case.preview();
    assert_eq!(preview["phase"], "new_writes", "{preview}");
    case.run_plan(
        &preview,
        false,
        preview["scopes"].clone(),
        Some(Stop::Database(fault)),
    )
}

fn fail_commit(case: &Case, boundary: CommitBoundary) -> Value {
    let outcome = new_plan_with_fault(case, CommitFault::Busy(boundary));
    let block = outcome["report"]["block"].as_str().unwrap();
    assert!(
        matches!(block, "Metadata(State(Busy))" | "Completion(State(Busy))"),
        "{outcome}"
    );
    assert_eq!(
        outcome["sqlite"]["extended_code"],
        rusqlite::ffi::SQLITE_BUSY
    );
    assert!(
        !journal_path(&case.scenario).exists(),
        "failed COMMIT was not rolled back"
    );
    case.assert_storage_integrity();
    outcome
}

fn clean_case(case: Case) {
    let Case {
        server, scenario, ..
    } = case;
    assert!(!journal_path(&scenario).exists());
    // Reopen the Writer before deleting the fixture to check that its OS lock
    // was released, then verify teardown removed the lock file and directory.
    drop(scenario.writer());
    let path = scenario.directory.path().to_owned();
    drop(server);
    scenario.directory.close().unwrap();
    assert!(!path.exists());
}

#[test]
fn busy_commit_at_prepare_leaves_no_intent_and_allows_a_new_plan() {
    let case = create_case(vec![row(PAGE_A, TITLE, false)]);
    let failed = fail_commit(&case, CommitBoundary::Prepared);
    assert!(failed["committed"].is_null());
    assert!(case.binding(PAGE_A).is_none());
    assert!(case.commands().is_empty());
    assert_eq!(child(&case, Action::Status)["pending"], 0);
    assert!(case.scenario.read().pending_intents().unwrap().is_empty());

    let preview = case.preview();
    let report = case.run_plan(&preview, false, preview["scopes"].clone(), None);
    assert!(report["block"].is_null(), "{report}");
    let commands = case.commands();
    assert_eq!(commands.len(), 1);
    assert_ne!(commands[0]["uuid"], failed["witness"]["uuid"]);
    assert_eq!(case.binding(PAGE_A).unwrap().task_id, TASK);
    confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Incomplete);
    clean_case(case);
}

#[test]
fn busy_commit_at_send_marker_retains_prepared_uuid_for_approved_first_send() {
    let case = create_case(vec![row(PAGE_A, TITLE, false)]);
    let failed = fail_commit(&case, CommitBoundary::MayHaveSent);
    assert_eq!(failed["committed"]["state"], "prepared");
    assert!(case.commands().is_empty());
    assert!(case.binding(PAGE_A).is_none());
    let intent = case.metadata_intent();
    assert_eq!(intent.uuid(), failed["witness"]["uuid"]);
    assert_eq!(intent.state(), IntentState::Prepared);
    assert!(intent.first_possible_send_at().is_none());

    let review = case.preview();
    let denied = case.run_plan(&review, true, json!(["metadata_write"]), None);
    assert_eq!(denied["block"], "ApprovalMissing({MetadataRecovery})");
    case.server
        .replace_after_next_query(row(PAGE_A, NEW_TITLE, false));
    let stale = case.run_plan(&review, true, review["scopes"].clone(), None);
    assert_eq!(stale["block"], "PlanChanged");
    assert!(case.commands().is_empty());
    assert_eq!(case.metadata_intent().uuid(), intent.uuid());
    case.server
        .pages
        .lock()
        .unwrap()
        .insert(PAGE_A.into(), row(PAGE_A, TITLE, false));

    case.finish_recovery(&case.preview(), intent.uuid(), true, false);
    assert_eq!(
        case.commands(),
        serde_json::from_str::<Vec<Value>>(intent.command_json()).unwrap()
    );
    assert_eq!(case.binding(PAGE_A).unwrap().task_id, TASK);
    clean_case(case);
}

#[test]
fn busy_commit_at_create_receipt_rolls_back_binding_and_replays_only_saved_uuid() {
    let case = create_case(vec![
        row(PAGE_A, TITLE, false),
        row(SECOND, "後続課題", false),
    ]);
    let failed = fail_commit(&case, CommitBoundary::RemoteSucceeded);
    assert_eq!(failed["witness"]["pending"]["task_id"], TASK);
    assert_eq!(failed["committed"]["state"], "may_have_sent");
    assert!(failed["committed"]["task_id"].is_null());
    assert!(case.binding(PAGE_A).is_none());
    assert!(case.binding(SECOND).is_none());

    let intent = case.metadata_intent();
    assert_eq!(intent.uuid(), failed["witness"]["uuid"]);
    assert!(intent.remote_success_at().is_none());
    let commands = case.commands();
    assert_eq!(
        commands,
        serde_json::from_str::<Vec<Value>>(intent.command_json()).unwrap()
    );
    assert_eq!(commands.len(), 1);
    assert_eq!(case.task()["content"], TITLE);
    let review = case.preview();
    assert_eq!(review["selected"], PAGE_A);
    let denied = case.run_plan(&review, true, json!([]), None);
    assert_eq!(denied["block"], "ApprovalMissing({MetadataRecovery})");
    assert_eq!(case.commands(), commands);
    case.finish_recovery(&review, intent.uuid(), true, false);
    assert_eq!(
        case.commands(),
        vec![commands[0].clone(), commands[0].clone()]
    );
    assert_eq!(case.scenario.remote.lock().unwrap().tasks.len(), 1);
    assert_eq!(case.binding(PAGE_A).unwrap().task_id, TASK);
    assert!(case.binding(SECOND).is_none());
    assert_eq!(case.preview()["phase"], "local_state");
    clean_case(case);
}

fn completion_case(to_notion: bool) -> Case {
    Case::bound(
        OLD_TITLE,
        !to_notion,
        to_notion,
        WriteDirections {
            to_todoist: !to_notion,
            to_notion,
            ..WriteDirections::default()
        },
    )
}

fn assert_one_completion_write(case: &Case, to_notion: bool, uuid: &str) {
    assert_eq!(case.task()["checked"], true);
    let commands = case.commands();
    let patches = case.server.patch_log();
    if to_notion {
        assert!(commands.is_empty());
        assert_eq!(
            patches,
            [(
                format!("/v1/pages/{PAGE_A}"),
                json!({"properties":{"private":{"status":{"id":"done"}}}})
            )]
        );
        assert_eq!(
            case.server.pages.lock().unwrap()[PAGE_A]["properties"]["状態"]["status"]["id"],
            "done"
        );
    } else {
        assert!(patches.is_empty());
        assert_eq!(
            commands,
            [json!({"uuid": uuid, "type":"item_complete","args":{"id":TASK}})]
        );
    }
}

fn recover_completion(case: &Case, to_notion: bool, uuid: &str, acknowledged: bool) {
    let intent = case.completion_intent();
    assert_eq!(intent.uuid(), uuid);
    assert_one_completion_write(case, to_notion, uuid);
    confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Incomplete);

    case.finish_recovery(&case.preview(), uuid, acknowledged, true);
    let confirmed = case.scenario.read().completion_intent(uuid).unwrap();
    assert_eq!(confirmed.state(), IntentState::Confirmed);
    assert_eq!(confirmed.operation(), intent.operation());
    assert_eq!(confirmed.approval(), intent.approval());
    assert_eq!(confirmed.before(), intent.before());
    assert_eq!(confirmed.remote_success_at(), intent.remote_success_at());
    assert_eq!(case.binding(PAGE_A).unwrap().task_id, TASK);
    confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Complete);
    case.confirm_without_new_writes();
    assert_one_completion_write(case, to_notion, uuid);
}

#[test]
fn busy_commit_at_completion_receipt_recovers_both_directions_without_resending() {
    for to_notion in [false, true] {
        let case = completion_case(to_notion);
        let failed = fail_commit(&case, CommitBoundary::RemoteSucceeded);
        let uuid = failed["witness"]["uuid"].as_str().unwrap();
        assert_eq!(failed["committed"]["state"], "may_have_sent");
        assert_eq!(case.completion_intent().state(), IntentState::MayHaveSent);
        assert!(case.completion_intent().remote_success_at().is_none());
        recover_completion(&case, to_notion, uuid, false);
        clean_case(case);
    }
}

#[test]
fn busy_commit_at_metadata_confirmation_keeps_previously_managed_values() {
    let case = Case::bound(NEW_TITLE, false, false, WriteDirections::default());
    let failed = fail_commit(&case, CommitBoundary::Confirmed);
    assert_eq!(failed["witness"]["pending"]["managed_content"], NEW_TITLE);
    assert_eq!(failed["committed"]["state"], "remote_succeeded");
    assert_eq!(failed["committed"]["managed_content"], OLD_TITLE);
    let intent = case.metadata_intent();
    assert_eq!(intent.uuid(), failed["witness"]["uuid"]);
    assert_eq!(intent.state(), IntentState::RemoteSucceeded);
    assert_eq!(
        case.binding(PAGE_A).unwrap().managed.content.as_deref(),
        Some(OLD_TITLE)
    );
    assert_eq!(case.task()["content"], NEW_TITLE);

    case.finish_recovery(&case.preview(), intent.uuid(), true, false);
    assert_eq!(
        case.binding(PAGE_A).unwrap().managed.content.as_deref(),
        Some(NEW_TITLE)
    );
    assert_eq!(case.binding(PAGE_A).unwrap().task_id, TASK);
    assert_eq!(
        case.scenario.read().intent(intent.uuid()).unwrap().state(),
        IntentState::Confirmed
    );
    assert_eq!(
        case.commands(),
        serde_json::from_str::<Vec<Value>>(intent.command_json()).unwrap()
    );
    assert_eq!(case.commands().len(), 1);
    confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Incomplete);
    clean_case(case);
}

#[test]
fn busy_commit_at_completion_confirmation_rolls_back_baseline_and_intent_together() {
    let case = completion_case(true);
    let failed = fail_commit(&case, CommitBoundary::Confirmed);
    assert_eq!(failed["committed"]["state"], "remote_succeeded");
    assert_ne!(
        failed["committed"]["baseline"],
        failed["witness"]["pending"]["baseline"]
    );
    assert_eq!(
        case.completion_intent().state(),
        IntentState::RemoteSucceeded
    );
    assert!(case.completion_intent().remote_success_at().is_some());
    recover_completion(
        &case,
        true,
        failed["witness"]["uuid"].as_str().unwrap(),
        true,
    );
    clean_case(case);
}

fn reopen_hot_journal(case: &Case, before: &Value) {
    let database = case.scenario.directory.path().join(DATABASE_NAME);
    let journal = journal_path(&case.scenario);
    let requests = case.server.request_count();
    let raw = child(case, Action::ProbeReadOnly);
    eprintln!("hot journal read-only SQLite: {raw}");
    assert_eq!(raw["code"], "ReadOnly");
    assert_eq!(
        raw["extended_code"],
        rusqlite::ffi::SQLITE_READONLY_ROLLBACK
    );
    assert_eq!(
        child(case, Action::Status)["block"],
        "JournalRecoveryRequired"
    );
    assert_eq!(case.preview()["block"], "State(JournalRecoveryRequired)");
    assert_eq!(case.server.request_count(), requests);
    assert_eq!(json!(file_digest(&journal)), before["journal_digest"]);
    assert_eq!(json!(file_digest(&database)), before["dirty_digest"]);

    let opened = child(case, Action::OpenWriter);
    assert_eq!(opened["pending"], 1, "{opened}");
    assert_eq!(case.server.request_count(), requests);
    assert!(
        !journal.exists(),
        "SQLite left a journal after Writer recovery"
    );
    assert_eq!(json!(file_digest(&database)), before["original_digest"]);
    let witness: CommitWitness = serde_json::from_value(before["witness"].clone()).unwrap();
    let conn = case.scenario.connection();
    assert_eq!(
        json!(intent_snapshot(&conn, witness.table, &witness.uuid)),
        before["committed"]
    );
    drop(conn);
    assert_eq!(child(case, Action::Status)["pending"], 1);
    case.assert_storage_integrity();
}

#[test]
fn hot_journal_recovery_rolls_back_uncommitted_create_receipt_and_binding() {
    let case = create_case(vec![row(PAGE_A, TITLE, false)]);
    let before = new_plan_with_fault(
        &case,
        CommitFault::HotJournal(CommitBoundary::RemoteSucceeded),
    );
    assert_eq!(before["witness"]["pending"]["task_id"], TASK);
    assert_eq!(before["committed"]["state"], "may_have_sent");
    assert!(before["committed"]["task_id"].is_null());
    assert_eq!(case.commands().len(), 1);
    assert_eq!(case.task()["content"], TITLE);

    reopen_hot_journal(&case, &before);
    assert!(case.binding(PAGE_A).is_none());
    let intent = case.metadata_intent();
    assert_eq!(intent.state(), IntentState::MayHaveSent);
    assert_eq!(intent.uuid(), before["witness"]["uuid"]);
    let command = case.commands().pop().unwrap();
    assert_eq!(
        serde_json::from_str::<Vec<Value>>(intent.command_json()).unwrap(),
        std::slice::from_ref(&command)
    );
    case.finish_recovery(&case.preview(), intent.uuid(), true, false);
    assert_eq!(case.commands(), [command.clone(), command]);
    assert_eq!(case.scenario.remote.lock().unwrap().tasks.len(), 1);
    assert_eq!(case.binding(PAGE_A).unwrap().task_id, TASK);
    clean_case(case);
}

#[test]
fn hot_journal_recovery_rolls_back_uncommitted_baseline_and_confirmation() {
    let case = completion_case(true);
    let before = new_plan_with_fault(&case, CommitFault::HotJournal(CommitBoundary::Confirmed));
    let uuid = before["witness"]["uuid"].as_str().unwrap();
    assert_eq!(before["committed"]["state"], "remote_succeeded");
    assert_ne!(
        before["committed"]["baseline"],
        before["witness"]["pending"]["baseline"]
    );
    assert_one_completion_write(&case, true, uuid);

    reopen_hot_journal(&case, &before);
    assert_eq!(
        case.completion_intent().state(),
        IntentState::RemoteSucceeded
    );
    assert!(case.completion_intent().remote_success_at().is_some());
    recover_completion(&case, true, uuid, true);
    clean_case(case);
}
