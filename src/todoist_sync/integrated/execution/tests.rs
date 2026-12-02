use std::{
    fs,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::{
    notion::{NotionCompletionTarget, NotionCompletionWriter},
    todoist::{Task, TaskDetail},
    todoist_sync::{
        completion::{
            Children, CompletionLimits, CompletionState, NotionCurrent, NotionObservation, Read,
        },
        integrated::{
            ApprovalScope, IntegratedAction,
            execution::{
                IntegratedApplyInput, IntegratedApproval, IntegratedBlock, IntegratedPhase,
                IntegratedPlanHash, IntegratedPreview, IntegratedStatus, RecoveryDisposition,
                ReviewPolicy, WriteDirections, apply_at as apply_integrated_at, apply_integrated,
                apply_integrated_reviewed, preview_at as preview_integrated_at, preview_integrated,
            },
        },
        state::{CompletionReadback, DATABASE_NAME},
    },
};

use super::*;

#[path = "bench.rs"]
mod bench;
#[path = "contradiction_tests.rs"]
mod contradiction_tests;
#[path = "crash_tests.rs"]
mod crash_tests;
#[path = "external_change_tests.rs"]
mod external_change_tests;
#[path = "label_ownership_tests.rs"]
mod label_ownership_tests;

const BOT: &str = "00000000-0000-4000-8000-000000000099";
const OTHER_BOT: &str = "00000000-0000-4000-8000-000000000098";
const PARENT: &str = "00000000-0000-4000-8000-000000000002";
const TITLE: &str = "合成課題";

fn bot(id: &str) -> notion_mock::Exchange {
    notion_mock::Exchange::json(
        "GET",
        "/v1/users/me",
        json!({
            "object":"user", "type":"bot", "id":id, "bot":{"owner":{"type":"workspace","workspace":true}}
        }),
    )
}

fn row(page: &str, title: &str, done: bool) -> Value {
    snapshot::sync_assignment(page, title, done, None)
}

struct Fixture<'a> {
    case: &'a Scenario,
    notion: Vec<notion_mock::Exchange>,
    todoist: Script,
    writer: bool,
    managed: bool,
    patches: usize,
    course: Option<&'static str>,
}

impl<'a> Fixture<'a> {
    fn new(case: &'a Scenario) -> Self {
        Self {
            case,
            notion: Vec::new(),
            todoist: case.script(),
            writer: false,
            managed: false,
            patches: 0,
            course: None,
        }
    }

    fn capture(&mut self, rows: &[Value], details: &[&'static str]) -> &mut Self {
        self.capture_as(rows, details, BOT)
    }

    fn capture_as(&mut self, rows: &[Value], details: &[&'static str], reader: &str) -> &mut Self {
        if self.managed {
            self.notion.push(bot(reader));
        }
        self.notion
            .extend(snapshot::sync_snapshot(rows.to_vec(), self.course));
        if !self.managed {
            self.notion.push(bot(reader));
        }
        if self.writer {
            self.notion
                .push(bot(if self.managed { OTHER_BOT } else { BOT }));
        }
        self.todoist.observe();
        for &path in details {
            self.todoist.readback(path);
        }
        self
    }

    fn single(&mut self, done: bool) -> &mut Self {
        if self.writer {
            self.notion
                .push(bot(if self.managed { OTHER_BOT } else { BOT }));
        }
        self.notion.extend(snapshot::completion_page(done, false));
        self.todoist.observe().readback(TASK_PATH);
        self
    }

    fn patch(&mut self) -> &mut Self {
        self.patches += 1;
        self.notion.push(
            notion_mock::Exchange::json(
                "PATCH",
                format!("/v1/pages/{PAGE_A}"),
                row(PAGE_A, TITLE, true),
            )
            .check(|_, body| {
                assert_eq!(
                    body,
                    &json!({"properties":{"private":{"status":{"id":"done"}}}})
                );
            }),
        );
        self
    }

    fn run<T>(self, counts: (usize, usize), run: impl FnOnce(IntegratedApplyInput<'_>) -> T) -> T {
        assert_eq!((self.notion.len(), self.todoist.exchanges.len()), counts);
        let (notion, notion_server) = notion_mock::mock(self.notion);
        let (todoist, todoist_server) = todoist_mock::mock(self.todoist.exchanges);
        let mut properties = snapshot::read_properties();
        properties.incomplete_status_ids.push("other".into());
        let target = &self.case.target;
        let writer = self.writer.then(|| {
            NotionCompletionWriter::new(
                &notion,
                NotionCompletionTarget {
                    data_source_id: target.notion_data_source_id.clone(),
                    parent_database_id: PARENT.into(),
                    writer_bot_id: if self.managed { OTHER_BOT } else { BOT }.into(),
                    status_property_id: "private".into(),
                    complete_option_id: "done".into(),
                },
            )
            .unwrap()
        });
        let result = run(IntegratedApplyInput {
            metadata: ApplyInput {
                notion: &notion,
                notion_target: &self.case.notion_target,
                notion_properties: &properties,
                todoist: &todoist,
                state_directory: self.case.directory.path(),
                target,
                settings: &self.case.settings,
                limits: self.case.limits,
            },
            notion_writer: writer.as_ref(),
            safety: None,
            completion_limits: CompletionLimits {
                to_todoist: 3,
                to_notion: 3,
            },
            review_policy: self.managed.then(|| ReviewPolicy {
                reader_bot_id: BOT,
                notion_completion_target: writer.as_ref().map(NotionCompletionWriter::target),
                directions: WriteDirections {
                    to_notion: true,
                    ..WriteDirections::default()
                },
            }),
            budget: Default::default(),
        });
        assert_eq!(notion.read_counts(), (counts.0 - self.patches, 0));
        notion_server.join().unwrap();
        todoist_server.finish();
        result
    }
}

fn approve(preview: &IntegratedPreview) -> IntegratedApproval {
    IntegratedApproval {
        hash: preview.hash.clone(),
        scopes: preview.required_scopes.clone(),
    }
}

fn open_baseline(case: &Scenario) {
    let row: Task =
        serde_json::from_value(case.remote.lock().unwrap().tasks[TASK].clone()).unwrap();
    let detail = TaskDetail {
        account_id: ACCOUNT.into(),
        project_id: PROJECT.into(),
        task_id: TASK.into(),
        task: Some(row),
    };
    case.writer()
        .agree_completion(CompletionReadback {
            target: &case.target,
            notion: NotionObservation {
                page_id: PAGE_A,
                current: NotionCurrent::Status {
                    state: CompletionState::Incomplete,
                    option_id: "todo",
                },
            },
            notion_observed_at: time(),
            todoist_task_id: TASK,
            todoist_detail: Ok(&detail),
            todoist_detail_observed_at: time(),
            todoist_active_entry: Read::Complete(detail.task.as_ref()),
            todoist_active_observed_at: time(),
            children: Children::Absent,
            section_verified: true,
        })
        .unwrap();
}

fn confirmed_baseline(case: &Scenario, page: &str, state: CompletionState) {
    assert_eq!(
        case.read()
            .completion_baseline(page)
            .unwrap()
            .unwrap()
            .as_plan_record()
            .state,
        state
    );
}

fn set_complete(case: &Scenario, completed_at: &str) {
    let mut remote = case.remote.lock().unwrap();
    let task = remote.tasks.get_mut(TASK).unwrap();
    task["checked"] = json!(true);
    task["completed_at"] = json!(completed_at);
}

#[test]
fn integrated_no_changes_measures_only_two_shared_captures() {
    let case = Scenario::new();
    case.seed_binding(TITLE, None, None);
    open_baseline(&case);
    let rows = [row(PAGE_A, TITLE, false)];
    let mut script = Fixture::new(&case);
    script.capture(&rows, &[]).capture(&rows, &[]);
    script.run((8, 6), |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(preview.phase, IntegratedPhase::Unchanged);
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, None);
        assert_eq!(report.operations[0].status, IntegratedStatus::Unchanged);
        assert!(!report.repreview_required);
    });
}

#[test]
fn integrated_preview_creates_a_candidate_from_a_notion_app_page_url() {
    let case = Scenario::new();
    let mut assignment = row(PAGE_A, "Synthetic Assignment A", false);
    assignment["url"] = json!(format!(
        "https://app.notion.com/p/Synthetic-Assignment-A-{}",
        PAGE_A.replace('-', "")
    ));
    let mut script = Fixture::new(&case);
    script.capture(&[assignment], &[]);
    script.run((4, 3), |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(preview.phase, IntegratedPhase::NewWrites);
        let [entry] = preview.plan.entries.as_slice() else {
            panic!("expected one assignment in the plan");
        };
        assert_eq!(entry.page_id, PAGE_A);
        assert!(entry.held_fields.is_empty());
        let IntegratedAction::CreateTodoist(fields) = &entry.action else {
            panic!("expected a Todoist creation candidate");
        };
        assert_eq!(fields.description, link(PAGE_A));
    });
    assert!(case.remote.lock().unwrap().commands.is_empty());
}

#[test]
fn integrated_creation_measures_readback_before_establishing_open_baseline() {
    let case = Scenario::new();
    let rows = [row(PAGE_A, TITLE, false)];
    let mut script = Fixture::new(&case);
    script
        .capture(&rows, &[])
        .capture(&rows, &[])
        .capture(&rows, &[]);
    script.todoist.send(Effect::Success).readback(TASK_PATH);
    script.capture(&rows, &[TASK_PATH]);
    script.run((16, 15), |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(
            preview.required_scopes,
            BTreeSet::from([ApprovalScope::MetadataWrite])
        );
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, None);
        assert_eq!(report.operations[0].status, IntegratedStatus::Confirmed);
        assert!(report.operations[0].baseline_confirmed && report.repreview_required);
    });
    confirmed_baseline(&case, PAGE_A, CompletionState::Incomplete);
}

#[test]
fn integrated_update_measures_reads_and_uses_reviewed_before_and_after() {
    let case = Scenario::new();
    case.seed_binding("旧題", None, None);
    open_baseline(&case);
    let rows = [row(PAGE_A, TITLE, false)];
    let mut script = Fixture::new(&case);
    script
        .capture(&rows, &[])
        .capture(&rows, &[])
        .capture(&rows, &[]);
    script.todoist.send(Effect::Success).readback(TASK_PATH);
    script.run((12, 11), |input| {
        let preview = preview_integrated(input).unwrap();
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, None);
        assert_eq!(report.operations[0].status, IntegratedStatus::Confirmed);
    });
    let remote = case.remote.lock().unwrap();
    assert_eq!(remote.commands[0]["type"], "item_update");
    assert_eq!(remote.tasks[TASK]["content"], TITLE);
}

#[test]
fn integrated_completion_to_todoist_keeps_the_existing_send_and_readback() {
    let case = Scenario::new();
    case.seed_binding("旧題", None, None);
    open_baseline(&case);
    let mut script = Fixture::new(&case);
    let rows = [row(PAGE_A, TITLE, true)];
    for _ in 0..3 {
        script.capture(&rows, &[TASK_PATH]);
    }
    script.single(true).single(true);
    script.todoist.send(Effect::Success);
    script.single(true);
    script.run((18, 25), |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(
            preview.required_scopes,
            BTreeSet::from([ApprovalScope::CompleteTodoist])
        );
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, None);
        assert!(report.operations[0].baseline_confirmed);
        assert_eq!(report.operations[0].status, IntegratedStatus::Confirmed);
    });
    let remote = case.remote.lock().unwrap();
    assert_eq!(remote.commands.len(), 1);
    assert_eq!(remote.commands[0]["type"], "item_complete");
    assert_eq!(remote.tasks[TASK]["content"], "旧題");
    confirmed_baseline(&case, PAGE_A, CompletionState::Complete);
}

#[test]
fn integrated_completion_to_notion_measures_one_status_only_patch() {
    let case = Scenario::new();
    case.seed_binding("旧題", None, None);
    open_baseline(&case);
    set_complete(&case, "2026-11-28T02:05:00Z");
    let mut script = Fixture::new(&case);
    script.writer = true;
    script.managed = true;
    let rows = [row(PAGE_A, TITLE, false)];
    for _ in 0..3 {
        script.capture(&rows, &[TASK_PATH]);
    }
    script.single(false).single(false).patch().single(true);
    script.run((25, 24), |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(
            preview.required_scopes,
            BTreeSet::from([ApprovalScope::CompleteNotion])
        );
        let report = apply_integrated_reviewed(input, &preview.hash, |store, checked| {
            assert_eq!(store.target(), &case.target);
            assert_eq!(
                checked.required_scopes,
                BTreeSet::from([ApprovalScope::CompleteNotion])
            );
            Some(BTreeSet::from([ApprovalScope::CompleteNotion]))
        });
        assert_eq!(report.block, None);
        assert!(report.operations[0].baseline_confirmed);
        assert_eq!(report.operations[0].status, IntegratedStatus::Confirmed);
    });
    assert!(case.remote.lock().unwrap().commands.is_empty());
    confirmed_baseline(&case, PAGE_A, CompletionState::Complete);
}

#[test]
fn integrated_capture_reuses_a_bound_ancestor_observation() {
    const ANCESTOR: &str = "SyntheticAncestor";
    const ANCESTOR_PATH: &str = "/api/v1/tasks/SyntheticAncestor";
    let case = Scenario::new();
    case.seed_binding(TITLE, None, None);
    open_baseline(&case);
    let ancestor = todoist_mock::task(ANCESTOR, Value::Null);
    case.writer()
        .link_verified(
            MANUAL,
            &serde_json::from_value(ancestor.clone()).unwrap(),
            time(),
        )
        .unwrap();
    set_complete(&case, "2026-11-28T03:00:00Z");
    {
        let mut remote = case.remote.lock().unwrap();
        remote.tasks.get_mut(TASK).unwrap()["parent_id"] = json!(ANCESTOR);
        let mut ancestor = ancestor;
        ancestor["checked"] = json!(true);
        ancestor["completed_at"] = json!("2026-11-28T04:00:00Z");
        remote.tasks.insert(ANCESTOR.into(), ancestor);
    }
    let rows = [row(PAGE_A, TITLE, false), row(MANUAL, "親タスク", false)];
    let mut script = Fixture::new(&case);
    script.writer = true;
    script.capture(&rows, &[TASK_PATH, ANCESTOR_PATH]);
    script.run((5, 5), |input| {
        let preview = preview_integrated(input).unwrap();
        let entry = preview
            .plan
            .entries
            .iter()
            .find(|entry| entry.page_id == PAGE_A)
            .unwrap();
        assert!(matches!(
            entry.action,
            IntegratedAction::CompleteNotion { .. }
        ));
    });
}

#[test]
fn integrated_review_policy_keeps_a_disabled_direction_held() {
    let case = Scenario::new();
    case.seed_binding(TITLE, None, None);
    open_baseline(&case);
    let mut script = Fixture::new(&case);
    script.managed = true;
    let rows = [row(PAGE_A, TITLE, true)];
    script
        .capture(&rows, &[TASK_PATH])
        .capture(&rows, &[TASK_PATH]);
    script.run((8, 8), |input| {
        let preview = preview_integrated(input).unwrap();
        assert!(preview.required_scopes.is_empty());
        assert_eq!(
            preview.plan.entries[0].action,
            crate::todoist_sync::integrated::IntegratedAction::Held(
                crate::todoist_sync::integrated::IntegratedHold::DirectionDisabled(
                    ApprovalScope::CompleteTodoist
                )
            )
        );
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.operations[0].status, IntegratedStatus::Held);
    });
    assert!(case.remote.lock().unwrap().commands.is_empty());
}

#[test]
fn integrated_multiple_creates_accept_only_their_own_changes_and_establish_both_baselines() {
    let mut case = Scenario::new();
    case.limits.create = 2;
    let rows = [row(PAGE_A, TITLE, false), row(MANUAL, "別の課題", false)];
    let mut script = Fixture::new(&case);
    for _ in 0..3 {
        script.capture(&rows, &[]);
    }
    script.todoist.send(Effect::Success).readback(TASK_PATH);
    script.capture(&rows, &[TASK_PATH]);
    script
        .todoist
        .send(Effect::Success)
        .readback(SECOND_TASK_PATH);
    script.capture(&rows, &[TASK_PATH, SECOND_TASK_PATH]);
    script.run((20, 22), |input| {
        let preview = preview_integrated(input).unwrap();
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, None);
        assert!(report.repreview_required);
        assert!(
            report
                .operations
                .iter()
                .all(|row| row.status == IntegratedStatus::Confirmed && row.baseline_confirmed)
        );
    });
    confirmed_baseline(&case, PAGE_A, CompletionState::Incomplete);
    confirmed_baseline(&case, MANUAL, CompletionState::Incomplete);
}

#[test]
fn integrated_mixed_completion_and_create_keep_both_direction_and_metadata_approvals() {
    let case = Scenario::new();
    case.seed_binding(TITLE, None, None);
    open_baseline(&case);
    let rows = [row(PAGE_A, TITLE, true), row(MANUAL, "別の課題", false)];
    let mut script = Fixture::new(&case);
    for _ in 0..3 {
        script.capture(&rows, &[TASK_PATH]);
    }
    script.single(true).single(true);
    script.todoist.send(Effect::Success);
    script.single(true);
    script.capture(&rows, &[TASK_PATH]);
    script
        .todoist
        .send(Effect::Success)
        .readback(SECOND_TASK_PATH);
    script.capture(&rows, &[TASK_PATH, SECOND_TASK_PATH]);
    script.run((26, 36), |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(
            preview.required_scopes,
            BTreeSet::from([ApprovalScope::MetadataWrite, ApprovalScope::CompleteTodoist])
        );
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, None);
        assert!(
            report
                .operations
                .iter()
                .all(|row| row.status == IntegratedStatus::Confirmed && row.baseline_confirmed)
        );
    });
    let remote = case.remote.lock().unwrap();
    assert_eq!(remote.commands[0]["type"], "item_complete");
    assert_eq!(remote.commands[1]["type"], "item_add");
    confirmed_baseline(&case, PAGE_A, CompletionState::Complete);
    confirmed_baseline(&case, MANUAL, CompletionState::Incomplete);
}

#[test]
fn integrated_label_ownership_revocation_requires_metadata_approval_and_a_new_preview() {
    let case = Scenario::new();
    case.seed_binding(TITLE, Some("授業"), None);
    open_baseline(&case);
    case.remote.lock().unwrap().tasks.get_mut(TASK).unwrap()["labels"] = json!([]);
    let rows = [row(PAGE_A, TITLE, false)];
    let mut script = Fixture::new(&case);
    for _ in 0..4 {
        script.capture(&rows, &[]);
    }
    script.run((16, 12), |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(preview.phase, IntegratedPhase::LocalState);
        assert_eq!(
            preview.label_revocations[0].before,
            BTreeSet::from(["授業".into()])
        );
        let mut denied = approve(&preview);
        denied.scopes.clear();
        assert!(matches!(
            apply_integrated(input, &denied).block,
            Some(IntegratedBlock::ApprovalMissing(_))
        ));
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, None);
        assert!(report.repreview_required);
        assert_eq!(report.operations[0].status, IntegratedStatus::LabelsRevoked);
        assert_eq!(
            preview_integrated(input).unwrap().phase,
            IntegratedPhase::Unchanged
        );
    });
    assert!(case.remote.lock().unwrap().commands.is_empty());
}

#[test]
fn integrated_plan_hash_changes_for_edits_and_authentication_without_touching_state() {
    let case = Scenario::new();
    let rows = [row(PAGE_A, TITLE, false), row(MANUAL, "別の課題", false)];
    let mut reversed = [rows[1].clone(), rows[0].clone()];
    reversed[0]["last_edited_time"] = json!("2026-11-28T10:30:00Z");
    let changed = [row(PAGE_A, "外部変更", false), rows[1].clone()];
    let mut script = Fixture::new(&case);
    script
        .capture(&rows, &[])
        .capture(&reversed, &[])
        .capture_as(&rows, &[], OTHER_BOT)
        .capture(&changed, &[]);
    let before = fs::read(case.directory.path().join(DATABASE_NAME)).unwrap();
    script.run((16, 12), |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(
            IntegratedPlanHash::parse(preview.hash.as_str()),
            Some(preview.hash.clone())
        );
        assert!(IntegratedPlanHash::parse("todoist-v1:").is_none());
        assert_eq!(preview_integrated(input).unwrap().hash, preview.hash);
        assert_ne!(preview_integrated(input).unwrap().hash, preview.hash);
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));
        assert!(report.repreview_required);
    });
    assert_eq!(
        fs::read(case.directory.path().join(DATABASE_NAME)).unwrap(),
        before
    );
    assert!(case.remote.lock().unwrap().commands.is_empty());
}

#[test]
fn integrated_remaining_set_rejects_both_a_changed_row_and_an_unapproved_new_row() {
    for changed_title in [true, false] {
        let case = Scenario::new();
        let rows = [row(PAGE_A, TITLE, false), row(MANUAL, "別の課題", false)];
        let mut after = rows.to_vec();
        if changed_title {
            after[1] = row(MANUAL, "途中で手動変更", false);
        } else {
            after.push(row(
                "00000000-0000-4000-8000-00000000000b",
                "途中で追加",
                false,
            ));
        }
        let mut script = Fixture::new(&case);
        for _ in 0..3 {
            script.capture(&rows, &[]);
        }
        script.todoist.send(Effect::Success).readback(TASK_PATH);
        script.capture(&after, &[TASK_PATH]);
        script.run((16, 15), |input| {
            let preview = preview_integrated(input).unwrap();
            let report = apply_integrated(input, &approve(&preview));
            assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));
            assert_eq!(report.operations[0].status, IntegratedStatus::Confirmed);
            assert_eq!(report.operations[1].status, IntegratedStatus::NotExecuted);
            assert!(report.repreview_required);
        });
        assert_eq!(case.remote.lock().unwrap().commands.len(), 1);
        assert!(case.read().completion_baseline(PAGE_A).unwrap().is_none());
    }
}

#[test]
fn integrated_missing_scope_or_limit_blocks_the_whole_batch() {
    let case = Scenario::new();
    case.seed_binding(TITLE, None, None);
    open_baseline(&case);
    let rows = [row(PAGE_A, TITLE, true), row(MANUAL, "別の課題", false)];
    let mut script = Fixture::new(&case);
    for _ in 0..4 {
        script.capture(&rows, &[TASK_PATH]);
    }
    script.run((16, 16), |mut input| {
        let preview = preview_integrated(input).unwrap();
        let mut approval = approve(&preview);
        approval.scopes.remove(&ApprovalScope::CompleteTodoist);
        let report = apply_integrated(input, &approval);
        assert_eq!(
            report.block,
            Some(IntegratedBlock::ApprovalMissing(BTreeSet::from([
                ApprovalScope::CompleteTodoist
            ])))
        );
        input.completion_limits.to_todoist = 0;
        let limited = preview_integrated(input).unwrap();
        assert_ne!(limited.hash, preview.hash);
        assert!(!limited.within_limits());
        assert_eq!(
            apply_integrated(input, &approve(&limited)).block,
            Some(IntegratedBlock::Limits)
        );
    });
    assert!(case.remote.lock().unwrap().commands.is_empty());
    assert_eq!(case.read().summary().unwrap().pending(), 0);
}

#[test]
fn integrated_baseline_pass_precedes_metadata_and_forces_repreview() {
    let case = Scenario::new();
    case.seed_binding("旧題", None, None);
    let rows = [row(PAGE_A, TITLE, false), row(MANUAL, "別の課題", false)];
    let mut script = Fixture::new(&case);
    script
        .capture(&rows, &[TASK_PATH])
        .capture(&rows, &[TASK_PATH])
        .capture(&rows, &[]);
    script.run((12, 11), |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(preview.phase, IntegratedPhase::LocalState);
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, None);
        assert!(report.repreview_required);
        assert_eq!(
            report.operations[0].status,
            IntegratedStatus::BaselineConfirmed
        );
        assert_eq!(report.operations[1].status, IntegratedStatus::NotExecuted);
        assert_eq!(
            apply_integrated(input, &approve(&preview)).block,
            Some(IntegratedBlock::PlanChanged)
        );
    });
    assert!(case.remote.lock().unwrap().commands.is_empty());
}

#[test]
fn integrated_unknown_stops_following_operations_and_keeps_saved_uuid() {
    let case = Scenario::new();
    let rows = [row(PAGE_A, TITLE, false), row(MANUAL, "別の課題", false)];
    let mut script = Fixture::new(&case);
    for _ in 0..3 {
        script.capture(&rows, &[]);
    }
    script.todoist.send(Effect::DropBeforeApply);
    script.run((12, 10), |input| {
        let preview = preview_integrated(input).unwrap();
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(
            report.block,
            Some(IntegratedBlock::Metadata(RunBlock::OperationNeedsRecovery))
        );
        assert_eq!(
            report.operations[0].status,
            IntegratedStatus::OutcomeUnknown
        );
        assert_eq!(report.operations[1].status, IntegratedStatus::NotExecuted);
        let pending = case.read().pending_intents().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(
            report.operations[0].uuid.as_deref(),
            Some(pending[0].uuid())
        );
    });
}

#[test]
fn integrated_local_save_failure_stops_and_readback_recovery_has_priority() {
    let case = Scenario::new();
    case.connection()
        .execute_batch(
            "CREATE TRIGGER integrated_test_fail BEFORE UPDATE ON intents
         WHEN NEW.state = 'confirmed' BEGIN SELECT RAISE(ABORT, 'test'); END",
        )
        .unwrap();
    let rows = [row(PAGE_A, TITLE, false), row(MANUAL, "別の課題", false)];
    let mut script = Fixture::new(&case);
    for _ in 0..3 {
        script.capture(&rows, &[]);
    }
    script.todoist.send(Effect::Success).readback(TASK_PATH);
    script.run((12, 11), |input| {
        let preview = preview_integrated(input).unwrap();
        let report = apply_integrated(input, &approve(&preview));
        assert!(matches!(
            report.block,
            Some(IntegratedBlock::Metadata(RunBlock::State(_)))
        ));
        assert!(report.operations[0].remote_acknowledged);
        assert_eq!(
            report.operations[0].status,
            IntegratedStatus::StateWriteFailed
        );
        assert_eq!(report.operations[1].status, IntegratedStatus::NotExecuted);
    });
    let pending = case.read().pending_intents().unwrap();
    assert_eq!(pending[0].state(), IntentState::RemoteSucceeded);
    let receipt_binding = case.read().binding(PAGE_A).unwrap().unwrap();
    assert_eq!(receipt_binding.task_id, TASK);
    assert!(receipt_binding.confirmed_at.is_none());
    case.connection()
        .execute_batch("DROP TRIGGER integrated_test_fail")
        .unwrap();

    let mut script = Fixture::new(&case);
    for _ in 0..3 {
        script.capture(&rows, &[TASK_PATH]);
    }
    script.todoist.readback(TASK_PATH);
    script.run((12, 13), |input| {
        let preview = preview_integrated(input).unwrap();
        assert_eq!(preview.phase, IntegratedPhase::Recovery);
        assert_eq!(
            preview.recovery[PAGE_A],
            RecoveryDisposition::Metadata(RecoveryDecision::Readback)
        );
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, None);
        assert!(report.repreview_required);
        assert_eq!(
            report.operations[0].uuid.as_deref(),
            Some(pending[0].uuid())
        );
        assert_eq!(report.operations[0].status, IntegratedStatus::Confirmed);
        assert_eq!(report.operations[1].status, IntegratedStatus::NotExecuted);
    });
    assert!(case.read().completion_baseline(PAGE_A).unwrap().is_none());
    assert_eq!(case.remote.lock().unwrap().commands.len(), 1);
}

#[test]
fn integrated_hash_binds_completed_at_notion_option_and_directional_scope() {
    let case = Scenario::new();
    case.seed_binding(TITLE, None, None);
    open_baseline(&case);
    let mut script = Fixture::new(&case);
    script.writer = true;
    let rows = [row(PAGE_A, TITLE, false)];
    let mut other = rows.clone();
    other[0]["properties"]["状態"]["status"]["id"] = json!("other");
    script
        .capture(&rows, &[TASK_PATH])
        .capture(&rows, &[TASK_PATH]);
    script.writer = false;
    script.capture(&rows, &[TASK_PATH]);
    script.writer = true;
    script.capture(&other, &[TASK_PATH]);
    set_complete(&case, "2026-11-28T03:00:00Z");
    script.run((19, 16), |input| {
        let original = preview_integrated(input).unwrap();
        assert_eq!(
            original.required_scopes,
            BTreeSet::from([ApprovalScope::CompleteNotion])
        );
        set_complete(&case, "2026-11-28T04:00:00Z");
        let later = preview_integrated(input).unwrap();
        assert_eq!(original.required_scopes, later.required_scopes);
        assert_ne!(original.hash, later.hash);
        let held = preview_integrated(IntegratedApplyInput {
            notion_writer: None,
            ..input
        })
        .unwrap();
        assert!(held.required_scopes.is_empty());
        assert_ne!(held.hash, later.hash);
        let alternative = preview_integrated(input).unwrap();
        assert_eq!(alternative.required_scopes, later.required_scopes);
        assert_ne!(alternative.hash, later.hash);
    });
}

#[test]
fn integrated_recovery_replay_window_changes_hash_without_creating_or_sending() {
    use chrono::TimeDelta;

    let case = Scenario::new();
    let writer = case.writer();
    writer
        .prepare(
            PAGE_A,
            UUID,
            IntentOperation::Create {
                temp_id: TEMP.into(),
                fields: fields(PAGE_A, TITLE),
            },
            time(),
        )
        .unwrap();
    writer.mark_possible_send(UUID, time()).unwrap();
    writer.mark_unknown(UUID).unwrap();
    drop(writer);
    let before = fs::read(case.directory.path().join(DATABASE_NAME)).unwrap();
    let rows = [row(PAGE_A, TITLE, false)];
    let mut script = Fixture::new(&case);
    script
        .capture(&rows, &[])
        .capture(&rows, &[])
        .capture(&rows, &[]);
    script.run((12, 9), |input| {
        let early = preview_integrated_at(input, &|| time() + TimeDelta::days(12)).unwrap();
        let late = preview_integrated_at(input, &|| time() + TimeDelta::days(13)).unwrap();
        assert_eq!(
            early.recovery[PAGE_A],
            RecoveryDisposition::Metadata(RecoveryDecision::Send(ChangeKind::Create))
        );
        assert_eq!(
            late.recovery[PAGE_A],
            RecoveryDisposition::Metadata(RecoveryDecision::Hold(RecoveryHold::ReplayExpired))
        );
        assert_ne!(early.hash, late.hash);
        let report = apply_integrated_at(input, &approve(&early), &|| time() + TimeDelta::days(13));
        assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));
    });
    assert_eq!(
        fs::read(case.directory.path().join(DATABASE_NAME)).unwrap(),
        before
    );
}

#[test]
fn integrated_completion_recovery_confirms_both_directions_without_resending() {
    use crate::todoist_sync::completion::{NotionRecoveryAction, TodoistRecoveryAction};

    for to_notion in [false, true] {
        let case = Scenario::new();
        case.seed_binding(TITLE, None, None);
        open_baseline(&case);
        if to_notion {
            set_complete(&case, "2026-11-28T02:05:00Z");
        }
        let mut script = Fixture::new(&case);
        script.writer = to_notion;
        let rows = [row(PAGE_A, TITLE, !to_notion)];
        for _ in 0..3 {
            script.capture(&rows, &[TASK_PATH]);
        }
        script.single(!to_notion).single(!to_notion);
        if to_notion {
            script.patches += 1;
            script.notion.push(notion_mock::Exchange::drop_response(
                "PATCH",
                format!("/v1/pages/{PAGE_A}"),
            ));
            script.single(false);
        } else {
            script.todoist.send(Effect::DropAfterApply);
            script.notion.extend(snapshot::completion_page(true, false));
            script.todoist.observe().missing_readback();
        }
        script.run(if to_notion { (25, 24) } else { (18, 25) }, |input| {
            let preview = preview_integrated(input).unwrap();
            let report = apply_integrated(input, &approve(&preview));
            assert!(report.block.is_some());
            assert_eq!(
                report.operations[0].status,
                IntegratedStatus::OutcomeUnknown
            );
        });
        let pending = case.read().pending_completion_intents().unwrap();
        assert_eq!(pending.len(), 1);
        let mut script = Fixture::new(&case);
        script.writer = to_notion;
        let rows = [
            row(PAGE_A, TITLE, true),
            row(MANUAL, "復旧中の新規候補", false),
        ];
        script.capture(&rows, &[TASK_PATH]).single(true);
        script.capture(&rows, &[TASK_PATH]).single(true);
        script.single(true).single(true);
        script.run(if to_notion { (22, 24) } else { (16, 24) }, |input| {
            let preview = preview_integrated(input).unwrap();
            let decision = if to_notion {
                RecoveryDisposition::Notion(NotionRecoveryAction::Readback)
            } else {
                RecoveryDisposition::Todoist(TodoistRecoveryAction::Readback)
            };
            assert_eq!(preview.recovery[PAGE_A], decision);
            let report = apply_integrated(input, &approve(&preview));
            assert_eq!(report.block, None);
            assert_eq!(
                report.operations[0].uuid.as_deref(),
                Some(pending[0].uuid())
            );
            assert!(report.operations[0].baseline_confirmed);
            assert_eq!(report.operations[1].status, IntegratedStatus::NotExecuted);
            assert!(report.repreview_required);
        });
        assert_eq!(
            case.remote.lock().unwrap().commands.len(),
            usize::from(!to_notion)
        );
        confirmed_baseline(&case, PAGE_A, CompletionState::Complete);
    }
}

#[test]
fn integrated_created_task_leaves_missing_baseline_if_notion_changed_before_readback() {
    let case = Scenario::new();
    let rows = [row(PAGE_A, TITLE, false)];
    let mut script = Fixture::new(&case);
    for _ in 0..3 {
        script.capture(&rows, &[]);
    }
    script.todoist.send(Effect::Success).readback(TASK_PATH);
    script.capture(&[row(PAGE_A, TITLE, true)], &[TASK_PATH]);
    script.run((16, 15), |input| {
        let preview = preview_integrated(input).unwrap();
        let report = apply_integrated(input, &approve(&preview));
        assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));
        assert_eq!(report.operations[0].status, IntegratedStatus::Confirmed);
        assert!(!report.operations[0].baseline_confirmed);
    });
    assert!(case.read().completion_baseline(PAGE_A).unwrap().is_none());
}

#[test]
fn integrated_lock_child() {
    let Some(directory) = std::env::var_os("ASSIGNMENT_MANAGER_INTEGRATED_LOCK_TEST") else {
        return;
    };
    let directory = Path::new(&directory);
    let target = SyncTarget {
        notion_data_source_id: notion_mock::target().assignments_data_source_id,
        todoist_account_id: ACCOUNT.into(),
        todoist_project_id: PROJECT.into(),
    };
    let _writer = StateStore::open_writer(directory, &target).unwrap();
    fs::write(directory.join("test-integrated-ready"), []).unwrap();
    thread::sleep(Duration::from_secs(10));
}

#[test]
fn integrated_apply_fails_before_network_when_a_distinct_process_holds_the_writer() {
    struct Holder(Child);
    impl Drop for Holder {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let case = Scenario::new();
    let rows = [row(PAGE_A, TITLE, false)];
    let mut script = Fixture::new(&case);
    script.capture(&rows, &[]);
    script.run((4, 3), |input| {
        let preview = preview_integrated(input).unwrap();
        let _holder = Holder(
            crate::test_spawn_gate::spawn(
                Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "todoist_sync::apply::tests::integrated_tests::integrated_lock_child",
                    ])
                    .env(
                        "ASSIGNMENT_MANAGER_INTEGRATED_LOCK_TEST",
                        case.directory.path(),
                    )
                    .stdout(Stdio::null()),
            )
            .unwrap(),
        );
        let start = Instant::now();
        while !case
            .directory
            .path()
            .join("test-integrated-ready")
            .is_file()
        {
            assert!(
                start.elapsed() < Duration::from_secs(4),
                "writer child did not start"
            );
            thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(
            apply_integrated(input, &approve(&preview)).block,
            Some(IntegratedBlock::State(StateError::Busy))
        );
    });
}
