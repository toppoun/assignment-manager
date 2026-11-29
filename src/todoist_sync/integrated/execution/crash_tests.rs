use crate::todoist_sync::process_checkpoint::{self, Checkpoint};

use super::*;

#[path = "crash_tests/fixture.rs"]
mod fixture;
#[path = "crash_tests/recovery_review.rs"]
mod recovery_review;
#[path = "crash_tests/sqlite_faults.rs"]
mod sqlite_faults;
use fixture::{Action, HttpStop, Server, Stop};

const CHILD_TEST: &str = concat!(module_path!(), "::sync_process_child");
const SECOND: &str = "00000000-0000-4000-8000-000000000006";
const OLD_TITLE: &str = "変更前";
const NEW_TITLE: &str = "変更後";

#[test]
fn sync_process_child() {
    fixture::run_child();
}

struct Case {
    server: Server,
    scenario: Scenario,
    directions: WriteDirections,
}

impl Case {
    fn new(scenario: Scenario, rows: Vec<Value>, directions: WriteDirections) -> Self {
        let server = Server::start(&scenario, rows);
        Self {
            server,
            scenario,
            directions,
        }
    }

    fn bound(
        title: &str,
        notion_done: bool,
        todoist_done: bool,
        directions: WriteDirections,
    ) -> Self {
        let scenario = Scenario::new();
        scenario.seed_binding(OLD_TITLE, None, None);
        open_baseline(&scenario);
        if todoist_done {
            set_complete(&scenario, "2026-11-28T02:05:00Z");
        }
        Self::new(scenario, vec![row(PAGE_A, title, notion_done)], directions)
    }

    fn preview(&self) -> Value {
        self.server
            .run(&self.scenario, self.directions, Action::Preview, None)
    }

    fn run_plan(&self, preview: &Value, recover: bool, scopes: Value, stop: Option<Stop>) -> Value {
        self.server.run(
            &self.scenario,
            self.directions,
            Action::Apply {
                hash: preview["hash"].as_str().unwrap().into(),
                scopes: serde_json::from_value(scopes).unwrap(),
                recover,
            },
            stop,
        )
    }

    fn interrupt(&self, preview: &Value, stop: Stop, state: IntentState) {
        assert_eq!(preview["phase"], "new_writes");
        self.run_plan(preview, false, preview["scopes"].clone(), Some(stop));

        // A new process reads status before the writer is opened again.
        let status = self
            .server
            .run(&self.scenario, self.directions, Action::Status, None);
        let state_key = serde_json::to_value(state).unwrap();
        assert!(
            status["summary"]["intents"][state_key.as_str().unwrap()]
                .as_u64()
                .unwrap()
                > 0
        );
        assert_eq!(
            status["pending"],
            usize::from(state != IntentState::Confirmed)
        );
        self.assert_storage_integrity();
    }

    fn assert_storage_integrity(&self) {
        drop(self.scenario.writer());
        let conn = self.scenario.connection();
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
        let violations: i64 = conn
            .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(violations, 0);
    }

    fn finish_recovery(&self, preview: &Value, uuid: &str, acknowledged: bool, baseline: bool) {
        assert_eq!(preview["phase"], "recovery");
        let report = self.run_plan(preview, true, preview["scopes"].clone(), None);
        assert_eq!(report["block"], Value::Null, "{report}");
        assert_eq!(report["repreview_required"], true);
        let confirmed: Vec<_> = report["operations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|operation| operation["status"] == "confirmed")
            .collect();
        assert_eq!(confirmed.len(), 1, "{report}");
        assert_eq!(confirmed[0]["uuid"], uuid);
        assert_eq!(confirmed[0]["remote_acknowledged"], acknowledged);
        assert_eq!(confirmed[0]["baseline_confirmed"], baseline);
    }

    fn confirm_without_new_writes(&self) {
        let preview = self.preview();
        assert_eq!(preview["phase"], "unchanged", "{preview}");
        let report = self.run_plan(&preview, false, json!([]), None);
        assert_eq!(report["block"], Value::Null, "{report}");
        assert!(
            report["operations"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["uuid"].is_null())
        );
    }

    fn commands(&self) -> Vec<Value> {
        self.scenario.remote.lock().unwrap().commands.clone()
    }

    fn task(&self) -> Value {
        self.scenario.remote.lock().unwrap().tasks[TASK].clone()
    }

    fn binding(&self, page: &str) -> Option<crate::todoist_sync::state::BindingRecord> {
        self.scenario.read().binding(page).unwrap()
    }

    fn metadata_intent(&self) -> IntentRecord {
        let mut pending = self.scenario.read().pending_intents().unwrap();
        assert_eq!(pending.len(), 1);
        pending.pop().unwrap()
    }

    fn completion_intent(&self) -> crate::todoist_sync::state::CompletionIntent {
        let mut pending = self.scenario.read().pending_completion_intents().unwrap();
        assert_eq!(pending.len(), 1);
        pending.pop().unwrap()
    }
}

#[test]
fn prepared_create_requires_fresh_recovery_approval_and_observation_after_kill() {
    let case = Case::new(
        Scenario::new(),
        vec![row(PAGE_A, TITLE, false)],
        WriteDirections::default(),
    );
    let preview = case.preview();
    case.interrupt(
        &preview,
        Stop::Local(Checkpoint::Prepared),
        IntentState::Prepared,
    );
    let intent = case.metadata_intent();
    assert!(intent.first_possible_send_at().is_none());
    assert!(case.commands().is_empty());
    assert!(case.binding(PAGE_A).is_none());

    let recovery = case.preview();
    assert_eq!(recovery["scopes"], json!(["metadata_recovery"]));
    let denied = case.run_plan(&recovery, true, json!(["metadata_write"]), None);
    assert_eq!(
        denied["block"], "ApprovalMissing({MetadataRecovery})",
        "{denied}"
    );
    // Return the reviewed snapshot once, then change the source before the
    // full re-observation inside recovery dispatch.
    case.server
        .replace_after_next_query(row(PAGE_A, NEW_TITLE, false));
    let changed = case.run_plan(&recovery, true, recovery["scopes"].clone(), None);
    assert_eq!(changed["block"], "PlanChanged", "{changed}");
    assert_eq!(case.metadata_intent().uuid(), intent.uuid());
    assert!(case.commands().is_empty());

    case.server
        .pages
        .lock()
        .unwrap()
        .insert(PAGE_A.into(), row(PAGE_A, TITLE, false));
    case.finish_recovery(&case.preview(), intent.uuid(), true, false);
    let saved: Vec<Value> = serde_json::from_str(intent.command_json()).unwrap();
    assert_eq!(case.commands(), saved);
    assert_eq!(case.binding(PAGE_A).unwrap().task_id, TASK);
    assert_eq!(
        case.scenario.read().intent(intent.uuid()).unwrap().state(),
        IntentState::Confirmed
    );
    assert!(
        case.scenario
            .read()
            .completion_baseline(PAGE_A)
            .unwrap()
            .is_none()
    );
}

#[test]
fn marked_todoist_completion_killed_before_http_cannot_be_replayed() {
    let case = Case::bound(
        OLD_TITLE,
        true,
        false,
        WriteDirections {
            to_todoist: true,
            ..WriteDirections::default()
        },
    );
    let preview = case.preview();
    case.interrupt(
        &preview,
        Stop::Local(Checkpoint::MayHaveSent),
        IntentState::MayHaveSent,
    );
    let intent = case.completion_intent();
    assert!(intent.first_possible_send_at().is_some());
    assert!(!case.task()["checked"].as_bool().unwrap());
    let recovery = case.preview();
    assert_eq!(recovery["phase"], "recovery");
    assert!(recovery["selected"].is_null());
    let report = case.run_plan(
        &recovery,
        true,
        json!(["todoist_completion_recovery"]),
        None,
    );
    assert_eq!(report["block"], "RecoveryHeld", "{report}");
    assert!(case.commands().is_empty());
    assert_eq!(case.completion_intent().uuid(), intent.uuid());
    assert_eq!(case.completion_intent().state(), IntentState::MayHaveSent);
    confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Incomplete);
}

#[test]
fn killed_notion_patch_is_never_replayed_before_or_after_remote_application() {
    for (point, applied) in [(HttpStop::BeforeApply, false), (HttpStop::AfterApply, true)] {
        let case = Case::bound(
            OLD_TITLE,
            false,
            true,
            WriteDirections {
                to_notion: true,
                ..WriteDirections::default()
            },
        );
        let preview = case.preview();
        case.interrupt(&preview, Stop::Http(point, 1), IntentState::MayHaveSent);
        let intent = case.completion_intent();
        let task = case.task();
        let patches = case.server.patch_log();
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0].0, format!("/v1/pages/{PAGE_A}"));
        assert_eq!(
            patches[0].1,
            json!({"properties":{"private":{"status":{"id":"done"}}}})
        );
        assert_eq!(
            case.server.pages.lock().unwrap()[PAGE_A]["properties"]["状態"]["status"]["id"],
            if applied { "done" } else { "todo" }
        );
        confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Incomplete);
        let recovery = case.preview();
        if applied {
            case.finish_recovery(&recovery, intent.uuid(), false, true);
            let saved = case
                .scenario
                .read()
                .completion_intent(intent.uuid())
                .unwrap();
            assert_eq!(saved.state(), IntentState::Confirmed);
            assert!(saved.remote_success_at().is_none());
            assert_eq!(saved.operation(), intent.operation());
            confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Complete);
            case.confirm_without_new_writes();
        } else {
            let report =
                case.run_plan(&recovery, true, json!(["notion_completion_recovery"]), None);
            assert_eq!(report["block"], "RecoveryHeld", "{report}");
            assert_eq!(case.completion_intent().uuid(), intent.uuid());
            assert_eq!(case.completion_intent().state(), IntentState::MayHaveSent);
            confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Incomplete);
        }
        assert_eq!(case.server.patch_log(), patches);
        assert!(case.commands().is_empty());
        assert_eq!(case.task(), task);
        assert_eq!(case.binding(PAGE_A).unwrap().task_id, TASK);
    }
}

#[test]
fn todoist_completion_killed_after_success_response_recovers_without_claiming_receipt() {
    let case = Case::bound(
        OLD_TITLE,
        true,
        false,
        WriteDirections {
            to_todoist: true,
            ..WriteDirections::default()
        },
    );
    let preview = case.preview();
    case.interrupt(
        &preview,
        Stop::Local(Checkpoint::BeforeReceipt),
        IntentState::MayHaveSent,
    );
    let intent = case.completion_intent();
    let command = json!({"uuid":intent.uuid(),"type":"item_complete","args":{"id":TASK}});
    assert_eq!(case.commands(), std::slice::from_ref(&command));
    assert_eq!(case.task()["checked"], true);
    assert!(intent.remote_success_at().is_none());
    confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Incomplete);

    case.finish_recovery(&case.preview(), intent.uuid(), false, true);
    let saved = case
        .scenario
        .read()
        .completion_intent(intent.uuid())
        .unwrap();
    assert!(saved.remote_success_at().is_none());
    assert_eq!(saved.state(), IntentState::Confirmed);
    case.confirm_without_new_writes();
    assert_eq!(case.commands(), [command]);
    assert_eq!(case.binding(PAGE_A).unwrap().task_id, TASK);
    confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Complete);
}

#[test]
fn metadata_update_killed_with_receipt_or_confirmation_preserves_managed_value() {
    for (point, state) in [
        (Checkpoint::AfterReceipt, IntentState::RemoteSucceeded),
        (Checkpoint::Confirmed, IntentState::Confirmed),
    ] {
        let case = Case::bound(NEW_TITLE, false, false, WriteDirections::default());
        let preview = case.preview();
        case.interrupt(&preview, Stop::Local(point), state);
        let commands = case.commands();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0]["type"], "item_update");
        let uuid = commands[0]["uuid"].as_str().unwrap();
        let stored = case.scenario.read().intent(uuid).unwrap();
        assert_eq!(stored.state(), state);
        assert!(stored.remote_success_at().is_some());
        assert_eq!(case.task()["content"], NEW_TITLE);
        let binding = case.binding(PAGE_A).unwrap();
        assert_eq!(binding.task_id, TASK);
        let expected = if state == IntentState::RemoteSucceeded {
            OLD_TITLE
        } else {
            NEW_TITLE
        };
        assert_eq!(binding.managed.content.as_deref(), Some(expected));
        if state == IntentState::RemoteSucceeded {
            case.finish_recovery(&case.preview(), uuid, true, false);
        }
        case.confirm_without_new_writes();
        assert_eq!(
            case.scenario.read().intent(uuid).unwrap().state(),
            IntentState::Confirmed
        );
        assert_eq!(
            case.binding(PAGE_A).unwrap().managed.content.as_deref(),
            Some(NEW_TITLE)
        );
        assert_eq!(case.commands(), commands);
        confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Incomplete);
    }
}

#[test]
fn notion_completion_killed_during_readback_recovers_with_durable_receipt() {
    let case = Case::bound(
        OLD_TITLE,
        false,
        true,
        WriteDirections {
            to_notion: true,
            ..WriteDirections::default()
        },
    );
    let preview = case.preview();
    case.interrupt(
        &preview,
        Stop::Http(HttpStop::DuringReadback, 1),
        IntentState::RemoteSucceeded,
    );
    let intent = case.completion_intent();
    assert!(intent.remote_success_at().is_some());
    let patches = case.server.patch_log();
    assert_eq!(patches.len(), 1);
    confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Incomplete);
    case.finish_recovery(&case.preview(), intent.uuid(), true, true);
    let saved = case
        .scenario
        .read()
        .completion_intent(intent.uuid())
        .unwrap();
    assert_eq!(saved.state(), IntentState::Confirmed);
    assert_eq!(saved.remote_success_at(), intent.remote_success_at());
    case.confirm_without_new_writes();
    assert_eq!(case.server.patch_log(), patches);
    assert!(case.commands().is_empty());
    assert_eq!(case.binding(PAGE_A).unwrap().task_id, TASK);
    confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Complete);
}

#[test]
fn killed_after_completion_confirmation_does_not_write_again() {
    let case = Case::bound(
        OLD_TITLE,
        true,
        false,
        WriteDirections {
            to_todoist: true,
            ..WriteDirections::default()
        },
    );
    let preview = case.preview();
    case.interrupt(
        &preview,
        Stop::Local(Checkpoint::Confirmed),
        IntentState::Confirmed,
    );
    let commands = case.commands();
    assert_eq!(commands.len(), 1);
    let uuid = commands[0]["uuid"].as_str().unwrap();
    let saved = case.scenario.read().completion_intent(uuid).unwrap();
    assert_eq!(saved.state(), IntentState::Confirmed);
    assert!(saved.remote_success_at().is_some());
    assert!(saved.confirmed_at().is_some());
    assert_eq!(case.task()["checked"], true);
    assert_eq!(case.binding(PAGE_A).unwrap().task_id, TASK);
    confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Complete);
    case.confirm_without_new_writes();
    assert_eq!(case.commands(), commands);
}

#[test]
fn killed_mid_batch_recovers_second_create_before_reviewing_third() {
    let case = Case::new(
        Scenario::new(),
        vec![
            row(PAGE_A, "最初", false),
            row(SECOND, "二番目", false),
            row(MANUAL, "三番目", false),
        ],
        WriteDirections::default(),
    );
    let preview = case.preview();
    case.interrupt(
        &preview,
        Stop::Http(HttpStop::AfterApply, 2),
        IntentState::MayHaveSent,
    );
    let original = case.commands();
    assert_eq!(original.len(), 2);
    let first = original[0]["uuid"].as_str().unwrap();
    let second = case.metadata_intent();
    assert_eq!(second.page_id(), SECOND);
    assert_eq!(original[1]["uuid"], second.uuid());
    assert_eq!(
        serde_json::from_str::<Vec<Value>>(second.command_json()).unwrap(),
        [original[1].clone()]
    );
    assert_eq!(
        case.scenario.read().intent(first).unwrap().state(),
        IntentState::Confirmed
    );
    assert_eq!(case.binding(PAGE_A).unwrap().task_id, TASK);
    assert!(case.binding(SECOND).is_none());
    assert!(case.binding(MANUAL).is_none());
    assert_eq!(case.scenario.remote.lock().unwrap().tasks.len(), 2);

    let recovery = case.preview();
    assert_eq!(recovery["selected"], SECOND);
    let stale = case.run_plan(&preview, false, preview["scopes"].clone(), None);
    assert_eq!(stale["block"], "PlanChanged", "{stale}");
    let denied = case.run_plan(&recovery, true, json!(["metadata_write"]), None);
    assert_eq!(
        denied["block"], "ApprovalMissing({MetadataRecovery})",
        "{denied}"
    );
    assert_eq!(case.commands(), original);
    case.finish_recovery(&recovery, second.uuid(), true, false);
    assert_eq!(
        case.commands(),
        [
            original[0].clone(),
            original[1].clone(),
            original[1].clone()
        ]
    );
    assert_eq!(case.binding(SECOND).unwrap().task_id, "TaskB");
    assert!(case.binding(MANUAL).is_none());
    assert_eq!(case.scenario.remote.lock().unwrap().tasks.len(), 2);

    let local = case.preview();
    assert_eq!(local["phase"], "local_state");
    let report = case.run_plan(&local, false, json!([]), None);
    assert_eq!(report["block"], Value::Null, "{report}");
    assert_eq!(report["repreview_required"], true);
    confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Incomplete);
    confirmed_baseline(&case.scenario, SECOND, CompletionState::Incomplete);
    assert_eq!(case.commands().len(), 3);

    let last = case.preview();
    assert_eq!(last["phase"], "new_writes");
    let report = case.run_plan(&last, false, last["scopes"].clone(), None);
    assert_eq!(report["block"], Value::Null, "{report}");
    let all = case.commands();
    assert_eq!(all.len(), 4);
    assert_eq!(
        &all[..3],
        &[
            original[0].clone(),
            original[1].clone(),
            original[1].clone()
        ]
    );
    assert!(
        !original
            .iter()
            .any(|command| command["uuid"] == all[3]["uuid"])
    );
    assert_eq!(case.binding(MANUAL).unwrap().task_id, "TaskC");
    confirmed_baseline(&case.scenario, MANUAL, CompletionState::Incomplete);
    case.confirm_without_new_writes();
    assert_eq!(case.commands(), all);
}
