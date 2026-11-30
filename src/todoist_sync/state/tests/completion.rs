use super::*;
use crate::{
    todoist::{SyncCommand, TaskDetail, TaskDetails, encode_batch},
    todoist_sync::completion::{
        APPROVAL_VERSION, Children, CompletionState, NotionCurrent, NotionObservation, Read,
    },
};
use CompletionState::{Complete, Incomplete};

const OTHER_TASK: &str = "OtherSyntheticTask";
const OPEN: &str = "synthetic-open";
const DONE: &str = "synthetic-done";

fn at(seconds: i64) -> DateTime<Utc> {
    time() + TimeDelta::seconds(seconds)
}

fn approval() -> CompletionApproval {
    CompletionApproval {
        version: APPROVAL_VERSION,
        plan_hash: "a".repeat(64),
    }
}

fn to_notion() -> CompletionOperation {
    CompletionOperation::ToNotion {
        parent_database_id: SOURCE.into(),
        writer_bot_id: OTHER_PAGE.into(),
        property_id: "synthetic-status".into(),
        complete_option_id: DONE.into(),
    }
}

fn detail(page: &str, task_id: &str, state: CompletionState) -> TaskDetail {
    let mut captured = task(page, task_id);
    if state == Complete {
        captured.checked = true;
        captured.completed_at = Some(time());
    }
    TaskDetail {
        account_id: ACCOUNT.into(),
        project_id: PROJECT.into(),
        task_id: task_id.into(),
        task: Some(captured),
    }
}

fn read<'a>(
    scope: &'a SyncTarget,
    page: &'a str,
    notion: CompletionState,
    captured: &'a TaskDetail,
    seen: i64,
) -> CompletionReadback<'a> {
    CompletionReadback {
        target: scope,
        notion: NotionObservation {
            page_id: page,
            current: NotionCurrent::Status {
                state: notion,
                option_id: if notion == Complete { DONE } else { OPEN },
            },
        },
        notion_observed_at: at(seen),
        todoist_task_id: &captured.task_id,
        todoist_detail: Ok(captured),
        todoist_detail_observed_at: at(seen),
        todoist_active_entry: Read::Complete(captured.task.as_ref().filter(|task| !task.checked)),
        todoist_active_observed_at: at(seen),
        children: Children::Absent,
        section_verified: true,
    }
}

fn link_with_incomplete_baseline(writer: &StateWriter, page: &str, task_id: &str) {
    writer
        .link_verified(page, &task(page, task_id), time())
        .unwrap();
    writer
        .agree_completion(read(
            writer.read().target(),
            page,
            Incomplete,
            &detail(page, task_id, Incomplete),
            1,
        ))
        .unwrap();
}

fn seed_managed_title(writer: &StateWriter) {
    save_managed_fields(
        &writer.store.conn,
        PAGE,
        TASK,
        &timestamp(time()).unwrap(),
        &ConfirmedFields {
            content: Some(TITLE.into()),
            ..Default::default()
        },
    )
    .unwrap();
}

fn legacy_database() -> (tempfile::TempDir, Connection) {
    let directory = tempfile::tempdir().unwrap();
    let conn = Connection::open(directory.path().join(DATABASE_NAME)).unwrap();
    conn.execute_batch(include_str!("../schema.sql")).unwrap();
    conn.pragma_update(None, "application_id", APPLICATION_ID)
        .unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    conn.execute(
        "INSERT INTO target VALUES (1, ?1, ?2, ?3)",
        params![SOURCE, ACCOUNT, PROJECT],
    )
    .unwrap();
    (directory, conn)
}

fn version(conn: &Connection) -> i32 {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

#[test]
fn v1_migration_preserves_metadata_and_recovers_the_original_intent() {
    let (directory, conn) = legacy_database();
    let at_start = timestamp(time()).unwrap();
    let due = Deadline::DateOnly("2026-12-03".parse().unwrap());
    let labels = BTreeSet::from(["synthetic-label".to_owned()]);
    let line = Some(link(PAGE));
    conn.execute(
        "INSERT INTO bindings VALUES (?1, ?2, ?3, ?4, ?5, ?6, 2, ?7, ?8)",
        params![
            PAGE,
            TASK,
            at_start,
            timestamp(at(1)).unwrap(),
            TITLE,
            encode(&Some(&due)).unwrap(),
            encode(&labels).unwrap(),
            encode(&line).unwrap()
        ],
    )
    .unwrap();
    insert_binding(&conn, OTHER_PAGE, OTHER_TASK, &at_start).unwrap();
    let operation = update(title_change());
    let command_json = encode_batch(&[SyncCommand::Update {
        uuid: FIRST.into(),
        task_id: TASK.into(),
        content: Some("更新後の合成課題".into()),
        details: TaskDetails::default(),
    }])
    .unwrap();
    conn.execute(
        "INSERT INTO intents
            (uuid, page_id, kind, target_task_id, operation_json, command_json, prepared_at,
             first_possible_send_at, state)
         VALUES (?1, ?2, 'update', ?3, ?4, ?5, ?6, ?7, 'unknown')",
        params![
            FIRST,
            PAGE,
            TASK,
            encode(&operation).unwrap(),
            command_json,
            timestamp(at(2)).unwrap(),
            timestamp(at(3)).unwrap()
        ],
    )
    .unwrap();
    drop(conn);
    let path = directory.path().join(DATABASE_NAME);
    let created_at = fs::metadata(&path).unwrap().created().unwrap();

    StateStore::migrate(directory.path(), &target()).unwrap();
    StateStore::migrate(directory.path(), &target()).unwrap();
    assert_eq!(fs::metadata(path).unwrap().created().unwrap(), created_at);
    let writer = writer(&directory);
    assert_eq!(version(&writer.store.conn), 2);
    let binding = writer.read().binding(PAGE).unwrap().unwrap();
    assert_eq!(binding.task_id, TASK);
    assert_eq!(binding.linked_at, time());
    assert_eq!(binding.confirmed_at, Some(at(1)));
    assert_eq!(binding.managed.content.as_deref(), Some(TITLE));
    assert_eq!(binding.managed.due, Some(Some(due)));
    assert_eq!(binding.managed.priority, Some(2));
    assert_eq!(binding.managed.labels, Some(labels));
    assert_eq!(binding.managed.description_line, Some(line));
    let (state, baselines) = writer.read().completion_plan_state().unwrap();
    assert_eq!(state.bindings.len(), 2);
    assert_eq!(state.pending_page_ids, BTreeSet::from([PAGE.to_owned()]));
    assert!(baselines.is_empty());
    assert!(writer.read().completion_baseline(PAGE).unwrap().is_none());
    let intent = writer.read().pending_intents().unwrap().pop().unwrap();
    assert_eq!(intent.uuid(), FIRST);
    assert_eq!(intent.command_json(), command_json);
    assert_eq!(
        encode(intent.operation()).unwrap(),
        encode(&operation).unwrap()
    );
    assert_eq!(intent.state(), IntentState::Unknown);
    assert_eq!(intent.prepared_at(), at(2));
    assert_eq!(intent.first_possible_send_at(), Some(at(3)));
    assert_eq!(
        intent.replay_eligibility(at(4)).unwrap(),
        ReplayEligibility::RecheckRequired
    );
    writer
        .record_remote_success(
            &CommandResult {
                uuid: FIRST.into(),
                outcome: CommandOutcome::Updated,
            },
            at(5),
        )
        .unwrap();
    let mut updated = task(PAGE, TASK);
    updated.content = "更新後の合成課題".into();
    writer.confirm_readback(FIRST, &updated, at(6)).unwrap();
    assert!(writer.read().pending_intents().unwrap().is_empty());
    assert!(writer.read().completion_baseline(PAGE).unwrap().is_none());
}

#[test]
fn new_database_is_v2_and_unobserved_bindings_have_no_baseline() {
    let directory = directory();
    let writer = writer(&directory);
    assert_eq!(version(&writer.store.conn), 2);
    writer
        .link_verified(PAGE, &task(PAGE, TASK), time())
        .unwrap();
    assert!(writer.read().completion_baseline(PAGE).unwrap().is_none());
}

#[test]
fn only_explicit_migration_upgrades_v1_and_uses_the_writer_lock() {
    let (directory, conn) = legacy_database();
    let path = directory.path().join(DATABASE_NAME);
    let bytes = fs::read(path).unwrap();
    assert_eq!(
        StateStore::open_read_only(directory.path(), &target()).err(),
        Some(StateError::MigrationRequired)
    );
    assert!(!directory.path().join(LOCK_NAME).exists());
    assert_eq!(
        StateStore::open_writer(directory.path(), &target()).err(),
        Some(StateError::MigrationRequired)
    );
    assert_eq!(
        fs::read(directory.path().join(DATABASE_NAME)).unwrap(),
        bytes
    );

    let lock = acquire_lock(directory.path()).unwrap();
    assert_eq!(
        StateStore::migrate(directory.path(), &target()),
        Err(StateError::Busy)
    );
    drop(lock);
    let mut wrong = target();
    wrong.todoist_project_id = "OtherProject".into();
    assert_eq!(
        StateStore::migrate(directory.path(), &wrong),
        Err(StateError::ScopeMismatch)
    );
    assert_eq!(version(&conn), 1);
    conn.pragma_update(None, "user_version", 3).unwrap();
    assert_eq!(
        StateStore::migrate(directory.path(), &target()),
        Err(StateError::UnsupportedVersion)
    );
    conn.pragma_update(None, "user_version", 1).unwrap();
    conn.pragma_update(None, "application_id", 0).unwrap();
    assert_eq!(
        StateStore::migrate(directory.path(), &target()),
        Err(StateError::InvalidDatabase)
    );
    assert_eq!(version(&conn), 1);
}

#[test]
fn blocked_v1_migration_rolls_back_schema_and_version() {
    let (directory, conn) = legacy_database();
    insert_binding(&conn, PAGE, TASK, &timestamp(time()).unwrap()).unwrap();
    conn.execute_batch("CREATE TABLE completion_intents (collision INTEGER)")
        .unwrap();
    assert_eq!(
        StateStore::migrate(directory.path(), &target()),
        Err(StateError::Database)
    );
    assert_eq!(version(&conn), 1);
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE name IN ('binding_page_task', 'completion_baselines')",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(count, 0);
    assert_eq!(find_binding(&conn, PAGE).unwrap().unwrap().task_id, TASK);
    conn.execute_batch("DROP TABLE completion_intents").unwrap();
    StateStore::migrate(directory.path(), &target()).unwrap();
    assert_eq!(version(&conn), 2);
}

#[test]
fn both_directions_survive_reopen_with_distinct_recovery_rules() {
    const READBACK_CHILD: &str = "ASSIGNMENT_MANAGER_COMPLETION_READBACK_TEST_DIRECTORY";
    if let Some(path) = std::env::var_os(READBACK_CHILD) {
        assert_reopened_intents(Path::new(&path));
        return;
    }
    let directory = directory();
    let scope = target();
    let active = detail(PAGE, TASK, Incomplete);
    let done = detail(OTHER_PAGE, OTHER_TASK, Complete);
    {
        let writer = writer(&directory);
        link_with_incomplete_baseline(&writer, PAGE, TASK);
        link_with_incomplete_baseline(&writer, OTHER_PAGE, OTHER_TASK);
        for (uuid, operation, page, notion, captured) in [
            (
                FIRST,
                CompletionOperation::ToTodoist,
                PAGE,
                Complete,
                &active,
            ),
            (SECOND, to_notion(), OTHER_PAGE, Incomplete, &done),
        ] {
            writer
                .prepare_completion(
                    uuid,
                    operation,
                    approval(),
                    read(&scope, page, notion, captured, 2),
                    at(2),
                )
                .unwrap();
            let sent = writer
                .mark_completion_possible_send(uuid, read(&scope, page, notion, captured, 3), at(3))
                .unwrap();
            assert_eq!(sent.intent().first_possible_send_at(), Some(at(3)));
            let reader = StateStore::open_read_only(directory.path(), &scope).unwrap();
            assert_eq!(
                reader.completion_intent(uuid).unwrap().state(),
                IntentState::MayHaveSent
            );
        }
        writer.mark_completion_unknown(SECOND).unwrap();
    }
    for (uuid, page, task, kind, state, replay_deadline) in [
        (
            FIRST,
            PAGE,
            TASK,
            "complete_todoist",
            "may_have_sent",
            Some(at(3) + TimeDelta::days(13)),
        ),
        (
            SECOND,
            OTHER_PAGE,
            OTHER_TASK,
            "complete_notion",
            "unknown",
            None,
        ),
    ] {
        let info = StateStore::inspect_intent(directory.path(), &scope, uuid, at(4)).unwrap();
        assert_eq!(info.replay_deadline, replay_deadline);
        let info = serde_json::to_value(info).unwrap();
        assert_eq!(info["operation"], kind);
        assert_eq!(info["state"], state);
        assert_eq!(info["notion_page_id"], page);
        assert_eq!(info["todoist_task_id"], task);
        assert_eq!(info["saved_completion_approval_version"], APPROVAL_VERSION);
        assert_eq!(info["binding_matches"], true);
        assert!(info["remote_success_at"].is_null());
        assert!(!info.to_string().contains("synthetic-status"));
    }
    let child = crate::test_spawn_gate::spawn(Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "todoist_sync::state::tests::completion::both_directions_survive_reopen_with_distinct_recovery_rules"])
        .env(READBACK_CHILD, directory.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped()))
        .unwrap()
        .wait_with_output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
    assert_reopened_intents(directory.path());

    let writer = writer(&directory);
    assert!(
        writer
            .todoist_completion_for_replay(
                SECOND,
                read(&scope, OTHER_PAGE, Incomplete, &done, 4),
                at(4),
            )
            .unwrap()
            .is_none()
    );
    assert!(
        writer
            .todoist_completion_for_replay(
                FIRST,
                read(&scope, PAGE, Complete, &active, 4),
                at(3) + TimeDelta::days(13),
            )
            .unwrap()
            .is_none()
    );
    assert_eq!(
        writer
            .todoist_completion_for_replay(FIRST, read(&scope, PAGE, Complete, &active, 3), at(4),)
            .err(),
        Some(StateError::InvalidTimestamp)
    );
    let replay = writer
        .todoist_completion_for_replay(FIRST, read(&scope, PAGE, Complete, &active, 4), at(4))
        .unwrap()
        .unwrap();
    assert_eq!(replay.uuid(), FIRST);
    assert_eq!(replay.operation(), &CompletionOperation::ToTodoist);
    assert_eq!(replay.state(), IntentState::Unknown);
    assert_eq!(replay.first_possible_send_at(), Some(at(3)));
}

fn assert_reopened_intents(path: &Path) {
    let scope = target();
    let reader = StateStore::open_read_only(path, &scope).unwrap();
    let notion_intent = reader.completion_intent(SECOND).unwrap();
    let todoist_intent = reader.completion_intent(FIRST).unwrap();
    assert_eq!(reader.pending_completion_intents().unwrap().len(), 2);
    assert_eq!(notion_intent.operation(), &to_notion());
    assert_eq!(notion_intent.task_id(), OTHER_TASK);
    assert_eq!(notion_intent.expectation().before.notion, Incomplete);
    assert_eq!(notion_intent.expectation().after.todoist, Complete);
    assert_eq!(
        notion_intent.recovery(at(4)).unwrap(),
        CompletionRecovery::ReadbackOnly
    );
    assert_eq!(todoist_intent.operation(), &CompletionOperation::ToTodoist);
    assert_eq!(todoist_intent.target(), &scope);
    assert_eq!(todoist_intent.page_id(), PAGE);
    assert_eq!(todoist_intent.approval(), &approval());
    assert_eq!(todoist_intent.before().notion_option_id, DONE);
    for (now, eligibility) in [
        (at(2), ReplayEligibility::ClockReversed),
        (
            at(3) + TimeDelta::days(13) - TimeDelta::nanoseconds(1),
            ReplayEligibility::RecheckRequired,
        ),
        (
            at(3) + TimeDelta::days(13),
            ReplayEligibility::RetentionWindowClosed,
        ),
    ] {
        assert_eq!(
            todoist_intent.recovery(now).unwrap(),
            CompletionRecovery::TodoistReplay(eligibility)
        );
    }
}

#[test]
fn metadata_and_completion_share_pending_ownership_and_uuid_space() {
    let directory = directory();
    let scope = target();
    let writer = writer(&directory);
    let active = detail(PAGE, TASK, Incomplete);
    link_with_incomplete_baseline(&writer, PAGE, TASK);
    seed_managed_title(&writer);
    writer
        .prepare(PAGE, FIRST, update(title_change()), at(2))
        .unwrap();
    assert_eq!(
        writer.prepare_completion(
            SECOND,
            CompletionOperation::ToTodoist,
            approval(),
            read(&scope, PAGE, Complete, &active, 2),
            at(2)
        ),
        Err(StateError::PendingOperation)
    );
    assert_eq!(
        writer.agree_completion(read(&scope, PAGE, Incomplete, &active, 2)),
        Err(StateError::PendingOperation)
    );
    writer
        .mark_possible_send(FIRST, at(3))
        .unwrap()
        .reject(FirstSendRejection::Request(SyncError::Rejected(
            TodoistError::Forbidden,
        )))
        .unwrap();
    assert_eq!(
        writer.prepare_completion(
            FIRST,
            CompletionOperation::ToTodoist,
            approval(),
            read(&scope, PAGE, Complete, &active, 4),
            at(4)
        ),
        Err(StateError::DuplicateUuid)
    );
    writer
        .prepare_completion(
            SECOND,
            CompletionOperation::ToTodoist,
            approval(),
            read(&scope, PAGE, Complete, &active, 4),
            at(4),
        )
        .unwrap();
    assert_eq!(
        writer.prepare(PAGE, THIRD, update(title_change()), at(5)),
        Err(StateError::PendingOperation)
    );
    assert_eq!(
        writer.prepare_completion(
            THIRD,
            CompletionOperation::ToTodoist,
            approval(),
            read(&scope, PAGE, Complete, &active, 5),
            at(5)
        ),
        Err(StateError::PendingOperation)
    );
    assert_eq!(
        writer.prepare(OTHER_PAGE, SECOND, create(OTHER_PAGE, TEMP_A), at(5)),
        Err(StateError::DuplicateUuid)
    );
    assert_eq!(
        writer.prepare(OTHER_PAGE, THIRD, create(OTHER_PAGE, SECOND), at(5)),
        Err(StateError::DuplicateUuid)
    );
    writer
        .prepare(OTHER_PAGE, THIRD, create(OTHER_PAGE, TEMP_A), at(5))
        .unwrap();
    assert_eq!(
        writer.read().plan_state().unwrap().pending_page_ids,
        BTreeSet::from([PAGE.to_owned(), OTHER_PAGE.to_owned()])
    );
    assert_eq!(writer.read().summary().unwrap().pending(), 2);
    assert_eq!(writer.read().pending_intents().unwrap().len(), 1);
    assert_eq!(
        writer.agree_completion(read(&scope, PAGE, Incomplete, &active, 5)),
        Err(StateError::PendingOperation)
    );
}

#[test]
fn completion_payload_and_cross_table_exclusion_are_enforced_in_sqlite() {
    let directory = directory();
    let scope = target();
    let writer = writer(&directory);
    let active = detail(PAGE, TASK, Incomplete);
    link_with_incomplete_baseline(&writer, PAGE, TASK);
    seed_managed_title(&writer);
    writer
        .prepare(PAGE, SECOND, update(title_change()), at(2))
        .unwrap();
    writer
        .mark_possible_send(SECOND, at(3))
        .unwrap()
        .reject(FirstSendRejection::Request(SyncError::Rejected(
            TodoistError::Forbidden,
        )))
        .unwrap();
    writer
        .prepare_completion(
            FIRST,
            CompletionOperation::ToTodoist,
            approval(),
            read(&scope, PAGE, Complete, &active, 4),
            at(4),
        )
        .unwrap();
    let conn = &writer.store.conn;
    for statement in [
        "UPDATE completion_intents SET operation_json='{}'",
        "UPDATE completion_intents SET before_json='{}'",
        "UPDATE completion_intents SET approval_json='{}'",
        "UPDATE completion_intents SET task_id='OtherSyntheticTask'",
        "DELETE FROM completion_intents",
        "INSERT OR REPLACE INTO completion_intents SELECT * FROM completion_intents",
        "INSERT OR REPLACE INTO completion_intents
             SELECT 'different', page_id, task_id, operation_json, approval_json, before_json,
                    prepared_at, NULL, NULL, NULL, NULL, 'prepared' FROM completion_intents",
        "UPDATE intents SET state='unknown', failure_code=NULL",
        "INSERT INTO intents SELECT 'different', page_id, kind, temp_id, target_task_id,
             operation_json, command_json, prepared_at, NULL, NULL, NULL, 'prepared', NULL, NULL
             FROM intents",
    ] {
        assert!(conn.execute(statement, []).is_err(), "{statement}");
    }
    assert_eq!(
        writer.read().completion_intent(FIRST).unwrap().approval(),
        &approval()
    );
    writer
        .mark_completion_possible_send(FIRST, read(&scope, PAGE, Complete, &active, 5), at(5))
        .unwrap()
        .reject(at(6))
        .unwrap();
    assert_eq!(
        writer
            .read()
            .completion_intent(FIRST)
            .unwrap()
            .rejected_at(),
        Some(at(6))
    );
    writer
        .prepare(PAGE, THIRD, update(title_change()), at(7))
        .unwrap();
    assert!(
        conn.execute(
            "UPDATE completion_intents SET state='unknown', rejected_at=NULL",
            []
        )
        .is_err()
    );
    assert!(conn.execute(
        "INSERT INTO completion_intents SELECT 'different', page_id, task_id, operation_json,
            approval_json, before_json, prepared_at, NULL, NULL, NULL, NULL, 'prepared' FROM completion_intents",
        [],
    ).is_err());
}

#[test]
fn baselines_require_fresh_matching_observations() {
    let directory = directory();
    let scope = target();
    let writer = writer(&directory);
    let active = detail(PAGE, TASK, Incomplete);
    let complete = detail(PAGE, TASK, Complete);
    writer
        .link_verified(PAGE, &task(PAGE, TASK), time())
        .unwrap();
    assert_eq!(
        writer.prepare_completion(
            FIRST,
            CompletionOperation::ToTodoist,
            approval(),
            read(&scope, PAGE, Complete, &active, 1),
            at(1)
        ),
        Err(StateError::ReadbackMismatch)
    );
    writer
        .agree_completion(read(&scope, PAGE, Complete, &complete, 1))
        .unwrap();
    assert_eq!(
        writer.agree_completion(read(&scope, PAGE, Incomplete, &complete, 2)),
        Err(StateError::ReadbackMismatch)
    );
    let mut failed = read(&scope, PAGE, Incomplete, &active, 2);
    failed.todoist_active_entry = Read::Failed;
    let mut conflict = read(&scope, PAGE, Incomplete, &active, 2);
    conflict.todoist_active_entry = Read::Complete(None);
    let mut moved = read(&scope, PAGE, Incomplete, &active, 2);
    let mut moved_detail = detail(PAGE, TASK, Incomplete);
    moved_detail.task = None;
    moved.todoist_detail = Ok(&moved_detail);
    moved.todoist_active_entry = Read::Complete(None);
    let mut missing = read(&scope, PAGE, Incomplete, &active, 2);
    missing.todoist_detail = Err(TodoistError::NotFound);
    missing.todoist_active_entry = Read::Complete(None);
    let mut notion_unknown = read(&scope, PAGE, Incomplete, &active, 2);
    notion_unknown.notion.current = NotionCurrent::Unclassified;
    for unconfirmed in [failed, conflict, moved, missing, notion_unknown] {
        assert_eq!(
            writer.agree_completion(unconfirmed),
            Err(StateError::ReadbackMismatch)
        );
    }
    let mut other = target();
    other.todoist_account_id = "OtherAccount".into();
    assert_eq!(
        writer.agree_completion(read(&other, PAGE, Incomplete, &active, 2)),
        Err(StateError::ScopeMismatch)
    );
    assert_eq!(
        writer.agree_completion(read(&scope, PAGE, Incomplete, &active, 1)),
        Err(StateError::InvalidTimestamp)
    );
    let mut mixed = read(&scope, PAGE, Incomplete, &active, 2);
    mixed.todoist_active_observed_at = at(1);
    assert_eq!(
        writer.agree_completion(mixed),
        Err(StateError::InvalidTimestamp)
    );
    assert_eq!(
        writer
            .read()
            .completion_baseline(PAGE)
            .unwrap()
            .unwrap()
            .as_plan_record()
            .state,
        Complete
    );
    writer
        .agree_completion(read(&scope, PAGE, Incomplete, &active, 2))
        .unwrap();
    let baseline = writer.read().completion_baseline(PAGE).unwrap().unwrap();
    assert_eq!(baseline.as_plan_record().state, Incomplete);
    assert_eq!(baseline.evidence().notion_option_id, OPEN);
    assert_eq!(baseline.confirmed_at(), at(2));
}

#[test]
fn successful_send_requires_separate_fresh_readback_and_commits_with_baseline() {
    let directory = directory();
    let scope = target();
    let active = detail(PAGE, TASK, Incomplete);
    let complete = detail(PAGE, TASK, Complete);
    let writer = writer(&directory);
    link_with_incomplete_baseline(&writer, PAGE, TASK);
    writer
        .prepare_completion(
            FIRST,
            CompletionOperation::ToTodoist,
            approval(),
            read(&scope, PAGE, Complete, &active, 2),
            at(2),
        )
        .unwrap();
    assert_eq!(
        writer.record_completion_success(FIRST, at(2)),
        Err(StateError::InvalidTransition)
    );
    assert_eq!(
        writer.mark_completion_unknown(FIRST),
        Err(StateError::InvalidTransition)
    );
    assert_eq!(
        writer.confirm_completion_readback(FIRST, read(&scope, PAGE, Complete, &complete, 3)),
        Err(StateError::InvalidTransition)
    );
    assert_eq!(
        writer
            .mark_completion_possible_send(FIRST, read(&scope, PAGE, Incomplete, &active, 3), at(3))
            .err(),
        Some(StateError::ReadbackMismatch)
    );
    writer
        .mark_completion_possible_send(FIRST, read(&scope, PAGE, Complete, &active, 3), at(3))
        .unwrap();
    assert_eq!(
        writer
            .mark_completion_possible_send(FIRST, read(&scope, PAGE, Complete, &active, 3), at(3))
            .err(),
        Some(StateError::InvalidTransition)
    );
    assert_eq!(
        writer.record_completion_success(FIRST, at(2)),
        Err(StateError::InvalidTimestamp)
    );
    writer.record_completion_success(FIRST, at(4)).unwrap();
    assert_eq!(
        writer
            .read()
            .completion_intent(FIRST)
            .unwrap()
            .recovery(at(4))
            .unwrap(),
        CompletionRecovery::ReadbackOnly
    );
    assert_eq!(
        writer.confirm_completion_readback(FIRST, read(&scope, PAGE, Complete, &complete, 4)),
        Err(StateError::InvalidTimestamp)
    );
    assert_eq!(
        writer.confirm_completion_readback(FIRST, read(&scope, PAGE, Complete, &active, 5)),
        Err(StateError::ReadbackMismatch)
    );

    writer
        .store
        .conn
        .execute_batch(
            "CREATE TEMP TRIGGER reject_confirmation BEFORE UPDATE OF state ON completion_intents
         WHEN NEW.state='confirmed' BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END;",
        )
        .unwrap();
    assert_eq!(
        writer.confirm_completion_readback(FIRST, read(&scope, PAGE, Complete, &complete, 5)),
        Err(StateError::Database)
    );
    assert_eq!(
        writer
            .read()
            .completion_baseline(PAGE)
            .unwrap()
            .unwrap()
            .as_plan_record()
            .state,
        Incomplete
    );
    assert_eq!(
        writer.read().completion_intent(FIRST).unwrap().state(),
        IntentState::RemoteSucceeded
    );
    writer
        .store
        .conn
        .execute_batch("DROP TRIGGER reject_confirmation")
        .unwrap();
    writer
        .confirm_completion_readback(FIRST, read(&scope, PAGE, Complete, &complete, 5))
        .unwrap();
    assert_eq!(
        writer.require_completion_review(FIRST),
        Err(StateError::InvalidTransition)
    );
    drop(writer);

    let reader = StateStore::open_read_only(directory.path(), &scope).unwrap();
    let intent = reader.completion_intent(FIRST).unwrap();
    assert_eq!(intent.state(), IntentState::Confirmed);
    assert_eq!(intent.remote_success_at(), Some(at(4)));
    assert_eq!(intent.confirmed_at(), Some(at(5)));
    let baseline = reader.completion_baseline(PAGE).unwrap().unwrap();
    assert_eq!(baseline.as_plan_record().state, Complete);
    assert_eq!(baseline.confirmed_at(), at(5));
    assert!(reader.plan_state().unwrap().pending_page_ids.is_empty());
}

#[test]
fn uncertain_notion_write_resolves_only_with_the_expected_option_and_both_sides() {
    let directory = directory();
    let scope = target();
    let complete = detail(PAGE, TASK, Complete);
    let writer = writer(&directory);
    link_with_incomplete_baseline(&writer, PAGE, TASK);
    writer
        .prepare_completion(
            FIRST,
            to_notion(),
            approval(),
            read(&scope, PAGE, Incomplete, &complete, 2),
            at(2),
        )
        .unwrap();
    writer
        .mark_completion_possible_send(FIRST, read(&scope, PAGE, Incomplete, &complete, 3), at(3))
        .unwrap();
    writer.mark_completion_unknown(FIRST).unwrap();
    assert_eq!(
        writer.confirm_completion_readback(FIRST, read(&scope, PAGE, Incomplete, &complete, 4)),
        Err(StateError::ReadbackMismatch)
    );
    let mut alternate = read(&scope, PAGE, Complete, &complete, 5);
    alternate.notion.current = NotionCurrent::Status {
        state: Complete,
        option_id: "other-done",
    };
    assert_eq!(
        writer.confirm_completion_readback(FIRST, alternate),
        Err(StateError::ReadbackMismatch)
    );
    writer.require_completion_review(FIRST).unwrap();
    writer
        .confirm_completion_readback(FIRST, read(&scope, PAGE, Complete, &complete, 6))
        .unwrap();
    let intent = writer.read().completion_intent(FIRST).unwrap();
    assert_eq!(intent.state(), IntentState::Confirmed);
    assert_eq!(intent.remote_success_at(), None);
    assert_eq!(intent.confirmed_at(), Some(at(6)));
    assert_eq!(
        writer.record_completion_success(FIRST, at(7)),
        Err(StateError::InvalidTransition)
    );
}
