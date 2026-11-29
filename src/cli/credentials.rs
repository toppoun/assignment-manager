use super::config::Config;
use assignment_manager::webclass_auth::HoseiCredentials;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub(super) fn unattended<T>(
    read: impl FnOnce() -> Result<T, CredentialStatus>,
) -> Result<T, CredentialStatus> {
    let _no_ui = macos::suppress_interaction_if(true)?;
    read()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Moodle,
    WebClass,
    Notion,
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::Moodle, Self::WebClass, Self::Notion];

    pub fn code(self) -> &'static str {
        match self {
            Self::Moodle => "moodle",
            Self::WebClass => "webclass",
            Self::Notion => "notion",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.code() == value)
    }

    pub fn enabled(self, config: &Config) -> bool {
        match self {
            Self::Moodle => config.moodle.is_some(),
            Self::WebClass => config.webclass,
            Self::Notion => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
pub(super) enum CredentialStatus {
    Ready,
    Disabled,
    Missing,
    Invalid,
    Unavailable,
    Cancelled,
    #[cfg(all(windows, feature = "synthetic-https-fixture"))]
    Existing,
}

impl CredentialStatus {
    pub fn code(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Disabled => "disabled",
            Self::Missing => "missing",
            Self::Invalid => "invalid",
            Self::Unavailable => "unavailable",
            Self::Cancelled => "cancelled",
            #[cfg(all(windows, feature = "synthetic-https-fixture"))]
            Self::Existing => "exists",
        }
    }

    pub fn ok(self) -> bool {
        matches!(self, Self::Ready | Self::Disabled)
    }
}

pub(super) fn diagnose(
    config: &Config,
    mut lookup: impl FnMut(Kind) -> CredentialStatus,
) -> [CredentialStatus; 3] {
    Kind::ALL.map(|kind| {
        if kind.enabled(config) {
            lookup(kind)
        } else {
            CredentialStatus::Disabled
        }
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn lookup(_: &Config, _: &str, _: Kind) -> CredentialStatus {
    CredentialStatus::Unavailable
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn register(_: &Config, _: &str, _: Kind) -> Result<(), CredentialStatus> {
    Err(CredentialStatus::Unavailable)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn moodle_url(_: &str) -> Result<zeroize::Zeroizing<String>, CredentialStatus> {
    Err(CredentialStatus::Unavailable)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn with_webclass_credentials<T>(
    _: &str,
    _: impl FnOnce(HoseiCredentials<'_>) -> T,
) -> Result<T, CredentialStatus> {
    Err(CredentialStatus::Unavailable)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn check_webclass_entry(_: &str) -> Result<(), CredentialStatus> {
    Err(CredentialStatus::Unavailable)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn notion_client(
    _: &str,
) -> Result<assignment_manager::notion::NotionClient, CredentialStatus> {
    Err(CredentialStatus::Unavailable)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn todoist_client(
    _: &assignment_manager::todoist_sync::SyncTarget,
) -> Result<assignment_manager::todoist::TodoistClient, CredentialStatus> {
    Err(CredentialStatus::Unavailable)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn register_todoist(
    _: &assignment_manager::todoist_sync::SyncTarget,
) -> Result<(), CredentialStatus> {
    Err(CredentialStatus::Unavailable)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn register_todoist_reader(_: &str, _: &str) -> Result<(), CredentialStatus> {
    Err(CredentialStatus::Unavailable)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn register_todoist_notion_writer(
    _: &assignment_manager::todoist_sync::SyncTarget,
    _: &assignment_manager::notion::NotionCompletionTarget,
) -> Result<(), CredentialStatus> {
    Err(CredentialStatus::Unavailable)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn todoist_notion_writer(
    _: &assignment_manager::todoist_sync::SyncTarget,
) -> Result<assignment_manager::notion::NotionClient, CredentialStatus> {
    Err(CredentialStatus::Unavailable)
}

#[cfg(any(windows, target_os = "macos"))]
pub(super) use native::{
    check_webclass_entry, lookup, moodle_url, notion_client, register, register_todoist,
    register_todoist_notion_writer, register_todoist_reader, todoist_client, todoist_notion_writer,
    with_webclass_credentials,
};

#[cfg(windows)]
pub(super) use native::trial_client;
#[cfg(target_os = "macos")]
pub(super) use native::{
    course_setup_writer, production_writer, register_production_writer, register_trial,
    trial_client,
};
#[cfg(all(windows, feature = "synthetic-https-fixture"))]
pub(super) use native::{moodle_trial_writer_present, register_moodle_trial_writer};

#[cfg(any(windows, target_os = "macos"))]
mod native {
    use std::io::{self, IsTerminal};

    use assignment_manager::{
        notion::{NotionClient, NotionCompletionTarget, NotionCompletionWriter, NotionError},
        todoist::TodoistClient,
        todoist_sync::SyncTarget,
    };
    #[cfg(target_os = "macos")]
    use keyring_core::api::CredentialStoreApi;
    use keyring_core::{Entry, Error};
    use serde::{Deserialize, Deserializer};
    use zeroize::Zeroizing;

    use super::{Config, CredentialStatus, HoseiCredentials, Kind};

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Pair {
        #[serde(deserialize_with = "secret")]
        university_id: Zeroizing<String>,
        #[serde(deserialize_with = "secret")]
        password: Zeroizing<String>,
    }

    impl Pair {
        fn decode(bytes: &[u8]) -> Result<Self, CredentialStatus> {
            let pair: Self =
                serde_json::from_slice(bytes).map_err(|_| CredentialStatus::Invalid)?;
            if pair.university_id.trim().is_empty() || pair.password.trim().is_empty() {
                return Err(CredentialStatus::Invalid);
            }
            Ok(pair)
        }
    }

    fn secret<'de, D: Deserializer<'de>>(de: D) -> Result<Zeroizing<String>, D::Error> {
        String::deserialize(de).map(Zeroizing::new)
    }

    fn entry(service: &str, account: &str) -> Result<Entry, CredentialStatus> {
        #[cfg(windows)]
        let result = assignment_manager::windows_credentials::local_entry(service, account);
        #[cfg(target_os = "macos")]
        let result = apple_native_keyring_store::keychain::Store::new()
            .and_then(|store| store.build(service, account, None));
        result.map_err(|_| CredentialStatus::Unavailable)
    }

    fn service_name(target: &str) -> String {
        format!("io.assignment-manager.notion-cli.v1.{target}")
    }

    fn read_secret(service: &str, account: &str) -> Result<Zeroizing<Vec<u8>>, CredentialStatus> {
        #[cfg(target_os = "macos")]
        let _no_ui = super::macos::suppress_interaction_if(
            !io::stdin().is_terminal() || !io::stderr().is_terminal(),
        )?;
        entry(service, account)?
            .get_secret()
            .map(Zeroizing::new)
            .map_err(read_error)
    }

    pub(in crate::cli) fn lookup(config: &Config, target: &str, kind: Kind) -> CredentialStatus {
        classify(
            config,
            kind,
            read_secret(&service_name(target), kind.code()),
        )
    }

    pub(in crate::cli) fn notion_client(target: &str) -> Result<NotionClient, CredentialStatus> {
        client_from_secret(read_secret(&service_name(target), Kind::Notion.code())?)
    }

    fn todoist_service(target: &SyncTarget) -> String {
        use aws_lc_rs::digest::{SHA256, digest};
        use std::fmt::Write;
        // These validated identifiers cannot contain the tuple delimiter.
        let input = format!(
            "{}\0{}\0{}",
            target.notion_data_source_id, target.todoist_account_id, target.todoist_project_id
        );
        let mut service = String::from("io.assignment-manager.todoist-cli.v1.");
        for byte in digest(&SHA256, input.as_bytes()).as_ref() {
            write!(service, "{byte:02x}").expect("formatting to a string cannot fail");
        }
        service
    }

    pub(in crate::cli) fn todoist_client(
        target: &SyncTarget,
    ) -> Result<TodoistClient, CredentialStatus> {
        let secret = read_secret(&todoist_service(target), "todoist")?;
        let token = std::str::from_utf8(&secret).map_err(|_| CredentialStatus::Invalid)?;
        TodoistClient::new(token).map_err(|_| CredentialStatus::Invalid)
    }

    pub(in crate::cli) fn register_todoist(target: &SyncTarget) -> Result<(), CredentialStatus> {
        register_sync_token(
            &todoist_service(target),
            "todoist",
            "Todoist personal API token (hidden): ",
            |token| {
                let client = TodoistClient::new(token).map_err(|_| CredentialStatus::Invalid)?;
                let account = client.account().map_err(|error| match error {
                    assignment_manager::todoist::TodoistError::Unauthorized
                    | assignment_manager::todoist::TodoistError::Forbidden => {
                        CredentialStatus::Invalid
                    }
                    _ => CredentialStatus::Unavailable,
                })?;
                if account.id != target.todoist_account_id {
                    return Err(CredentialStatus::Invalid);
                }
                Ok(())
            },
        )
    }

    pub(in crate::cli) fn register_todoist_reader(
        target: &str,
        bot: &str,
    ) -> Result<(), CredentialStatus> {
        register_sync_token(
            &service_name(target),
            Kind::Notion.code(),
            "Notion Reader token (hidden): ",
            |token| {
                let client = NotionClient::new(token).map_err(|_| CredentialStatus::Invalid)?;
                client
                    .verify_workspace_bot(bot)
                    .map_err(notion_registration_error)
            },
        )
    }

    const TODOIST_NOTION_WRITER: &str = "notion-completion-writer";

    pub(in crate::cli) fn todoist_notion_writer(
        target: &SyncTarget,
    ) -> Result<NotionClient, CredentialStatus> {
        client_from_secret(read_secret(
            &todoist_service(target),
            TODOIST_NOTION_WRITER,
        )?)
    }

    pub(in crate::cli) fn register_todoist_notion_writer(
        target: &SyncTarget,
        scope: &NotionCompletionTarget,
    ) -> Result<(), CredentialStatus> {
        register_sync_token(
            &todoist_service(target),
            TODOIST_NOTION_WRITER,
            "Notion Completion Writer token (hidden): ",
            |token| {
                let client = NotionClient::new(token).map_err(|_| CredentialStatus::Invalid)?;
                NotionCompletionWriter::new(&client, scope.clone())
                    .and_then(|writer| writer.verify_identity())
                    .map_err(notion_registration_error)
            },
        )
    }

    fn notion_registration_error(error: NotionError) -> CredentialStatus {
        match error {
            NotionError::Authentication
            | NotionError::Forbidden
            | NotionError::CredentialMismatch
            | NotionError::Configuration => CredentialStatus::Invalid,
            _ => CredentialStatus::Unavailable,
        }
    }

    fn register_sync_token(
        service: &str,
        account: &str,
        label: &str,
        verify: impl FnOnce(&str) -> Result<(), CredentialStatus>,
    ) -> Result<(), CredentialStatus> {
        if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Err(CredentialStatus::Unavailable);
        }
        #[cfg(target_os = "macos")]
        let registration = super::macos::Registration::open(service, account)?;
        #[cfg(windows)]
        let registration = entry(service, account)?;
        #[cfg(target_os = "macos")]
        let exists = registration.exists();
        #[cfg(windows)]
        let exists = match registration.get_attributes() {
            Ok(_) => true,
            Err(Error::NoEntry) => false,
            Err(_) => return Err(CredentialStatus::Unavailable),
        };
        confirm_replace(exists)?;
        let token = prompt(label)?;
        verify(&token)?;
        #[cfg(target_os = "macos")]
        let result = registration.save(token.as_bytes());
        #[cfg(windows)]
        let result = registration.set_secret(token.as_bytes());
        result.map_err(|_| CredentialStatus::Unavailable)
    }

    #[cfg(target_os = "macos")]
    const PRODUCTION_WRITER_ACCOUNT: &str = "notion-writer";

    #[cfg(target_os = "macos")]
    pub(in crate::cli) fn production_writer(
        target: &str,
    ) -> Result<NotionClient, CredentialStatus> {
        client_from_secret(read_secret(
            &service_name(target),
            PRODUCTION_WRITER_ACCOUNT,
        )?)
    }

    #[cfg(target_os = "macos")]
    pub(in crate::cli) fn register_production_writer(
        config: &Config,
    ) -> Result<(), super::super::CliError> {
        use super::super::{CliError, ConfigError, display_production_writer_errors};
        let target = assignment_manager::notion::live_assignment_read_target(&config.notion, true)
            .map_err(|_| ConfigError::Invalid)?;
        if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Err(CliError::Credential(CredentialStatus::Unavailable));
        }
        let service = service_name(&target);
        let registration = super::macos::Registration::open(&service, PRODUCTION_WRITER_ACCOUNT)
            .map_err(CliError::Credential)?;
        confirm_replace(registration.exists()).map_err(CliError::Credential)?;
        let token =
            prompt("Notion production writer token (hidden): ").map_err(CliError::Credential)?;
        let writer = NotionClient::new(&token)
            .map_err(|_| CliError::Credential(CredentialStatus::Invalid))?;
        let bot = writer
            .production_assignment_writer_bot_id(&config.notion)
            .map_err(|errors| {
                display_production_writer_errors(&errors);
                CliError::Credential(CredentialStatus::Invalid)
            })?;
        registration
            .save(token.as_bytes())
            .map_err(|_| CliError::Credential(CredentialStatus::Unavailable))?;
        println!("production_writer=stored bot_id={bot} schema=verified");
        Ok(())
    }

    pub(in crate::cli) fn moodle_url(target: &str) -> Result<Zeroizing<String>, CredentialStatus> {
        let bytes = read_secret(&service_name(target), Kind::Moodle.code())?;
        let url = std::str::from_utf8(&bytes).map_err(|_| CredentialStatus::Invalid)?;
        Ok(Zeroizing::new(url.to_owned()))
    }

    pub(in crate::cli) fn with_webclass_credentials<T>(
        target: &str,
        use_credentials: impl FnOnce(HoseiCredentials<'_>) -> T,
    ) -> Result<T, CredentialStatus> {
        let bytes = read_secret(&service_name(target), Kind::WebClass.code())?;
        let pair = Pair::decode(&bytes)?;
        drop(bytes);
        Ok(use_credentials(HoseiCredentials::new(
            &pair.university_id,
            &pair.password,
        )))
    }

    pub(in crate::cli) fn check_webclass_entry(target: &str) -> Result<(), CredentialStatus> {
        #[cfg(target_os = "macos")]
        let _no_ui = super::macos::suppress_interaction_if(true)?;
        entry(&service_name(target), Kind::WebClass.code())?
            .get_attributes()
            .map(|_| ())
            .map_err(read_error)
    }

    fn trial_item(
        target: &assignment_manager::notion::TrialTarget,
        role: assignment_manager::notion::TrialRole,
    ) -> (String, &'static str) {
        trial_item_for(target.assignment_id(), target.bot_id(role), role)
    }

    fn trial_item_for(
        assignments_id: &str,
        bot_id: &str,
        role: assignment_manager::notion::TrialRole,
    ) -> (String, &'static str) {
        use assignment_manager::notion::TrialRole;
        let service = format!("io.assignment-manager.notion-trial.v1.{assignments_id}.{bot_id}");
        let account = match role {
            TrialRole::Read => "trial-read",
            TrialRole::Write => "trial-write",
        };
        (service, account)
    }

    #[cfg(target_os = "macos")]
    pub(in crate::cli) fn course_setup_writer(
        target: &assignment_manager::notion::CourseSetupVerification,
    ) -> Result<NotionClient, CredentialStatus> {
        let (service, account) = trial_item_for(
            target.assignments_id(),
            target.writer_bot_id(),
            assignment_manager::notion::TrialRole::Write,
        );
        client_from_secret(read_secret(&service, account)?)
    }

    pub(in crate::cli) fn trial_client(
        target: &assignment_manager::notion::TrialTarget,
        role: assignment_manager::notion::TrialRole,
    ) -> Result<NotionClient, CredentialStatus> {
        let (service, account) = trial_item(target, role);
        client_from_secret(read_secret(&service, account)?)
    }

    #[cfg(all(windows, feature = "synthetic-https-fixture"))]
    pub(in crate::cli) fn moodle_trial_writer_present(
        target: &assignment_manager::notion::TrialTarget,
    ) -> Result<bool, CredentialStatus> {
        let (service, account) = trial_item(target, assignment_manager::notion::TrialRole::Write);
        match entry(&service, account)?.get_attributes() {
            Ok(_) => Ok(true),
            Err(Error::NoEntry) => Ok(false),
            Err(_) => Err(CredentialStatus::Unavailable),
        }
    }

    #[cfg(all(windows, feature = "synthetic-https-fixture"))]
    pub(in crate::cli) fn register_moodle_trial_writer(
        target: &assignment_manager::notion::TrialTarget,
    ) -> Result<(), CredentialStatus> {
        if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Err(CredentialStatus::Unavailable);
        }
        if moodle_trial_writer_present(target)? {
            return Err(CredentialStatus::Existing);
        }
        let token = prompt("Notion verification writer token (hidden): ")?;
        client_from_secret(Zeroizing::new(token.as_bytes().to_vec()))?;
        if moodle_trial_writer_present(target)? {
            return Err(CredentialStatus::Existing);
        }
        let (service, account) = trial_item(target, assignment_manager::notion::TrialRole::Write);
        entry(&service, account)?
            .set_secret(token.as_bytes())
            .map_err(|_| CredentialStatus::Unavailable)
    }

    #[cfg(target_os = "macos")]
    pub(in crate::cli) fn register_trial(
        target: &assignment_manager::notion::TrialTarget,
        role: assignment_manager::notion::TrialRole,
    ) -> Result<(), CredentialStatus> {
        if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Err(CredentialStatus::Unavailable);
        }
        let (service, account) = trial_item(target, role);
        let registration = super::macos::Registration::open(&service, account)?;
        confirm_replace(registration.exists())?;
        let token = prompt("Notion trial connection token (hidden): ")?;
        client_from_secret(Zeroizing::new(token.as_bytes().to_vec()))?;
        registration
            .save(token.as_bytes())
            .map_err(|_| CredentialStatus::Unavailable)
    }

    fn client_from_secret(bytes: Zeroizing<Vec<u8>>) -> Result<NotionClient, CredentialStatus> {
        let token = std::str::from_utf8(&bytes).map_err(|_| CredentialStatus::Invalid)?;
        NotionClient::new(token).map_err(|_| CredentialStatus::Invalid)
    }

    fn read_error(error: Error) -> CredentialStatus {
        match error {
            Error::NoEntry => CredentialStatus::Missing,
            _ => CredentialStatus::Unavailable,
        }
    }

    fn classify(
        config: &Config,
        kind: Kind,
        result: Result<Zeroizing<Vec<u8>>, CredentialStatus>,
    ) -> CredentialStatus {
        match result {
            Ok(bytes) if valid(config, kind, &bytes) => CredentialStatus::Ready,
            Ok(_) => CredentialStatus::Invalid,
            Err(status) => status,
        }
    }

    fn valid(config: &Config, kind: Kind, bytes: &[u8]) -> bool {
        match kind {
            Kind::Moodle => config
                .moodle
                .as_ref()
                .and_then(|moodle| moodle.policy().ok())
                .zip(std::str::from_utf8(bytes).ok())
                .is_some_and(|(policy, url)| policy.validate_moodle_url(url).is_ok()),
            Kind::Notion => !bytes.is_empty() && bytes.iter().all(u8::is_ascii_graphic),
            Kind::WebClass => Pair::decode(bytes).is_ok(),
        }
    }

    fn prompt(label: &str) -> Result<Zeroizing<String>, CredentialStatus> {
        rpassword::prompt_password(label)
            .map(Zeroizing::new)
            .map_err(|_| CredentialStatus::Unavailable)
    }

    fn confirm_replace(exists: bool) -> Result<(), CredentialStatus> {
        if exists
            && !prompt("Replace existing credential? [y/N]: ")?
                .trim()
                .eq_ignore_ascii_case("y")
        {
            return Err(CredentialStatus::Cancelled);
        }
        Ok(())
    }

    pub(in crate::cli) fn register(
        config: &Config,
        target: &str,
        kind: Kind,
    ) -> Result<(), CredentialStatus> {
        if !io::stdin().is_terminal() {
            return Err(CredentialStatus::Unavailable);
        }
        let service = service_name(target);
        #[cfg(target_os = "macos")]
        let registration = super::macos::Registration::open(&service, kind.code())?;
        #[cfg(target_os = "macos")]
        let exists = registration.exists();
        #[cfg(windows)]
        let entry = entry(&service, kind.code())?;
        #[cfg(windows)]
        let exists = match entry.get_attributes() {
            Ok(_) => true,
            Err(Error::NoEntry) => false,
            Err(_) => return Err(CredentialStatus::Unavailable),
        };
        confirm_replace(exists)?;
        let bytes = match kind {
            Kind::Moodle => Zeroizing::new(
                prompt("Moodle calendar URL (hidden): ")?
                    .as_bytes()
                    .to_vec(),
            ),
            Kind::Notion => Zeroizing::new(prompt("Notion token (hidden): ")?.as_bytes().to_vec()),
            Kind::WebClass => {
                let id = prompt("WebClass ID (hidden): ")?;
                let password = prompt("WebClass password (hidden): ")?;
                #[derive(serde::Serialize)]
                #[serde(rename_all = "camelCase")]
                struct Encoded<'a> {
                    university_id: &'a str,
                    password: &'a str,
                }
                Zeroizing::new(
                    serde_json::to_vec(&Encoded {
                        university_id: &id,
                        password: &password,
                    })
                    .map_err(|_| CredentialStatus::Invalid)?,
                )
            }
        };
        if !valid(config, kind, &bytes) {
            return Err(CredentialStatus::Invalid);
        }
        #[cfg(target_os = "macos")]
        {
            registration
                .save(&bytes)
                .map_err(|_| CredentialStatus::Unavailable)
        }
        #[cfg(windows)]
        {
            entry
                .set_secret(&bytes)
                .map_err(|_| CredentialStatus::Unavailable)
        }
    }

    #[cfg(test)]
    #[test]
    fn classifies_missing_or_malformed_credentials_without_accessing_the_os_store() {
        let config = super::super::tests::config();
        assert_eq!(
            classify(&config, Kind::Notion, Err(read_error(Error::NoEntry))),
            CredentialStatus::Missing
        );
        assert_eq!(
            classify(
                &config,
                Kind::Notion,
                Err(read_error(Error::NoDefaultStore))
            ),
            CredentialStatus::Unavailable
        );
        assert_eq!(
            classify(
                &config,
                Kind::WebClass,
                Ok(Zeroizing::new(b"not a credential pair".to_vec()))
            ),
            CredentialStatus::Invalid
        );
        assert!(valid(&config, Kind::Notion, b"synthetic-token"));
        assert!(!valid(&config, Kind::Notion, b"synthetic-token\r\n"));
        assert!(client_from_secret(Zeroizing::new(b"synthetic-token".to_vec())).is_ok());
        assert_eq!(
            client_from_secret(Zeroizing::new(vec![0xff])).err(),
            Some(CredentialStatus::Invalid)
        );
        assert!(valid(
            &config,
            Kind::WebClass,
            br#"{"universityId":"synthetic","password":"synthetic"}"#
        ));
    }

    #[cfg(all(test, target_os = "macos"))]
    #[test]
    fn trial_credential_items_do_not_alias_each_other_or_the_legacy_item() {
        use assignment_manager::notion::{TrialRole, TrialTarget};

        let config = super::super::tests::config();
        let id = config.target_id().unwrap();
        let target = TrialTarget::new(
            config.notion,
            &id,
            "00000000-0000-4000-8000-000000000011",
            "00000000-0000-4000-8000-000000000012",
        )
        .unwrap();
        let (read_service, read_account) = trial_item(&target, TrialRole::Read);
        let (write_service, write_account) = trial_item(&target, TrialRole::Write);
        assert_ne!(read_service, write_service);
        assert_ne!(read_service, service_name(&id));
        assert_ne!(write_service, service_name(&id));
        assert_ne!(read_account, write_account);
    }

    #[cfg(all(test, target_os = "macos"))]
    #[test]
    #[ignore = "requires the user's unlocked macOS login Keychain"]
    fn macos_keychain_round_trip() {
        use security_framework::os::macos::keychain::SecKeychain;
        use std::process::{Command, Stdio};

        // This namespace cannot be selected by any CLI config.
        let nonce = tempfile::tempdir().unwrap();
        let name = nonce.path().file_name().unwrap().to_str().unwrap();
        let service = format!("io.assignment-manager.notion-cli.test.{name}");
        let config = super::super::tests::config();
        let kind = Kind::Notion;
        let record = entry(&service, kind.code()).unwrap();
        assert_eq!(
            classify(&config, kind, read_secret(&service, kind.code())),
            CredentialStatus::Missing
        );

        struct RemoveTestRecord<'a>(&'a Entry);
        impl Drop for RemoveTestRecord<'_> {
            fn drop(&mut self) {
                let _ = self.0.delete_credential();
            }
        }
        let _cleanup = RemoveTestRecord(&record);

        let stale = super::macos::Registration::open(&service, kind.code()).unwrap();
        assert!(!stale.exists());
        for (value, expected) in [
            (b"synthetic-token".as_slice(), CredentialStatus::Ready),
            (b"replacement-token", CredentialStatus::Ready),
            (b"malformed token", CredentialStatus::Invalid),
        ] {
            let registration = super::macos::Registration::open(&service, kind.code()).unwrap();
            assert_eq!(registration.exists(), value != b"synthetic-token");
            registration.save(value).unwrap_or_else(|error| {
                panic!("saving test item {service} ({expected:?}): {error}")
            });
            let loaded = read_secret(&service, kind.code());
            assert!(loaded.as_ref().is_ok_and(|bytes| bytes.as_slice() == value));
            assert_eq!(classify(&config, kind, loaded), expected);
        }
        assert!(stale.save(b"unconfirmed-token").is_err());
        assert_eq!(
            classify(&config, kind, read_secret(&service, kind.code())),
            CredentialStatus::Invalid
        );
        record.delete_credential().unwrap();
        assert_eq!(
            classify(&config, kind, read_secret(&service, kind.code())),
            CredentialStatus::Missing
        );

        // Only the security tool is trusted for this dedicated fixture item.
        let security = "/usr/bin/security";
        struct RemoveProtectedRecord<'a>(&'a str, &'a str);
        impl RemoveProtectedRecord<'_> {
            fn remove(&self) -> bool {
                Command::new("/usr/bin/security")
                    .args(["delete-generic-password", "-s", self.0, "-a", self.1])
                    .output()
                    .is_ok_and(|output| output.status.success())
            }
        }
        impl Drop for RemoveProtectedRecord<'_> {
            fn drop(&mut self) {
                self.remove();
            }
        }
        let cleanup_protected = RemoveProtectedRecord(&service, kind.code());
        let status = Command::new(security)
            .args([
                "add-generic-password",
                "-s",
                &service,
                "-a",
                kind.code(),
                "-w",
                "malformed fixture token",
                "-T",
                security,
            ])
            .stdin(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "test Keychain ACL setup failed");
        let interaction_allowed = SecKeychain::user_interaction_allowed().unwrap();
        {
            let _no_ui = super::macos::suppress_interaction_if(true).unwrap();
            assert!(!SecKeychain::user_interaction_allowed().unwrap());
            assert_eq!(
                classify(&config, kind, read_secret(&service, kind.code())),
                CredentialStatus::Unavailable
            );
            assert!(!SecKeychain::user_interaction_allowed().unwrap());
        }
        assert_eq!(
            SecKeychain::user_interaction_allowed().unwrap(),
            interaction_allowed
        );
        assert!(
            cleanup_protected.remove(),
            "cannot delete test item {service}"
        );
        assert_eq!(
            classify(&config, kind, read_secret(&service, kind.code())),
            CredentialStatus::Missing
        );
    }
}
