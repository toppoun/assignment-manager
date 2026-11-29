use super::*;

fn completion_command() -> SyncCommand {
    SyncCommand::Complete {
        uuid: UUID_A.into(),
        task_id: "SyntheticTask".into(),
    }
}

#[test]
fn completion_sync_uses_exact_typed_command_and_classifies_the_response() {
    for (status, outcome) in [
        (json!("ok"), CommandOutcome::Completed),
        (
            json!({"error_code": 20, "http_code": 400}),
            CommandOutcome::Rejected { error_code: 20 },
        ),
        (
            json!({"error_code": 20, "http_code": 503}),
            CommandOutcome::Unknown,
        ),
        (json!("OK"), CommandOutcome::Unknown),
        (json!({"status":"ok"}), CommandOutcome::Unknown),
    ] {
        let (client, server) = mock(vec![respond(
            "POST",
            "/api/v1/sync",
            200,
            "",
            json!({"sync_status":{UUID_A:status}}).to_string(),
            |request| {
                let form = request.form();
                assert_eq!(form.len(), 1);
                assert_eq!(
                    serde_json::from_str::<Value>(&form["commands"]).unwrap(),
                    json!([
                        {"type":"item_complete","uuid":UUID_A,"args":{"id":"SyntheticTask"}}
                    ])
                );
            },
        )]);
        assert_eq!(
            client.send_commands(&[completion_command()]).unwrap(),
            vec![CommandResult {
                uuid: UUID_A.into(),
                outcome
            },]
        );
        server.finish();
    }
}

#[test]
fn completion_sync_never_accepts_missing_or_ambiguous_command_results() {
    let cases = [
        (200, "{}".into()),
        (
            200,
            format!(r#"{{"sync_status":{{"{UUID_A}":"ok","{UUID_A}":"ok"}}}}"#),
        ),
        (
            200,
            format!(r#"{{"sync_status":{{"{UUID_A}":{{"error_code":4,"error_code":5}}}}}}"#),
        ),
        (
            200,
            json!({"sync_status":{UUID_A:"ok",UUID_B:"ok"}}).to_string(),
        ),
        (
            200,
            json!({"sync_status":{UUID_A:"ok"},"temp_id_mapping":{TEMP_A:"TaskA"}}).to_string(),
        ),
        (201, json!({"sync_status":{UUID_A:"ok"}}).to_string()),
        (200, "malformed".into()),
    ];
    for (status, body) in cases {
        let (client, server) = mock(vec![respond(
            "POST",
            "/api/v1/sync",
            status,
            "",
            body,
            |_| {},
        )]);
        match client.send_commands(&[completion_command()]) {
            Ok(results) => assert_eq!(results[0].outcome, CommandOutcome::Unknown),
            Err(error) => assert_eq!(
                error,
                SyncError::OutcomeUnknown(TodoistError::InvalidResponse)
            ),
        }
        server.finish();
    }
}

#[test]
fn completion_sync_has_no_transport_retry_and_rejects_invalid_ids_before_sending() {
    let (client, server) = mock(vec![Box::new(|request, _| {
        assert_eq!(request.url.path(), "/api/v1/sync");
    })]);
    assert_eq!(
        client.send_commands(&[SyncCommand::Complete {
            uuid: UUID_A.into(),
            task_id: "bad/id".into(),
        }]),
        Err(SyncError::InvalidBatch)
    );
    assert_eq!(
        client.send_commands(&[completion_command(), completion_command()]),
        Err(SyncError::InvalidBatch)
    );
    assert!(matches!(
        client.send_commands(&[completion_command()]),
        Err(SyncError::OutcomeUnknown(_))
    ));
    server.finish();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TodoistClient::for_mock(
        listener.local_addr().unwrap(),
        TOKEN,
        Duration::from_secs(1),
    )
    .unwrap();
    drop(listener);
    assert!(matches!(
        client.send_commands(&[completion_command()]),
        Err(SyncError::OutcomeUnknown(_))
    ));
}
