use chrono::{DateTime, TimeDelta, Utc};

use super::*;

const ACCOUNT: &str = "12345";
const ROOT: &str = "TaskA";
const CHILD: &str = "TaskB";
const GRANDCHILD: &str = "TaskC";
const OTHER: &str = "TaskD";
const SECTION: &str = "SectionA";
const SYNC: &str = "/api/v1/sync";
const PROJECT_PATH: &str = "/api/v1/projects/ProjectABC";
const ACTIVE: &str = "/api/v1/tasks";
const HISTORY: &str = "/api/v1/tasks/completed/by_completion_date";

struct Fixture {
    now: DateTime<Utc>,
}

impl Fixture {
    fn new() -> Self {
        Self { now: Utc::now() }
    }

    fn probe<'a>(&self, open: &[&'a str], completed: &[&'a str]) -> CompletionWriteProbe<'a> {
        CompletionWriteProbe::new(
            ACCOUNT,
            PROJECT,
            ROOT,
            (self.now - TimeDelta::hours(1))..(self.now + TimeDelta::hours(1)),
            open,
            completed,
        )
        .unwrap()
    }

    fn done(&self, mut row: Value) -> Value {
        row["checked"] = json!(true);
        row["completed_at"] = json!(self.now - TimeDelta::minutes(5));
        row["updated_at"] = json!(self.now - TimeDelta::minutes(5));
        row
    }

    fn capture(&self, details: &[&str], rows: &[Value]) -> Vec<Exchange> {
        let mut exchanges = vec![
            account(ACCOUNT),
            test_project("AssignmentManager Test", false),
        ];
        let listed = rows
            .iter()
            .filter(|row| row["checked"] == false && row["is_deleted"] == false)
            .cloned()
            .collect();
        exchanges.push(active_reply(None, page(listed, None)));
        let completed: Vec<_> = rows
            .iter()
            .filter(|row| row["checked"] == true)
            .cloned()
            .collect();
        exchanges.push(self.completed_reply(200, json!({"items": completed})));
        for &id in details {
            exchanges.push(match rows.iter().find(|row| row["id"] == id) {
                Some(row) => reply("GET", path(id), row.clone()),
                None => respond("GET", path(id), 404, "", String::new(), |_| {}),
            });
        }
        if details.iter().any(|id| {
            rows.iter()
                .any(|row| row["id"] == *id && row["section_id"] == SECTION)
        }) {
            exchanges.push(reply(
                "GET",
                "/api/v1/sections/SectionA",
                json!({
                    "id": SECTION, "project_id": PROJECT, "user_id": ACCOUNT,
                    "is_deleted": false, "is_archived": false, "updated_at": self.now
                }),
            ));
        }
        exchanges
    }

    fn completed_reply(&self, status: u16, body: Value) -> Exchange {
        let now = self.now;
        respond(
            "GET",
            HISTORY,
            status,
            "",
            body.to_string(),
            move |request| {
                let query = request.query();
                assert_eq!(query.len(), 4);
                assert_eq!(query["project_id"], PROJECT);
                assert_eq!(query["limit"], "50");
                assert_eq!(
                    query["since"].parse::<DateTime<Utc>>().unwrap(),
                    now - TimeDelta::hours(1)
                );
                assert_eq!(
                    query["until"].parse::<DateTime<Utc>>().unwrap(),
                    now + TimeDelta::hours(1)
                );
            },
        )
    }
}

fn account(id: &str) -> Exchange {
    respond(
        "POST",
        SYNC,
        200,
        "",
        json!({"user":{"id":id,"email":"private@example.invalid"}}).to_string(),
        |request| {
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

fn test_project(name: &str, shared: bool) -> Exchange {
    let mut project = project();
    project["name"] = json!(name);
    project["is_shared"] = json!(shared);
    reply("GET", PROJECT_PATH, project)
}

fn path(id: &str) -> &'static str {
    match id {
        ROOT => "/api/v1/tasks/TaskA",
        CHILD => "/api/v1/tasks/TaskB",
        GRANDCHILD => "/api/v1/tasks/TaskC",
        OTHER => "/api/v1/tasks/TaskD",
        _ => panic!("unknown fixture task"),
    }
}

fn row(id: &str, parent: Option<&str>, section: Option<&str>) -> Value {
    let mut row = task(id, Value::Null);
    row["content"] = json!(format!("AM3E3-private-title-{id}"));
    row["description"] = json!("private fixture text");
    row["parent_id"] = json!(parent);
    row["section_id"] = json!(section);
    row
}

fn active_reply(cursor: Option<&'static str>, body: Value) -> Exchange {
    respond("GET", ACTIVE, 200, "", body.to_string(), move |request| {
        let query = request.query();
        assert_eq!(query.len(), 2 + usize::from(cursor.is_some()));
        assert_eq!(query["project_id"], PROJECT);
        assert_eq!(query["limit"], "200");
        assert_eq!(query.get("cursor").map(String::as_str), cursor);
    })
}

enum Receipt {
    Ok,
    Reject,
    Disconnect,
}

fn complete(receipt: Receipt) -> Exchange {
    Box::new(move |request, mut stream| {
        assert_eq!(request.method, "POST");
        assert_eq!(request.url.path(), SYNC);
        let form = request.form();
        assert_eq!(form.len(), 1);
        let commands: Value = serde_json::from_str(&form["commands"]).unwrap();
        let uuid = commands[0]["uuid"].as_str().unwrap();
        assert!(valid_uuid(uuid));
        assert_eq!(
            commands,
            json!([{"type":"item_complete","uuid":uuid,"args":{"id":ROOT}}])
        );
        let status = match receipt {
            Receipt::Ok => json!("ok"),
            Receipt::Reject => json!({"error_code":20,"http_code":400,"error":"sensitive body"}),
            Receipt::Disconnect => return,
        };
        let body = json!({"sync_status": {uuid:status}}).to_string();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    })
}

fn run(
    script: Vec<Exchange>,
    probe: &CompletionWriteProbe<'_>,
    approve: impl FnOnce(&Value) -> bool,
) -> Value {
    let requests = script.len();
    let (client, server) = mock(script);
    let report = probe.run(&client, approve);
    assert_eq!(report["api_requests"], requests);
    assert!(report["elapsed_ms"].is_u64());
    let encoded = report.to_string();
    for private in [
        TOKEN,
        "private fixture text",
        "private-title",
        "private@example.invalid",
        "sensitive body",
    ] {
        assert!(!encoded.contains(private));
    }
    server.finish();
    report
}

fn must_not_approve(_: &Value) -> bool {
    panic!("blocked observation must not reach the approval prompt")
}

#[test]
fn write_probe_completes_only_the_named_standalone_task_with_or_without_section() {
    let fixture = Fixture::new();
    for section in [None, Some(SECTION)] {
        let root = row(ROOT, None, section);
        let other = row(OTHER, None, None);
        let before = [root.clone(), other.clone()];
        let after = [fixture.done(root), other];
        let mut script = fixture.capture(&[ROOT], &before);
        script.extend(fixture.capture(&[ROOT], &before));
        script.push(complete(Receipt::Ok));
        script.extend(fixture.capture(&[ROOT], &after));
        let mut approved_uuid = Value::Null;
        let result = run(script, &fixture.probe(&[], &[]), |review| {
            assert_eq!(review["task_id"], ROOT);
            assert_eq!(
                review["before"]["tasks"][0]["individual"]["section_id"],
                json!(section)
            );
            approved_uuid = review["command_uuid"].clone();
            true
        });
        assert_eq!(result["status"], "confirmed");
        assert_eq!(result["command_uuid"], approved_uuid);
        assert_eq!(result["api_response"]["status"], "ok");
        assert_eq!(result["after"]["tasks"][0]["history_matches"], 1);
        assert_eq!(result["after"]["tasks"][0]["in_active_list"], false);
        assert_eq!(result["readback"]["unexpected_change"], false);
        assert!(!result.to_string().contains(OTHER));
    }
}

#[test]
fn write_probe_cancel_does_not_send_or_recheck() {
    let fixture = Fixture::new();
    let script = fixture.capture(&[ROOT], &[row(ROOT, None, None)]);
    let result = run(script, &fixture.probe(&[], &[]), |_| false);
    assert_eq!(result["status"], "cancelled");
    assert_eq!(result["api_response"]["status"], "not_sent");
}

#[test]
fn write_probe_stops_before_task_reads_for_wrong_account_or_project() {
    let fixture = Fixture::new();
    let mut wrong_id = project();
    wrong_id["id"] = json!("OtherProject");
    wrong_id["name"] = json!("AssignmentManager Test");
    for (script, check) in [
        (vec![account("AnotherAccount")], "account_mismatch"),
        (
            vec![account(ACCOUNT), reply("GET", PROJECT_PATH, wrong_id)],
            "project_mismatch",
        ),
        (
            vec![account(ACCOUNT), test_project("Other Project", false)],
            "ineligible_test_project",
        ),
        (
            vec![
                account(ACCOUNT),
                test_project("AssignmentManager Test", true),
            ],
            "ineligible_test_project",
        ),
    ] {
        let result = run(script, &fixture.probe(&[], &[]), must_not_approve);
        assert_eq!(result["status"], "blocked");
        assert_eq!(result["before"]["issues"][0]["check"], check);
    }
}

#[test]
fn write_probe_refuses_wrong_deleted_recurring_or_synced_tasks() {
    let fixture = Fixture::new();
    for (key, value) in [
        ("project_id", json!("DifferentProject")),
        ("user_id", json!("DifferentAccount")),
        ("is_deleted", json!(true)),
        ("due", json!({"date":"2026-11-28","is_recurring":true})),
        (
            "description",
            json!("[Notionで開く](https://www.notion.so/synthetic)"),
        ),
        ("content", json!("AM3E-Metadata-A")),
    ] {
        let listed = row(ROOT, None, None);
        let mut detail = listed.clone();
        detail[key] = value;
        let mut script = fixture.capture(&[ROOT], &[listed]);
        script[4] = reply("GET", path(ROOT), detail);
        let result = run(script, &fixture.probe(&[], &[]), must_not_approve);
        assert_eq!(result["status"], "blocked", "{key}");
    }
}

#[test]
fn write_probe_does_not_request_individual_ids_absent_from_project_lists() {
    let fixture = Fixture::new();
    let script = fixture.capture(&[], &[row(OTHER, None, None)]);
    let result = run(script, &fixture.probe(&[], &[]), must_not_approve);
    assert_eq!(
        result["before"]["issues"][0]["check"],
        "task_absent_from_project"
    );
    assert_eq!(result["api_response"]["status"], "not_sent");
}

#[test]
fn write_probe_requires_every_open_descendant_and_reads_all_active_pages() {
    let fixture = Fixture::new();
    let root = row(ROOT, None, None);
    let child = row(CHILD, Some(ROOT), None);
    let grandchild = row(GRANDCHILD, Some(CHILD), None);
    for declared in [&[][..], &[CHILD][..], &[CHILD, OTHER][..]] {
        let detail_ids: Vec<_> = std::iter::once(ROOT)
            .chain(declared.iter().copied())
            .collect();
        let rows = [
            root.clone(),
            child.clone(),
            grandchild.clone(),
            row(OTHER, None, None),
        ];
        let mut script = fixture.capture(&detail_ids, &rows);
        let active_index = 2;
        script[active_index] =
            active_reply(None, page(vec![root.clone(), child.clone()], Some("next")));
        script.insert(
            active_index + 1,
            active_reply(
                Some("next"),
                page(vec![grandchild.clone(), rows[3].clone()], None),
            ),
        );
        let result = run(script, &fixture.probe(declared, &[]), must_not_approve);
        assert_eq!(result["status"], "blocked");
        assert_eq!(result["reason"], "unapproved_open_descendants");
        assert_eq!(
            result["before"]["observed_descendants"],
            json!([
                {"id":CHILD,"in_active_list":true},{"id":GRANDCHILD,"in_active_list":true}
            ])
        );
    }
}

#[test]
fn write_probe_propagation_confirms_exactly_the_declared_open_children() {
    let fixture = Fixture::new();
    let ids = [ROOT, CHILD, GRANDCHILD];
    let before = [
        row(ROOT, None, None),
        row(CHILD, Some(ROOT), None),
        row(GRANDCHILD, Some(CHILD), None),
    ];
    let after = before.clone().map(|row| fixture.done(row));
    let mut script = fixture.capture(&ids, &before);
    script.extend(fixture.capture(&ids, &before));
    script.push(complete(Receipt::Ok));
    script.extend(fixture.capture(&ids, &after));
    let result = run(script, &fixture.probe(&[GRANDCHILD, CHILD], &[]), |_| true);
    assert_eq!(result["status"], "confirmed");
    for row in result["after"]["tasks"].as_array().unwrap() {
        assert_eq!(row["individual"]["checked"], true);
        assert_eq!(row["history_matches"], 1);
    }

    // Every declared ID must also be a descendant. A distinct standalone
    // task in the same eligible project cannot be approved through this mode.
    let mut declared = before.to_vec();
    declared.push(row(OTHER, None, None));
    let result = run(
        fixture.capture(&[ROOT, CHILD, GRANDCHILD, OTHER], &declared),
        &fixture.probe(&[CHILD, GRANDCHILD, OTHER], &[]),
        must_not_approve,
    );
    assert_eq!(result["reason"], "descendants_mismatch");
}

#[test]
fn write_probe_checks_open_descendants_beneath_a_completed_ancestor() {
    let fixture = Fixture::new();
    let root = row(ROOT, None, None);
    let child = fixture.done(row(CHILD, Some(ROOT), None));
    let grandchild = row(GRANDCHILD, Some(CHILD), None);
    let before = [root.clone(), child.clone(), grandchild.clone()];
    let result = run(
        fixture.capture(&[ROOT, CHILD], &before),
        &fixture.probe(&[], &[CHILD]),
        must_not_approve,
    );
    assert_eq!(result["reason"], "unapproved_open_descendants");

    let ids = [ROOT, CHILD, GRANDCHILD];
    let mut script = fixture.capture(&ids, &before);
    script.extend(fixture.capture(&ids, &before));
    script.push(complete(Receipt::Ok));
    script.extend(fixture.capture(&ids, &[fixture.done(root), child, fixture.done(grandchild)]));
    let result = run(script, &fixture.probe(&[GRANDCHILD], &[CHILD]), |_| true);
    assert_eq!(result["status"], "confirmed");
    assert_eq!(
        result["readback"]["completed_descendant_times_preserved"][CHILD],
        true
    );
}

#[test]
fn write_probe_rechecks_the_approved_snapshot_before_sending() {
    let fixture = Fixture::new();
    let root = row(ROOT, None, None);
    let mut changed = root.clone();
    changed["updated_at"] = json!(fixture.now);
    let mut script = fixture.capture(&[ROOT], std::slice::from_ref(&root));
    script.extend(fixture.capture(&[ROOT], &[changed]));
    let result = run(script, &fixture.probe(&[], &[]), |_| true);
    assert_eq!(result["status"], "blocked");
    assert_eq!(result["reason"], "changed_after_approval");
    assert!(result["recheck"].is_object());
    assert_eq!(result["api_response"]["status"], "not_sent");

    let mut script = fixture.capture(&[ROOT], std::slice::from_ref(&root));
    script.extend(fixture.capture(&[ROOT], &[root, row(CHILD, Some(ROOT), None)]));
    let result = run(script, &fixture.probe(&[], &[]), |_| true);
    assert_eq!(result["reason"], "unapproved_open_descendants");
}

#[test]
fn write_probe_refuses_incomplete_history_or_unresolved_active_hierarchy() {
    let fixture = Fixture::new();
    let root = row(ROOT, None, None);
    let script = fixture.capture(&[ROOT], &[root.clone(), row(CHILD, Some(GRANDCHILD), None)]);
    let result = run(script, &fixture.probe(&[], &[]), must_not_approve);
    assert_eq!(result["reason"], "inconsistent_hierarchy");

    let mut script = fixture.capture(&[], std::slice::from_ref(&root));
    script[2] = active_reply(None, json!({"results":[root]})); // Missing active terminal cursor.
    let result = run(script, &fixture.probe(&[], &[]), must_not_approve);
    assert_eq!(result["before"]["issues"][0]["check"], "active_list");
    assert_eq!(result["status"], "blocked");

    let mut script = fixture.capture(&[], &[row(ROOT, None, None)]);
    script[3] = fixture.completed_reply(403, json!({"error":"sensitive body"}));
    let result = run(script, &fixture.probe(&[], &[]), must_not_approve);
    assert_eq!(result["before"]["issues"][0]["check"], "completed_history");
    assert_eq!(result["status"], "blocked");
}

#[test]
fn write_probe_refuses_sections_outside_the_verified_project() {
    let fixture = Fixture::new();
    let mut script = fixture.capture(&[ROOT], &[row(ROOT, None, Some(SECTION))]);
    *script.last_mut().unwrap() = reply(
        "GET",
        "/api/v1/sections/SectionA",
        json!({
            "id":SECTION, "project_id":"OtherProject", "user_id":ACCOUNT,
            "is_archived":false, "is_deleted":false
        }),
    );
    let result = run(script, &fixture.probe(&[], &[]), must_not_approve);
    assert_eq!(result["status"], "blocked");
    assert_eq!(result["before"]["issues"][0]["check"], "section");
}

#[test]
fn write_probe_reports_explicit_rejection_and_unknown_without_resending() {
    let fixture = Fixture::new();
    let before = [row(ROOT, None, None)];
    for (receipt, status, after) in [
        (Receipt::Reject, "rejected", before.clone()),
        (
            Receipt::Disconnect,
            "outcome_unknown",
            before.clone().map(|row| fixture.done(row)),
        ),
    ] {
        let mut script = fixture.capture(&[ROOT], &before);
        script.extend(fixture.capture(&[ROOT], &before));
        script.push(complete(receipt));
        script.extend(fixture.capture(&[ROOT], &after));
        let result = run(script, &fixture.probe(&[], &[]), |_| true);
        assert_eq!(result["status"], status);
        assert_eq!(result["api_response"]["status"], status);
        assert_eq!(result["readback"]["complete"], true);
        assert_eq!(result["readback"]["unexpected_change"], false);
    }
}

#[test]
fn write_probe_detects_changes_to_already_completed_descendants() {
    let fixture = Fixture::new();
    let ids = [ROOT, CHILD, GRANDCHILD];
    let root = row(ROOT, None, None);
    let child = fixture.done(row(CHILD, Some(ROOT), None));
    let grandchild = fixture.done(row(GRANDCHILD, Some(CHILD), None));
    let before = [root.clone(), child.clone(), grandchild.clone()];

    for changed in [false, true] {
        let mut observed_child = child.clone();
        if changed {
            observed_child["updated_at"] = json!(fixture.now);
        }
        let mut script = fixture.capture(&ids, &before);
        script.extend(fixture.capture(&ids, &before));
        script.push(complete(Receipt::Ok));
        script.extend(fixture.capture(
            &ids,
            &[
                fixture.done(root.clone()),
                observed_child,
                grandchild.clone(),
            ],
        ));
        let result = run(script, &fixture.probe(&[], &[GRANDCHILD, CHILD]), |_| true);
        assert_eq!(
            result["status"],
            if changed {
                "unexpected_change"
            } else {
                "confirmed"
            }
        );
        assert_eq!(result["readback"]["unexpected_change"], changed);
        assert_eq!(
            result["readback"]["completed_descendant_times_preserved"][CHILD],
            !changed
        );
        assert_eq!(
            result["readback"]["completed_descendant_times_preserved"][GRANDCHILD],
            true
        );
    }
}

#[test]
fn write_probe_keeps_partial_readback_when_individual_read_fails() {
    let fixture = Fixture::new();
    let root = row(ROOT, None, None);
    let before = [root.clone()];
    let mut script = fixture.capture(&[ROOT], &before);
    script.extend(fixture.capture(&[ROOT], &before));
    script.push(complete(Receipt::Ok));
    let mut after = fixture.capture(&[ROOT], &[fixture.done(root)]);
    after[4] = respond("GET", path(ROOT), 404, "", String::new(), |_| {});
    script.extend(after);
    let result = run(script, &fixture.probe(&[], &[]), |_| true);
    assert_eq!(result["status"], "readback_failed");
    assert_eq!(result["api_response"]["status"], "ok");
    assert_eq!(result["after"]["issues"][0]["check"], "task_detail");
    assert_eq!(result["after"]["tasks"][0]["history_matches"], 1);
    assert_eq!(result["readback"]["complete"], false);
}

#[test]
fn write_probe_detects_an_unexpected_child_or_other_project_change_after_send() {
    let fixture = Fixture::new();
    let root = row(ROOT, None, None);
    let mut script = fixture.capture(&[ROOT], std::slice::from_ref(&root));
    script.extend(fixture.capture(&[ROOT], std::slice::from_ref(&root)));
    script.push(complete(Receipt::Ok));
    script.extend(fixture.capture(
        &[ROOT],
        &[
            fixture.done(root),
            fixture.done(row(CHILD, Some(ROOT), None)),
        ],
    ));
    let result = run(script, &fixture.probe(&[], &[]), |_| true);
    assert_eq!(result["status"], "unexpected_change");
    assert_eq!(result["readback"]["other_project_rows_changed"], true);
    assert_eq!(result["after"]["observed_descendants"][0]["id"], CHILD);
}
