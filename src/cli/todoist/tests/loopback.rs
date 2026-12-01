use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use super::journal::{database, interrupt_sql, journal_path};
use super::*;

mod contention;
mod counts;
mod migration;
mod rate_limits;

const A: &str = "00000000-0000-4000-8000-000000000001";
const C: &str = "00000000-0000-4000-8000-000000000003";
const DB: &str = "00000000-0000-4000-8000-000000000002";
const C_DB: &str = "00000000-0000-4000-8000-000000000004";
const PAGE: &str = "00000000-0000-4000-8000-000000000005";
const OTHER_PAGE: &str = "00000000-0000-4000-8000-000000000006";
const NOTION_TOKEN: &str = "synthetic-reader-fixture-token";
const WRITER_TOKEN: &str = "synthetic-completion-writer-fixture-token";
const TODOIST_TOKEN: &str = "synthetic-todoist-fixture-token";

#[derive(Default)]
struct Remote {
    title: Option<String>,
    project_public: bool,
    task: Option<Value>,
    commands: Vec<Value>,
    receipt: Option<Value>,
    lose_first_receipt: bool,
    notion_done: bool,
    reader_mismatch: bool,
    writer_mismatch: bool,
    extra_title: Option<String>,
    edit_after_add: bool,
    /// Every received request as (method, path).
    requests: Vec<(String, String)>,
    failing: Vec<Failing>,
}

/// Answer matching requests with an error instead.
struct Failing {
    /// A part of the path, or "commands" for a `/sync` command post.
    path: String,
    status: u16,
    retry_after: Option<String>,
    body: String,
    /// Matching requests answered normally first.
    skip: usize,
    count: usize,
}

struct Bridge {
    remote: Arc<Mutex<Remote>>,
    address: std::net::SocketAddr,
    done: mpsc::Sender<()>,
    worker: thread::JoinHandle<()>,
}

impl Bridge {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (done, stop) = mpsc::channel();
        let remote = Arc::new(Mutex::new(Remote::default()));
        let state = remote.clone();
        let worker = thread::spawn(move || {
            loop {
                match listener.accept() {
                    Ok((mut connection, _)) => {
                        connection.set_nonblocking(false).unwrap();
                        state.lock().unwrap().respond(&mut connection);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if !matches!(
                            stop.recv_timeout(Duration::from_millis(2)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        ) {
                            break;
                        }
                    }
                    Err(error) => panic!("loopback fixture accept failed: {error}"),
                }
            }
        });
        Self {
            remote,
            address,
            done,
            worker,
        }
    }

    fn clients(&self, _: &Settings) -> Result<Clients, Failure> {
        Ok(Clients {
            notion: NotionClient::for_assignment_read_fixture(
                self.address,
                NOTION_TOKEN,
                Duration::from_secs(2),
            )
            .unwrap(),
            todoist: TodoistClient::for_mock(self.address, TODOIST_TOKEN, Duration::from_secs(2))
                .unwrap(),
        })
    }

    fn writer(&self, _: &Settings) -> Result<NotionClient, Failure> {
        Ok(NotionClient::for_assignment_read_fixture(
            self.address,
            WRITER_TOKEN,
            Duration::from_secs(2),
        )
        .unwrap())
    }

    fn finish(self) {
        self.done.send(()).unwrap();
        self.worker.join().unwrap();
    }
}

impl Remote {
    fn respond(&mut self, stream: &mut TcpStream) {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(&mut *stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut words = line.split_whitespace();
        let method = words.next().unwrap();
        let url =
            reqwest::Url::parse(&format!("http://127.0.0.1{}", words.next().unwrap())).unwrap();
        let (mut length, mut auth) = (0, String::new());
        loop {
            let mut header = String::new();
            assert_ne!(reader.read_line(&mut header).unwrap(), 0);
            if header == "\r\n" {
                break;
            }
            let (key, value) = header.split_once(':').unwrap();
            match key.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap(),
                "authorization" => auth = value.trim().to_owned(),
                _ => {}
            }
        }
        let mut bytes = vec![0; length];
        reader.read_exact(&mut bytes).unwrap();
        self.requests.push((method.into(), url.path().into()));
        let commands = bytes.starts_with(b"commands=");
        if let Some(failing) = self.failing.iter_mut().find(|failing| {
            failing.count > 0
                && if failing.path == "commands" {
                    commands
                } else {
                    url.path().contains(&failing.path)
                }
        }) && !failing.take_skip()
        {
            failing.count -= 1;
            let delay = failing
                .retry_after
                .as_ref()
                .map_or(String::new(), |value| format!("Retry-After: {value}\r\n"));
            write!(
                stream,
                "HTTP/1.1 {} Mock\r\nConnection: close\r\n{delay}Content-Length: {}\r\n\r\n{}",
                failing.status,
                failing.body.len(),
                failing.body
            )
            .unwrap();
            return;
        }
        let response = if url.path().starts_with("/v1/") {
            let writer = auth == format!("Bearer {WRITER_TOKEN}");
            if writer {
                assert_eq!((method, url.path()), ("GET", "/v1/users/me"));
            } else {
                assert_eq!(auth, format!("Bearer {NOTION_TOKEN}"));
            }
            let prop = |id: &str, kind: &str, value: Value| json!({"id":id,"type":kind,kind:value});
            let page = |id: &str, title: &str, done: bool| {
                json!({
                    "object":"page","id":id,"in_trash":false,"url":format!("https://www.notion.so/{id}"),
                    "last_edited_time":"2026-11-28T00:00:00Z","parent":{"type":"data_source_id","data_source_id":A,"database_id":DB},
                    "properties":{
                        "title":prop("title","title",json!([{"type":"text","text":{"content":title}}])),
                        "due":prop("due","date",Value::Null),
                        "course":{"id":"course","type":"relation","relation":[],"has_more":false},
                        "url":prop("url","url",json!("https://example.invalid/?synthetic-private-url")),
                        "sync":prop("sync","rich_text",json!([])), "source":prop("source","select",Value::Null),
                        "status":prop("status","status",json!({"id":if done {"done"} else {"todo"},"name":"status"})),
                        "priority":prop("priority","select",Value::Null),
                        "notes":prop("notes","rich_text",json!([{"type":"text","text":{"content":"synthetic-private-note"}}])),
                    }
                })
            };
            match (method, url.path()) {
                ("GET", "/v1/users/me") => {
                    let expected = if writer {
                        if self.writer_mismatch { READER } else { WRITER }
                    } else if self.reader_mismatch {
                        WRITER
                    } else {
                        READER
                    };
                    json!({"object":"user","type":"bot","id":expected,"bot":{"owner":{"type":"workspace","workspace":true}}})
                }
                ("GET", path) if path == format!("/v1/data_sources/{A}") => data_source(
                    A,
                    DB,
                    json!({
                        "title":prop("title","title",json!({})),
                        "due":prop("due","date",json!({})),
                        "course":prop("course","relation",json!({"data_source_id":C,"database_id":C_DB,"type":"single_property","single_property":{}})),
                        "url":prop("url","url",json!({})),
                        "sync":prop("sync","rich_text",json!({})),
                        "source":prop("source","select",json!({"options":[{"id":"manual","name":"Manual"}]})),
                        "status":prop("status","status",json!({"options":[{"id":"todo","name":"Todo"},{"id":"done","name":"Done"}]})),
                        "priority":prop("priority","select",json!({"options":[{"id":"high","name":"High"}]})),
                        "notes":prop("notes","rich_text",json!({})),
                    }),
                ),
                ("GET", path) if path == format!("/v1/data_sources/{C}") => {
                    data_source(C, C_DB, json!({"name":prop("title","title",json!({}))}))
                }
                ("GET", path) if path == format!("/v1/pages/{PAGE}") => page(
                    PAGE,
                    self.title.as_deref().unwrap_or("合成課題"),
                    self.notion_done,
                ),
                ("POST", path) if path == format!("/v1/data_sources/{A}/query") => {
                    let mut pages = vec![page(
                        PAGE,
                        self.title.as_deref().unwrap_or("合成課題"),
                        self.notion_done,
                    )];
                    if let Some(title) = &self.extra_title {
                        pages.push(page(OTHER_PAGE, title, false));
                    }
                    json!({"object":"list","results":pages,"has_more":false,"next_cursor":null})
                }
                _ => panic!("unexpected Notion method or path"),
            }
        } else {
            assert_eq!(auth, format!("Bearer {TODOIST_TOKEN}"));
            match (method, url.path()) {
                ("GET", "/api/v1/projects/SyntheticProject") => json!({
                    "id":"SyntheticProject","is_archived":false,"is_deleted":false,"is_frozen":false,
                    "is_shared":false,"inbox_project":false,"public_key":"synthetic-project-invitation",
                    "public_access":self.project_public,
                    "access":{"visibility":if self.project_public {"public"} else {"restricted"}}
                }),
                ("GET", "/api/v1/tasks") => {
                    assert!(
                        url.query_pairs()
                            .any(|(key, value)| key == "project_id" && value == "SyntheticProject")
                    );
                    json!({"results":self.task.iter().filter(|task| task["checked"] != true).collect::<Vec<_>>(),"next_cursor":null})
                }
                ("GET", "/api/v1/tasks/SyntheticTask") => self.task.as_ref().unwrap().clone(),
                ("POST", "/api/v1/sync") => {
                    let form = reqwest::Url::parse(&format!(
                        "http://127.0.0.1/?{}",
                        String::from_utf8(bytes).unwrap()
                    ))
                    .unwrap();
                    let form = form.query_pairs().into_owned().collect::<BTreeMap<_, _>>();
                    if let Some(commands) = form.get("commands") {
                        let commands: Vec<Value> = serde_json::from_str(commands).unwrap();
                        assert_eq!(commands.len(), 1);
                        let command = &commands[0];
                        if command["type"] == "item_complete" {
                            assert_eq!(command["args"]["id"], "SyntheticTask");
                            self.commands.push(command.clone());
                            let task = self.task.as_mut().unwrap();
                            task["checked"] = json!(true);
                            task["completed_at"] = json!(chrono::Utc::now());
                            let uuid = command["uuid"].as_str().unwrap();
                            json!({"sync_status":{uuid:"ok"}})
                        } else if command["type"] == "item_update" {
                            assert_eq!(command["args"]["id"], "SyntheticTask");
                            self.commands.push(command.clone());
                            self.task.as_mut().unwrap()["content"] =
                                command["args"]["content"].clone();
                            let uuid = command["uuid"].as_str().unwrap();
                            json!({"sync_status":{uuid:"ok"}})
                        } else if let Some(receipt) = &self.receipt {
                            assert_eq!(command["type"], "item_add");
                            assert_eq!(self.commands[0], *command);
                            self.commands.push(command.clone());
                            receipt.clone()
                        } else {
                            assert_eq!(command["type"], "item_add");
                            assert_eq!(command["args"]["project_id"], "SyntheticProject");
                            self.commands.push(command.clone());
                            let uuid = command["uuid"].as_str().unwrap();
                            let temp = command["temp_id"].as_str().unwrap();
                            self.task = Some(json!({
                                "id":"SyntheticTask","user_id":"SyntheticAccount","project_id":"SyntheticProject",
                                "content":command["args"]["content"],"description":command["args"]["description"],
                                "labels":command["args"]["labels"],"due":null,"priority":1,"checked":false,
                                "is_deleted":false,"parent_id":null,"section_id":null,"updated_at":null,"completed_at":null
                            }));
                            let receipt = json!({"sync_status":{uuid:"ok"},"temp_id_mapping":{temp:"SyntheticTask"}});
                            self.receipt = Some(receipt.clone());
                            if self.edit_after_add {
                                self.extra_title = Some("途中で外部変更".into());
                            }
                            if self.lose_first_receipt {
                                return;
                            }
                            receipt
                        }
                    } else {
                        assert_eq!(form["resource_types"], r#"["user"]"#);
                        json!({"user":{"id":"SyntheticAccount"}})
                    }
                }
                _ => panic!("unexpected Todoist method or path"),
            }
        };
        let response = response.to_string();
        write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\nContent-Type: application/json\r\n\r\n{}", response.len(), response).unwrap();
    }
}

impl Failing {
    fn take_skip(&mut self) -> bool {
        let skipped = self.skip > 0;
        self.skip = self.skip.saturating_sub(1);
        skipped
    }
}

fn data_source(id: &str, database: &str, properties: Value) -> Value {
    json!({"object":"data_source","id":id,"in_trash":false,"parent":{"type":"database_id","database_id":database},"properties":properties})
}

#[test]
fn cli_recovery_respects_approval_and_ignores_background_limits_only_for_recovery() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    use assignment_manager::{
        todoist::{CommandOutcome, CommandResult},
        todoist_sync::{CreateFields, state::IntentState},
    };

    const ABSENT_PAGE: &str = "00000000-0000-4000-8000-000000000007";
    const UUID: &str = "00000000-0000-4000-8000-000000000083";
    const TEMP: &str = "00000000-0000-4000-8000-000000000084";
    for readback in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut json = config_json();
        json["limits"]["create"] = json!(if readback { 1 } else { 2 });
        let config = settings(&temp.path().join("synthetic.json"), &json);
        let bridge = Bridge::start();
        let clients = |config: &Settings| bridge.clients(config);
        run(Action::Initialize, &config, clients, no_prompt).unwrap();
        bridge.remote.lock().unwrap().extra_title = Some("正常な追加課題".into());
        let link = format!(
            "[Notionで開く](https://www.notion.so/{})",
            ABSENT_PAGE.replace('-', "")
        );
        let title = "保留中の課題";
        let now = chrono::Utc::now();
        {
            let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
            writer
                .prepare(
                    ABSENT_PAGE,
                    UUID,
                    IntentOperation::Create {
                        temp_id: TEMP.into(),
                        fields: CreateFields {
                            content: title.into(),
                            due: None,
                            priority: None,
                            description: link.clone(),
                            labels: Default::default(),
                        },
                    },
                    now,
                )
                .unwrap();
            writer.mark_possible_send(UUID, now).unwrap();
            if readback {
                writer
                    .record_remote_success(
                        &CommandResult {
                            uuid: UUID.into(),
                            outcome: CommandOutcome::Created {
                                task_id: "SyntheticTask".into(),
                            },
                        },
                        now,
                    )
                    .unwrap();
                bridge.remote.lock().unwrap().task = Some(json!({
                    "id":"SyntheticTask","user_id":"SyntheticAccount","project_id":"SyntheticProject",
                    "content":title,"description":link,"labels":[],"priority":1,"due":null,
                    "checked":false,"is_deleted":false,"parent_id":null,"section_id":null,
                    "updated_at":null,"completed_at":null,
                }));
            } else {
                writer.mark_unknown(UUID).unwrap();
            }
        }
        let before = std::fs::read(database(&config)).unwrap();
        let preview = || {
            run(Action::DryRun { detail: true }, &config, clients, no_prompt)
                .unwrap()
                .1
        };
        let initial = preview();
        assert_eq!(initial["phase"], "recovery");
        assert_eq!(initial["can_apply"], false);
        assert_eq!(
            initial["plan_counts"]["create"],
            if readback { 2 } else { 0 }
        );
        assert_eq!(initial["plan_counts"]["recover"], 1);
        assert_eq!(initial["recovery_sends"], 0);
        assert_eq!(initial["recovery_metadata_limit_errors"], json!([]));
        let hash = IntegratedPlanHash::parse(initial["plan_hash"].as_str().unwrap()).unwrap();
        if readback {
            assert_eq!(initial["selected_recovery"], ABSENT_PAGE);
            assert_eq!(
                initial["recovery"][ABSENT_PAGE],
                json!({"Metadata":"readback"})
            );
            assert_eq!(
                initial["metadata_limit_errors"].as_array().unwrap().len(),
                1
            );
            assert_eq!(initial["required_approvals"], json!(["metadata_recovery"]));
            assert_eq!(initial["missing_approvals"], json!(["metadata_recovery"]));
            let (exit, report) =
                run(Action::Recover(hash.clone()), &config, clients, no_prompt).unwrap();
            assert_eq!(exit, 2);
            assert_eq!(report["error"], "approval_missing");
            assert_eq!(std::fs::read(database(&config)).unwrap(), before);
            run(
                Action::Enable(ApprovalScope::MetadataRecovery),
                &config,
                clients,
                |_| true,
            )
            .unwrap();
            let reviewed = preview();
            assert_eq!(reviewed["plan_hash"], initial["plan_hash"]);
            assert_eq!(reviewed["can_apply"], true);
            assert_eq!(reviewed["missing_approvals"], json!([]));
            assert_eq!(
                reviewed["metadata_limit_errors"],
                initial["metadata_limit_errors"]
            );
            bridge.remote.lock().unwrap().task.as_mut().unwrap()["content"] = json!("変更済み");
            let unobserved = preview();
            assert!(unobserved["selected_recovery"].is_null());
            assert_eq!(unobserved["can_apply"], false);
            for action in [Action::Apply(hash.clone()), Action::Recover(hash.clone())] {
                let (exit, report) = run(action, &config, clients, no_prompt).unwrap();
                assert_eq!(exit, 2);
                assert_eq!(report["error"], "plan_hash_mismatch");
            }
            assert_eq!(std::fs::read(database(&config)).unwrap(), before);
            bridge.remote.lock().unwrap().task.as_mut().unwrap()["content"] = json!(title);
            let (exit, report) =
                run(Action::Recover(hash.clone()), &config, clients, no_prompt).unwrap();
            assert_eq!(exit, 0, "{report}");
            assert_eq!(report["counts"]["recovered"], 1);
            assert_eq!(report["repreview_required"], true);
            let store = StateStore::open_read_only(&config.directory, &config.target).unwrap();
            assert_eq!(store.intent(UUID).unwrap().state(), IntentState::Confirmed);
            assert_eq!(store.summary().unwrap().pending(), 0);
            drop(store);
            let new_writes = preview();
            assert_eq!(new_writes["phase"], "new_writes");
            assert_eq!(new_writes["can_apply"], false);
            let current =
                IntegratedPlanHash::parse(new_writes["plan_hash"].as_str().unwrap()).unwrap();
            for action in [Action::Apply(hash.clone()), Action::Recover(hash)] {
                let (exit, report) = run(action, &config, clients, no_prompt).unwrap();
                assert_eq!(exit, 2);
                assert_eq!(report["error"], "plan_hash_mismatch");
            }
            let (exit, report) = run(Action::Apply(current), &config, clients, no_prompt).unwrap();
            assert_eq!(exit, 2);
            assert_eq!(report["error"], "limits_exceeded");
        } else {
            assert!(initial["selected_recovery"].is_null());
            assert_eq!(initial["isolation"]["creates_blocked"], true);
            for page in [PAGE, OTHER_PAGE] {
                assert_eq!(
                    initial["isolation"]["blocked_operations"][page]["operation"],
                    "create"
                );
                assert_eq!(
                    initial["isolation"]["blocked_operations"][page]["reason"],
                    "unconfirmed_create"
                );
            }
            assert_eq!(
                initial["recovery"][ABSENT_PAGE],
                json!({"Metadata":{"hold":"current_plan_differs"}})
            );
            assert_eq!(initial["metadata_limit_errors"], json!([]));
            assert_eq!(initial["required_approvals"], json!([]));
            assert_eq!(initial["missing_approvals"], json!([]));
            for _ in 0..3 {
                assert_eq!(preview()["plan_hash"], initial["plan_hash"]);
                for action in [Action::Apply(hash.clone()), Action::Recover(hash.clone())] {
                    let (exit, report) = run(action, &config, clients, no_prompt).unwrap();
                    assert_eq!(exit, 6);
                    assert_eq!(report["error"], "recovery_held");
                    assert!(
                        report["operations"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .filter(|entry| entry["page_id"] != ABSENT_PAGE)
                            .all(|entry| entry["status"] == "held")
                    );
                }
            }
            assert_eq!(std::fs::read(database(&config)).unwrap(), before);
            let store = StateStore::open_read_only(&config.directory, &config.target).unwrap();
            assert_eq!(store.intent(UUID).unwrap().state(), IntentState::Unknown);
        }
        assert!(bridge.remote.lock().unwrap().commands.is_empty());
        bridge.finish();
        temp.close().unwrap();
    }
}

#[test]
fn cli_hot_journal_create_recovery_requires_review_and_reuses_the_uuid() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    let bridge = Bridge::start();
    let clients = |config: &Settings| bridge.clients(config);
    run(Action::Initialize, &config, clients, no_prompt).unwrap();
    run(
        Action::Enable(ApprovalScope::MetadataWrite),
        &config,
        clients,
        |_| true,
    )
    .unwrap();
    let preview = || {
        let (_, review) = run(
            Action::DryRun { detail: false },
            &config,
            clients,
            no_prompt,
        )
        .unwrap();
        IntegratedPlanHash::parse(review["plan_hash"].as_str().unwrap()).unwrap()
    };
    let stale = preview();
    bridge.remote.lock().unwrap().lose_first_receipt = true;
    assert_eq!(
        run(Action::Apply(stale.clone()), &config, clients, no_prompt)
            .unwrap()
            .0,
        5
    );
    // Reproduce the durable state at the interrupted receipt transaction, before
    // the sender had a chance to mark a dropped response Unknown.
    rusqlite::Connection::open(database(&config))
        .unwrap()
        .execute(
            "UPDATE intents SET state='may_have_sent' WHERE state='unknown'",
            [],
        )
        .unwrap();
    let store = || StateStore::open_read_only(&config.directory, &config.target).unwrap();
    let pending = store().pending_intents().unwrap().pop().unwrap();
    let review = preview();
    let spill = || {
        interrupt_sql(
            &config,
            "INSERT INTO bindings (page_id, task_id, linked_at)
             SELECT page_id, 'SyntheticTask', first_possible_send_at FROM intents;
         UPDATE intents SET state='remote_succeeded', remote_task_id='SyntheticTask',
                            remote_success_at=first_possible_send_at;",
        )
    };

    spill();
    let (exit, refused) = run(Action::Apply(stale), &config, clients, no_prompt).unwrap();
    assert_eq!(
        (exit, refused["error"].as_str()),
        (2, Some("plan_hash_mismatch"))
    );
    assert!(!journal_path(&config).exists());
    assert!(store().binding(PAGE).unwrap().is_none());
    let restored = store().intent(pending.uuid()).unwrap();
    assert_eq!(
        restored.state(),
        assignment_manager::todoist_sync::state::IntentState::MayHaveSent
    );
    assert_eq!(restored.command_json(), pending.command_json());

    spill();
    let (exit, refused) =
        run(Action::Recover(review.clone()), &config, clients, no_prompt).unwrap();
    assert_eq!(
        (exit, refused["error"].as_str()),
        (2, Some("approval_missing"))
    );
    assert_eq!(refused["missing_approvals"], json!(["metadata_recovery"]));
    assert!(!journal_path(&config).exists());
    let original = bridge.remote.lock().unwrap().commands.clone();
    assert_eq!(original.len(), 1);
    assert_eq!(original[0]["uuid"], pending.uuid());
    assert_eq!(
        serde_json::from_str::<Vec<Value>>(pending.command_json()).unwrap(),
        original
    );

    run(
        Action::Enable(ApprovalScope::MetadataRecovery),
        &config,
        clients,
        |_| true,
    )
    .unwrap();
    spill();
    let (exit, recovered) = run(Action::Recover(review), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 0, "{recovered}");
    assert_eq!(recovered["counts"]["recovered"], 1);
    assert_eq!(recovered["repreview_required"], true);
    assert!(!journal_path(&config).exists());
    assert_eq!(
        store().binding(PAGE).unwrap().unwrap().task_id,
        "SyntheticTask"
    );
    assert!(store().pending_intents().unwrap().is_empty());
    assert_eq!(
        bridge.remote.lock().unwrap().commands,
        [original[0].clone(), original[0].clone()]
    );
    bridge.finish();
    temp.close().unwrap();
}

#[test]
fn cli_hot_journal_preserves_notion_receipt_before_loading_clients() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    use assignment_manager::todoist_sync::{
        completion::{Children, CompletionState, NotionCurrent, NotionObservation, Read},
        state::{CompletionApproval, CompletionOperation, CompletionReadback, IntentState},
    };
    use chrono::{TimeDelta, Utc};

    let temp = tempfile::tempdir().unwrap();
    let config = settings(
        &temp.path().join("synthetic.json"),
        &with_completion(config_json()),
    );
    let bridge = Bridge::start();
    create_bound(&bridge, &config);
    let now = Utc::now() + TimeDelta::seconds(1);
    {
        let mut remote = bridge.remote.lock().unwrap();
        remote.notion_done = true;
        let task = remote.task.as_mut().unwrap();
        task["checked"] = json!(true);
        task["completed_at"] = json!(now);
    }
    let detail = bridge
        .clients(&config)
        .unwrap()
        .todoist
        .task_detail(&config.target.todoist_project_id, "SyntheticTask")
        .unwrap();
    let readback = |at| CompletionReadback {
        target: &config.target,
        notion: NotionObservation {
            page_id: PAGE,
            current: NotionCurrent::Status {
                state: CompletionState::Incomplete,
                option_id: "todo",
            },
        },
        notion_observed_at: at,
        todoist_task_id: "SyntheticTask",
        todoist_detail: Ok(&detail),
        todoist_detail_observed_at: at,
        todoist_active_entry: Read::Complete(None),
        todoist_active_observed_at: at,
        children: Children::VerifiedCompleteHierarchy,
        section_verified: true,
    };
    let uuid = "00000000-0000-4000-8000-000000000099";
    let receipt = now + TimeDelta::seconds(4);
    {
        let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
        // This CLI fixture stops before credentials. The integrated 5B-2
        // Notion fixture separately exercises the real PATCH and readback.
        writer
            .prepare_completion(
                uuid,
                CompletionOperation::ToNotion {
                    parent_database_id: DB.into(),
                    writer_bot_id: WRITER.into(),
                    property_id: "status".into(),
                    complete_option_id: "done".into(),
                },
                CompletionApproval {
                    version: 2,
                    plan_hash: "00".repeat(32),
                },
                readback(now),
                now + TimeDelta::seconds(1),
            )
            .unwrap();
        writer
            .mark_completion_possible_send(
                uuid,
                readback(now + TimeDelta::seconds(2)),
                now + TimeDelta::seconds(3),
            )
            .unwrap();
        writer.record_completion_success(uuid, receipt).unwrap();
    }
    interrupt_sql(&config, "UPDATE completion_intents SET state='confirmed', confirmed_at=remote_success_at;
        UPDATE completion_baselines SET evidence_json=json_set(evidence_json,
             '$.pair.notion', 'complete', '$.pair.todoist', 'complete', '$.notion_option_id', 'done',
             '$.todoist_completed_at', (SELECT json_extract(before_json, '$.todoist_completed_at') FROM completion_intents));");
    let (_, unavailable) = run(
        Action::Recover(hash()),
        &config,
        |_| Err(Failure::blocked("fixture_stop_before_credentials")),
        no_prompt,
    )
    .unwrap_err()
    .response();
    assert_eq!(unavailable["error"], "fixture_stop_before_credentials");
    assert!(!journal_path(&config).exists());
    let store = StateStore::open_read_only(&config.directory, &config.target).unwrap();
    assert_eq!(
        store
            .completion_baseline(PAGE)
            .unwrap()
            .unwrap()
            .as_plan_record()
            .state,
        CompletionState::Incomplete
    );
    let intent = store.completion_intent(uuid).unwrap();
    assert_eq!(intent.state(), IntentState::RemoteSucceeded);
    assert_eq!(intent.remote_success_at(), Some(receipt));
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 1);
    drop(store);
    bridge.finish();
    temp.close().unwrap();
}

#[test]
fn cli_loopback_initialization_approval_preview_apply_and_recovery() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let directory = tempfile::tempdir().unwrap();
    let config = settings(&directory.path().join("synthetic.json"), &config_json());
    let bridge = Bridge::start();
    let no_prompt = |_: &Settings| panic!("unexpected confirmation");
    let clients = |config: &Settings| bridge.clients(config);
    let local_only = |_: &Settings| panic!("unexpected credential read");
    bridge.remote.lock().unwrap().project_public = true;
    assert_eq!(
        run(Action::Initialize, &config, clients, no_prompt)
            .unwrap_err()
            .code,
        "ineligible_project"
    );
    bridge.remote.lock().unwrap().project_public = false;
    assert_eq!(
        run(Action::Initialize, &config, clients, no_prompt)
            .unwrap()
            .0,
        0
    );
    assert_eq!(
        run(Action::Initialize, &config, local_only, no_prompt)
            .unwrap_err()
            .code,
        "already_initialized"
    );
    let database = config
        .directory
        .join(assignment_manager::todoist_sync::state::DATABASE_NAME);
    let initial_database = std::fs::read(&database).unwrap();
    let (_, brief) = run(
        Action::DryRun { detail: false },
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    let (_, detail) = run(Action::DryRun { detail: true }, &config, clients, no_prompt).unwrap();
    assert_eq!(brief["plan_hash"], detail["plan_hash"]);
    assert!(brief.get("entries").is_none());
    assert_eq!(
        detail["entries"][0]["operation"]["create"]["content"],
        "合成課題"
    );
    let output = detail.to_string();
    for secret in [
        NOTION_TOKEN,
        TODOIST_TOKEN,
        "synthetic-private-note",
        "synthetic-private-url",
        "synthetic-project-invitation",
    ] {
        assert!(!output.contains(secret));
    }
    assert_eq!(std::fs::read(&database).unwrap(), initial_database);
    assert_eq!(
        approval::status(&config).unwrap()[&ApprovalScope::MetadataWrite],
        ApprovalStatus::Missing
    );
    std::fs::write(
        config.directory.join(approval::LEGACY_FILE),
        r#"{"version":1}"#,
    )
    .unwrap();
    let old_approval_hash =
        IntegratedPlanHash::parse(brief["plan_hash"].as_str().unwrap()).unwrap();
    let (exit, blocked) = run(
        Action::Apply(old_approval_hash),
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    assert_eq!(exit, 2);
    assert_eq!(blocked["error"], "approval_stale");
    assert_eq!(std::fs::read(&database).unwrap(), initial_database);
    assert!(bridge.remote.lock().unwrap().commands.is_empty());
    bridge.remote.lock().unwrap().project_public = true;
    assert_eq!(
        run(
            Action::Enable(ApprovalScope::MetadataWrite),
            &config,
            clients,
            no_prompt
        )
        .unwrap_err()
        .code,
        "ineligible_project"
    );
    bridge.remote.lock().unwrap().project_public = false;
    assert_eq!(
        run(
            Action::Enable(ApprovalScope::MetadataWrite),
            &config,
            clients,
            |_| false
        )
        .unwrap_err()
        .code,
        "confirmation_required"
    );
    assert_eq!(
        approval::status(&config).unwrap()[&ApprovalScope::MetadataWrite],
        ApprovalStatus::Stale
    );
    assert_eq!(
        run(
            Action::Enable(ApprovalScope::MetadataWrite),
            &config,
            clients,
            |_| true
        )
        .unwrap()
        .0,
        0
    );
    let hash = IntegratedPlanHash::parse(brief["plan_hash"].as_str().unwrap()).unwrap();
    bridge.remote.lock().unwrap().title = Some("プレビュー後の変更".into());
    let (exit, blocked) = run(Action::Apply(hash.clone()), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 2);
    assert_eq!(blocked["error"], "plan_hash_mismatch");
    assert_eq!(std::fs::read(&database).unwrap(), initial_database);
    assert!(bridge.remote.lock().unwrap().commands.is_empty());
    {
        let mut remote = bridge.remote.lock().unwrap();
        remote.title = None;
        remote.lose_first_receipt = true;
    }
    let (exit, unknown) = run(Action::Apply(hash), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 5);
    assert_eq!(unknown["counts"]["unknown"], 1);
    assert_eq!(
        run(Action::Status, &config, local_only, no_prompt)
            .unwrap()
            .1["pending"],
        1
    );
    let (_, preview) = run(Action::DryRun { detail: true }, &config, clients, no_prompt).unwrap();
    assert_eq!(preview["phase"], "recovery");
    assert_eq!(preview["recovery_sends"], 1);
    let hash = IntegratedPlanHash::parse(preview["plan_hash"].as_str().unwrap()).unwrap();
    let (exit, blocked) = run(Action::Recover(hash.clone()), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 2);
    assert_eq!(blocked["missing_approvals"], json!(["metadata_recovery"]));
    assert_eq!(
        run(
            Action::Enable(ApprovalScope::MetadataRecovery),
            &config,
            clients,
            |_| true
        )
        .unwrap()
        .0,
        0
    );
    bridge.remote.lock().unwrap().project_public = true;
    let (exit, blocked) = run(Action::Apply(hash.clone()), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 2);
    assert_eq!(blocked["error"], "ineligible_project");
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 1);
    bridge.remote.lock().unwrap().project_public = false;
    let (exit, recovered) = run(Action::Recover(hash), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 0);
    assert_eq!(recovered["repreview_required"], true);
    assert_eq!(recovered["counts"]["recovered"], 1);
    let (_, fresh) = run(
        Action::DryRun { detail: false },
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    assert_eq!(fresh["plan_counts"]["create"], 0);
    assert_eq!(fresh["plan_counts"]["update"], 0);
    assert_eq!(fresh["phase"], "local_state");
    let baseline_hash = IntegratedPlanHash::parse(fresh["plan_hash"].as_str().unwrap()).unwrap();
    let (exit, baseline) = run(
        Action::Apply(baseline_hash.clone()),
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    assert_eq!(exit, 0);
    assert_eq!(baseline["counts"]["baseline_confirmed"], 1);
    assert_eq!(baseline["repreview_required"], true);
    assert_eq!(
        run(Action::Apply(baseline_hash), &config, clients, no_prompt)
            .unwrap()
            .0,
        2
    );

    assert_eq!(
        run(Action::Disable(None), &config, local_only, no_prompt)
            .unwrap()
            .0,
        0
    );
    let remote = bridge.remote.lock().unwrap();
    assert!(remote.task.is_some());
    assert_eq!(remote.commands.len(), 2);
    assert_eq!(remote.commands[0], remote.commands[1]);
    drop(remote);
    bridge.finish();
}

fn create_bound(bridge: &Bridge, config: &Settings) {
    let clients = |config: &Settings| bridge.clients(config);
    run(Action::Initialize, config, clients, no_prompt).unwrap();
    run(
        Action::Enable(ApprovalScope::MetadataWrite),
        config,
        clients,
        |_| true,
    )
    .unwrap();
    let (_, preview) = run(Action::DryRun { detail: false }, config, clients, no_prompt).unwrap();
    let hash = IntegratedPlanHash::parse(preview["plan_hash"].as_str().unwrap()).unwrap();
    let (code, applied) = run(Action::Apply(hash), config, clients, no_prompt).unwrap();
    assert_eq!(code, 0, "{applied}");
    assert_eq!(applied["counts"]["baseline_confirmed"], 1);
}

#[test]
fn cli_isolation_requires_current_write_approval_and_reports_partial_progress() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    use assignment_manager::todoist_sync::CreateFields;

    const PENDING: &str = "00000000-0000-4000-8000-000000000091";
    const TEMP: &str = "00000000-0000-4000-8000-000000000092";
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    let bridge = Bridge::start();
    let clients = |config: &Settings| bridge.clients(config);
    create_bound(&bridge, &config);
    run(
        Action::Enable(ApprovalScope::MetadataRecovery),
        &config,
        clients,
        |_| true,
    )
    .unwrap();
    // Recovery still emits the v2 context, which was shared by all v2 grants.
    let approval_path = config.directory.join(approval::FILE_NAME);
    let mut grants: Value =
        serde_json::from_slice(&std::fs::read(&approval_path).unwrap()).unwrap();
    grants["grants"]["metadata_write"]["context"] =
        grants["grants"]["metadata_recovery"]["context"].clone();
    std::fs::write(&approval_path, serde_json::to_vec(&grants).unwrap()).unwrap();
    let saved = {
        let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
        let now = chrono::Utc::now();
        writer
            .prepare(
                OTHER_PAGE,
                PENDING,
                IntentOperation::Create {
                    temp_id: TEMP.into(),
                    fields: CreateFields {
                        content: "結果不明".into(),
                        due: None,
                        priority: None,
                        description: format!(
                            "[Notionで開く](https://www.notion.so/{})",
                            OTHER_PAGE.replace('-', "")
                        ),
                        labels: Default::default(),
                    },
                },
                now,
            )
            .unwrap();
        writer.mark_possible_send(PENDING, now).unwrap();
        writer.mark_unknown(PENDING).unwrap();
        writer.require_review(PENDING).unwrap();
        writer
            .read()
            .intent(PENDING)
            .unwrap()
            .command_json()
            .to_owned()
    };
    {
        let mut remote = bridge.remote.lock().unwrap();
        remote.title = Some("レビュー済みの更新".into());
        remote.extra_title = Some("結果不明".into());
    }
    let preview = || {
        run(Action::DryRun { detail: true }, &config, clients, no_prompt)
            .unwrap()
            .1
    };
    let stale = preview();
    assert_eq!(stale["phase"], "new_writes");
    assert_eq!(stale["pending_by_state"]["needs_review"], 1);
    assert_eq!(stale["isolation"]["intents"][OTHER_PAGE]["temp_id"], TEMP);
    assert_eq!(stale["isolation"]["creates_blocked"], true);
    assert_eq!(stale["plan_counts"]["update"], 1);
    assert_eq!(stale["approvals"]["metadata_write"], "stale");
    assert_eq!(stale["approvals"]["metadata_recovery"], "current");
    assert_eq!(stale["required_approvals"], json!(["metadata_write"]));
    assert_eq!(stale["can_apply"], false);
    let hash = IntegratedPlanHash::parse(stale["plan_hash"].as_str().unwrap()).unwrap();
    let (exit, blocked) = run(Action::Apply(hash.clone()), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 2);
    assert_eq!(blocked["error"], "approval_stale");
    run(
        Action::Enable(ApprovalScope::MetadataWrite),
        &config,
        clients,
        |_| true,
    )
    .unwrap();
    assert_eq!(preview()["can_apply"], true);
    let (exit, blocked) = run(Action::Recover(hash.clone()), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 2);
    assert_eq!(blocked["error"], "recovery_phase_required");
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 1);
    let (exit, applied) = run(Action::Apply(hash), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 3, "{applied}");
    assert_eq!(applied["status"], "partial");
    assert_eq!(applied["counts"]["confirmed"], 1);
    assert_eq!(applied["counts"]["pending"], 1);
    assert_eq!(applied["counts"]["recovered"], 0);
    assert_eq!(applied["repreview_required"], true);
    let (exit, status) = run(Action::Status, &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 0);
    assert_eq!(status["intents_by_state"]["needs_review"], 1);
    assert_eq!(status["pending"], 1);
    let held = preview();
    let hash = IntegratedPlanHash::parse(held["plan_hash"].as_str().unwrap()).unwrap();
    assert_eq!(held["can_apply"], false);
    assert_eq!(
        run(Action::Apply(hash), &config, clients, no_prompt)
            .unwrap()
            .0,
        6
    );
    let store = StateStore::open_read_only(&config.directory, &config.target).unwrap();
    assert_eq!(store.intent(PENDING).unwrap().command_json(), saved);
    assert!(store.binding(OTHER_PAGE).unwrap().is_none());
    let remote = bridge.remote.lock().unwrap();
    assert_eq!(remote.commands.len(), 2);
    assert_eq!(remote.commands[1]["type"], "item_update");
    drop(remote);
    bridge.finish();
}

#[test]
fn cli_todoist_completion_uses_verified_policy_and_separate_approval() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(
        &temp.path().join("synthetic.json"),
        &with_completion(config_json()),
    );
    let bridge = Bridge::start();
    create_bound(&bridge, &config);
    bridge.remote.lock().unwrap().notion_done = true;
    let clients = |config: &Settings| bridge.clients(config);
    let (_, preview) = run(Action::DryRun { detail: true }, &config, clients, no_prompt).unwrap();
    assert_eq!(
        preview["completion_api_validation"],
        "verified_initial_completion_v1"
    );
    assert_eq!(preview["can_apply"], false);
    assert_eq!(preview["plan_counts"]["complete_todoist"], 1);
    let hash = IntegratedPlanHash::parse(preview["plan_hash"].as_str().unwrap()).unwrap();
    assert_eq!(
        run(Action::Apply(hash.clone()), &config, clients, no_prompt)
            .unwrap()
            .0,
        2
    );
    run(
        Action::Enable(ApprovalScope::CompleteTodoist),
        &config,
        clients,
        |_| true,
    )
    .unwrap();
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 1);
    let (exit, applied) = run(Action::Apply(hash), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 0, "{applied}");
    assert_eq!(applied["counts"]["baseline_confirmed"], 1);
    assert_eq!(
        bridge.remote.lock().unwrap().commands[1]["type"],
        "item_complete"
    );
    let (_, repeated) = run(Action::DryRun { detail: true }, &config, clients, no_prompt).unwrap();
    assert_eq!(repeated["plan_counts"]["complete_todoist"], 0);
    assert_eq!(repeated["plan_counts"]["complete_notion"], 0);
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 2);
    bridge.finish();
}

#[test]
fn cli_only_requests_writer_when_needed_and_rejects_missing_or_wrong_writer() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(
        &temp.path().join("synthetic.json"),
        &with_completion(config_json()),
    );
    let bridge = Bridge::start();
    create_bound(&bridge, &config);
    {
        let mut remote = bridge.remote.lock().unwrap();
        let task = remote.task.as_mut().unwrap();
        task["checked"] = json!(true);
        task["completed_at"] = json!(chrono::Utc::now());
    }
    let clients = |config: &Settings| bridge.clients(config);
    let missing = |_: &Settings| Err(Failure::blocked("notion_completion_writer_missing"));
    let denied = |_: &Settings, _| panic!("unexpected confirmation");
    let (_, preview) = super::super::run(
        Action::DryRun { detail: true },
        &config,
        clients,
        missing,
        denied,
    )
    .unwrap();
    assert_eq!(preview["required_approvals"], json!(["complete_notion"]));
    assert_eq!(
        preview["notion_writer_error"],
        "notion_completion_writer_missing"
    );
    assert_eq!(preview["can_apply"], false);
    let hash = IntegratedPlanHash::parse(preview["plan_hash"].as_str().unwrap()).unwrap();
    assert_eq!(
        super::super::run(
            Action::Apply(hash.clone()),
            &config,
            clients,
            missing,
            denied
        )
        .unwrap_err()
        .code,
        "notion_completion_writer_missing"
    );
    bridge.remote.lock().unwrap().writer_mismatch = true;
    let load_writer = |config: &Settings| bridge.writer(config);
    let (_, wrong) = super::super::run(
        Action::DryRun { detail: true },
        &config,
        clients,
        load_writer,
        denied,
    )
    .unwrap();
    assert_eq!(wrong["notion_writer_error"], "notion_credential_mismatch");
    assert!(!wrong.to_string().contains(WRITER_TOKEN));
    assert_eq!(
        super::super::run(
            Action::Enable(ApprovalScope::CompleteNotion),
            &config,
            clients,
            load_writer,
            denied
        )
        .unwrap_err()
        .code,
        "notion_credential_mismatch"
    );
    bridge.remote.lock().unwrap().writer_mismatch = false;
    let (_, verified) = super::super::run(
        Action::DryRun { detail: true },
        &config,
        clients,
        load_writer,
        denied,
    )
    .unwrap();
    assert_eq!(verified["plan_hash"], hash.as_str());
    assert_eq!(verified["notion_writer_error"], Value::Null);
    bridge.remote.lock().unwrap().reader_mismatch = true;
    assert_eq!(
        super::super::run(
            Action::DryRun { detail: true },
            &config,
            clients,
            missing,
            denied
        )
        .unwrap_err()
        .code,
        "notion_credential_mismatch"
    );
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 1);
    bridge.finish();
}

#[test]
fn cli_approval_lock_and_apply_lock_exclude_each_other_and_changed_batch_stops() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    let bridge = Bridge::start();
    let clients = |config: &Settings| bridge.clients(config);
    run(Action::Initialize, &config, clients, no_prompt).unwrap();
    run(
        Action::Enable(ApprovalScope::MetadataWrite),
        &config,
        clients,
        |_| true,
    )
    .unwrap();
    {
        let mut remote = bridge.remote.lock().unwrap();
        remote.extra_title = Some("合成課題2".into());
        remote.edit_after_add = true;
    }
    let (_, preview) = run(Action::DryRun { detail: true }, &config, clients, no_prompt).unwrap();
    let hash = IntegratedPlanHash::parse(preview["plan_hash"].as_str().unwrap()).unwrap();
    let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
    let (exit, response) = run(Action::Apply(hash.clone()), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 4, "{response}");
    assert!(bridge.remote.lock().unwrap().commands.is_empty());
    drop(writer);
    let (exit, response) = run(Action::Apply(hash), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 3, "{response}");
    assert_eq!(response["counts"]["confirmed"], 1);
    assert_eq!(response["counts"]["not_executed"], 1);
    assert_eq!(response["repreview_required"], true);
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 1);
    bridge.finish();
}

#[test]
fn cli_needs_review_confirms_the_saved_update_without_writes() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    use assignment_manager::{
        todoist::{CommandOutcome, CommandResult},
        todoist_sync::{Change, state::IntentState},
    };

    const UUID: &str = "00000000-0000-4000-8000-000000000097";
    const TITLE: &str = "受領済みの合成更新";
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    let bridge = Bridge::start();
    let clients = |config: &Settings| bridge.clients(config);
    create_bound(&bridge, &config);
    let approval_path = config.directory.join(approval::FILE_NAME);
    let before_grant = fs::read(&approval_path).unwrap();
    let pending = {
        let writer = StateStore::open_writer(&config.directory, &config.target).unwrap();
        let before = writer
            .read()
            .binding(PAGE)
            .unwrap()
            .unwrap()
            .managed
            .content
            .unwrap();
        let now = chrono::Utc::now();
        writer
            .prepare(
                PAGE,
                UUID,
                IntentOperation::Update {
                    task_id: "SyntheticTask".into(),
                    changes: Box::new(UpdateFields {
                        content: Some(Change {
                            before,
                            after: TITLE.into(),
                        }),
                        ..Default::default()
                    }),
                },
                now,
            )
            .unwrap();
        writer.mark_possible_send(UUID, now).unwrap();
        writer
            .record_remote_success(
                &CommandResult {
                    uuid: UUID.into(),
                    outcome: CommandOutcome::Updated,
                },
                now,
            )
            .unwrap();
        writer.require_review(UUID).unwrap();
        let before_db = fs::read(database(&config)).unwrap();
        let (_, status) = run(
            Action::InspectIntent(UUID.into()),
            &config,
            no_credentials,
            no_prompt,
        )
        .unwrap();
        assert_eq!(status["intent"]["state"], "needs_review");
        assert_eq!(status["intent"]["operation"], "metadata_update");
        assert_eq!(status["intent"]["binding_matches"], true);
        assert_eq!(status["receipt_saved"], true);
        assert_eq!(status["recovery_approval"], "missing");
        assert_eq!(status["recovery_policy"], RECOVERY_APPROVAL_POLICY_VERSION);
        assert!(!status.to_string().contains(TITLE));
        assert_eq!(fs::read(database(&config)).unwrap(), before_db);
        assert_eq!(fs::read(&approval_path).unwrap(), before_grant);
        writer
            .read()
            .intent(UUID)
            .unwrap()
            .command_json()
            .to_owned()
    };

    let preview = || {
        run(Action::DryRun { detail: true }, &config, clients, no_prompt)
            .unwrap()
            .1
    };
    let get_hash = |preview: &Value| {
        IntegratedPlanHash::parse(preview["plan_hash"].as_str().unwrap()).unwrap()
    };
    bridge.remote.lock().unwrap().extra_title = Some("独立した新規課題".into());
    let isolated = preview();
    assert_eq!(isolated["phase"], "new_writes");
    assert_eq!(
        isolated["recovery"][PAGE],
        json!({"Metadata":{"hold":"readback_mismatch"}})
    );
    bridge.remote.lock().unwrap().task.as_mut().unwrap()["content"] = json!(TITLE);
    let ready = preview();
    assert_eq!(ready["selected_recovery"], PAGE);
    assert_eq!(ready["recovery_sends"], 0);
    assert_eq!(ready["recovery"][PAGE], json!({"Metadata":"readback"}));
    let hash = get_hash(&ready);
    let before = fs::read(database(&config)).unwrap();
    let (_, old) = run(
        Action::Apply(get_hash(&isolated)),
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    assert_eq!(old["error"], "plan_hash_mismatch");
    let (_, blocked) = run(Action::Recover(hash.clone()), &config, clients, no_prompt).unwrap();
    assert_eq!(blocked["error"], "approval_missing");
    assert_eq!(fs::read(database(&config)).unwrap(), before);

    run(
        Action::Enable(ApprovalScope::MetadataRecovery),
        &config,
        clients,
        |_| true,
    )
    .unwrap();
    bridge.remote.lock().unwrap().reader_mismatch = true;
    assert_eq!(
        run(Action::Recover(hash.clone()), &config, clients, no_prompt)
            .unwrap()
            .1["error"],
        "notion_credential_mismatch"
    );
    bridge.remote.lock().unwrap().reader_mismatch = false;
    bridge.remote.lock().unwrap().project_public = true;
    assert_eq!(
        run(Action::Recover(hash.clone()), &config, clients, no_prompt)
            .unwrap()
            .1["error"],
        "ineligible_project"
    );
    bridge.remote.lock().unwrap().project_public = false;
    assert_eq!(fs::read(database(&config)).unwrap(), before);
    let (code, applied) = run(Action::Recover(hash.clone()), &config, clients, no_prompt).unwrap();
    assert_eq!(code, 0, "{applied}");
    assert_eq!(applied["repreview_required"], true);
    assert_eq!(applied["counts"]["recovered"], 1);
    let store = StateStore::open_read_only(&config.directory, &config.target).unwrap();
    let intent = store.intent(UUID).unwrap();
    assert_eq!(intent.state(), IntentState::Confirmed);
    assert_eq!(intent.command_json(), pending);
    let binding = store.binding(PAGE).unwrap().unwrap();
    assert_eq!(binding.managed.content.as_deref(), Some(TITLE));
    assert_eq!(binding.confirmed_at, intent.confirmed_at());
    assert_eq!(
        run(Action::Recover(hash), &config, clients, no_prompt)
            .unwrap()
            .1["error"],
        "plan_hash_mismatch"
    );
    assert_eq!(
        bridge.remote.lock().unwrap().commands.len(),
        1,
        "only the original fixture create may write"
    );
    bridge.finish();
}

#[test]
fn restore_stop_overrides_current_grants_and_both_old_and_fresh_plan_hashes() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    let bridge = Bridge::start();
    let clients = |config: &Settings| bridge.clients(config);
    let plan = || {
        run(Action::DryRun { detail: true }, &config, clients, no_prompt)
            .unwrap()
            .1
    };
    let hash_of =
        |plan: &Value| IntegratedPlanHash::parse(plan["plan_hash"].as_str().unwrap()).unwrap();
    create_bound(&bridge, &config);
    run(
        Action::Enable(ApprovalScope::MetadataRecovery),
        &config,
        clients,
        |_| true,
    )
    .unwrap();
    let granted = config.directory.join(approval::FILE_NAME);
    let saved_grants = fs::read(&granted).unwrap();
    let db = database(&config);
    let created = fs::metadata(&db).unwrap().created().unwrap();
    let saved_db = fs::read(&db).unwrap();
    let confirmed_uuid = bridge.remote.lock().unwrap().commands[0]["uuid"]
        .as_str()
        .unwrap()
        .to_owned();
    bridge.remote.lock().unwrap().title = Some("後から更新した課題".into());
    let old_plan = plan();
    assert_eq!(old_plan["can_apply"], true);
    let (code, update) = run(
        Action::Apply(hash_of(&old_plan)),
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    assert_eq!(code, 0, "{update}");
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 2);
    run(
        Action::BeginRestore(None),
        &config,
        no_credentials,
        no_prompt,
    )
    .unwrap();
    assert!(!granted.exists());
    // Failure model from the restore investigation: the operator overwrites
    // the existing inode and leaves its valid approvals in place.
    fs::write(&db, &saved_db).unwrap();
    fs::write(&granted, saved_grants).unwrap();
    assert_eq!(fs::metadata(&db).unwrap().created().unwrap(), created);
    let (_, status) = run(Action::Status, &config, no_credentials, no_prompt).unwrap();
    assert_eq!(status["approvals"]["metadata_write"], "current");
    assert_eq!(status["approvals"]["metadata_recovery"], "current");
    assert_eq!(status["restore_stop"], "restore_pending");
    let (_, intent) = run(
        Action::InspectIntent(confirmed_uuid),
        &config,
        no_credentials,
        no_prompt,
    )
    .unwrap();
    assert_eq!(intent["intent"]["state"], "confirmed");
    assert_eq!(intent["restore_stop"], "restore_pending");
    let fresh = plan();
    assert_eq!(fresh["status"], "preview");
    assert!(fresh["entries"].is_array());
    assert_eq!(fresh["can_apply"], false);
    assert_eq!(fresh["restore_stop"], "restore_pending");
    for hash in [hash_of(&old_plan), hash_of(&fresh)] {
        for action in [Action::Apply(hash.clone()), Action::Recover(hash)] {
            assert_eq!(
                run(action, &config, no_credentials, no_prompt)
                    .unwrap_err()
                    .code,
                "restore_pending"
            );
        }
    }
    assert_eq!(fs::read(&db).unwrap(), saved_db);
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 2);
    bridge.finish();
}

#[test]
fn cancel_restore_requires_a_new_preview_and_approval_without_sending() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config = settings(&temp.path().join("synthetic.json"), &config_json());
    let bridge = Bridge::start();
    let clients = |config: &Settings| bridge.clients(config);
    create_bound(&bridge, &config);
    let plan = || {
        run(Action::DryRun { detail: true }, &config, clients, no_prompt)
            .unwrap()
            .1
    };
    let hash_of =
        |plan: &Value| IntegratedPlanHash::parse(plan["plan_hash"].as_str().unwrap()).unwrap();
    bridge.remote.lock().unwrap().title = Some("元DBに戻った後の更新".into());
    let previously_approved = plan();
    assert_eq!(previously_approved["can_apply"], true);
    run(
        Action::BeginRestore(None),
        &config,
        no_credentials,
        no_prompt,
    )
    .unwrap();
    let pending_plan = plan();
    assert_eq!(pending_plan["can_apply"], false);
    let (code, result) = run(Action::CancelRestore, &config, no_credentials, no_prompt).unwrap();
    assert_eq!(code, 0, "{result}");
    assert_eq!(result["repreview_required"], true);
    let fresh = plan();
    assert_eq!(fresh["can_apply"], false);
    let (_, report) = run(Action::Apply(hash_of(&fresh)), &config, clients, no_prompt).unwrap();
    assert_eq!(report["error"], "approval_missing");

    run(
        Action::Enable(ApprovalScope::MetadataWrite),
        &config,
        clients,
        |_| true,
    )
    .unwrap();
    for stale in [previously_approved, pending_plan] {
        let (_, report) = run(Action::Apply(hash_of(&stale)), &config, clients, no_prompt).unwrap();
        assert_eq!(report["error"], "plan_hash_mismatch");
    }
    assert_eq!(plan()["can_apply"], true);
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 1);
    bridge.finish();
}
