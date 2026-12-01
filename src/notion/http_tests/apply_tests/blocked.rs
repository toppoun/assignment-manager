//! Phase 3E-5E-5B: a `public_api_request_blocked` write in the LMS apply keeps
//! the rule of any other 429: the create reservation is released, and the next
//! run matches by sync key before it creates anything. A mock fails the test on
//! any request beyond its script, so each script also bounds the POSTs.

use super::*;

fn blocked(method: &'static str, path: impl Into<String>) -> Exchange {
    Exchange::error(method, path, 429, "").with_body(
        json!({"additional_data":{"rate_limit_reason":"public_api_request_blocked"}}).to_string(),
    )
}

/// One run that reserves a create and is blocked on its only POST.
fn blocked_create(directory: &tempfile::TempDir, source: &SyncInput) {
    let mut script = apply_exchanges(vec![]);
    script.push(exact(key("a"), vec![]));
    // No retry, no readback and no further write.
    script.push(blocked("POST", "/v1/pages"));
    let (client, server) = mock(script);
    let report = apply(&client, source, &[], directory);
    assert_eq!(report.error, Some(NotionError::RequestBlocked));
    assert_eq!((report.counts.create, report.counts.deferred), (0, 1));
    assert_eq!(report.pending, 0);
    server.join().unwrap();
}

fn binding_page(directory: &tempfile::TempDir) -> Option<String> {
    StateStore::read(&directory.path().join("state.sqlite3"), A)
        .unwrap()
        .unwrap()
        .bindings
        .get(&key("a"))
        .and_then(|binding| binding.page_id.clone())
}

#[test]
fn a_blocked_create_that_was_not_applied_is_created_once_by_the_next_run() {
    let source = input(vec![candidate("a", "Task")]);
    let directory = apply_state();
    blocked_create(&directory, &source);
    assert_eq!(binding_page(&directory), None);

    let created = task(PAGE_A, Some(&key("a")), "Task");
    let mut script = apply_exchanges(vec![]);
    script.push(exact(key("a"), vec![]));
    script.push(Exchange::json("POST", "/v1/pages", created.clone()));
    script.extend(apply_exchanges(vec![created]));
    let (client, server) = mock(script);
    assert_eq!(apply(&client, &source, &[], &directory).counts.create, 1);
    let again = apply(&client, &source, &[], &directory);
    assert_eq!((again.counts.create, again.counts.unchanged), (0, 1));
    assert_eq!(binding_page(&directory).as_deref(), Some(PAGE_A));
    server.join().unwrap();
}

#[test]
fn a_blocked_create_that_was_applied_is_matched_by_its_sync_key() {
    let source = input(vec![candidate("a", "Task")]);
    let applied = || task(PAGE_A, Some(&key("a")), "Task");

    // The full snapshot already shows the page.
    let directory = apply_state();
    blocked_create(&directory, &source);
    let (client, server) = mock(apply_exchanges(vec![applied()]));
    let report = apply(&client, &source, &[], &directory);
    assert_eq!((report.counts.create, report.counts.unchanged), (0, 1));
    assert_eq!(binding_page(&directory).as_deref(), Some(PAGE_A));
    server.join().unwrap();

    // The snapshot lags, and the key query before the POST finds it.
    let directory = apply_state();
    blocked_create(&directory, &source);
    let mut script = apply_exchanges(vec![]);
    script.push(exact(key("a"), vec![applied()]));
    let (client, server) = mock(script);
    let report = apply(&client, &source, &[], &directory);
    assert_eq!((report.counts.create, report.counts.deferred), (0, 1));
    assert_eq!(report.pending, 0);
    assert_eq!(binding_page(&directory).as_deref(), Some(PAGE_A));
    server.join().unwrap();
}

/// An update is treated as any 429: one PATCH, no readback, and the next run
/// plans again from a new snapshot.
#[test]
fn a_blocked_update_is_not_repeated_or_counted() {
    let sync_key = key("a");
    let source = input(vec![candidate("a", "New")]);
    let directory = apply_state();
    let old = task(PAGE_A, Some(&sync_key), "Old");
    let path = format!("/v1/pages/{PAGE_A}");
    let mut script = apply_exchanges(vec![old.clone()]);
    script.push(get_task(old.clone()));
    script.push(blocked("PATCH", &path));
    // Applied despite the answer: the next snapshot shows it as unchanged.
    script.extend(apply_exchanges(vec![task(PAGE_A, Some(&sync_key), "New")]));
    let (client, server) = mock(script);
    let report = apply(&client, &source, &[], &directory);
    assert_eq!(report.error, Some(NotionError::RequestBlocked));
    assert_eq!((report.counts.update, report.counts.deferred), (0, 1));
    assert_eq!(report.pending, 0);
    assert_eq!(binding_page(&directory).as_deref(), Some(PAGE_A));
    let next = apply(&client, &source, &[], &directory);
    assert_eq!((next.counts.update, next.counts.unchanged), (0, 1));
    server.join().unwrap();
}
