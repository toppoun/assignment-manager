//! Route-based synthetic Notion and Todoist server for counting and benchmarks.
//! Loopback only. Every request is logged; faults and latency are injectable.
//! Connections are kept alive: closing one per request exhausted the client
//! ports on Windows with thousands of individual reads.

use std::{
    io::{BufRead, BufReader, Write},
    net::{Shutdown, TcpListener, TcpStream},
    panic::{self, AssertUnwindSafe},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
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
pub(super) const TODOIST_SECTION: &str = "GET /api/v1/sections/{id}";

pub(super) const READER_TOKEN: &str = "synthetic-bench-reader";
pub(super) const WRITER_TOKEN: &str = "synthetic-bench-writer";

/// Longer than the client's pool idle timeout (90 s), so that the client closes
/// first. A server-side close could race a reused connection, and the product
/// does not retry a request lost that way.
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
/// Time to receive the rest of a request that has started to arrive.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// One injected failure. Requests are matched by endpoint label.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Fault {
    pub(super) endpoint: String,
    /// HTTP status. Zero sends no response, holds the connection for `hold_ms`
    /// and then closes it.
    pub(super) status: u16,
    pub(super) retry_after: Option<u64>,
    pub(super) hold_ms: u64,
    pub(super) skip: usize,
    pub(super) count: usize,
    /// Apply a mutating request to the synthetic state before failing.
    pub(super) apply_first: bool,
    /// Only match once a mutating request has arrived.
    pub(super) after_write: bool,
    /// Only match a request whose path ends with this text, for example one
    /// task ID. Requests to other paths do not advance `skip` and `count`.
    pub(super) path: Option<String>,
    /// Answer with this body instead of `{}`. With status 200 it replaces a
    /// valid answer, for example to make one observation contradict another.
    pub(super) body: Option<Value>,
    /// Wait this long before sending the status line and headers (status
    /// other than zero).
    pub(super) header_ms: u64,
    /// Send the body one byte at a time, this far apart, after the headers.
    /// With status 200 and no `body`, the body is the genuine answer, so a
    /// slow success is as valid as a fast one. Needs `apply_first` for a
    /// genuine answer to exist.
    pub(super) drip_ms: u64,
    /// With `drip_ms`, close the connection after this many body bytes
    /// (zero: never), leaving a declared length unmet.
    pub(super) cut_after: usize,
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
    /// Unset keeps an idle connection for `IDLE_TIMEOUT`.
    pub(super) idle_timeout: Option<Duration>,
}

#[derive(Default)]
struct Shared {
    world: World,
    behaviour: Behaviour,
    seen: Vec<usize>,
    wrote: bool,
    failed: Option<String>,
    log: Vec<Entry>,
    /// An outside change made, under the same lock, right after the next
    /// applied remote write: deterministically between two captures.
    after_write: Option<WorldChange>,
}

/// A change of the synthetic remote state, made by the server itself.
type WorldChange = Box<dyn FnOnce(&mut World) + Send>;

pub(super) struct Server {
    pub(super) address: std::net::SocketAddr,
    shared: Arc<Mutex<Shared>>,
    done: Arc<AtomicBool>,
    /// A handler panicked, for example on a request the server does not support.
    broken: Arc<AtomicBool>,
    /// TCP connections accepted from clients.
    accepted: Arc<AtomicUsize>,
    open: Connections,
    worker: Option<thread::JoinHandle<()>>,
}

/// A handle to each connection that may still be served, to end it on drop.
type Connections = Arc<Mutex<Vec<(TcpStream, thread::JoinHandle<()>)>>>;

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
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = accepted.clone();
        let open = Connections::default();
        let connections = open.clone();
        // Blocking accept: a polling loop would add a timer tick (about 15 ms on
        // Windows) to every request of the measured client.
        let worker = thread::spawn(move || {
            loop {
                let (stream, _) = listener.accept().expect("bench server accept");
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                count.fetch_add(1, Ordering::SeqCst);
                // A held connection must not delay the other connections.
                let (state, failure, stop) = (state.clone(), failure.clone(), stop.clone());
                let control = stream.try_clone().expect("bench server stream");
                let worker = thread::spawn(move || {
                    // The client may only see a closed connection, so keep the failure.
                    let served =
                        panic::catch_unwind(AssertUnwindSafe(|| serve(&state, &stream, &stop)));
                    if served.is_err() {
                        failure.store(true, Ordering::SeqCst);
                    }
                    // `control` shares the socket, so dropping `stream` is not enough.
                    let _ = stream.shutdown(Shutdown::Both);
                });
                let mut open = connections.lock().unwrap();
                open.retain(|(_, worker)| !worker.is_finished());
                open.push((control, worker));
            }
        });
        Self {
            address,
            shared,
            done,
            broken,
            accepted,
            open,
            worker: Some(worker),
        }
    }

    pub(super) fn connections(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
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

    /// The synthetic remote state as it is now.
    pub(super) fn world(&self) -> World {
        self.shared.lock().unwrap().world.clone()
    }

    /// Change the remote state behind the client's back.
    pub(super) fn edit(&self, change: impl FnOnce(&mut World)) {
        change(&mut self.shared.lock().unwrap().world);
    }

    /// Change the remote state right after the next applied remote write.
    pub(super) fn edit_after_next_write(&self, change: impl FnOnce(&mut World) + Send + 'static) {
        self.shared.lock().unwrap().after_write = Some(Box::new(change));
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
        // The accept loop has ended, so the list is complete.
        let open = std::mem::take(&mut *self.open.lock().unwrap());
        for (stream, worker) in open {
            let _ = stream.shutdown(Shutdown::Both);
            let _ = worker.join();
        }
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
        ("GET", path) if path.starts_with("/api/v1/sections/") => TODOIST_SECTION,
        _ => panic!("bench server: unsupported request {method} {path}"),
    }
}

/// Set the read timeout of a served connection.
///
/// macOS refuses a socket option on a connection that the peer has already
/// closed or reset (`EINVAL`, `InvalidInput`). That is not a failure of the
/// server: nothing is dropped here, because the caller goes on to read, and the
/// read of a dead connection ends the connection (or serves what was already
/// received). Any other error, and a zero timeout (which `std` also reports as
/// `InvalidInput`), still fails loudly.
fn set_read_timeout(stream: &TcpStream, timeout: Duration) {
    assert!(!timeout.is_zero(), "bench server: a zero read timeout");
    match stream.set_read_timeout(Some(timeout)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {}
        Err(error) => panic!("bench server: set_read_timeout failed: {error}"),
    }
}

/// Serve the requests of one connection in order until either side ends it.
fn serve(shared: &Mutex<Shared>, stream: &TcpStream, done: &AtomicBool) {
    stream.set_nonblocking(false).unwrap();
    stream.set_write_timeout(Some(REQUEST_TIMEOUT)).unwrap();
    stream.set_nodelay(true).unwrap();
    let idle = shared.lock().unwrap().behaviour.idle_timeout;
    let mut reader = BufReader::new(stream);
    loop {
        let idle = idle.unwrap_or(IDLE_TIMEOUT);
        set_read_timeout(stream, idle);
        // Closed or reset by the client (also when its process dies), idle for
        // too long, or shut down by the server.
        if (reader.buffer().is_empty() && !wait_for_request(stream, done, idle))
            || !reader.fill_buf().is_ok_and(|bytes| !bytes.is_empty())
        {
            return;
        }
        set_read_timeout(stream, REQUEST_TIMEOUT);
        let request = todoist_mock::Request::read_from(&mut reader);
        if !handle(shared, request, stream, done) {
            return;
        }
    }
}

/// Wait until the socket has something to read. On Windows, `shutdown` from
/// another thread does not wake a blocked `recv`, and a socket is unusable after
/// a receive timeout, so poll in slices. Arriving data ends the wait at once.
#[cfg(windows)]
fn wait_for_request(stream: &TcpStream, done: &AtomicBool, idle: Duration) -> bool {
    use std::os::windows::io::AsRawSocket as _;
    use windows_sys::Win32::Networking::WinSock::{POLLRDNORM, WSAPOLLFD, WSAPoll};

    let since = Instant::now();
    let mut poll = WSAPOLLFD {
        fd: stream.as_raw_socket() as usize,
        events: POLLRDNORM,
        revents: 0,
    };
    loop {
        // SAFETY: one initialized descriptor of a socket that outlives the call.
        match unsafe { WSAPoll(&mut poll, 1, 20) } {
            0 if !done.load(Ordering::SeqCst) && since.elapsed() < idle => {}
            ready => return ready > 0,
        }
    }
}

/// Elsewhere the blocking read ends on `shutdown` and on its timeout.
#[cfg(not(windows))]
fn wait_for_request(_: &TcpStream, _: &AtomicBool, _: Duration) -> bool {
    true
}

/// Answer one request. Returns whether the connection stays open.
fn handle(
    shared: &Mutex<Shared>,
    request: todoist_mock::Request,
    mut stream: &TcpStream,
    done: &AtomicBool,
) -> bool {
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

    let (status, headers, body, hold, index, shape) = {
        let mut guard = shared.lock().unwrap();
        let state = &mut *guard;
        let retry = state.failed.as_deref() == Some(key.as_str());
        let mut fault = None;
        for (position, candidate) in state.behaviour.faults.iter().enumerate() {
            if candidate.endpoint != endpoint
                || (candidate.after_write && !state.wrote)
                || candidate
                    .path
                    .as_ref()
                    .is_some_and(|suffix| !path.ends_with(suffix.as_str()))
            {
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
            if mutating
                && applied
                && let Some(change) = state.after_write.take()
            {
                change(&mut state.world);
            }
        }
        let mut shape = (0, 0, 0);
        let (status, headers, body, hold) = match fault {
            Some(fault) => {
                shape = (fault.header_ms, fault.drip_ms, fault.cut_after);
                let genuine = (fault.drip_ms > 0 && fault.status == 200 && fault.body.is_none())
                    .then(|| body.take())
                    .flatten();
                (
                    fault.status,
                    fault
                        .retry_after
                        .map_or(String::new(), |value| format!("Retry-After: {value}\r\n")),
                    fault
                        .body
                        .as_ref()
                        .or(genuine.as_ref())
                        .map_or_else(|| "{}".to_owned(), Value::to_string),
                    fault.hold_ms,
                )
            }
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
        (status, headers, body, hold, state.log.len() - 1, shape)
    };
    let (header_ms, drip_ms, cut_after) = shape;
    let latency = shared.lock().unwrap().behaviour.latency_ms;
    thread::sleep(Duration::from_millis(latency));
    let mut keep = status != 0 && !request.wants_close();
    if status == 0 {
        // In slices, so that dropping the server does not wait for the hold.
        let until = Instant::now() + Duration::from_millis(hold);
        while !done.load(Ordering::SeqCst) && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
        }
    } else if drip_ms > 0 {
        sleep_unless_done(header_ms, done);
        // A slow body is not reusable after the client gives up on it.
        keep = false;
        let head = format!(
            "HTTP/1.1 {status} Bench\r\nConnection: close\r\nContent-Type: application/json\r\n{headers}Content-Length: {}\r\n\r\n",
            body.len() + usize::from(cut_after > 0) * 1_000_000
        );
        if stream.write_all(head.as_bytes()).is_ok() {
            for (sent, byte) in body.bytes().enumerate() {
                if done.load(Ordering::SeqCst) || (cut_after > 0 && sent >= cut_after) {
                    break;
                }
                sleep_unless_done(drip_ms, done);
                if stream.write_all(&[byte]).is_err() {
                    break;
                }
            }
        }
    } else {
        sleep_unless_done(header_ms, done);
        let close = if keep { "" } else { "Connection: close\r\n" };
        // One write: several small ones would stall on delayed acknowledgements.
        let response = format!(
            "HTTP/1.1 {status} Bench\r\n{close}Content-Type: application/json\r\n{headers}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
        keep &= stream.write_all(response.as_bytes()).is_ok();
    }
    shared.lock().unwrap().log[index].busy_us = started.elapsed().as_micros() as u64;
    keep
}

/// Sleep in slices, so that dropping the server does not wait for the delay.
fn sleep_unless_done(milliseconds: u64, done: &AtomicBool) {
    let until = Instant::now() + Duration::from_millis(milliseconds);
    while !done.load(Ordering::SeqCst) {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        thread::sleep(left.min(Duration::from_millis(10)));
    }
}

/// One page of `rows` in their order, and the cursor if more follow. Only the
/// page is copied: copying every row for each request made the server's share of
/// the measured time grow with the square of the row count.
fn list<'a>(
    rows: impl Iterator<Item = &'a Value>,
    start: usize,
    size: usize,
) -> (Vec<Value>, Option<String>) {
    let size = size.max(1);
    let mut rest = rows.skip(start);
    let page = rest.by_ref().take(size).cloned().collect();
    let next = rest.next().is_some().then(|| (start + size).to_string());
    (page, next)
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
            let (results, next) = list(rows.values(), start, notion_size);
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
            let rows = world.tasks.values().filter(|task| {
                task["checked"] == false
                    && task["is_deleted"] == false
                    && task["project_id"] == PROJECT
            });
            let (results, next) = list(rows, start, todoist_size);
            Some(todoist_mock::page(results, next.as_deref()))
        }
        TODOIST_TASK => world.tasks.get(last).cloned(),
        // Every section a synthetic task names exists in the synthetic project.
        TODOIST_SECTION => Some(json!({
            "id":last,"user_id":ACCOUNT,"project_id":PROJECT,
            "updated_at":null,"is_archived":false,"is_deleted":false
        })),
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
