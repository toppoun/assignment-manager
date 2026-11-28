mod approval;
mod settings;
#[cfg(test)]
mod tests;

use std::{
    collections::BTreeMap,
    io::{self, IsTerminal},
    path::Path,
};

use assignment_manager::{
    notion::NotionClient,
    todoist::TodoistClient,
    todoist_sync::{
        PlanAction, SyncPlan, UpdateFields,
        apply::{
            self, ApplyInput, ApplyReport, OperationStatus, PlanHash, Preview, RecoveryDecision,
            RunBlock, RunStatus,
        },
        state::{IntentOperation, StateError, StateStore},
    },
};
use serde_json::{Value, json};

use self::{approval::ApprovalStatus, settings::Settings};
use super::{config::ConfigError, credentials};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action {
    Initialize,
    Status,
    DryRun { detail: bool },
    Enable,
    Disable,
    Apply(PlanHash),
    RegisterToken,
    RegisterReader,
}

impl Action {
    pub fn parse(words: &[&str]) -> Option<Self> {
        let words = words.strip_suffix(&["--json"]).unwrap_or(words);
        Some(match words {
            ["--initialize"] => Self::Initialize,
            ["--status"] => Self::Status,
            ["--dry-run"] => Self::DryRun { detail: false },
            ["--dry-run", "--show-plan"] => Self::DryRun { detail: true },
            ["--enable-writes"] => Self::Enable,
            ["--disable-writes"] => Self::Disable,
            ["--apply", "--expect-plan-hash", hash] => Self::Apply(PlanHash::parse(hash)?),
            ["--set-notion-reader"] => Self::RegisterReader,
            _ => return None,
        })
    }
}

type Response = (u8, Value);

#[derive(Debug)]
struct Failure {
    status: &'static str,
    code: &'static str,
    exit: u8,
}

impl Failure {
    fn failed(code: &'static str) -> Self {
        Self {
            status: "failed",
            code,
            exit: 1,
        }
    }

    fn blocked(code: &'static str) -> Self {
        Self {
            status: "blocked",
            code,
            exit: 2,
        }
    }

    fn state(error: StateError) -> Self {
        match error {
            StateError::Busy => Self {
                status: "busy",
                code: "target_busy",
                exit: 4,
            },
            StateError::MissingDatabase => Self::blocked("state_missing"),
            StateError::AlreadyInitialized => Self::blocked("already_initialized"),
            StateError::ScopeMismatch => Self::blocked("scope_mismatch"),
            StateError::UnsupportedVersion => Self::blocked("state_version_unsupported"),
            StateError::InvalidDatabase => Self::failed("state_invalid"),
            _ => Self::failed("state_unavailable"),
        }
    }

    fn block(block: &RunBlock) -> Self {
        match block {
            RunBlock::State(error) => Self::state(*error),
            RunBlock::ScopeMismatch => Self::blocked("scope_mismatch"),
            RunBlock::IneligibleProject => Self::blocked("ineligible_project"),
            RunBlock::ApprovalDenied => Self::blocked("approval_denied"),
            RunBlock::PlanHashMismatch => Self::blocked("plan_hash_mismatch"),
            RunBlock::PlanChanged => Self::blocked("plan_changed"),
            RunBlock::Limits(_) => Self::blocked("limits_exceeded"),
            RunBlock::Notion(_) => Self::failed("notion_read_failed"),
            RunBlock::Todoist(_) => Self::failed("todoist_read_failed"),
            RunBlock::Plan(_) => Self::failed("plan_unavailable"),
            RunBlock::PlanEncoding => Self::failed("plan_encoding_failed"),
            RunBlock::Entropy => Self::failed("uuid_generation_failed"),
            RunBlock::OperationNeedsRecovery => Self::failed("operation_needs_recovery"),
        }
    }

    fn response(self) -> Response {
        (
            self.exit,
            json!({"version":1,"status":self.status,"error":self.code,"plan_hash":null}),
        )
    }
}

struct Clients {
    notion: NotionClient,
    todoist: TodoistClient,
}

impl Clients {
    fn load(config: &Settings) -> Result<Self, Failure> {
        Ok(Self {
            notion: credentials::notion_client(&config.target.notion_data_source_id)
                .map_err(|error| Failure::blocked(error.code()))?,
            todoist: credentials::todoist_client(&config.target)
                .map_err(|error| Failure::blocked(error.code()))?,
        })
    }

    fn input<'a>(&'a self, config: &'a Settings) -> ApplyInput<'a> {
        ApplyInput {
            notion: &self.notion,
            notion_target: &config.notion,
            notion_properties: &config.properties,
            todoist: &self.todoist,
            state_directory: &config.directory,
            target: &config.target,
            settings: &config.mapping,
            limits: config.limits,
        }
    }
}

pub(super) fn run_cli(action: Action, path: &Path) -> u8 {
    let result = Settings::read(path)
        .map_err(|error| {
            Failure::blocked(match error {
                ConfigError::Missing => "configuration_missing",
                ConfigError::Invalid => "configuration_invalid",
                ConfigError::Unreadable => "configuration_unreadable",
            })
        })
        .and_then(|config| match action {
            Action::RegisterToken | Action::RegisterReader => {
                let result = if action == Action::RegisterToken {
                    credentials::register_todoist(&config.target)
                } else {
                    credentials::register_todoist_reader(&config.target.notion_data_source_id)
                };
                result.map_err(|error| Failure::blocked(error.code()))?;
                Ok((
                    0,
                    json!({"version":1,"status":"credential_stored","target":config.target}),
                ))
            }
            _ => run(action, &config, Clients::load, confirm_writes),
        });
    let (exit, output) = result.unwrap_or_else(Failure::response);
    println!("{output}");
    exit
}

fn run(
    action: Action,
    config: &Settings,
    clients: impl FnOnce(&Settings) -> Result<Clients, Failure>,
    confirm: impl FnOnce(&Settings) -> bool,
) -> Result<Response, Failure> {
    let read =
        || StateStore::open_read_only(&config.directory, &config.target).map_err(Failure::state);
    let writer =
        || StateStore::open_writer(&config.directory, &config.target).map_err(Failure::state);
    match action {
        Action::Initialize => {
            match StateStore::open_read_only(&config.directory, &config.target) {
                Ok(_) => return Err(Failure::blocked("already_initialized")),
                Err(StateError::MissingDatabase) => {}
                Err(error) => return Err(Failure::state(error)),
            }
            if approval::status(config)? != ApprovalStatus::Missing {
                return Err(Failure::blocked("stale_approval_at_initialization"));
            }
            apply::verify_target(&clients(config)?.input(config))
                .map_err(|block| Failure::block(&block))?;
            StateStore::initialize(&config.directory, &config.target).map_err(Failure::state)?;
            Ok((
                0,
                json!({"version":1,"status":"initialized","target":config.target,"write_approval":"missing"}),
            ))
        }
        Action::Status => {
            let store = read()?;
            let summary = store.summary().map_err(Failure::state)?;
            Ok((
                0,
                json!({
                    "version":1, "status":"ready", "database":"valid", "target":store.target(),
                    "bindings":summary.bindings, "pending":summary.pending(), "intents_by_state":summary.intents,
                    "write_approval":approval::status(config)?
                }),
            ))
        }
        Action::DryRun { detail } => {
            read()?;
            let preview = apply::preview(&clients(config)?.input(config))
                .map_err(|block| Failure::block(&block))?;
            Ok((0, preview_output(&preview, config, detail)))
        }
        Action::Enable => {
            let _writer = writer()?;
            apply::verify_target(&clients(config)?.input(config))
                .map_err(|block| Failure::block(&block))?;
            if !confirm(config) {
                return Err(Failure::blocked("confirmation_required"));
            }
            approval::enable(config)?;
            Ok((
                0,
                json!({"version":1,"status":"write_approval_enabled","target":config.target}),
            ))
        }
        Action::Disable => {
            let _writer = writer()?;
            approval::disable(config)?;
            Ok((
                0,
                json!({"version":1,"status":"write_approval_disabled","target":config.target}),
            ))
        }
        Action::Apply(hash) => {
            read()?;
            require_approval(config)?;
            let clients = clients(config)?;
            // Verify again while the apply library holds the same writer used to
            // enable/disable approval. The callback runs only after the hash gate.
            let mut approval_error = None;
            let report = apply::apply_reviewed(clients.input(config), &hash, |_, _| {
                approval_error = require_approval(config).err();
                approval_error.is_none()
            });
            Ok(apply_output(&report, approval_error.as_ref()))
        }
        Action::RegisterToken | Action::RegisterReader => {
            unreachable!("registration handled separately")
        }
    }
}

fn require_approval(config: &Settings) -> Result<(), Failure> {
    match approval::status(config)? {
        ApprovalStatus::Current => Ok(()),
        ApprovalStatus::Missing => Err(Failure::blocked("approval_missing")),
        ApprovalStatus::Stale => Err(Failure::blocked("approval_stale")),
    }
}

fn confirm_writes(config: &Settings) -> bool {
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return false;
    }
    eprintln!(
        "Enable Todoist item_add/item_update for Notion {} and Todoist {}/{}? Create limit {}, update limit {}, due clearing {}. Type ENABLE to confirm.",
        config.target.notion_data_source_id,
        config.target.todoist_account_id,
        config.target.todoist_project_id,
        config.limits.create,
        config.limits.update,
        if config.mapping.allow_due_clear {
            "allowed"
        } else {
            "disabled"
        },
    );
    let mut confirmation = String::new();
    io::stdin().read_line(&mut confirmation).is_ok() && confirmation.trim_end() == "ENABLE"
}

fn diagnostics(plan: &SyncPlan, preview: &Preview) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    let mut add = |value: Value| {
        let code = match value {
            Value::String(code) => Some(code),
            Value::Object(object) => object.into_iter().next().map(|(key, _)| key),
            _ => None,
        };
        if let Some(code) = code {
            *counts.entry(code).or_insert(0) += 1;
        }
    };
    for entry in &plan.entries {
        match &entry.action {
            PlanAction::Held(reason) => add(json!(reason)),
            PlanAction::Skipped(reason) => add(json!(reason)),
            _ => {}
        }
        for field in &entry.held_fields {
            add(json!(&field.reason));
        }
    }
    for operation in &preview.recovery {
        if let RecoveryDecision::Hold(reason) = operation.decision {
            add(json!(reason));
        }
    }
    counts
}

fn preview_output(preview: &Preview, config: &Settings, detail: bool) -> Value {
    let mut recovery = BTreeMap::new();
    for operation in &preview.recovery {
        *recovery.entry(operation.intent.state()).or_insert(0) += 1;
    }
    let mut output = json!({
        "version":1, "status":"preview", "target":preview.plan.target, "phase":preview.phase,
        "plan_hash":preview.hash, "plan_counts":preview.plan.counts, "limits":config.limits,
        "active_tasks":preview.active_tasks, "project_capacity":preview.project_capacity,
        "remaining_capacity":preview.project_capacity.saturating_sub(preview.active_tasks),
        "phase_limit_errors":preview.exceeded_limits,
        "new_plan_limit_errors":preview.plan.exceeded_limits,
        "pending_by_state":recovery, "diagnostics":diagnostics(&preview.plan, preview),
        "recovery_sends":preview.recovery.iter().filter(|row| matches!(row.decision, RecoveryDecision::Send(_))).count(),
        "recovery_readbacks":preview.recovery.iter().filter(|row| row.decision == RecoveryDecision::Readback).count(),
    });
    if detail {
        output["entries"] = json!(preview.plan.entries.iter().map(|entry| {
            let operation = match &entry.action {
                PlanAction::Create(fields) => json!({"create":create_fields(fields)}),
                PlanAction::Update(changes) => json!({"update":update_fields(changes)}),
                other => json!(other),
            };
            json!({"page_id":entry.page_id,"task_id":entry.task_id,"operation":operation,"held_fields":entry.held_fields})
        }).collect::<Vec<_>>());
        output["recovery"] = json!(preview.recovery.iter().map(|row| {
            let intent = &row.intent;
            let operation = match intent.operation() {
                IntentOperation::Create { temp_id, fields } => json!({"create":create_fields(fields),"temp_id":temp_id}),
                IntentOperation::Update { task_id, changes } => json!({"update":update_fields(changes),"task_id":task_id}),
            };
            json!({"page_id":intent.page_id(),"uuid":intent.uuid(),"state":intent.state(),
                   "decision":row.decision,"remote_task_id":intent.remote_task_id(),"operation":operation})
        }).collect::<Vec<_>>());
    }
    output
}

fn visible_text(value: &str) -> &str {
    if value.contains("://") || value.chars().any(char::is_control) {
        "[redacted]"
    } else {
        value
    }
}

fn create_fields(fields: &assignment_manager::todoist_sync::CreateFields) -> Value {
    json!({
        "content":visible_text(&fields.content), "due":fields.due, "priority":fields.priority,
        "labels":fields.labels.iter().map(|label| visible_text(label)).collect::<Vec<_>>(),
        "managed_description_line":managed_line(&fields.description)
    })
}

fn update_fields(changes: &UpdateFields) -> Value {
    json!({
        "content":changes.content.as_ref().map(|change| json!({"before":visible_text(&change.before),"after":visible_text(&change.after)})),
        "due":changes.due, "priority":changes.priority,
        "labels":changes.labels.as_ref().map(|change| json!({
            "before":change.value.before.iter().map(|label| visible_text(label)).collect::<Vec<_>>(),
            "after":change.value.after.iter().map(|label| visible_text(label)).collect::<Vec<_>>()
        })),
        "description":changes.description.as_ref().map(|change| json!({
            "managed_line_before":managed_line(&change.value.before),
            "managed_line_after":managed_line(&change.managed_line_after_confirmation),
            "manual_text_omitted":true
        })),
    })
}

fn managed_line(value: &str) -> Option<&str> {
    value.lines().find(|line| {
        const PREFIX: &str = "[Notionで開く](https://www.notion.so/";
        line.strip_prefix(PREFIX)
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(|id| {
                id.len() == 32
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
    })
}

fn apply_output(report: &ApplyReport, approval_error: Option<&Failure>) -> Response {
    let counts = report.counts();
    let failure = approval_error
        .map(|failure| (failure.status, failure.code, failure.exit))
        .or_else(|| {
            report
                .block
                .as_ref()
                .map(Failure::block)
                .map(|f| (f.status, f.code, f.exit))
        });
    let (status, exit) = if let Some((status, _, exit)) = failure
        && counts.sent == 0
        && counts.confirmed == 0
        && matches!(status, "blocked" | "busy")
    {
        (status, exit)
    } else {
        match report.status() {
            RunStatus::Succeeded => ("succeeded", 0),
            RunStatus::Unchanged => ("unchanged", 0),
            RunStatus::Blocked => ("blocked", 2),
            RunStatus::Partial => ("partial", 3),
            RunStatus::Busy => ("busy", 4),
            RunStatus::OutcomeUnknown => ("outcome_unknown", 5),
            RunStatus::NeedsReview => ("needs_review", 6),
            RunStatus::Failed => ("failed", 1),
        }
    };
    let mut operation_diagnostics = BTreeMap::new();
    for operation in &report.operations {
        let code = match operation.status {
            OperationStatus::Deferred(reason) => {
                json!(reason).as_str().unwrap_or("deferred").to_owned()
            }
            OperationStatus::ReadbackFailed(_) => "readback_failed".to_owned(),
            OperationStatus::ReadbackMismatch => "readback_mismatch".to_owned(),
            OperationStatus::StateFailed(_) => "state_save_failed".to_owned(),
            _ => continue,
        };
        *operation_diagnostics.entry(code).or_insert(0) += 1;
    }
    (
        exit,
        json!({
            "version":1, "status":status, "error":failure.map(|(_,code,_)| code),
            "repreview_required":report.repreview_required,
            "operation_diagnostics":operation_diagnostics,
            "counts":{
                "planned_create":report.planned_create, "planned_update":report.planned_update,
                "sent":counts.sent, "remote_succeeded":counts.remote_succeeded, "confirmed":counts.confirmed,
                "rejected":counts.rejected, "unknown":counts.unknown, "recovered":counts.recovered,
                "held":counts.held, "held_fields":report.held_fields,
            }
        }),
    )
}
