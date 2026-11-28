//! Todoist API v1 transport and models.

mod client;
mod model;
mod sync;
pub(crate) use sync::encode_batch;
#[cfg(test)]
pub(crate) mod tests;

pub use client::{TodoistClient, TodoistError};
pub use model::{Account, CompletedTask, CompletedTaskHistory, DueDate, Project, Task, TaskDue};
pub use sync::{
    CommandOutcome, CommandResult, DueChange, FixedDue, SyncCommand, SyncError, TaskDetails,
};
