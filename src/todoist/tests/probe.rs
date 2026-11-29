use super::*;

const ACCOUNT: &str = "12345";
const PROJECT_PATH: &str = "/api/v1/projects/ProjectABC";
const ACTIVE_PATH: &str = "/api/v1/tasks";
const TASK_PATH: &str = "/api/v1/tasks/TaskA";
const COMPLETED_PATH: &str = "/api/v1/tasks/completed/by_completion_date";
const SINCE: &str = "2026-11-01T00:00:00Z";
const UNTIL: &str = "2026-12-01T00:00:00Z";

fn probe(task_id: Option<&str>) -> CompletionProbe<'_> {
    CompletionProbe::new(
        ACCOUNT,
        PROJECT,
        task_id,
        SINCE.parse().unwrap(),
        UNTIL.parse().unwrap(),
        2,
    )
    .unwrap()
}

fn account(id: &str) -> Exchange {
    respond(
        "POST",
        "/api/v1/sync",
        200,
        "",
        json!({"user":{"id":id, "email":"synthetic-user@example.invalid"}}).to_string(),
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
    )
}

fn completed(cursor: Option<&'static str>, data: Value) -> Exchange {
    respond(
        "GET",
        COMPLETED_PATH,
        200,
        "",
        data.to_string(),
        move |request| {
            let mut expected = HashMap::from([
                ("since".into(), SINCE.into()),
                ("until".into(), UNTIL.into()),
                ("project_id".into(), PROJECT.into()),
                ("limit".into(), "2".into()),
            ]);
            if let Some(cursor) = cursor {
                expected.insert("cursor".into(), cursor.into());
            }
            assert_eq!(request.query(), expected);
            assert!(request.body.is_empty());
        },
    )
}

#[test]
fn probe_counts_history_and_accepts_omitted_cursor_like_the_completed_reader() {
    let mut row = task("TaskA", Value::Null);
    row["completed_at"] = json!("2026-11-28T01:00:00Z");
    row["content"] = json!("synthetic-private-content");
    let recent = json!({"items":[row], "next_cursor":"opaque.synthetic-cursor"});
    let last = json!({"items":[row]});
    let (client, server) = mock(vec![
        account(ACCOUNT),
        reply("GET", PROJECT_PATH, project()),
        respond(
            "GET",
            ACTIVE_PATH,
            200,
            "",
            page(vec![], None).to_string(),
            |request| {
                assert_eq!(
                    request.query(),
                    HashMap::from([
                        ("project_id".into(), PROJECT.into()),
                        ("limit".into(), "2".into())
                    ])
                );
                assert!(request.body.is_empty());
            },
        ),
        respond(
            "GET",
            TASK_PATH,
            404,
            "",
            "synthetic-error-body".into(),
            |_| {},
        ),
        completed(None, recent),
        completed(Some("opaque.synthetic-cursor"), last.clone()),
        reply("GET", COMPLETED_PATH, last),
    ]);
    let report = probe(Some("TaskA")).observe(&client).unwrap();
    assert_eq!(report["project_visibility"], "private");
    assert_eq!(report["active"]["client_accepts"], true);
    assert_eq!(report["individual"]["http_status"], 404);
    assert_eq!(report["completed"]["matching_rows_in_observed_pages"], 2);
    assert_eq!(report["completed"]["pages"][0]["cursor_shape"], "string");
    assert_eq!(report["completed"]["pages"][1]["cursor_shape"], "omitted");
    assert_eq!(report["completed"]["stop"], "cursor_omitted");
    assert_eq!(report["completed"]["client_accepts"], true);
    let row = &report["completed"]["pages"][0]["rows"][0];
    assert_eq!(row["checked"], false);
    assert_eq!(row["completed_at"], "2026-11-28T01:00:00Z");
    assert_eq!(row["updated_at"], "2026-11-28T01:30:00Z");
    let report = report.to_string();
    for sensitive in [
        "synthetic-project-invitation",
        "synthetic-private-content",
        TOKEN,
        "opaque.synthetic-cursor",
        "synthetic-error-body",
        "example.invalid",
    ] {
        assert!(!report.contains(sensitive));
    }
    assert_eq!(
        client
            .completed_tasks(PROJECT, SINCE.parse().unwrap(), UNTIL.parse().unwrap())
            .unwrap()
            .records()
            .len(),
        1
    );
    server.finish();
}

#[test]
fn probe_without_a_task_id_checks_empty_lists_without_an_individual_request() {
    let (client, server) = mock(vec![
        account(ACCOUNT),
        reply("GET", PROJECT_PATH, project()),
        reply("GET", ACTIVE_PATH, page(vec![], None)),
        completed(None, json!({"items": [], "next_cursor": null})),
    ]);
    let report = probe(None).observe(&client).unwrap();
    assert!(report["individual"].is_null());
    assert_eq!(report["completed"]["stop"], "explicit_null");
    assert_eq!(report["completed"]["pages"][0]["row_count"], 0);
    assert_eq!(report["completed"]["client_accepts"], true);
    server.finish();
}

#[test]
fn probe_stops_before_tasks_when_account_or_project_is_ineligible() {
    let mut shared = project();
    shared["is_shared"] = json!(true);
    let (client, server) = mock(vec![
        account("wrong"),
        account(ACCOUNT),
        reply("GET", PROJECT_PATH, shared),
    ]);
    for _ in 0..2 {
        assert_eq!(
            probe(Some("TaskA")).observe(&client),
            Err(TodoistError::UnexpectedResource)
        );
    }
    server.finish();
}

#[test]
fn probe_does_not_disclose_data_from_another_project() {
    let mut wrong = task("TaskA", Value::Null);
    wrong["project_id"] = json!("OtherSyntheticProject");
    wrong["content"] = json!("non-target-synthetic-content");
    let (client, server) = mock(vec![
        account(ACCOUNT),
        reply("GET", PROJECT_PATH, project()),
        reply(
            "GET",
            ACTIVE_PATH,
            page(vec![wrong.clone()], Some("opaque.continuation")),
        ),
        reply("GET", TASK_PATH, wrong),
        completed(None, json!({"items": [], "next_cursor": null})),
    ]);
    let report = probe(Some("TaskA")).observe(&client).unwrap();
    assert_eq!(report["active"]["stop"], "unexpected_project");
    assert_eq!(report["individual"]["result"], "project_not_confirmed");
    assert_eq!(report["active"]["matching_rows_in_observed_pages"], 0);
    assert!(!report.to_string().contains("OtherSyntheticProject"));
    assert!(!report.to_string().contains("non-target-synthetic-content"));
    server.finish();
}

#[test]
fn probe_reports_malformed_fields_and_cursor_cycles_without_returning_raw_values() {
    let mut wrong = task("TaskA", Value::Null);
    wrong["completed_at"] = json!("synthetic-bad-timestamp");
    let first = json!({"items":[wrong], "next_cursor":"repeat.this"});
    let (client, server) = mock(vec![
        account(ACCOUNT),
        reply("GET", PROJECT_PATH, project()),
        reply("GET", ACTIVE_PATH, json!({"next_cursor": null})),
        reply("GET", TASK_PATH, task("TaskA", Value::Null)),
        completed(None, first),
        completed(
            Some("repeat.this"),
            json!({"items":[], "next_cursor":"repeat.this"}),
        ),
    ]);
    let report = probe(Some("TaskA")).observe(&client).unwrap();
    assert_eq!(report["active"]["pages"][0]["array_shape"], "omitted");
    assert_eq!(report["individual"]["client_accepts"], true);
    assert_eq!(report["completed"]["stop"], "invalid_or_repeated_cursor");
    let first = &report["completed"]["pages"][0];
    assert_eq!(first["client_page_check"], "completed_model_or_envelope");
    assert_eq!(first["rows"][0]["field_shapes"]["completed_at"], "string");
    assert!(first["rows"][0]["completed_at"].is_null());
    assert!(!report.to_string().contains("synthetic-bad-timestamp"));
    server.finish();
}

#[test]
fn probe_validates_scope_and_bounds_before_network_is_needed() {
    let start = "2026-01-31T00:00:00Z".parse().unwrap();
    let edge = "2026-04-30T00:00:00Z".parse().unwrap();
    let seconds = chrono::TimeDelta::seconds;
    assert!(
        CompletionProbe::new(ACCOUNT, PROJECT, Some("TaskA"), start, edge + seconds(1), 1).is_ok()
    );
    assert!(
        CompletionProbe::new(ACCOUNT, PROJECT, Some("TaskA"), start, edge + seconds(2), 1).is_err()
    );
    assert!(CompletionProbe::new(ACCOUNT, PROJECT, Some("TaskA"), start, edge, 0).is_err());
    assert!(CompletionProbe::new(ACCOUNT, PROJECT, Some("TaskA"), start, edge, 51).is_err());
    assert!(CompletionProbe::new(ACCOUNT, PROJECT, Some("../TaskA"), start, edge, 1).is_err());
}
