//! Processing budgets (Phase 3E-5E-5C): how many new remote writes of each
//! kind one reviewed apply may execute.
//!
//! A budget only chooses among candidates that the safety limits already
//! admitted. It never makes an exceeded limit acceptable, it never applies to
//! recovery or to the local stage, and a candidate it leaves out is `Deferred`:
//! not approved, not executed, and chosen again only by a later preview.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{IntegratedAction, IntegratedLimits, IntegratedPlan};

/// Unset kinds behave as before 5E-5C. A set value must be at least 1 and at
/// most the safety limit of the same kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProcessingBudget {
    pub create: Option<usize>,
    pub update: Option<usize>,
    pub to_todoist: Option<usize>,
    pub to_notion: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetKind {
    Create,
    Update,
    ToTodoist,
    ToNotion,
}

impl BudgetKind {
    pub fn of(action: &IntegratedAction) -> Option<Self> {
        Some(match action {
            IntegratedAction::CreateTodoist(_) => Self::Create,
            IntegratedAction::UpdateTodoist(_) => Self::Update,
            IntegratedAction::CompleteTodoist(_) => Self::ToTodoist,
            IntegratedAction::CompleteNotion { .. } => Self::ToNotion,
            _ => return None,
        })
    }
}

impl ProcessingBudget {
    pub fn is_enabled(self) -> bool {
        self != Self::default()
    }

    pub fn of(self, kind: BudgetKind) -> Option<usize> {
        match kind {
            BudgetKind::Create => self.create,
            BudgetKind::Update => self.update,
            BudgetKind::ToTodoist => self.to_todoist,
            BudgetKind::ToNotion => self.to_notion,
        }
    }

    /// Zero would defer every candidate of a kind forever, and a value above
    /// the safety limit could never take effect: both are configuration errors.
    pub fn is_valid(self, limits: IntegratedLimits) -> bool {
        [
            (self.create, limits.metadata.create),
            (self.update, limits.metadata.update),
            (self.to_todoist, limits.completion.to_todoist),
            (self.to_notion, limits.completion.to_notion),
        ]
        .into_iter()
        .all(|(budget, limit)| budget.is_none_or(|budget| (1..=limit).contains(&budget)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeferralReason {
    Budget,
}

/// A candidate that this plan does not execute. The proposed action is kept
/// so that the plan hash and a later comparison cover it exactly.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Deferral {
    pub reason: DeferralReason,
    pub kind: BudgetKind,
    pub action: Box<IntegratedAction>,
}

/// The candidates an apply executes, by page. Fixed by its first capture.
pub(in crate::todoist_sync) type Selection = BTreeMap<String, BudgetKind>;

/// Defer what the budget leaves out. Within each budgeted kind the lowest
/// Notion page IDs are chosen. With `pinned`, only the pages of that earlier
/// selection can be chosen, so that a later capture of the same apply never
/// takes in a candidate that was not reviewed.
pub(in crate::todoist_sync) fn defer(
    plan: &mut IntegratedPlan,
    budget: ProcessingBudget,
    pinned: Option<&Selection>,
) {
    let mut candidates = BTreeMap::<BudgetKind, Vec<(String, usize)>>::new();
    for (index, entry) in plan.entries.iter().enumerate() {
        if let Some(kind) = BudgetKind::of(&entry.action)
            && budget.of(kind).is_some()
        {
            candidates
                .entry(kind)
                .or_default()
                .push((entry.page_id.clone(), index));
        }
    }
    for (kind, mut pages) in candidates {
        let allowed = budget.of(kind).expect("only budgeted kinds are collected");
        pages.sort();
        let mut chosen = 0;
        for (page, index) in pages {
            let admitted = pinned.is_none_or(|pinned| pinned.get(&page) == Some(&kind));
            if admitted && chosen < allowed {
                chosen += 1;
                continue;
            }
            let entry = &mut plan.entries[index];
            let action = std::mem::replace(&mut entry.action, IntegratedAction::Unchanged);
            entry.action = IntegratedAction::Deferred(Deferral {
                reason: DeferralReason::Budget,
                kind,
                action: Box::new(action),
            });
        }
    }
}

/// The budgeted candidates that `plan` executes.
pub(in crate::todoist_sync) fn selection(
    plan: &IntegratedPlan,
    budget: ProcessingBudget,
) -> Selection {
    plan.entries
        .iter()
        .filter_map(|entry| {
            let kind = BudgetKind::of(&entry.action)?;
            budget.of(kind).map(|_| (entry.page_id.clone(), kind))
        })
        .collect()
}
