//! Route-based synthetic Notion and Todoist server for counting and benchmarks.
//! Loopback only. Every request is logged; faults and latency are injectable.

use std::{
    io::Write,
    net::{TcpListener, TcpStream},
    panic::{self, AssertUnwindSafe},
    sync::atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};

use super::*;

pub(super) const NOTION_QUERY: &str = "POST /v1/data_sources/{id}/query";
pub(super) const NOTION_ME: &str = "GET /v1/users/me";
pub(super) const NOTION_ASSIGNMENTS_SCHEMA: &str = "GET /v1/data_sources/{assignments}";
pub(super) const NOTION_COURSES_SCHEMA: &str = "GET /v1/data_sources/{courses}";
pub(super) const NOTION_PAGE: &str = "GET /v1/pages/{id}";
pub(super) const NOTION_PATCH: &str = "PATCH /v1/pages/{id}";
pub(super) const TODOIST_USER: &str = "POST /api/v1/sync (read)";
pub(super) const TODOIST_COMMANDS: &str = "POST /api/v1/sync (commands)";
pub(super) const TODOIST_PROJECT: &str = "GET /api/v1/projects/{id}";
pub(super) const TODOIST_LIST: &str = "GET /api/v1/tasks";
pub(super) const TODOIST_TASK: &str = "GET /api/v1/tasks/{id}";

pub(super) const READER_TOKEN: &str = "synthetic-bench-reader";
pub(super) const WRITER_TOKEN: &str = "synthetic-bench-writer";

/// One injected failure. Requests are matched by endpoint label.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Fault {
    pub(super) endpoint: String,
    /// HTTP status. Zero sends no response and holds the connection for `hold_ms`.
    pub(super) status: u16,
    pub(super) retry_after: Option<u64>,
    pub(super) hold_ms: u64,
    pub(super) skip: usize,
    pub(super) count: usize,
    /// Apply a mutating request to the synthetic state before failing.
    pub(super) apply_first: bool,
    /// Only match once a mutating request has arrived.
    pub(super) after_write: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct Entry {
    pub(super) endpoint: &'static str,
    pub(super) status: u16,
    pub(super) mutating: bool,
    /// Same request as the immediately preceding failed one.
    pub(super) retry: bool,
    pub(super) applied: bool,
    /// A command UUID or completed page that had already been applied.
    pub(super) duplicate: bool,
    pub(super) busy_us: u64,
}

impl Entry {
    pub(super) fn notion(&self) -> bool {
        self.endpoint.contains(" /v1/")
    }
}

/// Synthetic remote state. Maps keep pagination order stable.
#[derive(Debug, Clone, Default)]
pub(super) struct World {
    pub(super) pages: BTreeMap<String, Value>,
    pub(super) courses: BTreeMap<String, Value>,
    pub(super) tasks: BTreeMap<String, Value>,
    pub(super) receipts: BTreeMap<String, Value>,
    pub(super) created: usize,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Behaviour {
    pub(super) notion_page_size: usize,
    pub(super) todoist_page_size: usize,
    pub(super) latency_ms: u64,
    pub(super) faults: Vec<Fault>,
}

#[derive(Default)]
struct Shared {
    world: World,
    behaviour: Behaviour,
    seen: Vec<usize>,
    wrote: bool,
    failed: Option<String>,
    log: Vec<Entry>,
}

pub(super) struct Server {
    pub(super) address: std::net::SocketAddr,
    shared: Arc<Mutex<Shared>>,
    done: Arc<AtomicBool>,
    /// A handler panicked, for example on a request the server does not support.
    broken: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Server {
    pub(super) fn start(world: World, behaviour: Behaviour) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = vec![0; behaviour.faults.len()];
        let shared = Arc::new(Mutex::new(Shared {
            world,
            behaviour,
            seen,
            ..Shared::default()
        }));
        let done = Arc::new(AtomicBool::new(false));
        let broken = Arc::new(AtomicBool::new(false));
        let (state, stop, failure) = (shared.clone(), done.clone(), broken.clone());
        // Blocking accept: a polling loop would add a timer tick (about 15 ms on
        // Windows) to every request of the measured client.
        let worker = thread::spawn(move || {
            loop {
                let (stream, _) = listener.accept().expect("bench server accept");
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                // A held connection must not delay the next request.
                let (state, failure) = (state.clone(), failure.clone());
                thread::spawn(move || {
                    // The client may only see a closed connection, so keep the failure.
                    if panic::catch_unwind(AssertUnwindSafe(|| handle(&state, stream))).is_err() {
                        failure.store(true, Ordering::SeqCst);
                    }
                });
            }
        });
        Self {
            address,
            shared,
            done,
            broken,
            worker: Some(worker),
        }
    }

    pub(super) fn log_len(&self) -> usize {
        self.shared.lock().unwrap().log.len()
    }

    pub(super) fn log_since(&self, start: usize) -> Vec<Entry> {
        assert!(
            !self.broken.load(Ordering::SeqCst),
            "bench server handler failed; the recorded traffic is incomplete"
        );
        self.shared.lock().unwrap().log[start..].to_vec()
    }

    pub(super) fn set_faults(&self, faults: Vec<Fault>) {
        let mut shared = self.shared.lock().unwrap();
        shared.seen = vec![0; faults.len()];
        shared.wrote = false;
        shared.behaviour.faults = faults;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        // Wake the blocking accept.
        let _ = TcpStream::connect(self.address);
        let joined = self.worker.take().unwrap().join();
        if !thread::panicking() {
            joined.unwrap();
        }
    }
}

fn label(method: &str, path: &str, commands: bool) -> &'static str {
    let target = notion_mock::target();
    let assignments = format!("/v1/data_sources/{}", target.assignments_data_source_id);
    let courses = format!("/v1/data_sources/{}", target.courses_data_source_id);
    match (method, path) {
        ("GET", "/v1/users/me") => NOTION_ME,
        ("GET", path) if path == assignments => NOTION_ASSIGNMENTS_SCHEMA,
        ("GET", path) if path == courses => NOTION_COURSES_SCHEMA,
        ("POST", path) if path.ends_with("/query") => NOTION_QUERY,
        ("GET", path) if path.starts_with("/v1/pages/") => NOTION_PAGE,
        ("PATCH", path) if path.starts_with("/v1/pages/") => NOTION_PATCH,
        ("POST", "/api/v1/sync") if commands => TODOIST_COMMANDS,
        ("POST", "/api/v1/sync") => TODOIST_USER,
        ("GET", "/api/v1/tasks") => TODOIST_LIST,
        ("GET", path) if path.starts_with("/api/v1/projects/") => TODOIST_PROJECT,
        ("GET", path) if path.starts_with("/api/v1/tasks/") => TODOIST_TASK,
        _ => panic!("bench server: unsupported request {method} {path}"),
    }
}

fn handle(shared: &Mutex<Shared>, mut stream: TcpStream) {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let request = todoist_mock::Request::read(&mut stream);
    let started = Instant::now();
    let path = request.url.path().to_owned();
    let command: Option<Value> = (path == "/api/v1/sync")
        .then(|| request.form().get("commands").cloned())
        .flatten()
        .map(|payload| {
            let mut commands: Vec<Value> = serde_json::from_str(&payload).unwrap();
            assert_eq!(commands.len(), 1);
            commands.remove(0)
        });
    let endpoint = label(&request.method, &path, command.is_some());
    let mutating = matches!(endpoint, NOTION_PATCH | TODOIST_COMMANDS);
    let key = format!("{} {} {}", request.method, request.url, request.body);

    let (status, headers, body, hold, index) = {
        let mut guard = shared.lock().unwrap();
        let state = &mut *guard;
        let retry = state.failed.as_deref() == Some(key.as_str());
        let mut fault = None;
        for (position, candidate) in state.behaviour.faults.iter().enumerate() {
            if candidate.endpoint != endpoint || (candidate.after_write && !state.wrote) {
                continue;
            }
            let seen = state.seen[position];
            state.seen[position] += 1;
            if seen >= candidate.skip && seen - candidate.skip < candidate.count {
                fault = Some(candidate.clone());
                break;
            }
        }
        state.wrote |= mutating;
        let (mut applied, mut duplicate) = (false, false);
        let mut body = None;
        if fault.as_ref().is_none_or(|fault| fault.apply_first) {
            let page_size = (
                state.behaviour.notion_page_size,
                state.behaviour.todoist_page_size,
            );
            body = respond(
                &mut state.world,
                page_size,
                endpoint,
                &request,
                command.as_ref(),
                &mut applied,
                &mut duplicate,
            );
        }
        let (status, headers, body, hold) = match fault {
            Some(fault) => (
                fault.status,
                fault
                    .retry_after
                    .map_or(String::new(), |value| format!("Retry-After: {value}\r\n")),
                "{}".to_owned(),
                fault.hold_ms,
            ),
            None => match body {
                Some(body) => (200, String::new(), body.to_string(), 0),
                None => (404, String::new(), "{}".to_owned(), 0),
            },
        };
        state.failed = (status == 0 || status == 429 || status >= 500).then_some(key);
        state.log.push(Entry {
            endpoint,
            status,
            mutating,
            retry,
            applied,
            duplicate,
            busy_us: 0,
        });
        (status, headers, body, hold, state.log.len() - 1)
    };
    let latency = shared.lock().unwrap().behaviour.latency_ms;
    thread::sleep(Duration::from_millis(latency));
    if status == 0 {
        thread::sleep(Duration::from_millis(hold));
    } else {
        let _ = write!(
            stream,
            "HTTP/1.1 {status} Bench\r\nConnection: close\r\nContent-Type: application/json\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
    }
    shared.lock().unwrap().log[index].busy_us = started.elapsed().as_micros() as u64;
}

fn list(rows: Vec<Value>, start: usize, size: usize) -> (Vec<Value>, Option<String>) {
    let size = size.max(1);
    let next = (start + size < rows.len()).then(|| (start + size).to_string());
    (rows.into_iter().skip(start).take(size).collect(), next)
}

fn respond(
    world: &mut World,
    (notion_size, todoist_size): (usize, usize),
    endpoint: &str,
    request: &todoist_mock::Request,
    command: Option<&Value>,
    applied: &mut bool,
    duplicate: &mut bool,
) -> Option<Value> {
    let path = request.url.path();
    let last = path.rsplit('/').next().unwrap();
    match endpoint {
        NOTION_ME => {
            assert!(request.authenticates(READER_TOKEN) || request.authenticates(WRITER_TOKEN));
            let id = if request.authenticates(WRITER_TOKEN) {
                OTHER_BOT
            } else {
                BOT
            };
            Some(json!({
                "object":"user","type":"bot","id":id,
                "bot":{"owner":{"type":"workspace","workspace":true}}
            }))
        }
        NOTION_ASSIGNMENTS_SCHEMA => Some(snapshot::assignment_schema()),
        NOTION_COURSES_SCHEMA => Some(snapshot::course_schema()),
        NOTION_QUERY => {
            let body: Value = serde_json::from_str(&request.body).unwrap();
            let start = body["start_cursor"]
                .as_str()
                .map_or(0, |cursor| cursor.parse().unwrap());
            let courses = &notion_mock::target().courses_data_source_id;
            let rows = if path.contains(courses.as_str()) {
                &world.courses
            } else {
                &world.pages
            };
            let (results, next) = list(rows.values().cloned().collect(), start, notion_size);
            Some(json!({
                "object":"list","results":results,
                "has_more":next.is_some(),"next_cursor":next
            }))
        }
        NOTION_PAGE => world.pages.get(last).cloned(),
        NOTION_PATCH => {
            assert!(request.authenticates(WRITER_TOKEN));
            let page = world.pages.get_mut(last)?;
            *duplicate = page["properties"]["状態"]["status"]["id"] == "done";
            *applied = !*duplicate;
            page["properties"]["状態"]["status"] = json!({"id":"done","name":"完了"});
            Some(page.clone())
        }
        TODOIST_USER => Some(json!({"user":{"id":ACCOUNT}})),
        TODOIST_PROJECT => Some(todoist_mock::project()),
        TODOIST_LIST => {
            let start = request
                .query()
                .get("cursor")
                .map_or(0, |cursor| cursor.parse().unwrap());
            let rows = world
                .tasks
                .values()
                .filter(|task| {
                    task["checked"] == false
                        && task["is_deleted"] == false
                        && task["project_id"] == PROJECT
                })
                .cloned()
                .collect();
            let (results, next) = list(rows, start, todoist_size);
            Some(todoist_mock::page(results, next.as_deref()))
        }
        TODOIST_TASK => world.tasks.get(last).cloned(),
        TODOIST_COMMANDS => Some(apply_command(world, command.unwrap(), applied, duplicate)),
        _ => unreachable!("labelled above"),
    }
}

fn apply_command(
    world: &mut World,
    command: &Value,
    applied: &mut bool,
    duplicate: &mut bool,
) -> Value {
    let uuid = command["uuid"].as_str().unwrap().to_owned();
    if let Some(receipt) = world.receipts.get(&uuid) {
        *duplicate = true;
        return receipt.clone();
    }
    let args = command["args"].as_object().unwrap();
    let mut response = json!({"sync_status":{&uuid:"ok"}});
    let task_id = match command["type"].as_str().unwrap() {
        "item_add" => {
            world.created += 1;
            let id = format!("Created{:06}", world.created);
            let mut task = todoist_mock::task(&id, Value::Null);
            task["priority"] = json!(1);
            task["labels"] = json!([]);
            world.tasks.insert(id.clone(), task);
            response["temp_id_mapping"] = json!({command["temp_id"].as_str().unwrap(): id});
            id
        }
        "item_update" | "item_complete" => args["id"].as_str().unwrap().to_owned(),
        other => panic!("bench server: unsupported command {other}"),
    };
    let task = world.tasks.get_mut(&task_id).unwrap();
    if command["type"] == "item_complete" {
        task["checked"] = json!(true);
        task["completed_at"] = json!(Utc::now());
    } else {
        for (name, value) in args {
            match name.as_str() {
                "content" | "description" | "labels" | "priority" => task[name] = value.clone(),
                "due" if value.is_null() => task[name] = Value::Null,
                "due" => task[name] = json!({"date":value["date"],"is_recurring":false}),
                _ => {}
            }
        }
    }
    *applied = true;
    world.receipts.insert(uuid, response.clone());
    response
}
