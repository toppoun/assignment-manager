//! Phase 3E-5D follow-up: a course label that the user removes from a bound
//! task while Notion keeps the course. Ownership is first revoked locally; only
//! a later approved write whose readback matches acquires the label again.

use super::external_change_tests::then_change;
use super::*;
use crate::todoist_sync::{FieldHoldReason, LabelChange, UpdateFields, integrated::IntegratedHold};

const COURSE_A: &str = "授業A";
const COURSE_B: &str = "授業B";
const MANUAL_LABEL: &str = "手動";

fn labels(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).into()).collect()
}

/// A bound task with an open baseline whose course label the user then removed,
/// keeping an unrelated label of their own.
fn removed_course_label() -> Scenario {
    let case = Scenario::new();
    case.seed_binding(&format!("【{COURSE_A}】{TITLE}"), Some(COURSE_A), None);
    open_baseline(&case);
    set_remote_labels(&case, &[MANUAL_LABEL]);
    case
}

fn set_remote_labels(case: &Scenario, names: &[&str]) {
    case.remote.lock().unwrap().tasks.get_mut(TASK).unwrap()["labels"] = json!(names);
}

fn remote_labels(case: &Scenario) -> BTreeSet<String> {
    serde_json::from_value(case.remote.lock().unwrap().tasks[TASK]["labels"].clone()).unwrap()
}

fn owned(case: &Scenario) -> BTreeSet<String> {
    case.read()
        .binding(PAGE_A)
        .unwrap()
        .unwrap()
        .managed
        .labels
        .unwrap()
}

fn database(case: &Scenario) -> Vec<u8> {
    fs::read(case.directory.path().join(DATABASE_NAME)).unwrap()
}

fn commands(case: &Scenario) -> usize {
    case.remote.lock().unwrap().commands.len()
}

/// One run of the integrated path with a review policy, as the CLI runs it.
/// `captures` is the number of full re-reads the run is expected to make.
fn session<T>(
    case: &Scenario,
    course: Option<&'static str>,
    captures: usize,
    tail: impl FnOnce(&mut Fixture<'_>),
    run: impl FnOnce(IntegratedApplyInput<'_>) -> T,
) -> T {
    let rows = [row(PAGE_A, TITLE, false)];
    let mut script = Fixture::new(case);
    script.managed = true;
    script.course = course;
    for _ in 0..captures {
        script.capture(&rows, &[]);
    }
    tail(&mut script);
    let counts = (script.notion.len(), script.todoist.exchanges.len());
    script.run(counts, run)
}

fn preview(case: &Scenario, course: Option<&'static str>) -> IntegratedPreview {
    session(
        case,
        course,
        1,
        |_| {},
        |input| preview_integrated(input).unwrap(),
    )
}

fn update(preview: &IntegratedPreview) -> &UpdateFields {
    let [entry] = preview.plan.entries.as_slice() else {
        panic!("one assignment expected");
    };
    let IntegratedAction::UpdateTodoist(fields) = &entry.action else {
        panic!("{:?}", entry.action);
    };
    fields
}

fn label_change(before: &[&str], after: &[&str], managed: &[&str]) -> LabelChange {
    LabelChange {
        value: crate::todoist_sync::Change {
            before: labels(before),
            after: labels(after),
        },
        managed_after_confirmation: labels(managed),
    }
}

/// Apply the reviewed revocation: a local write only.
fn revoke(case: &Scenario, course: Option<&'static str>) -> IntegratedPreview {
    let reviewed = preview(case, course);
    assert_eq!(reviewed.phase, IntegratedPhase::LocalState);
    let report = session(
        case,
        course,
        1,
        |_| {},
        |input| apply_integrated(input, &approve(&reviewed)),
    );
    assert_eq!(report.block, None);
    assert!(report.repreview_required);
    assert_eq!(report.operations[0].status, IntegratedStatus::LabelsRevoked);
    assert!(!report.operations[0].remote_acknowledged);
    assert_eq!(owned(case), labels(&[]));
    assert_eq!(commands(case), 0);
    reviewed
}

#[test]
fn removed_course_label_preview_changes_nothing_without_the_reviewed_approval() {
    let case = removed_course_label();
    let before = database(&case);

    let reviewed = preview(&case, Some(COURSE_A));
    assert_eq!(reviewed.phase, IntegratedPhase::LocalState);
    let [revocation] = reviewed.label_revocations.as_slice() else {
        panic!("one revocation expected");
    };
    assert_eq!(revocation.before, labels(&[COURSE_A]));
    assert_eq!(revocation.retained, labels(&[]));
    assert_eq!(
        update(&reviewed),
        &UpdateFields {
            labels: Some(label_change(
                &[MANUAL_LABEL],
                &[MANUAL_LABEL, COURSE_A],
                &[COURSE_A]
            )),
            ..UpdateFields::default()
        }
    );
    assert_eq!(
        reviewed.required_scopes,
        BTreeSet::from([ApprovalScope::MetadataWrite])
    );

    let mut denied = approve(&reviewed);
    denied.scopes.clear();
    let report = session(
        &case,
        Some(COURSE_A),
        1,
        |_| {},
        |input| apply_integrated(input, &denied),
    );
    assert!(matches!(
        report.block,
        Some(IntegratedBlock::ApprovalMissing(_))
    ));

    let mut other = approve(&reviewed);
    other.hash =
        IntegratedPlanHash::parse(&format!("todoist-integrated-v7:{}", "0".repeat(64))).unwrap();
    let report = session(
        &case,
        Some(COURSE_A),
        1,
        |_| {},
        |input| apply_integrated(input, &other),
    );
    assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));

    assert_eq!(database(&case), before);
    assert_eq!(owned(&case), labels(&[COURSE_A]));
    assert_eq!(remote_labels(&case), labels(&[MANUAL_LABEL]));
    assert_eq!(commands(&case), 0);

    // Putting the label back before any revocation keeps the existing claim.
    set_remote_labels(&case, &[MANUAL_LABEL, COURSE_A]);
    let restored = preview(&case, Some(COURSE_A));
    assert_eq!(restored.phase, IntegratedPhase::Unchanged);
    assert!(restored.label_revocations.is_empty());
    assert_eq!(database(&case), before);
}

#[test]
fn revoked_course_label_is_added_again_by_a_separate_approval_and_then_owned() {
    let case = removed_course_label();
    let first = revoke(&case, Some(COURSE_A));
    assert_eq!(remote_labels(&case), labels(&[MANUAL_LABEL]));

    let revoked = database(&case);
    let second = preview(&case, Some(COURSE_A));
    assert_eq!(second.phase, IntegratedPhase::NewWrites);
    assert_ne!(second.hash, first.hash);
    assert!(second.label_revocations.is_empty());
    assert_eq!(
        update(&second).labels,
        Some(label_change(
            &[MANUAL_LABEL],
            &[MANUAL_LABEL, COURSE_A],
            &[COURSE_A]
        ))
    );

    // Neither the approval of the revocation plan nor a preview can add it.
    let report = session(
        &case,
        Some(COURSE_A),
        1,
        |_| {},
        |input| apply_integrated(input, &approve(&first)),
    );
    assert_eq!(report.block, Some(IntegratedBlock::PlanChanged));
    let mut denied = approve(&second);
    denied.scopes.clear();
    let report = session(
        &case,
        Some(COURSE_A),
        1,
        |_| {},
        |input| apply_integrated(input, &denied),
    );
    assert!(matches!(
        report.block,
        Some(IntegratedBlock::ApprovalMissing(_))
    ));
    assert_eq!(database(&case), revoked);
    assert_eq!(commands(&case), 0);

    let report = session(
        &case,
        Some(COURSE_A),
        2,
        |script| {
            script.todoist.send(Effect::Success).readback(TASK_PATH);
        },
        |input| apply_integrated(input, &approve(&second)),
    );
    assert_eq!(report.block, None);
    assert_eq!(report.operations[0].status, IntegratedStatus::Confirmed);
    assert_eq!(commands(&case), 1);
    {
        let remote = case.remote.lock().unwrap();
        let args = remote.commands[0]["args"].as_object().unwrap();
        assert_eq!(remote.commands[0]["type"], "item_update");
        assert!(!args.contains_key("content") && !args.contains_key("description"));
    }
    assert_eq!(remote_labels(&case), labels(&[MANUAL_LABEL, COURSE_A]));
    assert_eq!(owned(&case), labels(&[COURSE_A]));

    let confirmed = database(&case);
    let third = preview(&case, Some(COURSE_A));
    assert_eq!(third.phase, IntegratedPhase::Unchanged);
    assert!(third.label_revocations.is_empty() && third.required_scopes.is_empty());
    let report = session(
        &case,
        Some(COURSE_A),
        1,
        |_| {},
        |input| apply_integrated(input, &approve(&third)),
    );
    assert_eq!(report.operations[0].status, IntegratedStatus::Unchanged);
    assert_eq!(database(&case), confirmed);
    assert_eq!(commands(&case), 1);

    // Dropping the course in Notion removes only the label the app added.
    let without_course = preview(&case, None);
    assert_eq!(
        update(&without_course).labels,
        Some(label_change(
            &[MANUAL_LABEL, COURSE_A],
            &[MANUAL_LABEL],
            &[]
        ))
    );
}

#[test]
fn label_ownership_is_not_recorded_until_the_readback_matches() {
    for response_lost in [true, false] {
        let case = removed_course_label();
        revoke(&case, Some(COURSE_A));
        let reviewed = preview(&case, Some(COURSE_A));
        let report = session(
            &case,
            Some(COURSE_A),
            2,
            |script| {
                if response_lost {
                    script.todoist.send(Effect::DropAfterApply);
                } else {
                    // Acknowledged, but the user removes the label again
                    // before the readback.
                    script.todoist.send(Effect::Success);
                    then_change(script, |remote| {
                        remote.tasks.get_mut(TASK).unwrap()["labels"] = json!([MANUAL_LABEL]);
                    });
                    script.todoist.readback(TASK_PATH);
                }
            },
            |input| apply_integrated(input, &approve(&reviewed)),
        );
        assert_ne!(
            report.operations[0].status,
            IntegratedStatus::Confirmed,
            "response_lost={response_lost}"
        );
        assert_eq!(report.operations[0].remote_acknowledged, !response_lost);
        assert_eq!(owned(&case), labels(&[]));
        assert_eq!(case.read().pending_intents().unwrap().len(), 1);
        assert_eq!(commands(&case), 1);
    }
}

#[test]
fn manually_restored_label_after_revocation_is_not_claimed_again() {
    for name in [COURSE_A, "授業a"] {
        let case = removed_course_label();
        revoke(&case, Some(COURSE_A));
        set_remote_labels(&case, &[MANUAL_LABEL, name]);
        let before = database(&case);

        let held = preview(&case, Some(COURSE_A));
        assert_eq!(held.phase, IntegratedPhase::Unchanged, "{name}");
        let entry = &held.plan.entries[0];
        assert_eq!(
            entry.action,
            IntegratedAction::Held(IntegratedHold::MetadataFields)
        );
        assert_eq!(entry.held_fields.len(), 1);
        assert_eq!(
            entry.held_fields[0].reason,
            FieldHoldReason::AmbiguousLabelOwnership
        );
        assert!(held.label_revocations.is_empty() && held.required_scopes.is_empty());
        let report = session(
            &case,
            Some(COURSE_A),
            1,
            |_| {},
            |input| apply_integrated(input, &approve(&held)),
        );
        assert_eq!(report.operations[0].status, IntegratedStatus::Held);
        assert_eq!(database(&case), before);
        assert_eq!(owned(&case), labels(&[]));
        assert_eq!(remote_labels(&case), labels(&[MANUAL_LABEL, name]));
        assert_eq!(commands(&case), 0);

        // Without the course, the unowned label is simply the user's.
        assert_eq!(update(&preview(&case, None)).labels, None);
    }
}

#[test]
fn course_changed_after_revocation_adds_only_the_new_course_label() {
    let case = removed_course_label();
    revoke(&case, Some(COURSE_B));
    let next = preview(&case, Some(COURSE_B));
    assert_eq!(next.phase, IntegratedPhase::NewWrites);
    assert_eq!(
        update(&next).labels,
        Some(label_change(
            &[MANUAL_LABEL],
            &[MANUAL_LABEL, COURSE_B],
            &[COURSE_B]
        ))
    );
    assert_eq!(commands(&case), 0);
}
