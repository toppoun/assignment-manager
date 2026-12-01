//! No client call reaches the network past an installed gate.

use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};

use chrono::{TimeDelta, Utc};

use super::*;
use crate::{
    notion::{NotionClient, NotionError},
    todoist::{SyncCommand, SyncError, TodoistClient, TodoistError},
};

fn closed_gate() -> Arc<RequestGate> {
    RequestGate::new(0, Duration::ZERO, Instant::now() + Duration::from_secs(30))
}

fn untouched(listener: &TcpListener) -> bool {
    listener.set_nonblocking(true).unwrap();
    matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
}

#[test]
fn every_todoist_call_asks_the_gate_before_sending() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TodoistClient::for_mock(
        listener.local_addr().unwrap(),
        "synthetic-token",
        Duration::from_secs(2),
    )
    .unwrap();
    let gate = closed_gate();
    let installed = client.gate().install(gate.clone());
    let refused = TodoistError::BudgetExhausted;
    let until = Utc::now();
    assert_eq!(client.account().err(), Some(refused));
    assert_eq!(client.project("Project").err(), Some(refused));
    assert_eq!(client.active_task("Project", "Task").err(), Some(refused));
    assert_eq!(client.task_detail("Project", "Task").err(), Some(refused));
    assert_eq!(
        client.active_section("Project", "Account", "Section").err(),
        Some(refused)
    );
    assert_eq!(client.active_tasks("Project").err(), Some(refused));
    assert_eq!(
        client
            .completed_tasks("Project", until - TimeDelta::days(1), until)
            .err(),
        Some(refused)
    );
    let command = SyncCommand::Complete {
        uuid: "00000000-0000-4000-8000-000000000001".into(),
        task_id: "Task".into(),
    };
    assert_eq!(
        client.send_commands(&[command]).err(),
        Some(SyncError::OutcomeUnknown(refused))
    );
    assert!(untouched(&listener));
    assert_eq!(gate.attempts(), 0);
    drop(installed);
    assert!(client.gate().get().is_none());
}

#[test]
fn every_notion_read_asks_the_gate_before_sending() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = NotionClient::loopback_for_gate_test(listener.local_addr().unwrap());
    let gate = closed_gate();
    let _installed = client.gate().install(gate.clone());
    assert_eq!(
        client.verify_workspace_bot("00000000-0000-4000-8000-000000000001"),
        Err(NotionError::BudgetExhausted)
    );
    assert!(untouched(&listener));
    assert_eq!(gate.attempts(), 0);
}

/// Each client has exactly one place that puts a request on the network.
#[test]
fn each_client_has_a_single_send_point() {
    for source in [
        include_str!("../todoist/client.rs"),
        include_str!("../notion/client.rs"),
    ] {
        assert_eq!(source.matches("http.execute(").count(), 1);
        assert_eq!(source.matches(".send()").count(), 0);
        assert_eq!(source.matches("gate.admit()").count(), 1);
    }
}

/// Answers with its headers at once and then one body byte every 100 ms.
fn dripping_server() -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let _ = stream.read(&mut [0; 4096]);
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 1000\r\n\r\n",
        );
        for _ in 0..100 {
            thread::sleep(Duration::from_millis(100));
            if stream.write_all(b" ").is_err() {
                return;
            }
        }
    });
    address
}

fn short_gate() -> Arc<RequestGate> {
    RequestGate::new(
        10,
        Duration::ZERO,
        Instant::now() + Duration::from_millis(600),
    )
}

/// The deadline bounds the whole response, not each piece of it, although the
/// client's own timeout is far longer.
#[test]
fn the_deadline_also_cuts_a_slow_response_body() {
    let client = TodoistClient::for_mock(
        dripping_server(),
        "synthetic-token",
        Duration::from_secs(30),
    )
    .unwrap();
    let gate = short_gate();
    let _installed = client.gate().install(gate.clone());
    let started = Instant::now();
    assert_eq!(client.account().err(), Some(TodoistError::Timeout));
    assert!(started.elapsed() < Duration::from_secs(3));
    // The refused retry does not hide that the request was sent.
    assert_eq!(gate.attempts(), 1);

    let client =
        NotionClient::loopback_for_gate_test_with(dripping_server(), Duration::from_secs(30));
    let _installed = client.gate().install(short_gate());
    let started = Instant::now();
    assert!(
        client
            .verify_workspace_bot("00000000-0000-4000-8000-000000000001")
            .is_err()
    );
    assert!(started.elapsed() < Duration::from_secs(3));
}

/// Without a gate nothing is spaced or counted against a budget.
#[test]
fn a_client_is_ungated_again_after_the_operation() {
    let client = TodoistClient::for_mock(
        TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap(),
        "synthetic-token",
        Duration::from_millis(200),
    )
    .unwrap();
    drop(client.gate().install(closed_gate()));
    assert_ne!(client.account().err(), Some(TodoistError::BudgetExhausted));
}
