use chrono::{DateTime, TimeDelta, Utc};

use super::*;

const PATH: &str = "/api/v1/tasks/completed/by_completion_date";
const SINCE: &str = "2026-08-01T00:00:00Z";
const UNTIL: &str = "2026-09-01T00:00:00Z";
const CURSOR: &str = "test_cursor1.test-signature";

fn instant(value: &str) -> DateTime<Utc> {
    value.parse().unwrap()
}

fn record(id: &str, completed_at: &str) -> Value {
    json!({
        "id": id,
        "project_id": PROJECT,
        "completed_at": completed_at,
        "checked": false,
        "is_deleted": false,
        "parent_id": null,
        "section_id": null,
        "due": null,
    })
}

fn history_page(items: Vec<Value>, next_cursor: Option<&str>) -> Value {
    json!({ "items": items, "next_cursor": next_cursor })
}

fn read_history(client: &TodoistClient) -> Result<CompletedTaskHistory, TodoistError> {
    client.completed_tasks(PROJECT, instant(SINCE), instant(UNTIL))
}

fn expect_query(request: Request, cursor: Option<&str>) {
    let mut query = HashMap::from([
        ("project_id".into(), PROJECT.into()),
        ("since".into(), SINCE.into()),
        ("until".into(), UNTIL.into()),
        ("limit".into(), "50".into()),
    ]);
    if let Some(cursor) = cursor {
        query.insert("cursor".into(), cursor.into());
    }
    assert_eq!(request.query(), query);
    assert!(request.body.is_empty());
}

fn history_reply(
    items: Vec<Value>,
    cursor: Option<&str>,
    request_cursor: Option<&'static str>,
) -> Exchange {
    respond(
        "GET",
        PATH,
        200,
        "",
        history_page(items, cursor).to_string(),
        move |request| expect_query(request, request_cursor),
    )
}

#[test]
fn reads_history_with_false_checked_and_preserves_scope_for_empty_history() {
    let mut completed = record("TaskA", SINCE);
    completed["parent_id"] = json!("ParentA");
    completed["section_id"] = json!("SectionA");
    let (client, server) = mock(vec![
        history_reply(vec![completed], None, None),
        history_reply(vec![], None, None),
    ]);
    let history = read_history(&client).unwrap();
    assert_eq!(history.project_id(), PROJECT);
    assert_eq!(history.interval(), instant(SINCE)..instant(UNTIL));
    let [task] = history.records() else {
        panic!("expected one completion record");
    };
    assert_eq!(task.id, "TaskA");
    assert_eq!(task.project_id, PROJECT);
    assert_eq!(task.completed_at, instant(SINCE));
    assert!(!task.checked);
    assert!(!task.is_deleted);
    assert_eq!(task.parent_id.as_deref(), Some("ParentA"));
    assert_eq!(task.section_id.as_deref(), Some("SectionA"));
    let empty = read_history(&client).unwrap();
    assert!(empty.records().is_empty());
    assert_eq!(empty.project_id(), PROJECT);
    assert_eq!(empty.interval(), history.interval());
    server.finish();
}

#[test]
fn omitted_completed_cursor_is_terminal_for_empty_single_and_multiple_pages() {
    let (client, server) = mock(vec![
        reply("GET", PATH, json!({"items": []})),
        reply("GET", PATH, json!({"items": [record("TaskA", SINCE)]})),
        history_reply(vec![record("TaskA", SINCE)], Some(CURSOR), None),
        respond(
            "GET",
            PATH,
            200,
            "",
            json!({"items":[record("TaskB", SINCE)]}).to_string(),
            |request| expect_query(request, Some(CURSOR)),
        ),
        reply("GET", "/api/v1/tasks", json!({"results":[] })),
    ]);
    assert!(read_history(&client).unwrap().records().is_empty());
    assert_eq!(read_history(&client).unwrap().records()[0].id, "TaskA");
    let history = read_history(&client).unwrap();
    assert_eq!(
        history
            .records()
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        ["TaskA", "TaskB"]
    );
    assert_eq!(
        client.active_tasks(PROJECT).err(),
        Some(TodoistError::InvalidResponse)
    );
    server.finish();
}

#[test]
fn reads_all_pages_and_preserves_multiple_completions_of_one_recurring_task() {
    let mut first = record("RecurringA", "2026-08-10T09:00:00+09:00");
    first["due"] = json!({"date":"2026-08-11", "is_recurring":true, "string":"every day"});
    let mut second = first.clone();
    second["completed_at"] = json!("2026-08-11T00:00:00Z");
    second["is_deleted"] = json!(true);
    let (client, server) = mock(vec![
        history_reply(vec![first], Some(CURSOR), None),
        history_reply(vec![second.clone(), second], None, Some(CURSOR)),
    ]);
    let history = read_history(&client).unwrap();
    let [first, second, repeated] = history.records() else {
        panic!("expected all rows in response order");
    };
    assert_eq!(first.id, second.id);
    assert_eq!(first.completed_at, instant("2026-08-10T00:00:00Z"));
    assert_eq!(second.completed_at, instant("2026-08-11T00:00:00Z"));
    assert!(first.due.as_ref().unwrap().is_recurring);
    assert!(second.is_deleted);
    assert_eq!(second, repeated);
    server.finish();
}

#[test]
fn invalid_or_failed_later_page_returns_no_history() {
    let (client, server) = mock(vec![
        history_reply(vec![record("TaskA", SINCE)], Some(CURSOR), None),
        respond("GET", PATH, 403, "", String::new(), |request| {
            expect_query(request, Some(CURSOR));
        }),
        history_reply(vec![record("TaskA", SINCE)], Some(CURSOR), None),
        reply("GET", PATH, json!({"items": [], "next_cursor": 123})),
    ]);
    for error in [TodoistError::Forbidden, TodoistError::InvalidResponse] {
        assert_eq!(read_history(&client), Err(error));
    }
    server.finish();
}

#[test]
fn honors_inclusive_since_exclusive_until_and_fractional_seconds() {
    let last = "2026-08-31T23:59:59.999999Z";
    let (client, server) = mock(vec![
        history_reply(
            vec![record("TaskA", SINCE), record("TaskB", last)],
            None,
            None,
        ),
        history_reply(vec![record("TaskA", UNTIL)], None, None),
        history_reply(
            vec![record("TaskA", "2026-07-31T23:59:59.999999Z")],
            None,
            None,
        ),
    ]);
    let history = read_history(&client).unwrap();
    assert_eq!(history.records()[0].completed_at, instant(SINCE));
    assert_eq!(history.records()[1].completed_at, instant(last));
    assert_eq!(read_history(&client), Err(TodoistError::InvalidResponse));
    assert_eq!(read_history(&client), Err(TodoistError::InvalidResponse));
    server.finish();
}

#[test]
fn validates_the_three_month_limit_and_project_before_any_request() {
    let since = instant("2026-01-31T03:00:00.123456Z");
    let limit = instant("2026-04-30T03:00:00.123456Z");
    let (client, server) = mock(vec![]);
    for until in [
        since,
        since - TimeDelta::seconds(1),
        limit + TimeDelta::nanoseconds(1),
    ] {
        assert_eq!(
            client.completed_tasks(PROJECT, since, until),
            Err(TodoistError::InvalidInput)
        );
    }
    assert_eq!(
        client.completed_tasks("../other", since, limit),
        Err(TodoistError::InvalidInput)
    );
    server.finish();

    let (client, server) = mock(vec![respond(
        "GET",
        PATH,
        200,
        "",
        history_page(vec![], None).to_string(),
        |request| {
            assert_eq!(request.query()["since"], "2026-01-31T03:00:00.123456Z");
            assert_eq!(request.query()["until"], "2026-04-30T03:00:00.123456Z");
        },
    )]);
    assert!(
        client
            .completed_tasks(PROJECT, since, limit)
            .unwrap()
            .records()
            .is_empty()
    );
    server.finish();
}

#[test]
fn rejects_history_from_another_project() {
    let mut wrong = record("TaskA", SINCE);
    wrong["project_id"] = json!("OtherProject");
    let (client, server) = mock(vec![history_reply(vec![wrong], None, None)]);
    assert_eq!(read_history(&client), Err(TodoistError::UnexpectedResource));
    server.finish();
}

#[test]
fn rejects_invalid_and_missing_history_fields() {
    let invalid_fields = [
        ("id", json!("tmp-A")),
        ("id", json!(123)),
        ("project_id", json!("bad/project")),
        ("completed_at", json!("2026-08-01")),
        ("completed_at", json!("2026-08-32T00:00:00Z")),
        ("completed_at", Value::Null),
        ("checked", json!("false")),
        ("is_deleted", Value::Null),
        ("parent_id", json!("bad/parent")),
        ("section_id", json!("")),
        ("due", json!({"date":"2026-08-11", "is_recurring":"true"})),
    ];
    let mut script: Vec<_> = invalid_fields
        .into_iter()
        .map(|(field, value)| {
            let mut row = record("TaskA", SINCE);
            row[field] = value;
            history_reply(vec![row], None, None)
        })
        .collect();
    for field in [
        "id",
        "project_id",
        "completed_at",
        "checked",
        "is_deleted",
        "parent_id",
        "section_id",
        "due",
    ] {
        let mut row = record("TaskA", SINCE);
        row.as_object_mut().unwrap().remove(field);
        script.push(history_reply(vec![row], None, None));
    }
    script.push(reply("GET", PATH, json!({"next_cursor": null})));
    let count = script.len();
    let (client, server) = mock(script);
    for _ in 0..count {
        assert_eq!(read_history(&client), Err(TodoistError::InvalidResponse));
    }
    server.finish();
}

#[test]
fn rejects_invalid_and_cyclic_cursors() {
    let other = "other_cursor.test-signature";
    let too_long = "A".repeat(4097);
    let (client, server) = mock(vec![
        history_reply(vec![], Some(""), None),
        history_reply(vec![], Some("with space"), None),
        history_reply(vec![], Some(&too_long), None),
        history_reply(vec![], Some(CURSOR), None),
        history_reply(vec![], Some(other), Some(CURSOR)),
        history_reply(vec![], Some(CURSOR), Some(other)),
    ]);
    for _ in 0..4 {
        assert_eq!(read_history(&client), Err(TodoistError::IncompleteList));
    }
    server.finish();
}

#[test]
fn page_and_record_limits_abort_the_entire_read() {
    let entry = record("TaskA", SINCE);
    let (client, server) = mock(vec![
        history_reply(vec![entry.clone()], Some(CURSOR), None),
        history_reply(vec![entry.clone()], Some(CURSOR), None),
        history_reply(vec![entry.clone()], None, Some(CURSOR)),
        history_reply(vec![entry; 51], None, None),
    ]);
    let since = instant(SINCE);
    let until = instant(UNTIL);
    for (pages, records) in [(1, 50), (2, 1), (1, 100)] {
        assert_eq!(
            client.read_completed_tasks(PROJECT, since, until, pages, records),
            Err(TodoistError::IncompleteList)
        );
    }
    server.finish();
}

#[test]
fn retries_the_same_read_on_rate_limit_and_connection_loss() {
    let (client, server) = mock(vec![
        history_reply(vec![record("TaskA", SINCE)], Some(CURSOR), None),
        respond(
            "GET",
            PATH,
            429,
            "Retry-After: 0\r\n",
            String::new(),
            |request| {
                expect_query(request, Some(CURSOR));
            },
        ),
        Box::new(|request, _stream| {
            assert_eq!(request.method, "GET");
            assert_eq!(request.url.path(), PATH);
            expect_query(request, Some(CURSOR));
        }),
        history_reply(vec![], None, Some(CURSOR)),
    ]);
    assert_eq!(read_history(&client).unwrap().records().len(), 1);
    server.finish();
}
