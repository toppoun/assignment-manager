//! Test-build-only exclusion between OS file-lock attempts and child spawns.
//!
//! `flock` belongs to the open file description. While a child is being
//! spawned it holds a copy of every descriptor of this process until `exec`
//! closes the close-on-exec ones, so a lock that a parallel test has just
//! closed can still be held by that child. `Command::spawn` returns only after
//! that point, so a lock attempt that cannot overlap an in-flight spawn never
//! sees such a stale holder. Locks held by other processes are unaffected.
//!
//! Guards cover only the non-blocking lock call or the `spawn` call itself:
//! no other lock is taken inside either, and nothing waits on a child while
//! holding one. See docs/HANDOFF.md (Phase 3E-5C-1A/1B).

use std::{
    io,
    process::{Child, Command},
    sync::{PoisonError, RwLock},
};

static GATE: RwLock<()> = RwLock::new(());

/// Run one non-blocking OS lock attempt outside any in-flight child spawn.
pub(crate) fn lock_attempt<T>(attempt: impl FnOnce() -> T) -> T {
    let _guard = GATE.read().unwrap_or_else(PoisonError::into_inner);
    attempt()
}

/// Spawn a child from test code; the guard is released when `spawn` returns.
pub(crate) fn spawn(command: &mut Command) -> io::Result<Child> {
    let _guard = GATE.write().unwrap_or_else(PoisonError::into_inner);
    command.spawn()
}

/// Append one line per `Busy` to the file named by `AM_BUSY_DIAG`, so that
/// regressions can separate intended contention from unexpected failures.
pub(crate) fn record_busy(source: &str, detail: impl FnOnce() -> String) {
    use std::io::Write;
    let Some(path) = std::env::var_os("AM_BUSY_DIAG") else {
        return;
    };
    let trace = std::backtrace::Backtrace::force_capture().to_string();
    let stage = trace
        .lines()
        .map(str::trim)
        .filter(|line| line.contains("assignment_manager::") && !line.contains("test_spawn_gate"))
        .map(|line| line.trim_start_matches(|c: char| c.is_ascii_digit() || c == ':'))
        .map(str::trim)
        .take(5)
        .collect::<Vec<_>>()
        .join(" <- ");
    let line = format!(
        "pid={} thread={} source={source} {} stage={stage}\n",
        std::process::id(),
        std::thread::current().name().unwrap_or("-"),
        detail()
    );
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}
