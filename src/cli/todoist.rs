mod approval;
mod settings;
#[cfg(test)]
mod tests;

use std::{
    collections::BTreeMap,
    io::{self, IsTerminal},
    path::{Path, PathBuf},
};

use assignment_manager::{
    RateLimit, RateLimitRecord,
    notion::{NotionClient, NotionCompletionWriter, NotionError},
    todoist::{TodoistClient, TodoistError},
    todoist_sync::{
        UpdateFields,
        apply::{self, ApplyInput, RunBlock},
        completion::API_VALIDATION_POLICY,
        integrated::{
            ApprovalScope, IntegratedAction, POLICY_VERSION, RECOVERY_APPROVAL_POLICY_VERSION,
            RecoveryOperation,
            execution::{
                FullObservationReport, FullObservationStop, IntegratedApplyInput,
                IntegratedApplyReport, IntegratedBlock, IntegratedPhase, IntegratedPlanHash,
                IntegratedPreview, IntegratedStatus, ObservationClass, apply_integrated_reviewed,
                observe_full, preview_integrated,
            },
        },
        state::{InspectedOperation, IntentOperation, RestoreStatus, StateError, StateStore},
    },
};
use serde_json::{Value, json};

use self::{approval::ApprovalStatus, settings::Settings};
use super::{config::ConfigError, credentials};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Action {
    Initialize,
    Migrate,
    BeginRestore(Option<PathBuf>),
    CancelRestore,
    Status,
    InspectIntent(String),
    DryRun {
        detail: bool,
    },
    FullObservation {
        detail: bool,
    },
    /// An apply or recovery with a hash of the previous plan version.
    UnsupportedPlanHash,
    Enable(ApprovalScope),
    Disable(Option<ApprovalScope>),
    Apply(IntegratedPlanHash),
    Recover(IntegratedPlanHash),
    RegisterToken,
    RegisterReader,
    RegisterWriter,
    Human(Box<Action>),
}

impl Action {
    pub fn parse(words: &[&str]) -> Option<Self> {
        let human = words.ends_with(&["--human"]);
        let words = words
            .strip_suffix(&["--json"])
            .or_else(|| words.strip_suffix(&["--human"]))
            .unwrap_or(words);
        let action = match words {
            ["--initialize"] => Self::Initialize,
            ["--migrate-state"] => Self::Migrate,
            ["--begin-restore"] => Self::BeginRestore(None),
            ["--cancel-restore"] => Self::CancelRestore,
            ["--begin-restore", "--from", path] if !path.is_empty() => {
                Self::BeginRestore(Some(PathBuf::from(path)))
            }
            ["--status"] => Self::Status,
            ["--status", "--intent", uuid] => Self::InspectIntent((*uuid).into()),
            ["--dry-run"] => Self::DryRun { detail: false },
            ["--dry-run", "--show-plan"] | ["--show-plan"] => Self::DryRun { detail: true },
            ["--enable-writes"] => Self::Enable(ApprovalScope::MetadataWrite),
            ["--enable-writes", "--scope", scope] => Self::Enable(parse_scope(scope)?),
            ["--disable-writes"] => Self::Disable(None),
            ["--disable-writes", "--scope", scope] => Self::Disable(Some(parse_scope(scope)?)),
            ["--full-observation"] => Self::FullObservation { detail: false },
            ["--full-observation", "--show-plan"] => Self::FullObservation { detail: true },
            ["--apply" | "--recover", "--expect-plan-hash", hash]
                if IntegratedPlanHash::is_superseded(hash) =>
            {
                Self::UnsupportedPlanHash
            }
            ["--apply", "--expect-plan-hash", hash] => {
                Self::Apply(IntegratedPlanHash::parse(hash)?)
            }
            ["--recover", "--expect-plan-hash", hash] => {
                Self::Recover(IntegratedPlanHash::parse(hash)?)
            }
            ["--set-notion-reader"] => Self::RegisterReader,
            ["--set-notion-completion-writer"] => Self::RegisterWriter,
            _ => return None,
        };
        Some(if human {
            Self::Human(Box::new(action))
        } else {
            action
        })
    }
}

fn parse_scope(value: &str) -> Option<ApprovalScope> {
    Some(match value {
        "metadata" => ApprovalScope::MetadataWrite,
        "complete-todoist" => ApprovalScope::CompleteTodoist,
        "complete-notion" => ApprovalScope::CompleteNotion,
        "recover-metadata" => ApprovalScope::MetadataRecovery,
        "recover-todoist" => ApprovalScope::TodoistCompletionRecovery,
        "recover-notion" => ApprovalScope::NotionCompletionRecovery,
        _ => return None,
    })
}

fn needs_writer(scope: ApprovalScope) -> bool {
    matches!(
        scope,
        ApprovalScope::CompleteNotion | ApprovalScope::NotionCompletionRecovery
    )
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

    fn review(code: &'static str) -> Self {
        Self {
            status: "needs_review",
            code,
            exit: 6,
        }
    }

    fn state(error: StateError) -> Self {
        match error {
            StateError::Busy => Self {
                status: "busy",
                code: "target_busy",
                exit: 4,
            },
            StateError::RestorePending => Self::blocked("restore_pending"),
            StateError::RestoreStopInvalid => Self::blocked("restore_stop_invalid"),
            StateError::RestoreStopScopeMismatch => Self::blocked("restore_stop_scope_mismatch"),
            StateError::RestoreStopSaveFailed => Self::failed("restore_stop_save_failed"),
            StateError::RestoreSidecarPresent => Self::blocked("restore_sidecar_present"),
            StateError::NoRestoreStop => Self::blocked("restore_not_started"),
            StateError::RestoreOriginalMissing => Self::blocked("restore_original_missing"),
            StateError::RestoreOriginalUnverified => Self::blocked("restore_original_unverified"),
            StateError::RestoreApprovalRevokeFailed => {
                Self::failed("restore_approval_revoke_failed")
            }
            StateError::RestoreStopReleaseFailed => Self::failed("restore_stop_release_failed"),
            StateError::MissingDatabase => Self::blocked("state_missing"),
            StateError::JournalRecoveryRequired => Self::blocked("state_journal_recovery_required"),
            StateError::AlreadyInitialized => Self::blocked("already_initialized"),
            StateError::MigrationRequired => Self::blocked("state_migration_required"),
            StateError::ScopeMismatch => Self::blocked("scope_mismatch"),
            StateError::UnsupportedVersion => Self::blocked("state_version_unsupported"),
            StateError::InvalidDatabase => Self::failed("state_invalid"),
            _ => Self::failed("state_unavailable"),
        }
    }

    fn notion(error: NotionError) -> Self {
        match error {
            NotionError::CredentialMismatch => Self::blocked("notion_credential_mismatch"),
            NotionError::RateLimited => Self::blocked("notion_rate_limited"),
            NotionError::RequestBlocked => Self::blocked("notion_request_blocked"),
            _ => Self::failed("notion_read_failed"),
        }
    }

    fn todoist(error: TodoistError) -> Self {
        match error {
            TodoistError::RateLimited => Self::blocked("todoist_rate_limited"),
            _ => Self::failed("todoist_read_failed"),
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
            RunBlock::Notion(error) => Self::notion(*error),
            RunBlock::Todoist(error) => Self::todoist(*error),
            RunBlock::Plan(_) => Self::failed("plan_unavailable"),
            RunBlock::PlanEncoding => Self::failed("plan_encoding_failed"),
            RunBlock::Entropy => Self::failed("uuid_generation_failed"),
            RunBlock::OperationNeedsRecovery => Self::failed("operation_needs_recovery"),
        }
    }

    fn integrated(block: &IntegratedBlock) -> Self {
        use assignment_manager::todoist_sync::completion::CompletionApplyError;

        match block {
            IntegratedBlock::State(error) => Self::state(*error),
            IntegratedBlock::Metadata(block) => Self::block(block),
            IntegratedBlock::Notion(error) => Self::notion(*error),
            IntegratedBlock::Plan(_) => Self::failed("plan_unavailable"),
            IntegratedBlock::Encoding => Self::failed("plan_encoding_failed"),
            IntegratedBlock::PlanChanged => Self::blocked("plan_hash_mismatch"),
            IntegratedBlock::ApprovalMissing(_) => Self::blocked("approval_missing"),
            IntegratedBlock::ApprovalDenied => Self::blocked("approval_denied"),
            IntegratedBlock::Limits => Self::blocked("limits_exceeded"),
            IntegratedBlock::NotionWriterMissing => {
                Self::blocked("notion_completion_writer_missing")
            }
            IntegratedBlock::RecoveryHeld => Self::review("recovery_held"),
            IntegratedBlock::InvalidSettings => Self::blocked("configuration_invalid"),
            IntegratedBlock::OperationUnconfirmed => Self::failed("operation_unconfirmed"),
            IntegratedBlock::Completion(error) => match error {
                CompletionApplyError::State(error) => Self::state(*error),
                CompletionApplyError::Notion(error) => Self::notion(*error),
                CompletionApplyError::Todoist(TodoistError::RateLimited) => {
                    Self::todoist(TodoistError::RateLimited)
                }
                CompletionApplyError::ScopeMismatch => Self::blocked("scope_mismatch"),
                CompletionApplyError::IneligibleProject => Self::blocked("ineligible_project"),
                CompletionApplyError::Changed
                | CompletionApplyError::ApprovalMismatch
                | CompletionApplyError::ApprovalDenied => Self::blocked("plan_changed"),
                _ => Self::failed("completion_unconfirmed"),
            },
        }
    }

    fn response(self) -> Response {
        (
            self.exit,
            json!({"version":2,"status":self.status,"error":self.code,"plan_hash":null}),
        )
    }
}

struct Clients {
    notion: NotionClient,
    todoist: TodoistClient,
}

/// The rate limit records of every client one command used.
#[derive(Default)]
struct RateLimits {
    todoist: Vec<RateLimitRecord>,
    notion: Vec<RateLimitRecord>,
}

impl RateLimits {
    fn watch(&mut self, clients: &Clients) {
        self.todoist.push(clients.todoist.rate_limit_record());
        self.watch_notion(&clients.notion);
    }

    fn watch_notion(&mut self, client: &NotionClient) {
        self.notion.push(client.rate_limit_record());
    }

    /// One row per limited service: its name, reason and requested delay.
    fn rows(&self) -> Vec<(&'static str, &'static str, Option<u64>)> {
        [
            (
                "todoist",
                ["todoist_rate_limited", "todoist_rate_limited"],
                &self.todoist,
            ),
            (
                "notion",
                ["notion_rate_limited", "notion_request_blocked"],
                &self.notion,
            ),
        ]
        .into_iter()
        .filter_map(|(service, [limited, blocked], records)| {
            let found: Vec<RateLimit> = records.iter().filter_map(RateLimitRecord::get).collect();
            if found.is_empty() {
                return None;
            }
            let reason = if found.iter().any(|limit| limit.blocked) {
                blocked
            } else {
                limited
            };
            // Round up: waiting less than asked would be too early.
            let seconds = found
                .iter()
                .filter_map(|limit| limit.retry_after)
                .max()
                .map(|delay| delay.as_secs() + u64::from(delay.subsec_nanos() != 0));
            Some((service, reason, seconds))
        })
        .collect()
    }

    /// Add the limits to an output. The top level fields always describe the one
    /// service they name; with two services they are left to `rate_limits`.
    fn annotate(&self, output: &mut Value) {
        let rows = self.rows();
        let (service, reason, seconds) = match rows.as_slice() {
            [] => return,
            [(service, reason, seconds)] => (*service, Some(*reason), *seconds),
            _ => ("multiple", None, None),
        };
        output["rate_limited_service"] = json!(service);
        output["rate_limit_reason"] = json!(reason);
        output["retry_after_seconds"] = json!(seconds);
        output["rate_limits"] = json!(
            rows.iter()
                .map(|(service, reason, seconds)| json!({
                    "service":service,"reason":reason,"retry_after_seconds":seconds
                }))
                .collect::<Vec<_>>()
        );
    }
}

impl Clients {
    fn load(config: &Settings) -> Result<Self, Failure> {
        reader_bot(config)?;
        Ok(Self {
            notion: credentials::notion_client(&config.target.notion_data_source_id)
                .map_err(|error| Failure::blocked(error.code()))?,
            todoist: credentials::todoist_client(&config.target)
                .map_err(|error| Failure::blocked(error.code()))?,
        })
    }

    fn read_input<'a>(&'a self, config: &'a Settings) -> ApplyInput<'a> {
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

    fn input<'a>(
        &'a self,
        config: &'a Settings,
        writer: Option<&'a NotionCompletionWriter<'a>>,
    ) -> Result<IntegratedApplyInput<'a>, Failure> {
        let policy = config
            .review_policy()
            .ok_or_else(|| Failure::blocked("notion_reader_identity_required"))?;
        Ok(IntegratedApplyInput {
            metadata: self.read_input(config),
            notion_writer: writer,
            safety: None,
            completion_limits: config.completion_limits,
            review_policy: Some(policy),
            budget: config.budget,
        })
    }

    fn verify_target(&self, config: &Settings) -> Result<(), Failure> {
        self.notion
            .verify_workspace_bot(reader_bot(config)?)
            .map_err(Failure::notion)?;
        let parent = apply::verify_target_parent(&self.read_input(config))
            .map_err(|block| Failure::block(&block))?;
        if config
            .completion_writer
            .as_ref()
            .is_some_and(|writer| writer.parent_database_id != parent)
        {
            return Err(Failure::blocked("scope_mismatch"));
        }
        Ok(())
    }
}

fn reader_bot(config: &Settings) -> Result<&str, Failure> {
    config
        .reader_bot_id
        .as_deref()
        .ok_or_else(|| Failure::blocked("notion_reader_identity_required"))
}

fn load_notion_writer(config: &Settings) -> Result<NotionClient, Failure> {
    credentials::todoist_notion_writer(&config.target).map_err(|error| {
        if error == credentials::CredentialStatus::Missing {
            Failure::blocked("notion_completion_writer_missing")
        } else {
            Failure::blocked(error.code())
        }
    })
}

fn make_writer<'a>(
    config: &Settings,
    client: &'a NotionClient,
) -> Result<NotionCompletionWriter<'a>, Failure> {
    let target = config
        .completion_writer
        .clone()
        .ok_or_else(|| Failure::blocked("notion_completion_writer_not_configured"))?;
    NotionCompletionWriter::new(client, target).map_err(Failure::notion)
}

pub(super) fn run_cli(action: Action, path: &Path) -> u8 {
    let (action, human) = match action {
        Action::Human(action) => (*action, true),
        action => (action, false),
    };
    let result = Settings::read(path)
        .map_err(|error| {
            Failure::blocked(match error {
                ConfigError::Missing => "configuration_missing",
                ConfigError::Invalid => "configuration_invalid",
                ConfigError::Unreadable => "configuration_unreadable",
            })
        })
        .and_then(|config| match action {
            Action::RegisterToken | Action::RegisterReader | Action::RegisterWriter => {
                let result = match action {
                    Action::RegisterToken => credentials::register_todoist(&config.target),
                    Action::RegisterReader => credentials::register_todoist_reader(
                        &config.target.notion_data_source_id,
                        reader_bot(&config)?,
                    ),
                    Action::RegisterWriter => credentials::register_todoist_notion_writer(
                        &config.target,
                        config.completion_writer.as_ref().ok_or_else(|| {
                            Failure::blocked("notion_completion_writer_not_configured")
                        })?,
                    ),
                    _ => unreachable!(),
                };
                result.map_err(|error| Failure::blocked(error.code()))?;
                Ok((
                    0,
                    json!({"version":2,"status":"credential_stored","target":config.target}),
                ))
            }
            _ => run(
                action,
                &config,
                Clients::load,
                load_notion_writer,
                confirm_writes,
            ),
        });
    let (exit, output) = result.unwrap_or_else(Failure::response);
    if human {
        println!("{output:#}");
    } else {
        println!("{output}");
    }
    exit
}

fn run(
    action: Action,
    config: &Settings,
    clients: impl FnOnce(&Settings) -> Result<Clients, Failure>,
    writer_client: impl FnOnce(&Settings) -> Result<NotionClient, Failure>,
    confirm: impl FnOnce(&Settings, ApprovalScope) -> bool,
) -> Result<Response, Failure> {
    if matches!(
        action,
        Action::Initialize
            | Action::Migrate
            | Action::Enable(_)
            | Action::Apply(_)
            | Action::Recover(_)
    ) {
        StateStore::check_restore_stop(&config.directory, &config.target)
            .map_err(Failure::state)?;
    }
    let show_stop = matches!(
        action,
        Action::Status
            | Action::InspectIntent(_)
            | Action::DryRun { .. }
            | Action::FullObservation { .. }
            | Action::BeginRestore(_)
            | Action::CancelRestore
            | Action::Disable(_)
    );
    let mut limits = RateLimits::default();
    let result = run_action(action, config, clients, writer_client, confirm, &mut limits);
    let result = if limits.rows().is_empty() {
        result
    } else {
        let (exit, mut output) = result.unwrap_or_else(Failure::response);
        limits.annotate(&mut output);
        Ok((exit, output))
    };
    if show_stop {
        let reason = match StateStore::restore_status(&config.directory, &config.target) {
            RestoreStatus::Clear => return result,
            RestoreStatus::Pending => "restore_pending",
            RestoreStatus::Invalid => "restore_stop_invalid",
            RestoreStatus::ScopeMismatch => "restore_stop_scope_mismatch",
        };
        let (exit, mut output) = result.unwrap_or_else(Failure::response);
        output["restore_stop"] = json!(reason);
        output["can_apply"] = json!(false);
        return Ok((exit, output));
    }
    result
}

fn run_action(
    action: Action,
    config: &Settings,
    clients: impl FnOnce(&Settings) -> Result<Clients, Failure>,
    writer_client: impl FnOnce(&Settings) -> Result<NotionClient, Failure>,
    confirm: impl FnOnce(&Settings, ApprovalScope) -> bool,
    limits: &mut RateLimits,
) -> Result<Response, Failure> {
    let open_read_only = || StateStore::open_read_only(&config.directory, &config.target);
    let read = || open_read_only().map_err(Failure::state);
    let writer =
        || StateStore::open_writer(&config.directory, &config.target).map_err(Failure::state);
    match action {
        Action::Initialize => {
            match read() {
                Ok(_) => return Err(Failure::blocked("already_initialized")),
                Err(error) if error.code == "state_missing" => {}
                Err(error) => return Err(error),
            }
            if approval::any_file(config)? {
                return Err(Failure::blocked("stale_approval_at_initialization"));
            }
            let clients = clients(config)?;
            limits.watch(&clients);
            clients.verify_target(config)?;
            StateStore::initialize(&config.directory, &config.target).map_err(Failure::state)?;
            Ok((
                0,
                json!({"version":2,"status":"initialized","schema_version":2,"target":config.target,"write_approval":"missing"}),
            ))
        }
        Action::Migrate => {
            let before = StateStore::inspect_version(&config.directory, &config.target)
                .map_err(Failure::state)?;
            eprintln!(
                "Todoist state migration {}",
                json!({
                    "target":config.target, "state_directory":config.directory, "schema_before":before,
                })
            );
            StateStore::migrate(&config.directory, &config.target).map_err(Failure::state)?;
            let store = read()?;
            let summary = store.summary().map_err(Failure::state)?;
            Ok((
                0,
                json!({"version":2,"status":if before == 1 { "migrated" } else { "already_current" },
                "target":store.target(),"state_directory":config.directory,
                "schema_before":before,"schema_version":2,"bindings":summary.bindings,
                "pending":summary.pending(),"legacy_approval_ignored":approval::legacy_exists(config)?}),
            ))
        }
        Action::BeginRestore(source) => {
            let guard = StateStore::begin_restore(&config.directory, &config.target)
                .map_err(Failure::state)?;
            approval::revoke_for_restore(config)?;
            if let Some(source) = &source {
                let path = std::path::absolute(source)
                    .map_err(|_| Failure::blocked("restore_source_invalid"))?;
                guard.install_backup(&path).map_err(|error| match error {
                    StateError::InvalidInput => Failure::blocked("restore_source_invalid"),
                    error => Failure::state(error),
                })?;
            } else {
                guard.preserve_original().map_err(Failure::state)?;
            }
            Ok((
                0,
                json!({"version":2,"status":"restore_pending","target":config.target,
                    "database_replaced":source.is_some(),"can_apply":false}),
            ))
        }
        Action::CancelRestore => {
            StateStore::cancel_restore(&config.directory, &config.target)
                .map_err(Failure::state)?;
            Ok((
                0,
                json!({"version":2,"status":"restore_cancelled","target":config.target,
                    "can_apply":false,"repreview_required":true}),
            ))
        }
        Action::Status => {
            let store = match read() {
                Ok(store) => store,
                Err(error) if error.code == "state_migration_required" => {
                    return Ok((
                        2,
                        json!({"version":2,"status":"blocked","error":error.code,
                        "schema_version":1,"target":config.target,"state_directory":config.directory}),
                    ));
                }
                Err(error) => return Err(error),
            };
            let summary = store.summary().map_err(Failure::state)?;
            let approvals = approval::status(config)?;
            Ok((
                0,
                json!({
                    "version":2,"status":"ready","database":"valid","schema_version":2,"target":store.target(),
                    "bindings":summary.bindings,"pending":summary.pending(),"intents_by_state":summary.intents,
                    "write_approval":approvals[&ApprovalScope::MetadataWrite],"approvals":approvals,
                    "legacy_approval_ignored":approval::legacy_exists(config)?,"directions":config.directions,
                    "budget":config.budget,
                    "completion_api_validation":API_VALIDATION_POLICY,
                }),
            ))
        }
        Action::InspectIntent(uuid) => {
            let intent = StateStore::inspect_intent(
                &config.directory,
                &config.target,
                &uuid,
                chrono::Utc::now(),
            )
            .map_err(|error| match error {
                StateError::InvalidInput => Failure::blocked("intent_uuid_invalid"),
                StateError::IntentNotFound => Failure::blocked("intent_not_found"),
                error => Failure::state(error),
            })?;
            let scope = match intent.operation {
                InspectedOperation::MetadataCreate | InspectedOperation::MetadataUpdate => {
                    ApprovalScope::MetadataRecovery
                }
                InspectedOperation::CompleteTodoist => ApprovalScope::TodoistCompletionRecovery,
                InspectedOperation::CompleteNotion => ApprovalScope::NotionCompletionRecovery,
            };
            let approvals = approval::status(config)?;
            Ok((
                0,
                json!({
                    "version":2,"status":"intent","schema_version":2,"target":config.target,
                    "intent":intent,"receipt_saved":intent.remote_success_at.is_some(),
                    "recovery_scope":scope,"recovery_approval":approvals[&scope],
                    "direction_enabled":config.directions.allows(scope),
                    "write_policy":POLICY_VERSION,"recovery_policy":RECOVERY_APPROVAL_POLICY_VERSION,
                }),
            ))
        }
        Action::DryRun { detail } => {
            read()?;
            reader_bot(config)?;
            let clients = clients(config)?;
            limits.watch(&clients);
            let initial = preview_integrated(clients.input(config, None)?)
                .map_err(|block| Failure::integrated(&block))?;
            let (preview, writer_error) = if initial.needs_notion_writer() {
                match writer_client(config).and_then(|client| {
                    limits.watch_notion(&client);
                    let writer = make_writer(config, &client)?;
                    preview_integrated(clients.input(config, Some(&writer))?)
                        .map_err(|block| Failure::integrated(&block))
                }) {
                    Ok(verified) => (verified, None),
                    // A rate limit ends the command: no plan of an interrupted
                    // preview is offered.
                    Err(error) if !limits.rows().is_empty() => return Err(error),
                    Err(error) => (initial, Some(error.code)),
                }
            } else {
                (initial, None)
            };
            Ok((0, preview_output(&preview, config, detail, writer_error)?))
        }
        Action::FullObservation { detail } => {
            read()?;
            reader_bot(config)?;
            let clients = clients(config)?;
            limits.watch(&clients);
            let report = observe_full(clients.input(config, None)?, config.full_observation)
                .map_err(|block| Failure::integrated(&block))?;
            Ok(full_observation_output(&report, config, detail))
        }
        Action::UnsupportedPlanHash => Err(Failure::blocked("plan_hash_version_unsupported")),
        Action::Enable(scope) => {
            let writer = writer()?;
            if !config.directions.allows(scope) {
                return Err(Failure::blocked("approval_scope_disabled"));
            }
            reader_bot(config)?;
            let clients = clients(config)?;
            limits.watch(&clients);
            clients.verify_target(config)?;
            if needs_writer(scope) {
                let client = writer_client(config)?;
                limits.watch_notion(&client);
                make_writer(config, &client)?
                    .verify_identity()
                    .map_err(Failure::notion)?;
            }
            if !confirm(config, scope) {
                return Err(Failure::blocked("confirmation_required"));
            }
            approval::enable(config, &writer, scope)?;
            Ok((
                0,
                json!({"version":2,"status":"write_approval_enabled","target":config.target,"scope":scope}),
            ))
        }
        Action::Disable(scope) => {
            StateStore::with_approval_revocation(&config.directory, &config.target, || {
                approval::disable(config, scope)
            })
            .map_err(Failure::state)??;
            Ok((
                0,
                json!({"version":2,"status":"write_approval_disabled","target":config.target,"scope":scope}),
            ))
        }
        Action::Apply(ref hash) | Action::Recover(ref hash) => {
            match open_read_only() {
                Ok(_) => {}
                Err(StateError::JournalRecoveryRequired) => {
                    // SQLite rolls back under the Writer lock before any remote access.
                    // The regular apply path takes the lock again to review and execute.
                    let recovered = StateStore::open_writer(&config.directory, &config.target)
                        .map_err(|error| match error {
                            StateError::Io
                            | StateError::Database
                            | StateError::JournalRecoveryRequired => {
                                Failure::failed("state_journal_recovery_failed")
                            }
                            _ => Failure::state(error),
                        })?;
                    drop(recovered);
                }
                Err(error) => return Err(Failure::state(error)),
            }
            reader_bot(config)?;
            let clients = clients(config)?;
            limits.watch(&clients);
            let writer_client = if config.directions.to_notion {
                let initial = preview_integrated(clients.input(config, None)?)
                    .map_err(|block| Failure::integrated(&block))?;
                initial
                    .needs_notion_writer()
                    .then(|| writer_client(config))
                    .transpose()?
            } else {
                None
            };
            if let Some(client) = &writer_client {
                limits.watch_notion(client);
            }
            let notion_writer = writer_client
                .as_ref()
                .map(|client| make_writer(config, client))
                .transpose()?;
            let mut gate_error = None;
            let report = apply_integrated_reviewed(
                clients.input(config, notion_writer.as_ref())?,
                hash,
                |_, preview| {
                    if matches!(action, Action::Recover(_))
                        && preview.phase != IntegratedPhase::Recovery
                    {
                        gate_error = Some(Failure::blocked("recovery_phase_required"));
                        return None;
                    }
                    match approval::status(config) {
                        Ok(approvals) => {
                            let scopes = approval::authorized(&approvals);
                            if preview
                                .required_scopes
                                .iter()
                                .any(|scope| approvals[scope] == ApprovalStatus::Stale)
                            {
                                gate_error = Some(Failure::blocked("approval_stale"));
                            }
                            Some(scopes)
                        }
                        Err(error) => {
                            gate_error = Some(error);
                            None
                        }
                    }
                },
            );
            Ok(apply_output(&report, gate_error.as_ref()))
        }
        Action::RegisterToken
        | Action::RegisterReader
        | Action::RegisterWriter
        | Action::Human(_) => {
            unreachable!("handled by the CLI before dispatch")
        }
    }
}

fn confirm_writes(config: &Settings, scope: ApprovalScope) -> bool {
    if !scope.is_recovery() {
        eprintln!(
            "This approval includes independently verified writes while unresolved intents are isolated."
        );
    }
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return false;
    }
    eprintln!(
        "Enable {:?} for Notion {} (Reader {}, Completion Writer {}) and Todoist {}/{}? Limits create {}, update {}, complete Todoist {}, complete Notion {}. Budget {}. Due clearing {}. Type ENABLE to confirm.",
        scope,
        config.target.notion_data_source_id,
        config.reader_bot_id.as_deref().unwrap_or("unconfigured"),
        config
            .completion_writer
            .as_ref()
            .map_or("unconfigured", |writer| writer.writer_bot_id.as_str()),
        config.target.todoist_account_id,
        config.target.todoist_project_id,
        config.limits.create,
        config.limits.update,
        config.completion_limits.to_todoist,
        config.completion_limits.to_notion,
        serde_json::to_string(&config.budget).unwrap_or_default(),
        if config.mapping.allow_due_clear {
            "allowed"
        } else {
            "disabled"
        },
    );
    let mut confirmation = String::new();
    io::stdin().read_line(&mut confirmation).is_ok() && confirmation.trim_end() == "ENABLE"
}

fn preview_output(
    preview: &IntegratedPreview,
    config: &Settings,
    detail: bool,
    writer_error: Option<&str>,
) -> Result<Value, Failure> {
    let approvals = approval::status(config)?;
    let missing: Vec<_> = preview
        .required_scopes
        .iter()
        .filter(|scope| approvals[scope] != ApprovalStatus::Current)
        .collect();
    let mut counts = BTreeMap::<&str, usize>::from([
        ("create", 0),
        ("update", 0),
        ("complete_todoist", 0),
        ("complete_notion", 0),
        ("initialize_baseline", 0),
        ("update_baseline", 0),
        ("recover", 0),
        ("unchanged", 0),
        ("skipped", 0),
        ("held", 0),
        ("held_fields", 0),
        ("dormant", 0),
        ("deferred", 0),
    ]);
    let mut pending = BTreeMap::new();
    let mut baselines = BTreeMap::new();
    let mut held = Vec::new();
    let mut deferred = Vec::new();
    for entry in &preview.plan.entries {
        let kind = match &entry.action {
            IntegratedAction::CreateTodoist(_) => "create",
            IntegratedAction::UpdateTodoist(_) => "update",
            IntegratedAction::CompleteTodoist(_) => "complete_todoist",
            IntegratedAction::CompleteNotion { .. } => "complete_notion",
            IntegratedAction::InitializeBaseline(_) => "initialize_baseline",
            IntegratedAction::UpdateBaseline(_) => "update_baseline",
            IntegratedAction::Recover(intent) => {
                *pending.entry(intent.state).or_insert(0) += 1;
                "recover"
            }
            IntegratedAction::Unchanged => "unchanged",
            IntegratedAction::Skipped(_) => "skipped",
            IntegratedAction::Held(reason) => {
                held.push(json!({"page_id":entry.page_id,"reason":reason}));
                "held"
            }
            IntegratedAction::Dormant => "dormant",
            IntegratedAction::Deferred(deferral) => {
                deferred.push(
                    json!({"page_id":entry.page_id,"kind":deferral.kind,"reason":deferral.reason}),
                );
                "deferred"
            }
        };
        *counts.entry(kind).or_insert(0) += 1;
        *counts.entry("held_fields").or_insert(0) += entry.held_fields.len();
        let baseline = match entry.baseline.as_ref().map(|baseline| baseline.state) {
            Some(assignment_manager::todoist_sync::completion::CompletionState::Complete) => {
                "complete"
            }
            Some(assignment_manager::todoist_sync::completion::CompletionState::Incomplete) => {
                "incomplete"
            }
            None if entry.task_id.is_some() => "missing",
            None => continue,
        };
        *baselines.entry(baseline).or_insert(0) += 1;
    }
    let dormancy = &preview.plan.dormancy;
    let mut output = json!({
        "dormancy":{
            "enabled":dormancy.enabled,"meaning":"休止（今回未観測）",
            "disabled_reasons":dormancy.blockers,
            "completion_candidate_pages":dormancy.candidate_pages,
        },
        "version":2,"status":"preview","target":preview.plan.target,"phase":preview.phase,
        "plan_hash":preview.hash.as_str(),"plan_counts":counts,"limits":preview.plan.limits,"directions":config.directions,
        "active_tasks":preview.plan.active_tasks,"project_capacity":preview.plan.project_capacity,
        "remaining_capacity":preview.plan.project_capacity.saturating_sub(preview.plan.active_tasks),
        "metadata_limit_errors":preview.plan.exceeded_metadata_limits,
        "completion_limit_errors":preview.plan.exceeded_completion_limits,
        "revocation_limit_error":preview.exceeded_revocation_limit,
        "budget":preview.budget,"deferred":deferred,
        "detail_conflicts":preview.detail_conflicts,
        "recovery_metadata_limit_errors":preview.recovery_metadata_limits,
        "recovery_completion_limit_errors":preview.recovery_completion_limits,
        "required_approvals":preview.required_scopes,"missing_approvals":missing,"approvals":approvals,
        "pending_by_state":pending,"baselines":baselines,"held":held,"recovery":preview.recovery,
        "isolation":preview.isolation,
        "selected_recovery":preview.selected_recovery,
        "recovery_sends":preview.selected_recovery_sends(),
        "can_apply":preview.within_limits() && missing.is_empty() && writer_error.is_none()
            && (preview.phase != IntegratedPhase::Unchanged || counts["held"] == 0)
            && (preview.phase != IntegratedPhase::Recovery || preview.selected_recovery.is_some()),
        "notion_writer_error":writer_error,"completion_api_validation":API_VALIDATION_POLICY,
    });
    if detail {
        output["entries"] = json!(preview.plan.entries.iter().map(|entry| {
            let operation = match &entry.action {
                IntegratedAction::CreateTodoist(fields) => json!({"create":create_fields(fields)}),
                IntegratedAction::UpdateTodoist(changes) => json!({"update":update_fields(changes)}),
                IntegratedAction::Recover(intent) => {
                    let fields = match &intent.operation {
                        RecoveryOperation::Metadata { intent, remote_task_id, .. } => {
                            let operation = match intent {
                                IntentOperation::Create { temp_id, fields } => json!({"create":create_fields(fields),"temp_id":temp_id}),
                                IntentOperation::Update { task_id, changes } => json!({"update":update_fields(changes),"task_id":task_id}),
                            };
                            json!({"operation":operation,"remote_task_id":remote_task_id})
                        }
                        RecoveryOperation::Completion { intent, expectation, before, .. } => {
                            json!({"operation":intent,"expectation":expectation,"before":before})
                        }
                    };
                    json!({"recover":{"uuid":intent.uuid,"state":intent.state,"details":fields}})
                }
                other => json!(other),
            };
            json!({"page_id":entry.page_id,"task_id":entry.task_id,"operation":operation,
                "baseline":entry.baseline,"notion":entry.notion,"todoist":entry.todoist,"held_fields":entry.held_fields})
        }).collect::<Vec<_>>());
        output["label_revocations"] = json!(preview.label_revocations.iter().map(|row| {
            json!({"page_id":row.page_id,"task_id":row.task_id,
                "before":row.before.iter().map(|label| visible_text(label)).collect::<Vec<_>>(),
                "retained":row.retained.iter().map(|label| visible_text(label)).collect::<Vec<_>>()})
        }).collect::<Vec<_>>());
    }
    Ok(output)
}

/// A full observation reports identifiers and classes only, and never a plan
/// hash: its result cannot be approved or applied.
fn full_observation_output(
    report: &FullObservationReport,
    config: &Settings,
    detail: bool,
) -> Response {
    let by_class = report.by_class();
    let count = |class| by_class.get(&class).copied().unwrap_or(0);
    let bindings = report.bindings.len();
    let (read_failed, not_read) = (
        count(ObservationClass::ReadFailed),
        count(ObservationClass::NotRead),
    );
    let anomalies = report.anomalies();
    let complete = report.complete();
    let (status, exit) = if !complete {
        ("incomplete", 2)
    } else if anomalies != 0 {
        ("needs_review", 6)
    } else {
        ("consistent", 0)
    };
    let error = report.stop.map(|stop| match stop {
        FullObservationStop::BudgetInsufficient => "observation_budget_insufficient",
        FullObservationStop::BudgetExhausted => "observation_budget_exhausted",
        FullObservationStop::DeadlineExceeded => "observation_deadline_exceeded",
        FullObservationStop::RateLimited => "todoist_rate_limited",
    });
    let rows = |all: bool| {
        report
            .bindings
            .iter()
            .filter(|row| {
                all || !matches!(
                    row.class,
                    ObservationClass::Consistent | ObservationClass::PendingSync
                )
            })
            .collect::<Vec<_>>()
    };
    let settings = config.full_observation;
    let mut output = json!({
        "version":2,"status":status,"observation":"full","plan_hash":null,"complete":complete,
        "error":error,
        "retry_after_seconds":report.retry_after.map(|delay| delay.as_secs()),
        "budget":{
            "todoist":{"limit":settings.max_todoist_requests,"attempts":report.todoist_attempts,
                "planned":report.todoist_planned},
            "notion":{"limit":settings.max_notion_requests,"attempts":report.notion_attempts},
        },
        "counts":{
            "bindings":bindings,"dormancy_candidates":report.dormancy_candidates,
            "observed":bindings - read_failed - not_read,"anomalies":anomalies,
            "read_failed":read_failed,"not_read":not_read,"by_class":by_class,
        },
        "findings":rows(false),
    });
    if detail {
        output["entries"] = json!(rows(true));
    }
    (exit, output)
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

fn apply_output(report: &IntegratedApplyReport, gate_error: Option<&Failure>) -> Response {
    use IntegratedStatus::*;
    let failed = report.block.as_ref().map(Failure::integrated);
    let failure = gate_error.or(failed.as_ref());
    let count = |status| {
        report
            .operations
            .iter()
            .filter(|op| op.status == status)
            .count()
    };
    let confirmed = count(Confirmed);
    let unknown = count(OutcomeUnknown);
    let remote_succeeded = report
        .operations
        .iter()
        .filter(|op| op.remote_acknowledged)
        .count();
    let changed = confirmed + count(BaselineConfirmed) + count(LabelsRevoked);
    let (status, exit) = if unknown != 0 {
        ("outcome_unknown", 5)
    } else if let Some(failure) = failure {
        if changed != 0 || remote_succeeded != 0 {
            ("partial", 3)
        } else {
            (failure.status, failure.exit)
        }
    } else if changed != 0 && count(Held) != 0 {
        ("partial", 3)
    } else if changed != 0 {
        ("succeeded", 0)
    } else if count(Held) != 0 {
        ("needs_review", 6)
    } else {
        ("unchanged", 0)
    };
    let missing = match &report.block {
        Some(IntegratedBlock::ApprovalMissing(scopes)) => Some(scopes),
        _ => None,
    };
    (
        exit,
        json!({
            "version":2,"status":status,"error":failure.map(|failure| failure.code),
            "phase":report.phase,"repreview_required":report.repreview_required,"missing_approvals":missing,
            "isolation":report.isolation,"pending_by_state":report.pending_by_state,
            "detail_conflicts":report.detail_conflicts,
            "counts":{
                "executed":changed + count(Rejected) + unknown + count(ReadbackPending) + count(StateWriteFailed),
                "confirmed":confirmed,"baseline_confirmed":report.operations.iter().filter(|op| op.baseline_confirmed).count(),
                "remote_succeeded":remote_succeeded,"rejected":count(Rejected),"unknown":unknown,
                "recovered":if report.phase == Some(IntegratedPhase::Recovery) { confirmed } else { 0 },
                "dormant":count(Dormant),"deferred":count(Deferred),
                "held":count(Held),"not_executed":count(NotExecuted),"readback_pending":count(ReadbackPending),
                "pending":report.pending_by_state.values().sum::<usize>(),
                "needs_review":count(Held) + count(ReadbackPending) + count(StateWriteFailed),
            },"operations":report.operations,
        }),
    )
}
