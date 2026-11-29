use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    net::TcpStream,
    sync::{Arc, Mutex},
};

use chrono::TimeDelta;
use serde_json::{Value, json};

use crate::{
    domain::Deadline,
    notion::http_tests::{self as notion_mock, MANUAL, PAGE_A, snapshot},
    todoist::{CommandResult, tests as todoist_mock},
    todoist_sync::{Change, CreateFields},
};

use super::*;

#[path = "../integrated/execution/tests.rs"]
mod integrated_tests;

const ACCOUNT: &str = "12345";
const PROJECT: &str = todoist_mock::PROJECT;
const SYNC: &str = "/api/v1/sync";
const PROJECT_PATH: &str = "/api/v1/projects/ProjectABC";
const TASKS: &str = "/api/v1/tasks";
const TASK: &str = "TaskA";
const TASK_PATH: &str = "/api/v1/tasks/TaskA";
const SECOND_TASK_PATH: &str = "/api/v1/tasks/TaskB";
const UUID: &str = "00000000-0000-4000-8000-000000000021";
const TEMP: &str = "00000000-0000-4000-8000-000000000022";
const DATE: &str = "2026-12-01";

fn time() -> DateTime<Utc> {
    "2026-11-28T02:00:00Z".parse().unwrap()
}

fn link(page: &str) -> String {
    format!(
        "[Notionで開く](https://www.notion.so/{})",
        page.replace('-', "")
    )
}

fn fields(page: &str, title: &str) -> CreateFields {
    CreateFields {
        content: title.into(),
        description: link(page),
        labels: BTreeSet::new(),
        priority: None,
        due: None,
    }
}

fn source(title: &str) -> Vec<notion_mock::Exchange> {
    snapshot::sync_snapshot(
        vec![snapshot::sync_assignment(PAGE_A, title, false, None)],
        None,
    )
}

fn sources(count: usize, title: &str) -> Vec<notion_mock::Exchange> {
    (0..count).flat_map(|_| source(title)).collect()
}

#[derive(Default)]
struct Remote {
    tasks: BTreeMap<String, Value>,
    requests: Vec<String>,
    commands: Vec<Value>,
    receipts: BTreeMap<String, (Value, Value)>,
}

enum Effect {
    Success,
    Reject,
    DropBeforeApply,
    DropAfterApply,
}

struct Script {
    remote: Arc<Mutex<Remote>>,
    exchanges: Vec<todoist_mock::Exchange>,
}

impl Script {
    fn observe(&mut self) -> &mut Self {
        self.observe_as(ACCOUNT, todoist_mock::project())
    }

    fn observe_as(&mut self, account: &'static str, project: Value) -> &mut Self {
        self.account(account);
        self.exchanges
            .push(todoist_mock::reply("GET", PROJECT_PATH, project));
        self.list(None);
        self
    }

    fn account(&mut self, id: &'static str) {
        self.exchanges.push(todoist_mock::respond(
            "POST",
            SYNC,
            200,
            "",
            json!({"user":{"id":id}}).to_string(),
            |request| {
                let form = request.form();
                assert_eq!(form["resource_types"], r#"["user"]"#);
                assert_eq!(form["sync_token"], "*");
                assert!(!form.contains_key("commands"));
            },
        ));
    }

    fn list(&mut self, cursor: Option<&'static str>) {
        let remote = self.remote.clone();
        self.exchanges.push(Box::new(move |request, stream| {
            assert_eq!(request.method, "GET");
            assert_eq!(request.url.path(), TASKS);
            let query = request.query();
            assert_eq!(query["project_id"], PROJECT);
            assert_eq!(query.get("cursor").map(String::as_str), cursor);
            let remote = remote.lock().unwrap();
            let mut tasks = remote.tasks.values().filter(|task| {
                task["project_id"] == PROJECT
                    && task["checked"] != true
                    && task["is_deleted"] != true
            });
            let rows = tasks
                .by_ref()
                .skip(if cursor.is_some() { 200 } else { 0 })
                .take(200)
                .cloned()
                .collect();
            let next = tasks.next().map(|_| "next");
            reply(stream, &todoist_mock::page(rows, next));
        }));
    }

    fn send(&mut self, effect: Effect) -> &mut Self {
        let remote = self.remote.clone();
        self.exchanges.push(Box::new(move |request, stream| {
            assert_eq!(request.method, "POST");
            assert_eq!(request.url.path(), SYNC);
            let commands: Vec<Value> = serde_json::from_str(&request.form()["commands"]).unwrap();
            assert_eq!(commands.len(), 1);
            let command = commands.into_iter().next().unwrap();
            let uuid = command["uuid"].as_str().unwrap();
            let mut remote = remote.lock().unwrap();
            remote.requests.push("command".into());
            remote.commands.push(command.clone());
            if matches!(effect, Effect::DropBeforeApply) {
                return;
            }
            if matches!(effect, Effect::Reject) {
                reply(stream, &json!({"sync_status":{uuid:{"error_code":20}}}));
                return;
            }
            let response = if let Some((sent, receipt)) = remote.receipts.get(uuid) {
                assert_eq!(&command, sent, "UUID was reused with a different payload");
                receipt.clone()
            } else {
                let args = command["args"].as_object().unwrap();
                let (task_id, temp) = match command["type"].as_str().unwrap() {
                    "item_add" => {
                        assert_eq!(args["project_id"], PROJECT);
                        let task_id = if remote.tasks.contains_key(TASK) {
                            "TaskB"
                        } else {
                            TASK
                        };
                        let mut task = todoist_mock::task(task_id, Value::Null);
                        task["priority"] = json!(1);
                        remote.tasks.insert(task_id.into(), task);
                        (task_id, Some(command["temp_id"].as_str().unwrap()))
                    }
                    "item_update" => (args["id"].as_str().unwrap(), None),
                    "item_complete" => {
                        let task_id = args["id"].as_str().unwrap();
                        let task = remote.tasks.get_mut(task_id).unwrap();
                        task["checked"] = json!(true);
                        task["completed_at"] = json!("2026-11-28T02:05:00Z");
                        (task_id, None)
                    }
                    other => panic!("unexpected command {other}"),
                };
                let task = remote.tasks.get_mut(task_id).unwrap();
                for (name, value) in args {
                    match name.as_str() {
                        "content" | "description" | "labels" | "priority" => {
                            task[name] = value.clone()
                        }
                        "due" => {
                            task[name] = if value.is_null() {
                                Value::Null
                            } else {
                                json!({"date": value["date"], "is_recurring": false})
                            }
                        }
                        "id" | "project_id" => {}
                        "auto_parse_labels" => assert_eq!(value, false),
                        other => panic!("unexpected field {other}"),
                    }
                }
                let mut response = json!({"sync_status":{uuid:"ok"}});
                if let Some(temp) = temp {
                    response["temp_id_mapping"] = json!({temp:task_id});
                }
                remote
                    .receipts
                    .insert(uuid.into(), (command.clone(), response.clone()));
                response
            };
            if !matches!(effect, Effect::DropAfterApply) {
                reply(stream, &response);
            }
        }));
        self
    }

    fn readback(&mut self, path: &'static str) -> &mut Self {
        let remote = self.remote.clone();
        self.exchanges.push(Box::new(move |request, stream| {
            assert_eq!(request.method, "GET");
            assert_eq!(request.url.path(), path);
            let task_id = path.rsplit('/').next().unwrap();
            let mut remote = remote.lock().unwrap();
            remote.requests.push("readback".into());
            reply(stream, &remote.tasks[task_id]);
        }));
        self
    }

    fn missing_readback(&mut self) -> &mut Self {
        self.exchanges.push(todoist_mock::respond(
            "GET",
            TASK_PATH,
            404,
            "",
            "{}".into(),
            |_| {},
        ));
        self
    }
}

fn reply(mut stream: TcpStream, body: &Value) {
    let body = body.to_string();
    write!(
        stream,
        "HTTP/1.1 200 Mock\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(), body
    ).unwrap();
}

struct Scenario {
    directory: tempfile::TempDir,
    notion_target: NotionTarget,
    target: SyncTarget,
    remote: Arc<Mutex<Remote>>,
    settings: MappingSettings,
    limits: ChangeLimits,
}

impl Scenario {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let notion_target = notion_mock::target();
        let target = SyncTarget {
            notion_data_source_id: notion_target.assignments_data_source_id.clone(),
            todoist_account_id: ACCOUNT.into(),
            todoist_project_id: PROJECT.into(),
        };
        StateStore::initialize(directory.path(), &target).unwrap();
        Self {
            directory,
            notion_target,
            target,
            remote: Arc::new(Mutex::new(Remote::default())),
            settings: MappingSettings::default(),
            limits: ChangeLimits {
                create: 5,
                update: 3,
            },
        }
    }

    fn script(&self) -> Script {
        Script {
            remote: self.remote.clone(),
            exchanges: Vec::new(),
        }
    }

    fn run(
        &self,
        notion_script: Vec<notion_mock::Exchange>,
        todoist: Script,
        now: DateTime<Utc>,
        approve: impl FnMut(ApplyProposal<'_>) -> bool,
    ) -> ApplyReport {
        self.with_clients(notion_script, todoist, |input| {
            apply_at(input, approve, &|| now)
        })
    }

    fn with_clients<T>(
        &self,
        notion_script: Vec<notion_mock::Exchange>,
        todoist: Script,
        run: impl FnOnce(ApplyInput<'_>) -> T,
    ) -> T {
        let expected_notion = notion_script.len();
        let (notion, notion_server) = notion_mock::mock(notion_script);
        let (todoist, todoist_server) = todoist_mock::mock(todoist.exchanges);
        let result = run(ApplyInput {
            notion: &notion,
            notion_target: &self.notion_target,
            notion_properties: &snapshot::read_properties(),
            todoist: &todoist,
            state_directory: self.directory.path(),
            target: &self.target,
            settings: &self.settings,
            limits: self.limits,
        });
        assert_eq!(notion.read_counts(), (expected_notion, 0));
        notion_server.join().unwrap();
        todoist_server.finish();
        result
    }

    fn read(&self) -> StateStore {
        StateStore::open_read_only(self.directory.path(), &self.target).unwrap()
    }

    fn writer(&self) -> StateWriter {
        StateStore::open_writer(self.directory.path(), &self.target).unwrap()
    }

    fn connection(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.directory.path().join("todoist-state.sqlite3")).unwrap()
    }

    fn seed_binding(&self, title: &str, course: Option<&str>, date: Option<&str>) {
        let writer = self.writer();
        let mut fields = fields(PAGE_A, title);
        let mut task = todoist_mock::task(
            TASK,
            date.map_or(
                Value::Null,
                |date| json!({"date":date,"is_recurring":false}),
            ),
        );
        task["content"] = json!(title);
        task["description"] = json!(fields.description);
        task["labels"] = json!(course.into_iter().collect::<Vec<_>>());
        task["priority"] = json!(1);
        fields.priority = Some(1);
        fields.labels = course.into_iter().map(str::to_owned).collect();
        fields.due = date.map(|date| Deadline::DateOnly(date.parse().unwrap()));
        writer
            .prepare(
                PAGE_A,
                UUID,
                IntentOperation::Create {
                    temp_id: TEMP.into(),
                    fields,
                },
                time(),
            )
            .unwrap();
        writer.mark_possible_send(UUID, time()).unwrap();
        writer
            .record_remote_success(
                &CommandResult {
                    uuid: UUID.into(),
                    outcome: CommandOutcome::Created {
                        task_id: TASK.into(),
                    },
                },
                time(),
            )
            .unwrap();
        writer
            .confirm_readback(UUID, &serde_json::from_value(task.clone()).unwrap(), time())
            .unwrap();
        self.remote.lock().unwrap().tasks.insert(TASK.into(), task);
    }
}

#[test]
fn creates_lms_and_manual_assignments_and_second_run_makes_no_writes() {
    let case = Scenario::new();
    let rows = vec![
        snapshot::sync_assignment(PAGE_A, "LMS課題", false, Some(DATE)),
        snapshot::sync_assignment(MANUAL, "手動課題", false, None),
    ];
    let notion = || snapshot::sync_snapshot(rows.clone(), Some("授業"));
    let mut script = case.script();
    script
        .observe()
        .observe()
        .send(Effect::Success)
        .readback(TASK_PATH)
        .observe()
        .send(Effect::Success)
        .readback(SECOND_TASK_PATH);
    assert_eq!(script.exchanges.len(), 13);
    let first = case.run(
        (0..3).flat_map(|_| notion()).collect(),
        script,
        time(),
        |proposal| {
            assert!(matches!(proposal, ApplyProposal::NewChanges(plan) if plan.counts.create == 2));
            true
        },
    );
    assert_eq!(first.status(), RunStatus::Succeeded);
    assert_eq!(first.counts().confirmed, 2);
    assert_eq!(first.counts().sent, 2);
    assert_eq!(case.read().binding(PAGE_A).unwrap().unwrap().task_id, TASK);
    assert_eq!(
        case.read().binding(MANUAL).unwrap().unwrap().task_id,
        "TaskB"
    );
    {
        let remote = case.remote.lock().unwrap();
        assert_eq!(remote.tasks[TASK]["content"], "【授業】LMS課題");
        assert_eq!(remote.tasks[TASK]["due"]["date"], DATE);
        assert_eq!(remote.tasks["TaskB"]["labels"], json!(["授業"]));
        assert_eq!(remote.tasks["TaskB"]["description"], link(MANUAL));
        assert_eq!(
            remote.requests,
            ["command", "readback", "command", "readback"]
        );
    }
    let mut script = case.script();
    script.observe();
    let next = case.run(notion(), script, time(), |_| {
        panic!("no changes to approve")
    });
    assert_eq!(next.status(), RunStatus::Unchanged);
    assert_eq!(next.counts().sent, 0);
    assert!(case.read().pending_intents().unwrap().is_empty());
    assert_eq!(
        case.connection()
            .query_row("SELECT count(*) FROM intents", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn updates_multiple_managed_fields_and_preserves_manual_values() {
    let mut case = Scenario::new();
    case.settings.priority_by_option_id.insert("high".into(), 4);
    case.seed_binding("【旧授業】課題", Some("旧授業"), None);
    {
        let mut remote = case.remote.lock().unwrap();
        let task = remote.tasks.get_mut(TASK).unwrap();
        task["labels"] = json!(["旧授業", "手動"]);
        task["description"] = json!(format!("追記\n{}", link(PAGE_A)));
    }
    let mut script = case.script();
    script
        .observe()
        .observe()
        .send(Effect::Success)
        .readback(TASK_PATH);
    assert_eq!(script.exchanges.len(), 8);
    let report = case.run(
        (0..2)
            .flat_map(|_| {
                let mut row = snapshot::sync_assignment(PAGE_A, "課題", false, Some(DATE));
                row["properties"]["優先度"]["select"] = json!({"id":"high","name":"高"});
                snapshot::sync_snapshot(vec![row], Some("新授業"))
            })
            .collect(),
        script,
        time(),
        |_| true,
    );
    assert_eq!(report.status(), RunStatus::Succeeded);
    let remote = case.remote.lock().unwrap();
    assert_eq!(remote.commands[0]["type"], "item_update");
    assert!(remote.commands[0]["args"].get("description").is_none());
    assert_eq!(
        remote.tasks[TASK]["description"],
        format!("追記\n{}", link(PAGE_A))
    );
    assert_eq!(remote.tasks[TASK]["labels"], json!(["手動", "新授業"]));
    assert_eq!(remote.tasks[TASK]["priority"], 4);
    assert_eq!(
        case.read().binding(PAGE_A).unwrap().unwrap().managed.labels,
        Some(BTreeSet::from(["新授業".into()]))
    );
}

#[test]
fn update_sends_title_only_when_due_clear_is_unverified() {
    let case = Scenario::new();
    case.seed_binding("変更前", None, Some(DATE));
    let mut script = case.script();
    script
        .observe()
        .observe()
        .send(Effect::Success)
        .readback(TASK_PATH);
    let report = case.run(sources(2, "変更後"), script, time(), |_| true);
    assert_eq!(report.counts().confirmed, 1);
    assert_eq!(report.held_fields, 1);
    let remote = case.remote.lock().unwrap();
    assert_eq!(
        remote.commands[0]["args"],
        json!({"id":TASK,"content":"変更後"})
    );
    assert_eq!(remote.tasks[TASK]["due"]["date"], DATE);
}

#[test]
fn approval_scope_and_store_failures_stop_before_any_send() {
    let case = Scenario::new();
    let mut script = case.script();
    script.observe();
    let denied = case.run(source("課題"), script, time(), |_| false);
    assert_eq!(denied.block, Some(RunBlock::ApprovalDenied));
    assert_eq!(denied.status(), RunStatus::Blocked);
    assert!(case.read().pending_intents().unwrap().is_empty());

    let mut script = case.script();
    script.account("WrongAccount");
    let wrong = case.run(vec![], script, time(), |_| panic!("account mismatch"));
    assert_eq!(wrong.block, Some(RunBlock::ScopeMismatch));

    let mut script = case.script();
    script.account(ACCOUNT);
    let mut wrong_project = todoist_mock::project();
    wrong_project["id"] = json!("WrongProject");
    script
        .exchanges
        .push(todoist_mock::reply("GET", PROJECT_PATH, wrong_project));
    let wrong = case.run(vec![], script, time(), |_| panic!("project mismatch"));
    assert_eq!(
        wrong.block,
        Some(RunBlock::Todoist(TodoistError::UnexpectedResource))
    );

    let mut script = case.script();
    script.account(ACCOUNT);
    let mut shared = todoist_mock::project();
    shared["is_shared"] = json!(true);
    script
        .exchanges
        .push(todoist_mock::reply("GET", PROJECT_PATH, shared));
    let shared = case.run(vec![], script, time(), |_| panic!("shared project"));
    assert_eq!(shared.block, Some(RunBlock::IneligibleProject));

    let writer = case.writer();
    let busy = case.run(vec![], case.script(), time(), |_| panic!("writer lock"));
    assert_eq!(busy.status(), RunStatus::Busy);
    drop(writer);
    let missing = Scenario {
        directory: tempfile::tempdir().unwrap(),
        ..case
    };
    let failure = missing.run(vec![], missing.script(), time(), |_| {
        panic!("missing database")
    });
    assert_eq!(
        failure.block,
        Some(RunBlock::State(StateError::MissingDatabase))
    );
    std::fs::write(
        missing.directory.path().join("todoist-state.sqlite3"),
        b"synthetic corrupt database",
    )
    .unwrap();
    let failure = missing.run(vec![], missing.script(), time(), |_| {
        panic!("invalid database")
    });
    assert_eq!(
        failure.block,
        Some(RunBlock::State(StateError::InvalidDatabase))
    );
    assert!(missing.remote.lock().unwrap().commands.is_empty());
}

#[test]
fn incomplete_reads_block_planning_and_leave_no_intent() {
    let case = Scenario::new();
    let mut script = case.script();
    script.account(ACCOUNT);
    script.exchanges.push(todoist_mock::reply(
        "GET",
        PROJECT_PATH,
        todoist_mock::project(),
    ));
    let report = case.run(
        vec![notion_mock::Exchange::error(
            "GET",
            format!("/v1/data_sources/{}", case.target.notion_data_source_id),
            403,
            "",
        )],
        script,
        time(),
        |_| panic!("Notion read failed"),
    );
    assert_eq!(report.block, Some(RunBlock::Notion(NotionError::Forbidden)));

    let mut script = case.script();
    script.account(ACCOUNT);
    script.exchanges.push(todoist_mock::reply(
        "GET",
        PROJECT_PATH,
        todoist_mock::project(),
    ));
    script
        .exchanges
        .push(todoist_mock::reply("GET", TASKS, json!({"results":[]})));
    let report = case.run(source("課題"), script, time(), |_| {
        panic!("Todoist read failed")
    });
    assert_eq!(
        report.block,
        Some(RunBlock::Todoist(TodoistError::InvalidResponse))
    );
    assert!(case.read().pending_intents().unwrap().is_empty());
}

#[test]
fn fresh_notion_course_and_status_are_checked_even_with_same_last_edited_time() {
    for (course, completed) in [("改名後", false), ("元の授業", true)] {
        let case = Scenario::new();
        let mut script = case.script();
        script.observe().observe();
        let mut notion = snapshot::sync_snapshot(
            vec![snapshot::sync_assignment(PAGE_A, "課題", false, None)],
            Some("元の授業"),
        );
        notion.extend(snapshot::sync_snapshot(
            vec![snapshot::sync_assignment(PAGE_A, "課題", completed, None)],
            Some(course),
        ));
        let report = case.run(notion, script, time(), |_| true);
        assert_eq!(report.block, Some(RunBlock::PlanChanged));
        assert!(case.read().pending_intents().unwrap().is_empty());
    }
}

#[test]
fn moving_completing_or_changing_task_structure_blocks_an_approved_update() {
    for change in [
        "move",
        "complete",
        "repeat",
        "parent",
        "child",
        "label",
        "description",
        "title",
    ] {
        let case = Scenario::new();
        case.seed_binding("現在", Some("管理"), None);
        // The approved plan changes the title and removes the old managed label.
        let mut script = case.script();
        script.observe().observe();
        let report = case.run(sources(2, "新しいタイトル"), script, time(), |_| {
            let mut remote = case.remote.lock().unwrap();
            let task = remote.tasks.get_mut(TASK).unwrap();
            match change {
                "move" => task["project_id"] = json!("OtherProject"),
                "complete" => task["checked"] = json!(true),
                "repeat" => task["due"] = json!({"date":DATE,"is_recurring":true}),
                "parent" => task["parent_id"] = json!("ParentTask"),
                "child" => {
                    let mut child = todoist_mock::task("ChildTask", Value::Null);
                    child["parent_id"] = json!(TASK);
                    remote.tasks.insert("ChildTask".into(), child);
                }
                "label" => task["labels"] = json!(["管理", "手動"]),
                "description" => task["description"] = json!("手動の説明のみ"),
                "title" => task["content"] = json!("Todoistで変更"),
                _ => unreachable!(),
            }
            true
        });
        assert_eq!(
            report.block,
            Some(RunBlock::PlanChanged),
            "{change}: {report:?}"
        );
        assert!(case.remote.lock().unwrap().commands.is_empty());
    }
}

#[test]
fn capacity_and_change_limits_block_the_entire_plan() {
    let mut case = Scenario::new();
    case.limits.create = 0;
    let mut script = case.script();
    script.observe();
    let blocked = case.run(source("課題"), script, time(), |_| {
        panic!("over allowance")
    });
    assert!(matches!(blocked.block, Some(RunBlock::Limits(ref limits))
        if limits == &[ExceededLimit::Create { planned: 1, limit: 0 }]));

    case.limits.create = 5;
    for index in 0..300 {
        let id = format!("Filler{index:04}");
        case.remote
            .lock()
            .unwrap()
            .tasks
            .insert(id.clone(), todoist_mock::task(&id, Value::Null));
    }
    let mut script = case.script();
    script.observe().list(Some("next"));
    let blocked = case.run(source("課題"), script, time(), |_| {
        panic!("at project capacity")
    });
    assert!(matches!(blocked.block, Some(RunBlock::Limits(ref limits))
        if limits == &[ExceededLimit::ProjectCapacity { active: 300, planned_creates: 1, limit: 300 }]));
    assert_eq!(case.remote.lock().unwrap().tasks.len(), 300);

    case.remote.lock().unwrap().tasks.clear();
    case.limits.update = 0;
    case.seed_binding("変更前", None, None);
    let mut script = case.script();
    script.observe();
    let blocked = case.run(source("変更後"), script, time(), |_| {
        panic!("over update allowance")
    });
    assert!(matches!(blocked.block, Some(RunBlock::Limits(ref limits))
        if limits == &[ExceededLimit::Update { planned: 1, limit: 0 }]));
    assert!(case.read().pending_intents().unwrap().is_empty());
}

#[test]
fn losing_create_response_before_or_after_application_recovers_with_identical_payload() {
    for (effect, initial_tasks) in [(Effect::DropBeforeApply, 0), (Effect::DropAfterApply, 1)] {
        let case = Scenario::new();
        let mut script = case.script();
        script.observe().observe().send(effect);
        let lost = case.run(sources(2, "課題"), script, time(), |_| true);
        assert_eq!(lost.status(), RunStatus::OutcomeUnknown);
        assert_eq!(lost.counts().sent, 1);
        assert_eq!(lost.counts().unknown, 1);
        assert_eq!(case.remote.lock().unwrap().tasks.len(), initial_tasks);
        let intent = case.read().pending_intents().unwrap().pop().unwrap();
        assert_eq!(intent.state(), IntentState::Unknown);
        assert!(case.read().binding(PAGE_A).unwrap().is_none());

        let mut script = case.script();
        script
            .observe()
            .observe()
            .send(Effect::Success)
            .readback(TASK_PATH)
            .observe();
        assert_eq!(script.exchanges.len(), 11);
        let recovered = case.run(
            sources(3, "課題"),
            script,
            time() + TimeDelta::days(1),
            |proposal| {
                assert!(matches!(proposal, ApplyProposal::Recovery { sends, .. }
                if sends.len() == 1 && sends[0].intent.uuid() == intent.uuid()));
                true
            },
        );
        assert_eq!(recovered.status(), RunStatus::Succeeded);
        assert_eq!(recovered.counts().recovered, 1);
        {
            let remote = case.remote.lock().unwrap();
            assert_eq!(
                remote.commands,
                [remote.commands[0].clone(), remote.commands[0].clone()]
            );
            let saved: Vec<Value> = serde_json::from_str(intent.command_json()).unwrap();
            assert_eq!(saved, [remote.commands[0].clone()]);
            assert_eq!(remote.tasks.len(), 1);
        }
        assert_eq!(
            case.read().intent(intent.uuid()).unwrap().state(),
            IntentState::Confirmed
        );
        let mut script = case.script();
        script.observe();
        let report = case.run(
            source("課題"),
            script,
            time() + TimeDelta::days(1),
            |_| panic!("no change"),
        );
        assert_eq!(report.status(), RunStatus::Unchanged);
        assert_eq!(report.counts().sent, 0);
    }
}

#[test]
fn interruption_after_send_marker_and_combined_limits_do_not_create_another_uuid() {
    let mut case = Scenario::new();
    let writer = case.writer();
    writer
        .prepare(
            PAGE_A,
            UUID,
            IntentOperation::Create {
                temp_id: TEMP.into(),
                fields: fields(PAGE_A, "課題"),
            },
            time(),
        )
        .unwrap();
    writer.mark_possible_send(UUID, time()).unwrap();
    drop(writer);
    case.limits.create = 1;
    let mut script = case.script();
    script.observe();
    let report = case.run(
        snapshot::sync_snapshot(
            vec![
                snapshot::sync_assignment(PAGE_A, "課題", false, None),
                snapshot::sync_assignment(MANUAL, "追加", false, None),
            ],
            None,
        ),
        script,
        time(),
        |_| panic!("combined create allowance"),
    );
    assert!(matches!(report.block, Some(RunBlock::Limits(ref limits))
        if limits == &[ExceededLimit::Create { planned: 2, limit: 1 }]));
    assert_eq!(
        case.read().intent(UUID).unwrap().state(),
        IntentState::MayHaveSent
    );
    assert!(case.remote.lock().unwrap().commands.is_empty());

    let mut script = case.script();
    script
        .observe()
        .observe()
        .send(Effect::Success)
        .readback(TASK_PATH)
        .observe();
    let recovered = case.run(sources(3, "課題"), script, time(), |_| true);
    assert_eq!(recovered.counts().recovered, 1);
    let remote = case.remote.lock().unwrap();
    assert_eq!(remote.commands[0]["uuid"], UUID);
    assert_eq!(remote.commands[0]["temp_id"], TEMP);
    assert_eq!(remote.tasks.len(), 1);
}

#[test]
fn prepared_and_unknown_intents_require_current_source_and_approval() {
    for possibly_sent in [false, true] {
        let case = Scenario::new();
        let writer = case.writer();
        writer
            .prepare(
                PAGE_A,
                UUID,
                IntentOperation::Create {
                    temp_id: TEMP.into(),
                    fields: fields(PAGE_A, "課題"),
                },
                time(),
            )
            .unwrap();
        if possibly_sent {
            writer.mark_possible_send(UUID, time()).unwrap();
            writer.mark_unknown(UUID).unwrap();
        }
        drop(writer);
        let mut script = case.script();
        script.observe();
        let denied = case.run(source("課題"), script, time(), |_| false);
        assert_eq!(denied.block, Some(RunBlock::ApprovalDenied));
        let mut script = case.script();
        script.observe().observe();
        let mut notion = source("課題");
        notion.extend(source("変更済み"));
        let held = case.run(notion, script, time(), |_| true);
        assert_eq!(held.block, Some(RunBlock::PlanChanged));
        assert_eq!(
            held.operations[0].status,
            OperationStatus::Deferred(RecoveryHold::CurrentPlanDiffers)
        );
        assert_eq!(
            case.read().intent(UUID).unwrap().state(),
            if possibly_sent {
                IntentState::Unknown
            } else {
                IntentState::Prepared
            }
        );
        assert!(case.remote.lock().unwrap().commands.is_empty());
    }
}

#[test]
fn date_window_and_clock_reversal_switch_previous_send_to_manual_review() {
    for (now, reason) in [
        (time() + TimeDelta::days(13), RecoveryHold::ReplayExpired),
        (time() - TimeDelta::seconds(1), RecoveryHold::InvalidClock),
    ] {
        let case = Scenario::new();
        let writer = case.writer();
        writer
            .prepare(
                PAGE_A,
                UUID,
                IntentOperation::Create {
                    temp_id: TEMP.into(),
                    fields: fields(PAGE_A, "課題"),
                },
                time(),
            )
            .unwrap();
        writer.mark_possible_send(UUID, time()).unwrap();
        drop(writer);
        let mut script = case.script();
        script.observe();
        let report = case.run(source("課題"), script, now, |_| panic!("unsafe clock"));
        assert_eq!(
            report.operations[0].status,
            OperationStatus::Deferred(reason)
        );
        assert_eq!(
            case.read().intent(UUID).unwrap().state(),
            IntentState::NeedsReview
        );
        let mut script = case.script();
        script.observe();
        let report = case.run(source("課題"), script, time(), |_| {
            panic!("terminal review")
        });
        assert_eq!(
            report.operations[0].status,
            OperationStatus::Deferred(RecoveryHold::ManualReview)
        );
        assert_eq!(
            case.read().intent(UUID).unwrap().state(),
            IntentState::NeedsReview
        );
    }
}

#[test]
fn state_failure_before_preparing_or_marking_sends_nothing() {
    for (trigger, prepared) in [
        (
            "CREATE TRIGGER inject_failure BEFORE INSERT ON intents BEGIN SELECT RAISE(ABORT, 'test'); END",
            false,
        ),
        (
            "CREATE TRIGGER inject_failure BEFORE UPDATE ON intents WHEN NEW.state = 'may_have_sent' BEGIN SELECT RAISE(ABORT, 'test'); END",
            true,
        ),
    ] {
        let case = Scenario::new();
        case.connection().execute_batch(trigger).unwrap();
        let mut script = case.script();
        script.observe().observe();
        let report = case.run(sources(2, "課題"), script, time(), |_| true);
        assert_eq!(report.block, Some(RunBlock::State(StateError::Database)));
        assert_eq!(report.counts().sent, 0);
        let intents = case.read().pending_intents().unwrap();
        assert_eq!(intents.len(), usize::from(prepared));
        if let Some(intent) = intents.first() {
            assert_eq!(intent.state(), IntentState::Prepared);
            assert!(intent.first_possible_send_at().is_none());
        }
        let remote = case.remote.lock().unwrap();
        assert!(remote.commands.is_empty());
        assert!(remote.tasks.is_empty());
    }
}

#[test]
fn local_save_failure_after_remote_success_keeps_the_original_operation() {
    let case = Scenario::new();
    case.connection().execute_batch(
        "CREATE TRIGGER inject_failure BEFORE UPDATE ON intents WHEN NEW.state = 'remote_succeeded' BEGIN SELECT RAISE(ABORT, 'test'); END",
    ).unwrap();
    let mut script = case.script();
    script.observe().observe().send(Effect::Success);
    let first = case.run(sources(2, "課題"), script, time(), |_| true);
    assert_eq!(first.status(), RunStatus::Partial);
    assert_eq!(first.block, Some(RunBlock::State(StateError::Database)));
    assert_eq!(first.counts().remote_succeeded, 1);
    assert_eq!(first.counts().confirmed, 0);
    assert_eq!(case.remote.lock().unwrap().tasks.len(), 1);
    assert!(case.read().binding(PAGE_A).unwrap().is_none());
    let intent = case.read().pending_intents().unwrap().pop().unwrap();
    assert_eq!(intent.state(), IntentState::MayHaveSent);
    case.connection()
        .execute_batch("DROP TRIGGER inject_failure")
        .unwrap();

    let mut script = case.script();
    script
        .observe()
        .observe()
        .send(Effect::Success)
        .readback(TASK_PATH)
        .observe();
    let recovered = case.run(sources(3, "課題"), script, time(), |_| true);
    assert_eq!(recovered.counts().recovered, 1);
    let remote = case.remote.lock().unwrap();
    assert_eq!(remote.tasks.len(), 1);
    assert_eq!(remote.commands[0], remote.commands[1]);
    assert_eq!(remote.commands[1]["uuid"], intent.uuid());
}

#[test]
fn failed_or_mismatched_readback_and_failed_confirmation_resume_without_sending() {
    for failure in ["missing", "mismatch", "confirm"] {
        let case = Scenario::new();
        if failure == "confirm" {
            case.connection().execute_batch(
                "CREATE TRIGGER inject_failure BEFORE UPDATE ON intents WHEN NEW.state = 'confirmed' BEGIN SELECT RAISE(ABORT, 'test'); END",
            ).unwrap();
        }
        let mut script = case.script();
        script.observe().observe().send(Effect::Success);
        match failure {
            "missing" => {
                script.missing_readback();
            }
            "mismatch" => {
                let remote = case.remote.clone();
                script.exchanges.push(Box::new(move |request, stream| {
                    assert_eq!(request.url.path(), TASK_PATH);
                    let mut readback = remote.lock().unwrap().tasks[TASK].clone();
                    readback["content"] = json!("異なる読み戻し");
                    reply(stream, &readback);
                }));
            }
            "confirm" => {
                script.readback(TASK_PATH);
            }
            _ => unreachable!(),
        }
        let first = case.run(sources(2, "課題"), script, time(), |_| true);
        assert_eq!(first.counts().sent, 1);
        assert_eq!(first.counts().remote_succeeded, 1);
        assert_eq!(first.counts().confirmed, 0);
        assert_eq!(first.status(), RunStatus::Partial);
        assert_eq!(
            first.operations[0].status,
            match failure {
                "missing" => OperationStatus::ReadbackFailed(TodoistError::NotFound),
                "mismatch" => OperationStatus::ReadbackMismatch,
                _ => OperationStatus::StateFailed(StateError::Database),
            }
        );
        let store = case.read();
        assert_eq!(
            store.pending_intents().unwrap()[0].state(),
            IntentState::RemoteSucceeded
        );
        let binding = store.binding(PAGE_A).unwrap().unwrap();
        assert_eq!(binding.task_id, TASK);
        assert!(binding.managed.content.is_none());
        drop(store);
        if failure == "confirm" {
            case.connection()
                .execute_batch("DROP TRIGGER inject_failure")
                .unwrap();
        }
        let mut script = case.script();
        script.observe().readback(TASK_PATH).observe();
        let recovered = case.run(sources(2, "課題"), script, time(), |_| {
            panic!("readback only")
        });
        assert_eq!(recovered.status(), RunStatus::Succeeded);
        assert_eq!(recovered.counts().sent, 0);
        assert_eq!(recovered.counts().recovered, 1);
        let remote = case.remote.lock().unwrap();
        assert_eq!(remote.commands.len(), 1);
        assert_eq!(remote.tasks.len(), 1);
    }
}

#[test]
fn first_rejection_allows_independent_success_but_replay_rejection_stays_unknown() {
    let case = Scenario::new();
    let mut script = case.script();
    script
        .observe()
        .observe()
        .send(Effect::Reject)
        .observe()
        .send(Effect::Success)
        .readback(TASK_PATH);
    let notion = || {
        snapshot::sync_snapshot(
            vec![
                snapshot::sync_assignment(PAGE_A, "課題", false, None),
                snapshot::sync_assignment(MANUAL, "手動", false, None),
            ],
            None,
        )
    };
    let report = case.run(
        (0..3).flat_map(|_| notion()).collect(),
        script,
        time(),
        |_| true,
    );
    assert_eq!(report.status(), RunStatus::Partial);
    assert_eq!(report.counts().rejected, 1);
    assert_eq!(report.counts().confirmed, 1);
    assert_eq!(
        case.read()
            .intent(report.operations[0].uuid.as_deref().unwrap())
            .unwrap()
            .state(),
        IntentState::Failed
    );
    assert_eq!(case.remote.lock().unwrap().tasks.len(), 1);

    let mut script = case.script();
    script.observe().observe().send(Effect::DropAfterApply);
    let report = case.run(
        (0..2).flat_map(|_| notion()).collect(),
        script,
        time(),
        |_| true,
    );
    assert_eq!(report.status(), RunStatus::OutcomeUnknown);
    let uuid = report.operations[0].uuid.as_deref().unwrap();

    let mut script = case.script();
    script.observe().observe().send(Effect::Reject);
    let report = case.run(
        (0..2).flat_map(|_| notion()).collect(),
        script,
        time(),
        |_| true,
    );
    assert_eq!(report.status(), RunStatus::OutcomeUnknown);
    assert_eq!(report.counts().rejected, 0);
    assert_eq!(
        case.read().intent(uuid).unwrap().state(),
        IntentState::Unknown
    );
    let remote = case.remote.lock().unwrap();
    assert_eq!(remote.tasks.len(), 2);
    assert_eq!(remote.commands[2], remote.commands[3]);
}

#[test]
fn unknown_scalar_update_checks_both_before_and_after_and_replays_exactly() {
    for effect in [Effect::DropBeforeApply, Effect::DropAfterApply] {
        let case = Scenario::new();
        case.seed_binding("変更前", None, None);
        let mut script = case.script();
        script.observe().observe().send(effect);
        let first = case.run(sources(2, "変更後"), script, time(), |_| true);
        assert_eq!(first.status(), RunStatus::OutcomeUnknown);
        let mut script = case.script();
        script
            .observe()
            .observe()
            .send(Effect::Success)
            .readback(TASK_PATH)
            .observe();
        let recovered = case.run(sources(3, "変更後"), script, time(), |_| true);
        assert_eq!(recovered.counts().recovered, 1);
        assert_eq!(recovered.counts().confirmed, 1);
        assert_eq!(
            case.read()
                .binding(PAGE_A)
                .unwrap()
                .unwrap()
                .managed
                .content
                .as_deref(),
            Some("変更後")
        );
        let remote = case.remote.lock().unwrap();
        assert_eq!(remote.tasks.len(), 1);
        assert_eq!(remote.commands[0], remote.commands[1]);
    }
}

#[test]
fn observed_after_values_of_unknown_label_update_do_not_acquire_ownership() {
    let case = Scenario::new();
    case.seed_binding("【旧】課題", Some("旧"), None);
    let notion = || {
        snapshot::sync_snapshot(
            vec![snapshot::sync_assignment(PAGE_A, "課題", false, None)],
            Some("新"),
        )
    };
    let mut script = case.script();
    script.observe().observe().send(Effect::DropAfterApply);
    let first = case.run(
        (0..2).flat_map(|_| notion()).collect(),
        script,
        time(),
        |_| true,
    );
    assert_eq!(first.status(), RunStatus::OutcomeUnknown);
    let mut script = case.script();
    script.observe();
    let held = case.run(notion(), script, time(), |_| panic!("ownership uncertain"));
    assert_eq!(
        held.operations[0].status,
        OperationStatus::Deferred(RecoveryHold::AfterObservedWithoutReceipt)
    );
    assert_eq!(
        case.read().binding(PAGE_A).unwrap().unwrap().managed.labels,
        Some(BTreeSet::from(["旧".into()]))
    );
    assert_eq!(case.remote.lock().unwrap().commands.len(), 1);
}

#[test]
fn prepared_update_with_changed_expected_value_stays_unsent() {
    let case = Scenario::new();
    case.seed_binding("最初", None, None);
    let writer = case.writer();
    let uuid = "00000000-0000-4000-8000-000000000031";
    writer
        .prepare(
            PAGE_A,
            uuid,
            IntentOperation::Update {
                task_id: TASK.into(),
                changes: Box::new(crate::todoist_sync::UpdateFields {
                    content: Some(Change {
                        before: "最初".into(),
                        after: "更新".into(),
                    }),
                    ..Default::default()
                }),
            },
            time(),
        )
        .unwrap();
    drop(writer);
    case.remote.lock().unwrap().tasks.get_mut(TASK).unwrap()["content"] = json!("手動変更");
    let mut script = case.script();
    script.observe();
    let held = case.run(source("更新"), script, time(), |_| {
        panic!("precondition failed")
    });
    assert_eq!(
        held.operations[0].status,
        OperationStatus::Deferred(RecoveryHold::TaskExpectationsDiffer)
    );
    assert_eq!(
        case.read().intent(uuid).unwrap().state(),
        IntentState::Prepared
    );
}

#[test]
fn after_recovery_new_plan_requires_its_own_approval() {
    let case = Scenario::new();
    let writer = case.writer();
    writer
        .prepare(
            PAGE_A,
            UUID,
            IntentOperation::Create {
                temp_id: TEMP.into(),
                fields: fields(PAGE_A, "課題"),
            },
            time(),
        )
        .unwrap();
    drop(writer);
    let mut script = case.script();
    script
        .observe()
        .observe()
        .send(Effect::Success)
        .readback(TASK_PATH)
        .observe();
    let mut proposals = Vec::new();
    let report = case.run(
        (0..3)
            .flat_map(|_| {
                snapshot::sync_snapshot(
                    vec![
                        snapshot::sync_assignment(PAGE_A, "課題", false, None),
                        snapshot::sync_assignment(MANUAL, "手動課題", false, None),
                    ],
                    None,
                )
            })
            .collect(),
        script,
        time(),
        |proposal| match proposal {
            ApplyProposal::Recovery { sends, .. } => {
                assert_eq!(sends[0].intent.uuid(), UUID);
                proposals.push("recovery");
                true
            }
            ApplyProposal::NewChanges(plan) => {
                assert_eq!(writes(plan).next().unwrap().page_id, MANUAL);
                proposals.push("new");
                false
            }
        },
    );
    assert_eq!(proposals, ["recovery", "new"]);
    assert_eq!(report.block, Some(RunBlock::ApprovalDenied));
    assert_eq!(report.counts().sent, 1);
    assert_eq!(report.counts().recovered, 1);
    assert!(case.read().binding(MANUAL).unwrap().is_none());
    assert_eq!(case.remote.lock().unwrap().tasks.len(), 1);
}

#[test]
fn a_removed_owned_label_is_not_reclaimed_when_reintroduced_manually() {
    let case = Scenario::new();
    case.seed_binding("課題", Some("旧"), None);
    case.remote.lock().unwrap().tasks.get_mut(TASK).unwrap()["labels"] = json!(["手動"]);
    let mut script = case.script();
    script.observe();
    let first = case.run(source("課題"), script, time(), |_| {
        panic!("no label command")
    });
    assert_eq!(first.counts().sent, 0);
    assert_eq!(
        case.read().binding(PAGE_A).unwrap().unwrap().managed.labels,
        Some(BTreeSet::new())
    );

    case.remote.lock().unwrap().tasks.get_mut(TASK).unwrap()["labels"] = json!(["手動", "旧"]);
    let mut script = case.script();
    script
        .observe()
        .observe()
        .send(Effect::Success)
        .readback(TASK_PATH);
    let second = case.run(sources(2, "更新"), script, time(), |_| true);
    assert_eq!(second.counts().confirmed, 1);
    let remote = case.remote.lock().unwrap();
    assert_eq!(
        remote.commands[0]["args"],
        json!({"id":TASK,"content":"更新"})
    );
    assert_eq!(remote.tasks[TASK]["labels"], json!(["手動", "旧"]));
}

#[test]
fn first_managed_description_appends_to_the_users_text() {
    let case = Scenario::new();
    let mut task = todoist_mock::task(TASK, Value::Null);
    task["content"] = json!("課題");
    task["labels"] = json!([]);
    task["description"] = json!("手動の説明");
    case.writer()
        .link_verified(
            PAGE_A,
            &serde_json::from_value(task.clone()).unwrap(),
            time(),
        )
        .unwrap();
    case.remote.lock().unwrap().tasks.insert(TASK.into(), task);
    let mut script = case.script();
    script
        .observe()
        .observe()
        .send(Effect::Success)
        .readback(TASK_PATH);
    let report = case.run(sources(2, "課題"), script, time(), |_| true);
    assert_eq!(report.counts().confirmed, 1);
    let remote = case.remote.lock().unwrap();
    assert_eq!(
        remote.commands[0]["args"],
        json!({"id":TASK,"description":format!("手動の説明\n\n{}",link(PAGE_A))})
    );
    assert_eq!(
        case.read()
            .binding(PAGE_A)
            .unwrap()
            .unwrap()
            .managed
            .description_line,
        Some(Some(link(PAGE_A)))
    );
}

#[test]
fn reviewed_preview_is_read_only_and_hash_is_stable_across_input_order_and_time() {
    let mut case = Scenario::new();
    case.seed_binding("課題", Some("外れたラベル"), None);
    case.remote.lock().unwrap().tasks.get_mut(TASK).unwrap()["labels"] = json!([]);
    let database = case
        .directory
        .path()
        .join(crate::todoist_sync::state::DATABASE_NAME);
    let before = std::fs::read(&database).unwrap();
    let rows = vec![
        snapshot::sync_assignment(PAGE_A, "更新", false, None),
        snapshot::sync_assignment(MANUAL, "手動課題", false, None),
    ];
    let mut script = case.script();
    script.observe();
    let a = case.with_clients(
        snapshot::sync_snapshot(rows.clone(), None),
        script,
        |input| reviewed::preview_at(&input, time()).unwrap(),
    );
    let mut script = case.script();
    script.observe();
    let b = case.with_clients(
        snapshot::sync_snapshot(rows.iter().rev().cloned().collect(), None),
        script,
        |input| reviewed::preview_at(&input, time() + TimeDelta::days(1)).unwrap(),
    );
    assert_eq!(a.hash, b.hash);
    assert_eq!(a.phase, PreviewPhase::NewChanges);
    assert_eq!(a.plan.counts.update, 1);
    assert_eq!(a.plan.counts.create, 1);
    assert_eq!(std::fs::read(&database).unwrap(), before);
    assert_eq!(
        case.read().binding(PAGE_A).unwrap().unwrap().managed.labels,
        Some(BTreeSet::from(["外れたラベル".into()]))
    );
    assert!(case.remote.lock().unwrap().commands.is_empty());

    case.limits.update += 1;
    let mut script = case.script();
    script.observe();
    let changed = case.with_clients(snapshot::sync_snapshot(rows, None), script, |input| {
        reviewed::preview_at(&input, time()).unwrap()
    });
    assert_ne!(changed.hash, a.hash);
}

#[test]
fn reviewed_hash_mismatch_precedes_readback_and_any_local_ownership_changes() {
    let case = Scenario::new();
    case.seed_binding("既存課題", Some("旧"), None);
    case.remote.lock().unwrap().tasks.get_mut(TASK).unwrap()["labels"] = json!([]);
    let uuid = "00000000-0000-4000-8000-000000000051";
    let temp = "00000000-0000-4000-8000-000000000052";
    let writer = case.writer();
    writer
        .prepare(
            MANUAL,
            uuid,
            IntentOperation::Create {
                temp_id: temp.into(),
                fields: fields(MANUAL, "手動課題"),
            },
            time(),
        )
        .unwrap();
    writer.mark_possible_send(uuid, time()).unwrap();
    writer
        .record_remote_success(
            &CommandResult {
                uuid: uuid.into(),
                outcome: CommandOutcome::Created {
                    task_id: "TaskB".into(),
                },
            },
            time(),
        )
        .unwrap();
    drop(writer);
    let database = case
        .directory
        .path()
        .join(crate::todoist_sync::state::DATABASE_NAME);
    let before = std::fs::read(&database).unwrap();
    let notion = || {
        snapshot::sync_snapshot(
            vec![
                snapshot::sync_assignment(PAGE_A, "既存課題", false, None),
                snapshot::sync_assignment(MANUAL, "手動課題", false, None),
            ],
            None,
        )
    };
    let mut script = case.script();
    script.observe();
    let preview = case.with_clients(notion(), script, |input| {
        reviewed::preview_at(&input, time()).unwrap()
    });
    assert_eq!(preview.phase, PreviewPhase::Recovery);
    assert_eq!(preview.recovery[0].decision, RecoveryDecision::Readback);
    assert_eq!(std::fs::read(&database).unwrap(), before);
    let wrong = PlanHash::parse(&format!("todoist-v1:{}", "00".repeat(32))).unwrap();
    let mut script = case.script();
    script.observe();
    let report = case.with_clients(notion(), script, |input| {
        reviewed::apply_reviewed_at(
            input,
            &wrong,
            |_, _| panic!("hash gate must run first"),
            &|| time(),
        )
    });
    assert_eq!(report.block, Some(RunBlock::PlanHashMismatch));
    assert_eq!(report.counts().sent, 0);
    assert_eq!(std::fs::read(&database).unwrap(), before);
    assert_eq!(
        case.read().intent(uuid).unwrap().state(),
        IntentState::RemoteSucceeded
    );
    assert!(
        case.read()
            .binding(MANUAL)
            .unwrap()
            .unwrap()
            .managed
            .content
            .is_none()
    );
    assert!(case.remote.lock().unwrap().requests.is_empty());
}

#[test]
fn reviewed_recovery_needs_approval_and_cannot_apply_the_background_plan() {
    let mut case = Scenario::new();
    let writer = case.writer();
    writer
        .prepare(
            PAGE_A,
            UUID,
            IntentOperation::Create {
                temp_id: TEMP.into(),
                fields: fields(PAGE_A, "課題"),
            },
            time(),
        )
        .unwrap();
    writer.mark_possible_send(UUID, time()).unwrap();
    writer.mark_unknown(UUID).unwrap();
    drop(writer);
    let notion = || {
        snapshot::sync_snapshot(
            vec![
                snapshot::sync_assignment(PAGE_A, "課題", false, None),
                snapshot::sync_assignment(MANUAL, "手動課題", false, None),
            ],
            None,
        )
    };
    let mut script = case.script();
    script.observe();
    let plan = case.with_clients(notion(), script, |input| {
        reviewed::preview_at(&input, time()).unwrap()
    });
    assert_eq!(plan.phase, PreviewPhase::Recovery);
    assert_eq!(
        plan.recovery[0].decision,
        RecoveryDecision::Send(ChangeKind::Create)
    );
    let mut script = case.script();
    script.observe();
    let denied = case.with_clients(notion(), script, |input| {
        reviewed::apply_reviewed_at(
            input,
            &plan.hash,
            |_, proposal| {
                assert!(matches!(proposal, ApplyProposal::Recovery { .. }));
                false
            },
            &|| time(),
        )
    });
    assert_eq!(denied.block, Some(RunBlock::ApprovalDenied));
    assert_eq!(denied.counts().sent, 0);
    assert_eq!(
        case.read().intent(UUID).unwrap().state(),
        IntentState::Unknown
    );

    case.limits.create = 0;
    let mut script = case.script();
    script.observe();
    let blocked = case.with_clients(notion(), script, |input| {
        reviewed::preview_at(&input, time()).unwrap()
    });
    assert!(matches!(
        blocked.exceeded_limits.as_slice(),
        [ExceededLimit::Create {
            planned: 1,
            limit: 0
        }]
    ));
    let mut script = case.script();
    script.observe();
    let report = case.with_clients(notion(), script, |input| {
        reviewed::apply_reviewed_at(input, &blocked.hash, |_, _| panic!("over limit"), &|| {
            time()
        })
    });
    assert_eq!(report.counts().sent, 0);
    assert_ne!(plan.hash, blocked.hash);

    case.limits.create = 5;
    let mut script = case.script();
    script
        .observe()
        .observe()
        .send(Effect::Success)
        .readback(TASK_PATH);
    let mut requests = notion();
    requests.extend(notion());
    let report = case.with_clients(requests, script, |input| reviewed::apply_reviewed_at(
        input, &plan.hash, |_, proposal| {
            assert!(matches!(proposal, ApplyProposal::Recovery { sends, .. } if sends[0].intent.uuid() == UUID));
            true
        }, &|| time(),
    ));
    assert_eq!(report.counts().recovered, 1);
    assert_eq!(report.counts().sent, 1);
    assert!(report.repreview_required);
    assert_eq!(case.remote.lock().unwrap().commands[0]["temp_id"], TEMP);
    assert!(case.read().binding(MANUAL).unwrap().is_none());
    let mut script = case.script();
    script.observe();
    let fresh = case.with_clients(notion(), script, |input| {
        reviewed::preview_at(&input, time()).unwrap()
    });
    assert_eq!(fresh.phase, PreviewPhase::NewChanges);
    assert_ne!(fresh.hash, plan.hash);
}

#[test]
fn reviewed_matching_hash_applies_and_mismatched_source_sends_nothing() {
    let case = Scenario::new();
    let mut script = case.script();
    script.observe();
    let preview = case.with_clients(source("課題"), script, |input| {
        reviewed::preview_at(&input, time()).unwrap()
    });
    let mut script = case.script();
    script.observe();
    let report = case.with_clients(source("別の課題"), script, |input| {
        reviewed::apply_reviewed_at(
            input,
            &preview.hash,
            |_, _| panic!("changed title"),
            &|| time(),
        )
    });
    assert_eq!(report.block, Some(RunBlock::PlanHashMismatch));
    assert!(case.read().pending_intents().unwrap().is_empty());

    let mut script = case.script();
    script
        .observe()
        .observe()
        .send(Effect::Success)
        .readback(TASK_PATH);
    let report = case.with_clients(sources(2, "課題"), script, |input| {
        reviewed::apply_reviewed_at(
            input,
            &preview.hash,
            |_, proposal| matches!(proposal, ApplyProposal::NewChanges(_)),
            &|| time(),
        )
    });
    assert_eq!(report.counts().confirmed, 1);
    let mut script = case.script();
    script.observe();
    let fresh = case.with_clients(source("課題"), script, |input| {
        reviewed::preview_at(&input, time()).unwrap()
    });
    assert_eq!(fresh.plan.counts.create, 0);
    assert_eq!(fresh.plan.counts.update, 0);
    assert_ne!(fresh.hash, preview.hash);
}

#[test]
fn reviewed_preview_does_not_return_a_hash_on_incomplete_acquisition_and_detects_writer_contention()
{
    let case = Scenario::new();
    let mut script = case.script();
    script.account(ACCOUNT);
    script.exchanges.push(todoist_mock::reply(
        "GET",
        PROJECT_PATH,
        todoist_mock::project(),
    ));
    script
        .exchanges
        .push(todoist_mock::reply("GET", TASKS, json!({"results":[]})));
    let result = case.with_clients(source("課題"), script, |input| {
        reviewed::preview_at(&input, time())
    });
    assert!(matches!(
        result,
        Err(RunBlock::Todoist(TodoistError::InvalidResponse))
    ));
    let _writer = case.writer();
    let hash = PlanHash::parse(&format!("todoist-v1:{}", "00".repeat(32))).unwrap();
    let report = case.with_clients(vec![], case.script(), |input| {
        reviewed::apply_reviewed_at(input, &hash, |_, _| panic!("writer unavailable"), &|| {
            time()
        })
    });
    assert_eq!(report.status(), RunStatus::Busy);
    // Preview remains available during the same writer's lifetime.
    let mut script = case.script();
    script.observe();
    assert!(
        case.with_clients(source("課題"), script, |input| reviewed::preview_at(
            &input,
            time()
        ))
        .is_ok()
    );
}

#[test]
fn reviewed_pending_state_and_replay_expiration_change_the_hash_without_mutation() {
    let case = Scenario::new();
    let writer = case.writer();
    writer
        .prepare(
            PAGE_A,
            UUID,
            IntentOperation::Create {
                temp_id: TEMP.into(),
                fields: fields(PAGE_A, "課題"),
            },
            time(),
        )
        .unwrap();
    drop(writer);
    let mut script = case.script();
    script.observe();
    let prepared = case.with_clients(source("課題"), script, |input| {
        reviewed::preview_at(&input, time()).unwrap()
    });
    let writer = case.writer();
    writer.mark_possible_send(UUID, time()).unwrap();
    drop(writer);
    let mut script = case.script();
    script.observe();
    let now = case.with_clients(source("課題"), script, |input| {
        reviewed::preview_at(&input, time()).unwrap()
    });
    assert_ne!(prepared.hash, now.hash);
    let mut script = case.script();
    script.observe();
    let later = case.with_clients(source("課題"), script, |input| {
        reviewed::preview_at(&input, time() + TimeDelta::days(13)).unwrap()
    });
    assert_ne!(now.hash, later.hash);
    assert_eq!(
        later.recovery[0].decision,
        RecoveryDecision::Hold(RecoveryHold::ReplayExpired)
    );
    assert_eq!(
        case.read().intent(UUID).unwrap().state(),
        IntentState::MayHaveSent
    );
}
