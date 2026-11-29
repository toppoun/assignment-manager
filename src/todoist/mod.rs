//! Todoist API v1 transport and models.

mod client;
mod model;
mod sync;
pub(crate) use sync::{encode_batch, valid_uuid};
#[cfg(test)]
pub(crate) mod tests;

#[doc(hidden)]
pub use client::{CompletionProbe, CompletionWriteProbe};
pub use client::{TodoistClient, TodoistError};
pub use model::{
    Account, CompletedTask, CompletedTaskHistory, DueDate, Project, ProjectVisibility, Task,
    TaskDetail, TaskDue,
};
pub use sync::{
    CommandOutcome, CommandResult, DueChange, FixedDue, SyncCommand, SyncError, TaskDetails,
};
