//! Which completed bindings a capture may leave unobserved. The decision is a
//! pure function of what is known before any individual GET, so a dry-run and an
//! apply with the same inputs agree. Nothing here is stored.

use std::collections::{BTreeMap, BTreeSet};

use crate::todoist::Task;

use super::{
    super::{
        SyncState,
        completion::{Baseline, CompletionState, EvidenceKind, Observation, may_complete},
    },
    IntegratedAction, IntegratedPlan,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationMode {
    #[default]
    Normal,
    /// Every binding is observed, as the read-only full observation requires.
    Full,
}

/// Why a whole capture observes every binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DormancyBlocker {
    FullObservation,
    UnresolvedIntent,
    CompletionCandidate,
    /// An earlier capture of the same apply had dormancy disabled.
    PinnedByRun,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Dormancy {
    pub enabled: bool,
    pub blockers: BTreeSet<DormancyBlocker>,
    /// Pages whose possible completion keeps dormancy disabled.
    pub candidate_pages: BTreeSet<String>,
}

pub(in crate::todoist_sync) struct DormancyInput<'a> {
    pub mode: ObservationMode,
    pub pinned: bool,
    /// The plan made without any individual GET.
    pub preliminary: &'a IntegratedPlan,
    pub state: &'a SyncState,
    /// Task ID of each page's completion baseline.
    pub baseline_tasks: BTreeMap<&'a str, &'a str>,
    /// The fully paginated active list.
    pub active: &'a [Task],
    pub moved: BTreeSet<&'a str>,
    pub to_todoist: bool,
    pub to_notion: bool,
}

/// The capture-wide decision (G1 to G4) and the tasks that meet the per-binding
/// conditions (C1 to C7; duplicate ownership, C6, already fails the plan). The
/// caller leaves the latter unobserved only when the decision is enabled.
pub(in crate::todoist_sync) fn evaluate_dormancy(
    input: DormancyInput<'_>,
) -> (Dormancy, BTreeSet<String>) {
    let active: BTreeMap<_, _> = input
        .active
        .iter()
        .map(|task| (task.id.as_str(), task))
        .collect();
    let parents: BTreeSet<_> = input
        .active
        .iter()
        .filter_map(|task| task.parent_id.as_deref())
        .collect();
    let bindings: BTreeMap<_, _> = input
        .state
        .bindings
        .iter()
        .map(|binding| (binding.page_id.as_str(), binding))
        .collect();

    let mut dormancy = Dormancy::default();
    if input.mode != ObservationMode::Normal {
        dormancy.blockers.insert(DormancyBlocker::FullObservation);
    }
    if !input.state.pending_page_ids.is_empty() {
        dormancy.blockers.insert(DormancyBlocker::UnresolvedIntent);
    }
    if input.pinned {
        dormancy.blockers.insert(DormancyBlocker::PinnedByRun);
    }
    for entry in &input.preliminary.entries {
        let Some(binding) = bindings.get(entry.page_id.as_str()) else {
            continue;
        };
        let baseline = entry
            .baseline
            .as_ref()
            .map_or(Baseline::Missing, |row| Baseline::Agreed(row.state));
        if may_complete(
            baseline,
            &entry.notion,
            active.get(binding.task_id.as_str()).copied(),
            input.to_todoist,
            input.to_notion,
        ) {
            dormancy.candidate_pages.insert(entry.page_id.clone());
        }
    }
    if !dormancy.candidate_pages.is_empty() {
        dormancy
            .blockers
            .insert(DormancyBlocker::CompletionCandidate);
    }
    dormancy.enabled = dormancy.blockers.is_empty();

    // Evaluated even when disabled: the full observation counts what a normal
    // capture could leave dormant.
    let eligible = input
        .preliminary
        .entries
        .iter()
        .filter_map(|entry| {
            let binding = bindings.get(entry.page_id.as_str())?;
            let task_id = binding.task_id.as_str();
            // C1: a completed baseline of this very task.
            let baseline = entry.baseline.as_ref()?;
            if baseline.state != CompletionState::Complete
                || input.baseline_tasks.get(entry.page_id.as_str()) != Some(&task_id)
            {
                return None;
            }
            // C2: Notion is observed as complete with the agreed option. A
            // missing, conflicting or unclassified page is not a completion.
            if !matches!(
                &entry.notion,
                Observation::Confirmed {
                    state: CompletionState::Complete,
                    evidence: EvidenceKind::NotionStatus { option_id },
                } if *option_id == baseline.notion_option_id
            ) {
                return None;
            }
            // C3, C4 and C5: absent from the list, referenced by no active
            // task, and not a confirmed move.
            if active.contains_key(task_id)
                || parents.contains(task_id)
                || input.moved.contains(task_id)
            {
                return None;
            }
            // C7: no metadata write or label revocation involves the page.
            if matches!(
                entry.action,
                IntegratedAction::CreateTodoist(_)
                    | IntegratedAction::UpdateTodoist(_)
                    | IntegratedAction::Recover(_)
            ) || entry
                .observed_managed_labels
                .as_ref()
                .is_some_and(|labels| *labels != binding.managed.labels)
            {
                return None;
            }
            Some(task_id.to_owned())
        })
        .collect();
    (dormancy, eligible)
}
