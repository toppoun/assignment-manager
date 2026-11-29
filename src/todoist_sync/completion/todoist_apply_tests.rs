use std::{
    cell::Cell,
    io::Write,
    sync::{Arc, Mutex},
};

use chrono::TimeDelta;
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::{
    notion::http_tests::{self as notion_mock, PAGE_A, snapshot},
    todoist::tests as todoist_mock,
    todoist_sync::{Change, UpdateFields, state::IntentOperation},
};

use super::*;

const SOURCE: &str = "00000000-0000-4000-8000-000000000001";
const TASK: &str = "SyntheticTask";
const ACCOUNT: &str = "12345";
const SYNC: &str = "/api/v1/sync";
const PROJECT_PATH: &str = "/api/v1/projects/ProjectABC";
const TASK_PATH: &str = "/api/v1/tasks/SyntheticTask";
const TASKS: &str = "/api/v1/tasks";

fn at(seconds: i64) -> DateTime<Utc> {
    "2026-11-28T02:00:00Z".parse::<DateTime<Utc>>().unwrap() + TimeDelta::seconds(seconds)
}

struct Proof {
    replay: bool,
}

impl CompletionSafetyVerifier for Proof {
    fn verify(&self, check: CompletionSafetyCheck<'_>) -> CompletionSafety {
        assert_eq!(check.task_id, TASK);
        assert_eq!(check.page_id, PAGE_A);
        assert_eq!(check.target.notion_data_source_id, SOURCE);
        CompletionSafety {
            children: Children::Absent,
            section_verified: false,
            no_intervening_completion_or_reopen: self.replay
                && check.first_possible_send_at.is_some(),
        }
    }
}

struct Case {
    directory: tempfile::TempDir,
    target: SyncTarget,
    properties: AssignmentReadProperties,
    executions: Arc<Mutex<Executions>>,
}

#[derive(Default)]
struct Executions {
    delayed: Option<String>,
    applied: BTreeSet<String>,
    duplicates: usize,
}

impl Executions {
    fn complete(&mut self, uuid: String) {
        if !self.applied.insert(uuid) {
            self.duplicates += 1;
        }
    }
}

impl Case {
    fn new() -> Self {
        let case = Self {
            directory: tempfile::tempdir().unwrap(),
            target: SyncTarget {
                notion_data_source_id: SOURCE.into(),
                todoist_account_id: ACCOUNT.into(),
                todoist_project_id: todoist_mock::PROJECT.into(),
            },
            properties: snapshot::read_properties(),
            executions: Arc::default(),
        };
        StateStore::initialize(case.directory.path(), &case.target).unwrap();
        {
            let writer = StateStore::open_writer(case.directory.path(), &case.target).unwrap();
            let row: Task = serde_json::from_value(task()).unwrap();
            writer.link_verified(PAGE_A, &row, at(0)).unwrap();
            let detail = TaskDetail {
                account_id: ACCOUNT.into(),
                project_id: todoist_mock::PROJECT.into(),
                task_id: TASK.into(),
                task: Some(row),
            };
            writer
                .agree_completion(CompletionReadback {
                    target: &case.target,
                    notion: NotionObservation {
                        page_id: PAGE_A,
                        current: NotionCurrent::Status {
                            option_id: "todo",
                            state: CompletionState::Incomplete,
                        },
                    },
                    notion_observed_at: at(1),
                    todoist_task_id: TASK,
                    todoist_detail: Ok(&detail),
                    todoist_detail_observed_at: at(1),
                    todoist_active_entry: Read::Complete(detail.task.as_ref()),
                    todoist_active_observed_at: at(1),
                    children: Children::Absent,
                    section_verified: false,
                })
                .unwrap();
        }
        case
    }

    fn store(&self) -> StateStore {
        StateStore::open_read_only(self.directory.path(), &self.target).unwrap()
    }

    fn conn(&self) -> Connection {
        Connection::open(self.directory.path().join(DATABASE_NAME)).unwrap()
    }

    fn baseline(&self) -> CompletionState {
        self.store()
            .completion_baseline(PAGE_A)
            .unwrap()
            .unwrap()
            .as_plan_record()
            .state
    }

    fn receipt(&self, uuid: &str) -> CompletionIntent {
        self.store().completion_intent(uuid).unwrap()
    }

    fn unresolved(&self) -> CompletionIntent {
        let mut pending = self.store().pending_completion_intents().unwrap();
        assert_eq!(pending.len(), 1);
        pending.pop().unwrap()
    }

    fn preview(&self) -> CompletionApproval {
        let mut script = Script::default();
        script.before();
        let result = script
            .run(self, Some(&Proof { replay: false }), |input| {
                preview_todoist_completion(input)
            })
            .unwrap();
        assert_eq!(result.task_id, TASK);
        assert_eq!(result.notion_status_option_id, "done");
        result.approval
    }
}

fn task() -> Value {
    todoist_mock::task(TASK, Value::Null)
}

fn completed() -> Value {
    let mut row = task();
    row["checked"] = json!(true);
    row["completed_at"] = json!(at(120).to_rfc3339());
    row
}

#[derive(Default)]
struct Script {
    notion: Vec<notion_mock::Exchange>,
    todoist: Vec<todoist_mock::Exchange>,
    sent: Arc<Mutex<Vec<Value>>>,
    active_descendants_fixture: bool,
}

enum Effect {
    Acknowledge,
    Reject,
    Disconnect,
    DelayExecution,
    LoseAcknowledgment,
    Malformed,
}

impl Script {
    fn active_descendants_fixture() -> Self {
        Self {
            active_descendants_fixture: true,
            ..Self::default()
        }
    }

    fn project(&mut self, project: Value) {
        self.todoist.push(todoist_mock::respond(
            "POST",
            SYNC,
            200,
            "",
            json!({"user":{"id":ACCOUNT}}).to_string(),
            |request| {
                assert!(!request.form().contains_key("commands"));
            },
        ));
        self.todoist
            .push(todoist_mock::reply("GET", PROJECT_PATH, project));
    }

    fn read(
        &mut self,
        pages: Vec<Vec<Value>>,
        detail: Option<Value>,
        notion_done: bool,
        notion_moved: bool,
    ) {
        self.project(todoist_mock::project());
        let count = pages.len();
        for (index, rows) in pages.into_iter().enumerate() {
            let data = todoist_mock::page(rows, (index + 1 < count).then_some("next"));
            self.todoist.push(todoist_mock::respond(
                "GET",
                TASKS,
                200,
                "",
                data.to_string(),
                move |request| {
                    let params = request.query();
                    assert_eq!(params["project_id"], todoist_mock::PROJECT);
                    assert_eq!(
                        params.get("cursor").map(String::as_str),
                        (index > 0).then_some("next")
                    );
                },
            ));
        }
        self.todoist.push(match detail {
            Some(row) => todoist_mock::reply("GET", TASK_PATH, row),
            None => todoist_mock::respond("GET", TASK_PATH, 404, "", "{}".into(), |_| {}),
        });
        self.notion
            .extend(snapshot::completion_page(notion_done, notion_moved));
    }

    fn before(&mut self) {
        self.read(vec![vec![task()]], Some(task()), true, false);
    }

    fn after(&mut self) {
        self.read(vec![vec![]], Some(completed()), true, false);
    }

    fn send(&mut self, case: &Case, effect: Effect) {
        let path = case.directory.path().join(DATABASE_NAME);
        let sent = Arc::clone(&self.sent);
        let executions = Arc::clone(&case.executions);
        self.todoist.push(Box::new(move |request, mut stream| {
            assert_eq!(request.method, "POST");
            assert_eq!(request.url.path(), SYNC);
            let form = request.form();
            assert_eq!(form.len(), 1);
            let wire: Value = serde_json::from_str(&form["commands"]).unwrap();
            let uuid = wire[0]["uuid"].as_str().unwrap();
            assert_eq!(
                wire,
                json!([{"type":"item_complete","uuid":uuid,"args":{"id":TASK}}])
            );

            // An independent connection can write during the HTTP exchange.
            // The marker and target must be visible before the mock replies.
            let conn = Connection::open(path).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            let state: (String, String, String) = conn
                .query_row(
                    "SELECT state, task_id, operation_json FROM completion_intents WHERE uuid=?1",
                    [uuid],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap();
            assert!(matches!(state.0.as_str(), "may_have_sent" | "unknown"));
            assert_eq!(state.1, TASK);
            assert_eq!(
                serde_json::from_str::<Value>(&state.2).unwrap(),
                json!({"direction":"to_todoist"})
            );
            conn.execute_batch("ROLLBACK").unwrap();
            sent.lock().unwrap().push(wire[0].clone());
            let mut executions = executions.lock().unwrap();
            let body = match effect {
                Effect::Acknowledge => {
                    if let Some(delayed) = executions.delayed.take() {
                        executions.complete(delayed);
                    }
                    executions.complete(uuid.to_owned());
                    json!({"sync_status":{uuid:"ok"}}).to_string()
                }
                Effect::Reject => {
                    json!({"sync_status":{uuid:{"error_code":20,"http_code":400}}}).to_string()
                }
                Effect::Malformed => json!({"sync_status":{}}).to_string(),
                Effect::Disconnect => return,
                Effect::DelayExecution => {
                    executions.delayed = Some(uuid.to_owned());
                    return;
                }
                Effect::LoseAcknowledgment => {
                    executions.complete(uuid.to_owned());
                    return;
                }
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }));
    }

    fn run<T>(
        self,
        case: &Case,
        safety: Option<&dyn CompletionSafetyVerifier>,
        run: impl FnOnce(&TodoistCompletionInput<'_>) -> T,
    ) -> T {
        let (notion, notion_server) = notion_mock::mock(self.notion);
        let (todoist, todoist_server) = todoist_mock::mock(self.todoist);
        let result = run(&TodoistCompletionInput {
            notion: &notion,
            notion_properties: &case.properties,
            todoist: &todoist,
            state_directory: case.directory.path(),
            target: &case.target,
            page_id: PAGE_A,
            safety,
            active_descendants_fixture: self.active_descendants_fixture,
        });
        todoist_server.finish();
        notion_server.join().unwrap();
        result
    }

    fn apply(
        self,
        case: &Case,
        approval: &CompletionApproval,
    ) -> Result<TodoistCompletionOutcome, CompletionApplyError> {
        self.run(case, Some(&Proof { replay: false }), |input| {
            apply_at(input, approval, |_| true, &clock(100))
        })
    }

    fn recover(
        self,
        case: &Case,
        uuid: &str,
        start: i64,
        replay_safe: bool,
        action: TodoistRecoveryAction,
    ) -> TodoistCompletionOutcome {
        self.run(
            case,
            Some(&Proof {
                replay: replay_safe,
            }),
            |input| {
                recover_at(
                    input,
                    uuid,
                    |proposal| {
                        assert_eq!(proposal.intent.uuid(), uuid);
                        assert_eq!(proposal.action, action);
                        true
                    },
                    &clock(start),
                )
            },
        )
        .unwrap()
    }
}

fn clock(start: i64) -> impl Fn() -> DateTime<Utc> {
    let seconds = Cell::new(start);
    move || {
        let value = seconds.get();
        seconds.set(value + 1);
        at(value)
    }
}

fn new_attempt(case: &Case, effect: Effect) -> Script {
    let mut script = Script::default();
    script.before();
    script.before();
    script.send(case, effect);
    script
}

#[test]
fn acknowledges_and_confirms_only_after_both_current_reads() {
    let case = Case::new();
    let approval = case.preview();
    let mut script = new_attempt(&case, Effect::Acknowledge);
    script.after();
    let log = Arc::clone(&script.sent);
    let TodoistCompletionOutcome::Confirmed {
        uuid,
        acknowledged: true,
    } = script.apply(&case, &approval).unwrap()
    else {
        panic!("completion must be confirmed")
    };
    let intent = case.receipt(&uuid);
    assert_eq!(intent.state(), IntentState::Confirmed);
    assert_eq!(intent.approval(), &approval);
    assert_eq!(
        intent.confirmed_at(),
        Some(
            case.store()
                .completion_baseline(PAGE_A)
                .unwrap()
                .unwrap()
                .confirmed_at()
        )
    );
    assert_eq!(case.baseline(), CompletionState::Complete);
    assert_eq!(log.lock().unwrap()[0]["uuid"], uuid);
}

#[test]
fn first_command_rejection_is_terminal_but_malformed_or_disconnected_send_is_unknown() {
    for effect in [Effect::Reject, Effect::Malformed, Effect::Disconnect] {
        let case = Case::new();
        let approval = case.preview();
        let rejected = matches!(effect, Effect::Reject);
        let mut script = new_attempt(&case, effect);
        if !rejected {
            script.before();
        }
        match script.apply(&case, &approval).unwrap() {
            TodoistCompletionOutcome::Rejected { uuid } if rejected => {
                assert_eq!(case.receipt(&uuid).state(), IntentState::Failed);
            }
            TodoistCompletionOutcome::Pending {
                state: IntentState::Unknown,
                ..
            } if !rejected => {
                assert_eq!(case.unresolved().state(), IntentState::Unknown);
            }
            result => panic!("unexpected {result:?}"),
        }
        assert_eq!(case.baseline(), CompletionState::Incomplete);
    }
}

#[test]
fn lost_acknowledgment_can_confirm_by_observation_without_claiming_command_success() {
    let case = Case::new();
    let approval = case.preview();
    let mut script = new_attempt(&case, Effect::LoseAcknowledgment);
    script.after();
    let TodoistCompletionOutcome::Confirmed {
        uuid,
        acknowledged: false,
    } = script.apply(&case, &approval).unwrap()
    else {
        panic!("fresh observation should establish agreement")
    };
    assert_eq!(case.receipt(&uuid).remote_success_at(), None);
    assert_eq!(case.baseline(), CompletionState::Complete);
}

#[test]
fn acknowledged_operation_recovers_without_resending_after_read_or_sqlite_failure() {
    for failure in ["receipt", "readback", "confirmation"] {
        let case = Case::new();
        let approval = case.preview();
        if failure != "readback" {
            let state = if failure == "receipt" {
                "remote_succeeded"
            } else {
                "confirmed"
            };
            case.conn()
                .execute_batch(&format!(
                    "CREATE TRIGGER injected BEFORE UPDATE ON completion_intents
                 WHEN NEW.state='{state}' BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END"
                ))
                .unwrap();
        }
        let mut script = new_attempt(&case, Effect::Acknowledge);
        match failure {
            "readback" => {
                script.read(vec![vec![]], None, true, false);
                assert!(matches!(
                    script.apply(&case, &approval).unwrap(),
                    TodoistCompletionOutcome::Pending {
                        state: IntentState::RemoteSucceeded,
                        ..
                    }
                ));
            }
            "receipt" => assert_eq!(
                script.apply(&case, &approval),
                Err(StateError::Database.into())
            ),
            _ => {
                script.after();
                assert_eq!(
                    script.apply(&case, &approval),
                    Err(StateError::Database.into())
                );
            }
        }
        assert_eq!(case.baseline(), CompletionState::Incomplete);
        let before = case.unresolved();
        assert_eq!(
            before.state(),
            if failure == "receipt" {
                IntentState::MayHaveSent
            } else {
                IntentState::RemoteSucceeded
            }
        );
        if failure != "readback" {
            case.conn().execute_batch("DROP TRIGGER injected").unwrap();
        }
        let mut recovery = Script::default();
        recovery.after();
        recovery.after();
        assert_eq!(
            recovery.recover(
                &case,
                before.uuid(),
                200,
                false,
                TodoistRecoveryAction::Readback
            ),
            TodoistCompletionOutcome::Confirmed {
                uuid: before.uuid().into(),
                acknowledged: failure != "receipt"
            }
        );
        assert_eq!(case.baseline(), CompletionState::Complete);
    }
}

#[test]
fn replay_requires_independent_evidence_and_preserves_the_exact_command() {
    let case = Case::new();
    let approval = case.preview();
    let mut first = new_attempt(&case, Effect::DelayExecution);
    first.before();
    let log = Arc::clone(&first.sent);
    first.apply(&case, &approval).unwrap();
    let intent = case.unresolved();
    let mut recovery = Script {
        sent: Arc::clone(&log),
        ..Default::default()
    };
    recovery.before();
    recovery.before();
    recovery.send(&case, Effect::Reject);
    recovery.before();
    assert!(matches!(
        recovery.recover(
            &case,
            intent.uuid(),
            200,
            true,
            TodoistRecoveryAction::Replay
        ),
        TodoistCompletionOutcome::Pending {
            state: IntentState::Unknown,
            ..
        }
    ));
    let mut retry = Script {
        sent: Arc::clone(&log),
        ..Default::default()
    };
    retry.before();
    retry.before();
    retry.send(&case, Effect::Acknowledge);
    retry.after();
    assert!(matches!(
        retry.recover(
            &case,
            intent.uuid(),
            300,
            true,
            TodoistRecoveryAction::Replay
        ),
        TodoistCompletionOutcome::Confirmed { .. }
    ));
    let wire = log.lock().unwrap();
    assert_eq!(wire.len(), 3);
    assert_eq!(wire[0], wire[1]);
    assert_eq!(wire[1], wire[2]);
    let executions = case.executions.lock().unwrap();
    assert_eq!(
        executions.applied,
        BTreeSet::from([intent.uuid().to_owned()])
    );
    assert_eq!(executions.duplicates, 1);
    assert_eq!(
        case.receipt(intent.uuid()).first_possible_send_at(),
        intent.first_possible_send_at()
    );
}

#[test]
fn reopened_task_or_inadequate_proof_never_replays_even_after_a_known_ack() {
    for (effect, reason) in [
        (
            Effect::LoseAcknowledgment,
            CompletionApplyError::ReplaySafetyUnverified,
        ),
        (
            Effect::Acknowledge,
            CompletionApplyError::ReadbackNotConfirmed,
        ),
    ] {
        let case = Case::new();
        let approval = case.preview();
        let mut first = new_attempt(&case, effect);
        first.before();
        first.apply(&case, &approval).unwrap();
        let intent = case.unresolved();
        let mut recovery = Script::default();
        recovery.before();
        recovery.before();
        assert_eq!(
            recovery.recover(
                &case,
                intent.uuid(),
                200,
                false,
                TodoistRecoveryAction::Review(reason)
            ),
            pending(intent.uuid(), IntentState::NeedsReview, reason)
        );
        assert_eq!(case.baseline(), CompletionState::Incomplete);
    }
}

#[test]
fn expired_or_reversed_clock_recovery_holds_original_uuid() {
    for (start, reason) in [
        (
            13 * 86_400 + 120,
            CompletionApplyError::RetentionWindowClosed,
        ),
        (10, CompletionApplyError::ClockReversed),
    ] {
        let case = Case::new();
        let approval = case.preview();
        let mut first = new_attempt(&case, Effect::Disconnect);
        first.before();
        first.apply(&case, &approval).unwrap();
        let intent = case.unresolved();
        let mut recovery = Script::default();
        recovery.before();
        recovery.before();
        assert_eq!(
            recovery.recover(
                &case,
                intent.uuid(),
                start,
                true,
                TodoistRecoveryAction::Review(reason)
            ),
            pending(intent.uuid(), IntentState::NeedsReview, reason)
        );
        assert_eq!(case.unresolved().uuid(), intent.uuid());
    }
}

#[test]
fn approval_mismatch_and_metadata_conflict_stop_before_preparing() {
    let case = Case::new();
    let mut approval = case.preview();
    approval.plan_hash = "f".repeat(64);
    let mut script = Script::default();
    script.before();
    assert_eq!(
        script.apply(&case, &approval),
        Err(CompletionApplyError::ApprovalMismatch)
    );
    assert!(
        case.store()
            .pending_completion_intents()
            .unwrap()
            .is_empty()
    );
    let mut script = Script::default();
    script.before();
    let approval = case.preview();
    assert_eq!(
        script.run(&case, Some(&Proof { replay: false }), |input| {
            apply_at(input, &approval, |_| false, &clock(100))
        }),
        Err(CompletionApplyError::ApprovalDenied)
    );
    let writer = StateStore::open_writer(case.directory.path(), &case.target).unwrap();
    case.conn()
        .execute(
            "UPDATE bindings SET managed_content='課題' WHERE page_id=?1",
            [PAGE_A],
        )
        .unwrap();
    writer
        .prepare(
            PAGE_A,
            "00000000-0000-4000-8000-000000000090",
            IntentOperation::Update {
                task_id: TASK.into(),
                changes: Box::new(UpdateFields {
                    content: Some(Change {
                        before: "課題".into(),
                        after: "合成課題".into(),
                    }),
                    ..Default::default()
                }),
            },
            at(2),
        )
        .unwrap();
    drop(writer);
    assert_eq!(
        Script::default().apply(&case, &approval),
        Err(CompletionApplyError::PendingOperation)
    );
}

#[test]
fn changed_notion_status_parent_and_todoist_location_hold_a_prepared_intent() {
    let mut moved = task();
    moved["project_id"] = json!("MovedProject");
    let mut deleted = task();
    deleted["is_deleted"] = json!(true);
    for (rows, detail, notion_done, notion_moved) in [
        (vec![task()], Some(task()), false, false),
        (vec![task()], Some(task()), true, true),
        (vec![], Some(moved), true, false),
        (vec![], Some(deleted), true, false),
        (vec![], None, true, false),
    ] {
        let case = Case::new();
        let approval = case.preview();
        let mut script = Script::default();
        script.before();
        script.read(vec![rows], detail, notion_done, notion_moved);
        assert!(script.apply(&case, &approval).is_err());
        let saved = case.unresolved();
        assert_eq!(saved.state(), IntentState::Prepared);
        assert_eq!(saved.first_possible_send_at(), None);
        assert_eq!(case.baseline(), CompletionState::Incomplete);
    }
}

#[test]
fn unsent_intent_can_resume_only_under_fresh_recovery_approval() {
    let case = Case::new();
    let approval = case.preview();
    let mut interrupted = Script::default();
    interrupted.before();
    interrupted.read(vec![vec![task()]], Some(task()), false, false);
    assert!(interrupted.apply(&case, &approval).is_err());
    let saved = case.unresolved();

    let mut denied = Script::default();
    denied.before();
    assert_eq!(
        denied.run(&case, Some(&Proof { replay: false }), |input| {
            recover_at(
                input,
                saved.uuid(),
                |proposal| {
                    assert_eq!(proposal.action, TodoistRecoveryAction::FirstSend);
                    false
                },
                &clock(200),
            )
        }),
        Err(CompletionApplyError::ApprovalDenied)
    );
    assert_eq!(case.unresolved().state(), IntentState::Prepared);

    let mut retry = Script::default();
    retry.before();
    retry.before();
    retry.send(&case, Effect::Acknowledge);
    retry.after();
    assert_eq!(
        retry.recover(
            &case,
            saved.uuid(),
            300,
            false,
            TodoistRecoveryAction::FirstSend
        ),
        TodoistCompletionOutcome::Confirmed {
            uuid: saved.uuid().into(),
            acknowledged: true
        }
    );
}

#[test]
fn newly_detected_manual_child_in_later_page_blocks_send() {
    let case = Case::new();
    let approval = case.preview();
    let mut child = todoist_mock::task("ManualChild", Value::Null);
    child["parent_id"] = json!(TASK);
    let mut script = Script::default();
    script.before();
    script.read(vec![vec![task()], vec![child]], Some(task()), true, false);
    assert_eq!(
        script.apply(&case, &approval),
        Err(CompletionApplyError::Held(Hold::HasChildren))
    );
    assert_eq!(case.unresolved().state(), IntentState::Prepared);
}

#[test]
fn recurring_subtasks_and_unknown_child_coverage_are_held() {
    let case = Case::new();
    let mut parent = task();
    parent["parent_id"] = json!("OtherParent");
    let recurring = todoist_mock::task(TASK, json!({"date":"2026-12-01","is_recurring":true}));
    for (row, reason) in [
        (parent, Hold::HasParent),
        (recurring, Hold::RecurringTask),
        (task(), Hold::UnverifiedStructure),
    ] {
        let mut script = Script::default();
        script.read(vec![vec![row.clone()]], Some(row), true, false);
        assert!(
            matches!(script.run(&case, None, preview_todoist_completion),
            Err(CompletionApplyError::Held(held)) if held == reason)
        );
    }
    assert!(
        case.store()
            .pending_completion_intents()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn project_becoming_public_or_shared_after_approval_stops_before_send() {
    for field in ["public_access", "is_shared"] {
        let case = Case::new();
        let approval = case.preview();
        let mut script = Script::default();
        script.before();
        let mut project = todoist_mock::project();
        project[field] = json!(true);
        if field == "public_access" {
            project["access"] = json!({"visibility":"public"});
        }
        script.project(project);
        assert_eq!(
            script.apply(&case, &approval),
            Err(CompletionApplyError::IneligibleProject)
        );
        assert_eq!(case.unresolved().state(), IntentState::Prepared);
    }
}

fn active_child(id: &str, parent: &str) -> Value {
    let mut row = todoist_mock::task(id, Value::Null);
    row["parent_id"] = json!(parent);
    row
}

#[test]
fn loopback_fixture_can_plan_and_complete_without_full_tree_proof() {
    for previously_completed_child in [false, true] {
        let case = Case::new();
        let mut project_tasks = vec![task()];
        if previously_completed_child {
            let mut child = completed();
            child["id"] = json!("CompletedChild");
            child["parent_id"] = json!(TASK);
            project_tasks.push(child);
        }
        let active: Vec<_> = project_tasks
            .into_iter()
            .filter(|row| row["checked"] == false)
            .collect();
        let mut preview = Script::active_descendants_fixture();
        preview.read(vec![active.clone()], Some(task()), true, false);
        let proposal = preview
            .run(&case, None, preview_todoist_completion)
            .unwrap();

        let mut apply = Script::active_descendants_fixture();
        apply.read(vec![active.clone()], Some(task()), true, false);
        apply.read(vec![active], Some(task()), true, false);
        apply.send(&case, Effect::Acknowledge);
        apply.after();
        let outcome = apply
            .run(&case, None, |input| {
                apply_at(input, &proposal.approval, |_| true, &clock(100))
            })
            .unwrap();
        assert!(matches!(
            outcome,
            TodoistCompletionOutcome::Confirmed {
                acknowledged: true,
                ..
            }
        ));
        assert_eq!(case.baseline(), CompletionState::Complete);
    }
}

#[test]
fn active_hierarchy_detects_transitive_descendants_and_ignores_other_valid_trees() {
    let case = Case::new();
    let target: Task = serde_json::from_value(task()).unwrap();
    let child: Task = serde_json::from_value(active_child("ManualChild", TASK)).unwrap();
    let grandchild: Task =
        serde_json::from_value(active_child("ManualGrandchild", "ManualChild")).unwrap();
    let other: Task = serde_json::from_value(todoist_mock::task("OtherRoot", Value::Null)).unwrap();
    let other_child: Task =
        serde_json::from_value(active_child("OtherChild", "OtherRoot")).unwrap();

    let unrelated = [target.clone(), other.clone(), other_child.clone()];
    assert_eq!(
        active_descendants(&unrelated, &case.target, TASK),
        Children::NoActiveDescendants
    );
    let tree = [
        grandchild.clone(),
        other_child,
        target.clone(),
        child.clone(),
        other,
    ];
    assert_eq!(
        active_descendants(&tree, &case.target, TASK),
        Children::Present
    );
    assert_eq!(
        active_descendants(&[target, grandchild], &case.target, TASK),
        Children::Unknown
    );

    let mut script = Script::active_descendants_fixture();
    script.read(
        vec![
            vec![task()],
            vec![
                active_child("ManualGrandchild", "ManualChild"),
                active_child("ManualChild", TASK),
            ],
        ],
        Some(task()),
        true,
        false,
    );
    assert!(matches!(
        script.run(&case, None, preview_todoist_completion),
        Err(CompletionApplyError::Held(Hold::HasChildren))
    ));
}

#[test]
fn fixture_holds_incomplete_or_inconsistent_hierarchies() {
    let case = Case::new();
    let mut completed_row = completed();
    completed_row["id"] = json!("UnexpectedCompleted");
    let mut wrong_account = todoist_mock::task("OtherUsersTask", Value::Null);
    wrong_account["user_id"] = json!("OtherAccount");
    for rows in [
        vec![task(), active_child("Orphan", "MissingAncestor")],
        vec![
            task(),
            active_child("LoopA", "LoopB"),
            active_child("LoopB", "LoopA"),
        ],
        vec![task(), active_child("SelfLoop", "SelfLoop")],
        vec![task(), completed_row],
        vec![task(), wrong_account],
    ] {
        let mut script = Script::active_descendants_fixture();
        script.read(vec![rows], Some(task()), true, false);
        assert!(matches!(
            script.run(
                &case,
                Some(&Proof { replay: false }),
                preview_todoist_completion
            ),
            Err(CompletionApplyError::Held(Hold::UnverifiedStructure))
        ));
    }
    let mut contradictory = Script::active_descendants_fixture();
    contradictory.read(
        vec![vec![task()]],
        Some(active_child(TASK, "DifferentParent")),
        true,
        false,
    );
    assert!(matches!(
        contradictory.run(&case, None, preview_todoist_completion),
        Err(CompletionApplyError::Held(Hold::TodoistObservation))
    ));

    for shape in ["missing_parent_key", "incomplete_pages", "duplicate_id"] {
        let mut script = Script::active_descendants_fixture();
        script.project(todoist_mock::project());
        let expected = if shape == "duplicate_id" {
            script.todoist.push(todoist_mock::reply(
                "GET",
                TASKS,
                todoist_mock::page(vec![task()], Some("next")),
            ));
            script.todoist.push(todoist_mock::reply(
                "GET",
                TASKS,
                todoist_mock::page(vec![task()], None),
            ));
            TodoistError::IncompleteList
        } else if shape == "missing_parent_key" {
            let mut missing_parent = todoist_mock::task("MissingParentKey", Value::Null);
            missing_parent.as_object_mut().unwrap().remove("parent_id");
            script.todoist.push(todoist_mock::reply(
                "GET",
                TASKS,
                todoist_mock::page(vec![task(), missing_parent], None),
            ));
            TodoistError::InvalidResponse
        } else {
            script.todoist.push(todoist_mock::reply(
                "GET",
                TASKS,
                todoist_mock::page(vec![task()], Some("next")),
            ));
            script
                .todoist
                .push(todoist_mock::reply("GET", TASKS, json!({"results":[]})));
            TodoistError::InvalidResponse
        };
        assert!(matches!(
            script.run(&case, None, preview_todoist_completion),
            Err(CompletionApplyError::Todoist(error)) if error == expected
        ));
    }
}

#[test]
fn fixture_still_holds_subtasks_recurring_tasks_and_unverified_sections() {
    let case = Case::new();
    let parent = todoist_mock::task("OtherParent", Value::Null);
    let subtask = active_child(TASK, "OtherParent");
    let recurring = todoist_mock::task(TASK, json!({"date":"2026-12-01","is_recurring":true}));
    let mut section = task();
    section["section_id"] = json!("UnverifiedSection");
    for (rows, detail, reason) in [
        (vec![parent, subtask.clone()], subtask, Hold::HasParent),
        (vec![recurring.clone()], recurring, Hold::RecurringTask),
        (vec![section.clone()], section, Hold::UnverifiedStructure),
    ] {
        let mut script = Script::active_descendants_fixture();
        script.read(vec![rows], Some(detail), true, false);
        assert!(matches!(
            script.run(&case, None, preview_todoist_completion),
            Err(CompletionApplyError::Held(hold)) if hold == reason
        ));
    }
}

#[test]
fn fixture_rechecks_new_manual_children_immediately_before_send() {
    let case = Case::new();
    let mut preview = Script::active_descendants_fixture();
    preview.before();
    let proposal = preview
        .run(&case, None, preview_todoist_completion)
        .unwrap();
    let mut apply = Script::active_descendants_fixture();
    apply.before();
    apply.read(
        vec![vec![task()], vec![active_child("NewManualChild", TASK)]],
        Some(task()),
        true,
        false,
    );
    assert_eq!(
        apply.run(&case, None, |input| apply_at(
            input,
            &proposal.approval,
            |_| true,
            &clock(100)
        )),
        Err(CompletionApplyError::Held(Hold::HasChildren))
    );
    let saved = case.unresolved();
    assert_eq!(saved.state(), IntentState::Prepared);
    assert_eq!(saved.first_possible_send_at(), None);
}

#[test]
fn fixture_evidence_and_approval_cannot_authorize_the_normal_path() {
    let case = Case::new();
    let mut preview = Script::active_descendants_fixture();
    preview.before();
    let proposal = preview
        .run(&case, None, preview_todoist_completion)
        .unwrap();

    let mut regular = Script::default();
    regular.before();
    assert!(matches!(
        regular.run(&case, None, preview_todoist_completion),
        Err(CompletionApplyError::Held(Hold::UnverifiedStructure))
    ));
    let mut regular = Script::default();
    regular.before();
    assert_eq!(
        regular.apply(&case, &proposal.approval),
        Err(CompletionApplyError::ApprovalMismatch)
    );
    assert!(
        case.store()
            .pending_completion_intents()
            .unwrap()
            .is_empty()
    );

    // Construct the non-loopback client with a synthetic token and test the
    // policy gate before it can issue any request.
    let (notion, server) = notion_mock::mock(vec![]);
    let todoist = TodoistClient::new("synthetic-no-network").unwrap();
    let input = TodoistCompletionInput {
        notion: &notion,
        notion_properties: &case.properties,
        todoist: &todoist,
        state_directory: case.directory.path(),
        target: &case.target,
        page_id: PAGE_A,
        safety: None,
        active_descendants_fixture: true,
    };
    assert_eq!(
        input.approval_domain(),
        Err(CompletionApplyError::ScopeMismatch)
    );
    server.join().unwrap();
}

#[test]
fn active_hierarchy_absence_cannot_authorize_replay_even_with_timeline_proof() {
    struct TimelineProof;
    impl CompletionSafetyVerifier for TimelineProof {
        fn verify(&self, _: CompletionSafetyCheck<'_>) -> CompletionSafety {
            CompletionSafety {
                no_intervening_completion_or_reopen: true,
                ..Default::default()
            }
        }
    }

    let case = Case::new();
    let mut preview = Script::active_descendants_fixture();
    preview.before();
    let proposal = preview
        .run(&case, None, preview_todoist_completion)
        .unwrap();
    let mut apply = Script::active_descendants_fixture();
    apply.before();
    apply.before();
    apply.send(&case, Effect::Disconnect);
    apply.before();
    assert!(matches!(
        apply.run(&case, None, |input| apply_at(
            input,
            &proposal.approval,
            |_| true,
            &clock(100)
        )),
        Ok(TodoistCompletionOutcome::Pending {
            state: IntentState::Unknown,
            ..
        })
    ));
    let saved = case.unresolved();
    {
        let writer = StateStore::open_writer(case.directory.path(), &case.target).unwrap();
        let detail = TaskDetail {
            account_id: ACCOUNT.into(),
            project_id: todoist_mock::PROJECT.into(),
            task_id: TASK.into(),
            task: Some(serde_json::from_value(task()).unwrap()),
        };
        let readback = CompletionReadback {
            target: &case.target,
            notion: NotionObservation {
                page_id: PAGE_A,
                current: NotionCurrent::Status {
                    option_id: "done",
                    state: CompletionState::Complete,
                },
            },
            notion_observed_at: at(200),
            todoist_task_id: TASK,
            todoist_detail: Ok(&detail),
            todoist_detail_observed_at: at(200),
            todoist_active_entry: Read::Complete(detail.task.as_ref()),
            todoist_active_observed_at: at(200),
            children: Children::NoActiveDescendants,
            section_verified: false,
        };
        assert!(matches!(
            writer.todoist_completion_for_replay(saved.uuid(), readback, at(201)),
            Err(StateError::ReadbackMismatch)
        ));
    }
    let mut recovery = Script::active_descendants_fixture();
    recovery.before();
    recovery.before();
    assert_eq!(
        recovery
            .run(&case, Some(&TimelineProof), |input| recover_at(
                input,
                saved.uuid(),
                |proposal| {
                    assert_eq!(
                        proposal.action,
                        TodoistRecoveryAction::Review(CompletionApplyError::ReplaySafetyUnverified)
                    );
                    true
                },
                &clock(200)
            ))
            .unwrap(),
        pending(
            saved.uuid(),
            IntentState::NeedsReview,
            CompletionApplyError::ReplaySafetyUnverified
        )
    );
}
