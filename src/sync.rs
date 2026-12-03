//! Read-only acquisition and validation of university assignments.

mod acquisition;

use std::error::Error;
use std::fmt;

pub use acquisition::{
    AcquiredAssignments, AcquiredWebClassCourses, MoodleAcquisition, MoodleAcquisitionError,
    SourceCourse, WebClassAcquisition, WebClassAcquisitionAttempt, WebClassCourseCheck,
    WebClassCourseListError, acquire_moodle, acquire_moodle_calendar,
    acquire_moodle_with_diagnostic, acquire_webclass_group, acquire_webclass_once,
    acquire_webclass_with_reauth, login_and_acquire_webclass_courses,
    observe_webclass_saml_before_consent,
};
#[cfg(any(windows, target_os = "macos"))]
pub(crate) use acquisition::{validate_webclass_contents_json, validate_webclass_courses_json};

use crate::webclass_auth::HoseiCredentials;

/// Fixed stage classifications only; source payloads and underlying errors are discarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoodleSyncError {
    Fetch,
    Parse,
    Validation,
}

impl fmt::Display for MoodleSyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Fetch => "Moodle sync fetch failed",
            Self::Parse => "Moodle sync parse failed",
            Self::Validation => "Moodle sync candidate validation failed",
        })
    }
}

// No source chain can expose a URL, response body or identity.
impl Error for MoodleSyncError {}

/// Fixed stage classifications only; no group ID, payload, cookie or underlying error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebClassSyncError {
    AuthExpired,
    Fetch,
    Parse,
    CourseValidation,
    Map,
    Validation,
}

impl fmt::Display for WebClassSyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AuthExpired => "WebClass sync authentication expired",
            Self::Fetch => "WebClass sync fetch failed",
            Self::Parse => "WebClass sync parse failed",
            Self::CourseValidation => "WebClass sync course list validation failed",
            Self::Map => "WebClass sync mapping failed",
            Self::Validation => "WebClass sync candidate validation failed",
        })
    }
}

// Discard causes rather than exposing source data through an error chain.
impl Error for WebClassSyncError {}

/// Obtain credentials only when requested and lend them to one login attempt.
///
/// Providers acquire their owned secret values inside this method and release them
/// before returning. Invoke the callback exactly once on successful acquisition,
/// or return `None` without invoking it when unavailable, cancelled or failed.
/// The callback accepts any credential lifetime; its result cannot borrow those
/// credentials. No Debug, Clone, serialization or credential storage is required.
///
/// Credentials cannot escape through the callback's result:
/// ```compile_fail
/// use assignment_manager::sync::WebClassCredentialProvider;
/// use assignment_manager::webclass_auth::HoseiCredentials;
/// fn retain_credentials(
///     provider: &mut impl WebClassCredentialProvider,
/// ) -> HoseiCredentials<'_> {
///     provider.with_credentials(|credentials| credentials).unwrap()
/// }
/// ```
pub trait WebClassCredentialProvider {
    fn with_credentials<R>(
        &mut self,
        use_credentials: impl FnOnce(HoseiCredentials<'_>) -> R,
    ) -> Option<R>;
}

/// Safe classifications only. `Sync` retains only the fixed sync category, not a cause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebClassReauthSyncError {
    Sync(WebClassSyncError),
    CredentialsUnavailable,
    AuthenticationFailed,
}

impl fmt::Display for WebClassReauthSyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sync(category) => category.fmt(f),
            Self::CredentialsUnavailable => f.write_str("WebClass sync credentials unavailable"),
            Self::AuthenticationFailed => f.write_str("WebClass sync reauthentication failed"),
        }
    }
}

// Even the safe sync category is not exposed as an underlying error chain.
impl Error for WebClassReauthSyncError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_errors_have_fixed_display_debug_and_no_source() {
        for (error, debug, display) in [
            (MoodleSyncError::Fetch, "Fetch", "Moodle sync fetch failed"),
            (MoodleSyncError::Parse, "Parse", "Moodle sync parse failed"),
            (
                MoodleSyncError::Validation,
                "Validation",
                "Moodle sync candidate validation failed",
            ),
        ] {
            assert_eq!(format!("{error:?}"), debug);
            assert_eq!(error.to_string(), display);
            assert!(error.source().is_none());
        }
    }

    #[test]
    fn webclass_sync_errors_have_fixed_display_debug_and_no_source() {
        for (error, debug, display) in [
            (
                WebClassSyncError::AuthExpired,
                "AuthExpired",
                "WebClass sync authentication expired",
            ),
            (
                WebClassSyncError::Fetch,
                "Fetch",
                "WebClass sync fetch failed",
            ),
            (
                WebClassSyncError::Parse,
                "Parse",
                "WebClass sync parse failed",
            ),
            (
                WebClassSyncError::CourseValidation,
                "CourseValidation",
                "WebClass sync course list validation failed",
            ),
            (
                WebClassSyncError::Map,
                "Map",
                "WebClass sync mapping failed",
            ),
            (
                WebClassSyncError::Validation,
                "Validation",
                "WebClass sync candidate validation failed",
            ),
        ] {
            assert_eq!(format!("{error:?}"), debug);
            assert_eq!(error.to_string(), display);
            assert!(error.source().is_none());
        }
    }

    #[test]
    fn reauth_sync_errors_have_fixed_display_debug_and_no_source() {
        for category in [
            WebClassSyncError::AuthExpired,
            WebClassSyncError::Fetch,
            WebClassSyncError::Parse,
            WebClassSyncError::CourseValidation,
            WebClassSyncError::Map,
            WebClassSyncError::Validation,
        ] {
            let error = WebClassReauthSyncError::Sync(category);
            assert_eq!(format!("{error:?}"), format!("Sync({category:?})"));
            assert_eq!(error.to_string(), category.to_string());
            assert!(error.source().is_none());
        }
        for (error, debug, display) in [
            (
                WebClassReauthSyncError::CredentialsUnavailable,
                "CredentialsUnavailable",
                "WebClass sync credentials unavailable",
            ),
            (
                WebClassReauthSyncError::AuthenticationFailed,
                "AuthenticationFailed",
                "WebClass sync reauthentication failed",
            ),
        ] {
            assert_eq!(format!("{error:?}"), debug);
            assert_eq!(error.to_string(), display);
            assert!(error.source().is_none());
        }
    }
}
