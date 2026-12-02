use std::{fs, path::PathBuf, time::SystemTime};

use aws_lc_rs::digest::{SHA256, digest};
use serde::Serialize;

use crate::{
    notion::NotionCompletionTarget,
    todoist::{TaskDetail, TodoistError},
    todoist_sync::{
        SyncTarget, TodoistSnapshot,
        apply::{ChangeKind, Observation as MetadataObservation, RecoveryDecision, RecoveryHold},
        completion::{
            API_VALIDATION_POLICY, Children, NotionCurrent, NotionObservation, Read,
            exceeded_completion_limits,
            hierarchy::{ActiveHierarchy, read_section},
        },
        integrated::{
            Agreement, Dormancy, DormancyInput, IntegratedLimits, IntegratedPlanInput,
            ObservationMode, TodoistDetailObservation, defer, evaluate_dormancy, plan_observed,
        },
        plan::exceeded_limits,
        recovery,
        state::{
            CompletionReadback, DATABASE_NAME, IntegratedState, IntentOperation, IntentRecord,
        },
    },
};

use super::*;

const HASH_VERSION: &str = "todoist-integrated-v7";
/// Only recognized so that they can be refused by name; never accepted.
const SUPERSEDED_HASH_VERSIONS: [&str; 2] = ["todoist-integrated-v5", "todoist-integrated-v6"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegratedPlanHash(String);

impl IntegratedPlanHash {
    pub fn parse(value: &str) -> Option<Self> {
        Self::has_shape(value, HASH_VERSION).then(|| Self(value.into()))
    }

    /// A hash of a previous plan version, which cannot be approved anymore.
    pub fn is_superseded(value: &str) -> bool {
        SUPERSEDED_HASH_VERSIONS
            .iter()
            .any(|version| Self::has_shape(value, version))
    }

    fn has_shape(value: &str, expected: &str) -> bool {
        value.split_once(':').is_some_and(|(version, hex)| {
            version == expected
                && hex.len() == 64
                && hex
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn from_payload(payload: &impl Serialize) -> Result<Self, IntegratedBlock> {
        let mut bytes = HASH_VERSION.as_bytes().to_vec();
        bytes.push(0);
        serde_json::to_writer(&mut bytes, payload).map_err(|_| IntegratedBlock::Encoding)?;
        let check: String = digest(&SHA256, &bytes)
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Self(format!("{HASH_VERSION}:{check}")))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RecoveryDisposition {
    Metadata(RecoveryDecision),
    Todoist(TodoistRecoveryAction),
    Notion(NotionRecoveryAction),
    CompletionReadFailed(CompletionApplyError),
    NotionWriterMissing,
    DirectionDisabled,
}

impl RecoveryDisposition {
    pub(super) fn priority(self, state: IntentState) -> Option<RecoveryPriority> {
        use RecoveryPriority::{FirstSend, Readback, Replay};
        match self {
            Self::Metadata(RecoveryDecision::Readback)
            | Self::Todoist(TodoistRecoveryAction::Readback)
            | Self::Notion(NotionRecoveryAction::Readback) => Some(Readback),
            Self::Todoist(TodoistRecoveryAction::FirstSend)
            | Self::Notion(NotionRecoveryAction::FirstSend) => Some(FirstSend),
            Self::Metadata(RecoveryDecision::Send(_)) if state == IntentState::Prepared => {
                Some(FirstSend)
            }
            Self::Metadata(RecoveryDecision::Send(_))
            | Self::Todoist(TodoistRecoveryAction::Replay) => Some(Replay),
            _ => None,
        }
    }

    pub(super) fn sends(self) -> bool {
        matches!(
            self,
            Self::Metadata(RecoveryDecision::Send(_))
                | Self::Todoist(TodoistRecoveryAction::FirstSend | TodoistRecoveryAction::Replay)
                | Self::Notion(NotionRecoveryAction::FirstSend)
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum RecoveryPriority {
    Readback,
    FirstSend,
    Replay,
}

/// More owned-label revocations than the `update` safety limit admits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ExceededRevocationLimit {
    pub planned: usize,
    pub limit: usize,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Revocation {
    pub page_id: String,
    pub task_id: String,
    pub before: BTreeSet<String>,
    pub retained: BTreeSet<String>,
}

/// A task whose individual read contradicted the complete active list, and how.
/// Diagnostic only: it is not part of the plan, the plan hash or any approval.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct DetailConflict {
    pub task_id: String,
    pub kind: crate::todoist_sync::completion::DetailConflictKind,
}

#[derive(PartialEq, Eq, Serialize)]
pub(super) struct Identity {
    database: (PathBuf, SystemTime),
    #[serde(skip_serializing_if = "Option::is_none")]
    restore_cancellation: Option<String>,
    policy: String,
    notion_reader: String,
    pub(super) notion_parent: String,
    notion_writer: Option<NotionCompletionTarget>,
    todoist_account: String,
    directions: Option<WriteDirections>,
}

pub(super) struct Capture {
    pub(super) identity: Identity,
    pub(super) preview: IntegratedPreview,
    pub(super) active_ids: BTreeSet<String>,
    pub(super) protected_state: Option<IntegratedPlanHash>,
    shared: MetadataObservation,
    shared_at: DateTime<Utc>,
    details: BTreeMap<String, DetailRead>,
}

struct DetailRead {
    response: Result<TaskDetail, TodoistError>,
    observed_at: DateTime<Utc>,
    children: Children,
    section_verified: bool,
}

impl Capture {
    pub(super) fn read(
        input: IntegratedApplyInput<'_>,
        store: &StateStore,
        now: &impl Fn() -> DateTime<Utc>,
        pins: Pins<'_>,
    ) -> Result<Self, IntegratedBlock> {
        let limits = IntegratedLimits {
            metadata: input.metadata.limits,
            completion: input.completion_limits,
        };
        if !input.budget.is_valid(limits) {
            return Err(IntegratedBlock::InvalidSettings);
        }
        let local = store
            .integrated_plan_state()
            .map_err(IntegratedBlock::State)?;
        let shared_at = now();
        let reader = input
            .review_policy
            .map(|policy| {
                input
                    .metadata
                    .notion
                    .verify_workspace_bot(policy.reader_bot_id)
                    .map_err(IntegratedBlock::Notion)?;
                Ok(policy.reader_bot_id.to_owned())
            })
            .transpose()?;
        let shared = MetadataObservation::read(&input.metadata, store.target())
            .map_err(IntegratedBlock::Metadata)?;
        let identity = read_identity(input, &shared, reader)?;
        let active_ids = shared.tasks.iter().map(|task| task.id.clone()).collect();
        let hierarchy = ActiveHierarchy::new(store.target(), &shared.tasks);
        let preliminary = make_plan(input, &local, &shared, &[], &BTreeSet::new())?;
        let (dormancy, eligible) = dormancy(
            input,
            &local,
            &shared,
            &preliminary,
            ObservationMode::Normal,
            pins.observe_all,
        );
        let dormant = if dormancy.enabled {
            eligible
        } else {
            BTreeSet::new()
        };
        let mut details = BTreeMap::new();
        // A completed ancestor can also be an owned task with its own plan row.
        // Reuse its individual result, including failures, across this capture.
        let mut observations = BTreeMap::new();
        let mut read_detail = |id: &str| {
            observations
                .entry(id.to_owned())
                .or_insert_with(|| {
                    (
                        now(),
                        input.metadata.todoist.task_detail(&shared.project.id, id),
                    )
                })
                .clone()
        };
        for entry in &preliminary.entries {
            if !needs_detail(entry) {
                continue;
            }
            let task_id = entry
                .task_id
                .as_deref()
                .expect("detail reads require an owned task");
            if dormant.contains(task_id) {
                continue;
            }
            let (observed_at, response) = read_detail(task_id);
            // A rate limit that survived the retries ends the capture: no more
            // reads, no plan, and no binding taken as gone.
            if let Err(error @ (TodoistError::Unauthorized | TodoistError::RateLimited)) = response
            {
                return Err(IntegratedBlock::Metadata(RunBlock::Todoist(error)));
            }
            if observed_at < shared_at {
                return Err(IntegratedBlock::Completion(
                    CompletionApplyError::ClockReversed,
                ));
            }
            let (children, section) =
                detail_evidence(input, store.target(), &hierarchy, entry, &response, |id| {
                    read_detail(id).1
                });
            if section == Err(TodoistError::RateLimited) {
                return Err(IntegratedBlock::Metadata(RunBlock::Todoist(
                    TodoistError::RateLimited,
                )));
            }
            let section_verified = section == Ok(true);
            details.insert(
                task_id.to_owned(),
                DetailRead {
                    response,
                    observed_at,
                    children,
                    section_verified,
                },
            );
        }
        let detail_observations: Vec<_> = details
            .iter()
            .map(|(id, detail)| TodoistDetailObservation {
                task_id: id,
                detail: detail.response.as_ref().map_err(|error| *error),
                children: detail.children,
                section_verified: detail.section_verified,
            })
            .collect();
        // Ordered by task id, one per task, from the reads the plan itself uses.
        let detail_conflicts: Vec<_> = details
            .iter()
            .filter_map(|(id, read)| {
                hierarchy
                    .contradiction(id, read.response.as_ref().map_err(|err| *err))
                    .map(|kind| DetailConflict {
                        task_id: id.clone(),
                        kind,
                    })
            })
            .collect();
        let mut plan = if details.is_empty() && dormant.is_empty() {
            preliminary
        } else {
            make_plan(input, &local, &shared, &detail_observations, &dormant)?
        };
        plan.dormancy = dormancy;
        if let Some(policy) = input.review_policy {
            limit_directions(&mut plan, policy.directions);
        }
        let recovery = recovery_decisions(input, store, &shared, &local, &plan, &details, now)?;
        let selected_recovery = plan
            .entries
            .iter()
            .filter_map(|entry| {
                let IntegratedAction::Recover(intent) = &entry.action else {
                    return None;
                };
                let priority = recovery[&entry.page_id].priority(intent.state)?;
                Some((priority, &entry.page_id))
            })
            .min()
            .map(|(_, page_id)| page_id.clone());
        let writer_read_pending = plan.entries.iter().any(|entry| {
            matches!(&entry.action, IntegratedAction::Recover(intent) if potential_notion_recovery(intent).is_some())
                && recovery.get(&entry.page_id) == Some(&RecoveryDisposition::NotionWriterMissing)
        });
        let isolation = (!recovery.is_empty()
            && selected_recovery.is_none()
            && !writer_read_pending)
            .then(|| {
                isolation::isolate(
                    &local,
                    &mut plan,
                    &shared.tasks,
                    observations
                        .values()
                        .filter_map(|(_, result)| result.as_ref().ok()?.task.as_ref()),
                    hierarchy.rooted()
                        && !details.iter().any(|(id, read)| {
                            hierarchy
                                .contradicts_active(id, read.response.as_ref().map_err(|err| *err))
                        }),
                )
            });
        if input.review_policy.is_some() || isolation.is_some() {
            recount_limits(&mut plan);
        }
        let label_revocations = label_revocations(&local, &plan);
        let phase = if selected_recovery.is_some()
            || writer_read_pending
            || isolation.as_ref().is_some_and(|scope| scope.stop.is_some())
        {
            IntegratedPhase::Recovery
        } else if !label_revocations.is_empty()
            || plan
                .entries
                .iter()
                .any(|entry| entry.action.updates_baseline())
        {
            IntegratedPhase::LocalState
        } else if plan
            .entries
            .iter()
            .any(|entry| entry.action.write_scope().is_some())
        {
            IntegratedPhase::NewWrites
        } else if isolation.is_some() {
            IntegratedPhase::Recovery
        } else {
            IntegratedPhase::Unchanged
        };
        // The budget chooses among new writes that the safety limits admitted,
        // which were counted above over every candidate. A later capture of an
        // apply keeps the first selection, whatever phase it would take alone.
        if pins.selection.is_some() || (phase == IntegratedPhase::NewWrites && plan.within_limits())
        {
            defer(&mut plan, input.budget, pins.selection);
        }
        let exceeded_revocation_limit = (label_revocations.len() > plan.limits.metadata.update)
            .then_some(ExceededRevocationLimit {
                planned: label_revocations.len(),
                limit: plan.limits.metadata.update,
            });
        let required_scopes = match phase {
            IntegratedPhase::Recovery => plan
                .entries
                .iter()
                .filter(|entry| Some(&entry.page_id) == selected_recovery.as_ref())
                .filter_map(|entry| entry.action.approval_scope())
                .collect(),
            IntegratedPhase::NewWrites => plan
                .entries
                .iter()
                .filter_map(|entry| entry.action.write_scope())
                .collect(),
            IntegratedPhase::LocalState if !label_revocations.is_empty() => {
                BTreeSet::from([ApprovalScope::MetadataWrite])
            }
            _ => BTreeSet::new(),
        };
        let selected = selected_recovery.as_ref().map(|id| recovery[id]);
        let (recovery_metadata_limits, recovery_completion_limits) =
            recovery_limits(&plan, selected);
        let bindings: BTreeMap<_, _> = local
            .state
            .bindings
            .iter()
            .map(|binding| {
                (
                    binding.page_id.as_str(),
                    (binding.task_id.as_str(), &binding.managed),
                )
            })
            .collect();
        let protected_state = isolation
            .as_ref()
            .map(|scope| {
                let bindings: Vec<_> = bindings
                    .iter()
                    .filter(|(page, _)| scope.protected_pages.contains(**page))
                    .collect();
                let baselines: Vec<_> = local
                    .baselines
                    .iter()
                    .filter(|baseline| scope.protected_pages.contains(&baseline.page_id))
                    .map(|baseline| (&baseline.page_id, &baseline.task_id, baseline.evidence()))
                    .collect();
                IntegratedPlanHash::from_payload(&(bindings, baselines))
            })
            .transpose()?;
        let hash = IntegratedPlanHash::from_payload(&(
            &identity,
            &plan.target,
            (plan.policy_version, API_VALIDATION_POLICY),
            &plan.notion_status_property_id,
            &plan.limits,
            plan.project_capacity,
            &active_ids,
            &bindings,
            &plan.entries,
            &plan.exceeded_metadata_limits,
            &plan.exceeded_completion_limits,
            &recovery,
            &recovery_metadata_limits,
            &recovery_completion_limits,
            (
                &label_revocations,
                phase,
                &selected_recovery,
                &required_scopes,
                &isolation,
                protected_state.as_ref().map(IntegratedPlanHash::as_str),
            ),
            (
                (ObservationMode::Normal, plan.dormancy.enabled),
                (&input.budget, &exceeded_revocation_limit),
            ),
        ))?;
        Ok(Self {
            identity,
            preview: IntegratedPreview {
                plan,
                hash,
                phase,
                recovery,
                selected_recovery,
                isolation,
                required_scopes,
                recovery_metadata_limits,
                recovery_completion_limits,
                label_revocations,
                exceeded_revocation_limit,
                budget: input.budget,
                detail_conflicts,
            },
            active_ids,
            protected_state,
            shared,
            shared_at,
            details,
        })
    }

    /// The shared snapshot validates the Notion page and parent. Completion
    /// baseline work additionally requires a reconciled individual Todoist GET.
    pub(super) fn agree(
        &self,
        writer: &StateWriter,
        entry: &IntegratedEntry,
        agreement: &Agreement,
    ) -> Result<(), IntegratedBlock> {
        let task_id = entry
            .task_id
            .as_deref()
            .ok_or(IntegratedBlock::PlanChanged)?;
        let detail = self
            .details
            .get(task_id)
            .ok_or(IntegratedBlock::PlanChanged)?;
        let row = self.shared.tasks.iter().find(|task| task.id == task_id);
        writer
            .agree_completion(CompletionReadback {
                target: writer.read().target(),
                notion: NotionObservation {
                    page_id: &entry.page_id,
                    current: NotionCurrent::Status {
                        state: agreement.state,
                        option_id: &agreement.notion_option_id,
                    },
                },
                notion_observed_at: self.shared_at,
                todoist_task_id: task_id,
                todoist_detail: detail.response.as_ref().map_err(|error| *error),
                todoist_detail_observed_at: detail.observed_at,
                todoist_active_entry: Read::Complete(row),
                todoist_active_observed_at: self.shared_at,
                children: detail.children,
                section_verified: detail.section_verified,
            })
            .map_err(IntegratedBlock::State)
    }
}

/// Whether the plan made without individual reads asks for one.
pub(super) fn needs_detail(entry: &IntegratedEntry) -> bool {
    entry
        .todoist
        .as_ref()
        .is_some_and(|task| !task.detail_reasons.is_empty())
}

/// Ancestry and section evidence of one individually read task. The section
/// result is `Ok(false)` when nothing had to be read. A rate limit on an
/// ancestor is returned there too, and no section is read after it.
pub(super) fn detail_evidence(
    input: IntegratedApplyInput<'_>,
    target: &SyncTarget,
    hierarchy: &ActiveHierarchy<'_>,
    entry: &IntegratedEntry,
    response: &Result<TaskDetail, TodoistError>,
    mut read_ancestor: impl FnMut(&str) -> Result<TaskDetail, TodoistError>,
) -> (Children, Result<bool, TodoistError>) {
    let task = response
        .as_ref()
        .ok()
        .and_then(|detail| detail.task.as_ref())
        .filter(|task| {
            let recovering_completion = matches!(&entry.action, IntegratedAction::Recover(intent)
                if matches!(intent.operation, RecoveryOperation::Completion { .. }));
            let completion_candidate = entry.baseline.as_ref().is_some_and(|baseline| {
                baseline.state == CompletionState::Incomplete
                    && matches!(&entry.notion, Observation::Confirmed { state, .. }
                        if (*state == CompletionState::Complete) != task.checked)
            });
            recovering_completion || completion_candidate
        });
    let mut limited = false;
    let children = task
        .filter(|task| task.checked && !task.due.as_ref().is_some_and(|due| due.is_recurring))
        .map_or(Children::Unknown, |task| {
            hierarchy.verify_completed(task, |id| {
                let ancestor = read_ancestor(id);
                limited |= matches!(ancestor, Err(TodoistError::RateLimited));
                ancestor
            })
        });
    let section = if limited {
        Err(TodoistError::RateLimited)
    } else {
        task.map_or(Ok(false), |task| {
            read_section(input.metadata.todoist, target, task)
        })
    };
    (children, section)
}

/// Whether this capture may leave completed bindings unobserved, and which.
pub(super) fn dormancy(
    input: IntegratedApplyInput<'_>,
    local: &IntegratedState,
    shared: &MetadataObservation,
    preliminary: &IntegratedPlan,
    mode: ObservationMode,
    pinned: bool,
) -> (Dormancy, BTreeSet<String>) {
    // Without a review policy every direction counts, which only reads more.
    let directions = input.review_policy.map(|policy| policy.directions);
    evaluate_dormancy(DormancyInput {
        mode,
        pinned,
        preliminary,
        state: &local.state,
        baseline_tasks: local
            .baselines
            .iter()
            .map(|row| {
                let record = row.as_plan_record();
                (record.page_id, record.task_id)
            })
            .collect(),
        active: &shared.tasks,
        // The integrated path has no confirmed moves.
        moved: BTreeSet::new(),
        to_todoist: directions.is_none_or(|directions| directions.to_todoist),
        to_notion: directions.is_none_or(|directions| directions.to_notion),
    })
}

fn read_identity(
    input: IntegratedApplyInput<'_>,
    shared: &MetadataObservation,
    verified_reader: Option<String>,
) -> Result<Identity, IntegratedBlock> {
    let metadata = input.metadata;
    let policy = apply::policy_fingerprint(
        metadata.target,
        metadata.notion_target,
        metadata.notion_properties,
        metadata.settings,
        metadata.limits,
    )
    .map_err(IntegratedBlock::Metadata)?;
    let path = fs::canonicalize(metadata.state_directory.join(DATABASE_NAME))
        .map_err(|_| IntegratedBlock::State(StateError::Io))?;
    let created = fs::metadata(&path)
        .and_then(|metadata| metadata.created())
        .map_err(|_| IntegratedBlock::State(StateError::Io))?;
    let notion_reader = match verified_reader {
        Some(reader) => reader,
        None => metadata
            .notion
            .workspace_bot_id()
            .map_err(IntegratedBlock::Notion)?,
    };
    let notion_writer = input.completion_target();
    if notion_writer.is_some_and(|target| target.parent_database_id != shared.notion_parent) {
        return Err(IntegratedBlock::Metadata(RunBlock::ScopeMismatch));
    }
    if let Some(writer) = input.notion_writer {
        if Some(writer.target()) != notion_writer {
            return Err(IntegratedBlock::Metadata(RunBlock::ScopeMismatch));
        }
        writer.verify_identity().map_err(IntegratedBlock::Notion)?;
    }
    Ok(Identity {
        database: (path, created),
        restore_cancellation: StateStore::last_restore_cancellation(metadata.state_directory)
            .map_err(IntegratedBlock::State)?,
        policy,
        notion_reader,
        notion_parent: shared.notion_parent.clone(),
        notion_writer: notion_writer.cloned(),
        todoist_account: shared.account.id.clone(),
        directions: input.review_policy.map(|policy| policy.directions),
    })
}

pub(super) fn make_plan(
    input: IntegratedApplyInput<'_>,
    local: &IntegratedState,
    shared: &MetadataObservation,
    details: &[TodoistDetailObservation<'_>],
    dormant: &BTreeSet<String>,
) -> Result<IntegratedPlan, IntegratedBlock> {
    plan_observed(
        IntegratedPlanInput {
            target: &local.state.target,
            notion: Some(&shared.notion),
            todoist: Some(TodoistSnapshot {
                account: &shared.account,
                project: &shared.project,
                active_tasks: &shared.tasks,
                confirmed_moves: &[],
            }),
            todoist_details: details,
            history: None,
            local,
            settings: input.metadata.settings,
            notion_properties: input.metadata.notion_properties,
            notion_completion_target: input.completion_target(),
            limits: IntegratedLimits {
                metadata: input.metadata.limits,
                completion: input.completion_limits,
            },
        },
        dormant,
    )
    .map_err(IntegratedBlock::Plan)
}

pub(super) fn limit_directions(plan: &mut IntegratedPlan, directions: WriteDirections) {
    for entry in &mut plan.entries {
        if !directions.metadata {
            entry.observed_managed_labels = None;
        }
        if let Some(scope) = entry.action.write_scope()
            && !directions.allows(scope)
        {
            entry.action = IntegratedAction::Held(
                crate::todoist_sync::integrated::IntegratedHold::DirectionDisabled(scope),
            );
        }
    }
}

fn recount_limits(plan: &mut IntegratedPlan) {
    let (mut create, mut update, mut to_todoist, mut to_notion) = (0, 0, 0, 0);
    for entry in &plan.entries {
        match entry.action {
            IntegratedAction::CreateTodoist(_) => create += 1,
            IntegratedAction::UpdateTodoist(_) => update += 1,
            IntegratedAction::CompleteTodoist(_) => to_todoist += 1,
            IntegratedAction::CompleteNotion { .. } => to_notion += 1,
            _ => {}
        }
    }
    plan.exceeded_metadata_limits =
        exceeded_limits(create, update, plan.active_tasks, plan.limits.metadata);
    plan.exceeded_completion_limits =
        exceeded_completion_limits(to_todoist, to_notion, plan.limits.completion);
}

fn label_revocations(local: &IntegratedState, plan: &IntegratedPlan) -> Vec<Revocation> {
    let bindings: BTreeMap<_, _> = local
        .state
        .bindings
        .iter()
        .map(|binding| (binding.page_id.as_str(), binding))
        .collect();
    plan.entries
        .iter()
        .filter_map(|entry| {
            let retained = entry.observed_managed_labels.as_ref()?;
            let binding = bindings.get(entry.page_id.as_str())?;
            (retained != &binding.managed.labels).then(|| Revocation {
                page_id: entry.page_id.clone(),
                task_id: binding.task_id.clone(),
                before: binding.managed.labels.clone(),
                retained: retained.clone(),
            })
        })
        .collect()
}

fn recovery_decisions(
    input: IntegratedApplyInput<'_>,
    store: &StateStore,
    shared: &MetadataObservation,
    local: &IntegratedState,
    plan: &IntegratedPlan,
    details: &BTreeMap<String, DetailRead>,
    now: &impl Fn() -> DateTime<Utc>,
) -> Result<BTreeMap<String, RecoveryDisposition>, IntegratedBlock> {
    let metadata: BTreeMap<_, _> = local
        .metadata_intents
        .iter()
        .map(|intent| (intent.uuid(), intent))
        .collect();
    plan.entries
        .iter()
        .filter_map(|entry| {
            let IntegratedAction::Recover(intent) = &entry.action else {
                return None;
            };
            if input.review_policy.is_some_and(|policy| {
                entry
                    .action
                    .approval_scope()
                    .is_some_and(|scope| !policy.directions.allows(scope))
            }) {
                return Some(Ok((
                    entry.page_id.clone(),
                    RecoveryDisposition::DirectionDisabled,
                )));
            }
            let decision = match &intent.operation {
                RecoveryOperation::Metadata { .. } => {
                    let saved = metadata[intent.uuid.as_str()];
                    let decision = if saved.state() == IntentState::RemoteSucceeded {
                        metadata_readback(entry, saved, details)
                    } else if saved.state() == IntentState::NeedsReview {
                        if saved.remote_success_at().is_none() || saved.remote_task_id().is_none() {
                            RecoveryDecision::Hold(RecoveryHold::ManualReview)
                        } else if !matches!(entry.notion, Observation::Confirmed { .. }) {
                            RecoveryDecision::Hold(RecoveryHold::NotionPageNotObserved)
                        } else {
                            let binding = match store.binding(saved.page_id()) {
                                Ok(binding) => binding,
                                Err(error) => return Some(Err(IntegratedBlock::State(error))),
                            };
                            if saved.check_review_binding(binding.as_ref()).is_err() {
                                RecoveryDecision::Hold(RecoveryHold::ReadbackMismatch)
                            } else {
                                metadata_readback(entry, saved, details)
                            }
                        }
                    } else if !metadata_recovery_allowed(entry, saved.operation()) {
                        RecoveryDecision::Hold(RecoveryHold::CurrentPlanDiffers)
                    } else {
                        match recovery::recheck(
                            saved,
                            shared,
                            &local.state,
                            input.metadata.settings,
                            now(),
                        ) {
                            Ok(kind) => RecoveryDecision::Send(kind),
                            Err(reason) => RecoveryDecision::Hold(reason),
                        }
                    };
                    RecoveryDisposition::Metadata(decision)
                }
                RecoveryOperation::Completion {
                    intent: CompletionOperation::ToTodoist,
                    ..
                } => {
                    match todoist_apply::preview_recovery(
                        &input.todoist_completion(&entry.page_id),
                        store,
                        &intent.uuid,
                        now,
                    ) {
                        Ok((action, observation)) => checked_recovery(
                            entry,
                            shared,
                            RecoveryDisposition::Todoist(action),
                            intent.state,
                            &observation,
                        ),
                        Err(error) => RecoveryDisposition::CompletionReadFailed(error),
                    }
                }
                RecoveryOperation::Completion {
                    intent: CompletionOperation::ToNotion { .. },
                    ..
                } => match input.notion_completion(&entry.page_id) {
                    Some(completion) => {
                        match notion_apply::preview_recovery(&completion, store, &intent.uuid, now)
                        {
                            Ok((action, observation)) => checked_recovery(
                                entry,
                                shared,
                                RecoveryDisposition::Notion(action),
                                intent.state,
                                &observation,
                            ),
                            Err(error) => RecoveryDisposition::CompletionReadFailed(error),
                        }
                    }
                    None => RecoveryDisposition::NotionWriterMissing,
                },
            };
            // The completion recheck also reads the shared Todoist account,
            // project and list. Its failures cannot be treated as page holds,
            // and neither can a rate limit of either service.
            if let RecoveryDisposition::CompletionReadFailed(
                error @ (CompletionApplyError::Todoist(_)
                | CompletionApplyError::IneligibleProject
                | CompletionApplyError::ScopeMismatch
                | CompletionApplyError::Notion(
                    NotionError::Authentication
                    | NotionError::CredentialMismatch
                    | NotionError::IncompleteSnapshot
                    | NotionError::RateLimited
                    | NotionError::RequestBlocked,
                )),
            ) = decision
            {
                return Some(Err(IntegratedBlock::Completion(error)));
            }
            Some(Ok((entry.page_id.clone(), decision)))
        })
        .collect()
}

fn checked_recovery(
    entry: &IntegratedEntry,
    shared: &MetadataObservation,
    decision: RecoveryDisposition,
    state: IntentState,
    observation: &CompletionRecoveryObservation,
) -> RecoveryDisposition {
    let structure_matches = match decision {
        RecoveryDisposition::Todoist(
            TodoistRecoveryAction::FirstSend | TodoistRecoveryAction::Replay,
        ) => entry.todoist.as_ref().is_some_and(|task| {
            task.children.permits_first_send()
                && (task.section_id.is_none() || task.section_verified)
        }),
        RecoveryDisposition::Notion(
            NotionRecoveryAction::FirstSend | NotionRecoveryAction::Readback,
        ) => entry.todoist.as_ref().is_some_and(|task| {
            task.children == Children::VerifiedCompleteHierarchy
                && (task.section_id.is_none() || task.section_verified)
        }),
        _ => true,
    };
    if decision.priority(state).is_some()
        && (!structure_matches
            || !matches_recovery_observation(entry, &shared.notion_parent, observation))
    {
        RecoveryDisposition::CompletionReadFailed(CompletionApplyError::Changed)
    } else {
        decision
    }
}

fn metadata_readback(
    entry: &IntegratedEntry,
    saved: &IntentRecord,
    details: &BTreeMap<String, DetailRead>,
) -> RecoveryDecision {
    let check = (|| {
        let detail = entry
            .task_id
            .as_ref()
            .filter(|task_id| Some(task_id.as_str()) == saved.remote_task_id())
            .and_then(|task_id| details.get(task_id))
            .ok_or(RecoveryHold::ReadbackNotObserved)?;
        let task = detail
            .response
            .as_ref()
            .map_err(|error| RecoveryHold::ReadbackFailed(*error))?
            .task
            .as_ref()
            .ok_or(RecoveryHold::ReadbackMismatch)?;
        if !entry.todoist.as_ref().is_some_and(|evidence| {
            matches!(
                evidence.current,
                Observation::Confirmed {
                    state: CompletionState::Incomplete,
                    ..
                }
            )
        }) {
            return Err(RecoveryHold::ReadbackMismatch);
        }
        saved
            .readback_fields(task, detail.observed_at)
            .map_err(|error| match error {
                StateError::InvalidTimestamp => RecoveryHold::InvalidClock,
                _ => RecoveryHold::ReadbackMismatch,
            })?;
        Ok(RecoveryDecision::Readback)
    })();
    check.unwrap_or_else(RecoveryDecision::Hold)
}

fn metadata_recovery_allowed(entry: &IntegratedEntry, operation: &IntentOperation) -> bool {
    matches!(
        entry.notion,
        Observation::Confirmed {
            state: CompletionState::Incomplete,
            ..
        }
    ) && match operation {
        IntentOperation::Create { .. } => entry.task_id.is_none(),
        IntentOperation::Update { .. } => {
            entry
                .baseline
                .as_ref()
                .is_some_and(|baseline| baseline.state == CompletionState::Incomplete)
                && entry.todoist.as_ref().is_some_and(|task| {
                    matches!(
                        task.current,
                        Observation::Confirmed {
                            state: CompletionState::Incomplete,
                            ..
                        }
                    )
                })
        }
    }
}

fn recovery_limits(
    plan: &IntegratedPlan,
    selected: Option<RecoveryDisposition>,
) -> (
    Vec<crate::todoist_sync::ExceededLimit>,
    Vec<crate::todoist_sync::completion::ExceededCompletionLimit>,
) {
    let (create, update, todoist, notion) = match selected {
        Some(RecoveryDisposition::Metadata(RecoveryDecision::Send(ChangeKind::Create))) => {
            (1, 0, 0, 0)
        }
        Some(RecoveryDisposition::Metadata(RecoveryDecision::Send(ChangeKind::Update))) => {
            (0, 1, 0, 0)
        }
        Some(RecoveryDisposition::Todoist(
            TodoistRecoveryAction::FirstSend | TodoistRecoveryAction::Replay,
        )) => (0, 0, 1, 0),
        Some(RecoveryDisposition::Notion(NotionRecoveryAction::FirstSend)) => (0, 0, 0, 1),
        _ => (0, 0, 0, 0),
    };
    (
        exceeded_limits(create, update, plan.active_tasks, plan.limits.metadata),
        exceeded_completion_limits(todoist, notion, plan.limits.completion),
    )
}
