use std::{
    collections::BTreeSet,
    process::{Child, Command, Stdio},
    thread,
    time::Instant,
};

use chrono::TimeDelta;

use crate::{
    notion::{NotionAssignmentPage, NotionAssignmentSnapshot},
    todoist::{
        Account, CommandOutcome, CommandResult, DueDate, Project, ProjectVisibility, SyncError,
        TaskDue, TodoistError,
    },
    todoist_sync::{
        Change, ChangeLimits, CreateFields, MappingSettings, PlanAction, PlanInput,
        TodoistSnapshot, UpdateFields, plan_sync,
    },
};

use super::*;

#[path = "tests/completion.rs"]
mod completion;

const SOURCE: &str = "00000000-0000-4000-8000-0000000000aa";
const PAGE: &str = "00000000-0000-4000-8000-0000000000ab";
const OTHER_PAGE: &str = "00000000-0000-4000-8000-0000000000ac";
const FIRST: &str = "00000000-0000-4000-8000-000000000001";
const SECOND: &str = "00000000-0000-4000-8000-000000000002";
const THIRD: &str = "00000000-0000-4000-8000-000000000003";
const TEMP_A: &str = "00000000-0000-4000-8000-000000000011";
const TEMP_B: &str = "00000000-0000-4000-8000-000000000012";
const ACCOUNT: &str = "SyntheticAccount";
const PROJECT: &str = "SyntheticProject";
const TASK: &str = "SyntheticTask";
const TITLE: &str = "提出課題（合成）";
const CHILD: &str = "ASSIGNMENT_MANAGER_TODOIST_LOCK_TEST_DIRECTORY";

fn target() -> SyncTarget {
    SyncTarget {
        notion_data_source_id: SOURCE.into(),
        todoist_account_id: ACCOUNT.into(),
        todoist_project_id: PROJECT.into(),
    }
}

fn time() -> DateTime<Utc> {
    "2026-11-28T12:00:00.123456789Z".parse().unwrap()
}

fn link(page: &str) -> String {
    format!(
        "[Notionで開く](https://www.notion.so/{})",
        page.replace('-', "")
    )
}

fn task(page: &str, task_id: &str) -> Task {
    Task {
        id: task_id.into(),
        user_id: ACCOUNT.into(),
        project_id: PROJECT.into(),
        content: TITLE.into(),
        description: link(page),
        labels: Vec::new(),
        priority: 1,
        due: None,
        checked: false,
        is_deleted: false,
        parent_id: None,
        section_id: None,
        updated_at: None,
        completed_at: None,
    }
}

fn create(page: &str, temp_id: &str) -> IntentOperation {
    IntentOperation::Create {
        temp_id: temp_id.into(),
        fields: CreateFields {
            content: TITLE.into(),
            description: link(page),
            due: None,
            priority: None,
            labels: BTreeSet::new(),
        },
    }
}

fn update(changes: UpdateFields) -> IntentOperation {
    IntentOperation::Update {
        task_id: TASK.into(),
        changes: Box::new(changes),
    }
}

fn title_change() -> UpdateFields {
    UpdateFields {
        content: Some(Change {
            before: TITLE.into(),
            after: "更新後の合成課題".into(),
        }),
        ..UpdateFields::default()
    }
}

fn success(uuid: &str, task_id: &str) -> CommandResult {
    CommandResult {
        uuid: uuid.into(),
        outcome: CommandOutcome::Created {
            task_id: task_id.into(),
        },
    }
}

fn directory() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    StateStore::initialize(directory.path(), &target()).unwrap();
    directory
}

fn writer(directory: &tempfile::TempDir) -> StateWriter {
    StateStore::open_writer(directory.path(), &target()).unwrap()
}

fn create_and_confirm(writer: &StateWriter) {
    writer
        .prepare(PAGE, FIRST, create(PAGE, TEMP_A), time())
        .unwrap();
    writer.mark_possible_send(FIRST, time()).unwrap();
    writer
        .record_remote_success(&success(FIRST, TASK), time())
        .unwrap();
    writer
        .confirm_readback(FIRST, &task(PAGE, TASK), time())
        .unwrap();
}

#[test]
fn initialization_is_explicit_and_refuses_to_overwrite_an_existing_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(DATABASE_NAME);
    assert_eq!(
        StateStore::open_read_only(directory.path(), &target()).err(),
        Some(StateError::MissingDatabase)
    );
    assert_eq!(
        StateStore::open_writer(directory.path(), &target()).err(),
        Some(StateError::MissingDatabase)
    );
    assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    fs::write(&path, b"foreign contents").unwrap();
    assert_eq!(
        StateStore::initialize(directory.path(), &target()),
        Err(StateError::AlreadyInitialized)
    );
    assert_eq!(fs::read(&path).unwrap(), b"foreign contents");
    assert_eq!(
        StateStore::open_read_only(directory.path(), &target()).err(),
        Some(StateError::InvalidDatabase)
    );
}

#[test]
fn failed_initialization_does_not_publish_a_partial_database() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(DATABASE_NAME);
    assert_eq!(
        initialize(directory.path(), &target(), || Err(StateError::Io)),
        Err(StateError::Io)
    );
    assert!(!path.exists());
    assert_eq!(directory.path().read_dir().unwrap().count(), 1);
    assert_eq!(
        StateStore::open_read_only(directory.path(), &target()).err(),
        Some(StateError::MissingDatabase)
    );
    let lock = acquire_lock(directory.path()).unwrap();
    assert_eq!(
        StateStore::initialize(directory.path(), &target()),
        Err(StateError::Busy)
    );
    drop(lock);
    StateStore::initialize(directory.path(), &target()).unwrap();
    assert!(
        StateStore::open_read_only(directory.path(), &target())
            .unwrap()
            .plan_state()
            .unwrap()
            .bindings
            .is_empty()
    );
}

#[test]
fn database_version_and_schema_are_checked_before_use() {
    let directory = directory();
    let path = directory.path().join(DATABASE_NAME);
    let conn = Connection::open(path).unwrap();
    conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    assert_eq!(
        StateStore::open_writer(directory.path(), &target()).err(),
        Some(StateError::UnsupportedVersion)
    );
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)
        .unwrap();
    conn.execute_batch("DROP INDEX one_pending_intent_per_page")
        .unwrap();
    assert_eq!(
        StateStore::open_read_only(directory.path(), &target()).err(),
        Some(StateError::InvalidDatabase)
    );
    conn.pragma_update(None, "application_id", 0x414d4e53)
        .unwrap();
    assert_eq!(
        StateStore::open_read_only(directory.path(), &target()).err(),
        Some(StateError::InvalidDatabase)
    );
}

#[test]
fn scope_matches_normalized_notion_id_and_case_sensitive_todoist_ids() {
    let directory = directory();
    let mut input = target();
    input.notion_data_source_id = SOURCE.replace('-', "").to_uppercase();
    assert_eq!(
        StateStore::open_read_only(directory.path(), &input)
            .unwrap()
            .target(),
        &target()
    );
    input.notion_data_source_id = OTHER_PAGE.into();
    assert_eq!(
        StateStore::open_read_only(directory.path(), &input).err(),
        Some(StateError::ScopeMismatch)
    );
    input = target();
    input.todoist_account_id = ACCOUNT.to_lowercase();
    assert_eq!(
        StateStore::open_writer(directory.path(), &input).err(),
        Some(StateError::ScopeMismatch)
    );
    input = target();
    input.todoist_project_id = PROJECT.to_lowercase();
    assert_eq!(
        StateStore::open_writer(directory.path(), &input).err(),
        Some(StateError::ScopeMismatch)
    );
    assert_eq!(
        StateStore::initialize(directory.path(), &input),
        Err(StateError::AlreadyInitialized)
    );
}

#[test]
fn verified_bindings_enforce_scope_and_unique_page_and_task_ownership() {
    let directory = directory();
    let writer = writer(&directory);
    let mut row = task(PAGE, TASK);
    row.user_id = ACCOUNT.to_lowercase();
    assert_eq!(
        writer.link_verified(PAGE, &row, time()),
        Err(StateError::ScopeMismatch)
    );
    row.user_id = ACCOUNT.into();
    row.project_id = "OtherProject".into();
    assert_eq!(
        writer.link_verified(PAGE, &row, time()),
        Err(StateError::ScopeMismatch)
    );
    row.project_id = PROJECT.into();
    writer
        .link_verified(&PAGE.replace('-', "").to_uppercase(), &row, time())
        .unwrap();
    assert_eq!(
        writer.link_verified(OTHER_PAGE, &row, time()),
        Err(StateError::OwnershipConflict)
    );
    assert_eq!(
        writer.link_verified(PAGE, &task(PAGE, "OtherTask"), time()),
        Err(StateError::OwnershipConflict)
    );
    drop(writer);
    let reader = StateStore::open_read_only(directory.path(), &target()).unwrap();
    let binding = reader.binding(&PAGE.to_uppercase()).unwrap().unwrap();
    assert_eq!(binding.page_id, PAGE);
    assert_eq!(binding.task_id, TASK);
    assert_eq!(binding.linked_at, time());
    assert!(binding.confirmed_at.is_none());
    assert!(binding.managed.content.is_none());
    assert!(binding.managed.due.is_none());
    assert!(binding.managed.labels.is_none());
    assert!(binding.managed.description_line.is_none());
    assert!(reader.binding(OTHER_PAGE).unwrap().is_none());
}

#[test]
fn prepared_payload_and_ids_are_preserved_and_cannot_be_reused_for_another_operation() {
    let directory = directory();
    let writer = writer(&directory);
    writer
        .prepare(&PAGE.to_uppercase(), FIRST, create(PAGE, TEMP_A), time())
        .unwrap();
    let record = writer.read().intent(FIRST).unwrap();
    let saved = record.command_json().to_owned();
    let json: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(json[0]["type"], "item_add");
    assert_eq!(json[0]["uuid"], FIRST);
    assert_eq!(json[0]["temp_id"], TEMP_A);
    assert_eq!(json[0]["args"]["project_id"], PROJECT);
    assert_eq!(json[0]["args"]["content"], TITLE);
    assert_eq!(json[0]["args"]["description"], link(PAGE));
    assert!(json[0]["args"].get("due").is_none());
    assert_eq!(record.page_id(), PAGE);
    assert_eq!(record.prepared_at(), time());
    assert_eq!(record.state(), IntentState::Prepared);
    assert_eq!(
        record.replay_eligibility(time()),
        Ok(ReplayEligibility::NotYetSent)
    );
    assert_eq!(
        writer.prepare(OTHER_PAGE, FIRST, create(OTHER_PAGE, TEMP_B), time()),
        Err(StateError::DuplicateUuid)
    );
    assert_eq!(
        writer.prepare(OTHER_PAGE, SECOND, create(OTHER_PAGE, TEMP_A), time()),
        Err(StateError::DuplicateUuid)
    );
    assert_eq!(
        writer.prepare(OTHER_PAGE, TEMP_A, create(OTHER_PAGE, TEMP_B), time()),
        Err(StateError::DuplicateUuid)
    );
    assert_eq!(
        writer.prepare(PAGE, SECOND, create(PAGE, TEMP_B), time()),
        Err(StateError::PendingOperation)
    );
    assert_eq!(
        writer.link_verified(PAGE, &task(PAGE, TASK), time()),
        Err(StateError::PendingOperation)
    );
    assert!(
        writer
            .store
            .conn
            .execute("UPDATE intents SET command_json='tampered'", [])
            .is_err()
    );
    drop(writer);
    let reader = StateStore::open_read_only(directory.path(), &target()).unwrap();
    assert_eq!(reader.intent(FIRST).unwrap().command_json(), saved);
}

#[test]
fn interruption_before_and_after_the_first_possible_send_is_distinguishable() {
    let directory = directory();
    let mut store = writer(&directory);
    store
        .prepare(PAGE, FIRST, create(PAGE, TEMP_A), time())
        .unwrap();
    assert_eq!(
        store
            .mark_possible_send(FIRST, time() - TimeDelta::seconds(1))
            .err(),
        Some(StateError::InvalidTimestamp)
    );
    drop(store);
    store = writer(&directory);
    assert_eq!(
        store.read().intent(FIRST).unwrap().state(),
        IntentState::Prepared
    );
    let send = store.mark_possible_send(FIRST, time()).unwrap();
    assert!(
        matches!(send.command(), crate::todoist::SyncCommand::Add { uuid, temp_id, .. } if uuid == FIRST && temp_id == TEMP_A)
    );
    drop(send);
    drop(store);
    store = writer(&directory);
    let record = store.read().intent(FIRST).unwrap();
    assert_eq!(record.state(), IntentState::MayHaveSent);
    assert_eq!(record.first_possible_send_at(), Some(time()));
    assert_eq!(
        store.mark_possible_send(FIRST, time()).err(),
        Some(StateError::InvalidTransition)
    );
    store.mark_unknown(FIRST).unwrap();
    drop(store);
    let reader = StateStore::open_read_only(directory.path(), &target()).unwrap();
    assert_eq!(reader.intent(FIRST).unwrap().state(), IntentState::Unknown);
    assert_eq!(
        reader.plan_state().unwrap().pending_page_ids,
        BTreeSet::from([PAGE.to_owned()])
    );
}

#[test]
fn replay_window_is_conservative_and_does_not_grant_permission_to_send() {
    let directory = directory();
    let writer = writer(&directory);
    writer
        .prepare(PAGE, FIRST, create(PAGE, TEMP_A), time())
        .unwrap();
    let first = time() + TimeDelta::hours(3);
    writer.mark_possible_send(FIRST, first).unwrap();
    writer.mark_unknown(FIRST).unwrap();
    let record = writer.read().intent(FIRST).unwrap();
    assert_eq!(record.target(), &target());
    assert_eq!(
        record.replay_eligibility(first - TimeDelta::milliseconds(1)),
        Ok(ReplayEligibility::ClockReversed)
    );
    assert_eq!(
        record.replay_eligibility(first + TimeDelta::days(13) - TimeDelta::seconds(1)),
        Ok(ReplayEligibility::RecheckRequired)
    );
    assert_eq!(
        record.replay_eligibility(first + TimeDelta::days(13)),
        Ok(ReplayEligibility::RetentionWindowClosed)
    );
    assert_eq!(
        record.replay_eligibility(first + TimeDelta::days(14)),
        Ok(ReplayEligibility::RetentionWindowClosed)
    );
    assert_eq!(
        record.replay_eligibility("1969-12-31T23:59:59Z".parse().unwrap()),
        Err(StateError::InvalidTimestamp)
    );
    assert_eq!(
        writer.read().intent(FIRST).unwrap().state(),
        IntentState::Unknown
    );
    writer.require_review(FIRST).unwrap();
    assert_eq!(
        writer
            .read()
            .intent(FIRST)
            .unwrap()
            .replay_eligibility(first),
        Ok(ReplayEligibility::StateDisallowsReplay)
    );
    assert_eq!(
        writer.prepare(PAGE, SECOND, create(PAGE, TEMP_B), first),
        Err(StateError::PendingOperation)
    );
}

#[test]
fn only_a_definitive_first_send_rejection_releases_an_intent_without_success() {
    let directory = directory();
    let writer = writer(&directory);
    writer
        .prepare(PAGE, FIRST, create(PAGE, TEMP_A), time())
        .unwrap();
    assert_eq!(
        writer.record_remote_success(&success(FIRST, TASK), time()),
        Err(StateError::InvalidTransition)
    );
    assert_eq!(
        writer.mark_unknown(FIRST),
        Err(StateError::InvalidTransition)
    );
    let send = writer.mark_possible_send(FIRST, time()).unwrap();
    send.reject(FirstSendRejection::Command(&CommandResult {
        uuid: FIRST.into(),
        outcome: CommandOutcome::Rejected { error_code: 20 },
    }))
    .unwrap();
    assert_eq!(
        writer.read().intent(FIRST).unwrap().state(),
        IntentState::Failed
    );
    assert_eq!(
        writer.read().intent(FIRST).unwrap().failure_code(),
        Some(20)
    );
    assert_eq!(
        writer.require_review(FIRST),
        Err(StateError::InvalidTransition)
    );
    writer
        .prepare(PAGE, SECOND, create(PAGE, TEMP_B), time())
        .unwrap();
    let send = writer.mark_possible_send(SECOND, time()).unwrap();
    writer.mark_unknown(SECOND).unwrap();
    assert_eq!(
        send.reject(FirstSendRejection::Request(SyncError::Rejected(
            TodoistError::Unauthorized
        ))),
        Err(StateError::InvalidTransition)
    );
    assert_eq!(
        writer.read().intent(SECOND).unwrap().state(),
        IntentState::Unknown
    );
    assert_eq!(
        writer.prepare(
            PAGE,
            THIRD,
            create(PAGE, "00000000-0000-4000-8000-000000000013"),
            time()
        ),
        Err(StateError::PendingOperation)
    );
}

#[test]
fn rejection_must_match_the_first_attempt_and_be_definitive() {
    let directory = directory();
    let writer = writer(&directory);
    writer
        .prepare(PAGE, FIRST, create(PAGE, TEMP_A), time())
        .unwrap();
    let send = writer.mark_possible_send(FIRST, time()).unwrap();
    assert_eq!(
        send.reject(FirstSendRejection::Command(&CommandResult {
            uuid: SECOND.into(),
            outcome: CommandOutcome::Rejected { error_code: 20 },
        })),
        Err(StateError::InvalidInput)
    );
    assert_eq!(
        writer.read().intent(FIRST).unwrap().state(),
        IntentState::MayHaveSent
    );

    writer
        .prepare(OTHER_PAGE, SECOND, create(OTHER_PAGE, TEMP_B), time())
        .unwrap();
    let send = writer.mark_possible_send(SECOND, time()).unwrap();
    assert_eq!(
        send.reject(FirstSendRejection::Request(SyncError::OutcomeUnknown(
            TodoistError::Timeout
        ))),
        Err(StateError::InvalidInput)
    );
    assert_eq!(
        writer.read().intent(SECOND).unwrap().state(),
        IntentState::MayHaveSent
    );
}

#[test]
fn known_task_binding_survives_a_readback_failure_and_only_readback_confirms_fields() {
    let directory = directory();
    let mut store = writer(&directory);
    let mut operation = create(PAGE, TEMP_A);
    if let IntentOperation::Create { fields, .. } = &mut operation {
        fields.labels = BTreeSet::from(["合成ラベル".into(), "Algorithms".into()]);
    }
    store.prepare(PAGE, FIRST, operation, time()).unwrap();
    store.mark_possible_send(FIRST, time()).unwrap();
    store
        .record_remote_success(&success(FIRST, TASK), time())
        .unwrap();
    let pending = store.read().binding(PAGE).unwrap().unwrap();
    assert_eq!(pending.task_id, TASK);
    assert!(pending.managed.labels.is_none());
    assert!(pending.managed.due.is_none());
    assert!(pending.confirmed_at.is_none());
    assert_eq!(
        store.confirm_readback(FIRST, &task(PAGE, TASK), time()),
        Err(StateError::ReadbackMismatch)
    );
    drop(store);
    store = writer(&directory);
    assert_eq!(
        store.read().intent(FIRST).unwrap().state(),
        IntentState::RemoteSucceeded
    );
    assert_eq!(
        store.prepare(PAGE, SECOND, create(PAGE, TEMP_B), time()),
        Err(StateError::PendingOperation)
    );
    assert_eq!(
        store.record_remote_success(&success(FIRST, "DifferentTask"), time()),
        Err(StateError::OwnershipConflict)
    );
    store
        .record_remote_success(&success(FIRST, TASK), time())
        .unwrap();
    let mut readback = task(PAGE, TASK);
    readback.labels = vec!["合成ラベル".into(), "Algorithms".into()];
    store.confirm_readback(FIRST, &readback, time()).unwrap();
    assert_eq!(
        store.mark_possible_send(FIRST, time()).err(),
        Some(StateError::InvalidTransition)
    );
    assert_eq!(
        store.prepare(PAGE, SECOND, create(PAGE, TEMP_B), time()),
        Err(StateError::OwnershipConflict)
    );
    drop(store);
    let reader = StateStore::open_read_only(directory.path(), &target()).unwrap();
    let binding = reader.binding(PAGE).unwrap().unwrap();
    assert_eq!(binding.managed.content.as_deref(), Some(TITLE));
    assert_eq!(binding.managed.due, Some(None));
    assert!(binding.managed.priority.is_none());
    assert_eq!(
        binding.managed.labels,
        Some(BTreeSet::from(["Algorithms".into(), "合成ラベル".into()]))
    );
    assert_eq!(binding.managed.description_line, Some(Some(link(PAGE))));
    assert_eq!(binding.confirmed_at, Some(time()));
    assert!(reader.pending_intents().unwrap().is_empty());
    assert_eq!(
        reader.intent(FIRST).unwrap().state(),
        IntentState::Confirmed
    );
}

#[test]
fn update_records_the_binding_and_checks_both_expected_field_values() {
    let directory = directory();
    let writer = writer(&directory);
    writer
        .link_verified(OTHER_PAGE, &task(OTHER_PAGE, "Existing"), time())
        .unwrap();
    assert_eq!(
        writer.prepare(
            OTHER_PAGE,
            SECOND,
            IntentOperation::Update {
                task_id: "Existing".into(),
                changes: Box::new(title_change()),
            },
            time()
        ),
        Err(StateError::InvalidInput)
    );
    create_and_confirm(&writer);
    let due_at: DateTime<Utc> = "2026-11-29T00:00:00Z".parse().unwrap();
    let changes = UpdateFields {
        due: Some(Change {
            before: None,
            after: Some(Deadline::DateTime(due_at)),
        }),
        ..title_change()
    };
    writer
        .prepare(PAGE, SECOND, update(changes), time())
        .unwrap();
    let record = writer.read().intent(SECOND).unwrap();
    let json: serde_json::Value = serde_json::from_str(record.command_json()).unwrap();
    assert_eq!(json[0]["args"]["id"], TASK);
    assert_eq!(json[0]["args"]["due"]["date"], "2026-11-29T00:00:00Z");
    let mut readback = task(PAGE, TASK);
    assert!(record.matches_update_before(&readback));
    readback.content = "更新後の合成課題".into();
    assert!(!record.matches_update_before(&readback));
    writer.mark_possible_send(SECOND, time()).unwrap();
    writer
        .record_remote_success(
            &CommandResult {
                uuid: SECOND.into(),
                outcome: CommandOutcome::Updated,
            },
            time(),
        )
        .unwrap();
    assert_eq!(
        writer.confirm_readback(SECOND, &readback, time()),
        Err(StateError::ReadbackMismatch)
    );
    readback.due = Some(TaskDue {
        date: DueDate::Fixed("2026-11-29T09:00:00+09:00".parse().unwrap()),
        timezone: None,
        is_recurring: false,
    });
    writer.confirm_readback(SECOND, &readback, time()).unwrap();
    let managed = writer.read().binding(PAGE).unwrap().unwrap().managed;
    assert_eq!(managed.due, Some(Some(Deadline::DateTime(due_at))));
    assert_eq!(managed.content, Some(readback.content));
    assert_eq!(managed.description_line, Some(Some(link(PAGE))));
    assert_eq!(managed.labels, Some(BTreeSet::new()));
}

#[test]
fn intent_and_binding_are_rolled_back_together_and_receipt_can_be_reconciled() {
    let directory = directory();
    let store = writer(&directory);
    store
        .prepare(PAGE, FIRST, create(PAGE, TEMP_A), time())
        .unwrap();
    store.mark_possible_send(FIRST, time()).unwrap();
    store.store.conn.execute_batch(
        "CREATE TRIGGER fault BEFORE UPDATE OF state ON intents WHEN NEW.state='remote_succeeded'
         BEGIN SELECT RAISE(ABORT, 'synthetic failure after binding insert'); END;",
    ).unwrap();
    assert_eq!(
        store.record_remote_success(&success(FIRST, TASK), time()),
        Err(StateError::Database)
    );
    assert!(store.read().binding(PAGE).unwrap().is_none());
    assert_eq!(
        store.read().intent(FIRST).unwrap().state(),
        IntentState::MayHaveSent
    );
    drop(store);
    let store = writer(&directory);
    store
        .store
        .conn
        .execute_batch("DROP TRIGGER fault")
        .unwrap();
    store
        .record_remote_success(&success(FIRST, TASK), time())
        .unwrap();
    assert_eq!(store.read().binding(PAGE).unwrap().unwrap().task_id, TASK);
}

#[test]
fn failed_confirmation_rolls_back_baselines_and_remote_success_can_be_retried_locally() {
    let directory = directory();
    let writer = writer(&directory);
    writer
        .prepare(PAGE, FIRST, create(PAGE, TEMP_A), time())
        .unwrap();
    writer.mark_possible_send(FIRST, time()).unwrap();
    writer
        .record_remote_success(&success(FIRST, TASK), time())
        .unwrap();
    writer
        .store
        .conn
        .execute_batch(
            "CREATE TRIGGER fault BEFORE UPDATE OF state ON intents WHEN NEW.state='confirmed'
         BEGIN SELECT RAISE(ABORT, 'synthetic failure after field update'); END;",
        )
        .unwrap();
    assert_eq!(
        writer.confirm_readback(FIRST, &task(PAGE, TASK), time()),
        Err(StateError::Database)
    );
    assert!(
        writer
            .read()
            .binding(PAGE)
            .unwrap()
            .unwrap()
            .managed
            .content
            .is_none()
    );
    assert_eq!(
        writer.read().intent(FIRST).unwrap().state(),
        IntentState::RemoteSucceeded
    );
    writer
        .store
        .conn
        .execute_batch("DROP TRIGGER fault")
        .unwrap();
    writer
        .confirm_readback(FIRST, &task(PAGE, TASK), time())
        .unwrap();
}

#[test]
fn batch_results_commit_independently_and_wrong_ownership_cannot_advance_state() {
    let directory = directory();
    let writer = writer(&directory);
    writer
        .prepare(PAGE, FIRST, create(PAGE, TEMP_A), time())
        .unwrap();
    writer
        .prepare(OTHER_PAGE, SECOND, create(OTHER_PAGE, TEMP_B), time())
        .unwrap();
    writer.mark_possible_send(FIRST, time()).unwrap();
    writer.mark_possible_send(SECOND, time()).unwrap();
    writer
        .record_remote_success(&success(FIRST, TASK), time())
        .unwrap();
    assert_eq!(
        writer.record_remote_success(&success(SECOND, TASK), time()),
        Err(StateError::OwnershipConflict)
    );
    writer.mark_unknown(SECOND).unwrap();
    assert_eq!(writer.read().binding(PAGE).unwrap().unwrap().task_id, TASK);
    assert!(writer.read().binding(OTHER_PAGE).unwrap().is_none());
    assert_eq!(
        writer.read().intent(FIRST).unwrap().state(),
        IntentState::RemoteSucceeded
    );
    assert_eq!(
        writer.read().intent(SECOND).unwrap().state(),
        IntentState::Unknown
    );
}

#[test]
fn plan_input_retains_pending_pages_and_confirmed_empty_management() {
    let directory = directory();
    let writer = writer(&directory);
    create_and_confirm(&writer);
    writer
        .prepare(OTHER_PAGE, SECOND, create(OTHER_PAGE, TEMP_B), time())
        .unwrap();
    let task = task(PAGE, TASK);
    let mut page = NotionAssignmentPage {
        page_id: PAGE.into(),
        title: TITLE.into(),
        deadline: None,
        deadline_offset: None,
        status: None,
        completed: Some(false),
        priority: None,
        courses: Vec::new(),
        notes: String::new(),
        submission_url: None,
        page_url: format!("https://www.notion.so/{}", PAGE.replace('-', "")),
        source: None,
        sync_key: None,
        last_edited_time: time(),
        diagnostics: Vec::new(),
    };
    let first = page.clone();
    page.page_id = OTHER_PAGE.into();
    page.page_url = format!("https://www.notion.so/{}", OTHER_PAGE.replace('-', ""));
    let notion = NotionAssignmentSnapshot {
        assignments_data_source_id: SOURCE.into(),
        courses_data_source_id: "00000000-0000-4000-8000-0000000000bd".into(),
        assignments: vec![first, page],
    };
    let state = writer.read().plan_state().unwrap();
    assert_eq!(state.bindings[0].managed.due, Some(None));
    assert!(state.bindings[0].managed.labels.is_empty());
    let plan = plan_sync(PlanInput {
        target: writer.read().target(),
        notion: Some(&notion),
        todoist: Some(TodoistSnapshot {
            account: &Account { id: ACCOUNT.into() },
            project: &Project {
                id: PROJECT.into(),
                is_archived: false,
                is_deleted: false,
                is_frozen: false,
                is_shared: false,
                visibility: ProjectVisibility::Private,
                workspace_id: None,
                inbox_project: Some(false),
            },
            active_tasks: &[task],
            confirmed_moves: &[],
        }),
        state: &state,
        settings: &MappingSettings::default(),
        limits: ChangeLimits {
            create: 1,
            update: 1,
        },
    })
    .unwrap();
    assert_eq!(plan.entries[0].action, PlanAction::Unchanged);
    assert_eq!(
        plan.entries[1].action,
        PlanAction::Held(crate::todoist_sync::HoldReason::PendingOperation)
    );
}

#[test]
fn hold_writer_in_child() {
    let Some(directory) = std::env::var_os(CHILD) else {
        return;
    };
    let directory = Path::new(&directory);
    let _writer = StateStore::open_writer(directory, &target()).unwrap();
    fs::write(directory.join("child-ready"), []).unwrap();
    thread::sleep(Duration::from_secs(15));
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn process_lock_excludes_writers_but_allows_preview_and_releases_after_exit() {
    let directory = directory();
    let mut child = ChildGuard(
        crate::test_spawn_gate::spawn(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "todoist_sync::state::tests::hold_writer_in_child",
                ])
                .env(CHILD, directory.path())
                .stdout(Stdio::null()),
        )
        .unwrap(),
    );
    let started = Instant::now();
    while !directory.path().join("child-ready").exists() {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "lock child failed to start"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        StateStore::open_writer(directory.path(), &target()).err(),
        Some(StateError::Busy)
    );
    assert_eq!(
        StateStore::initialize(directory.path(), &target()),
        Err(StateError::Busy)
    );
    assert!(
        StateStore::open_read_only(directory.path(), &target())
            .unwrap()
            .plan_state()
            .unwrap()
            .bindings
            .is_empty()
    );
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    assert!(directory.path().join(LOCK_NAME).is_file());
    assert!(StateStore::open_writer(directory.path(), &target()).is_ok());
}

/// Phase 3E-5C-1A/1B: reopen a writer repeatedly while another thread spawns
/// this test binary. Spawns go through `test_spawn_gate`, so a parallel child
/// can never hold a stale copy of the lock and every open must succeed.
/// `AM_BUSY_REPRO=N` sets the number of opens. With
/// `AM_BUSY_REPRO_UNPROTECTED=1` the spawns bypass the gate to reproduce the
/// original race; that mode only reports counts, since the race is random.
#[test]
fn writer_reopen_survives_concurrent_child_spawns() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };
    let iterations = std::env::var("AM_BUSY_REPRO")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(300);
    let unprotected = std::env::var_os("AM_BUSY_REPRO_UNPROTECTED").is_some();
    let directory = directory();
    let stop = Arc::new(AtomicBool::new(false));
    let spawns = Arc::new(AtomicUsize::new(0));
    let spawner = {
        let (stop, spawns) = (stop.clone(), spawns.clone());
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let mut command = Command::new(std::env::current_exe().unwrap());
                command
                    .args(["--exact", "writer_reopen_no_such_test"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let mut child = if unprotected {
                    command.spawn()
                } else {
                    crate::test_spawn_gate::spawn(&mut command)
                }
                .unwrap();
                spawns.fetch_add(1, Ordering::Relaxed);
                child.wait().unwrap();
            }
        })
    };
    // Let the first spawn start before the opens begin.
    while spawns.load(Ordering::Relaxed) == 0 {
        thread::yield_now();
    }
    let mut busy = 0;
    for _ in 0..iterations {
        match StateStore::open_writer(directory.path(), &target()) {
            Ok(writer) => drop(writer),
            Err(StateError::Busy) => busy += 1,
            Err(other) => panic!("{other:?}"),
        }
    }
    stop.store(true, Ordering::Relaxed);
    spawner.join().unwrap();
    let spawns = spawns.load(Ordering::Relaxed);
    eprintln!(
        "writer_reopen: unprotected={unprotected} opens={iterations} busy={busy} spawns={spawns}"
    );
    if !unprotected {
        assert_eq!(
            busy, 0,
            "a child spawned in this process held the writer lock"
        );
    }
}
