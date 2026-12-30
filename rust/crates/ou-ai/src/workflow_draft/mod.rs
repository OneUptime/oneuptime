//! A change to a workflow's steps, written as a draft of the whole workflow and saved after
//! somebody approved it (Node's `Types/Workflow/WorkflowDraft`, `WorkflowDraftRebase` and
//! `WorkflowDraftSeen`).
//!
//! - [`stored`]: the steps and connections of a saved graph, the draft the model is shown of
//!   it, and what differs between two graphs.
//! - [`rebase`]: what a change was proposed on, and the change made on top of what was saved
//!   since.
//! - [`seen`]: what the model was shown of a workflow, and what a change of it would undo that
//!   was saved after that.
//! - [`shown`]: the steps as the model is shown them, and the settings it wrote back hidden.
//!
//! Pure: no database, no clock. A step is told apart by a fingerprint, which is keyed: it reads
//! the settings as they are saved, secrets too, and goes back to the model with the change.

pub(crate) mod rebase;
pub(crate) mod seen;
pub(crate) mod shown;
pub(crate) mod stored;

#[cfg(test)]
mod tests;

use ou_crypto::{derive_purpose_key, hmac_sha256_hex};
use ou_workflow::builder::catalog;

/// What the key of the fingerprints is derived for (`STEP_FINGERPRINT_KEY_LABEL`).
const STEP_FINGERPRINT_KEY_LABEL: &str = "workflow-draft-step-fingerprint";
/// 64 bits: enough to tell a step that changed from one that did not
/// (`STEP_FINGERPRINT_LENGTH`).
const STEP_FINGERPRINT_LENGTH: usize = 16;

/// Makes the fingerprints of steps, with a key of the installation's own for this alone
/// (`fingerprintWorkflowStep`).
#[derive(Clone)]
pub(crate) struct StepFingerprints {
    key: [u8; 32],
}

impl StepFingerprints {
    /// By the key the installation signs with (`TokenSigningKey`).
    pub(crate) fn new(signing_key: &str) -> Self {
        Self {
            key: derive_purpose_key(signing_key, STEP_FINGERPRINT_KEY_LABEL),
        }
    }

    /// The fingerprint of a step's text.
    fn of(&self, text: &str) -> String {
        let mut fingerprint = hmac_sha256_hex(&self.key, text.as_bytes());
        fingerprint.truncate(STEP_FINGERPRINT_LENGTH);
        fingerprint
    }
}

/// A step by the Builder's title for it (`titleOfStep`).
pub(crate) fn title_of_step(component_id: &str) -> String {
    catalog().component(component_id).map_or_else(
        || component_id.to_string(),
        |component| component.title.clone(),
    )
}
