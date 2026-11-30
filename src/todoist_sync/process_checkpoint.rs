use std::{cell::RefCell, fs, io::Read, path::PathBuf};

use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

#[path = "hot_journal_fixture.rs"]
mod hot_journal_fixture;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum Checkpoint {
    Prepared,
    MayHaveSent,
    BeforeReceipt,
    AfterReceipt,
    Confirmed,
    RestoreStopSaved,
    RestoreBeforeReplace,
    RestoreAfterReplace,
    RestoreValidating,
    CancelBeforeReplace,
    CancelAfterReplace,
    CancelValidating,
    CancelGrantsRevoked,
    CancelBeforeRelease,
    CancelAfterRelease,
}

thread_local! {
    static STOP: RefCell<Option<(Checkpoint, PathBuf)>> = const { RefCell::new(None) };
}

pub(super) fn arm(checkpoint: Checkpoint, marker: PathBuf) {
    STOP.set(Some((checkpoint, marker)));
}

pub(super) fn reached(checkpoint: Checkpoint) {
    STOP.with_borrow(|stop| {
        if let Some((_, marker)) = stop.as_ref().filter(|(point, _)| *point == checkpoint) {
            fs::write(marker, []).expect("publish process checkpoint");
            // The parent owns the write end and terminates the child at this point.
            let result = std::io::stdin().read_exact(&mut [0]);
            panic!("checkpoint parent disappeared or released the child: {result:?}");
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CommitBoundary {
    Prepared,
    MayHaveSent,
    RemoteSucceeded,
    Confirmed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(super) enum CommitFault {
    Busy(CommitBoundary),
    HotJournal(CommitBoundary),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(super) enum IntentTable {
    Metadata,
    Completion,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct IntentSnapshot {
    pub state: String,
    pub task_id: Option<String>,
    pub managed_content: Option<String>,
    pub baseline: Option<String>,
}

pub(super) fn intent_snapshot(
    conn: &Connection,
    table: IntentTable,
    uuid: &str,
) -> Option<IntentSnapshot> {
    let table = match table {
        IntentTable::Metadata => "intents",
        IntentTable::Completion => "completion_intents",
    };
    conn.query_row(
        &format!(
            "SELECT i.state, b.task_id, b.managed_content, c.evidence_json
                  FROM {table} i LEFT JOIN bindings b USING (page_id)
                  LEFT JOIN completion_baselines c USING (page_id) WHERE i.uuid = ?1"
        ),
        [uuid],
        |row| {
            Ok(IntentSnapshot {
                state: row.get(0)?,
                task_id: row.get(1)?,
                managed_content: row.get(2)?,
                baseline: row.get(3)?,
            })
        },
    )
    .optional()
    .unwrap()
}

#[derive(Serialize, Deserialize)]
pub(super) struct CommitWitness {
    pub boundary: CommitBoundary,
    pub table: IntentTable,
    pub uuid: String,
    pub pending: IntentSnapshot,
    pub journal_mode: String,
    pub synchronous: i64,
    pub busy_timeout: i64,
}

#[derive(Serialize)]
pub(super) struct SqliteFailure {
    pub code: String,
    pub extended_code: i32,
    pub message: Option<String>,
}

pub(super) fn sqlite_failure(error: &rusqlite::Error) -> SqliteFailure {
    let rusqlite::Error::SqliteFailure(code, message) = error else {
        panic!("expected a SQLite error, got {error:?}");
    };
    SqliteFailure {
        code: format!("{:?}", code.code),
        extended_code: code.extended_code,
        message: message.clone(),
    }
}

thread_local! {
    static COMMIT_FAULT: RefCell<Option<(CommitFault, PathBuf)>> = const { RefCell::new(None) };
}

pub(super) fn arm_commit_fault(fault: CommitFault, directory: PathBuf) {
    COMMIT_FAULT.set(Some((fault, directory)));
}

pub(super) struct CommitProbe(PathBuf);

impl CommitProbe {
    pub(super) fn record(self, result: &rusqlite::Result<()>) {
        let failure = result.as_ref().err().map(sqlite_failure);
        fs::write(
            self.0.join("commit-result.json"),
            serde_json::to_vec(&failure).unwrap(),
        )
        .unwrap();
    }
}

/// The DML and its checks already succeeded. Stop before calling SQLite COMMIT.
pub(super) fn before_commit(
    tx: &Transaction<'_>,
    boundary: CommitBoundary,
    table: IntentTable,
    uuid: &str,
) -> Option<CommitProbe> {
    let (fault, directory) = COMMIT_FAULT.with_borrow(|configured| {
        configured
            .as_ref()
            .filter(|(fault, _)| {
                let (CommitFault::Busy(point) | CommitFault::HotJournal(point)) = fault;
                *point == boundary
            })
            .cloned()
    })?;
    assert!(!tx.is_autocommit());
    let witness = CommitWitness {
        boundary,
        table,
        uuid: uuid.into(),
        pending: intent_snapshot(tx, table, uuid).unwrap(),
        journal_mode: tx
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap(),
        synchronous: tx
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap(),
        busy_timeout: tx
            .pragma_query_value(None, "busy_timeout", |row| row.get(0))
            .unwrap(),
    };
    fs::write(
        directory.join("commit-witness.json"),
        serde_json::to_vec(&witness).unwrap(),
    )
    .unwrap();
    fs::write(directory.join("commit-ready"), []).unwrap();
    let mut permit = [0];
    std::io::stdin()
        .read_exact(&mut permit)
        .expect("parent releases SQLite checkpoint");
    assert_eq!(permit, [b'c']);

    if matches!(fault, CommitFault::HotJournal(_)) {
        hot_journal_fixture::spill_and_wait(tx, &directory.join("journal-flushed"));
    }
    Some(CommitProbe(directory))
}
