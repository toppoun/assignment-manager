//! Phase 3E-5C-3: external edits between preview and apply, and between the
//! operations of one approved batch. The Writer lock cannot prevent these;
//! the recapture before each write must stop every unreviewed send.

use super::*;

const NEW_TITLE: &str = "新しい題";
const OTHER_TITLE: &str = "別の課題";
const OTHER_NEW_TITLE: &str = "別の新しい題";

/// Applies `change` to the synthetic Todoist state right after the last
/// scripted exchange has answered, i.e. before the client's next request.
pub(super) fn then_change(
    script: &mut Fixture<'_>,
    change: impl FnOnce(&mut Remote) + Send + 'static,
) {
    let remote = script.case.remote.clone();
    let answered = script.todoist.exchanges.pop().unwrap();
    script
        .todoist
        .exchanges
        .push(Box::new(move |request, stream| {
            answered(request, stream);
            change(&mut remote.lock().unwrap());
        }));
}

fn run_script<T>(script: Fixture<'_>, run: impl FnOnce(IntegratedApplyInput<'_>) -> T) -> T {
    let counts = (script.notion.len(), script.todoist.exchanges.len());
    script.run(counts, run)
}

/// Two tasks created and bound by an ordinary approved run, with open baselines.
pub(super) fn bound_pair() -> Scenario {
    let mut case = Scenario::new();
    case.limits.create = 2;
    let rows = [row(PAGE_A, TITLE, false), row(MANUAL, OTHER_TITLE, false)];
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
    run_script(script, |input| {
        let report = apply_integrated(input, &approve(&preview_integrated(input).unwrap()));
        assert_eq!(report.block, None);
    });
    confirmed_baseline(&case, PAGE_A, CompletionState::Incomplete);
    confirmed_baseline(&case, MANUAL, CompletionState::Incomplete);
    assert_eq!(case.remote.lock().unwrap().commands.len(), 2);
    case
}

#[derive(Clone, Copy, Debug)]
enum TodoistEdit {
    ManagedTitle,
    ManualLabel,
    Description,
    Moved,
    Deleted,
    Completed,
    MadeSubtask,
}

const TODOIST_EDITS: [TodoistEdit; 7] = [
    TodoistEdit::ManagedTitle,
    TodoistEdit::ManualLabel,
    TodoistEdit::Description,
    TodoistEdit::Moved,
    TodoistEdit::Deleted,
    TodoistEdit::Completed,
    TodoistEdit::MadeSubtask,
];

impl TodoistEdit {
    fn apply(self, task: &mut Value, parent: &str) {
        match self {
            Self::ManagedTitle => task["content"] = json!("手動で変えた題"),
            Self::ManualLabel => task["labels"].as_array_mut().unwrap().push(json!("手動")),
            Self::Description => task["description"] = json!("利用者が書き換えた説明"),
            Self::Moved => task["project_id"] = json!("OtherProject"),
            Self::Deleted => task["is_deleted"] = json!(true),
            Self::Completed => {
                task["checked"] = json!(true);
                task["completed_at"] = json!("2026-11-28T02:30:00Z");
            }
            Self::MadeSubtask => task["parent_id"] = json!(parent),
        }
    }

    /// An unowned label leaves the reviewed plan unchanged: the approved update
    /// still runs and must not send or drop that label.
    fn keeps_plan(self) -> bool {
        matches!(self, Self::ManualLabel)
    }

    /// A task that left the active list is read individually by the next capture.
    fn detail_read(self) -> bool {
        matches!(self, Self::Moved | Self::Deleted | Self::Completed)
    }
}

fn updates(preview: &IntegratedPreview) -> usize {
    preview
        .plan
        .entries
        .iter()
        .filter(|row| matches!(row.action, IntegratedAction::UpdateTodoist(_)))
        .count()
}

fn assert_manual_label_kept(case: &Scenario, task: &str, commands: usize) {
    let remote = case.remote.lock().unwrap();
    assert_eq!(remote.commands.len(), commands);
    let update = remote.commands.last().unwrap();
    assert_eq!(update["type"], "item_update");
    assert_eq!(update["args"]["id"], task);
    assert!(update["args"].get("labels").is_none(), "{update}");
    assert!(
        remote.tasks[task]["labels"]
            .as_array()
            .unwrap()
            .contains(&json!("手動"))
    );
}

fn evidence(case: &Scenario) -> (Vec<u8>, usize) {
    (
        fs::read(case.directory.path().join(DATABASE_NAME)).unwrap(),
        case.remote.lock().unwrap().commands.len(),
    )
}

#[test]
fn todoist_edits_between_preview_and_apply_stop_before_any_send() {
    for edit in TODOIST_EDITS {
        let case = bound_pair();
        let before = evidence(&case);
        let rows = [
            row(PAGE_A, NEW_TITLE, false),
            row(MANUAL, OTHER_TITLE, false),
        ];
        let mut script = Fixture::new(&case);
        script.capture(&rows, &[]);
        then_change(&mut script, move |remote| {
            edit.apply(remote.tasks.get_mut(TASK).unwrap(), "TaskB");
        });
        let details: &[&'static str] = if edit.detail_read() {
            &[TASK_PATH]
        } else {
            &[]
        };
        script.capture(&rows, details);
        if edit.keeps_plan() {
            script.capture(&rows, details);
            script.todoist.send(Effect::Success).readback(TASK_PATH);
            run_script(script, |input| {
                let preview = preview_integrated(input).unwrap();
                let report = apply_integrated(input, &approve(&preview));
                assert_eq!(report.block, None, "{edit:?}");
            });
            assert_manual_label_kept(&case, TASK, before.1 + 1);
            continue;
        }
        run_script(script, |input| {
            let preview = preview_integrated(input).unwrap();
            assert_eq!(updates(&preview), 1, "{edit:?}");
            let report = apply_integrated(input, &approve(&preview));
            assert_eq!(report.block, Some(IntegratedBlock::PlanChanged), "{edit:?}");
            assert!(report.repreview_required, "{edit:?}");
            assert!(
                report
                    .operations
                    .iter()
                    .all(|row| !matches!(row.status, IntegratedStatus::Confirmed)),
                "{edit:?}"
            );
        });
        assert_eq!(
            evidence(&case),
            before,
            "{edit:?}: no send, no local change"
        );
    }
}

#[test]
fn notion_edits_between_preview_and_apply_stop_before_any_send() {
    let edited = |title: &str, done: bool, due: Option<&str>| {
        [
            snapshot::sync_assignment(PAGE_A, title, done, due),
            row(MANUAL, OTHER_TITLE, false),
        ]
    };
    for (label, after) in [
        ("title", edited("さらに別の題", false, None)),
        ("deadline", edited(NEW_TITLE, false, Some("2026-12-24"))),
        ("completed", edited(NEW_TITLE, true, None)),
    ] {
        let case = bound_pair();
        let before = evidence(&case);
        let rows = edited(NEW_TITLE, false, None);
        let mut script = Fixture::new(&case);
        script.capture(&rows, &[]);
        let details: &[&'static str] = if label == "completed" {
            &[TASK_PATH]
        } else {
            &[]
        };
        script.capture(&after, details);
        run_script(script, |input| {
            let preview = preview_integrated(input).unwrap();
            let report = apply_integrated(input, &approve(&preview));
            assert_eq!(report.block, Some(IntegratedBlock::PlanChanged), "{label}");
        });
        assert_eq!(evidence(&case), before, "{label}");
    }
}

#[test]
fn todoist_edits_after_the_first_update_stop_the_second_and_add_nothing() {
    for edit in TODOIST_EDITS {
        let case = bound_pair();
        let original_b = case.read().binding(MANUAL).unwrap().unwrap();
        let rows = [
            row(PAGE_A, NEW_TITLE, false),
            row(MANUAL, OTHER_NEW_TITLE, false),
        ];
        let mut script = Fixture::new(&case);
        for _ in 0..3 {
            script.capture(&rows, &[]);
        }
        script.todoist.send(Effect::Success).readback(TASK_PATH);
        then_change(&mut script, move |remote| {
            edit.apply(remote.tasks.get_mut("TaskB").unwrap(), TASK);
        });
        if edit.keeps_plan() {
            script.capture(&rows, &[]);
            script
                .todoist
                .send(Effect::Success)
                .readback(SECOND_TASK_PATH);
            run_script(script, |input| {
                let report = apply_integrated(input, &approve(&preview_integrated(input).unwrap()));
                assert_eq!(report.block, None, "{edit:?}");
            });
            assert_manual_label_kept(&case, "TaskB", 4);
            continue;
        }
        let details: &[&'static str] = if edit.detail_read() {
            &[SECOND_TASK_PATH]
        } else {
            &[]
        };
        script.capture(&rows, details);
        // The repreview afterwards reflects the current external state.
        script.capture(&rows, details);
        run_script(script, |input| {
            let preview = preview_integrated(input).unwrap();
            assert_eq!(updates(&preview), 2, "{edit:?}");
            let report = apply_integrated(input, &approve(&preview));
            assert_eq!(report.block, Some(IntegratedBlock::PlanChanged), "{edit:?}");
            assert!(report.repreview_required, "{edit:?}");
            let status = |page: &str, expected: IntegratedStatus| {
                report
                    .operations
                    .iter()
                    .any(|row| row.page_id == page && row.status == expected)
            };
            assert!(status(PAGE_A, IntegratedStatus::Confirmed), "{edit:?}");
            assert!(status(MANUAL, IntegratedStatus::NotExecuted), "{edit:?}");

            let fresh = preview_integrated(input).unwrap();
            assert_ne!(fresh.hash, preview.hash, "{edit:?}");
            let approved = preview
                .plan
                .entries
                .iter()
                .find(|row| row.page_id == MANUAL)
                .unwrap();
            let current = fresh
                .plan
                .entries
                .iter()
                .find(|row| row.page_id == MANUAL)
                .unwrap();
            // An unmanaged description edit leaves the same update to review
            // again; every other edit changes what the row may do.
            if !matches!(edit, TodoistEdit::Description) {
                assert_ne!(current.action, approved.action, "{edit:?}");
            }
            assert!(
                !matches!(current.action, IntegratedAction::CreateTodoist(_)),
                "{edit:?}: never recreated"
            );
        });
        let remote = case.remote.lock().unwrap();
        // Two creates from the setup, then exactly the approved first update.
        assert_eq!(remote.commands.len(), 3, "{edit:?}");
        assert_eq!(remote.commands[2]["type"], "item_update", "{edit:?}");
        assert_eq!(remote.commands[2]["args"]["id"], TASK, "{edit:?}");
        drop(remote);
        let store = case.read();
        assert_eq!(store.summary().unwrap().pending(), 0, "{edit:?}");
        assert_eq!(
            store
                .binding(PAGE_A)
                .unwrap()
                .unwrap()
                .managed
                .content
                .as_deref(),
            Some(NEW_TITLE),
            "{edit:?}: the confirmed update is kept"
        );
        let after_b = store.binding(MANUAL).unwrap().unwrap();
        assert_eq!(after_b.task_id, original_b.task_id, "{edit:?}");
        assert_eq!(
            after_b.managed.content, original_b.managed.content,
            "{edit:?}"
        );
    }
}

#[test]
fn capacity_reached_between_preview_and_apply_or_mid_batch_stops_creation() {
    use crate::todoist_sync::plan::PROJECT_CAPACITY;
    let fill = |remote: &mut Remote, count: usize| {
        for index in 0..count {
            let id = format!("Filler{index:04}");
            remote
                .tasks
                .insert(id.clone(), todoist_mock::task(&id, Value::Null));
        }
    };
    for mid_batch in [false, true] {
        let mut case = Scenario::new();
        case.limits.create = 2;
        let rows = [row(PAGE_A, TITLE, false), row(MANUAL, OTHER_TITLE, false)];
        // Two creates fit exactly before the external additions.
        fill(&mut case.remote.lock().unwrap(), PROJECT_CAPACITY - 2 - 100);
        let mut script = Fixture::new(&case);
        script.capture(&rows, &[]);
        if mid_batch {
            script.capture(&rows, &[]).capture(&rows, &[]);
            script.todoist.send(Effect::Success).readback(TASK_PATH);
        }
        then_change(&mut script, |remote| {
            for index in 0..101 {
                let id = format!("Later{index:04}");
                remote
                    .tasks
                    .insert(id.clone(), todoist_mock::task(&id, Value::Null));
            }
        });
        script.todoist.observe();
        script.todoist.list(Some("next"));
        // The Notion side of that capture.
        script
            .notion
            .extend(snapshot::sync_snapshot(rows.to_vec(), None));
        script.notion.push(bot(BOT));
        if mid_batch {
            script.todoist.readback(TASK_PATH);
        }
        run_script(script, |input| {
            let preview = preview_integrated(input).unwrap();
            assert!(preview.within_limits());
            let report = apply_integrated(input, &approve(&preview));
            // The active count is part of the plan, so the hash or the
            // remaining-set check stops before the limit is even consulted.
            assert_eq!(
                report.block,
                Some(IntegratedBlock::PlanChanged),
                "{mid_batch}"
            );
            assert!(report.repreview_required);
        });
        let creates = case
            .remote
            .lock()
            .unwrap()
            .commands
            .iter()
            .filter(|command| command["type"] == "item_add")
            .count();
        assert_eq!(creates, usize::from(mid_batch), "{mid_batch}");
    }
}

/// The integrated path rechecks mapped priority and course edits as well.
#[test]
fn notion_priority_and_course_edits_between_preview_and_apply_stop_before_any_send() {
    for label in ["priority", "course"] {
        let mut case = bound_pair();
        case.settings.priority_by_option_id.insert("high".into(), 4);
        let before = evidence(&case);
        let rows = [
            row(PAGE_A, NEW_TITLE, false),
            row(MANUAL, OTHER_TITLE, false),
        ];
        let mut after = rows.clone();
        let (preview_course, apply_course) = match label {
            "priority" => {
                after[0]["properties"]["優先度"]["select"] = json!({"id":"high","name":"高"});
                (None, None)
            }
            _ => (Some("元の授業"), Some("改名後の授業")),
        };
        let mut script = Fixture::new(&case);
        for (rows, course) in [(&rows, preview_course), (&after, apply_course)] {
            script
                .notion
                .extend(snapshot::sync_snapshot(rows.to_vec(), course));
            script.notion.push(bot(BOT));
            script.todoist.observe();
        }
        run_script(script, |input| {
            let preview = preview_integrated(input).unwrap();
            assert!(updates(&preview) >= 1, "{label}");
            let report = apply_integrated(input, &approve(&preview));
            assert_eq!(report.block, Some(IntegratedBlock::PlanChanged), "{label}");
            assert!(report.repreview_required, "{label}");
        });
        assert_eq!(evidence(&case), before, "{label}");
    }
}
