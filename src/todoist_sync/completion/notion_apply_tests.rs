use std::{
    cell::Cell,
    sync::{Arc, Mutex},
};

use chrono::TimeDelta;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::{
    notion::{
        NotionError,
        http_tests::{self as notion_mock, Exchange, PAGE_A, snapshot},
    },
    todoist::{TaskDetail, tests as todoist_mock},
    todoist_sync::{
        Change, UpdateFields,
        completion::{Children, CompletionState, NotionCurrent, NotionObservation, Read},
        state::{CompletionReadback, DATABASE_NAME, IntentOperation, StateError},
    },
};

use super::*;

const SOURCE: &str = "00000000-0000-4000-8000-000000000001";
const DATABASE: &str = "00000000-0000-4000-8000-000000000002";
const BOT: &str = "00000000-0000-4000-8000-000000000093";
const OTHER: &str = "00000000-0000-4000-8000-000000000094";
const OP_UUID: &str = "00000000-0000-4000-8000-000000000095";
const PROJECT: &str = todoist_mock::PROJECT;
const PROJECT_PATH: &str = "/api/v1/projects/ProjectABC";
const ACCOUNT: &str = "12345";
const TASK: &str = "SyntheticTask";
const TASK_PATH: &str = "/api/v1/tasks/SyntheticTask";

fn at(seconds: i64) -> DateTime<Utc> {
    "2026-11-28T02:00:00Z".parse::<DateTime<Utc>>().unwrap() + TimeDelta::seconds(seconds)
}

fn clock(start: i64) -> impl Fn() -> DateTime<Utc> {
    let counter = Cell::new(start);
    move || {
        let value = counter.get();
        counter.set(value + 1);
        at(value)
    }
}

struct Case {
    directory: tempfile::TempDir,
    target: SyncTarget,
    writer_target: NotionCompletionTarget,
    properties: AssignmentReadProperties,
    patches: Arc<Mutex<Vec<Value>>>,
    status_after_patch: Arc<Mutex<Option<String>>>,
}

impl Case {
    fn new() -> Self {
        let mut properties = snapshot::read_properties();
        properties.incomplete_status_ids.push("other-open".into());
        properties.completed_status_ids.push("other-done".into());
        let case = Self {
            directory: tempfile::tempdir().unwrap(),
            target: SyncTarget {
                notion_data_source_id: SOURCE.into(),
                todoist_account_id: ACCOUNT.into(),
                todoist_project_id: PROJECT.into(),
            },
            writer_target: NotionCompletionTarget {
                data_source_id: SOURCE.into(),
                parent_database_id: DATABASE.into(),
                writer_bot_id: BOT.into(),
                status_property_id: "private".into(),
                complete_option_id: "done".into(),
            },
            properties,
            patches: Arc::default(),
            status_after_patch: Arc::default(),
        };
        StateStore::initialize(case.directory.path(), &case.target).unwrap();
        {
            let state = case.state_writer();
            let task: Task = serde_json::from_value(task(false)).unwrap();
            state.link_verified(PAGE_A, &task, at(0)).unwrap();
            let detail = TaskDetail {
                account_id: ACCOUNT.into(),
                project_id: PROJECT.into(),
                task_id: TASK.into(),
                task: Some(task),
            };
            state
                .agree_completion(CompletionReadback {
                    target: &case.target,
                    notion: NotionObservation {
                        page_id: PAGE_A,
                        current: NotionCurrent::Status {
                            state: CompletionState::Incomplete,
                            option_id: "todo",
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

    fn read(&self) -> StateStore {
        StateStore::open_read_only(self.directory.path(), &self.target).unwrap()
    }

    fn state_writer(&self) -> StateWriter {
        StateStore::open_writer(self.directory.path(), &self.target).unwrap()
    }

    fn connection(&self) -> Connection {
        Connection::open(self.directory.path().join(DATABASE_NAME)).unwrap()
    }

    fn baseline(&self) -> CompletionState {
        self.read()
            .completion_baseline(PAGE_A)
            .unwrap()
            .unwrap()
            .as_plan_record()
            .state
    }

    fn unresolved(&self) -> CompletionIntent {
        let mut pending = self.read().pending_completion_intents().unwrap();
        assert_eq!(pending.len(), 1);
        pending.pop().unwrap()
    }

    fn preview(&self) -> NotionCompletionProposal {
        let mut script = Script::default();
        script.before();
        script.run(self, preview_notion_completion).unwrap()
    }
}

fn task(done: bool) -> Value {
    let mut row = todoist_mock::task(TASK, Value::Null);
    if done {
        row["checked"] = json!(true);
        row["completed_at"] = json!(at(2).to_rfc3339());
    }
    row
}

fn status_schema() -> Value {
    let mut schema = snapshot::assignment_schema();
    let options = schema["properties"]["状態"]["status"]["options"]
        .as_array_mut()
        .unwrap();
    options.push(json!({"id":"other-open","name":"完了"}));
    options.push(json!({"id":"other-done","name":"未完了"}));
    schema
}

fn notion_page(option: &str) -> Value {
    let mut page = snapshot::sync_assignment(PAGE_A, "合成課題", false, None);
    page["properties"]["状態"]["status"] = json!({"id":option,"name":"same synthetic label"});
    page
}

fn bot(id: &str) -> Exchange {
    Exchange::json(
        "GET",
        "/v1/users/me",
        json!({
            "object":"user", "type":"bot", "id":id, "bot":{"owner":{"type":"workspace","workspace":true}}
        }),
    )
}

fn get_schema(schema: Value) -> Exchange {
    Exchange::json("GET", format!("/v1/data_sources/{SOURCE}"), schema)
}

fn get_page(page: Value) -> Exchange {
    Exchange::json("GET", format!("/v1/pages/{PAGE_A}"), page).check(|path, _| {
        assert!(path.ends_with("?filter_properties=private"));
    })
}

#[derive(Default)]
struct Script {
    notion: Vec<Exchange>,
    todoist: Vec<todoist_mock::Exchange>,
}

enum Effect {
    Acknowledge,
    Reject,
    LoseResponse,
    DropBeforeWrite,
    WrongPage,
    WrongOption,
}

impl Script {
    fn read_todoist(&mut self, active: Vec<Value>, detail: Option<Value>) {
        self.todoist.push(todoist_mock::reply(
            "POST",
            "/api/v1/sync",
            json!({"user":{"id":ACCOUNT}}),
        ));
        self.todoist.push(todoist_mock::reply(
            "GET",
            PROJECT_PATH,
            todoist_mock::project(),
        ));
        self.todoist.push(todoist_mock::reply(
            "GET",
            "/api/v1/tasks",
            todoist_mock::page(active, None),
        ));
        self.todoist.push(match detail {
            Some(task) => todoist_mock::reply("GET", TASK_PATH, task),
            None => todoist_mock::respond("GET", TASK_PATH, 404, "", "{}".into(), |_| {}),
        });
    }

    fn read(&mut self, todoist: Value, notion_option: &str) {
        let active = if todoist["checked"] == false {
            vec![todoist.clone()]
        } else {
            vec![]
        };
        self.read_todoist(active, Some(todoist));
        self.notion_read(notion_option);
    }

    fn notion_read(&mut self, notion_option: &str) {
        self.notion.extend([
            bot(BOT),
            get_schema(status_schema()),
            get_page(notion_page(notion_option)),
        ]);
    }

    fn before(&mut self) {
        self.read(task(true), "todo");
    }
    fn after(&mut self) {
        self.read(task(true), "done");
    }

    fn patch(&mut self, case: &Case, effect: Effect) {
        let path = format!("/v1/pages/{PAGE_A}");
        let patches = Arc::clone(&case.patches);
        let status_after_patch = Arc::clone(&case.status_after_patch);
        let database = case.directory.path().join(DATABASE_NAME);
        let writes = matches!(
            effect,
            Effect::Acknowledge | Effect::LoseResponse | Effect::WrongPage | Effect::WrongOption
        );
        let exchange = match effect {
            Effect::Acknowledge => Exchange::json("PATCH", path.clone(), notion_page("done")),
            Effect::Reject => Exchange::error("PATCH", path.clone(), 400, ""),
            Effect::LoseResponse | Effect::DropBeforeWrite => {
                Exchange::drop_response("PATCH", path.clone())
            }
            Effect::WrongPage => {
                let mut body = notion_page("done");
                body["id"] = json!(OTHER);
                Exchange::json("PATCH", path.clone(), body)
            }
            Effect::WrongOption => Exchange::json("PATCH", path.clone(), notion_page("other-done")),
        };
        self.notion.push(exchange.check(move |target, body| {
            assert_eq!(target, path);
            assert_eq!(
                *body,
                json!({"properties":{"private":{"status":{"id":"done"}}}})
            );
            let conn = Connection::open(database).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            let (state, operation): (String, String) = conn
                .query_row(
                    "SELECT state, operation_json FROM completion_intents WHERE page_id=?1",
                    [PAGE_A],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(state, "may_have_sent");
            assert_eq!(
                serde_json::from_str::<Value>(&operation).unwrap(),
                json!({
                    "direction":"to_notion","parent_database_id":DATABASE,"writer_bot_id":BOT,
                    "property_id":"private","complete_option_id":"done",
                })
            );
            conn.execute_batch("ROLLBACK").unwrap();
            patches.lock().unwrap().push(body.clone());
            if writes {
                *status_after_patch.lock().unwrap() = Some("done".into());
            }
        }));
    }

    fn run<T>(self, case: &Case, run: impl FnOnce(&NotionCompletionInput<'_>) -> T) -> T {
        let (notion, notion_server) = notion_mock::mock(self.notion);
        let (todoist, todoist_server) = todoist_mock::mock(self.todoist);
        let writer = NotionCompletionWriter::new(&notion, case.writer_target.clone()).unwrap();
        let result = run(&NotionCompletionInput {
            writer: &writer,
            notion_properties: &case.properties,
            todoist: &todoist,
            state_directory: case.directory.path(),
            target: &case.target,
            page_id: PAGE_A,
        });
        notion_server.join().unwrap();
        todoist_server.finish();
        result
    }

    fn apply(
        self,
        case: &Case,
        approval: &CompletionApproval,
    ) -> Result<CompletionOutcome, CompletionApplyError> {
        self.run(case, |input| {
            apply_at(input, approval, |_| true, &clock(100))
        })
    }

    fn recover(
        self,
        case: &Case,
        uuid: &str,
        expected: NotionRecoveryAction,
    ) -> Result<CompletionOutcome, CompletionApplyError> {
        self.run(case, |input| {
            recover_at(
                input,
                uuid,
                |proposal| {
                    assert_eq!(proposal.intent.uuid(), uuid);
                    assert_eq!(proposal.action, expected);
                    true
                },
                &clock(200),
            )
        })
    }
}

fn attempt(case: &Case, effect: Effect) -> Script {
    let mut script = Script::default();
    script.before();
    script.before();
    script.patch(case, effect);
    script
}

#[test]
fn approved_status_patch_is_limited_to_the_saved_property_and_option() {
    let case = Case::new();
    let proposal = case.preview();
    assert_eq!(proposal.before_status_id, "todo");
    assert_eq!(proposal.todoist_completed_at, at(2));
    assert_eq!(proposal.writer_target, case.writer_target);
    let mut script = attempt(&case, Effect::Acknowledge);
    script.after();
    let CompletionOutcome::Confirmed {
        uuid,
        acknowledged: true,
    } = script.apply(&case, &proposal.approval).unwrap()
    else {
        panic!("valid completion should confirm")
    };
    let intent = case.read().completion_intent(&uuid).unwrap();
    assert_eq!(intent.state(), IntentState::Confirmed);
    assert_eq!(intent.approval(), &proposal.approval);
    assert_eq!(case.baseline(), CompletionState::Complete);
    assert_eq!(case.patches.lock().unwrap().len(), 1);
}

#[test]
fn a_completed_subtask_with_a_verified_parent_can_update_notion() {
    let case = Case::new();
    let mut source = task(true);
    source["parent_id"] = json!("SyntheticParent");
    let mut parent = task(true);
    parent["id"] = json!("SyntheticParent");
    let mut child = task(false);
    child["id"] = json!("ManualChild");
    child["parent_id"] = json!(TASK);
    let read = |script: &mut Script, option| {
        script.read_todoist(vec![child.clone()], Some(source.clone()));
        script.todoist.push(todoist_mock::reply(
            "GET",
            "/api/v1/tasks/SyntheticParent",
            parent.clone(),
        ));
        script.notion_read(option);
    };
    let mut preview = Script::default();
    read(&mut preview, "todo");
    let proposal = preview.run(&case, preview_notion_completion).unwrap();
    assert_eq!(proposal.parent_id.as_deref(), Some("SyntheticParent"));
    let mut apply = Script::default();
    read(&mut apply, "todo");
    read(&mut apply, "todo");
    apply.patch(&case, Effect::Acknowledge);
    read(&mut apply, "done");
    assert!(matches!(
        apply.apply(&case, &proposal.approval).unwrap(),
        CompletionOutcome::Confirmed {
            acknowledged: true,
            ..
        }
    ));
    assert_eq!(case.baseline(), CompletionState::Complete);
    assert_eq!(case.patches.lock().unwrap().len(), 1);
}

#[test]
fn wrong_bot_property_option_or_page_scope_cannot_be_approved() {
    let case = Case::new();
    let mut scope = status_schema();
    scope["parent"]["database_id"] = json!(OTHER);
    let mut wrong_property = status_schema();
    wrong_property["properties"]["状態"]["id"] = json!("different");
    let mut wrong_type = status_schema();
    wrong_type["properties"]["状態"]["type"] = json!("select");
    let mut deleted_option = status_schema();
    deleted_option["properties"]["状態"]["status"]["options"]
        .as_array_mut()
        .unwrap()
        .retain(|opt| opt["id"] != "done");
    let mut moved = notion_page("todo");
    moved["parent"]["data_source_id"] = json!(OTHER);
    let mut archived = notion_page("todo");
    archived["is_archived"] = json!(true);
    let mut in_trash = notion_page("todo");
    in_trash["in_trash"] = json!(true);
    let mut wrong_page = notion_page("todo");
    wrong_page["id"] = json!(OTHER);
    let unknown_option = notion_page("unknown");
    for (exchanges, reason) in [
        (vec![bot(OTHER)], NotionError::CredentialMismatch),
        (
            vec![bot(BOT), get_schema(scope)],
            NotionError::IncompleteSnapshot,
        ),
        (
            vec![bot(BOT), get_schema(wrong_property)],
            NotionError::SchemaMismatch,
        ),
        (
            vec![bot(BOT), get_schema(wrong_type)],
            NotionError::SchemaMismatch,
        ),
        (
            vec![bot(BOT), get_schema(deleted_option)],
            NotionError::SchemaMismatch,
        ),
        (
            vec![bot(BOT), get_schema(status_schema()), get_page(moved)],
            NotionError::IncompleteSnapshot,
        ),
        (
            vec![bot(BOT), get_schema(status_schema()), get_page(archived)],
            NotionError::IncompleteSnapshot,
        ),
        (
            vec![bot(BOT), get_schema(status_schema()), get_page(in_trash)],
            NotionError::IncompleteSnapshot,
        ),
        (
            vec![bot(BOT), get_schema(status_schema()), get_page(wrong_page)],
            NotionError::IncompleteSnapshot,
        ),
        (
            vec![
                bot(BOT),
                get_schema(status_schema()),
                get_page(unknown_option),
            ],
            NotionError::InvalidResponse,
        ),
    ] {
        let mut script = Script {
            notion: exchanges,
            ..Default::default()
        };
        script.read_todoist(vec![], Some(task(true)));
        assert_eq!(
            script.run(&case, preview_notion_completion).err(),
            Some(CompletionApplyError::Notion(reason))
        );
    }
    assert!(case.read().pending_completion_intents().unwrap().is_empty());
    assert!(case.patches.lock().unwrap().is_empty());
}

#[test]
fn approval_covers_destination_writer_and_source_completion() {
    let mut case = Case::new();
    let approved = case.preview();
    let mut denied = Script::default();
    denied.before();
    assert_eq!(
        denied.run(&case, |input| apply_at(
            input,
            &approved.approval,
            |_| false,
            &clock(100)
        )),
        Err(CompletionApplyError::ApprovalDenied)
    );
    case.writer_target.complete_option_id = "other-done".into();
    let mut changed = Script::default();
    changed.before();
    assert_eq!(
        changed.apply(&case, &approved.approval),
        Err(CompletionApplyError::ApprovalMismatch)
    );
    case.writer_target.complete_option_id = "done".into();
    let mut changed = Script::default();
    let mut recompleted = task(true);
    recompleted["completed_at"] = json!(at(3).to_rfc3339());
    changed.read(recompleted, "todo");
    assert_eq!(
        changed.apply(&case, &approved.approval),
        Err(CompletionApplyError::ApprovalMismatch)
    );
    assert!(case.read().pending_completion_intents().unwrap().is_empty());
}

#[test]
fn changes_after_preparation_hold_before_any_patch() {
    for change in ["status", "reopened", "source_completion", "bot"] {
        let case = Case::new();
        let approved = case.preview();
        let mut script = Script::default();
        script.before();
        match change {
            "status" => script.read(task(true), "other-open"),
            "reopened" => script.read(task(false), "todo"),
            "source_completion" => {
                let mut recompleted = task(true);
                recompleted["completed_at"] = json!(at(3).to_rfc3339());
                script.read(recompleted, "todo");
            }
            "bot" => {
                script.read_todoist(vec![], Some(task(true)));
                script.notion.push(bot(OTHER));
            }
            _ => unreachable!(),
        }
        assert!(script.apply(&case, &approved.approval).is_err());
        assert_eq!(case.unresolved().state(), IntentState::Prepared);
        assert_eq!(case.unresolved().first_possible_send_at(), None);
        assert!(case.patches.lock().unwrap().is_empty());
        assert_eq!(case.baseline(), CompletionState::Incomplete);
    }
}

#[test]
fn disappeared_deleted_or_ineligible_todoist_sources_do_not_prove_completion() {
    let case = Case::new();
    let mut moved = task(true);
    moved["project_id"] = json!("OutsideProject");
    let mut deleted = task(true);
    deleted["is_deleted"] = json!(true);
    let mut recurring = task(true);
    recurring["due"] = json!({"date":"2026-12-01","is_recurring":true});
    for (active, detail) in [
        (vec![], None),
        (vec![], Some(moved)),
        (vec![], Some(deleted)),
        (vec![], Some(recurring)),
    ] {
        let mut script = Script::default();
        script.read_todoist(active, detail);
        script.notion_read("todo");
        assert!(matches!(
            script.run(&case, preview_notion_completion),
            Err(CompletionApplyError::Held(_))
        ));
    }
}

#[test]
fn unavailable_or_out_of_scope_ancestor_holds_before_the_notion_patch() {
    const PARENT_PATH: &str = "/api/v1/tasks/SyntheticParent";
    let mut source = task(true);
    source["parent_id"] = json!("SyntheticParent");
    let mut parent = task(true);
    parent["id"] = json!("SyntheticParent");
    let mut wrong_project = parent.clone();
    wrong_project["project_id"] = json!("OutsideProject");
    let mut wrong_account = parent.clone();
    wrong_account["user_id"] = json!("OtherAccount");
    let mut inconsistent_section = parent.clone();
    inconsistent_section["section_id"] = json!("OtherSection");
    let mut sectional_source = source.clone();
    sectional_source["section_id"] = json!("SectionA");
    for (current, ancestor, sectioned) in [
        (
            source.clone(),
            todoist_mock::respond("GET", PARENT_PATH, 404, "", "{}".into(), |_| {}),
            false,
        ),
        (
            source.clone(),
            todoist_mock::reply("GET", PARENT_PATH, wrong_project),
            false,
        ),
        (
            source.clone(),
            todoist_mock::reply("GET", PARENT_PATH, wrong_account),
            false,
        ),
        (
            sectional_source,
            todoist_mock::reply("GET", PARENT_PATH, inconsistent_section),
            true,
        ),
    ] {
        let case = Case::new();
        let mut preview = Script::default();
        preview.read_todoist(vec![], Some(source.clone()));
        preview
            .todoist
            .push(todoist_mock::reply("GET", PARENT_PATH, parent.clone()));
        preview.notion_read("todo");
        let approval = preview
            .run(&case, preview_notion_completion)
            .unwrap()
            .approval;
        let mut apply = Script::default();
        apply.read_todoist(vec![], Some(source.clone()));
        apply
            .todoist
            .push(todoist_mock::reply("GET", PARENT_PATH, parent.clone()));
        apply.notion_read("todo");
        apply.read_todoist(vec![], Some(current));
        apply.todoist.push(ancestor);
        if sectioned {
            apply.todoist.push(todoist_mock::reply(
                "GET", "/api/v1/sections/SectionA",
                json!({"id":"SectionA","project_id":PROJECT,"user_id":ACCOUNT,"is_archived":false,"is_deleted":false}),
            ));
        }
        apply.notion_read("todo");
        assert!(matches!(
            apply.apply(&case, &approval),
            Err(CompletionApplyError::Held(
                super::super::Hold::UnverifiedStructure
            ))
        ));
        assert_eq!(case.unresolved().first_possible_send_at(), None);
        assert_eq!(case.baseline(), CompletionState::Incomplete);
        assert!(case.patches.lock().unwrap().is_empty());
    }
}

#[test]
fn patch_errors_distinguish_rejection_unknown_and_observed_agreement() {
    for (effect, readback, observed) in [
        (Effect::Reject, None, false),
        (Effect::DropBeforeWrite, Some("todo"), false),
        (Effect::WrongPage, Some("todo"), false),
        (Effect::WrongOption, Some("other-done"), false),
        (Effect::LoseResponse, Some("done"), true),
        (Effect::WrongPage, Some("done"), true),
    ] {
        let case = Case::new();
        let approved = case.preview();
        let mut script = attempt(&case, effect);
        if let Some(option) = readback {
            script.read(task(true), option);
        }
        let outcome = script.apply(&case, &approved.approval).unwrap();
        if observed {
            let CompletionOutcome::Confirmed {
                uuid,
                acknowledged: false,
            } = outcome
            else {
                panic!("must confirm by observation")
            };
            assert_eq!(
                case.read()
                    .completion_intent(&uuid)
                    .unwrap()
                    .remote_success_at(),
                None
            );
            assert_eq!(case.baseline(), CompletionState::Complete);
            assert_eq!(
                case.status_after_patch.lock().unwrap().as_deref(),
                Some("done")
            );
        } else if readback.is_none() {
            let CompletionOutcome::Rejected { uuid } = outcome else {
                panic!("must record a definite rejection")
            };
            assert_eq!(
                case.read().completion_intent(&uuid).unwrap().state(),
                IntentState::Failed
            );
        } else {
            assert!(matches!(
                outcome,
                CompletionOutcome::Pending {
                    state: IntentState::Unknown,
                    ..
                }
            ));
            assert_eq!(case.unresolved().state(), IntentState::Unknown);
        }
        assert_eq!(case.patches.lock().unwrap().len(), 1);
    }
}

#[test]
fn failures_after_remote_write_recover_by_readback_and_commit_baseline_atomically() {
    for failure in ["acknowledgment", "confirmation", "readback"] {
        let case = Case::new();
        let approved = case.preview();
        let mut script = attempt(&case, Effect::Acknowledge);
        if failure == "readback" {
            script.read_todoist(vec![], Some(task(true)));
            script.notion.extend([
                bot(BOT),
                get_schema(status_schema()),
                Exchange::error("GET", format!("/v1/pages/{PAGE_A}"), 404, ""),
            ]);
            assert!(matches!(
                script.apply(&case, &approved.approval).unwrap(),
                CompletionOutcome::Pending {
                    state: IntentState::RemoteSucceeded,
                    ..
                }
            ));
        } else {
            let failed_state = if failure == "acknowledgment" {
                "remote_succeeded"
            } else {
                "confirmed"
            };
            case.connection().execute_batch(&format!(
                "CREATE TRIGGER fail_test BEFORE UPDATE ON completion_intents WHEN NEW.state='{failed_state}'
                 BEGIN SELECT RAISE(ABORT, 'synthetic rollback'); END;"
            )).unwrap();
            if failure == "confirmation" {
                script.after();
            }
            assert_eq!(
                script.apply(&case, &approved.approval),
                Err(CompletionApplyError::State(StateError::Database))
            );
            case.connection()
                .execute_batch("DROP TRIGGER fail_test")
                .unwrap();
        }
        assert_eq!(case.baseline(), CompletionState::Incomplete);
        let saved = case.unresolved();
        assert_eq!(
            saved.state(),
            if failure == "acknowledgment" {
                IntentState::MayHaveSent
            } else {
                IntentState::RemoteSucceeded
            }
        );
        let mut recovery = Script::default();
        recovery.after();
        recovery.after();
        assert_eq!(
            recovery
                .recover(&case, saved.uuid(), NotionRecoveryAction::Readback)
                .unwrap(),
            CompletionOutcome::Confirmed {
                uuid: saved.uuid().into(),
                acknowledged: failure != "acknowledgment"
            }
        );
        assert_eq!(case.baseline(), CompletionState::Complete);
        assert_eq!(case.patches.lock().unwrap().len(), 1);
    }
}

#[test]
fn recovery_preserves_reopened_status_and_never_replays_an_uncertain_patch() {
    let mut recompleted = task(true);
    recompleted["completed_at"] = json!(at(4).to_rfc3339());
    for (effect, current_todoist, current_notion) in [
        (Effect::DropBeforeWrite, task(true), "todo"),
        (Effect::LoseResponse, task(true), "other-open"),
        (Effect::Acknowledge, task(true), "other-done"),
        (Effect::Acknowledge, task(false), "done"),
        (Effect::Acknowledge, recompleted, "done"),
    ] {
        let case = Case::new();
        let approved = case.preview();
        let mut script = attempt(&case, effect);
        script.read(current_todoist.clone(), current_notion);
        assert!(matches!(
            script.apply(&case, &approved.approval).unwrap(),
            CompletionOutcome::Pending { .. }
        ));
        let saved = case.unresolved();
        let mut recovery = Script::default();
        recovery.read(current_todoist.clone(), current_notion);
        recovery.read(current_todoist, current_notion);
        let reason = CompletionApplyError::ReadbackNotConfirmed;
        assert_eq!(
            recovery
                .recover(&case, saved.uuid(), NotionRecoveryAction::Review(reason))
                .unwrap(),
            pending(saved.uuid(), IntentState::NeedsReview, reason)
        );
        assert_eq!(case.baseline(), CompletionState::Incomplete);
        assert_eq!(case.patches.lock().unwrap().len(), 1);
    }
}

#[test]
fn recovery_holds_when_the_saved_option_or_approved_page_is_unavailable() {
    for unavailable_option in [false, true] {
        let case = Case::new();
        let approved = case.preview();
        let mut script = attempt(&case, Effect::LoseResponse);
        script.before();
        assert!(matches!(
            script.apply(&case, &approved.approval).unwrap(),
            CompletionOutcome::Pending {
                state: IntentState::Unknown,
                ..
            }
        ));
        let saved = case.unresolved();
        let mut recovery = Script::default();
        recovery.read_todoist(vec![], Some(task(true)));
        recovery.notion.push(bot(BOT));
        let reason = if unavailable_option {
            let mut schema = status_schema();
            schema["properties"]["状態"]["status"]["options"]
                .as_array_mut()
                .unwrap()
                .retain(|option| option["id"] != "done");
            recovery.notion.push(get_schema(schema));
            NotionError::SchemaMismatch
        } else {
            recovery.notion.extend([
                get_schema(status_schema()),
                Exchange::error("GET", format!("/v1/pages/{PAGE_A}"), 404, ""),
            ]);
            NotionError::NotFound
        };
        assert_eq!(
            recovery.run(&case, |input| recover_at(
                input,
                saved.uuid(),
                |_| panic!("unverified recovery"),
                &clock(200)
            )),
            Err(CompletionApplyError::Notion(reason))
        );
        assert_eq!(case.unresolved().uuid(), saved.uuid());
        assert_eq!(case.unresolved().state(), IntentState::Unknown);
        assert_eq!(case.baseline(), CompletionState::Incomplete);
        assert_eq!(case.patches.lock().unwrap().len(), 1);
    }
}

#[test]
fn an_unsent_intent_requires_separate_approval_and_uses_its_saved_uuid() {
    let case = Case::new();
    let approved = case.preview();
    let mut first = Script::default();
    first.before();
    first.read(task(true), "other-open");
    assert!(first.apply(&case, &approved.approval).is_err());
    let saved = case.unresolved();
    assert_eq!(saved.first_possible_send_at(), None);
    let mut denied = Script::default();
    denied.before();
    assert_eq!(
        denied.run(&case, |input| recover_at(
            input,
            saved.uuid(),
            |_| false,
            &clock(200)
        )),
        Err(CompletionApplyError::ApprovalDenied)
    );
    let mut recover = Script::default();
    recover.before();
    recover.before();
    recover.patch(&case, Effect::Acknowledge);
    recover.after();
    assert_eq!(
        recover
            .recover(&case, saved.uuid(), NotionRecoveryAction::FirstSend)
            .unwrap(),
        CompletionOutcome::Confirmed {
            uuid: saved.uuid().into(),
            acknowledged: true
        }
    );
    assert_eq!(case.patches.lock().unwrap().len(), 1);
}

#[test]
fn legacy_notion_intent_holds_its_first_send_and_confirms_only_by_readback() {
    let case = Case::new();
    let mut script = Script::default();
    script.before();
    script.after();
    script.run(&case, |input| {
        let now = clock(100);
        let state = case.state_writer();
        let local = load_local(input, state.read(), None).unwrap();
        let (before, _) = observe(input, &local, &now).unwrap();
        let original = approval(input, &local, "todo", completed_source(&local, &before).unwrap(),
            LEGACY_APPROVAL_VERSION).unwrap();
        state.prepare_completion(OP_UUID, operation(input.writer.target()), original,
            before.readback(&local), now()).unwrap();
        let old = state.read().completion_intent(OP_UUID).unwrap();
        assert_eq!(recovery_action(input, &local, &old, &before),
            NotionRecoveryAction::Review(CompletionApplyError::ApprovalMismatch));
        let marked_at = now();
        case.connection().execute(
            "UPDATE completion_intents SET state='unknown', first_possible_send_at=?2 WHERE uuid=?1",
            params![OP_UUID, marked_at.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)],
        ).unwrap();
        let old = state.read().completion_intent(OP_UUID).unwrap();
        let (after, _) = observe(input, &local, &now).unwrap();
        assert_eq!(recovery_action(input, &local, &old, &after), NotionRecoveryAction::Readback);
        assert!(matches!(confirm(&state, &local, &old, &after).unwrap(),
            CompletionOutcome::Confirmed { acknowledged: false, .. }));
    });
    assert_eq!(case.baseline(), CompletionState::Complete);
    assert!(case.patches.lock().unwrap().is_empty());
}

#[test]
fn conflicting_metadata_and_todoist_completion_intents_block_notion_completion() {
    for metadata in [true, false] {
        let case = Case::new();
        let state = case.state_writer();
        if metadata {
            case.connection()
                .execute(
                    "UPDATE bindings SET managed_content='課題' WHERE page_id=?1",
                    params![PAGE_A],
                )
                .unwrap();
            state
                .prepare(
                    PAGE_A,
                    OP_UUID,
                    IntentOperation::Update {
                        task_id: TASK.into(),
                        changes: Box::new(UpdateFields {
                            content: Some(Change {
                                before: "課題".into(),
                                after: "変更".into(),
                            }),
                            ..Default::default()
                        }),
                    },
                    at(3),
                )
                .unwrap();
        } else {
            let detail = TaskDetail {
                account_id: ACCOUNT.into(),
                project_id: PROJECT.into(),
                task_id: TASK.into(),
                task: Some(serde_json::from_value(task(false)).unwrap()),
            };
            state
                .prepare_completion(
                    OP_UUID,
                    CompletionOperation::ToTodoist,
                    CompletionApproval {
                        version: 1,
                        plan_hash: "a".repeat(64),
                    },
                    CompletionReadback {
                        target: &case.target,
                        notion: NotionObservation {
                            page_id: PAGE_A,
                            current: NotionCurrent::Status {
                                state: CompletionState::Complete,
                                option_id: "done",
                            },
                        },
                        notion_observed_at: at(3),
                        todoist_task_id: TASK,
                        todoist_detail: Ok(&detail),
                        todoist_detail_observed_at: at(3),
                        todoist_active_entry: Read::Complete(detail.task.as_ref()),
                        todoist_active_observed_at: at(3),
                        children: Children::Absent,
                        section_verified: false,
                    },
                    at(4),
                )
                .unwrap();
        }
        drop(state);
        assert_eq!(
            Script::default()
                .run(&case, preview_notion_completion)
                .err(),
            Some(CompletionApplyError::PendingOperation)
        );
        assert!(case.patches.lock().unwrap().is_empty());
    }
}
