pub mod actions;
pub mod domain;
pub mod import;
pub mod moodle;
pub mod moodle_http;
pub mod notion;
pub mod observation;
pub mod persistence;
pub mod query;
mod request_gate;
pub use request_gate::{RateLimit, RateLimitRecord};
pub mod sync;
pub mod todoist;
pub mod todoist_sync;
pub mod university_network;
pub mod webclass;
pub mod webclass_auth;
#[cfg(any(windows, target_os = "macos"))]
pub mod webclass_browser;
pub mod webclass_http;
#[cfg(windows)]
pub mod windows_credentials;
#[cfg(windows)]
mod windows_moodle_tls;
#[cfg(windows)]
mod windows_moodle_vpn;

pub mod secured_sync;
#[cfg(test)]
pub(crate) mod test_spawn_gate;
