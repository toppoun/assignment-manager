//! Test-only checkpoint shared by the StateStore and CLI suites.

use std::{fs, io::Read, path::Path};

pub(crate) fn spill_and_wait(tx: &rusqlite::Transaction<'_>, marker: &Path) -> ! {
    // SQLite syncs the rollback journal before spilling dirty database pages.
    tx.cache_flush().expect("spill uncommitted SQLite pages");
    assert!(!tx.is_autocommit());
    fs::write(marker, []).unwrap();
    let result = std::io::stdin().read_exact(&mut [0]);
    panic!("parent should terminate the child after the spill: {result:?}");
}
