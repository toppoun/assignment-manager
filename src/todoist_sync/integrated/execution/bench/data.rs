//! Deterministic synthetic assignments, tasks and StateStore contents.

use serde::{Deserialize, Serialize};

use crate::todoist_sync::{UpdateFields, state::StateWriter};

use super::server::{Behaviour, Fault, World};
use super::*;

/// One benchmark condition. Every count is a number of synthetic items.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Spec {
    pub(super) name: String,
    pub(super) seed: u64,
    pub(super) courses: usize,
    /// Owned active tasks that already agree with Notion.
    pub(super) unchanged: usize,
    /// Manual active tasks without a binding.
    pub(super) unmanaged_tasks: usize,
    /// Completed Notion pages that were never linked.
    pub(super) unlinked_completed: usize,
    pub(super) completed: usize,
    /// Bindings whose task no longer exists (404).
    pub(super) missing: usize,
    /// Bindings whose task is now in another project.
    pub(super) moved: usize,
    pub(super) create: usize,
    pub(super) update: usize,
    pub(super) complete_todoist: usize,
    pub(super) complete_notion: usize,
    /// Completed ancestors, outside the active list, of each Notion completion.
    pub(super) ancestors: usize,
    /// Bindings without a completion baseline (`local_state`).
    pub(super) baseline_pending: usize,
    /// Owned course labels removed in Todoist (`local_state`, then re-added).
    pub(super) label_revocations: usize,
    /// Extra confirmed update intents saved for each completed binding.
    pub(super) intent_history: usize,
    /// Unresolved (unknown) metadata update intents.
    pub(super) unresolved: usize,
    /// Notion completions of recurring tasks: candidates that are always held,
    /// so dormancy stays disabled.
    pub(super) permanent_candidates: usize,
    pub(super) notion_page_size: usize,
    pub(super) todoist_page_size: usize,
    pub(super) latency_ms: u64,
    pub(super) client_timeout_ms: u64,
    pub(super) faults: Vec<Fault>,
    /// Unset limits admit every candidate of this spec.
    pub(super) limit_create: Option<usize>,
    pub(super) limit_update: Option<usize>,
    /// Unset completion limits admit every completion candidate.
    pub(super) limit_complete_todoist: Option<usize>,
    pub(super) limit_complete_notion: Option<usize>,
    pub(super) to_todoist: bool,
    pub(super) to_notion: bool,
    /// Processing budgets of new writes (5E-5C). Unset by default.
    pub(super) budget: crate::todoist_sync::integrated::ProcessingBudget,
    /// Largest number of dry-run (and apply) rounds in one sample.
    pub(super) max_cycles: usize,
    /// Also apply when the first dry-run already has nothing to do.
    pub(super) apply_unchanged: bool,
    /// Also time the local part of `status` before the first dry-run.
    pub(super) measure_status: bool,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            name: "unnamed".into(),
            seed: 1,
            courses: 0,
            unchanged: 0,
            unmanaged_tasks: 0,
            unlinked_completed: 0,
            completed: 0,
            missing: 0,
            moved: 0,
            create: 0,
            update: 0,
            complete_todoist: 0,
            complete_notion: 0,
            ancestors: 0,
            baseline_pending: 0,
            label_revocations: 0,
            intent_history: 0,
            unresolved: 0,
            permanent_candidates: 0,
            notion_page_size: 100,
            todoist_page_size: 200,
            latency_ms: 0,
            client_timeout_ms: 10_000,
            faults: Vec::new(),
            limit_create: None,
            limit_update: None,
            limit_complete_todoist: None,
            limit_complete_notion: None,
            to_todoist: true,
            to_notion: true,
            budget: Default::default(),
            max_cycles: 3,
            apply_unchanged: false,
            measure_status: false,
        }
    }
}

impl Spec {
    pub(super) fn limits(&self) -> ChangeLimits {
        ChangeLimits {
            create: self.limit_create.unwrap_or(self.create),
            update: self
                .limit_update
                .unwrap_or(self.update + self.label_revocations + self.unresolved),
        }
    }

    pub(super) fn completion_limits(&self) -> CompletionLimits {
        CompletionLimits {
            to_todoist: self.limit_complete_todoist.unwrap_or(self.complete_todoist),
            to_notion: self.limit_complete_notion.unwrap_or(self.complete_notion),
        }
    }

    pub(super) fn behaviour(&self) -> Behaviour {
        Behaviour {
            notion_page_size: self.notion_page_size,
            todoist_page_size: self.todoist_page_size,
            latency_ms: self.latency_ms,
            faults: self.faults.clone(),
            idle_timeout: None,
        }
    }
}

/// A seeded StateStore directory and the matching remote state.
pub(super) struct Dataset {
    pub(super) directory: tempfile::TempDir,
    pub(super) world: World,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Unchanged,
    Completed,
    Missing,
    Moved,
    Create,
    Update,
    CompleteTodoist,
    CompleteNotion,
    BaselinePending,
    LabelRevoked,
    Unresolved,
    PermanentCandidate,
}

pub(super) fn target() -> SyncTarget {
    SyncTarget {
        notion_data_source_id: notion_mock::target().assignments_data_source_id,
        todoist_account_id: ACCOUNT.into(),
        todoist_project_id: PROJECT.into(),
    }
}

pub(super) fn synthetic_id(space: usize, number: usize) -> String {
    format!("00000000-0000-4000-8000-{:012}", space * 1_000_000 + number)
}

/// A small deterministic generator, so that a seed fixes every title. Times
/// relative to now and UUIDs generated by the product still differ per run.
fn next(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *state >> 32
}

pub(super) fn build(spec: &Spec) -> Dataset {
    assert!(
        spec.label_revocations == 0 || spec.courses > 0,
        "label revocation requires a course"
    );
    let directory = tempfile::tempdir().unwrap();
    let target = target();
    StateStore::initialize(directory.path(), &target).unwrap();
    let writer = StateStore::open_writer(directory.path(), &target).unwrap();
    let mut world = World::default();
    let mut random = spec.seed;

    let courses: Vec<(String, String)> = (0..spec.courses)
        .map(|number| (synthetic_id(2, number + 1), format!("授業{number:03}")))
        .collect();
    for (id, name) in &courses {
        world
            .courses
            .insert(id.clone(), snapshot::sync_course(id, name));
    }

    let groups = [
        (Kind::Unchanged, spec.unchanged),
        (Kind::Completed, spec.completed),
        (Kind::Missing, spec.missing),
        (Kind::Moved, spec.moved),
        (Kind::Create, spec.create),
        (Kind::Update, spec.update),
        (Kind::CompleteTodoist, spec.complete_todoist),
        (Kind::CompleteNotion, spec.complete_notion),
        (Kind::BaselinePending, spec.baseline_pending),
        (Kind::LabelRevoked, spec.label_revocations),
        (Kind::Unresolved, spec.unresolved),
        (Kind::PermanentCandidate, spec.permanent_candidates),
    ];
    let mut number = 0;
    for (kind, count) in groups {
        for _ in 0..count {
            number += 1;
            let page = synthetic_id(1, number);
            let task_id = format!("Bench{number:06}");
            let course = (!courses.is_empty()).then(|| &courses[number % courses.len()]);
            let plain = format!("合成課題{number:05}-{:08x}", next(&mut random));
            // The managed title carries the single course prefix.
            let title = course.map_or(plain.clone(), |(_, name)| format!("【{name}】{plain}"));
            let notion_done = matches!(
                kind,
                Kind::Completed
                    | Kind::Missing
                    | Kind::Moved
                    | Kind::CompleteTodoist
                    | Kind::PermanentCandidate
            );
            let notion_title = match kind {
                Kind::Update | Kind::Unresolved => format!("{title}改"),
                _ => title.clone(),
            };
            let mut row = snapshot::sync_assignment(&page, &notion_title, notion_done, None);
            if let Some((course_id, _)) = course {
                row["properties"]["授業"]["relation"] = json!([{"id":course_id}]);
                row["properties"]["授業"]["has_more"] = json!(false);
            }
            world.pages.insert(page.clone(), row);
            if kind == Kind::Create {
                continue;
            }

            let history = if kind == Kind::Completed {
                spec.intent_history
            } else {
                0
            };
            let labels: BTreeSet<String> = course.iter().map(|(_, name)| name.clone()).collect();
            let first_title = if history == 0 {
                title.clone()
            } else {
                format!("{title}-0")
            };
            let mut task = todoist_mock::task(&task_id, Value::Null);
            task["content"] = json!(first_title);
            task["description"] = json!(link(&page));
            task["labels"] = json!(labels);
            task["priority"] = json!(1);
            bind(&writer, number, &page, &first_title, &labels, &task);
            for step in 0..history {
                let after = if step + 1 == history {
                    title.clone()
                } else {
                    format!("{title}-{}", step + 1)
                };
                let uuid = synthetic_id(5, number * 1_000 + step);
                let before = task["content"].as_str().unwrap().to_owned();
                task["content"] = json!(after);
                prepare_update(&writer, &uuid, &page, &task_id, before, after, time());
                writer.mark_possible_send(&uuid, time()).unwrap();
                writer
                    .record_remote_success(
                        &CommandResult {
                            uuid: uuid.clone(),
                            outcome: CommandOutcome::Updated,
                        },
                        time(),
                    )
                    .unwrap();
                writer
                    .confirm_readback(
                        &uuid,
                        &serde_json::from_value(task.clone()).unwrap(),
                        time(),
                    )
                    .unwrap();
            }

            match kind {
                Kind::BaselinePending => {}
                Kind::Completed | Kind::Missing | Kind::Moved => {
                    task["checked"] = json!(true);
                    task["completed_at"] = json!("2026-11-28T02:00:00Z");
                    agree(&writer, &target, &page, &task, CompletionState::Complete);
                }
                _ => agree(&writer, &target, &page, &task, CompletionState::Incomplete),
            }
            match kind {
                Kind::Unresolved => {
                    let uuid = synthetic_id(6, number);
                    let at = Utc::now() - TimeDelta::hours(1);
                    prepare_update(
                        &writer,
                        &uuid,
                        &page,
                        &task_id,
                        title.clone(),
                        notion_title,
                        at,
                    );
                    writer.mark_possible_send(&uuid, at).unwrap();
                    writer.mark_unknown(&uuid).unwrap();
                }
                Kind::LabelRevoked => task["labels"] = json!([]),
                Kind::PermanentCandidate => {
                    task["due"] = json!({"date":"2026-12-01","is_recurring":true});
                }
                Kind::Moved => task["project_id"] = json!("OtherProject"),
                Kind::CompleteNotion => {
                    task["checked"] = json!(true);
                    task["completed_at"] = json!(Utc::now() - TimeDelta::minutes(1));
                    let mut child = task_id.clone();
                    for depth in 0..spec.ancestors {
                        let parent = format!("{task_id}Parent{depth}");
                        if depth == 0 {
                            task["parent_id"] = json!(parent);
                        } else {
                            world.tasks.get_mut(&child).unwrap()["parent_id"] = json!(parent);
                        }
                        let mut ancestor = todoist_mock::task(&parent, Value::Null);
                        ancestor["checked"] = json!(true);
                        ancestor["completed_at"] = json!("2026-11-28T02:00:00Z");
                        world.tasks.insert(parent.clone(), ancestor);
                        child = parent;
                    }
                }
                _ => {}
            }
            if kind != Kind::Missing {
                world.tasks.insert(task_id, task);
            }
        }
    }
    for _ in 0..spec.unlinked_completed {
        number += 1;
        let page = synthetic_id(1, number);
        let row = snapshot::sync_assignment(&page, &format!("対象外{number:05}"), true, None);
        world.pages.insert(page, row);
    }
    for index in 0..spec.unmanaged_tasks {
        let id = format!("Manual{index:06}");
        world
            .tasks
            .insert(id.clone(), todoist_mock::task(&id, Value::Null));
    }
    drop(writer);
    Dataset { directory, world }
}

fn bind(
    writer: &StateWriter,
    number: usize,
    page: &str,
    title: &str,
    labels: &BTreeSet<String>,
    task: &Value,
) {
    let uuid = synthetic_id(3, number);
    let mut create = fields(page, title);
    create.priority = Some(1);
    create.labels = labels.clone();
    writer
        .prepare(
            page,
            &uuid,
            IntentOperation::Create {
                temp_id: synthetic_id(4, number),
                fields: create,
            },
            time(),
        )
        .unwrap();
    writer.mark_possible_send(&uuid, time()).unwrap();
    writer
        .record_remote_success(
            &CommandResult {
                uuid: uuid.clone(),
                outcome: CommandOutcome::Created {
                    task_id: task["id"].as_str().unwrap().into(),
                },
            },
            time(),
        )
        .unwrap();
    writer
        .confirm_readback(
            &uuid,
            &serde_json::from_value(task.clone()).unwrap(),
            time(),
        )
        .unwrap();
}

fn prepare_update(
    writer: &StateWriter,
    uuid: &str,
    page: &str,
    task_id: &str,
    before: String,
    after: String,
    at: DateTime<Utc>,
) {
    writer
        .prepare(
            page,
            uuid,
            IntentOperation::Update {
                task_id: task_id.into(),
                changes: Box::new(UpdateFields {
                    content: Some(Change { before, after }),
                    due: None,
                    priority: None,
                    description: None,
                    labels: None,
                }),
            },
            at,
        )
        .unwrap();
}

fn agree(
    writer: &StateWriter,
    target: &SyncTarget,
    page: &str,
    task: &Value,
    state: CompletionState,
) {
    let task: Task = serde_json::from_value(task.clone()).unwrap();
    let detail = TaskDetail {
        account_id: ACCOUNT.into(),
        project_id: PROJECT.into(),
        task_id: task.id.clone(),
        task: Some(task.clone()),
    };
    let complete = state == CompletionState::Complete;
    writer
        .agree_completion(CompletionReadback {
            target,
            notion: NotionObservation {
                page_id: page,
                current: NotionCurrent::Status {
                    state,
                    option_id: if complete { "done" } else { "todo" },
                },
            },
            notion_observed_at: time(),
            todoist_task_id: &task.id,
            todoist_detail: Ok(&detail),
            todoist_detail_observed_at: time(),
            todoist_active_entry: Read::Complete((!complete).then_some(&task)),
            todoist_active_observed_at: time(),
            children: Children::Absent,
            section_verified: true,
        })
        .unwrap();
}
