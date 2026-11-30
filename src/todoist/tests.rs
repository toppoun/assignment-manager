use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use reqwest::Url;
use serde_json::{Value, json};

use super::*;

mod completed;
mod completion_commands;
mod probe;
mod write_probe;

pub(crate) const TOKEN: &str = "synthetic-todoist-credential";
pub(crate) const PROJECT: &str = "ProjectABC";
const UUID_A: &str = "00000000-0000-4000-8000-000000000001";
const UUID_B: &str = "00000000-0000-4000-8000-000000000002";
const UUID_C: &str = "00000000-0000-4000-8000-000000000003";
const TEMP_A: &str = "00000000-0000-4000-8000-000000000011";
const TEMP_B: &str = "00000000-0000-4000-8000-000000000012";

pub(crate) struct Request {
    pub(crate) method: String,
    pub(crate) url: Url,
    headers: HashMap<String, String>,
    pub(crate) body: String,
}

impl Request {
    pub(crate) fn read(stream: &mut TcpStream) -> Self {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        Self::read_from(&mut BufReader::new(stream))
    }

    /// Read exactly one request. A connection that serves several requests must
    /// keep the same reader, so that no buffered bytes are lost.
    pub(crate) fn read_from(reader: &mut impl BufRead) -> Self {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap().to_owned();
        let url = Url::parse(&format!("http://localhost{}", parts.next().unwrap())).unwrap();
        let mut headers = HashMap::new();
        loop {
            line.clear();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            let (key, value) = line.split_once(':').unwrap();
            headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
        }
        let length = headers
            .get("content-length")
            .map_or(0, |size| size.parse().unwrap());
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        Self {
            method,
            url,
            headers,
            body: String::from_utf8(body).unwrap(),
        }
    }

    pub(crate) fn wants_close(&self) -> bool {
        self.headers
            .get("connection")
            .is_some_and(|value| value.eq_ignore_ascii_case("close"))
    }

    pub(crate) fn authenticates(&self, token: &str) -> bool {
        self.headers["authorization"] == format!("Bearer {token}")
    }

    pub(crate) fn query(&self) -> HashMap<String, String> {
        self.url.query_pairs().into_owned().collect()
    }

    pub(crate) fn form(&self) -> HashMap<String, String> {
        assert_eq!(
            self.headers["content-type"],
            "application/x-www-form-urlencoded"
        );
        Url::parse(&format!("http://localhost/?{}", self.body))
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect()
    }
}

pub(crate) type Exchange = Box<dyn FnOnce(Request, TcpStream) + Send>;

pub(crate) fn reply(method: &'static str, path: &'static str, data: Value) -> Exchange {
    respond(method, path, 200, "", data.to_string(), |_| {})
}

pub(crate) fn respond(
    method: &'static str,
    path: &'static str,
    status: u16,
    headers: &'static str,
    body: String,
    check: impl FnOnce(Request) + Send + 'static,
) -> Exchange {
    Box::new(move |request, mut stream| {
        assert_eq!(request.method, method);
        assert_eq!(request.url.path(), path);
        check(request);
        let _ = write!(
            stream,
            "HTTP/1.1 {status} Mock\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            body.len()
        );
    })
}

pub(crate) struct Mock {
    done: mpsc::Sender<()>,
    worker: thread::JoinHandle<()>,
}

impl Mock {
    pub(crate) fn finish(self) {
        let _ = self.done.send(());
        self.worker.join().unwrap();
    }
}

pub(crate) fn mock(script: Vec<Exchange>) -> (TodoistClient, Mock) {
    mock_with_timeout(script, Duration::from_secs(2))
}

fn mock_with_timeout(script: Vec<Exchange>, timeout: Duration) -> (TodoistClient, Mock) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = TodoistClient::for_mock(listener.local_addr().unwrap(), TOKEN, timeout).unwrap();
    let (done, receiver) = mpsc::channel();
    let worker = thread::spawn(move || {
        for exchange in script {
            let started = Instant::now();
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error)
                        if error.kind() == io::ErrorKind::WouldBlock
                            && started.elapsed() < Duration::from_secs(4) =>
                    {
                        thread::sleep(Duration::from_millis(2));
                    }
                    _ => panic!("expected mock request did not arrive"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            let request = Request::read(&mut stream);
            assert!(request.authenticates(TOKEN));
            exchange(request, stream);
        }
        let _ = receiver.recv_timeout(Duration::from_secs(5));
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock),
            "unexpected extra request"
        );
    });
    (client, Mock { done, worker })
}

pub(crate) fn task(id: &str, due: Value) -> Value {
    json!({
        "id": id, "user_id": "12345", "project_id": PROJECT,
        "content": "課題", "description": "手順", "labels": ["大学"], "priority": 3,
        "due": due, "checked": false, "is_deleted": false, "parent_id": null, "section_id": null,
        "updated_at": "2026-11-28T01:30:00Z", "completed_at": null
    })
}

pub(crate) fn page(results: Vec<Value>, next_cursor: Option<&str>) -> Value {
    json!({"results": results, "next_cursor": next_cursor})
}

pub(crate) fn project() -> Value {
    json!({
        "id": PROJECT, "is_archived": false, "is_deleted": false, "is_frozen": false,
        "is_shared": false, "inbox_project": false, "public_key": "synthetic-project-invitation",
        "public_access": false, "access": {"visibility": "restricted"}
    })
}

fn add(uuid: &str, temp_id: &str) -> SyncCommand {
    SyncCommand::Add {
        uuid: uuid.into(),
        temp_id: temp_id.into(),
        project_id: PROJECT.into(),
        content: "課題".into(),
        details: TaskDetails::default(),
    }
}

fn update(uuid: &str, due: DueChange) -> SyncCommand {
    SyncCommand::Update {
        uuid: uuid.into(),
        task_id: "TaskA".into(),
        content: None,
        details: TaskDetails {
            priority: Some(2),
            due,
            ..TaskDetails::default()
        },
    }
}

#[test]
fn account_uses_read_only_sync_with_just_user_resource() {
    let (client, server) = mock(vec![respond(
        "POST",
        "/api/v1/sync",
        200,
        "",
        json!({"user":{"id":"12345","email":"omitted@example.invalid"}}).to_string(),
        |request| {
            assert!(request.query().is_empty());
            assert_eq!(
                request.form(),
                HashMap::from([
                    ("sync_token".into(), "*".into()),
                    ("resource_types".into(), r#"["user"]"#.into()),
                ])
            );
        },
    )]);
    assert_eq!(client.account().unwrap().id, "12345");
    server.finish();
}

#[test]
fn project_lookup_validates_identity_and_exposes_eligibility() {
    let mut shared = project();
    shared["is_shared"] = json!(true);
    let mut workspace = project();
    workspace["workspace_id"] = json!("654321");
    let mut inactive = project();
    inactive["is_archived"] = json!(true);
    let mut public = project();
    public["public_access"] = json!(true);
    public["access"] = json!({"visibility": "public"});
    let mut wrong = project();
    wrong["id"] = json!("Other");
    let mut missing = project();
    missing.as_object_mut().unwrap().remove("is_shared");
    let path = "/api/v1/projects/ProjectABC";
    let (client, server) = mock(vec![
        reply("GET", path, project()),
        reply("GET", path, shared),
        reply("GET", path, workspace),
        reply("GET", path, inactive),
        reply("GET", path, public),
        reply("GET", path, wrong),
        reply("GET", path, missing),
        respond("GET", path, 404, "", TOKEN.into(), |_| {}),
        respond("GET", path, 403, "", TOKEN.into(), |_| {}),
    ]);
    assert!(client.project(PROJECT).unwrap().is_active_private_project());
    for _ in 0..4 {
        assert!(!client.project(PROJECT).unwrap().is_active_private_project());
    }
    for error in [
        TodoistError::UnexpectedResource,
        TodoistError::InvalidResponse,
        TodoistError::NotFound,
        TodoistError::Forbidden,
    ] {
        assert_eq!(client.project(PROJECT).err(), Some(error));
    }
    server.finish();
}

#[test]
fn project_access_uses_explicit_visibility_and_does_not_retain_the_key() {
    let live_shape = project();
    let key = live_shape["public_key"].as_str().unwrap().to_owned();
    let parsed: Project = serde_json::from_value(live_shape).unwrap();
    assert_eq!(parsed.visibility, ProjectVisibility::Private);
    assert!(parsed.is_active_private_project());
    assert!(!format!("{parsed:?}").contains(&key));
    assert!(!format!("{parsed:?}").contains("public_key"));
}

#[test]
fn public_team_and_contradictory_project_access_are_ineligible() {
    use ProjectVisibility::{Public, Team, Unknown};
    for (public_access, access, expected) in [
        (Some(json!(true)), Value::Null, Public),
        (Some(json!(true)), json!({"visibility":"public"}), Public),
        (None, json!({"visibility":"public"}), Public),
        (Some(json!(false)), json!({"visibility":"team"}), Team),
        (None, json!({"visibility":"team"}), Team),
        (
            Some(json!(true)),
            json!({"visibility":"restricted"}),
            Unknown,
        ),
        (Some(json!(false)), json!({"visibility":"public"}), Unknown),
        (Some(json!(true)), json!({"visibility":"team"}), Unknown),
    ] {
        let mut response = project();
        response["access"] = access;
        if let Some(public_access) = public_access {
            response["public_access"] = public_access;
        } else {
            response.as_object_mut().unwrap().remove("public_access");
        }
        let parsed: Project = serde_json::from_value(response).unwrap();
        assert_eq!(parsed.visibility, expected);
        assert!(!parsed.is_active_private_project());
    }

    let repeated_visibility = project().to_string().replace(
        r#""visibility":"restricted""#,
        r#""visibility":"public","visibility":"restricted""#,
    );
    let parsed: Project = serde_json::from_str(&repeated_visibility).unwrap();
    assert_eq!(parsed.visibility, Unknown);
    assert!(!parsed.is_active_private_project());
}

#[test]
fn absent_visibility_requires_other_explicit_private_evidence() {
    use ProjectVisibility::{Private, Unknown};
    for (public_access, access, expected) in [
        (Some(json!(false)), None, Private),
        (Some(json!(false)), Some(Value::Null), Private),
        (None, Some(json!({"visibility":"restricted"})), Private),
        (None, Some(Value::Null), Unknown),
        (None, None, Unknown),
        (
            Some(Value::Null),
            Some(json!({"visibility":"restricted"})),
            Unknown,
        ),
        (
            Some(json!("false")),
            Some(json!({"visibility":"restricted"})),
            Unknown,
        ),
        (Some(json!(false)), Some(json!({})), Unknown),
        (
            Some(json!(false)),
            Some(json!({"visibility":null})),
            Unknown,
        ),
        (
            Some(json!(false)),
            Some(json!({"visibility":"private"})),
            Unknown,
        ),
        (Some(json!(false)), Some(json!("restricted")), Unknown),
        (Some(json!(false)), Some(json!(["restricted"])), Unknown),
    ] {
        let mut response = project();
        for (key, value) in [("public_access", public_access), ("access", access)] {
            if let Some(value) = value {
                response[key] = value;
            } else {
                response.as_object_mut().unwrap().remove(key);
            }
        }
        let parsed: Project = serde_json::from_value(response).unwrap();
        assert_eq!(parsed.visibility, expected);
        assert_eq!(parsed.is_active_private_project(), expected == Private);
    }
}

#[test]
fn restrictive_visibility_does_not_override_project_eligibility_guards() {
    for (field, invalid_value) in [
        ("is_archived", json!(true)),
        ("is_deleted", json!(true)),
        ("is_frozen", json!(true)),
        ("is_shared", json!(true)),
        ("workspace_id", json!("OtherWorkspace")),
        ("inbox_project", json!(true)),
        ("inbox_project", Value::Null),
    ] {
        let mut response = project();
        response[field] = invalid_value;
        let parsed: Project = serde_json::from_value(response).unwrap();
        assert_eq!(parsed.visibility, ProjectVisibility::Private);
        assert!(!parsed.is_active_private_project(), "{field}");
    }
    let mut response = project();
    response.as_object_mut().unwrap().remove("inbox_project");
    assert!(
        !serde_json::from_value::<Project>(response)
            .unwrap()
            .is_active_private_project()
    );
}

#[test]
fn active_task_lookup_checks_project_and_task_id() {
    let mut subtask = task("TaskA", Value::Null);
    subtask["parent_id"] = json!("ParentABC");
    let mut moved = task("TaskA", Value::Null);
    moved["project_id"] = json!("Moved");
    let path = "/api/v1/tasks/TaskA";
    let (client, server) = mock(vec![
        reply("GET", path, subtask),
        reply("GET", path, moved),
        reply("GET", path, task("TaskB", Value::Null)),
        respond("GET", path, 404, "", TOKEN.into(), |_| {}),
    ]);
    let active = client.active_task(PROJECT, "TaskA").unwrap();
    assert_eq!(active.parent_id.as_deref(), Some("ParentABC"));
    assert_eq!(
        active.updated_at.unwrap().to_rfc3339(),
        "2026-11-28T01:30:00+00:00"
    );
    for error in [
        TodoistError::UnexpectedResource,
        TodoistError::UnexpectedResource,
        TodoistError::NotFound,
    ] {
        assert_eq!(client.active_task(PROJECT, "TaskA").err(), Some(error));
    }
    server.finish();
}

#[test]
fn list_preserves_scope_and_opaque_cursor_and_supports_empty_results() {
    let mut script = Vec::new();
    for (results, next, expected) in [
        (vec![task("TaskA", Value::Null)], Some("opaque.+/="), None),
        (vec![task("TaskB", Value::Null)], None, Some("opaque.+/=")),
        (vec![], None, None),
    ] {
        script.push(respond(
            "GET",
            "/api/v1/tasks",
            200,
            "",
            page(results, next).to_string(),
            move |request| {
                let query = request.query();
                assert_eq!(query["project_id"], PROJECT);
                assert_eq!(query["limit"], "200");
                assert_eq!(query.get("cursor").map(String::as_str), expected);
                assert_eq!(query.len(), if expected.is_some() { 3 } else { 2 });
            },
        ));
    }
    let (client, server) = mock(script);
    let tasks = client.active_tasks(PROJECT).unwrap();
    assert_eq!(
        tasks
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
        ["TaskA", "TaskB"]
    );
    assert!(client.active_tasks(PROJECT).unwrap().is_empty());
    server.finish();
}

#[test]
fn list_never_returns_prior_pages_after_an_invalid_second_page() {
    let mut wrong = task("Other", Value::Null);
    wrong["project_id"] = json!("OtherProject");
    for (second, expected) in [
        (
            page(vec![task("TaskA", Value::Null)], None),
            TodoistError::IncompleteList,
        ),
        (page(vec![wrong], None), TodoistError::UnexpectedResource),
        (page(vec![], Some("next")), TodoistError::IncompleteList),
        (page(vec![], Some(" ")), TodoistError::IncompleteList),
        (json!({"results":[]}), TodoistError::InvalidResponse),
    ] {
        let (client, server) = mock(vec![
            reply(
                "GET",
                "/api/v1/tasks",
                page(vec![task("TaskA", Value::Null)], Some("next")),
            ),
            reply("GET", "/api/v1/tasks", second),
        ]);
        assert_eq!(client.active_tasks(PROJECT).err(), Some(expected));
        server.finish();
    }
    let (client, server) = mock(vec![
        reply(
            "GET",
            "/api/v1/tasks",
            page(vec![task("TaskA", Value::Null)], Some("next")),
        ),
        respond("GET", "/api/v1/tasks", 403, "", TOKEN.into(), |_| {}),
    ]);
    assert_eq!(
        client.active_tasks(PROJECT).err(),
        Some(TodoistError::Forbidden)
    );
    server.finish();
}

#[test]
fn list_enforces_page_and_item_budgets() {
    let (client, server) = mock(vec![
        reply("GET", "/api/v1/tasks", page(vec![], Some("next"))),
        reply(
            "GET",
            "/api/v1/tasks",
            page(vec![task("A", Value::Null), task("B", Value::Null)], None),
        ),
    ]);
    assert_eq!(
        client.read_active_tasks(PROJECT, 1, 10).err(),
        Some(TodoistError::IncompleteList)
    );
    assert_eq!(
        client.read_active_tasks(PROJECT, 2, 1).err(),
        Some(TodoistError::IncompleteList)
    );
    server.finish();
}

#[test]
fn task_models_preserve_due_kinds_and_recurrence() {
    let time = |date| json!({"date":date,"is_recurring":false});
    let (client, server) = mock(vec![reply(
        "GET",
        "/api/v1/tasks",
        page(
            vec![
                task("None", Value::Null),
                task("Day", time("2026-11-28")),
                task(
                    "Fixed",
                    json!({"date":"2026-11-28T12:30:00+09:00","timezone":"Asia/Tokyo","is_recurring":false}),
                ),
                task("Floating", time("2026-11-28T12:30:00.123456")),
                task(
                    "Recurring",
                    json!({"date":"2026-11-28T03:30:00Z","is_recurring":true}),
                ),
            ],
            None,
        ),
    )]);
    let tasks = client.active_tasks(PROJECT).unwrap();
    assert!(tasks[0].due.is_none());
    assert!(matches!(
        tasks[1].due.as_ref().unwrap().date,
        DueDate::DateOnly(_)
    ));
    let fixed = tasks[2].due.as_ref().unwrap();
    assert_eq!(fixed.timezone.as_deref(), Some("Asia/Tokyo"));
    assert!(
        matches!(fixed.date, DueDate::Fixed(date) if date.to_rfc3339() == "2026-11-28T12:30:00+09:00")
    );
    assert!(
        matches!(tasks[3].due.as_ref().unwrap().date, DueDate::Floating(date) if date.to_string() == "2026-11-28 12:30:00.123456")
    );
    assert!(tasks[4].due.as_ref().unwrap().is_recurring);
    server.finish();
}

#[test]
fn model_rejects_invalid_dates_and_missing_safety_fields() {
    let mut bad_rows = vec![
        task("TaskA", json!({"date":"2026-02-30","is_recurring":false})),
        task(
            "TaskA",
            json!({"date":"2026-11-28T12:30:00","timezone":"Asia/Tokyo","is_recurring":false}),
        ),
        task("TaskA", json!({"date":"2026-11-28"})),
    ];
    for field in [
        "due",
        "labels",
        "parent_id",
        "checked",
        "is_deleted",
        "project_id",
    ] {
        let mut row = task("TaskA", Value::Null);
        row.as_object_mut().unwrap().remove(field);
        bad_rows.push(row);
    }
    let count = bad_rows.len();
    let (client, server) = mock(
        bad_rows
            .into_iter()
            .map(|row| reply("GET", "/api/v1/tasks/TaskA", row))
            .collect(),
    );
    for _ in 0..count {
        assert_eq!(
            client.active_task(PROJECT, "TaskA").err(),
            Some(TodoistError::InvalidResponse)
        );
    }
    server.finish();
}

#[test]
fn credentials_and_destinations_are_bounded() {
    let request = TodoistClient::new(TOKEN)
        .unwrap()
        .sync_request()
        .build()
        .unwrap();
    assert_eq!(
        request.url().as_str(),
        "https://api.todoist.com/api/v1/sync"
    );
    assert_eq!(
        TodoistClient::new("").err(),
        Some(TodoistError::Configuration)
    );
    assert_eq!(
        TodoistClient::new("x\r\ny").err(),
        Some(TodoistError::Configuration)
    );
    assert_eq!(
        TodoistClient::for_mock(
            "192.0.2.1:80".parse().unwrap(),
            TOKEN,
            Duration::from_secs(1)
        )
        .err(),
        Some(TodoistError::Configuration)
    );
    let (client, server) = mock(vec![respond(
        "POST",
        "/api/v1/sync",
        302,
        "Location: /must-not-follow\r\n",
        json!({"message":TOKEN}).to_string(),
        |_| {},
    )]);
    assert_eq!(
        client.active_task(PROJECT, "../../sync").err(),
        Some(TodoistError::InvalidInput)
    );
    assert_eq!(
        client.active_tasks("tmp-not-a-real-id").err(),
        Some(TodoistError::InvalidInput)
    );
    let error = client.account().err().unwrap();
    assert_eq!(error, TodoistError::Http(302));
    assert!(!format!("{error:?} {error}").contains(TOKEN));
    server.finish();
}

#[test]
fn malformed_and_oversized_responses_are_sanitized() {
    let (client, server) = mock(vec![
        respond(
            "POST",
            "/api/v1/sync",
            200,
            "",
            format!("{{{TOKEN}"),
            |_| {},
        ),
        Box::new(|request, mut stream| {
            assert_eq!(request.url.path(), "/api/v1/sync");
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 8388609\r\n\r\n"
            )
            .unwrap();
        }),
    ]);
    for expected in [
        TodoistError::InvalidResponse,
        TodoistError::ResponseTooLarge,
    ] {
        let error = client.account().err().unwrap();
        assert_eq!(error, expected);
        assert!(!format!("{error:?} {error}").contains(TOKEN));
    }
    server.finish();
}

#[test]
fn reads_retry_temporary_errors_and_honor_both_backoff_sources() {
    let (client, server) = mock(vec![
        respond(
            "GET",
            "/api/v1/tasks",
            429,
            "Retry-After: 0\r\n",
            "{}".into(),
            |_| {},
        ),
        respond("GET", "/api/v1/tasks", 503, "", "{}".into(), |_| {}),
        reply("GET", "/api/v1/tasks", page(vec![], None)),
        respond(
            "GET",
            "/api/v1/tasks",
            429,
            "Retry-After: 99\r\n",
            "{}".into(),
            |_| {},
        ),
        respond(
            "GET",
            "/api/v1/tasks",
            503,
            "Retry-After: 0\r\n",
            json!({"error_extra":{"retry_after":99}}).to_string(),
            |_| {},
        ),
        respond("POST", "/api/v1/sync", 401, "", TOKEN.into(), |_| {}),
    ]);
    assert!(client.active_tasks(PROJECT).unwrap().is_empty());
    assert_eq!(
        client.active_tasks(PROJECT).err(),
        Some(TodoistError::RateLimited)
    );
    assert_eq!(
        client.active_tasks(PROJECT).err(),
        Some(TodoistError::Http(503))
    );
    assert_eq!(client.account().err(), Some(TodoistError::Unauthorized));
    server.finish();
}

fn silent_sync(wait: Duration) -> Exchange {
    Box::new(move |request, _stream| {
        assert_eq!(request.method, "POST");
        assert_eq!(request.url.path(), "/api/v1/sync");
        thread::sleep(wait);
    })
}

#[test]
fn reads_bound_retries_on_timeouts_and_disconnects() {
    for (wait, timeout, error) in [
        (
            Duration::from_millis(180),
            Duration::from_millis(150),
            TodoistError::Timeout,
        ),
        (
            Duration::ZERO,
            Duration::from_secs(2),
            TodoistError::Transport,
        ),
    ] {
        let (client, server) =
            mock_with_timeout((0..3).map(|_| silent_sync(wait)).collect(), timeout);
        assert_eq!(client.account().err(), Some(error));
        server.finish();
    }
}

#[test]
fn sync_commands_use_form_and_preserve_uuid_temp_id_and_field_presence() {
    let mut first = add(UUID_A, TEMP_A);
    if let SyncCommand::Add { details, .. } = &mut first {
        details.due = DueChange::Set(FixedDue::DateOnly("2026-11-28".parse().unwrap()));
    }
    let commands = [
        first,
        update(UUID_B, DueChange::Clear),
        update(UUID_C, DueChange::Unchanged),
    ];
    let (client, server) = mock(vec![respond(
        "POST",
        "/api/v1/sync",
        200,
        "",
        json!({"sync_status":{(UUID_A):"ok",(UUID_B):"ok",(UUID_C):"ok"},
            "temp_id_mapping":{(TEMP_A):"TaskA"}})
        .to_string(),
        |request| {
            let form = request.form();
            assert_eq!(form.len(), 1);
            let batch: Value = serde_json::from_str(&form["commands"]).unwrap();
            assert_eq!(
                batch,
                json!([
                    {"type":"item_add","uuid":UUID_A,"temp_id":TEMP_A,
                        "args":{"project_id":PROJECT,"content":"課題","auto_parse_labels":false,"due":{"date":"2026-11-28"}}},
                    {"type":"item_update","uuid":UUID_B,"args":{"id":"TaskA","priority":2,"due":null}},
                    {"type":"item_update","uuid":UUID_C,"args":{"id":"TaskA","priority":2}},
                ])
            );
        },
    )]);
    let results = client.send_commands(&commands).unwrap();
    assert_eq!(
        results[0],
        CommandResult {
            uuid: UUID_A.into(),
            outcome: CommandOutcome::Created {
                task_id: "TaskA".into()
            }
        }
    );
    assert_eq!(results[1].outcome, CommandOutcome::Updated);
    assert_eq!(results[2].outcome, CommandOutcome::Updated);
    server.finish();
}

#[test]
fn sync_uses_absolute_utc_and_supports_explicit_empty_fields() {
    let mut command = update(
        UUID_A,
        DueChange::Set(FixedDue::DateTime(
            "2026-11-28T12:30:00+09:00".parse().unwrap(),
        )),
    );
    if let SyncCommand::Update { details, .. } = &mut command {
        details.labels = Some(vec![]);
        details.description = Some(String::new());
    }
    let (client, server) = mock(vec![respond(
        "POST",
        "/api/v1/sync",
        200,
        "",
        json!({"sync_status":{(UUID_A):"ok"}}).to_string(),
        |request| {
            let batch: Value = serde_json::from_str(&request.form()["commands"]).unwrap();
            assert_eq!(
                batch[0]["args"],
                json!({
                    "id":"TaskA","labels":[],"description":"","priority":2,"due":{"date":"2026-11-28T03:30:00Z"}
                })
            );
        },
    )]);
    assert_eq!(
        client.send_commands(&[command]).unwrap()[0].outcome,
        CommandOutcome::Updated
    );
    server.finish();
}

#[test]
fn sync_keeps_success_rejection_and_unknown_separate() {
    let (client, server) = mock(vec![reply(
        "POST",
        "/api/v1/sync",
        json!({
            "sync_status":{(UUID_A):"ok",(UUID_B):{"error_code":20,"error":TOKEN}},
            "temp_id_mapping":{(TEMP_A):"TaskA"}
        }),
    )]);
    let results = client
        .send_commands(&[
            add(UUID_A, TEMP_A),
            update(UUID_B, DueChange::Clear),
            update(UUID_C, DueChange::Clear),
        ])
        .unwrap();
    assert_eq!(
        results[0].outcome,
        CommandOutcome::Created {
            task_id: "TaskA".into()
        }
    );
    assert_eq!(
        results[1].outcome,
        CommandOutcome::Rejected { error_code: 20 }
    );
    assert_eq!(results[2].outcome, CommandOutcome::Unknown);
    assert!(!format!("{results:?}").contains(TOKEN));
    server.finish();
}

#[test]
fn create_requires_a_valid_mapping_and_conflicting_ids_remain_unknown() {
    let (client, server) = mock(vec![
        reply(
            "POST",
            "/api/v1/sync",
            json!({"temp_id_mapping":{(TEMP_A):"A"}}),
        ),
        reply(
            "POST",
            "/api/v1/sync",
            json!({"sync_status":{(UUID_A):"ok"}}),
        ),
        reply(
            "POST",
            "/api/v1/sync",
            json!({"sync_status":{(UUID_A):"ok"}, "temp_id_mapping":{(TEMP_A):"tmp-placeholder"}}),
        ),
        reply(
            "POST",
            "/api/v1/sync",
            json!({"sync_status":{(UUID_A):"ok",(UUID_B):"ok"},
            "temp_id_mapping":{(TEMP_A):"SameTask",(TEMP_B):"SameTask"}}),
        ),
    ]);
    for _ in 0..3 {
        assert_eq!(
            client.send_commands(&[add(UUID_A, TEMP_A)]).unwrap()[0].outcome,
            CommandOutcome::Unknown
        );
    }
    let results = client
        .send_commands(&[add(UUID_A, TEMP_A), add(UUID_B, TEMP_B)])
        .unwrap();
    assert!(
        results
            .iter()
            .all(|result| result.outcome == CommandOutcome::Unknown)
    );
    server.finish();
}

#[test]
fn sync_rejects_duplicate_or_unexpected_response_keys() {
    let script = [
        format!(r#"{{"sync_status":{{"{UUID_A}":"ok","{UUID_A}":"ok"}}}}"#),
        format!(r#"{{"temp_id_mapping":{{"{TEMP_A}":"A","{TEMP_A}":"B"}}}}"#),
        json!({"sync_status":{(UUID_B):"ok"}}).to_string(),
        json!({"sync_status":{(UUID_A):"ok"}, "temp_id_mapping":{(TEMP_B):"TaskA"}}).to_string(),
    ]
    .into_iter()
    .map(|body| respond("POST", "/api/v1/sync", 200, "", body, |_| {}))
    .collect();
    let (client, server) = mock(script);
    for _ in 0..4 {
        assert_eq!(
            client.send_commands(&[add(UUID_A, TEMP_A)]).err(),
            Some(SyncError::OutcomeUnknown(TodoistError::InvalidResponse))
        );
    }
    server.finish();
}

#[test]
fn writes_do_not_retry_and_keep_ambiguous_transport_separate_from_rejection() {
    let (client, server) = mock_with_timeout(
        vec![
            silent_sync(Duration::ZERO),
            respond(
                "POST",
                "/api/v1/sync",
                503,
                "Retry-After: 0\r\n",
                TOKEN.into(),
                |_| {},
            ),
            respond("POST", "/api/v1/sync", 400, "", TOKEN.into(), |_| {}),
            silent_sync(Duration::from_millis(180)),
        ],
        Duration::from_millis(150),
    );
    for expected in [
        SyncError::OutcomeUnknown(TodoistError::Transport),
        SyncError::OutcomeUnknown(TodoistError::Http(503)),
        SyncError::Rejected(TodoistError::Http(400)),
        SyncError::OutcomeUnknown(TodoistError::Timeout),
    ] {
        let error = client.send_commands(&[add(UUID_A, TEMP_A)]).err().unwrap();
        assert_eq!(error, expected);
        assert!(!format!("{error:?} {error}").contains(TOKEN));
    }
    server.finish();
}

#[test]
fn invalid_batches_never_hit_the_network() {
    let (client, server) = mock(vec![]);
    let too_many: Vec<_> = (0..101).map(|_| add(UUID_A, TEMP_A)).collect();
    let too_large: Vec<_> = (0..20)
        .map(|i| {
            let mut command = update(
                &format!("00000000-0000-4000-8000-{i:012x}"),
                DueChange::Unchanged,
            );
            if let SyncCommand::Update { details, .. } = &mut command {
                details.description = Some("漢".repeat(16_383));
            }
            command
        })
        .collect();
    for commands in [
        &[][..],
        &[add("bad", TEMP_A)],
        &[add(UUID_A, UUID_A)],
        &[add(UUID_A, TEMP_A), update(UUID_A, DueChange::Clear)],
        &[add(UUID_A, TEMP_A), add(UUID_B, TEMP_A)],
        &too_many,
        &too_large,
    ] {
        assert_eq!(
            client.send_commands(commands).err(),
            Some(SyncError::InvalidBatch)
        );
    }
    server.finish();
}
