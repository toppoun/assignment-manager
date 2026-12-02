use std::{
    io::{self, Read},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc,
};

use serde::{Deserialize, Serialize};

use crate::todoist_sync::process_checkpoint::{
    CommitFault, CommitWitness, intent_snapshot, sqlite_failure,
};

use super::*;

const REQUEST_ENV: &str = "ASSIGNMENT_MANAGER_SYNC_CRASH_TEST_REQUEST";
const READER_TOKEN: &str = "synthetic-process-reader";
const WRITER_TOKEN: &str = "synthetic-process-writer";
const WAIT: Duration = Duration::from_secs(20);

fn fixture_clients(
    address: SocketAddr,
) -> (NotionClient, NotionClient, crate::todoist::TodoistClient) {
    (
        notion_mock::loopback_client(address, READER_TOKEN, WAIT),
        notion_mock::loopback_client(address, WRITER_TOKEN, WAIT),
        crate::todoist::TodoistClient::for_mock(address, todoist_mock::TOKEN, WAIT).unwrap(),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HttpStop {
    BeforeApply,
    AfterApply,
    DuringReadback,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Stop {
    Local(Checkpoint),
    Http(HttpStop, usize),
    Database(CommitFault),
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) enum Action {
    Status,
    Preview,
    ProbeReadOnly,
    OpenWriter,
    Restore {
        source: PathBuf,
    },
    CancelRestore,
    Apply {
        hash: String,
        scopes: BTreeSet<ApprovalScope>,
        recover: bool,
    },
}

#[derive(Serialize, Deserialize)]
struct Request {
    address: SocketAddr,
    directions: WriteDirections,
    action: Action,
    stop: Option<Checkpoint>,
    commit_fault: Option<CommitFault>,
}

pub(super) fn run_child() {
    let Some(request_path) = std::env::var_os(REQUEST_ENV).map(PathBuf::from) else {
        return;
    };
    let request: Request = serde_json::from_slice(&fs::read(&request_path).unwrap()).unwrap();
    let run_dir = request_path.parent().unwrap();
    let directory = run_dir.parent().unwrap();
    let notion_target = notion_mock::target();
    let target = SyncTarget {
        notion_data_source_id: notion_target.assignments_data_source_id.clone(),
        todoist_account_id: ACCOUNT.into(),
        todoist_project_id: PROJECT.into(),
    };
    if let Some(stop) = request.stop {
        process_checkpoint::arm(stop, run_dir.join("checkpoint"));
    }
    if let Some(fault) = request.commit_fault {
        process_checkpoint::arm_commit_fault(fault, run_dir.into());
    }
    let summarize =
        |summary: Result<crate::todoist_sync::state::StoreSummary, StateError>| match summary {
            Ok(summary) => json!({"pending": summary.pending(), "summary": summary}),
            Err(error) => json!({"block": format!("{error:?}")}),
        };
    let result = match request.action {
        Action::Status => summarize(
            StateStore::open_read_only(directory, &target).and_then(|store| store.summary()),
        ),
        Action::OpenWriter => summarize(
            StateStore::open_writer(directory, &target).and_then(|writer| writer.read().summary()),
        ),
        Action::Restore { source } => {
            let result = StateStore::begin_restore(directory, &target)
                .and_then(|guard| guard.install_backup(&source));
            json!({"block": result.err().map(|error| format!("{error:?}"))})
        }
        Action::CancelRestore => {
            let result = StateStore::cancel_restore(directory, &target);
            json!({"block": result.err().map(|error| format!("{error:?}"))})
        }
        Action::ProbeReadOnly => {
            let result = open_sqlite_read_only(&directory.join(DATABASE_NAME)).and_then(|conn| {
                conn.pragma_query_value(None, "application_id", |row| row.get::<_, i32>(0))
            });
            json!(result.as_ref().err().map(sqlite_failure))
        }
        action => {
            let (notion, writer_client, todoist) = fixture_clients(request.address);
            let writer = request.directions.to_notion.then(|| {
                NotionCompletionWriter::new(
                    &writer_client,
                    NotionCompletionTarget {
                        data_source_id: target.notion_data_source_id.clone(),
                        parent_database_id: PARENT.into(),
                        writer_bot_id: OTHER_BOT.into(),
                        status_property_id: "private".into(),
                        complete_option_id: "done".into(),
                    },
                )
                .unwrap()
            });
            let input = IntegratedApplyInput {
                metadata: ApplyInput {
                    notion: &notion,
                    notion_target: &notion_target,
                    notion_properties: &snapshot::read_properties(),
                    todoist: &todoist,
                    state_directory: directory,
                    target: &target,
                    settings: &MappingSettings::default(),
                    limits: ChangeLimits {
                        create: 5,
                        update: 3,
                    },
                },
                notion_writer: writer.as_ref(),
                safety: None,
                completion_limits: CompletionLimits {
                    to_todoist: 3,
                    to_notion: 3,
                },
                review_policy: Some(ReviewPolicy {
                    reader_bot_id: BOT,
                    notion_completion_target: writer.as_ref().map(NotionCompletionWriter::target),
                    directions: request.directions,
                }),
                budget: Default::default(),
            };
            match action {
                Action::Preview => match preview_integrated(input) {
                    Ok(preview) => json!({
                        "hash": preview.hash.as_str(),
                        "phase": preview.phase,
                        "scopes": preview.required_scopes,
                        "selected": preview.selected_recovery,
                    }),
                    Err(error) => json!({"block": format!("{error:?}")}),
                },
                Action::Apply {
                    hash,
                    scopes,
                    recover,
                } => {
                    let hash = IntegratedPlanHash::parse(&hash).unwrap();
                    let report = apply_integrated_reviewed(input, &hash, |_, preview| {
                        (!recover || preview.phase == IntegratedPhase::Recovery).then_some(scopes)
                    });
                    json!({
                        "block": report.block.map(|err| format!("{err:?}")),
                        "phase": report.phase,
                        "operations": report.operations,
                        "repreview_required": report.repreview_required,
                    })
                }
                _ => unreachable!(),
            }
        }
    };
    fs::write(run_dir.join("result"), serde_json::to_vec(&result).unwrap()).unwrap();
}

#[derive(Default)]
struct ApiLog {
    requests: Vec<(String, String)>,
    patches: Vec<(String, Value)>,
    writes: usize,
}

struct Pause {
    stop: HttpStop,
    write: usize,
    marker: PathBuf,
}

pub(super) struct Server {
    address: SocketAddr,
    pub(super) pages: Arc<Mutex<BTreeMap<String, Value>>>,
    log: Arc<Mutex<ApiLog>>,
    pause: Arc<Mutex<Option<Pause>>>,
    next_query_edit: Arc<Mutex<Option<Value>>>,
    next_write_edit: Arc<Mutex<Option<Value>>>,
    pub(super) complete_active_lists_left: Arc<Mutex<Option<usize>>>,
    done: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Server {
    pub(super) fn clients(&self) -> (NotionClient, NotionClient, crate::todoist::TodoistClient) {
        fixture_clients(self.address)
    }

    pub(super) fn start(case: &Scenario, rows: Vec<Value>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (done, stop) = mpsc::channel();
        let pages: Arc<Mutex<BTreeMap<String, Value>>> = Arc::new(Mutex::new(
            rows.into_iter()
                .map(|row| (row["id"].as_str().unwrap().to_owned(), row))
                .collect(),
        ));
        let log = Arc::new(Mutex::new(ApiLog::default()));
        let pause = Arc::new(Mutex::new(None));
        let next_query_edit = Arc::new(Mutex::new(None));
        let next_write_edit = Arc::new(Mutex::new(None));
        let complete_active_lists_left = Arc::new(Mutex::new(None));
        let router = Router {
            pages: pages.clone(),
            remote: case.remote.clone(),
            log: log.clone(),
            pause: pause.clone(),
            next_query_edit: next_query_edit.clone(),
            next_write_edit: next_write_edit.clone(),
            complete_active_lists_left: complete_active_lists_left.clone(),
            target: notion_mock::target(),
        };
        let worker = thread::spawn(move || {
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => router.handle(&mut stream),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        if stop.recv_timeout(Duration::from_millis(2))
                            != Err(mpsc::RecvTimeoutError::Timeout)
                        {
                            return;
                        }
                    }
                    Err(error) => panic!("fixture accept failed: {error}"),
                }
            }
        });
        Self {
            address,
            pages,
            log,
            pause,
            next_query_edit,
            next_write_edit,
            complete_active_lists_left,
            done,
            worker: Some(worker),
        }
    }

    pub(super) fn replace_after_next_query(&self, row: Value) {
        assert!(self.next_query_edit.lock().unwrap().replace(row).is_none());
    }

    pub(super) fn replace_after_next_write(&self, row: Value) {
        assert!(self.next_write_edit.lock().unwrap().replace(row).is_none());
    }

    pub(super) fn patch_log(&self) -> Vec<(String, Value)> {
        self.log.lock().unwrap().patches.clone()
    }

    pub(super) fn request_count(&self) -> usize {
        self.log.lock().unwrap().requests.len()
    }

    pub(super) fn run(
        &self,
        case: &Scenario,
        directions: WriteDirections,
        action: Action,
        stop: Option<Stop>,
    ) -> Value {
        self.run_observing_checkpoint(case, directions, action, stop, || {})
    }

    pub(super) fn run_observing_checkpoint(
        &self,
        case: &Scenario,
        directions: WriteDirections,
        action: Action,
        stop: Option<Stop>,
        observe: impl FnOnce(),
    ) -> Value {
        let run_dir = tempfile::tempdir_in(case.directory.path()).unwrap();
        let marker = run_dir.path().join("checkpoint");
        let before = self.log.lock().unwrap().requests.len();
        let checkpoint = match stop {
            Some(Stop::Local(point)) => Some(point),
            Some(Stop::Http(point, write)) => {
                let write = self.log.lock().unwrap().writes + write;
                assert!(
                    self.pause
                        .lock()
                        .unwrap()
                        .replace(Pause {
                            stop: point,
                            write,
                            marker: marker.clone(),
                        })
                        .is_none()
                );
                None
            }
            Some(Stop::Database(_)) | None => None,
        };
        let label = match action {
            Action::Status => "status",
            Action::Preview => "dry-run",
            Action::ProbeReadOnly => "read-only SQLite probe",
            Action::OpenWriter => "open-writer",
            Action::Restore { .. } => "restore",
            Action::CancelRestore => "cancel-restore",
            Action::Apply { recover: true, .. } => "recover",
            Action::Apply { .. } => "apply",
        };
        let request = Request {
            address: self.address,
            directions,
            action,
            stop: checkpoint,
            commit_fault: match stop {
                Some(Stop::Database(fault)) => Some(fault),
                _ => None,
            },
        };
        let path = run_dir.path().join("request.json");
        fs::write(&path, serde_json::to_vec(&request).unwrap()).unwrap();
        let (_, child_test_name) = super::CHILD_TEST.split_once("::").unwrap();
        let mut child = Process(
            crate::test_spawn_gate::spawn(
                Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", child_test_name, "--nocapture"])
                    .env(REQUEST_ENV, path)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::inherit()),
            )
            .unwrap(),
        );
        let result = match stop {
            Some(Stop::Database(fault)) => {
                child.exercise_database_fault(case, run_dir.path(), fault)
            }
            Some(_) => {
                child.wait_at(&marker, label);
                observe();
                child.kill_at(&marker, label);
                Value::Null
            }
            None => child.result(run_dir.path(), label),
        };
        drop(child);
        run_dir.close().expect("remove child fixture directory");
        let log = self.log.lock().unwrap();
        let requests = &log.requests[before..];
        let notion = requests
            .iter()
            .filter(|(_, path)| path.starts_with("/v1/"))
            .count();
        let sends = requests
            .iter()
            .filter(|(method, _)| method == "command" || method == "PATCH")
            .count();
        eprintln!(
            "{label} {stop:?}: Notion={notion} Todoist={} writes={sends}",
            requests.len() - notion
        );
        result
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.done.send(());
        let joined = self.worker.take().unwrap().join();
        if !thread::panicking() {
            joined.unwrap();
        }
    }
}

struct Process(Child);

impl Process {
    fn wait(&mut self, label: &str) -> ExitStatus {
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            assert!(start.elapsed() < WAIT, "child timed out for {label}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_at(&mut self, marker: &Path, label: &str) {
        let start = Instant::now();
        while !marker.is_file() {
            assert!(
                self.0.try_wait().unwrap().is_none(),
                "child exited before {label}"
            );
            assert!(
                start.elapsed() < WAIT,
                "child checkpoint timed out for {label}"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            self.0.try_wait().unwrap().is_none(),
            "child exited at {label}"
        );
    }

    fn kill_at(&mut self, marker: &Path, label: &str) {
        self.wait_at(marker, label);
        self.0.kill().unwrap();
        let status = self.wait(label);
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(status.signal(), Some(libc::SIGKILL), "{label}: {status}");
        }
        #[cfg(not(target_os = "macos"))]
        assert!(!status.success(), "child exited normally at {label}");
    }

    fn result(&mut self, directory: &Path, label: &str) -> Value {
        assert!(self.wait(label).success(), "child failed for {label}");
        let bytes = fs::read(directory.join("result"))
            .expect("child test entry point did not publish a result");
        serde_json::from_slice(&bytes).unwrap()
    }

    fn exercise_database_fault(
        &mut self,
        case: &Scenario,
        run_dir: &Path,
        fault: CommitFault,
    ) -> Value {
        self.wait_at(&run_dir.join("commit-ready"), "SQLite DML complete");
        let witness: CommitWitness =
            serde_json::from_slice(&fs::read(run_dir.join("commit-witness.json")).unwrap())
                .unwrap();
        assert_eq!(witness.journal_mode, "delete");
        assert_eq!(witness.synchronous, 2);
        assert_eq!(witness.busy_timeout, 2_000);
        assert_eq!(json!(witness.pending.state), json!(witness.boundary));
        let database = case.directory.path().join(DATABASE_NAME);
        let reader = open_sqlite_read_only(&database).unwrap();
        reader.execute_batch("BEGIN").unwrap();
        let committed = intent_snapshot(&reader, witness.table, &witness.uuid);
        assert_ne!(committed.as_ref(), Some(&witness.pending));
        let mut result = json!({"witness": witness, "committed": committed});
        match fault {
            CommitFault::Busy(_) => {
                // The SELECT holds SHARED through the child's real COMMIT and rollback.
                self.release_checkpoint();
                result["report"] = self.result(run_dir, "contended COMMIT");
                let error: Value =
                    serde_json::from_slice(&fs::read(run_dir.join("commit-result.json")).unwrap())
                        .unwrap();
                eprintln!(
                    "COMMIT {:?} UUID={}: {error}",
                    witness.boundary, witness.uuid
                );
                assert_eq!(error["code"], "DatabaseBusy");
                assert_eq!(error["extended_code"], rusqlite::ffi::SQLITE_BUSY);
                result["sqlite"] = error;
                drop(reader);
                let reopened = open_sqlite_read_only(&database).unwrap();
                assert_eq!(
                    intent_snapshot(&reopened, witness.table, &witness.uuid),
                    committed
                );
            }
            CommitFault::HotJournal(_) => {
                let original = file_digest(&database);
                drop(reader);
                self.release_checkpoint();
                self.kill_at(&run_dir.join("journal-flushed"), "spilled transaction");
                let dirty = file_digest(&database);
                assert_ne!(
                    dirty, original,
                    "uncommitted database pages were not written"
                );
                let journal = journal_path(case);
                let contents = fs::read(&journal).unwrap();
                assert!(contents.len() > 512);
                assert_eq!(
                    &contents[..8],
                    &[0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]
                );
                eprintln!(
                    "hot journal {:?} UUID={}: {} bytes; main database changed",
                    witness.boundary,
                    witness.uuid,
                    contents.len()
                );
                result["original_digest"] = json!(original);
                result["dirty_digest"] = json!(dirty);
                result["journal_size"] = json!(contents.len());
                result["journal_digest"] = json!(file_digest(&journal));
            }
        }
        result
    }

    fn release_checkpoint(&mut self) {
        self.0.stdin.as_mut().unwrap().write_all(b"c").unwrap();
    }
}

fn open_sqlite_read_only(path: &Path) -> rusqlite::Result<rusqlite::Connection> {
    rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
}

pub(super) fn journal_path(case: &Scenario) -> PathBuf {
    case.directory
        .path()
        .join(format!("{DATABASE_NAME}-journal"))
}

pub(super) fn file_digest(path: &Path) -> Vec<u8> {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &fs::read(path).unwrap())
        .as_ref()
        .to_vec()
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            // Keep the checkpoint pipe open until the killed child is reaped.
            let stdin = self.0.stdin.take();
            let _ = self.0.wait();
            drop(stdin);
        }
    }
}

struct Router {
    pages: Arc<Mutex<BTreeMap<String, Value>>>,
    remote: Arc<Mutex<Remote>>,
    log: Arc<Mutex<ApiLog>>,
    pause: Arc<Mutex<Option<Pause>>>,
    next_query_edit: Arc<Mutex<Option<Value>>>,
    next_write_edit: Arc<Mutex<Option<Value>>>,
    complete_active_lists_left: Arc<Mutex<Option<usize>>>,
    target: NotionTarget,
}

impl Router {
    fn handle(&self, stream: &mut TcpStream) {
        stream.set_nonblocking(false).unwrap();
        stream.set_write_timeout(Some(WAIT)).unwrap();
        let request = todoist_mock::Request::read(stream);
        let path = request.url.path();
        let notion = path.starts_with("/v1/");
        let mut commands = Vec::<Value>::new();
        if !notion && path == SYNC {
            assert_eq!(request.method, "POST");
            let form = request.form();
            if let Some(payload) = form.get("commands") {
                commands = serde_json::from_str(payload).unwrap();
                assert_eq!(commands.len(), 1);
            } else {
                assert_eq!(form["resource_types"], r#"["user"]"#);
            }
        }
        let write = request.method == "PATCH" || !commands.is_empty();
        let writes = {
            let mut log = self.log.lock().unwrap();
            let operation = if commands.is_empty() {
                &request.method
            } else {
                "command"
            };
            log.requests.push((operation.into(), path.into()));
            log.writes += usize::from(write);
            log.writes
        };
        let body = if notion {
            assert!(request.authenticates(READER_TOKEN) || request.authenticates(WRITER_TOKEN));
            if request.method == "PATCH" {
                assert!(request.authenticates(WRITER_TOKEN));
                let body: Value = serde_json::from_str(&request.body).unwrap();
                assert_eq!(
                    body,
                    json!({"properties":{"private":{"status":{"id":"done"}}}})
                );
                self.log.lock().unwrap().patches.push((path.into(), body));
                if self.pause_at(HttpStop::BeforeApply, writes, stream) {
                    return;
                }
                let mut pages = self.pages.lock().unwrap();
                let page = pages
                    .get_mut(path.strip_prefix("/v1/pages/").unwrap())
                    .unwrap();
                page["properties"]["状態"]["status"] = json!({"id":"done","name":"完了"});
                Some(page.clone())
            } else if request.method == "GET"
                && path.starts_with("/v1/pages/")
                && self.pause_at(HttpStop::DuringReadback, writes, stream)
            {
                return;
            } else {
                self.notion_response(&request)
            }
        } else {
            assert!(request.authenticates(todoist_mock::TOKEN));
            if let Some(command) = commands.pop() {
                self.remote.lock().unwrap().commands.push(command.clone());
                if self.pause_at(HttpStop::BeforeApply, writes, stream) {
                    return;
                }
                Some(self.remote.lock().unwrap().apply_command(&command))
            } else {
                self.todoist_response(&request)
            }
        };
        if write {
            if let Some(edit) = self.next_write_edit.lock().unwrap().take() {
                self.pages
                    .lock()
                    .unwrap()
                    .insert(edit["id"].as_str().unwrap().to_owned(), edit);
            }
            if self.pause_at(HttpStop::AfterApply, writes, stream) {
                return;
            }
        }
        let (status, body) = body.map_or((404, "{}".into()), |body| (200, body.to_string()));
        let _ = write!(
            stream,
            "HTTP/1.1 {status} Fixture\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
    }

    fn pause_at(&self, point: HttpStop, write: usize, stream: &mut TcpStream) -> bool {
        let pause = {
            let mut slot = self.pause.lock().unwrap();
            if !slot
                .as_ref()
                .is_some_and(|pause| pause.write == write && pause.stop == point)
            {
                return false;
            }
            slot.take().unwrap()
        };
        stream.set_read_timeout(Some(WAIT)).unwrap();
        fs::write(pause.marker, []).unwrap();
        match stream.read(&mut [0]) {
            Ok(0) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                ) => {}
            result => {
                panic!("fixture expected the terminated child's connection to close: {result:?}")
            }
        }
        true
    }

    fn notion_response(&self, request: &todoist_mock::Request) -> Option<Value> {
        let path = request.url.path();
        let assignments = &self.target.assignments_data_source_id;
        let courses = &self.target.courses_data_source_id;
        match (request.method.as_str(), path) {
            ("GET", "/v1/users/me") => {
                let id = if request.authenticates(WRITER_TOKEN) {
                    OTHER_BOT
                } else {
                    BOT
                };
                Some(
                    json!({"object":"user","type":"bot","id":id,"bot":{"owner":{"type":"workspace","workspace":true}}}),
                )
            }
            ("GET", path) if path == format!("/v1/data_sources/{assignments}") => {
                Some(snapshot::assignment_schema())
            }
            ("GET", path) if path == format!("/v1/data_sources/{courses}") => {
                Some(snapshot::course_schema())
            }
            ("POST", path) if path == format!("/v1/data_sources/{assignments}/query") => {
                let mut pages = self.pages.lock().unwrap();
                let response = json!({"object":"list","results":pages.values().collect::<Vec<_>>(),"has_more":false,"next_cursor":null});
                if let Some(edit) = self.next_query_edit.lock().unwrap().take() {
                    pages.insert(edit["id"].as_str().unwrap().to_owned(), edit);
                }
                Some(response)
            }
            ("GET", path) if path.starts_with("/v1/pages/") => self
                .pages
                .lock()
                .unwrap()
                .get(path.trim_start_matches("/v1/pages/"))
                .cloned(),
            _ => panic!("unexpected Notion request {path}"),
        }
    }

    fn todoist_response(&self, request: &todoist_mock::Request) -> Option<Value> {
        let path = request.url.path();
        match (request.method.as_str(), path) {
            ("POST", SYNC) => Some(json!({"user":{"id":ACCOUNT}})),
            ("GET", PROJECT_PATH) => Some(todoist_mock::project()),
            ("GET", TASKS) => {
                assert_eq!(request.query()["project_id"], PROJECT);
                if let Some(remaining) = self.complete_active_lists_left.lock().unwrap().as_mut() {
                    if *remaining == 0 {
                        return Some(todoist_mock::page(Vec::new(), Some("repeated-cursor")));
                    }
                    *remaining -= 1;
                }
                let remote = self.remote.lock().unwrap();
                let rows = remote
                    .tasks
                    .values()
                    .filter(|task| {
                        task["checked"] == false
                            && task["project_id"] == PROJECT
                            && task["is_deleted"] == false
                    })
                    .cloned()
                    .collect();
                Some(todoist_mock::page(rows, None))
            }
            ("GET", path) if path.starts_with("/api/v1/tasks/") => self
                .remote
                .lock()
                .unwrap()
                .tasks
                .get(path.trim_start_matches("/api/v1/tasks/"))
                .cloned(),
            _ => panic!("unexpected Todoist request {path}"),
        }
    }
}
