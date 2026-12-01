//! Credential- and scope-bound Notion status updates for completion sync.

use serde::Serialize;
use serde_json::{Value, json};

use super::{
    AssignmentCompletion, AssignmentReadProperties, NotionClient, NotionError,
    apply::explicitly_rejected,
    wire::{checked_page_id, property_id, uuid},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotionCompletionTarget {
    pub data_source_id: String,
    pub parent_database_id: String,
    pub writer_bot_id: String,
    pub status_property_id: String,
    pub complete_option_id: String,
}

impl NotionCompletionTarget {
    pub fn normalized(mut self) -> Result<Self, NotionError> {
        self.data_source_id = uuid(&self.data_source_id).ok_or(NotionError::Configuration)?;
        self.parent_database_id =
            uuid(&self.parent_database_id).ok_or(NotionError::Configuration)?;
        self.writer_bot_id = uuid(&self.writer_bot_id).ok_or(NotionError::Configuration)?;
        if !property_id(&self.status_property_id)
            || self.status_property_id.len() > 256
            || self.complete_option_id.is_empty()
            || self.complete_option_id.len() > 256
            || self
                .complete_option_id
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return Err(NotionError::Configuration);
        }
        Ok(self)
    }
}

/// A dedicated client scope. The completion workflow supplies approval and
/// durable intent before the crate-private status mutation can be dispatched.
pub struct NotionCompletionWriter<'a> {
    client: &'a NotionClient,
    target: NotionCompletionTarget,
}

impl<'a> NotionCompletionWriter<'a> {
    pub fn new(
        client: &'a NotionClient,
        target: NotionCompletionTarget,
    ) -> Result<Self, NotionError> {
        Ok(Self {
            client,
            target: target.normalized()?,
        })
    }

    pub fn target(&self) -> &NotionCompletionTarget {
        &self.target
    }

    pub(crate) fn rate_limit_record(&self) -> crate::RateLimitRecord {
        self.client.rate_limit_record()
    }

    pub fn verify_identity(&self) -> Result<(), NotionError> {
        self.client.verify_bot(&self.target.writer_bot_id)
    }

    pub(crate) fn observe(
        &self,
        page_id: &str,
        properties: &AssignmentReadProperties,
    ) -> Result<VerifiedCompletionPage<'_>, NotionError> {
        if properties.status != self.target.status_property_id
            || !properties
                .completed_status_ids
                .contains(&self.target.complete_option_id)
        {
            return Err(NotionError::Configuration);
        }
        self.client.require_api_write_origin()?;
        self.verify_identity()?;
        let observation = self.client.read_scoped_assignment_completion(
            &self.target.data_source_id,
            Some(&self.target.parent_database_id),
            page_id,
            properties,
        )?;
        Ok(VerifiedCompletionPage {
            client: self.client,
            target: &self.target,
            observation,
        })
    }
}

pub(crate) struct VerifiedCompletionPage<'a> {
    client: &'a NotionClient,
    target: &'a NotionCompletionTarget,
    observation: AssignmentCompletion,
}

impl<'a> VerifiedCompletionPage<'a> {
    pub(crate) fn observation(&self) -> &AssignmentCompletion {
        &self.observation
    }

    pub(crate) fn prepare_patch(
        self,
        expected_option: &str,
    ) -> Result<CompletionPatch<'a>, NotionError> {
        if !self
            .observation
            .status
            .as_ref()
            .is_some_and(|(option, done)| !done && option == expected_option)
        {
            return Err(NotionError::Conflict);
        }
        Ok(CompletionPatch {
            client: self.client,
            target: self.target,
            page_id: self.observation.page_id,
        })
    }
}

pub(crate) enum CompletionPatchOutcome {
    Acknowledged,
    Rejected,
    Unknown(NotionError),
}

/// A single status value, with its approved scope and verified page, constructed
/// exclusively by the completion writer.
pub(crate) struct CompletionPatch<'a> {
    client: &'a NotionClient,
    target: &'a NotionCompletionTarget,
    page_id: String,
}

impl CompletionPatch<'_> {
    pub(super) fn permits_client(&self, client: &NotionClient) -> bool {
        std::ptr::eq(self.client, client)
    }

    pub(super) fn page_id(&self) -> &str {
        &self.page_id
    }

    pub(super) fn body(&self) -> Value {
        json!({"properties": {
            (&self.target.status_property_id): {"status": {"id": self.target.complete_option_id}}
        }})
    }

    pub(crate) fn send(self) -> CompletionPatchOutcome {
        let response = match self.client.send_completion_patch(&self) {
            Ok(response) => response,
            // Nothing establishes that a blocked write was not applied, so the
            // saved intent stays unresolved.
            Err(err @ NotionError::RequestBlocked) => return CompletionPatchOutcome::Unknown(err),
            Err(err) if explicitly_rejected(err) => return CompletionPatchOutcome::Rejected,
            Err(err) => return CompletionPatchOutcome::Unknown(err),
        };
        let valid_page = checked_page_id(
            &response,
            &self.target.data_source_id,
            &self.target.parent_database_id,
        )
        .is_ok_and(|id| id == self.page_id);
        // PATCH can echo other properties. Only the unique status entry with
        // the saved property ID and the exact approved option proves an ack.
        let option =
            super::wire::page_property(&response, &self.target.status_property_id, "status")
                .ok()
                .and_then(|status| status["id"].as_str());
        if valid_page && option == Some(self.target.complete_option_id.as_str()) {
            CompletionPatchOutcome::Acknowledged
        } else {
            CompletionPatchOutcome::Unknown(NotionError::InvalidResponse)
        }
    }
}
