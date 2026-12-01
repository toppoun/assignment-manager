//! The capture-wide and per-binding dormancy conditions, and the coverage of
//! `may_complete` through the real planner.

use std::collections::{BTreeMap, BTreeSet};

use super::*;

type Eligible = BTreeSet<String>;

fn preliminary(fixture: &Fixture, local: &IntegratedState) -> IntegratedPlan {
    fixture.plan(local, &[])
}

#[derive(Clone, Copy)]
struct Options {
    mode: ObservationMode,
    pinned: bool,
    directions: (bool, bool),
    moved: bool,
}

const NORMAL: Options = Options {
    mode: ObservationMode::Normal,
    pinned: false,
    directions: (true, true),
    moved: false,
};

fn evaluate(
    fixture: &Fixture,
    local: &IntegratedState,
    plan: &IntegratedPlan,
    options: Options,
) -> (Dormancy, Eligible) {
    let baseline_tasks: BTreeMap<_, _> = local
        .baselines
        .iter()
        .map(|row| {
            let record = row.as_plan_record();
            (record.page_id, record.task_id)
        })
        .collect();
    evaluate_dormancy(DormancyInput {
        mode: options.mode,
        pinned: options.pinned,
        preliminary: plan,
        state: &local.state,
        baseline_tasks,
        active: &fixture.scenario.tasks,
        moved: options.moved.then_some("TaskA").into_iter().collect(),
        to_todoist: options.directions.0,
        to_notion: options.directions.1,
    })
}

/// A binding completed on both sides: absent from the active list.
fn completed_binding() -> (Fixture, IntegratedState) {
    let mut fixture = Fixture::bound(DONE);
    let local = fixture.local(Some(Complete), |_| {});
    fixture.scenario.tasks.clear();
    (fixture, local)
}

fn decide(fixture: &Fixture, local: &IntegratedState, options: Options) -> (Dormancy, Eligible) {
    let plan = preliminary(fixture, local);
    evaluate(fixture, local, &plan, options)
}

fn only(task: &str) -> Eligible {
    BTreeSet::from([task.to_owned()])
}

#[test]
fn a_dormant_binding_is_unobserved_and_authorizes_nothing() {
    let (fixture, local) = completed_binding();
    let (dormancy, eligible) = decide(&fixture, &local, NORMAL);
    assert!(dormancy.enabled && dormancy.blockers.is_empty());
    assert_eq!(eligible, only("TaskA"));

    let plan = plan_observed(fixture.input(&local, &[]), &eligible).unwrap();
    let entry = &plan.entries[0];
    assert_eq!(entry.action, Dormant);
    assert_eq!(entry.action.approval_scope(), None);
    assert!(entry.held_fields.is_empty() && entry.history.is_empty());
    assert_eq!(entry.observed_managed_labels, None);
    let todoist = entry.todoist.as_ref().unwrap();
    assert_eq!(todoist.current, Observation::Dormant);
    assert_eq!(todoist.completed_at, None);
    assert_eq!(todoist.children, Children::Unknown);
    assert!(!todoist.detail_supplied && !todoist.section_verified);
    assert!(todoist.detail_reasons.is_empty());
    // The saved agreement is only shown, never renewed.
    assert_eq!(entry.baseline.as_ref().unwrap().state, Complete);
    assert!(plan.exceeded_metadata_limits.is_empty());
    assert!(plan.exceeded_completion_limits.is_empty());

    // Without being named dormant, the same binding still needs its read.
    let observed = preliminary(&fixture, &local);
    let todoist = observed.entries[0].todoist.as_ref().unwrap();
    assert!(!todoist.detail_reasons.is_empty());
    assert_ne!(observed.entries[0].action, Dormant);
}

#[test]
fn every_binding_condition_returns_the_binding_to_observation() {
    // C1: no baseline, or an incomplete one.
    for baseline in [None, Some(Incomplete)] {
        let mut fixture = Fixture::bound(DONE);
        let local = fixture.local(baseline, |_| {});
        fixture.scenario.tasks.clear();
        assert_eq!(decide(&fixture, &local, NORMAL).1, Eligible::new());
    }
    // C2: reopened, unclassified, a different completed option, or no page.
    for option in [OPEN, "unknown", SECOND_DONE] {
        let (mut fixture, local) = completed_binding();
        fixture.scenario.notion.assignments[0] = notion_page(1, "改題", option);
        assert_eq!(
            decide(&fixture, &local, NORMAL).1,
            Eligible::new(),
            "{option}"
        );
    }
    let (mut fixture, local) = completed_binding();
    fixture.scenario.notion.assignments.clear();
    assert_eq!(decide(&fixture, &local, NORMAL).1, Eligible::new());
    // C3: listed again.
    let (mut fixture, local) = completed_binding();
    fixture.scenario.tasks.push(task("TaskA", 1, "改題"));
    assert_eq!(decide(&fixture, &local, NORMAL).1, Eligible::new());
    // C4: an active task names it as parent.
    let (mut fixture, local) = completed_binding();
    let mut child = task("Child", 2, "子");
    child.parent_id = Some("TaskA".into());
    fixture.scenario.tasks.push(child);
    assert_eq!(decide(&fixture, &local, NORMAL).1, Eligible::new());
    // C5: a confirmed move.
    let (fixture, local) = completed_binding();
    let moved = Options {
        moved: true,
        ..NORMAL
    };
    assert_eq!(decide(&fixture, &local, moved).1, Eligible::new());
}

#[test]
fn a_mode_an_intent_or_a_pin_disables_the_whole_capture() {
    let (fixture, mut local) = completed_binding();
    let plan = preliminary(&fixture, &local);
    for (options, blocker) in [
        (
            Options {
                mode: ObservationMode::Full,
                ..NORMAL
            },
            DormancyBlocker::FullObservation,
        ),
        (
            Options {
                pinned: true,
                ..NORMAL
            },
            DormancyBlocker::PinnedByRun,
        ),
    ] {
        let (dormancy, eligible) = evaluate(&fixture, &local, &plan, options);
        assert!(!dormancy.enabled);
        assert_eq!(dormancy.blockers, BTreeSet::from([blocker]));
        // Eligibility is still reported for the full observation's count.
        assert_eq!(eligible, only("TaskA"));
    }
    // An intent of an unrelated page disables dormancy as well.
    local.state.pending_page_ids.insert(id(9));
    let (dormancy, _) = evaluate(&fixture, &local, &plan, NORMAL);
    assert!(!dormancy.enabled);
    assert_eq!(
        dormancy.blockers,
        BTreeSet::from([DormancyBlocker::UnresolvedIntent])
    );
}

#[test]
fn only_a_candidate_of_an_enabled_direction_disables_dormancy() {
    let mut fixture = Fixture::bound(DONE);
    let local = fixture.local(Some(Incomplete), |_| {});
    // Completed in Notion, still open in Todoist.
    for (directions, enabled) in [
        ((true, true), false),
        ((true, false), false),
        ((false, true), true),
        ((false, false), true),
    ] {
        let options = Options {
            directions,
            ..NORMAL
        };
        let (dormancy, _) = decide(&fixture, &local, options);
        assert_eq!(dormancy.enabled, enabled, "{directions:?}");
        assert_eq!(dormancy.candidate_pages.len(), usize::from(!enabled));
    }
    // Gone from the list while open in Notion: possibly completed in Todoist.
    fixture.scenario.notion.assignments[0] = notion_page(1, "改題", OPEN);
    fixture.scenario.tasks.clear();
    for (directions, enabled) in [((true, true), false), ((true, false), true)] {
        let options = Options {
            directions,
            ..NORMAL
        };
        assert_eq!(decide(&fixture, &local, options).0.enabled, enabled);
    }
}

#[derive(Debug, Clone, Copy)]
enum Row {
    Absent,
    Open,
    Checked,
    Deleted,
    CompletedAt,
}

#[derive(Debug, Clone, Copy)]
enum Answer {
    NotFound,
    Unexpected,
    Failed,
    Moved,
    Open,
    Completed,
    Recurring,
    Deleted,
}

/// Mirrors a capture: a detail is supplied only where the plan made without it
/// asks for one. No completion may appear that `may_complete` ruled out first.
#[test]
fn the_planner_never_finds_a_completion_the_preliminary_judgement_missed() {
    use Answer::*;
    let mut completions = BTreeMap::<&str, usize>::new();
    let mut without_get = 0;
    for baseline in [None, Some(Incomplete), Some(Complete)] {
        for option in [OPEN, DONE, SECOND_DONE, "unknown"] {
            for row in [
                Row::Absent,
                Row::Open,
                Row::Checked,
                Row::Deleted,
                Row::CompletedAt,
            ] {
                let mut fixture = Fixture::bound(option);
                let local = fixture.local(baseline, |_| {});
                let original = fixture.scenario.tasks[0].clone();
                match row {
                    Row::Absent => fixture.scenario.tasks.clear(),
                    Row::Open => {}
                    Row::Checked => fixture.scenario.tasks[0].checked = true,
                    Row::Deleted => fixture.scenario.tasks[0].is_deleted = true,
                    Row::CompletedAt => fixture.scenario.tasks[0].completed_at = Some(at(3)),
                }
                let before = preliminary(&fixture, &local);
                let (dormancy, _) = evaluate(&fixture, &local, &before, NORMAL);
                let asked = !before.entries[0]
                    .todoist
                    .as_ref()
                    .unwrap()
                    .detail_reasons
                    .is_empty();
                let answers: &[Option<Answer>] = if asked {
                    &[
                        Some(NotFound),
                        Some(Unexpected),
                        Some(Failed),
                        Some(Moved),
                        Some(Open),
                        Some(Completed),
                        Some(Recurring),
                        Some(Deleted),
                    ]
                } else {
                    without_get += 1;
                    &[None]
                };
                for &answer in answers {
                    let response = answer.and_then(|answer| {
                        let task = match answer {
                            NotFound | Unexpected | Failed => return None,
                            Moved => None,
                            Open => Some(original.clone()),
                            Completed => Some(completed(&original)),
                            Recurring => {
                                let mut task = completed(&original);
                                task.due = Some(
                                    serde_json::from_value(serde_json::json!({
                                        "date":"2026-12-01","is_recurring":true
                                    }))
                                    .unwrap(),
                                );
                                Some(task)
                            }
                            Deleted => Some(Task {
                                is_deleted: true,
                                ..original.clone()
                            }),
                        };
                        Some(detail("TaskA", task))
                    });
                    // Both a leaf and a verified completed source can send.
                    for children in [Children::VerifiedCompleteHierarchy, Children::Absent] {
                        let reads: Vec<_> = answer
                            .into_iter()
                            .map(|answer| TodoistDetailObservation {
                                task_id: "TaskA",
                                detail: match answer {
                                    NotFound => Err(TodoistError::NotFound),
                                    Unexpected => Err(TodoistError::UnexpectedResource),
                                    Failed => Err(TodoistError::Transport),
                                    _ => Ok(response.as_ref().unwrap()),
                                },
                                children,
                                section_verified: true,
                            })
                            .collect();
                        let plan = fixture.plan(&local, &reads);
                        let direction = match plan.entries[0].action {
                            CompleteTodoist(_) => "todoist",
                            CompleteNotion { .. } => "notion",
                            _ => continue,
                        };
                        *completions.entry(direction).or_default() += 1;
                        assert!(
                            !dormancy.enabled && dormancy.candidate_pages.len() == 1,
                            "{baseline:?} {option} {row:?} {answer:?} {direction}"
                        );
                        // The direction of the completion alone covers it.
                        let alone = Options {
                            directions: (direction == "todoist", direction == "notion"),
                            ..NORMAL
                        };
                        assert!(!evaluate(&fixture, &local, &before, alone).0.enabled);
                    }
                }
            }
        }
    }
    assert!(completions["todoist"] > 0 && completions["notion"] > 0);
    // The one shape without a GET: open on both sides over an open baseline.
    assert!(without_get > 0);
}
