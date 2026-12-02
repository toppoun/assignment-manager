//! The read-only observation of every binding. It takes no writer lock, saves
//! nothing, sends nothing that changes a remote, and returns no plan hash. Every
//! send passes a budget, spacing and deadline gate.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{
    request_gate::{GateStop, RequestGate},
    todoist::{TaskDetail, TodoistError},
    todoist_sync::{
        apply::Observation as MetadataObservation,
        completion::{Baseline, Children, hierarchy::ActiveHierarchy, may_complete},
        integrated::{ObservationMode, TodoistDetailObservation},
        state::IntegratedState,
    },
};

use super::{
    preview::{detail_evidence, dormancy, limit_directions, make_plan, needs_detail},
    *,
};

/// The most ancestors the hierarchy check reads for one completed task.
const ANCESTORS_PER_BINDING: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FullObservationSettings {
    /// Smallest time between two Todoist send attempts. Not a documented safe
    /// rate of the service.
    pub todoist_interval_ms: u64,
    pub max_todoist_requests: usize,
    pub max_notion_requests: usize,
    pub deadline_seconds: u64,
}

impl Default for FullObservationSettings {
    fn default() -> Self {
        Self {
            todoist_interval_ms: 200,
            max_todoist_requests: 10_000,
            max_notion_requests: 1_000,
            deadline_seconds: 3_600,
        }
    }
}

impl FullObservationSettings {
    pub fn is_valid(&self) -> bool {
        (50..=10_000).contains(&self.todoist_interval_ms)
            && (1..=50_000).contains(&self.max_todoist_requests)
            && (1..=5_000).contains(&self.max_notion_requests)
            && (60..=14_400).contains(&self.deadline_seconds)
    }
}

/// Declared in priority order: a binding takes the first class that applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationClass {
    /// No request was sent for it.
    NotRead,
    /// Sent without a usable answer. Never taken as gone or deleted.
    ReadFailed,
    Conflict,
    NotionMissing,
    /// The individual GET answered 404. This does not establish a deletion.
    NotFound,
    Deleted,
    Moved,
    Reopened,
    Held,
    PendingSync,
    /// Agreement at the time of this observation only.
    Consistent,
}

impl ObservationClass {
    fn is_anomaly(self) -> bool {
        matches!(
            self,
            Self::Conflict
                | Self::NotionMissing
                | Self::NotFound
                | Self::Deleted
                | Self::Moved
                | Self::Reopened
                | Self::Held
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BindingObservation {
    pub page_id: String,
    pub task_id: String,
    pub class: ObservationClass,
    /// The other classes that apply.
    pub flags: Vec<ObservationClass>,
    /// A normal capture would have left it unobserved.
    pub dormancy_candidate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullObservationStop {
    BudgetInsufficient,
    BudgetExhausted,
    DeadlineExceeded,
    RateLimited,
}

#[derive(Debug)]
pub struct FullObservationReport {
    pub bindings: Vec<BindingObservation>,
    /// Unknown when the shared reads did not finish.
    pub dormancy_candidates: Option<usize>,
    pub stop: Option<FullObservationStop>,
    pub retry_after: Option<Duration>,
    pub todoist_attempts: usize,
    pub notion_attempts: usize,
    /// Todoist attempts expected after the list was read, without retries.
    pub todoist_planned: Option<usize>,
}

impl FullObservationReport {
    pub fn by_class(&self) -> BTreeMap<ObservationClass, usize> {
        let mut counts = BTreeMap::new();
        for row in &self.bindings {
            *counts.entry(row.class).or_default() += 1;
        }
        counts
    }

    pub fn anomalies(&self) -> usize {
        self.bindings
            .iter()
            .filter(|row| row.class.is_anomaly())
            .count()
    }

    /// Every binding was observed and nothing cut the run short.
    pub fn complete(&self) -> bool {
        self.stop.is_none()
            && !self.bindings.iter().any(|row| {
                matches!(
                    row.class,
                    ObservationClass::NotRead | ObservationClass::ReadFailed
                )
            })
    }
}

type DetailResponse = Result<(TaskDetail, bool), TodoistError>;

struct Gates {
    todoist: std::sync::Arc<RequestGate>,
    notion: std::sync::Arc<RequestGate>,
}

impl Gates {
    fn report(
        &self,
        bindings: Vec<BindingObservation>,
        dormancy_candidates: Option<usize>,
        stop: Option<FullObservationStop>,
        todoist_planned: Option<usize>,
    ) -> FullObservationReport {
        FullObservationReport {
            bindings,
            dormancy_candidates,
            stop,
            retry_after: None,
            todoist_attempts: self.todoist.attempts(),
            notion_attempts: self.notion.attempts(),
            todoist_planned,
        }
    }

    fn stop(&self) -> Option<FullObservationStop> {
        [self.todoist.stop(), self.notion.stop()]
            .into_iter()
            .flatten()
            .next()
            .map(|stop| match stop {
                GateStop::Budget => FullObservationStop::BudgetExhausted,
                GateStop::Deadline => FullObservationStop::DeadlineExceeded,
                GateStop::RateLimited => FullObservationStop::RateLimited,
            })
    }
}

fn unread(local: &IntegratedState, candidates: &BTreeSet<String>) -> Vec<BindingObservation> {
    let mut rows: Vec<_> = local
        .state
        .bindings
        .iter()
        .map(|binding| BindingObservation {
            page_id: binding.page_id.clone(),
            task_id: binding.task_id.clone(),
            class: ObservationClass::NotRead,
            flags: Vec::new(),
            dormancy_candidate: candidates.contains(&binding.task_id),
        })
        .collect();
    rows.sort_by(|a, b| a.page_id.cmp(&b.page_id));
    rows
}

/// Observe every binding once. Settings outside their ranges are refused.
pub fn observe_full(
    input: IntegratedApplyInput<'_>,
    settings: FullObservationSettings,
) -> Result<FullObservationReport, IntegratedBlock> {
    if !settings.is_valid() {
        return Err(IntegratedBlock::InvalidSettings);
    }
    observe_bounded(
        input,
        settings,
        Duration::from_secs(settings.deadline_seconds),
    )
}

pub(in crate::todoist_sync) fn observe_bounded(
    input: IntegratedApplyInput<'_>,
    settings: FullObservationSettings,
    deadline: Duration,
) -> Result<FullObservationReport, IntegratedBlock> {
    let store = StateStore::open_read_only(input.metadata.state_directory, input.metadata.target)
        .map_err(IntegratedBlock::State)?;
    let local = store
        .integrated_plan_state()
        .map_err(IntegratedBlock::State)?;
    let deadline = Instant::now() + deadline;
    let gates = Gates {
        todoist: RequestGate::new(
            settings.max_todoist_requests,
            Duration::from_millis(settings.todoist_interval_ms),
            deadline,
        ),
        // The Notion client keeps its own spacing.
        notion: RequestGate::new(settings.max_notion_requests, Duration::ZERO, deadline),
    };
    let limited = input.metadata.todoist.rate_limit_record();
    limited.forget();
    let _todoist = input.metadata.todoist.gate().install(gates.todoist.clone());
    let _notion = input.metadata.notion.gate().install(gates.notion.clone());

    let shared = (|| {
        match input.review_policy {
            Some(policy) => input
                .metadata
                .notion
                .verify_workspace_bot(policy.reader_bot_id)
                .map_err(IntegratedBlock::Notion)?,
            None => {
                input
                    .metadata
                    .notion
                    .workspace_bot_id()
                    .map_err(IntegratedBlock::Notion)?;
            }
        }
        let shared = MetadataObservation::read(&input.metadata, store.target())
            .map_err(IntegratedBlock::Metadata)?;
        if input
            .completion_target()
            .is_some_and(|target| target.parent_database_id != shared.notion_parent)
        {
            return Err(IntegratedBlock::Metadata(RunBlock::ScopeMismatch));
        }
        Ok(shared)
    })();
    let shared = match shared {
        Ok(shared) => shared,
        // A shared read cut short by the budget or the deadline leaves every
        // binding unread. Other failures are those of a normal capture.
        Err(block) => {
            let stop = match gates.stop() {
                Some(FullObservationStop::BudgetExhausted) => {
                    FullObservationStop::BudgetInsufficient
                }
                Some(stop @ FullObservationStop::DeadlineExceeded) => stop,
                _ => return Err(block),
            };
            let rows = unread(&local, &BTreeSet::new());
            return Ok(gates.report(rows, None, Some(stop), None));
        }
    };

    let preliminary = make_plan(input, &local, &shared, &[], &BTreeSet::new())?;
    // What a normal capture would decide, apart from the observation mode.
    let (normal, eligible) = dormancy(
        input,
        &local,
        &shared,
        &preliminary,
        ObservationMode::Normal,
        false,
    );
    let candidates = if normal.enabled {
        eligible
    } else {
        BTreeSet::new()
    };
    let hierarchy = ActiveHierarchy::new(store.target(), &shared.tasks);
    let wanted: Vec<_> = preliminary
        .entries
        .iter()
        .filter(|entry| needs_detail(entry))
        .collect();
    // Ancestors are read only for a task that may turn out completed while
    // Notion is open, or whose completion is being recovered.
    let ancestry = wanted
        .iter()
        .filter(|entry| {
            let listed = entry
                .task_id
                .as_deref()
                .and_then(|id| hierarchy.active_task(id));
            let baseline = entry
                .baseline
                .as_ref()
                .map_or(Baseline::Missing, |row| Baseline::Agreed(row.state));
            may_complete(baseline, &entry.notion, listed, false, true)
                || matches!(&entry.action, IntegratedAction::Recover(intent)
                    if matches!(intent.operation, RecoveryOperation::Completion { .. }))
        })
        .count();
    let planned = gates.todoist.attempts() + wanted.len() + ANCESTORS_PER_BINDING * ancestry;
    if planned > settings.max_todoist_requests {
        let rows = unread(&local, &candidates);
        return Ok(gates.report(
            rows,
            Some(candidates.len()),
            Some(FullObservationStop::BudgetInsufficient),
            Some(planned),
        ));
    }

    // An ancestor can be an owned task with its own row. One read serves both.
    let mut responses = BTreeMap::<String, DetailResponse>::new();
    let mut read_detail = |id: &str| -> DetailResponse {
        responses
            .entry(id.to_owned())
            .or_insert_with(|| {
                input
                    .metadata
                    .todoist
                    .task_detail_with_state(&shared.project.id, id)
            })
            .clone()
    };
    struct Read {
        response: Result<TaskDetail, TodoistError>,
        open: bool,
        children: Children,
        section_verified: bool,
    }
    let mut reads = BTreeMap::<String, Read>::new();
    let mut not_read = BTreeSet::new();
    // Bindings whose ancestry or section was sent for and not answered.
    // 404 and a foreign or inactive resource are answers.
    let mut unanswered_evidence = BTreeSet::new();
    for entry in wanted {
        let task_id = entry
            .task_id
            .as_deref()
            .expect("detail reads require an owned task");
        let (response, open) = match read_detail(task_id) {
            Ok((detail, open)) => (Ok(detail), open),
            // The gate refused, so nothing was sent for this binding.
            Err(TodoistError::BudgetExhausted) => {
                not_read.insert(task_id.to_owned());
                continue;
            }
            Err(TodoistError::Unauthorized) => {
                return Err(IntegratedBlock::Metadata(RunBlock::Todoist(
                    TodoistError::Unauthorized,
                )));
            }
            Err(error) => (Err(error), false),
        };
        let (mut refused, mut unanswered) = (false, false);
        let mut note = |error: Option<TodoistError>| match error {
            None | Some(TodoistError::NotFound | TodoistError::UnexpectedResource) => {}
            Some(TodoistError::BudgetExhausted) => refused = true,
            Some(_) => unanswered = true,
        };
        let (children, section) =
            detail_evidence(input, store.target(), &hierarchy, entry, &response, |id| {
                let result = read_detail(id).map(|(detail, _)| detail);
                note(result.as_ref().err().copied());
                result
            });
        note(section.err());
        let section_verified = section == Ok(true);
        if unanswered {
            unanswered_evidence.insert(task_id.to_owned());
        } else if refused {
            // The evidence for this binding was not all asked for.
            not_read.insert(task_id.to_owned());
            continue;
        }
        reads.insert(
            task_id.to_owned(),
            Read {
                response,
                open,
                children,
                section_verified,
            },
        );
    }

    let observations: Vec<_> = reads
        .iter()
        .map(|(id, read)| TodoistDetailObservation {
            task_id: id,
            detail: read.response.as_ref().map_err(|error| *error),
            children: read.children,
            section_verified: read.section_verified,
        })
        .collect();
    let mut plan = make_plan(input, &local, &shared, &observations, &BTreeSet::new())?;
    if let Some(policy) = input.review_policy {
        limit_directions(&mut plan, policy.directions);
    }

    let target = store.target();
    let pages: BTreeSet<_> = shared
        .notion
        .assignments
        .iter()
        .map(|page| page.page_id.as_str())
        .collect();
    let labels: BTreeMap<_, _> = local
        .state
        .bindings
        .iter()
        .map(|binding| (binding.page_id.as_str(), &binding.managed.labels))
        .collect();
    let rows = plan
        .entries
        .iter()
        .filter_map(|entry| {
            use ObservationClass::*;
            let owned_labels = *labels.get(entry.page_id.as_str())?;
            let task_id = entry.task_id.as_deref()?;
            let read = reads.get(task_id);
            let mut found = BTreeSet::new();
            let unanswered = unanswered_evidence.contains(task_id)
                || read.is_some_and(|read| {
                    matches!(read.response, Err(error)
                        if !matches!(error, TodoistError::NotFound | TodoistError::UnexpectedResource))
                });
            if not_read.contains(task_id) {
                found.insert(NotRead);
            }
            if unanswered {
                found.insert(ReadFailed);
            }
            if !pages.contains(entry.page_id.as_str()) {
                found.insert(NotionMissing);
            }
            if entry.notion == Observation::Conflict {
                found.insert(Conflict);
            }
            let observed = !not_read.contains(task_id) && !unanswered;
            let current = entry.todoist.as_ref().map(|evidence| &evidence.current);
            let mut open = observed
                && matches!(
                    current,
                    Some(Observation::Confirmed {
                        state: CompletionState::Incomplete,
                        ..
                    })
                );
            if let Some(read) = read.filter(|_| observed) {
                open |= read.open;
                let detail = read.response.as_ref().map_err(|error| *error);
                if hierarchy.contradicts_active(task_id, detail)
                    || matches!(detail, Err(TodoistError::UnexpectedResource))
                {
                    found.insert(Conflict);
                }
                match detail {
                    Err(TodoistError::NotFound) => {
                        found.insert(NotFound);
                    }
                    Err(_) => {}
                    Ok(detail) => {
                        if detail.task.as_ref().is_some_and(|task| task.is_deleted) {
                            found.insert(Deleted);
                        }
                        if detail.task.is_none() || detail.account_id != target.todoist_account_id {
                            found.insert(Moved);
                        }
                    }
                }
                if current == Some(&Observation::Conflict) && !found.contains(&Moved) {
                    found.insert(Conflict);
                }
            }
            let agreed_complete = entry
                .baseline
                .as_ref()
                .is_some_and(|baseline| baseline.state == CompletionState::Complete);
            let notion_open = matches!(
                entry.notion,
                Observation::Confirmed {
                    state: CompletionState::Incomplete,
                    ..
                }
            );
            if agreed_complete && (notion_open || open) {
                found.insert(Reopened);
            }
            // The plan's own outcome only when nothing more specific applies.
            if found.is_empty() {
                found.insert(match entry.action {
                    IntegratedAction::CreateTodoist(_)
                    | IntegratedAction::UpdateTodoist(_)
                    | IntegratedAction::CompleteTodoist(_)
                    | IntegratedAction::CompleteNotion { .. }
                    | IntegratedAction::InitializeBaseline(_)
                    | IntegratedAction::UpdateBaseline(_)
                    // Not reachable: the full observation applies no budget.
                    | IntegratedAction::Deferred(_) => PendingSync,
                    IntegratedAction::Unchanged
                        if entry
                            .observed_managed_labels
                            .as_ref()
                            .is_some_and(|observed| observed != owned_labels) =>
                    {
                        PendingSync
                    }
                    IntegratedAction::Unchanged => Consistent,
                    IntegratedAction::Held(_)
                    | IntegratedAction::Recover(_)
                    | IntegratedAction::Skipped(_) => Held,
                    // Nothing is left unobserved by this mode.
                    IntegratedAction::Dormant => NotRead,
                });
            }
            let mut found = found.into_iter();
            Some(BindingObservation {
                page_id: entry.page_id.clone(),
                task_id: task_id.to_owned(),
                class: found.next().expect("a class was inserted"),
                flags: found.collect(),
                dormancy_candidate: candidates.contains(task_id),
            })
        })
        .collect();
    let stop = gates.stop();
    let mut report = gates.report(rows, Some(candidates.len()), stop, Some(planned));
    // Only the limit that stopped the run: a delay that a retry got past is not
    // recorded.
    report.retry_after = (stop == Some(FullObservationStop::RateLimited))
        .then(|| limited.get()?.retry_after)
        .flatten();
    Ok(report)
}
