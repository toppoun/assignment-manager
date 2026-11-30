use std::path::{Path, PathBuf};

use crate::todoist_sync::integrated::execution::IntegratedApplyReport;

use super::*;

fn backup(case: &Case) -> Vec<u8> {
    let path = case.scenario.directory.path().join(DATABASE_NAME);
    assert!(!fixture::journal_path(&case.scenario).exists());
    fs::read(path).unwrap()
}

fn unguarded_restore_control(case: &Case, bytes: &[u8]) {
    let path = case.scenario.directory.path().join(DATABASE_NAME);
    assert!(!fixture::journal_path(&case.scenario).exists());
    fs::write(path, bytes).unwrap();
    let status = case
        .server
        .run(&case.scenario, case.directions, Action::Status, None);
    assert!(status["block"].is_null(), "{status}");
    case.assert_storage_integrity();
}

fn run_at(case: &Case, at: DateTime<Utc>) -> (IntegratedPreview, IntegratedApplyReport) {
    with_input(case, NORMAL, |input| {
        let preview = preview_integrated_at(input, &clock(at)).unwrap();
        let report = apply_integrated_at(input, &approve(&preview), &clock(at));
        (preview, report)
    })
}

fn execute_process(case: &Case, recover: bool) {
    let plan = case.preview();
    let report = case.run_plan(&plan, recover, plan["scopes"].clone(), None);
    assert!(report["block"].is_null(), "{plan}: {report}");
}

fn set_page(case: &Case, title: &str, done: bool) {
    case.server
        .pages
        .lock()
        .unwrap()
        .insert(PAGE_A.into(), row(PAGE_A, title, done));
}

fn writes(case: &Case) -> (usize, usize) {
    (case.commands().len(), case.server.patch_log().len())
}

#[test]
fn restore_stop_prepared_ignores_the_end_of_remote_deduplication() {
    for dedup in [true, false] {
        let case = case(vec![row(PAGE_A, TITLE, false)]);
        case.interrupt(
            &case.preview(),
            Stop::Local(Checkpoint::Prepared),
            IntentState::Prepared,
        );
        let saved = case.metadata_intent();
        let uuid = saved.uuid();
        assert!(saved.first_possible_send_at().is_none());
        let old = backup(&case);
        execute_process(&case, true);
        assert_eq!(writes(&case), (1, 0));
        let first_task = case.binding(PAGE_A).unwrap().task_id;
        let first_possible = case
            .scenario
            .read()
            .intent(uuid)
            .unwrap()
            .first_possible_send_at()
            .unwrap();
        unguarded_restore_control(&case, &old);
        assert!(case.binding(PAGE_A).is_none());
        assert_eq!(case.metadata_intent().state(), IntentState::Prepared);
        assert!(case.metadata_intent().first_possible_send_at().is_none());
        if !dedup {
            let mut remote = case.scenario.remote.lock().unwrap();
            assert!(remote.receipts.remove(uuid).is_some());
        }
        let at = first_possible
            + if dedup {
                TimeDelta::hours(1)
            } else {
                TimeDelta::days(30)
            };
        let (plan, report) = run_at(&case, at);
        assert_eq!(plan.selected_recovery.as_deref(), Some(PAGE_A));
        assert_eq!(plan.selected_recovery_sends(), 1);
        assert_eq!(report.block, None);
        let commands = case.commands();
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0], commands[1]);
        assert_eq!(commands[0]["uuid"], uuid);
        assert_eq!(
            case.scenario.read().intent(uuid).unwrap().command_json(),
            saved.command_json()
        );
        let after = case.binding(PAGE_A).unwrap().task_id;
        assert_eq!(after == first_task, dedup);
        let task_count = case.scenario.remote.lock().unwrap().tasks.len();
        assert_eq!(task_count, if dedup { 1 } else { 2 });
        let restored_first = case
            .scenario
            .read()
            .intent(uuid)
            .unwrap()
            .first_possible_send_at()
            .unwrap();
        assert!(restored_first >= at && restored_first > first_possible);
        assert_protected(&case, &old, at);
        println!(
            "B dedup_retained={dedup} original_command=1 restore_command=1 uuid_and_payload_equal=true remote_tasks={task_count} first_possible_rebased=true"
        );
    }
}

#[test]
fn restore_stop_uncertain_intents_keep_the_original_window_and_recheck() {
    for state in [IntentState::MayHaveSent, IntentState::Unknown] {
        let case = case(vec![row(PAGE_A, TITLE, false)]);
        case.interrupt(
            &case.preview(),
            if state == IntentState::Unknown {
                Stop::Http(HttpStop::BeforeApply, 1)
            } else {
                Stop::Local(Checkpoint::MayHaveSent)
            },
            IntentState::MayHaveSent,
        );
        if state == IntentState::Unknown {
            case.scenario
                .writer()
                .mark_unknown(case.metadata_intent().uuid())
                .unwrap();
        }
        let saved = case.metadata_intent();
        let uuid = saved.uuid();
        let first = saved.first_possible_send_at().unwrap();
        let old = backup(&case);
        assert!(case.scenario.remote.lock().unwrap().tasks.is_empty());
        let before_success = case.commands().len();
        execute_process(&case, true);
        assert_eq!(case.commands().len(), before_success + 1);
        let first_task = case.binding(PAGE_A).unwrap().task_id;

        for (reason, at, title) in [
            (
                RecoveryHold::ReplayExpired,
                first + TimeDelta::days(13),
                TITLE,
            ),
            (
                RecoveryHold::InvalidClock,
                first - TimeDelta::hours(1),
                TITLE,
            ),
            (
                RecoveryHold::CurrentPlanDiffers,
                first + TimeDelta::hours(1),
                NEW_TITLE,
            ),
        ] {
            unguarded_restore_control(&case, &old);
            assert_eq!(case.metadata_intent().state(), state);
            assert!(case.binding(PAGE_A).is_none());
            set_page(&case, title, false);
            let count = writes(&case);
            let (plan, report) = run_at(&case, at);
            assert_eq!(plan.selected_recovery, None);
            assert_eq!(
                plan.recovery[PAGE_A],
                RecoveryDisposition::Metadata(RecoveryDecision::Hold(reason))
            );
            assert_eq!(report.block, Some(IntegratedBlock::RecoveryHeld));
            assert_eq!(writes(&case), count);
            assert_eq!(case.metadata_intent().first_possible_send_at(), Some(first));
            println!(
                "C {state:?} {reason:?}: restore_writes=0 binding_missing=true first_possible_preserved=true"
            );
        }
        unguarded_restore_control(&case, &old);
        set_page(&case, TITLE, false);
        let count = writes(&case);
        let (preview, report) = run_at(&case, first + TimeDelta::hours(1));
        assert_eq!(preview.selected_recovery.as_deref(), Some(PAGE_A));
        assert_eq!(report.block, None);
        assert_eq!(writes(&case), (count.0 + 1, count.1));
        let commands = case.commands();
        let expected: Vec<Value> = serde_json::from_str(saved.command_json()).unwrap();
        assert_eq!(commands.last().unwrap(), &expected[0]);
        assert_eq!(case.binding(PAGE_A).unwrap().task_id, first_task);
        assert_eq!(
            case.scenario
                .read()
                .intent(uuid)
                .unwrap()
                .first_possible_send_at(),
            Some(first)
        );
        assert_eq!(case.scenario.remote.lock().unwrap().tasks.len(), 1);
        println!(
            "C {state:?} in_window: pre_success_HTTP_attempts={before_success} original_success_command=1 restore_writes=1 same_payload=true remote_tasks=1"
        );

        unguarded_restore_control(&case, &old);
        case.scenario
            .remote
            .lock()
            .unwrap()
            .tasks
            .get_mut(&first_task)
            .unwrap()["content"] = json!("合成リモート編集");
        let count = writes(&case);
        let (_, report) = run_at(&case, first + TimeDelta::hours(1));
        assert_eq!(
            report.block,
            Some(IntegratedBlock::Metadata(RunBlock::OperationNeedsRecovery)),
            "{report:?}"
        );
        assert_eq!(writes(&case), (count.0 + 1, count.1));
        assert_eq!(case.metadata_intent().state(), IntentState::RemoteSucceeded);
        assert_eq!(case.binding(PAGE_A).unwrap().task_id, first_task);
        assert!(case.binding(PAGE_A).unwrap().confirmed_at.is_none());
        assert_eq!(
            case.scenario.remote.lock().unwrap().tasks[&first_task]["content"],
            "合成リモート編集"
        );
        assert_protected(&case, &old, first + TimeDelta::hours(1));
        println!(
            "C {state:?} task_edited_in_window: restore_writes=1 cached_receipt_only=true managed_confirmation=false remote_edit_preserved=true"
        );
    }
}

#[test]
fn restore_stop_stale_managed_values_treat_matching_manual_edits_as_owned() {
    let case = case(vec![row(PAGE_A, OLD_TITLE, false)]);
    let legacy_link = link(PAGE_A).replace("www.notion.so", "notion.so");
    let label = "以前の管理ラベル";
    let manual = "独立した手動ラベル";
    let mut seed = fields(PAGE_A, OLD_TITLE);
    seed.labels = [label.to_owned()].into();
    seed.description = legacy_link.clone();
    let mut task = todoist_mock::task(TASK, Value::Null);
    task["content"] = json!(OLD_TITLE);
    task["description"] = json!(legacy_link);
    task["labels"] = json!([label]);
    {
        let writer = case.scenario.writer();
        writer
            .prepare(
                PAGE_A,
                &id(32),
                IntentOperation::Create {
                    temp_id: id(33),
                    fields: seed,
                },
                time(),
            )
            .unwrap();
        writer.mark_possible_send(&id(32), time()).unwrap();
        writer
            .record_remote_success(
                &CommandResult {
                    uuid: id(32),
                    outcome: CommandOutcome::Created {
                        task_id: TASK.into(),
                    },
                },
                time(),
            )
            .unwrap();
        writer
            .confirm_readback(
                &id(32),
                &serde_json::from_value(task.clone()).unwrap(),
                time(),
            )
            .unwrap();
    }
    case.scenario
        .remote
        .lock()
        .unwrap()
        .tasks
        .insert(TASK.into(), task);
    open_baseline(&case.scenario);
    let old = backup(&case);
    set_page(&case, NEW_TITLE, false);
    execute_process(&case, false);
    assert_eq!(writes(&case), (1, 0));
    assert_eq!(case.task()["content"], NEW_TITLE);
    assert_eq!(case.task()["description"], link(PAGE_A));
    assert_eq!(case.task()["labels"], json!([]));
    let current = backup(&case);

    unguarded_restore_control(&case, &old);
    let (plan, report) = run_at(&case, Utc::now());
    assert_eq!(writes(&case), (1, 0));
    assert_eq!(report.block, None);
    assert_eq!(plan.phase, IntegratedPhase::LocalState);
    assert_eq!(
        case.binding(PAGE_A).unwrap().managed.content.as_deref(),
        Some(OLD_TITLE)
    );
    println!(
        "D unchanged remote after restore: writes=0 stale_title_baseline_retained=true local_label_revocation=true"
    );

    unguarded_restore_control(&case, &current);
    {
        let mut remote = case.scenario.remote.lock().unwrap();
        let task = remote.tasks.get_mut(TASK).unwrap();
        task["labels"] = json!([label, manual]);
        task["description"] = json!(format!("手動メモ\n{legacy_link}"));
        task["content"] = json!(OLD_TITLE);
    }
    let (control, _) = run_at(&case, Utc::now());
    assert_eq!(control.phase, IntegratedPhase::Unchanged);
    assert_eq!(writes(&case), (1, 0));
    assert_eq!(case.task()["labels"], json!([label, manual]));

    unguarded_restore_control(&case, &old);
    let (plan, report) = run_at(&case, Utc::now());
    assert_eq!(plan.phase, IntegratedPhase::NewWrites);
    assert_eq!(report.block, None);
    assert_eq!(writes(&case), (2, 0));
    assert_eq!(case.task()["labels"], json!([manual]));
    assert_eq!(
        case.task()["description"],
        format!("手動メモ\n{}", link(PAGE_A))
    );
    assert_eq!(case.task()["content"], NEW_TITLE);
    assert_eq!(case.commands()[1]["type"], "item_update");
    {
        let mut remote = case.scenario.remote.lock().unwrap();
        let task = remote.tasks.get_mut(TASK).unwrap();
        task["labels"] = json!([label, manual]);
        task["description"] = json!(format!("手動メモ\n{legacy_link}"));
        task["content"] = json!(OLD_TITLE);
    }
    assert_protected(&case, &old, Utc::now());
    assert_eq!(case.task()["labels"], json!([label, manual]));
    assert_eq!(writes(&case), (2, 0));
    println!(
        "D manual values matching old management: current_db_writes=0 restore_writes=1 old_label_deleted=true title_overwritten=true old_link_replaced=true unrelated_note_and_label_preserved=true"
    );
}

#[test]
fn restore_stop_rewound_completion_baseline_can_recomplete_either_side() {
    let directions = WriteDirections {
        to_todoist: true,
        to_notion: true,
        ..WriteDirections::default()
    };
    for notion_initially_done in [true, false] {
        for (notion_done, todoist_done) in
            [(true, true), (true, false), (false, true), (false, false)]
        {
            let case = Case::bound(
                OLD_TITLE,
                notion_initially_done,
                !notion_initially_done,
                directions,
            );
            let old = backup(&case);
            execute_process(&case, false);
            confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Complete);
            let initial = writes(&case);
            assert_eq!(
                initial,
                if notion_initially_done {
                    (1, 0)
                } else {
                    (0, 1)
                }
            );
            let current = backup(&case);
            set_page(&case, OLD_TITLE, notion_done);
            if !todoist_done {
                let mut remote = case.scenario.remote.lock().unwrap();
                let task = remote.tasks.get_mut(TASK).unwrap();
                task["checked"] = json!(false);
                task["completed_at"] = Value::Null;
            }
            let (current_plan, _) = run_at(&case, Utc::now());
            assert_eq!(writes(&case), initial);
            if notion_done ^ todoist_done {
                assert_eq!(current_plan.phase, IntegratedPhase::Unchanged);
                assert!(matches!(
                    current_plan.plan.entries[0].action,
                    IntegratedAction::Held(_)
                ));
            }

            unguarded_restore_control(&case, &old);
            confirmed_baseline(&case.scenario, PAGE_A, CompletionState::Incomplete);
            let (restored, report) = run_at(&case, Utc::now());
            assert_eq!(report.block, None, "{report:?}");
            let delta = (writes(&case).0 - initial.0, writes(&case).1 - initial.1);
            assert_eq!(
                delta,
                match (notion_done, todoist_done) {
                    (true, false) => (1, 0),
                    (false, true) => (0, 1),
                    _ => (0, 0),
                }
            );
            let state = if !notion_done && !todoist_done {
                CompletionState::Incomplete
            } else {
                CompletionState::Complete
            };
            confirmed_baseline(&case.scenario, PAGE_A, state);
            println!(
                "E initial_writes={initial:?} observed=({notion_done},{todoist_done}) current_phase={:?} restored_phase={:?} restore_writes={delta:?} baseline={state:?}",
                current_plan.phase, restored.phase
            );
            set_page(&case, OLD_TITLE, notion_done);
            if todoist_done {
                set_complete(&case.scenario, "2026-11-28T02:05:00Z");
            } else {
                let mut remote = case.scenario.remote.lock().unwrap();
                let task = remote.tasks.get_mut(TASK).unwrap();
                task["checked"] = json!(false);
                task["completed_at"] = Value::Null;
            }
            let before = writes(&case);
            assert_protected(&case, &old, Utc::now());
            assert_eq!(writes(&case), before);
            assert_ne!(backup(&case), current);
        }
    }
}

fn assert_protected(case: &Case, bytes: &[u8], at: DateTime<Utc>) {
    let directory = case.scenario.directory.path();
    let target = &case.scenario.target;
    let previous = backup(case);
    let source = tempfile::NamedTempFile::new().unwrap();
    fs::write(source.path(), bytes).unwrap();
    let stale = case.preview();
    let guard = StateStore::begin_restore(directory, target).unwrap();
    guard.install_backup(source.path()).unwrap();
    drop(guard);
    assert_eq!(backup(case), bytes);
    assert_eq!(fs::read(source.path()).unwrap(), bytes);
    assert_eq!(fs::read(original_path(directory)).unwrap(), previous);

    with_input(case, NORMAL, |input| {
        let fresh = preview_integrated_at(input, &clock(at)).unwrap();
        let before = case.server.request_count();
        for hash in [
            IntegratedPlanHash::parse(stale["hash"].as_str().unwrap()).unwrap(),
            fresh.hash,
        ] {
            let report = apply_integrated_reviewed(input, &hash, |_, _| {
                panic!("restore stop must precede approval evaluation")
            });
            assert_eq!(
                report.block,
                Some(IntegratedBlock::State(StateError::RestorePending))
            );
        }
        assert_eq!(case.server.request_count(), before);
        assert_eq!(
            backup(case),
            bytes,
            "apply must not change local SQLite state"
        );
    });
}

#[test]
fn restore_stop_blocks_creation_after_an_intent_free_backup() {
    let case = case(vec![row(PAGE_A, TITLE, false)]);
    let old = backup(&case);
    execute_process(&case, false);
    assert_eq!(writes(&case), (1, 0));
    let first = case.binding(PAGE_A).unwrap().task_id;
    unguarded_restore_control(&case, &old);
    execute_process(&case, false);
    assert_eq!(writes(&case), (2, 0));
    assert_ne!(case.binding(PAGE_A).unwrap().task_id, first);
    assert_ne!(case.commands()[0]["uuid"], case.commands()[1]["uuid"]);
    assert_protected(&case, &old, Utc::now());
    assert_eq!(writes(&case), (2, 0));
    assert!(case.binding(PAGE_A).is_none());
}

#[test]
fn restore_stop_survives_process_termination_at_each_restore_boundary() {
    for (point, replaced) in [
        (Checkpoint::RestoreStopSaved, false),
        (Checkpoint::RestoreBeforeReplace, false),
        (Checkpoint::RestoreAfterReplace, true),
        (Checkpoint::RestoreValidating, true),
    ] {
        let case = case(vec![row(PAGE_A, TITLE, false)]);
        let old = backup(&case);
        execute_process(&case, false);
        let current = backup(&case);
        let old_backup = tempfile::NamedTempFile::new().unwrap();
        fs::write(old_backup.path(), &old).unwrap();
        let old_plan = case.preview();
        case.server.run_observing_checkpoint(
            &case.scenario,
            case.directions,
            Action::Restore {
                source: old_backup.path().to_owned(),
            },
            Some(Stop::Local(point)),
            || {
                let report = case.run_plan(&old_plan, false, json!(["metadata_write"]), None);
                assert_eq!(report["block"], "State(Busy)");
                let status = case
                    .server
                    .run(&case.scenario, case.directions, Action::Status, None);
                assert_eq!(
                    status["block"], "Busy",
                    "inspection must not open the swapping DB"
                );
            },
        );
        assert_eq!(
            backup(&case),
            if replaced { &old } else { &current }.as_slice()
        );
        let restart = case
            .server
            .run(&case.scenario, case.directions, Action::OpenWriter, None);
        assert_eq!(restart["block"], "RestorePending");
        let fresh = case.preview();
        let before = case.server.request_count();
        for recover in [false, true] {
            let report = case.run_plan(
                &fresh,
                recover,
                json!(["metadata_write", "metadata_recovery"]),
                None,
            );
            assert_eq!(report["block"], "State(RestorePending)");
        }
        assert_eq!(case.server.request_count(), before);
        assert_eq!(writes(&case), (1, 0));
        let (directory, target) = (case.scenario.directory.path(), &case.scenario.target);
        // Retrying the managed operation must preserve the original even if the
        // earlier process made it as far as installing the backup.
        let guard = StateStore::begin_restore(directory, target).unwrap();
        guard.install_backup(old_backup.path()).unwrap();
        drop(guard);
        assert_eq!(fs::read(original_path(directory)).unwrap(), current);
        assert_eq!(backup(&case), old);
    }
}

#[test]
fn restore_stop_cannot_start_while_apply_or_recover_owns_the_writer() {
    for recover in [false, true] {
        let case = case(vec![row(PAGE_A, TITLE, false)]);
        if recover {
            save_metadata(&case, PAGE_A, 1, create(PAGE_A, 1), IntentState::Prepared);
        }
        let plan = case.preview();
        case.server.run_observing_checkpoint(
            &case.scenario,
            case.directions,
            Action::Apply {
                hash: plan["hash"].as_str().unwrap().into(),
                scopes: serde_json::from_value(plan["scopes"].clone()).unwrap(),
                recover,
            },
            Some(Stop::Local(Checkpoint::MayHaveSent)),
            || {
                let dir = case.scenario.directory.path();
                let target = &case.scenario.target;
                assert_eq!(
                    StateStore::begin_restore(dir, target).err(),
                    Some(StateError::Busy)
                );
                assert!(StateStore::check_restore_stop(dir, target).is_ok());
                assert!(
                    case.commands().is_empty(),
                    "the child is paused before HTTP"
                );
            },
        );
        let guard =
            StateStore::begin_restore(case.scenario.directory.path(), &case.scenario.target)
                .unwrap();
        drop(guard);
        let stopped = case.run_plan(&case.preview(), true, json!(["metadata_recovery"]), None);
        assert_eq!(stopped["block"], "State(RestorePending)");
        assert_eq!(writes(&case), (0, 0));
    }
}

fn original_path(directory: &Path) -> PathBuf {
    let record: Value =
        serde_json::from_slice(&fs::read(directory.join("todoist-restore-stop.v1.json")).unwrap())
            .unwrap();
    let id = record["restore_id"].as_str().unwrap();
    directory.join(format!("todoist-pre-restore.{id}.sqlite3"))
}

#[test]
fn cancel_restore_preserves_the_boundary_across_six_process_terminations() {
    use crate::todoist_sync::state::{LEGACY_APPROVAL_FILE, WRITE_APPROVAL_FILE};

    for (point, restored, revoked, released) in [
        (Checkpoint::CancelBeforeReplace, false, false, false),
        (Checkpoint::CancelAfterReplace, true, false, false),
        (Checkpoint::CancelValidating, true, false, false),
        (Checkpoint::CancelGrantsRevoked, true, true, false),
        (Checkpoint::CancelBeforeRelease, true, true, false),
        (Checkpoint::CancelAfterRelease, true, true, true),
    ] {
        let case = case(vec![row(PAGE_A, TITLE, false)]);
        let old = backup(&case);
        execute_process(&case, false);
        let current = backup(&case);
        let old_plan = case.preview();
        let old_backup = tempfile::NamedTempFile::new().unwrap();
        fs::write(old_backup.path(), &old).unwrap();
        let (directory, target) = (case.scenario.directory.path(), &case.scenario.target);
        let guard = StateStore::begin_restore(directory, target).unwrap();
        guard.install_backup(old_backup.path()).unwrap();
        drop(guard);
        let stop = directory.join("todoist-restore-stop.v1.json");
        let original = original_path(directory);
        for name in [WRITE_APPROVAL_FILE, LEGACY_APPROVAL_FILE] {
            fs::write(directory.join(name), b"synthetic grant fixture").unwrap();
        }
        let before = case.server.request_count();
        case.server.run_observing_checkpoint(
            &case.scenario,
            case.directions,
            Action::CancelRestore,
            Some(Stop::Local(point)),
            || {
                assert_eq!(
                    StateStore::open_writer(directory, target).err(),
                    Some(StateError::Busy)
                );
                assert_eq!(
                    StateStore::cancel_restore(directory, target).err(),
                    Some(if released {
                        StateError::NoRestoreStop
                    } else {
                        StateError::Busy
                    })
                );
            },
        );
        assert_eq!(case.server.request_count(), before);
        assert_eq!(
            backup(&case),
            if restored { &current } else { &old }.as_slice()
        );
        assert_eq!(fs::read(original).unwrap(), current);
        assert_eq!(!stop.exists(), released);
        for name in [WRITE_APPROVAL_FILE, LEGACY_APPROVAL_FILE] {
            assert_eq!(!directory.join(name).exists(), revoked);
        }

        if !released {
            let blocked = case.run_plan(&old_plan, false, json!(["metadata_write"]), None);
            assert_eq!(blocked["block"], "State(RestorePending)");
            assert_eq!(case.server.request_count(), before);
            // A preview made after publication of the first cancellation
            // generation still requires a fresh review on successful retry.
            let while_stopped = case.preview();
            let retried =
                case.server
                    .run(&case.scenario, case.directions, Action::CancelRestore, None);
            assert!(retried["block"].is_null(), "{retried}");
            assert_ne!(case.preview()["hash"], while_stopped["hash"]);
        }
        assert!(StateStore::open_writer(directory, target).is_ok());
        assert!(!stop.exists());
        assert_eq!(backup(&case), current);
        assert_ne!(case.preview()["hash"], old_plan["hash"]);
        assert_eq!(writes(&case), (1, 0));
    }
}
