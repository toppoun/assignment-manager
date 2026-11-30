//! Test-build-only exclusion for the binary's unit tests (Phase 3E-5C-1B).
//!
//! A child being spawned holds a copy of every descriptor of this process
//! until `exec`. An `flock` that a parallel test has just closed can then
//! still be held by that child, and the test's next lock attempt in this
//! process fails with `Busy`. The library's own gate is compiled only into the
//! library's unit tests, so the binary's tests use this narrower scheme:
//!
//! - A test that opens OS lock files in this process (directly or through a
//!   CLI action) holds [`os_lock_scope`] for its whole body.
//! - [`spawn`] waits until no such test is running, releases the caller's own
//!   scope for the duration of `Command::spawn`, and takes it back afterwards.
//!
//! No other lock is taken while holding either side, and nothing waits on a
//! child while holding the exclusive side. Locks held by other processes are
//! unaffected, so tests of cross-process exclusion keep their meaning.

use std::{
    cell::RefCell,
    io,
    marker::PhantomData,
    process::{Child, Command},
    sync::{PoisonError, RwLock, RwLockReadGuard},
};

static GATE: RwLock<()> = RwLock::new(());

thread_local! {
    static HELD: RefCell<Option<RwLockReadGuard<'static, ()>>> = const { RefCell::new(None) };
}

fn shared() -> RwLockReadGuard<'static, ()> {
    GATE.read().unwrap_or_else(PoisonError::into_inner)
}

/// Declare first in the test so that it drops after every lock the test opened.
#[must_use]
pub(crate) struct OsLockScope(PhantomData<*const ()>);

pub(crate) fn os_lock_scope() -> OsLockScope {
    HELD.with(|held| {
        let mut held = held.borrow_mut();
        assert!(held.is_none(), "nested OS lock scope");
        *held = Some(shared());
    });
    OsLockScope(PhantomData)
}

impl Drop for OsLockScope {
    fn drop(&mut self) {
        HELD.with(|held| drop(held.borrow_mut().take()));
    }
}

/// Spawn a child while no test of this process holds OS lock descriptors.
pub(crate) fn spawn(command: &mut Command) -> io::Result<Child> {
    let had_scope = HELD.with(|held| held.borrow_mut().take()).is_some();
    let result = {
        let _exclusive = GATE.write().unwrap_or_else(PoisonError::into_inner);
        command.spawn()
    };
    if had_scope {
        HELD.with(|held| *held.borrow_mut() = Some(shared()));
    }
    result
}
