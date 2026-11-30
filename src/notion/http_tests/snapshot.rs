use super::*;

const ASSIGNMENTS_QUERY: &str = "/v1/data_sources/00000000-0000-4000-8000-000000000001/query";

pub(crate) fn read_properties() -> AssignmentReadProperties {
    AssignmentReadProperties {
        status: "private".into(),
        priority: "urgency".into(),
        notes: "notes".into(),
        completed_status_ids: vec!["done".into()],
        incomplete_status_ids: vec!["todo".into()],
    }
}

pub(crate) fn assignment_schema() -> Value {
    let mut schema = schema_json();
    schema["properties"]["状態"]["status"]["options"] = json!([
        {"id":"done","name":"完了から改名"},
        {"id":"todo","name":"進行中"},
        {"id":"other","name":"完了"}
    ]);
    schema["properties"]["優先度"] = json!({
        "id":"urgency","type":"select","select":{"options":[{"id":"high","name":"高"}]}
    });
    schema["properties"]["メモ"] = json!({"id":"notes","type":"rich_text","rich_text":{}});
    schema
}

pub(crate) fn course_schema() -> Value {
    source(
        C,
        C_DB,
        json!({"授業名":{"id":"title","type":"title","title":{}}}),
    )
}

fn schemas(assignments: Value, courses: Value) -> Vec<Exchange> {
    vec![
        Exchange::json("GET", format!("/v1/data_sources/{A}"), assignments),
        Exchange::json("GET", format!("/v1/data_sources/{C}"), courses),
    ]
}

fn full_schema() -> Vec<Exchange> {
    schemas(assignment_schema(), course_schema())
}

fn assignment(id: &str, key: Option<&SyncKey>, title: &str) -> Value {
    let mut page = task(id, key, title);
    page["url"] = json!(format!("https://notion.example.invalid/{id}"));
    page["properties"]["状態"]["status"] = json!({"id":"done","name":"完了から改名"});
    page["properties"]["優先度"]["select"] = json!({"id":"high","name":"高"});
    page
}

fn links(page: &mut Value, ids: &[&str], more: bool) {
    let relation: Vec<_> = ids.iter().map(|id| json!({"id":id})).collect();
    page["properties"]["授業"]["relation"] = json!(relation);
    page["properties"]["授業"]["has_more"] = json!(more);
}

fn courses(
    rows: Vec<Value>,
    cursor: Option<&'static str>,
    start: Option<&'static str>,
) -> Exchange {
    Exchange::json(
        "POST",
        format!("/v1/data_sources/{C}/query"),
        list(rows, cursor),
    )
    .check(move |url, body| {
        assert!(url.ends_with("?filter_properties=title"));
        assert_eq!(body["start_cursor"].as_str(), start);
        assert!(body.get("filter").is_none());
    })
}

fn course(id: &str, title: &str) -> Value {
    page(
        id,
        C,
        C_DB,
        json!({"正式名":{"id":"title","type":"title","title":[text(title)]}}),
    )
}

pub(crate) fn sync_course(id: &str, title: &str) -> Value {
    course(id, title)
}

pub(crate) fn sync_assignment(id: &str, title: &str, completed: bool, due: Option<&str>) -> Value {
    let source_key = key("todoist-sync-synthetic");
    let mut row = assignment(id, (id != MANUAL).then_some(&source_key), title);
    row["url"] = json!(format!("https://www.notion.so/{id}"));
    if id == MANUAL {
        row["properties"]["取得元"]["select"] = Value::Null;
    }
    if !completed {
        row["properties"]["状態"]["status"] = json!({"id":"todo","name":"進行中"});
    }
    row["properties"]["優先度"]["select"] = Value::Null;
    row["properties"]["期限"]["date"] = due.map_or(Value::Null, |start| json!({"start":start}));
    row
}

pub(crate) fn sync_snapshot(mut rows: Vec<Value>, course_title: Option<&str>) -> Vec<Exchange> {
    let mut script = full_schema();
    if course_title.is_some() {
        for row in &mut rows {
            links(row, &[COURSE], false);
        }
    }
    script.push(query(rows, None));
    if let Some(title) = course_title {
        script.push(courses(vec![course(COURSE, title)], None, None));
    }
    script
}

pub(crate) fn completion_page(done: bool, moved: bool) -> Vec<Exchange> {
    let mut row = sync_assignment(PAGE_A, "合成課題", done, None);
    if moved {
        row["parent"]["data_source_id"] = json!(C);
    }
    vec![
        Exchange::json("GET", format!("/v1/data_sources/{A}"), assignment_schema()),
        Exchange::json("GET", format!("/v1/pages/{PAGE_A}"), row).check(|url, _| {
            assert!(url.ends_with("?filter_properties=private"));
        }),
    ]
}

#[test]
fn complete_snapshot_reads_all_rows_and_resolves_courses_in_bulk() {
    let moodle = key("snapshot-moodle");
    let webclass = SyncKey::derive(&crate::import::ExternalRecordKey {
        origin: crate::import::OriginKind::WebClass,
        scope: "default".into(),
        id: "snapshot-webclass".into(),
    })
    .unwrap();
    let mut a = assignment(PAGE_A, Some(&moodle), "  【旧授業名】課題  ");
    a["properties"]["期限"]["date"] = json!({"start":"2026-11-28","end":null,"time_zone":null});
    a["properties"]["メモ"]["rich_text"] = json!([
        text("提出先 "), {"type":"mention","mention":{"type":"page"},"plain_text":"資料"},
        {"type":"equation","equation":{"expression":"x^2"},"plain_text":"x^2"}
    ]);
    links(&mut a, &[COURSE], false);
    let mut b = assignment(PAGE_B, Some(&webclass), "HOPPII課題");
    b["properties"]["取得元"]["select"] = json!({"id":"option-wc","name":"WebClass"});
    b["properties"]["期限"]["date"] = json!({"start":"2026-11-28T08:30:00+09:30"});
    b["properties"]["状態"]["status"] = json!({"id":"todo","name":"進行中"});
    links(&mut b, &[COURSE], false);
    let mut manual = assignment(MANUAL, None, "");
    manual["properties"]["取得元"]["select"] = Value::Null;
    manual["properties"]["優先度"]["select"] = Value::Null;
    manual["properties"]["提出URL"]["url"] = Value::Null;
    manual["properties"]["状態"]["status"] = json!({"id":"other","name":"完了"});
    links(&mut manual, &[COURSE], true);
    let mut no_status = assignment(PAGE_C, None, "手入力");
    no_status["properties"]["状態"]["status"] = Value::Null;

    let relation_path = format!("/v1/pages/{MANUAL}/properties/R%3Ael");
    let mut script = full_schema();
    script.extend([
        query(vec![b, a], Some("assignments-next")).check(|url, body| {
            assert_eq!(body, &json!({"page_size":100,"result_type":"page"}));
            let request = reqwest::Url::parse(&format!("http://localhost{url}")).unwrap();
            let ids: Vec<_> = request
                .query_pairs()
                .map(|(key, value)| {
                    assert_eq!(key, "filter_properties");
                    value.into_owned()
                })
                .collect();
            assert_eq!(
                ids,
                [
                    "title", "due", "R%3Ael", "url", "sync", "orig", "private", "urgency", "notes"
                ]
            );
        }),
        query(vec![manual, no_status], None).check(|_, body| {
            assert_eq!(body["start_cursor"], "assignments-next");
            assert!(body.get("filter").is_none());
        }),
        Exchange::json(
            "GET",
            &relation_path,
            item_list(&[COURSE], Some("relation-next")),
        ),
        Exchange::json(
            "GET",
            &relation_path,
            item_list(&[OLD_COURSE, PAGE_D], None),
        )
        .check(|url, _| assert!(url.contains("start_cursor=relation-next"))),
        courses(
            vec![course(COURSE, "改名後の正式名")],
            Some("course-next"),
            None,
        ),
        courses(
            vec![course(OLD_COURSE, "別の授業")],
            None,
            Some("course-next"),
        ),
    ]);
    let (client, server) = mock(script);
    let snapshot = client
        .read_assignment_snapshot(&target(), &read_properties())
        .unwrap();
    server.join().unwrap();
    assert_eq!(client.read_counts(), (8, 0));
    assert_eq!(snapshot.assignments_data_source_id, A);
    assert_eq!(snapshot.courses_data_source_id, C);
    let [a, b, manual, no_status] = snapshot.assignments.as_slice() else {
        panic!("expected four active assignments");
    };
    assert_eq!(a.page_id, PAGE_A);
    assert_eq!(a.title, "  【旧授業名】課題  ");
    assert_eq!(
        a.deadline,
        Some(Deadline::DateOnly(
            chrono::NaiveDate::from_ymd_opt(2026, 11, 28).unwrap()
        ))
    );
    assert!(a.deadline_offset.is_none());
    assert_eq!(a.sync_key.as_ref(), Some(&moodle));
    assert_eq!(a.source.as_ref().unwrap().id, "option-md");
    assert_eq!(a.completed, Some(true));
    assert_eq!(a.status.as_ref().unwrap().name, "完了から改名");
    assert_eq!(a.priority.as_ref().unwrap().name, "高");
    assert_eq!(a.notes, "提出先 資料x^2");
    assert_eq!(
        a.submission_url.as_deref(),
        Some("https://example.invalid/?synthetic-secret")
    );
    assert_eq!(
        a.page_url,
        format!("https://notion.example.invalid/{PAGE_A}")
    );
    assert_eq!(a.last_edited_time.to_rfc3339(), "2026-11-20T00:00:00+00:00");
    assert_eq!(a.courses[0].title.as_deref(), Some("改名後の正式名"));
    assert!(a.diagnostics.is_empty());
    assert_eq!(b.sync_key.as_ref(), Some(&webclass));
    assert_eq!(b.source.as_ref().unwrap().name, "WebClass");
    assert_eq!(b.completed, Some(false));
    assert_eq!(
        b.deadline,
        Some(Deadline::DateTime("2026-11-27T23:00:00Z".parse().unwrap()))
    );
    assert_eq!(b.deadline_offset.unwrap().local_minus_utc(), 34_200);
    assert_eq!(manual.page_id, MANUAL);
    assert!(manual.sync_key.is_none() && manual.source.is_none() && manual.deadline.is_none());
    assert!(manual.priority.is_none() && manual.submission_url.is_none());
    assert_eq!(manual.title, "");
    assert_eq!(manual.completed, None);
    assert_eq!(manual.status.as_ref().unwrap().id, "other");
    assert_eq!(
        manual
            .courses
            .iter()
            .map(|course| (course.page_id.as_str(), course.title.as_deref()))
            .collect::<Vec<_>>(),
        [
            (COURSE, Some("改名後の正式名")),
            (OLD_COURSE, Some("別の授業")),
            (PAGE_D, None)
        ]
    );
    assert_eq!(
        manual.diagnostics,
        [
            NotionAssignmentDiagnostic::EmptyTitle,
            NotionAssignmentDiagnostic::CompletionUnknown,
            NotionAssignmentDiagnostic::UnresolvedCourse {
                page_id: PAGE_D.into()
            },
        ]
    );
    assert!(
        no_status.status.is_none() && no_status.completed.is_none() && no_status.courses.is_empty()
    );
}

#[test]
fn empty_snapshot_needs_only_reader_and_two_sources() {
    const CHILD: &str = "ASSIGNMENT_MANAGER_READ_SNAPSHOT_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let directory = tempfile::tempdir().unwrap();
        let output = crate::test_spawn_gate::spawn(
            std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "notion::http_tests::snapshot::empty_snapshot_needs_only_reader_and_two_sources",
                "--nocapture",
            ])
            .current_dir(directory.path())
            .env(CHILD, "1")
            .env("LOCALAPPDATA", directory.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped()),
    )
    .unwrap()
    .wait_with_output()
    .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
        return;
    }

    let mut assignments_source = assignment_schema();
    assignments_source["properties"]["取得元"]["select"]["options"] = json!([]);
    let mut script = schemas(assignments_source, course_schema());
    script.push(query(vec![], None));
    let (client, server) = mock(script);
    let mut config = target();
    config.course_rules = Some(CourseRulesTarget {
        data_source_id: "invalid-unrelated-rules".into(),
        source: String::new(),
        scope: String::new(),
        external_id: String::new(),
        term: String::new(),
        course: String::new(),
        status: String::new(),
        course_term: String::new(),
        setup: None,
    });
    assert!(
        client
            .read_assignment_snapshot(&config, &read_properties())
            .unwrap()
            .assignments
            .is_empty()
    );
    server.join().unwrap();
    assert_eq!(client.read_counts(), (3, 0));
}

#[test]
fn current_course_title_is_read_in_four_requests() {
    let mut row = assignment(MANUAL, None, "existing title");
    links(&mut row, &[COURSE], false);
    for name in ["old course title", "renamed course"] {
        let mut script = full_schema();
        script.extend([
            query(vec![row.clone()], None),
            courses(vec![course(COURSE, name)], None, None),
        ]);
        let (client, server) = mock(script);
        let snapshot = client
            .read_assignment_snapshot(&target(), &read_properties())
            .unwrap();
        server.join().unwrap();
        assert_eq!(client.read_counts(), (4, 0));
        assert_eq!(
            snapshot.assignments[0].courses[0].title.as_deref(),
            Some(name)
        );
        assert_eq!(snapshot.assignments[0].title, "existing title");
    }
}

fn expect_error(script: Vec<Exchange>, expected: NotionError) {
    let (client, server) = mock(script);
    assert_eq!(
        client
            .read_assignment_snapshot(&target(), &read_properties())
            .err(),
        Some(expected)
    );
    server.join().unwrap();
}

#[test]
fn schema_and_completion_mappings_fail_closed() {
    let mut wrong_kind = assignment_schema();
    wrong_kind["properties"]["状態"]["type"] = json!("select");
    let mut wrong_relation = assignment_schema();
    wrong_relation["properties"]["授業"]["relation"]["data_source_id"] = json!(A);
    let mut status_drift = assignment_schema();
    status_drift["properties"]["状態"]["status"]["options"][0]["id"] = json!("new-id");
    let mut no_course_title = course_schema();
    no_course_title["properties"] = json!({});
    for script in [
        schemas(wrong_kind, course_schema()),
        schemas(wrong_relation, course_schema()),
        schemas(status_drift, course_schema()),
        schemas(assignment_schema(), no_course_title),
    ] {
        expect_error(script, NotionError::SchemaMismatch);
    }
    let (client, server) = mock(vec![]);
    let mut properties = read_properties();
    properties.incomplete_status_ids.push("done".into());
    assert_eq!(
        client
            .read_assignment_snapshot(&target(), &properties)
            .err(),
        Some(NotionError::Configuration)
    );
    server.join().unwrap();
}

#[test]
fn invalid_assignment_properties_and_unsupported_dates_are_errors() {
    for (field, value, expected) in [
        ("状態", Value::Null, NotionError::InvalidResponse),
        (
            "状態",
            json!({"id":"private","type":"status","status":{"id":"made-up","name":"完了"}}),
            NotionError::InvalidResponse,
        ),
        (
            "メモ",
            json!({"id":"notes","type":"rich_text","rich_text":[{"type":"equation","equation":{}}]}),
            NotionError::InvalidResponse,
        ),
        (
            "期限",
            json!({"id":"due","type":"date","date":{"start":"2026-11-20","end":"2026-11-21"}}),
            NotionError::UnsupportedProperty,
        ),
        (
            "期限",
            json!({"id":"due","type":"date","date":{"start":"2026-11-20T15:00:00","time_zone":"Asia/Tokyo"}}),
            NotionError::UnsupportedProperty,
        ),
        (
            "期限",
            json!({"id":"due","type":"date","date":{"start":"invalid"}}),
            NotionError::UnsupportedProperty,
        ),
    ] {
        let mut row = assignment(MANUAL, None, "manual");
        row["properties"][field] = value;
        let mut script = full_schema();
        script.push(query(vec![row], None));
        expect_error(script, expected);
    }
}

#[test]
fn pagination_cannot_publish_an_incomplete_list() {
    let a = assignment(PAGE_A, None, "first");
    let duplicate = assignment(&PAGE_A.replace('-', "").to_uppercase(), None, "duplicate");
    let mut moved = assignment(PAGE_B, None, "moved");
    moved["parent"]["data_source_id"] = json!(C);
    let mut trashed = assignment(PAGE_B, None, "trashed");
    trashed["in_trash"] = json!(true);
    let mut archived = assignment(PAGE_B, None, "archived");
    archived["archived"] = json!(true);
    let mut missing_cursor = list(vec![], None);
    missing_cursor["has_more"] = json!(true);
    let mut incomplete = list(vec![], None);
    incomplete["request_status"] = json!({"type":"incomplete"});
    for (second, expected) in [
        (
            query(vec![duplicate], None),
            NotionError::IncompleteSnapshot,
        ),
        (query(vec![moved], None), NotionError::IncompleteSnapshot),
        (query(vec![trashed], None), NotionError::IncompleteSnapshot),
        (query(vec![archived], None), NotionError::IncompleteSnapshot),
        (query(vec![], Some("next")), NotionError::IncompleteSnapshot),
        (
            Exchange::json("POST", ASSIGNMENTS_QUERY, missing_cursor),
            NotionError::IncompleteSnapshot,
        ),
        (
            Exchange::json("POST", ASSIGNMENTS_QUERY, incomplete),
            NotionError::IncompleteSnapshot,
        ),
        (
            Exchange::error("POST", ASSIGNMENTS_QUERY, 403, ""),
            NotionError::Forbidden,
        ),
    ] {
        let mut script = full_schema();
        script.extend([query(vec![a.clone()], Some("next")), second]);
        expect_error(script, expected);
    }
}

#[test]
fn pagination_limit_never_returns_the_accumulated_rows() {
    let mut script = full_schema();
    script.push(query(vec![assignment(PAGE_A, None, "first")], Some("0")));
    script.extend((1..200).map(|index| query(vec![], Some(&index.to_string()))));
    expect_error(script, NotionError::IncompleteSnapshot);
}

#[test]
fn malformed_and_incomplete_manual_relations_abort_the_snapshot() {
    let mut row = assignment(MANUAL, None, "manual");
    for (ids, expected) in [
        (vec![COURSE, COURSE], NotionError::IncompleteSnapshot),
        (vec!["invalid-id"], NotionError::InvalidResponse),
    ] {
        links(&mut row, &ids, false);
        let mut script = full_schema();
        script.push(query(vec![row.clone()], None));
        expect_error(script, expected);
    }
    links(&mut row, &[COURSE], true);
    let path = format!("/v1/pages/{MANUAL}/properties/R%3Ael");
    let mut script = full_schema();
    script.extend([
        query(vec![row], None),
        Exchange::json("GET", &path, item_list(&[COURSE], Some("next"))),
        Exchange::error("GET", &path, 404, ""),
    ]);
    expect_error(script, NotionError::NotFound);
}

#[test]
fn failure_on_a_later_course_page_aborts_the_snapshot() {
    let mut row = assignment(PAGE_A, None, "first");
    links(&mut row, &[COURSE], false);
    let mut script = full_schema();
    script.extend([
        query(vec![row], None),
        courses(vec![course(COURSE, "first course")], Some("next"), None),
        Exchange::error("POST", format!("/v1/data_sources/{C}/query"), 403, ""),
    ]);
    expect_error(script, NotionError::Forbidden);
}

#[test]
fn read_retries_are_bounded_per_page() {
    let mut script = full_schema();
    script.extend([
        query(vec![assignment(PAGE_A, None, "first")], Some("next")),
        Exchange::error("POST", ASSIGNMENTS_QUERY, 429, "Retry-After: 0\r\n"),
        Exchange::error("POST", ASSIGNMENTS_QUERY, 529, "Retry-After: 0\r\n"),
        query(vec![], None).check(|_, body| assert_eq!(body["start_cursor"], "next")),
    ]);
    let (client, server) = mock(script);
    assert_eq!(
        client
            .read_assignment_snapshot(&target(), &read_properties())
            .unwrap()
            .assignments
            .len(),
        1
    );
    server.join().unwrap();
    assert_eq!(client.read_counts(), (4, 2));

    let mut script = full_schema();
    script.push(query(vec![assignment(PAGE_A, None, "first")], Some("next")));
    script.extend((0..3).map(|_| Exchange::drop_response("POST", ASSIGNMENTS_QUERY)));
    expect_error(script, NotionError::Transport);
}

#[test]
fn response_timeout_aborts_the_snapshot_after_three_attempts() {
    let mut script = full_schema();
    script.extend((0..3).map(|_| {
        Exchange::drop_response("POST", ASSIGNMENTS_QUERY).check(|_, _| {
            thread::sleep(Duration::from_millis(180));
        })
    }));
    let (client, server) = mock_with_timeout(script, Duration::from_millis(150));
    assert_eq!(
        client
            .read_assignment_snapshot(&target(), &read_properties())
            .err(),
        Some(NotionError::Timeout)
    );
    server.join().unwrap();
    assert_eq!(client.read_counts(), (3, 2));
}
