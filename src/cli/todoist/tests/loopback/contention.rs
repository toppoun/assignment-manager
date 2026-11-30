//! Phase 3E-5C-2: separate CLI processes on one state directory.
//!
//! A child process runs the CLI `sync todoist --apply` or `--recover` code
//! path against the loopback bridge through a relay that holds the Todoist
//! write request. While the child owns the Writer lock mid-send, this process
//! runs the competing CLI actions. The relay forwards the held request only
//! when released, so the bridge's command log shows every remote write.

use std::{
    io::{Read, Write as _},
    net::SocketAddr,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Instant,
};

use super::*;

const CHILD_ENV: &str = "ASSIGNMENT_MANAGER_TODOIST_CLI_CONTENDER";
const CHILD_TEST: &str = "cli::todoist::tests::loopback::contention::contender_child";
// The held write must not time out in the child while the parent competes.
const CHILD_TIMEOUT: Duration = Duration::from_secs(30);

/// Entry point of the competing process; does nothing in the normal suite.
#[test]
fn contender_child() {
    let Some(path) = std::env::var_os(CHILD_ENV) else {
        return;
    };
    let request: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let config = settings(
        Path::new(request["config_path"].as_str().unwrap()),
        &request["config"],
    );
    let address: SocketAddr = request["address"].as_str().unwrap().parse().unwrap();
    let hash = IntegratedPlanHash::parse(request["hash"].as_str().unwrap()).unwrap();
    let action = match request["action"].as_str().unwrap() {
        "apply" => Action::Apply(hash),
        "recover" => Action::Recover(hash),
        other => panic!("unknown contender action {other}"),
    };
    let clients = |_: &Settings| {
        Ok(Clients {
            notion: NotionClient::for_assignment_read_fixture(address, NOTION_TOKEN, CHILD_TIMEOUT)
                .unwrap(),
            todoist: TodoistClient::for_mock(address, TODOIST_TOKEN, CHILD_TIMEOUT).unwrap(),
        })
    };
    let result = match run(action, &config, clients, |_| panic!("unexpected prompt")) {
        Ok((exit, response)) => json!({"exit":exit,"response":response}),
        Err(failure) => json!({"exit":failure.exit,"error":failure.code}),
    };
    fs::write(request["result"].as_str().unwrap(), result.to_string()).unwrap();
}

/// Forwards requests to the bridge, but holds each Todoist command request
/// until the test releases it (forward) or drops it (never sent).
struct Relay {
    address: SocketAddr,
    held: mpsc::Receiver<Value>,
    release: mpsc::Sender<bool>,
    done: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Relay {
    fn start(upstream: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (held_tx, held) = mpsc::channel();
        let (release, release_rx) = mpsc::channel::<bool>();
        let (done, stop) = mpsc::channel::<()>();
        let worker = thread::spawn(move || {
            loop {
                match listener.accept() {
                    Ok((mut client, _)) => {
                        client.set_nonblocking(false).unwrap();
                        let request = read_request(&mut client);
                        if let Some(commands) = held_commands(&request) {
                            held_tx.send(commands).unwrap();
                            if !release_rx.recv().unwrap() {
                                continue; // Dropped: the bridge never sees it.
                            }
                        }
                        let mut server = TcpStream::connect(upstream).unwrap();
                        server.write_all(&request).unwrap();
                        let mut response = Vec::new();
                        server.read_to_end(&mut response).unwrap();
                        // The client may already be gone after a kill.
                        let _ = client.write_all(&response);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if !matches!(
                            stop.recv_timeout(Duration::from_millis(2)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        ) {
                            break;
                        }
                    }
                    Err(error) => panic!("relay accept failed: {error}"),
                }
            }
        });
        Self {
            address,
            held,
            release,
            done,
            worker: Some(worker),
        }
    }

    fn wait_held(&self, child: &mut Contender) -> Value {
        let start = Instant::now();
        loop {
            match self.held.recv_timeout(Duration::from_millis(20)) {
                Ok(commands) => return commands,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    assert!(
                        child.0.try_wait().unwrap().is_none(),
                        "contender exited before sending"
                    );
                    assert!(start.elapsed() < Duration::from_secs(20), "no held write");
                }
                Err(error) => panic!("{error}"),
            }
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.done.send(());
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

fn read_request(stream: &mut TcpStream) -> Vec<u8> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    let header_end = loop {
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break end + 4;
        }
        let read = stream.read(&mut chunk).unwrap();
        assert_ne!(read, 0, "request ended inside the headers");
        bytes.extend_from_slice(&chunk[..read]);
    };
    let headers = String::from_utf8_lossy(&bytes[..header_end]).to_ascii_lowercase();
    let length: usize = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .map_or(0, |value| value.trim().parse().unwrap());
    while bytes.len() < header_end + length {
        let read = stream.read(&mut chunk).unwrap();
        assert_ne!(read, 0, "request ended inside the body");
        bytes.extend_from_slice(&chunk[..read]);
    }
    bytes
}

fn held_commands(request: &[u8]) -> Option<Value> {
    if !request.starts_with(b"POST /api/v1/sync ") {
        return None;
    }
    let header_end = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let body = String::from_utf8(request[header_end..].to_vec()).unwrap();
    let form = reqwest::Url::parse(&format!("http://127.0.0.1/?{body}")).unwrap();
    form.query_pairs()
        .find(|(key, _)| key == "commands")
        .map(|(_, value)| serde_json::from_str(&value).unwrap())
}

struct Contender(Child, PathBuf);

impl Contender {
    fn start(
        work: &Path,
        config_path: &Path,
        config: &Value,
        address: SocketAddr,
        action: &str,
        hash: &Value,
    ) -> Self {
        let request = work.join(format!("{action}-request.json"));
        let result = work.join(format!("{action}-result.json"));
        let _ = fs::remove_file(&result);
        fs::write(
            &request,
            json!({"config_path":config_path,"config":config,"address":address.to_string(),
                "action":action,"hash":hash,"result":result})
            .to_string(),
        )
        .unwrap();
        let child = crate::cli::test_lock_scope::spawn(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", CHILD_TEST, "--nocapture"])
                .env(CHILD_ENV, &request)
                .stdin(Stdio::null())
                .stdout(Stdio::null()),
        )
        .unwrap();
        Self(child, result)
    }

    fn finish(mut self) -> Value {
        let start = Instant::now();
        let status = loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                break status;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "contender hung");
            thread::sleep(Duration::from_millis(10));
        };
        assert!(status.success(), "contender failed: {status}");
        serde_json::from_slice(&fs::read(&self.1).unwrap()).unwrap()
    }

    fn kill(mut self) {
        self.0.kill().unwrap();
        let status = self.0.wait().unwrap();
        assert!(!status.success());
        assert!(!self.1.exists(), "a killed contender cannot report");
    }
}

impl Drop for Contender {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Bytes that no competing process may change while another owns the Writer.
fn local_evidence(config: &Settings) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    [
        database(config),
        config.directory.join(approval::FILE_NAME),
        config.directory.join(approval::LEGACY_FILE),
        journal_path(config),
    ]
    .into_iter()
    .map(|path| {
        let bytes = fs::read(&path).ok();
        (path, bytes)
    })
    .collect()
}

/// Every writer-side action from this process is refused while the child
/// owns the Writer; read-only actions follow their usual rules.
fn compete_while_held(config: &Settings, bridge: &Bridge, hash: &IntegratedPlanHash) -> Value {
    let clients = |config: &Settings| bridge.clients(config);
    let before = local_evidence(config);
    let writes = bridge.remote.lock().unwrap().commands.len();

    for action in [Action::Apply(hash.clone()), Action::Recover(hash.clone())] {
        let (exit, response) = run(action, config, clients, no_prompt).unwrap();
        assert_eq!(exit, 4, "{response}");
        assert_eq!(
            (response["status"].as_str(), response["error"].as_str()),
            (Some("busy"), Some("target_busy"))
        );
        assert_eq!(response["counts"]["executed"], 0);
    }
    for action in [
        Action::Enable(ApprovalScope::MetadataWrite),
        Action::Enable(ApprovalScope::MetadataRecovery),
        Action::Disable(None),
        Action::Disable(Some(ApprovalScope::MetadataWrite)),
    ] {
        let failure = run(action, config, no_credentials, no_prompt).unwrap_err();
        assert_eq!(
            (failure.exit, failure.status, failure.code),
            (4, "busy", "target_busy")
        );
    }
    assert_eq!(
        StateStore::open_writer(&config.directory, &config.target).err(),
        Some(StateError::Busy),
        "a second Writer exists"
    );
    let (exit, status) = run(Action::Status, config, no_credentials, no_prompt).unwrap();
    assert_eq!(exit, 0, "{status}");
    let (exit, preview) = run(Action::DryRun { detail: true }, config, clients, no_prompt).unwrap();
    assert_eq!(exit, 0, "{preview}");

    assert_eq!(local_evidence(config), before);
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), writes);
    json!({"status":status,"preview":preview})
}

fn plan_hash(response: &Value) -> IntegratedPlanHash {
    IntegratedPlanHash::parse(response["plan_hash"].as_str().unwrap()).unwrap()
}

#[test]
fn a_second_cli_process_cannot_write_while_apply_owns_the_writer() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("synthetic.json");
    let json = config_json();
    let config = settings(&config_path, &json);
    let bridge = Bridge::start();
    let clients = |config: &Settings| bridge.clients(config);
    run(Action::Initialize, &config, clients, no_prompt).unwrap();
    run(
        Action::Enable(ApprovalScope::MetadataWrite),
        &config,
        clients,
        |_| true,
    )
    .unwrap();
    let (_, preview) = run(
        Action::DryRun { detail: false },
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    let first = plan_hash(&preview);

    let relay = Relay::start(bridge.address);
    let mut leader = Contender::start(
        temp.path(),
        &config_path,
        &json,
        relay.address,
        "apply",
        &preview["plan_hash"],
    );
    let held = relay.wait_held(&mut leader);
    assert_eq!(held[0]["type"], "item_add");
    let seen = compete_while_held(&config, &bridge, &first);
    // The leader's intent is durable before the send and visible to readers.
    assert_eq!(seen["status"]["pending"], 1);
    assert!(bridge.remote.lock().unwrap().commands.is_empty());

    relay.release.send(true).unwrap();
    let led = leader.finish();
    assert_eq!(led["exit"], 0, "{led}");
    assert_eq!(led["response"]["counts"]["confirmed"], 1);
    assert_eq!(
        bridge.remote.lock().unwrap().commands,
        held.as_array().unwrap().clone()
    );

    // The leader's write changed the plan: its hash is now stale everywhere.
    let (exit, stale) = run(Action::Apply(first.clone()), &config, clients, no_prompt).unwrap();
    assert_eq!(exit, 2, "{stale}");
    assert_eq!(stale["error"], "plan_hash_mismatch");
    let (_, fresh) = run(
        Action::DryRun { detail: false },
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    assert_ne!(plan_hash(&fresh), first);
    assert_eq!(fresh["plan_counts"]["create"], 0);
    // The lock is free again after the leader exits.
    let (exit, applied) = run(
        Action::Apply(plan_hash(&fresh)),
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    assert_eq!(exit, 0, "{applied}");
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 1);
    drop(relay);
    bridge.finish();
}

#[test]
fn recover_processes_exclude_each_other_and_a_killed_owner_keeps_its_intent() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("synthetic.json");
    let json = config_json();
    let config = settings(&config_path, &json);
    let bridge = Bridge::start();
    let clients = |config: &Settings| bridge.clients(config);
    run(Action::Initialize, &config, clients, no_prompt).unwrap();
    for scope in [
        ApprovalScope::MetadataWrite,
        ApprovalScope::MetadataRecovery,
    ] {
        run(Action::Enable(scope), &config, clients, |_| true).unwrap();
    }
    let (_, preview) = run(
        Action::DryRun { detail: false },
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    bridge.remote.lock().unwrap().lose_first_receipt = true;
    let (exit, unknown) = run(
        Action::Apply(plan_hash(&preview)),
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    assert_eq!(exit, 5, "{unknown}");
    let sent = bridge.remote.lock().unwrap().commands.clone();
    assert_eq!(sent.len(), 1);

    let recovery = |config: &Settings| {
        let (_, preview) =
            run(Action::DryRun { detail: false }, config, clients, no_prompt).unwrap();
        assert_eq!(preview["phase"], "recovery", "{preview}");
        assert_eq!(preview["recovery_sends"], 1, "{preview}");
        preview
    };

    // First owner: killed while its resend is held, so nothing reaches the bridge.
    let before = recovery(&config);
    let relay = Relay::start(bridge.address);
    let mut owner = Contender::start(
        temp.path(),
        &config_path,
        &json,
        relay.address,
        "recover",
        &before["plan_hash"],
    );
    let held = relay.wait_held(&mut owner);
    assert_eq!(held[0], sent[0], "the resend keeps the UUID and payload");
    let seen = compete_while_held(&config, &bridge, &plan_hash(&before));
    assert_eq!(seen["status"]["pending"], 1);
    owner.kill();
    relay.release.send(false).unwrap();
    assert_eq!(bridge.remote.lock().unwrap().commands, sent);
    // The OS released the killed owner's lock; the intent still needs recovery.
    drop(StateStore::open_writer(&config.directory, &config.target).unwrap());
    let after_kill = recovery(&config);

    // Second owner completes; a competing recover in this process is refused.
    let mut owner = Contender::start(
        temp.path(),
        &config_path,
        &json,
        relay.address,
        "recover",
        &after_kill["plan_hash"],
    );
    let held = relay.wait_held(&mut owner);
    assert_eq!(held[0], sent[0]);
    compete_while_held(&config, &bridge, &plan_hash(&after_kill));
    relay.release.send(true).unwrap();
    let recovered = owner.finish();
    assert_eq!(recovered["exit"], 0, "{recovered}");
    assert_eq!(recovered["response"]["counts"]["recovered"], 1);
    let remote = bridge.remote.lock().unwrap().commands.clone();
    assert_eq!(remote, vec![sent[0].clone(), sent[0].clone()]);

    // Neither recovery hash can be replayed after the owner's change.
    for stale in [&before, &after_kill] {
        let (exit, response) = run(
            Action::Recover(plan_hash(stale)),
            &config,
            clients,
            no_prompt,
        )
        .unwrap();
        assert_eq!(exit, 2, "{response}");
    }
    let (_, fresh) = run(
        Action::DryRun { detail: false },
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    assert_eq!(fresh["phase"], "local_state");
    let (exit, response) = run(
        Action::Apply(plan_hash(&fresh)),
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    assert_eq!(exit, 0, "{response}");
    assert_eq!(bridge.remote.lock().unwrap().commands.len(), 2);
    drop(relay);
    bridge.finish();
}

/// Negative example: the Writer lock belongs to one state directory. A second
/// directory initialized for the same remote target is not excluded, so the
/// documented single active StateStore remains an operating constraint.
#[test]
fn a_second_state_directory_for_the_same_target_is_not_excluded() {
    let _os_locks = crate::cli::test_lock_scope::os_lock_scope();
    let temp = tempfile::tempdir().unwrap();
    let config_path = temp.path().join("synthetic.json");
    let json = config_json();
    let config = settings(&config_path, &json);
    let mut other_json = config_json();
    other_json["state_directory"] = json!("todoist-copy");
    let other = settings(&config_path, &other_json);
    assert_eq!(other.target, config.target);
    assert_ne!(other.directory, config.directory);
    let bridge = Bridge::start();
    let clients = |config: &Settings| bridge.clients(config);
    for config in [&config, &other] {
        run(Action::Initialize, config, clients, no_prompt).unwrap();
        run(
            Action::Enable(ApprovalScope::MetadataWrite),
            config,
            clients,
            |_| true,
        )
        .unwrap();
    }
    let (_, preview) = run(
        Action::DryRun { detail: false },
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    let relay = Relay::start(bridge.address);
    let mut leader = Contender::start(
        temp.path(),
        &config_path,
        &json,
        relay.address,
        "apply",
        &preview["plan_hash"],
    );
    let held = relay.wait_held(&mut leader);
    // Same directory: refused. Other directory: proceeds to a remote write.
    let (exit, _) = run(
        Action::Apply(plan_hash(&preview)),
        &config,
        clients,
        no_prompt,
    )
    .unwrap();
    assert_eq!(exit, 4);
    let (_, other_preview) =
        run(Action::DryRun { detail: false }, &other, clients, no_prompt).unwrap();
    let (exit, response) = run(
        Action::Apply(plan_hash(&other_preview)),
        &other,
        clients,
        no_prompt,
    )
    .unwrap();
    assert_eq!(exit, 0, "{response}");
    let commands = bridge.remote.lock().unwrap().commands.clone();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0]["type"], "item_add");
    assert_ne!(commands[0]["uuid"], held[0]["uuid"], "an independent send");
    // Stop the first owner without forwarding its create: in a real service
    // both creates would have reached Todoist for the same page.
    leader.kill();
    relay.release.send(false).unwrap();
    let (_, status) = run(Action::Status, &config, no_credentials, no_prompt).unwrap();
    assert_eq!(
        status["pending"], 1,
        "the first directory still owns an intent"
    );
    drop(relay);
    bridge.finish();
}
