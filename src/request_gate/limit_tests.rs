//! What each client records for `Retry-After`, and which 429 answers it retries.
//! Loopback only. A mock fails the test on any request beyond its script.

use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::{Duration, Instant},
};

use super::RateLimit;
use crate::{
    notion::{NotionClient, NotionError, http_tests as notion},
    todoist::{
        SyncCommand, SyncError, TodoistError,
        tests::{self as todoist, Exchange},
    },
};

fn limit(seconds: Option<u64>, blocked: bool) -> RateLimit {
    RateLimit {
        retry_after: seconds.map(Duration::from_secs),
        blocked,
    }
}

fn todoist_answer(status: u16, headers: &'static str, body: &str) -> Exchange {
    todoist::respond("POST", "/api/v1/sync", status, headers, body.into(), |_| {})
}

const ACCOUNT_OK: &str = r#"{"user":{"id":"SyntheticAccount"}}"#;

#[test]
fn todoist_records_only_the_limit_it_gave_up_on() {
    // (headers, body, attempts, recorded seconds). Delays over five seconds are
    // neither waited for nor shortened.
    for (headers, body, attempts, seconds) in [
        ("", "{}", 3, None),
        ("Retry-After: 0\r\n", "{}", 3, Some(0)),
        ("Retry-After: 1\r\n", "{}", 3, Some(1)),
        ("Retry-After: 6\r\n", "{}", 1, Some(6)),
        ("Retry-After: soon\r\n", "{}", 3, None),
        ("Retry-After: -1\r\n", "{}", 3, None),
        ("", r#"{"error_extra":{"retry_after":7}}"#, 1, Some(7)),
        (
            "Retry-After: 9\r\n",
            r#"{"error_extra":{"retry_after":7}}"#,
            1,
            Some(9),
        ),
    ] {
        let script = (0..attempts)
            .map(|_| todoist_answer(429, headers, body))
            .collect();
        let (client, mock) = todoist::mock(script);
        assert_eq!(client.account().err(), Some(TodoistError::RateLimited));
        assert_eq!(
            client.rate_limit_record().get(),
            Some(limit(seconds, false)),
            "{headers}{body}"
        );
        mock.finish();
    }
}

#[test]
fn todoist_forgets_nothing_it_never_recorded() {
    // A retry gets past the limit: nothing is recorded, and its delay does not
    // appear in a later limit.
    let (client, mock) = todoist::mock(vec![
        todoist_answer(429, "Retry-After: 1\r\n", "{}"),
        todoist_answer(200, "", ACCOUNT_OK),
        todoist_answer(429, "", "{}"),
        todoist_answer(429, "", "{}"),
        todoist_answer(429, "", "{}"),
    ]);
    client.account().unwrap();
    assert_eq!(client.rate_limit_record().get(), None);
    assert_eq!(client.account().err(), Some(TodoistError::RateLimited));
    assert_eq!(client.rate_limit_record().get(), Some(limit(None, false)));
    mock.finish();

    // Other failures are not limits, even with a Retry-After.
    let (client, mock) = todoist::mock(vec![todoist_answer(503, "Retry-After: 30\r\n", "{}")]);
    assert_eq!(client.account().err(), Some(TodoistError::Http(503)));
    assert_eq!(client.rate_limit_record().get(), None);
    mock.finish();
}

#[test]
fn a_limited_todoist_send_is_sent_once_and_recorded() {
    let (client, mock) = todoist::mock(vec![todoist_answer(429, "Retry-After: 30\r\n", "{}")]);
    let command = SyncCommand::Complete {
        uuid: "00000000-0000-4000-8000-000000000001".into(),
        task_id: "Task".into(),
    };
    assert_eq!(
        client.send_commands(&[command]).err(),
        Some(SyncError::OutcomeUnknown(TodoistError::RateLimited))
    );
    assert_eq!(
        client.rate_limit_record().get(),
        Some(limit(Some(30), false))
    );
    mock.finish();
}

const BOT: &str = "00000000-0000-4000-8000-000000000001";
const SECRET: &str = "synthetic-body-that-must-not-be-kept";

fn notion_answer(status: u16, headers: &'static str, body: String) -> notion::Exchange {
    notion::Exchange::error("GET", "/v1/users/me", status, headers).with_body(body)
}

fn reason(value: &str) -> String {
    format!(r#"{{"message":"{SECRET}","additional_data":{{"rate_limit_reason":"{value}"}}}}"#)
}

/// Run one read against `attempts` identical answers.
fn notion_read(
    attempts: usize,
    status: u16,
    headers: &'static str,
    body: &str,
) -> (NotionError, Option<RateLimit>) {
    let script = (0..attempts)
        .map(|_| notion_answer(status, headers, body.to_owned()))
        .collect();
    let (client, server) = notion::mock(script);
    let error = client.verify_workspace_bot(BOT).unwrap_err();
    let record = client.rate_limit_record().get();
    assert!(!format!("{error:?} {error} {record:?}").contains(SECRET));
    server.join().unwrap();
    (error, record)
}

#[test]
fn notion_records_the_delay_it_was_given() {
    for (headers, attempts, seconds) in [
        ("", 3, None),
        ("Retry-After: 0\r\n", 3, Some(0)),
        ("Retry-After: 1\r\n", 3, Some(1)),
        // Over sixty seconds: one request, no wait, and the value as sent.
        ("Retry-After: 61\r\n", 1, Some(61)),
        ("Retry-After: soon\r\n", 3, None),
    ] {
        assert_eq!(
            notion_read(attempts, 429, headers, "{}"),
            (NotionError::RateLimited, Some(limit(seconds, false))),
            "{headers}"
        );
    }
}

#[test]
fn only_the_documented_reason_stops_notion_retries() {
    let blocked = reason("public_api_request_blocked");
    for (headers, seconds) in [("", None), ("Retry-After: 30\r\n", Some(30))] {
        let started = Instant::now();
        assert_eq!(
            notion_read(1, 429, headers, &blocked),
            (NotionError::RequestBlocked, Some(limit(seconds, true)))
        );
        assert!(started.elapsed() < Duration::from_secs(10), "no wait");
    }
    let oversized = format!(
        r#"{{"pad":"{}","additional_data":{{"rate_limit_reason":"public_api_request_blocked"}}}}"#,
        "x".repeat(32 * 1024)
    );
    for body in [
        "{}".to_owned(),
        reason("connection_rate_limit"),
        reason("public_api_request_blocked_elsewhere"),
        r#"{"additional_data":{"rate_limit_reason":7}}"#.to_owned(),
        r#"{"additional_data":null}"#.to_owned(),
        "not json".to_owned(),
        oversized,
    ] {
        assert_eq!(
            notion_read(3, 429, "", &body),
            (NotionError::RateLimited, Some(limit(None, false))),
            "{}",
            &body[..body.len().min(80)]
        );
    }
    // The reason means nothing on another status, and an overload is not a
    // rate limit.
    assert_eq!(
        notion_read(3, 529, "", &blocked),
        (NotionError::Overloaded, None)
    );
}

#[test]
fn a_notion_retry_that_succeeds_records_nothing() {
    let user = serde_json::json!({
        "object":"user","type":"bot","id":BOT,
        "bot":{"owner":{"type":"workspace","workspace":true}}
    });
    let (client, server) = notion::mock(vec![
        notion_answer(429, "Retry-After: 1\r\n", "{}".into()),
        notion::Exchange::json("GET", "/v1/users/me", user),
    ]);
    client.verify_workspace_bot(BOT).unwrap();
    assert_eq!(client.rate_limit_record().get(), None);
    server.join().unwrap();
}

/// With a requested delay the next request is neither held back nor sent early.
#[test]
fn a_blocked_client_does_not_wait_and_does_not_send_early() {
    let (client, server) = notion::mock(vec![notion_answer(
        429,
        "Retry-After: 30\r\n",
        reason("public_api_request_blocked"),
    )]);
    let started = Instant::now();
    for _ in 0..2 {
        assert_eq!(
            client.verify_workspace_bot(BOT),
            Err(NotionError::RequestBlocked)
        );
    }
    assert!(started.elapsed() < Duration::from_secs(5));
    // The refused request records nothing of its own.
    assert_eq!(
        client.rate_limit_record().get(),
        Some(limit(Some(30), true))
    );
    server.join().unwrap();
}

/// The reason is read up to the limit and not beyond it.
#[test]
fn the_reason_body_limit_is_exact() {
    const LIMIT: usize = 16 * 1024;
    let body = |length: usize| {
        let empty =
            r#"{"pad":"","additional_data":{"rate_limit_reason":"public_api_request_blocked"}}"#;
        let pad = "x".repeat(length - empty.len());
        let body = empty.replacen(r#""pad":"""#, &format!(r#""pad":"{pad}""#), 1);
        assert_eq!(body.len(), length);
        body
    };
    assert_eq!(
        notion_read(1, 429, "", &body(LIMIT)).0,
        NotionError::RequestBlocked
    );
    assert_eq!(
        notion_read(3, 429, "", &body(LIMIT + 1)).0,
        NotionError::RateLimited
    );
}

/// An error body that does not arrive ends with the client's own timeout and is
/// an ordinary rate limit.
#[test]
fn a_stalled_reason_body_ends_at_the_request_timeout() {
    for trickle in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        // One thread per attempt, so that a stalled answer does not delay the
        // next one.
        let server = thread::spawn(move || {
            let answers: Vec<_> = (0..3)
                .map(|_| {
                    let (mut stream, _) = listener.accept().unwrap();
                    thread::spawn(move || {
                        let mut request = [0; 4096];
                        assert_ne!(stream.read(&mut request).unwrap(), 0);
                        stream
                            .write_all(
                                b"HTTP/1.1 429 Mock
Connection: close
Content-Length: 200

{",
                            )
                            .unwrap();
                        // Either silence, or one byte at a time for two seconds.
                        for _ in 0..20 {
                            thread::sleep(Duration::from_millis(100));
                            if trickle && stream.write_all(b" ").is_err() {
                                break;
                            }
                        }
                    })
                })
                .collect();
            for answer in answers {
                answer.join().unwrap();
            }
        });
        let client = NotionClient::loopback_for_gate_test_with(address, Duration::from_millis(500));
        let started = Instant::now();
        assert_eq!(
            client.verify_workspace_bot(BOT),
            Err(NotionError::RateLimited)
        );
        // Three attempts, each bounded by the request timeout.
        assert!(
            started.elapsed() < Duration::from_millis(3 * 500 + 1_000),
            "trickle {trickle}: {:?}",
            started.elapsed()
        );
        server.join().unwrap();
    }
}
