use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use super::*;

const A: &str = "00000000-0000-4000-8000-000000000001";
const C: &str = "00000000-0000-4000-8000-000000000003";
const DB: &str = "00000000-0000-4000-8000-000000000002";
const C_DB: &str = "00000000-0000-4000-8000-000000000004";
const PAGE: &str = "00000000-0000-4000-8000-000000000005";
const NOTION_TOKEN: &str = "synthetic-reader-fixture-token";
const TODOIST_TOKEN: &str = "synthetic-todoist-fixture-token";

#[derive(Default)]
struct Remote {
    title: Option<String>,
    project_public: bool,
    task: Option<Value>,
    commands: Vec<Value>,
    receipt: Option<Value>,
    lose_first_receipt: bool,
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
                    Ok((mut connection, _)) => state.lock().unwrap().respond(&mut connection),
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
        let response = if url.path().starts_with("/v1/") {
            assert_eq!(auth, format!("Bearer {NOTION_TOKEN}"));
            let prop = |id: &str, kind: &str, value: Value| json!({"id":id,"type":kind,kind:value});
            match (method, url.path()) {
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
                ("POST", path) if path == format!("/v1/data_sources/{A}/query") => json!({
                    "object":"list", "results":[{
                        "object":"page","id":PAGE,"in_trash":false,"url":format!("https://www.notion.so/{PAGE}"),
                        "last_edited_time":"2026-11-28T00:00:00Z","parent":{"type":"data_source_id","data_source_id":A,"database_id":DB},
                        "properties":{
                            "title":prop("title","title",json!([{"type":"text","text":{"content":self.title.as_deref().unwrap_or("合成課題")}}])),
                            "due":prop("due","date",Value::Null),
                            "course":{"id":"course","type":"relation","relation":[],"has_more":false},
                            "url":prop("url","url",json!("https://example.invalid/?synthetic-private-url")),
                            "sync":prop("sync","rich_text",json!([])), "source":prop("source","select",Value::Null),
                            "status":prop("status","status",json!({"id":"todo","name":"Todo"})),
                            "priority":prop("priority","select",Value::Null),
                            "notes":prop("notes","rich_text",json!([{"type":"text","text":{"content":"synthetic-private-note"}}])),
                        }
                    }],"has_more":false,"next_cursor":null
                }),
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
                    json!({"results":self.task.iter().collect::<Vec<_>>(),"next_cursor":null})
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
                        assert_eq!(command["type"], "item_add");
                        assert_eq!(command["args"]["project_id"], "SyntheticProject");
                        if let Some(receipt) = &self.receipt {
                            assert_eq!(self.commands[0], *command);
                            self.commands.push(command.clone());
                            receipt.clone()
                        } else {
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

fn data_source(id: &str, database: &str, properties: Value) -> Value {
    json!({"object":"data_source","id":id,"in_trash":false,"parent":{"type":"database_id","database_id":database},"properties":properties})
}

#[test]
fn cli_loopback_initialization_approval_preview_apply_and_recovery() {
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
    assert_eq!(approval::status(&config).unwrap(), ApprovalStatus::Missing);
    bridge.remote.lock().unwrap().project_public = true;
    assert_eq!(
        run(Action::Enable, &config, clients, no_prompt)
            .unwrap_err()
            .code,
        "ineligible_project"
    );
    bridge.remote.lock().unwrap().project_public = false;
    assert_eq!(
        run(Action::Enable, &config, clients, |_| false)
            .unwrap_err()
            .code,
        "confirmation_required"
    );
    assert_eq!(approval::status(&config).unwrap(), ApprovalStatus::Missing);
    assert_eq!(
        run(Action::Enable, &config, clients, |_| true).unwrap().0,
        0
    );
    let hash = PlanHash::parse(brief["plan_hash"].as_str().unwrap()).unwrap();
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
    let hash = PlanHash::parse(preview["plan_hash"].as_str().unwrap()).unwrap();
    bridge.remote.lock().unwrap().project_public = true;
    let (exit, blocked) = run(Action::Apply(hash.clone()), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 2);
    assert_eq!(blocked["error"], "ineligible_project");
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 1);
    bridge.remote.lock().unwrap().project_public = false;
    let (exit, recovered) = run(Action::Apply(hash), &config, clients, no_prompt).unwrap();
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
    assert_eq!(
        run(Action::Disable, &config, local_only, no_prompt)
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
