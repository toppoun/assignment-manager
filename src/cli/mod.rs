mod config;
mod credentials;
#[cfg(feature = "synthetic-https-fixture")]
mod fixture_run;
#[cfg(windows)]
mod moodle_integration;
#[cfg(windows)]
mod moodle_live;
#[cfg(feature = "synthetic-https-fixture")]
mod moodle_plan;
#[cfg(windows)]
mod moodle_review;
#[cfg(all(windows, feature = "synthetic-https-fixture"))]
mod moodle_trial;
#[cfg(all(windows, feature = "synthetic-https-fixture"))]
mod notion_courses;
#[cfg(target_os = "macos")]
mod recurring;
#[cfg(test)]
mod test_lock_scope;
#[cfg(test)]
mod tests;
mod todoist;
mod trial;
mod university;
#[cfg(windows)]
mod windows_dialog;

use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    process::ExitCode,
};

use assignment_manager::notion::{
    DryRunCounts, InspectionReport, NotionError,
    state::{RunOutcome, StateError, StateStore, TargetLock, check_path},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use config::{Config, ConfigError};
use credentials::{CredentialStatus, Kind};

const USAGE: &str = "assignment-manager [--config PATH] <doctor | init-state | status | credentials set KIND | notion-check --allow-notion-read | sync --dry-run | university-check moodle --allow-university-read [--require-windows-vpn [--review-local]]>\nWebClass (Windows Edge / macOS Chrome): university-check webclass (--courses-only | --course-id ID) --allow-university-read [--keep-profile]\nWebClass HTTP diagnostics: university-check webclass --courses-only --allow-university-read --http-probe [--stop-before-consent]\nKIND: moodle, webclass, notion\nmacOS: notion-trial --target ID [--dry-run | --allow-notion-write | init-state | status | credentials set read|write]\nFixture build: university-check --fixture [--review-local], university-check webclass --courses-only --fixture [--review-local], sync --dry-run --fixture [--allow-notion-read], init-state --fixture, status --fixture";
#[cfg(target_os = "macos")]
const DEFAULT_PRODUCTION_FIRST_SYNC_COUNT: usize = 35;
#[cfg(feature = "synthetic-https-fixture")]
const APPLY_USAGE: &str = "Fixture build: fixture-apply (local synthetic HTTP only)\nCourse setup: sync --setup-courses --fixture --term YEAR:SEMESTER [--apply]\nMoodle plan: sync moodle --dry-run --fixture\nNotion verification preview: --config PATH sync moodle --dry-run --fixture --allow-notion-read --target ASSIGNMENTS_ID --courses COURSES_ID --reader BOT_ID";

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Help,
    Doctor,
    InitState(bool),
    Status(bool),
    Register(Kind),
    Todoist(todoist::Action),
    Sync(bool),
    #[cfg(target_os = "macos")]
    VerificationDryRun,
    #[cfg(target_os = "macos")]
    ProductionDryRun,
    #[cfg(target_os = "macos")]
    HeadlessDryRun {
        production: bool,
    },
    #[cfg(target_os = "macos")]
    ProductionFirstSync {
        writer: String,
        create: usize,
    },
    #[cfg(target_os = "macos")]
    RegisterProductionWriter,
    #[cfg(target_os = "macos")]
    CheckProductionWriter,
    #[cfg(target_os = "macos")]
    ProductionRecurring(recurring::Action),
    #[cfg(target_os = "macos")]
    VerificationApply {
        create: usize,
        update: usize,
        unchanged: usize,
    },
    CourseSetupFixture {
        term: String,
        apply: bool,
    },
    #[cfg(target_os = "macos")]
    CourseSetupPreview {
        term: String,
        expected_plan: Option<String>,
    },
    NotionCheck,
    NotionFixturePreview,
    MoodleFixturePlan,
    MoodleNotionPlan {
        assignments: String,
        courses: String,
        reader: String,
    },
    #[cfg(windows)]
    MoodleIntegration {
        moodle_config: PathBuf,
        require_windows_vpn: bool,
    },
    #[cfg(windows)]
    MoodleLiveInit,
    #[cfg(windows)]
    MoodleLive {
        moodle_config: PathBuf,
        require_windows_vpn: bool,
        action: moodle_live::Action,
    },
    #[cfg(all(windows, feature = "synthetic-https-fixture"))]
    MoodleCreateTrial {
        writer: String,
        action: moodle_trial::Action,
    },
    #[cfg(all(windows, feature = "synthetic-https-fixture"))]
    NotionCourses(notion_courses::Action),
    FixtureApply,
    UniversityMoodle {
        require_windows_vpn: bool,
        review_local: bool,
    },
    UniversityWebClass {
        mode: WebClassCheckMode,
        review_local: bool,
    },
    UniversityFixture,
    UniversityReviewFixture,
    NotionTrial(String, trial::Command),
}

#[derive(Debug, PartialEq, Eq)]
enum WebClassCheckMode {
    Browser {
        keep_profile: bool,
        course_id: Option<String>,
    },
    Authenticate,
    Headless {
        course_id: Option<String>,
    },
    HttpProbe {
        stop_before_consent: bool,
    },
    Fixture,
    LocalBrowser,
    LocalHttp,
}

impl Command {
    fn uses_fixture(&self) -> bool {
        matches!(
            self,
            Self::InitState(true)
                | Self::Status(true)
                | Self::Sync(true)
                | Self::FixtureApply
                | Self::CourseSetupFixture { .. }
        )
    }

    fn needs_fixture_build(&self) -> bool {
        self.uses_fixture()
            || matches!(
                self,
                Self::NotionFixturePreview
                    | Self::UniversityFixture
                    | Self::UniversityReviewFixture
                    | Self::UniversityWebClass {
                        mode: WebClassCheckMode::Fixture,
                        ..
                    }
                    | Self::MoodleFixturePlan
                    | Self::MoodleNotionPlan { .. }
            )
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Arguments {
    command: Command,
    config: Option<PathBuf>,
}

impl Arguments {
    fn parse(args: &[String]) -> Result<Self, CliError> {
        let (config, rest) = match args {
            [flag, path, rest @ ..]
                if flag == "--config" && !path.is_empty() && !path.starts_with("--") =>
            {
                (Some(PathBuf::from(path)), rest)
            }
            _ => (None, args),
        };
        let words: Vec<_> = rest.iter().map(String::as_str).collect();
        let command = match words.as_slice() {
            [] | ["--help" | "-h" | "help"] => Command::Help,
            ["doctor"] => Command::Doctor,
            ["init-state"] => Command::InitState(false),
            ["init-state", "--fixture"] => Command::InitState(true),
            ["status"] => Command::Status(false),
            ["status", "--fixture"] => Command::Status(true),
            ["sync", "todoist", options @ ..] if config.is_some() => {
                Command::Todoist(todoist::Action::parse(options).ok_or(CliError::Usage)?)
            }
            ["credentials", "set", "todoist"] if config.is_some() => {
                Command::Todoist(todoist::Action::RegisterToken)
            }
            ["credentials", "set", "notion-completion-writer"] if config.is_some() => {
                Command::Todoist(todoist::Action::RegisterWriter)
            }
            #[cfg(windows)]
            ["sync", "moodle", "--init-state"] if config.is_some() => Command::MoodleLiveInit,
            #[cfg(windows)]
            [
                "sync",
                "moodle",
                mode @ ("--create-one" | "--reconcile-one"),
                "--moodle-config",
                path,
                "--allow-university-read",
                route @ ("--require-windows-vpn" | "--on-campus"),
                "--allow-notion-read",
                rest @ ..,
            ] if config.is_some()
                && !path.is_empty()
                && !path.starts_with("--")
                && matches!(
                    (*mode, rest),
                    ("--create-one", ["--allow-notion-create"]) | ("--reconcile-one", [])
                ) =>
            {
                Command::MoodleLive {
                    moodle_config: PathBuf::from(path),
                    require_windows_vpn: *route == "--require-windows-vpn",
                    action: if *mode == "--create-one" {
                        moodle_live::Action::Create
                    } else {
                        moodle_live::Action::Reconcile
                    },
                }
            }
            ["sync", "--dry-run"] => Command::Sync(false),
            #[cfg(target_os = "macos")]
            ["sync", "recurring", options @ ..] => {
                Command::ProductionRecurring(recurring::Action::parse(options)?)
            }
            #[cfg(target_os = "macos")]
            [
                "sync",
                "--dry-run",
                "--allow-university-read",
                "--allow-notion-read",
            ] if config.is_some() => Command::VerificationDryRun,
            #[cfg(target_os = "macos")]
            [
                "sync",
                "--dry-run",
                "--allow-university-read",
                "--allow-notion-read",
                "--production-read-only",
            ] if config.is_some() => Command::ProductionDryRun,
            #[cfg(target_os = "macos")]
            [
                "sync",
                "--dry-run",
                "--allow-university-read",
                "--allow-notion-read",
                rest @ ..,
            ] if config.is_some() => match rest {
                ["--headless"] => Command::HeadlessDryRun { production: false },
                ["--production-read-only", "--headless"] => {
                    Command::HeadlessDryRun { production: true }
                }
                _ => return Err(CliError::Usage),
            },
            #[cfg(target_os = "macos")]
            [
                "sync",
                "--apply",
                "--allow-university-read",
                "--allow-notion-read",
                "--allow-notion-write",
                "--production-first-sync",
                "--writer",
                writer,
                rest @ ..,
            ] if config.is_some() => {
                let create = match rest {
                    [] => DEFAULT_PRODUCTION_FIRST_SYNC_COUNT,
                    ["--expect-create", count] => count.parse().map_err(|_| CliError::Usage)?,
                    _ => return Err(CliError::Usage),
                };
                if create == 0 {
                    return Err(CliError::Usage);
                }
                Command::ProductionFirstSync {
                    writer: (*writer).into(),
                    create,
                }
            }
            #[cfg(target_os = "macos")]
            [
                "sync",
                "--apply",
                "--allow-university-read",
                "--allow-notion-read",
                "--allow-notion-write",
                "--expect-create",
                create,
                "--expect-unchanged",
                unchanged,
                rest @ ..,
            ] if config.is_some() => {
                let update = match rest {
                    [] => 0,
                    ["--expect-update", count] => count.parse().map_err(|_| CliError::Usage)?,
                    _ => return Err(CliError::Usage),
                };
                Command::VerificationApply {
                    create: create.parse().map_err(|_| CliError::Usage)?,
                    update,
                    unchanged: unchanged.parse().map_err(|_| CliError::Usage)?,
                }
            }
            ["sync", "--dry-run", "--fixture"] => Command::Sync(true),
            #[cfg(target_os = "macos")]
            [
                "sync",
                "--setup-courses",
                "--term",
                term,
                "--allow-university-read",
                "--allow-notion-read",
                rest @ ..,
            ] if config.is_some() && assignment_manager::notion::valid_course_setup_term(term) => {
                let expected_plan = match rest {
                    [] => None,
                    ["--apply", "--allow-notion-write", "--expect-plan", id]
                        if id.len() == 64
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')) =>
                    {
                        Some((*id).into())
                    }
                    _ => return Err(CliError::Usage),
                };
                Command::CourseSetupPreview {
                    term: (*term).into(),
                    expected_plan,
                }
            }
            [
                "sync",
                "--setup-courses",
                "--fixture",
                "--term",
                term,
                rest @ ..,
            ] if matches!(rest, [] | ["--apply"]) && !term.starts_with('-') => {
                Command::CourseSetupFixture {
                    term: (*term).into(),
                    apply: !rest.is_empty(),
                }
            }
            #[cfg(windows)]
            [
                "sync",
                "moodle",
                "--dry-run",
                "--moodle-config",
                path,
                "--allow-university-read",
                route @ ("--require-windows-vpn" | "--on-campus"),
                "--allow-notion-read",
            ] if config.is_some() && !path.is_empty() && !path.starts_with("--") => {
                Command::MoodleIntegration {
                    moodle_config: PathBuf::from(path),
                    require_windows_vpn: *route == "--require-windows-vpn",
                }
            }
            ["sync", "moodle", "--dry-run", "--fixture"] if config.is_none() => {
                Command::MoodleFixturePlan
            }
            [
                "sync",
                "moodle",
                "--dry-run",
                "--fixture",
                "--allow-notion-read",
                "--target",
                assignments,
                "--courses",
                courses,
                "--reader",
                reader,
            ] if config.is_some() => Command::MoodleNotionPlan {
                assignments: (*assignments).into(),
                courses: (*courses).into(),
                reader: (*reader).into(),
            },
            #[cfg(all(windows, feature = "synthetic-https-fixture"))]
            ["notion-moodle-trial", "--writer", writer, rest @ ..] if config.is_some() => {
                Command::MoodleCreateTrial {
                    writer: (*writer).into(),
                    action: moodle_trial::Action::parse(rest)?,
                }
            }
            #[cfg(all(windows, feature = "synthetic-https-fixture"))]
            ["notion-moodle-courses", action] if config.is_some() => {
                Command::NotionCourses(notion_courses::Action::parse(action)?)
            }
            ["fixture-apply"] => Command::FixtureApply,
            [
                "university-check",
                "webclass",
                "--authenticate",
                "--allow-university-read",
            ] => Command::UniversityWebClass {
                mode: WebClassCheckMode::Authenticate,
                review_local: false,
            },
            [
                "university-check",
                "moodle",
                "--allow-university-read",
                rest @ ..,
            ] if matches!(
                rest,
                [] | ["--require-windows-vpn"] | ["--require-windows-vpn", "--review-local"]
            ) =>
            {
                Command::UniversityMoodle {
                    require_windows_vpn: !rest.is_empty(),
                    review_local: rest.len() == 2,
                }
            }
            ["university-check", "--fixture"] => Command::UniversityFixture,
            ["university-check", "--fixture", "--review-local"] => Command::UniversityReviewFixture,
            [
                "university-check",
                "webclass",
                "--courses-only",
                "--allow-university-read",
                rest @ ..,
            ] => {
                let (mode, review_local) = match rest {
                    [] | ["--browser"] => (
                        WebClassCheckMode::Browser {
                            keep_profile: false,
                            course_id: None,
                        },
                        false,
                    ),
                    ["--keep-profile"] | ["--browser", "--keep-profile"] => (
                        WebClassCheckMode::Browser {
                            keep_profile: true,
                            course_id: None,
                        },
                        false,
                    ),
                    ["--headless"] => (WebClassCheckMode::Headless { course_id: None }, false),
                    ["--stop-before-consent"] | ["--http-probe", "--stop-before-consent"] => (
                        WebClassCheckMode::HttpProbe {
                            stop_before_consent: true,
                        },
                        false,
                    ),
                    ["--http-probe"] => (
                        WebClassCheckMode::HttpProbe {
                            stop_before_consent: false,
                        },
                        false,
                    ),
                    ["--review-local"] | ["--http-probe", "--review-local"] => (
                        WebClassCheckMode::HttpProbe {
                            stop_before_consent: false,
                        },
                        true,
                    ),
                    _ => return Err(CliError::Usage),
                };
                Command::UniversityWebClass { mode, review_local }
            }
            [
                "university-check",
                "webclass",
                "--course-id",
                id,
                "--allow-university-read",
                rest @ ..,
            ] if !id.trim().is_empty() && !id.starts_with("--") => {
                let mode = match rest {
                    [] | ["--browser"] | ["--keep-profile"] | ["--browser", "--keep-profile"] => {
                        WebClassCheckMode::Browser {
                            keep_profile: rest.contains(&"--keep-profile"),
                            course_id: Some((*id).into()),
                        }
                    }
                    ["--headless"] => WebClassCheckMode::Headless {
                        course_id: Some((*id).into()),
                    },
                    _ => return Err(CliError::Usage),
                };
                Command::UniversityWebClass {
                    mode,
                    review_local: false,
                }
            }
            [
                "university-check",
                "webclass",
                "--courses-only",
                "--fixture",
                rest @ ..,
            ] if matches!(rest, [] | ["--review-local"]) => Command::UniversityWebClass {
                mode: WebClassCheckMode::Fixture,
                review_local: !rest.is_empty(),
            },
            ["university-check", "webclass", "--courses-only", flags @ ..]
                if matches!(
                    flags,
                    ["--check-local"]
                        | ["--check-local", "--http-probe"]
                        | ["--http-probe", "--check-local"]
                ) =>
            {
                Command::UniversityWebClass {
                    mode: if flags.len() == 1 {
                        WebClassCheckMode::LocalBrowser
                    } else {
                        WebClassCheckMode::LocalHttp
                    },
                    review_local: false,
                }
            }
            ["sync", "--dry-run", "--fixture", "--allow-notion-read"] => {
                Command::NotionFixturePreview
            }
            ["notion-check", "--allow-notion-read"] => Command::NotionCheck,
            ["notion-trial", "--target", id, rest @ ..] => {
                Command::NotionTrial((*id).into(), trial::Command::parse(rest)?)
            }
            #[cfg(target_os = "macos")]
            ["credentials", "set", "notion-writer"] if config.is_some() => {
                Command::RegisterProductionWriter
            }
            #[cfg(target_os = "macos")]
            ["credentials", "check", "notion-writer"] if config.is_some() => {
                Command::CheckProductionWriter
            }
            ["credentials", "set", kind] => {
                Command::Register(Kind::parse(kind).ok_or(CliError::Usage)?)
            }
            _ => return Err(CliError::Usage),
        };
        if config.is_some()
            && (command.uses_fixture()
                || matches!(
                    command,
                    Command::UniversityFixture
                        | Command::UniversityReviewFixture
                        | Command::UniversityWebClass {
                            mode: WebClassCheckMode::Fixture,
                            ..
                        }
                ))
        {
            return Err(CliError::Usage);
        }
        Ok(Self { command, config })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum CliError {
    Usage,
    Config(ConfigError),
    State(StateError),
    Credential(CredentialStatus),
    FixtureUnavailable,
    NetworkDisabled,
    #[cfg(not(target_os = "macos"))]
    TrialUnavailable,
    #[cfg(target_os = "macos")]
    TrialTargetRejected,
    #[cfg(target_os = "macos")]
    TrialRequiresTerminal,
    #[cfg(feature = "synthetic-https-fixture")]
    FixtureFailed,
    #[cfg(feature = "synthetic-https-fixture")]
    MoodlePlanAcquisition,
    #[cfg(feature = "synthetic-https-fixture")]
    MoodlePlanEmpty,
    #[cfg(any(windows, feature = "synthetic-https-fixture"))]
    MoodlePlanNotion(NotionError),
    Receipt,
}

impl CliError {
    fn code(&self) -> &'static str {
        match self {
            Self::Usage => "invalid_arguments",
            Self::Config(ConfigError::Missing) => "configuration_missing",
            Self::Config(ConfigError::Invalid) => "configuration_invalid",
            Self::Config(ConfigError::Unreadable) => "configuration_unreadable",
            Self::State(StateError::Busy) => "target_busy",
            Self::State(StateError::InvalidDatabase) => "state_invalid",
            Self::State(_) => "state_unavailable",
            Self::Credential(CredentialStatus::Disabled) => "source_disabled",
            Self::Credential(CredentialStatus::Missing) => "credential_missing",
            Self::Credential(CredentialStatus::Invalid) => "credential_invalid",
            Self::Credential(CredentialStatus::Cancelled) => "credential_cancelled",
            #[cfg(all(windows, feature = "synthetic-https-fixture"))]
            Self::Credential(CredentialStatus::Existing) => "credential_exists",
            Self::Credential(_) => "credential_unavailable",
            Self::FixtureUnavailable => "fixture_feature_required",
            Self::NetworkDisabled => "network_disabled",
            #[cfg(not(target_os = "macos"))]
            Self::TrialUnavailable => "trial_requires_macos",
            #[cfg(target_os = "macos")]
            Self::TrialTargetRejected => "trial_target_rejected",
            #[cfg(target_os = "macos")]
            Self::TrialRequiresTerminal => "trial_requires_terminal",
            #[cfg(feature = "synthetic-https-fixture")]
            Self::FixtureFailed => "fixture_failed",
            #[cfg(feature = "synthetic-https-fixture")]
            Self::MoodlePlanAcquisition => "moodle_acquisition_failed",
            #[cfg(feature = "synthetic-https-fixture")]
            Self::MoodlePlanEmpty => "moodle_no_candidates",
            #[cfg(any(windows, feature = "synthetic-https-fixture"))]
            Self::MoodlePlanNotion(error) => notion_diagnosis(*error),
            Self::Receipt => "receipt_unavailable",
        }
    }

    fn exit(&self) -> u8 {
        match self {
            Self::Usage
            | Self::Config(_)
            | Self::Credential(_)
            | Self::FixtureUnavailable
            | Self::NetworkDisabled => 2,
            #[cfg(not(target_os = "macos"))]
            Self::TrialUnavailable => 2,
            #[cfg(target_os = "macos")]
            Self::TrialTargetRejected | Self::TrialRequiresTerminal => 2,
            Self::State(StateError::Busy) => 4,
            _ => 1,
        }
    }
}

impl From<ConfigError> for CliError {
    fn from(error: ConfigError) -> Self {
        Self::Config(error)
    }
}

impl From<StateError> for CliError {
    fn from(error: StateError) -> Self {
        Self::State(error)
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AcquisitionStatus {
    Success,
    Partial,
    Failed,
}

impl AcquisitionStatus {
    fn code(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Partial => "partial",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum DryRunIssue {
    Acquisition,
    SchemaMismatch,
    NotionRead,
    GetOnlySnapshotUnavailable,
    Conflict,
    Deferred,
}

impl DryRunIssue {
    fn code(self) -> &'static str {
        match self {
            Self::Acquisition => "acquisition",
            Self::SchemaMismatch => "schema_mismatch",
            Self::NotionRead => "notion_read",
            Self::GetOnlySnapshotUnavailable => "snapshot_unavailable_get_only",
            Self::Conflict => "conflict",
            Self::Deferred => "deferred",
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    finished_at: DateTime<Utc>,
    moodle: AcquisitionStatus,
    webclass: AcquisitionStatus,
    counts: DryRunCounts,
    outcome: RunOutcome,
    issue: Option<DryRunIssue>,
}

impl Receipt {
    #[cfg(feature = "synthetic-https-fixture")]
    fn new(
        moodle: AcquisitionStatus,
        webclass: AcquisitionStatus,
        counts: DryRunCounts,
        error: Option<NotionError>,
    ) -> Self {
        use AcquisitionStatus::{Failed, Success};
        let (outcome, issue) = match error {
            Some(NotionError::SchemaMismatch) => {
                (RunOutcome::Failed, Some(DryRunIssue::SchemaMismatch))
            }
            Some(_) => (RunOutcome::Failed, Some(DryRunIssue::NotionRead)),
            None => match (moodle, webclass) {
                (Failed, Failed) => (RunOutcome::Failed, Some(DryRunIssue::Acquisition)),
                (Success, Success) if counts.conflict != 0 => {
                    (RunOutcome::Partial, Some(DryRunIssue::Conflict))
                }
                (Success, Success) if counts.deferred != 0 => {
                    (RunOutcome::Partial, Some(DryRunIssue::Deferred))
                }
                (Success, Success) => (RunOutcome::Success, None),
                _ => (RunOutcome::Partial, Some(DryRunIssue::Acquisition)),
            },
        };
        Self {
            finished_at: Utc::now(),
            moodle,
            webclass,
            counts,
            outcome,
            issue,
        }
    }

    fn display(&self) {
        println!("moodle={}", self.moodle.code());
        println!("webclass={}", self.webclass.code());
        let c = self.counts;
        println!(
            "Create={} Update={} Unchanged={} Conflict={} Deferred={}",
            c.create, c.update, c.unchanged, c.conflict, c.deferred
        );
        println!("course_relation_mismatch={}", c.course_relation_mismatch);
        println!("{}", c.course_rules);
        println!(
            "result={} issue={}",
            self.outcome.code(),
            self.issue.map_or("none", DryRunIssue::code)
        );
    }

    fn read(path: &Path) -> Result<Option<Self>, CliError> {
        check_path(path)?;
        let file = match File::open(path) {
            Ok(file) if file.metadata().is_ok_and(|meta| meta.is_file()) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            _ => return Err(CliError::Receipt),
        };
        let mut data = Vec::new();
        file.take(4_097)
            .read_to_end(&mut data)
            .map_err(|_| CliError::Receipt)?;
        if data.len() > 4_096 {
            return Err(CliError::Receipt);
        }
        serde_json::from_slice(&data)
            .map(Some)
            .map_err(|_| CliError::Receipt)
    }

    #[cfg(feature = "synthetic-https-fixture")]
    fn write(&self, path: &Path) -> Result<(), CliError> {
        check_path(path)?;
        let mut temp = tempfile::NamedTempFile::new_in(path.parent().ok_or(CliError::Receipt)?)
            .map_err(|_| CliError::Receipt)?;
        serde_json::to_writer(temp.as_file_mut(), self).map_err(|_| CliError::Receipt)?;
        temp.as_file().sync_all().map_err(|_| CliError::Receipt)?;
        temp.persist(path).map_err(|_| CliError::Receipt)?;
        Ok(())
    }
}

struct Paths {
    target: String,
    directory: PathBuf,
}

impl Paths {
    fn state(&self) -> PathBuf {
        self.directory.join("state.sqlite3")
    }
    fn receipt(&self) -> PathBuf {
        self.directory.join("last-dry-run.json")
    }
}

fn initialize(paths: &Paths) -> Result<u8, CliError> {
    let _lock = TargetLock::acquire(&paths.directory)?;
    StateStore::initialize(&paths.state(), &paths.target)?;
    println!("state=ready");
    Ok(0)
}

fn status(paths: &Paths) -> Result<u8, CliError> {
    match StateStore::read(&paths.state(), &paths.target)? {
        Some(state) => {
            println!("state=ready pending={}", state.pending);
            let time = |value: Option<DateTime<Utc>>| {
                value.map_or_else(|| "none".into(), |v| v.to_rfc3339())
            };
            println!(
                "last_fetch={} last_apply={}",
                time(state.last_fetch),
                time(state.last_apply)
            );
            if let Some(run) = state.last_run {
                println!(
                    "last_state_run={} at={} deferred={} issue={}",
                    run.outcome.code(),
                    run.finished_at.to_rfc3339(),
                    run.deferred,
                    run.issue.map_or("none", |issue| issue.code())
                );
            }
        }
        None => println!("state=missing pending=0"),
    }
    if let Some(receipt) = Receipt::read(&paths.receipt())? {
        println!("last_dry_run={}", receipt.finished_at.to_rfc3339());
        receipt.display();
    } else {
        println!("last_dry_run=none");
    }
    Ok(0)
}

fn check_credentials(config: &Config, target: &str) -> Result<(), CliError> {
    let values = credentials::diagnose(config, |kind| credentials::lookup(config, target, kind));
    for (kind, status) in Kind::ALL.into_iter().zip(values) {
        println!("{}={}", kind.code(), status.code());
    }
    #[cfg(target_os = "macos")]
    if values.contains(&CredentialStatus::Unavailable) {
        return Err(CliError::Credential(CredentialStatus::Unavailable));
    }
    values
        .into_iter()
        .find(|status| !status.ok())
        .map_or(Ok(()), |failed| Err(CliError::Credential(failed)))
}

fn notion_diagnosis(error: NotionError) -> &'static str {
    match error {
        NotionError::Configuration => "configuration_invalid",
        NotionError::Authentication => "authentication_failed",
        NotionError::CredentialMismatch => "credential_mismatch",
        NotionError::Forbidden => "forbidden",
        NotionError::NotFound => "not_found_or_not_shared",
        NotionError::SchemaMismatch => "schema_mismatch",
        NotionError::CourseMappingOutsideTarget => "course_mapping_outside_verification",
        NotionError::Timeout => "timeout",
        NotionError::RateLimited | NotionError::RequestBlocked => "rate_limited",
        NotionError::Overloaded => "overloaded",
        NotionError::Transport => "transport_failed",
        NotionError::IncompleteSnapshot => "incomplete_read",
        NotionError::MethodDisabled => "request_not_allowed",
        NotionError::BudgetExhausted => "request_budget_exhausted",
        NotionError::Server(_) => "server_error",
        NotionError::Rejected(_) | NotionError::Conflict => "read_rejected",
        NotionError::InvalidResponse
        | NotionError::UnsupportedProperty
        | NotionError::InvalidWrite => "invalid_response",
    }
}

#[cfg(target_os = "macos")]
fn display_production_writer_errors(
    errors: &[assignment_manager::notion::ProductionWriterCheckError],
) {
    for failure in errors {
        print!(
            "production_writer=failed stage={} diagnostic={}",
            failure.stage,
            notion_diagnosis(failure.error),
        );
        if let Some(endpoint) = &failure.endpoint {
            print!(" method=GET endpoint={endpoint}");
            let status = match failure.error {
                NotionError::Authentication => Some(401),
                NotionError::Forbidden => Some(403),
                NotionError::NotFound => Some(404),
                NotionError::Conflict => Some(409),
                NotionError::RateLimited | NotionError::RequestBlocked => Some(429),
                NotionError::Overloaded => Some(529),
                NotionError::Server(status) | NotionError::Rejected(status) => Some(status),
                _ => None,
            };
            if let Some(status) = status {
                print!(" http_status={status}");
            }
        }
        println!();
    }
}

fn display_inspection(inspection: &InspectionReport) {
    println!("{inspection}");
    if let Some(error) = inspection.error {
        println!("notion_error={}", notion_diagnosis(error));
    }
}

fn check_notion(config: &Config, paths: &Paths) -> Result<u8, CliError> {
    let _lock = TargetLock::acquire(&paths.directory)?;
    let client = credentials::notion_client(&paths.target).map_err(CliError::Credential)?;
    let inspection = client.inspect(
        &config.notion,
        &config.sample_assignment_page_ids,
        config.legacy_course_mappings(),
    );
    display_inspection(&inspection);
    match (inspection.error, inspection.snapshot) {
        (None, Some(snapshot)) if snapshot.duplicate_keys != 0 => {
            println!("result=partial issue=conflict");
            Ok(3)
        }
        (None, Some(_))
            if inspection
                .course_rules
                .is_some_and(|rules| rules.has_issues()) =>
        {
            println!("result=partial issue=course_rules");
            Ok(3)
        }
        (None, Some(_)) => {
            println!("result=success scope=complete_snapshot");
            Ok(0)
        }
        _ => {
            println!("result=failed");
            Ok(1)
        }
    }
}

#[cfg(feature = "synthetic-https-fixture")]
fn preview_notion(config: &Config, paths: &Paths) -> Result<u8, CliError> {
    let _lock = TargetLock::acquire(&paths.directory)?;
    let client = credentials::notion_client(&paths.target).map_err(CliError::Credential)?;
    preview_with_client(&client, config, paths)
}

#[cfg(feature = "synthetic-https-fixture")]
fn preview_with_client(
    client: &assignment_manager::notion::NotionClient,
    config: &Config,
    paths: &Paths,
) -> Result<u8, CliError> {
    let state = StateStore::read(&paths.state(), &paths.target)?;
    let acquired =
        fixture_run::acquire(assignment_manager::webclass_auth::synthetic::Scenario::BothSuccess)?;
    let (inspection, mut plan) = client.inspect_dry_run(
        &acquired.input,
        &config.notion,
        &config.sample_assignment_page_ids,
        config.legacy_course_mappings(),
    );
    display_inspection(&inspection);
    if config.notion.course_rules.is_none() {
        let unconfigured = acquired
            .input
            .assignments()
            .values()
            .filter_map(|assignment| assignment.course_key.as_ref())
            .filter(|key| {
                !config
                    .course_mappings
                    .iter()
                    .any(|mapping| &mapping.course_key == *key)
            })
            .count();
        println!("course_mapping_unconfigured={unconfigured}");
    }
    if let Some(state) = &state {
        plan.defer_unreconciled(state);
    }
    let report = acquired.receipt(&plan);
    report.write(&paths.receipt())?;
    report.display();
    Ok(match report.outcome {
        RunOutcome::Success => 0,
        RunOutcome::Partial => 3,
        RunOutcome::Failed => 1,
    })
}

#[cfg(feature = "synthetic-https-fixture")]
fn run_fixture(command: Command, root: PathBuf) -> Result<u8, CliError> {
    if let Command::CourseSetupFixture { term, apply } = &command {
        return fixture_run::course_setup(term, *apply);
    }
    if command == Command::FixtureApply {
        return fixture_run::apply(&root.join("fixture-apply"));
    }
    let target = assignment_manager::notion::fixture::target()
        .validated_id()
        .map_err(|_| CliError::FixtureFailed)?;
    let paths = Paths {
        target,
        directory: root.join("fixture"),
    };
    match command {
        Command::InitState(true) => initialize(&paths),
        Command::Status(true) => status(&paths),
        Command::Sync(true) => {
            let _lock = TargetLock::acquire(&paths.directory)?;
            let state = StateStore::read(&paths.state(), &paths.target)?;
            let (inspection, report) = fixture_run::dry_run(state.as_ref())?;
            display_inspection(&inspection);
            report.display();
            report.write(&paths.receipt())?;
            Ok(match report.outcome {
                RunOutcome::Success => 0,
                RunOutcome::Partial => 3,
                RunOutcome::Failed => 1,
            })
        }
        _ => Err(CliError::Usage),
    }
}

#[cfg(not(feature = "synthetic-https-fixture"))]
fn run_fixture(_: Command, _: PathBuf) -> Result<u8, CliError> {
    Err(CliError::FixtureUnavailable)
}

fn execute(args: Arguments) -> Result<u8, CliError> {
    if args.command == Command::Help {
        println!("{USAGE}");
        println!(
            "Todoist: --config PATH sync todoist <--initialize | --migrate-state | --begin-restore [--from BACKUP] | --cancel-restore | --status [--intent UUID] | --dry-run [--show-plan] | --full-observation [--show-plan] | --enable-writes [--scope SCOPE] | --disable-writes [--scope SCOPE] | (--apply | --recover) --expect-plan-hash HASH | --set-notion-reader> [--json | --human]\nScopes: metadata, complete-todoist, complete-notion, recover-metadata, recover-todoist, recover-notion\n--config PATH credentials set todoist|notion-completion-writer"
        );
        println!(
            "WebClass retained session: university-check webclass --authenticate --allow-university-read\nWebClass retained fetch: append --headless to the courses-only or course-id browser command"
        );
        #[cfg(target_os = "macos")]
        println!(
            "Course setup preview: --config PATH sync --setup-courses --term YEAR:SEMESTER --allow-university-read --allow-notion-read\nCourse setup verification apply: add --apply --allow-notion-write --expect-plan PLAN_ID"
        );
        #[cfg(target_os = "macos")]
        println!(
            "Live dry run: --config PATH sync --dry-run --allow-university-read --allow-notion-read [--production-read-only]\nVerification assignment apply: --config PATH sync --apply --allow-university-read --allow-notion-read --allow-notion-write --expect-create N --expect-unchanged N [--expect-update N]\nProduction first sync: --config PATH sync --apply --allow-university-read --allow-notion-read --allow-notion-write --production-first-sync --writer BOT_ID [--expect-create N]\nProduction writer registration: --config PATH credentials set notion-writer"
        );
        #[cfg(target_os = "macos")]
        println!(
            "Append --headless to the live dry run to use the retained WebClass profile.\nOffline production writer check: --config PATH credentials check notion-writer"
        );
        #[cfg(target_os = "macos")]
        println!(
            "Production recurring sync: --config PATH sync recurring <--dry-run [--show-plan] | --enable-writes | --apply [--expect-plan-hash HASH] | --disable-writes>"
        );
        println!(
            "Offline WebClass preflight: university-check webclass --courses-only --check-local [--http-probe]"
        );
        #[cfg(windows)]
        println!(
            "Moodle integration: --config NOTION_CONFIG sync moodle --dry-run --moodle-config MOODLE_CONFIG --allow-university-read [--require-windows-vpn | --on-campus] --allow-notion-read"
        );
        #[cfg(windows)]
        println!(
            "Moodle verification write: --config NOTION_CONFIG sync moodle --init-state\n\
             --config NOTION_CONFIG sync moodle --create-one --moodle-config MOODLE_CONFIG --allow-university-read [--require-windows-vpn | --on-campus] --allow-notion-read --allow-notion-create\n\
             --config NOTION_CONFIG sync moodle --reconcile-one --moodle-config MOODLE_CONFIG --allow-university-read [--require-windows-vpn | --on-campus] --allow-notion-read"
        );
        #[cfg(feature = "synthetic-https-fixture")]
        println!("{APPLY_USAGE}");
        #[cfg(all(windows, feature = "synthetic-https-fixture"))]
        println!(
            "Windows verification: --config PATH notion-moodle-trial --writer BOT_ID [doctor | init-state | credentials set write | --dry-run --uid UID | --allow-notion-write --uid UID | --dry-run-update --uid UID | --allow-notion-update --uid UID | reconcile --uid UID]"
        );
        #[cfg(all(windows, feature = "synthetic-https-fixture"))]
        println!(
            "Windows verification courses: --config PATH notion-moodle-courses [check-local | --dry-run | --allow-notion-create | --verify]"
        );
        return Ok(0);
    }
    if let Command::Todoist(action) = args.command {
        return Ok(todoist::run_cli(
            action,
            args.config.as_deref().ok_or(CliError::Usage)?,
        ));
    }
    #[cfg(target_os = "macos")]
    if args.command == Command::RegisterProductionWriter {
        let path = args.config.as_deref().ok_or(CliError::Usage)?;
        credentials::register_production_writer(&Config::read(path)?)?;
        return Ok(0);
    }
    #[cfg(target_os = "macos")]
    if args.command == Command::CheckProductionWriter {
        let path = args.config.as_deref().ok_or(CliError::Usage)?;
        let target = assignment_manager::notion::live_assignment_read_target(
            &Config::read(path)?.notion,
            true,
        )
        .map_err(|_| ConfigError::Invalid)?;
        credentials::production_writer(&target).map_err(CliError::Credential)?;
        println!("production_writer=ready network=disabled");
        return Ok(0);
    }
    #[cfg(target_os = "macos")]
    if let Command::ProductionRecurring(action) = args.command {
        return Ok(recurring::execute(args.config.as_deref(), action));
    }
    #[cfg(target_os = "macos")]
    if matches!(
        args.command,
        Command::VerificationDryRun
            | Command::ProductionDryRun
            | Command::HeadlessDryRun { .. }
            | Command::VerificationApply { .. }
            | Command::ProductionFirstSync { .. }
    ) {
        let path = args.config.as_deref().ok_or(CliError::Usage)?;
        use university::dry_run::Mode;
        let mode = match args.command {
            Command::VerificationApply {
                create,
                update,
                unchanged,
            } => Mode::VerificationApply {
                expected: (create, update, unchanged),
            },
            Command::ProductionDryRun | Command::HeadlessDryRun { production: true } => {
                Mode::ProductionDryRun
            }
            Command::ProductionFirstSync { ref writer, create } => {
                Mode::ProductionFirstSync { writer, create }
            }
            _ => Mode::VerificationDryRun,
        };
        let headless = matches!(args.command, Command::HeadlessDryRun { .. });
        return university::dry_run::execute(&Config::read(path)?, path, mode, headless);
    }
    #[cfg(target_os = "macos")]
    if let Command::CourseSetupPreview {
        term,
        expected_plan,
    } = &args.command
    {
        let path = args.config.as_deref().ok_or(CliError::Usage)?;
        return university::course_setup::execute(
            &Config::read(path)?,
            path,
            term,
            expected_plan.as_deref(),
        );
    }
    #[cfg(windows)]
    if let Command::MoodleIntegration {
        moodle_config,
        require_windows_vpn,
    } = &args.command
    {
        let notion_path = args.config.as_deref().ok_or(CliError::Usage)?;
        return moodle_integration::execute(notion_path, moodle_config, *require_windows_vpn);
    }
    #[cfg(windows)]
    match &args.command {
        Command::MoodleLiveInit => {
            return moodle_live::initialize_state(args.config.as_deref().ok_or(CliError::Usage)?);
        }
        Command::MoodleLive {
            moodle_config,
            require_windows_vpn,
            action,
        } => {
            let notion_path = args.config.as_deref().ok_or(CliError::Usage)?;
            return moodle_live::execute(notion_path, moodle_config, *require_windows_vpn, *action);
        }
        _ => (),
    }
    // Fail before accessing local state when this is an ordinary binary.
    if args.command.needs_fixture_build() && !cfg!(feature = "synthetic-https-fixture") {
        return Err(CliError::FixtureUnavailable);
    }
    #[cfg(feature = "synthetic-https-fixture")]
    match &args.command {
        Command::MoodleFixturePlan => return moodle_plan::mock(),
        #[cfg(windows)]
        Command::MoodleCreateTrial { writer, action } => {
            let path = args.config.as_deref().ok_or(CliError::Usage)?;
            return moodle_trial::execute(path, writer, action);
        }
        #[cfg(windows)]
        Command::NotionCourses(action) => {
            let path = args.config.as_deref().ok_or(CliError::Usage)?;
            return notion_courses::execute(path, *action);
        }
        Command::MoodleNotionPlan {
            assignments,
            courses,
            reader,
        } => {
            let path = args.config.as_deref().ok_or(CliError::Usage)?;
            return moodle_plan::notion(path, assignments, courses, reader);
        }
        _ => {}
    }
    if let Command::NotionTrial(id, command) = args.command {
        return trial::execute(&id, command, args.config);
    }
    #[cfg(feature = "synthetic-https-fixture")]
    if args.command == Command::UniversityFixture {
        use assignment_manager::webclass_auth::synthetic::Scenario;
        return Ok(university::fixture(Scenario::BothSuccess));
    }
    #[cfg(feature = "synthetic-https-fixture")]
    if args.command == Command::UniversityReviewFixture {
        return Ok(university::review_fixture());
    }
    if let Command::UniversityMoodle {
        require_windows_vpn,
        review_local,
    } = args.command
    {
        let path = match args.config {
            Some(path) => path,
            None => config::root()?.join("config.json"),
        };
        let directory = path.parent().unwrap_or(Path::new("."));
        return university::moodle(
            &Config::read(&path)?,
            directory,
            require_windows_vpn,
            review_local,
        );
    }
    if let Command::UniversityWebClass { mode, review_local } = args.command {
        if let WebClassCheckMode::Browser {
            keep_profile,
            course_id,
        } = &mode
        {
            university::webclass::check_browser_config(args.config.as_deref())?;
            return Ok(university::webclass::browser(
                *keep_profile,
                false,
                course_id.as_deref(),
            ));
        }
        if let WebClassCheckMode::Headless { course_id } = &mode {
            university::webclass::check_browser_config(args.config.as_deref())?;
            return Ok(university::webclass::browser(
                true,
                true,
                course_id.as_deref(),
            ));
        }
        if mode == WebClassCheckMode::Authenticate {
            university::webclass::check_browser_config(args.config.as_deref())?;
            return Ok(university::webclass::authenticate());
        }
        if mode == WebClassCheckMode::LocalBrowser {
            return university::webclass::check_browser_local(args.config.as_deref());
        }
        #[cfg(feature = "synthetic-https-fixture")]
        if mode == WebClassCheckMode::Fixture {
            return Ok(university::webclass::fixture(review_local));
        }
        let path = match args.config {
            Some(path) => path,
            None => config::root()?.join("config.json"),
        };
        return match mode {
            WebClassCheckMode::LocalHttp => university::webclass::check_http_local(&path),
            WebClassCheckMode::HttpProbe {
                stop_before_consent,
            } => university::webclass::http_probe(&path, review_local, stop_before_consent),
            _ => unreachable!("browser and fixture modes are handled before config loading"),
        };
    }
    let root = config::root()?;
    if args.command.uses_fixture() {
        return run_fixture(args.command, root);
    }
    let config = Config::read(&args.config.unwrap_or_else(|| root.join("config.json")))?;
    let target = config.target_id()?;
    let directory = root.join("targets").join(&target);
    let paths = Paths { target, directory };
    match args.command {
        Command::Doctor => {
            println!("configuration=ready");
            // Run both local diagnostics even if one reports a problem.
            let credential = check_credentials(&config, &paths.target);
            let database = StateStore::read(&paths.state(), &paths.target);
            match &database {
                Ok(Some(state)) => println!("state=ready pending={}", state.pending),
                Ok(None) => println!("state=missing pending=0"),
                Err(_) => println!("state=invalid"),
            }
            println!("network=disabled");
            #[cfg(target_os = "macos")]
            if let Err(error @ CliError::Credential(CredentialStatus::Unavailable)) = credential {
                return Err(error);
            }
            database?;
            credential?;
            Ok(0)
        }
        Command::InitState(false) => initialize(&paths),
        Command::Status(false) => status(&paths),
        Command::NotionCheck => check_notion(&config, &paths),
        #[cfg(feature = "synthetic-https-fixture")]
        Command::NotionFixturePreview => preview_notion(&config, &paths),
        Command::Register(kind) => {
            if !kind.enabled(&config) {
                return Err(CliError::Credential(CredentialStatus::Disabled));
            }
            let _lock = TargetLock::acquire(&paths.directory)?;
            credentials::register(&config, &paths.target, kind).map_err(CliError::Credential)?;
            println!("{}=stored", kind.code());
            Ok(0)
        }
        Command::Sync(false) => {
            let _lock = TargetLock::acquire(&paths.directory)?;
            check_credentials(&config, &paths.target)?;
            Err(CliError::NetworkDisabled)
        }
        _ => Err(CliError::Usage),
    }
}

pub fn main() -> ExitCode {
    let result = std::env::args_os()
        .skip(1)
        .map(|word| word.into_string().map_err(|_| CliError::Usage))
        .collect::<Result<Vec<_>, _>>()
        .and_then(|words| Arguments::parse(&words))
        .and_then(execute);
    match result {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("result=failed error={}", error.code());
            if error == CliError::Usage {
                eprintln!("{USAGE}");
            }
            ExitCode::from(error.exit())
        }
    }
}
