use std::fmt::Write;

use aws_lc_rs::digest::{SHA256, digest};

use super::*;

const PLAN_VERSION: &str = "todoist-v1";
// Require a fresh approval and preview when project eligibility rules change.
const POLICY_VERSION: &str = "todoist-policy-v2";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct PlanHash(String);

impl PlanHash {
    pub fn parse(value: &str) -> Option<Self> {
        let hex = value.strip_prefix("todoist-v1:")?;
        (hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        .then(|| Self(value.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewPhase {
    Recovery,
    NewChanges,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryDecision {
    Send(ChangeKind),
    Readback,
    Hold(RecoveryHold),
}

pub struct RecoveryPreview {
    pub intent: IntentRecord,
    pub decision: RecoveryDecision,
}

pub struct Preview {
    pub plan: SyncPlan,
    pub phase: PreviewPhase,
    pub active_tasks: usize,
    pub project_capacity: usize,
    pub recovery: Vec<RecoveryPreview>,
    /// Limits for the phase this hash can apply. The background plan keeps its own limits.
    pub exceeded_limits: Vec<ExceededLimit>,
    pub hash: PlanHash,
    revocations: Vec<LabelRevocation>,
}

#[derive(PartialEq, Eq, Serialize)]
struct LabelRevocation {
    page_id: String,
    task_id: String,
    before: BTreeSet<String>,
    retained: BTreeSet<String>,
}

/// Read and verify both targets and the complete paginated collections. Used
/// before explicitly initializing a store, when there is no local state yet.
pub fn verify_target(input: &ApplyInput<'_>) -> Result<(), RunBlock> {
    verify_target_parent(input).map(|_| ())
}

/// Verify both targets and return the observed parent of the assignments source.
pub fn verify_target_parent(input: &ApplyInput<'_>) -> Result<String, RunBlock> {
    let view = Observation::read(input, input.target)?;
    let empty = SyncState {
        target: input.target.clone(),
        bindings: Vec::new(),
        pending_page_ids: BTreeSet::new(),
    };
    view.plan(input, &empty)?;
    Ok(view.notion_parent)
}

/// Read-only preview of precisely one apply phase. This never acquires a writer
/// or commits any ownership changes, even when it detects a missing label.
pub fn preview(input: &ApplyInput<'_>) -> Result<Preview, RunBlock> {
    preview_at(input, Utc::now())
}

pub(super) fn preview_at(input: &ApplyInput<'_>, now: DateTime<Utc>) -> Result<Preview, RunBlock> {
    let store =
        StateStore::open_read_only(input.state_directory, input.target).map_err(RunBlock::State)?;
    let view = Observation::read(input, store.target())?;
    Preview::capture(input, &view, &store, now)
}

/// Bind a write approval to the selected targets, read properties, and managed
/// fields. Callers bind this policy fingerprint to their local state identity.
pub fn policy_fingerprint(
    target: &SyncTarget,
    notion: &NotionTarget,
    properties: &AssignmentReadProperties,
    settings: &MappingSettings,
    limits: ChangeLimits,
) -> Result<String, RunBlock> {
    let mut completed = properties.completed_status_ids.clone();
    let mut incomplete = properties.incomplete_status_ids.clone();
    completed.sort_unstable();
    incomplete.sort_unstable();
    fingerprint(
        POLICY_VERSION,
        &(
            target,
            normalize_data_source_id(&notion.assignments_data_source_id)
                .ok_or(RunBlock::ScopeMismatch)?,
            normalize_data_source_id(&notion.courses_data_source_id)
                .ok_or(RunBlock::ScopeMismatch)?,
            &notion.properties,
            &properties.status,
            &properties.priority,
            &properties.notes,
            completed,
            incomplete,
            settings,
            limits,
            crate::todoist_sync::plan::PROJECT_CAPACITY,
            [
                "single-course-prefix-v1",
                "preserve-manual-labels-v1",
                "notion-link-line-v1",
                "item_add",
                "item_update",
            ],
        ),
    )
}

fn fingerprint(version: &str, data: &impl Serialize) -> Result<String, RunBlock> {
    let mut encoded = version.as_bytes().to_vec();
    encoded.push(0);
    serde_json::to_writer(&mut encoded, data).map_err(|_| RunBlock::PlanEncoding)?;
    let mut fingerprint = format!("{version}:");
    for byte in digest(&SHA256, &encoded).as_ref() {
        write!(fingerprint, "{byte:02x}").map_err(|_| RunBlock::PlanEncoding)?;
    }
    Ok(fingerprint)
}

impl Preview {
    fn capture(
        input: &ApplyInput<'_>,
        view: &Observation,
        store: &StateStore,
        now: DateTime<Utc>,
    ) -> Result<Self, RunBlock> {
        let (mut state, pending) = store.preview_state().map_err(RunBlock::State)?;
        let mut plan = view.plan(input, &state)?;
        // Simulate exactly the label ownership changes apply would commit.
        let observed: std::collections::BTreeMap<_, _> = plan
            .entries
            .iter()
            .filter_map(|entry| {
                Some((
                    entry.page_id.as_str(),
                    entry.observed_managed_labels.as_ref()?,
                ))
            })
            .collect();
        let mut revocations = Vec::new();
        for binding in &mut state.bindings {
            if let Some(&retained) = observed.get(binding.page_id.as_str())
                && retained != &binding.managed.labels
            {
                revocations.push(LabelRevocation {
                    page_id: binding.page_id.clone(),
                    task_id: binding.task_id.clone(),
                    before: std::mem::replace(&mut binding.managed.labels, retained.clone()),
                    retained: retained.clone(),
                });
            }
        }
        if !revocations.is_empty() {
            plan = view.plan(input, &state)?;
        }
        let recovery: Vec<_> = pending
            .into_iter()
            .map(|intent| {
                let decision = if intent.state() == IntentState::RemoteSucceeded {
                    RecoveryDecision::Readback
                } else {
                    match recovery::recheck(&intent, view, &state, input.settings, now) {
                        Ok(kind) => RecoveryDecision::Send(kind),
                        Err(reason) => RecoveryDecision::Hold(reason),
                    }
                };
                RecoveryPreview { intent, decision }
            })
            .collect();
        let phase = if recovery
            .iter()
            .any(|entry| !matches!(entry.decision, RecoveryDecision::Hold(_)))
        {
            PreviewPhase::Recovery
        } else {
            PreviewPhase::NewChanges
        };
        let active_tasks = view.tasks.len();
        let sends = recovery_sends(&recovery);
        let (create, update) = phase_counts(phase, &plan, &sends);
        let exceeded_limits = exceeded_limits(create, update, active_tasks, input.limits);
        let pending_payload: Vec<_> = recovery
            .iter()
            .map(|entry| {
                let intent = &entry.intent;
                (
                    intent.page_id(),
                    intent.uuid(),
                    intent.state(),
                    intent.remote_task_id(),
                    intent.operation(),
                    intent.command_json(),
                    entry.decision,
                )
            })
            .collect();
        let hash = PlanHash(fingerprint(
            PLAN_VERSION,
            &(
                policy_fingerprint(
                    input.target,
                    input.notion_target,
                    input.notion_properties,
                    input.settings,
                    input.limits,
                )?,
                &plan,
                &revocations,
                pending_payload,
                phase,
                active_tasks,
                &exceeded_limits,
            ),
        )?);
        Ok(Self {
            plan,
            phase,
            active_tasks,
            project_capacity: crate::todoist_sync::plan::PROJECT_CAPACITY,
            recovery,
            exceeded_limits,
            hash,
            revocations,
        })
    }
}

/// Apply exactly a freshly matched preview while holding the exclusive writer.
/// Before the comparison and approval callback this performs only reads.
/// A matched recovery may require a new preview before applying new changes.
pub fn apply_reviewed(
    input: ApplyInput<'_>,
    expected: &PlanHash,
    approve: impl FnOnce(&StateStore, ApplyProposal<'_>) -> bool,
) -> ApplyReport {
    apply_reviewed_at(input, expected, approve, &Utc::now)
}

pub(super) fn apply_reviewed_at<'a>(
    input: ApplyInput<'a>,
    expected: &PlanHash,
    approve: impl FnOnce(&StateStore, ApplyProposal<'_>) -> bool,
    now: &'a dyn Fn() -> DateTime<Utc>,
) -> ApplyReport {
    let writer = match StateStore::open_writer(input.state_directory, input.target) {
        Ok(writer) => writer,
        Err(error) => {
            return ApplyReport {
                block: Some(RunBlock::State(error)),
                ..ApplyReport::default()
            };
        }
    };
    let mut run = Execution::new(input, &writer, now);
    run.report.block = run.execute_reviewed(expected, approve).err();
    if run.report.block.is_some() {
        run.report_unprocessed();
    }
    run.report
}

fn recovery_sends(recovery: &[RecoveryPreview]) -> Vec<RecoverySend<'_>> {
    recovery
        .iter()
        .filter_map(|entry| match entry.decision {
            RecoveryDecision::Send(kind) => Some(RecoverySend {
                intent: &entry.intent,
                kind,
            }),
            _ => None,
        })
        .collect()
}

fn phase_counts(
    phase: PreviewPhase,
    plan: &SyncPlan,
    sends: &[RecoverySend<'_>],
) -> (usize, usize) {
    match phase {
        PreviewPhase::NewChanges => (plan.counts.create, plan.counts.update),
        PreviewPhase::Recovery => (
            sends
                .iter()
                .filter(|send| send.kind == ChangeKind::Create)
                .count(),
            sends
                .iter()
                .filter(|send| send.kind == ChangeKind::Update)
                .count(),
        ),
    }
}

impl Execution<'_> {
    fn execute_reviewed(
        &mut self,
        expected: &PlanHash,
        approve: impl FnOnce(&StateStore, ApplyProposal<'_>) -> bool,
    ) -> Result<(), RunBlock> {
        let view = self.observe()?;
        let preview = Preview::capture(&self.input, &view, self.writer.read(), (self.now)())?;
        let sends = recovery_sends(&preview.recovery);
        (self.report.planned_create, self.report.planned_update) =
            phase_counts(preview.phase, &preview.plan, &sends);
        if preview.hash != *expected {
            return Err(RunBlock::PlanHashMismatch);
        }
        if !preview.exceeded_limits.is_empty() {
            return Err(RunBlock::Limits(preview.exceeded_limits));
        }
        let proposal = match preview.phase {
            PreviewPhase::Recovery => ApplyProposal::Recovery {
                plan: &preview.plan,
                sends: &sends,
            },
            PreviewPhase::NewChanges => ApplyProposal::NewChanges(&preview.plan),
        };
        if !approve(self.writer.read(), proposal) {
            return Err(RunBlock::ApprovalDenied);
        }
        for entry in &preview.recovery {
            if let RecoveryDecision::Hold(reason) = entry.decision {
                let mut operation = self.operation(&entry.intent, true);
                operation.remote_succeeded = entry.intent.remote_task_id().is_some();
                operation.status = OperationStatus::Deferred(reason);
                self.report.operations.push(operation);
            }
        }
        self.report.held_rows = preview
            .plan
            .entries
            .iter()
            .filter(|entry| {
                matches!(entry.action, PlanAction::Held(_))
                    && !preview
                        .recovery
                        .iter()
                        .any(|pending| pending.intent.page_id() == entry.page_id)
            })
            .count();
        self.report.held_fields = preview.plan.counts.held_fields;
        match preview.phase {
            PreviewPhase::Recovery => self.recover_reviewed(&preview, &sends),
            PreviewPhase::NewChanges => self.apply_new_reviewed(&preview),
        }
    }

    fn recover_reviewed(
        &mut self,
        preview: &Preview,
        sends: &[RecoverySend<'_>],
    ) -> Result<(), RunBlock> {
        self.report.repreview_required = true;
        for entry in &preview.recovery {
            if entry.decision == RecoveryDecision::Readback {
                let intent = &entry.intent;
                let task = intent
                    .remote_task_id()
                    .ok_or(RunBlock::State(StateError::InvalidDatabase))?;
                let mut operation = self.operation(intent, true);
                operation.remote_succeeded = true;
                let result = self.read_back(&mut operation, intent.uuid(), task);
                self.report.operations.push(operation);
                result?;
            }
        }
        for (index, send) in sends.iter().enumerate() {
            let view = self.observe()?;
            let state = self.writer.read().plan_state().map_err(RunBlock::State)?;
            view.plan(&self.input, &state)?;
            self.check_write_limits(view.tasks.len(), 0, 0, &sends[index..])?;
            let now = (self.now)();
            if recovery::recheck(send.intent, &view, &state, self.input.settings, now)
                != Ok(send.kind)
            {
                return Err(RunBlock::PlanChanged);
            }
            self.dispatch(send.intent, send.kind, true, now)?;
        }
        Ok(())
    }

    fn apply_new_reviewed(&mut self, preview: &Preview) -> Result<(), RunBlock> {
        let sends: Vec<_> = writes(&preview.plan).collect();
        if sends.is_empty() {
            return self.commit_revocations(&preview.revocations);
        }
        let mut approved_revocations = preview.revocations.as_slice();
        for (index, entry) in sends.iter().enumerate() {
            let view = self.observe()?;
            let mut fresh = Preview::capture(&self.input, &view, self.writer.read(), (self.now)())?;
            self.filter_processed(&mut fresh.plan, view.tasks.len());
            self.check_limits(&view, &fresh.plan, &[])?;
            if fresh.phase != PreviewPhase::NewChanges
                || !writes(&fresh.plan).eq(sends[index..].iter().copied())
                || fresh.revocations != approved_revocations
            {
                return Err(RunBlock::PlanChanged);
            }
            self.commit_revocations(approved_revocations)?;
            approved_revocations = &[];
            self.dispatch_entry(entry)?;
        }
        Ok(())
    }

    fn commit_revocations(&self, revocations: &[LabelRevocation]) -> Result<(), RunBlock> {
        for change in revocations {
            self.writer
                .revoke_missing_labels(&change.page_id, &change.task_id, &change.retained)
                .map_err(RunBlock::State)?;
        }
        Ok(())
    }
}
