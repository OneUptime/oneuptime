//! What OneUptime AI writes into code repositories from a chat (Node's `CodeWriteTools.ts` and
//! the files beside it): a commit to a branch, or a pull request from a branch of its own
//! ([`actions`]).
//!
//! Each file is written whole, from what the model was shown of it. So a read keeps the version
//! it showed ([`seen`]), the card says what a change would write over that was never seen
//! ([`proposal`], [`words`]), an approved change is made only on the versions its card was shown
//! on ([`approved`]), and the values that were hidden from the model are written back as the
//! file has them ([`values`]).

pub(crate) mod actions;
mod approved;
mod asked;
mod changes;
pub(crate) mod lines;
mod on_branch;
mod policy;
mod proposal;
mod proposed_on;
pub(crate) mod seen;
pub(crate) mod values;
pub(crate) mod words;

use std::sync::{Arc, OnceLock};

use crate::code_task::{CodeTaskApiState, RepositoryReaders};
use crate::policy_gateway::PolicyGateway;
use crate::production_review::scope::ProductionReviewScope;
use crate::setup_actions::ActionFailure;

/// What a branch of OneUptime AI's own is named after (`AI_BRANCH_PREFIX`).
const AI_BRANCH_PREFIX: &str = "oneuptime-ai";

/// What code is written with.
struct CodeChanges {
    /// The repositories, on their code hosts.
    readers: RepositoryReaders,
    /// The project's policies, which decide what may be written.
    policy: PolicyGateway,
}

static INSTALLED: OnceLock<CodeChanges> = OnceLock::new();

/// Installs what this server writes code with, out of Code's `code` state (once, at boot):
/// `false` when it already was.
pub fn install_code_changes(code: &CodeTaskApiState) -> bool {
    let scope = ProductionReviewScope::new(Arc::new(code.telemetry_scope()));
    INSTALLED
        .set(CodeChanges {
            readers: code.readers().clone(),
            policy: PolicyGateway::new(code.pool().clone())
                .with_production_review_scope(Arc::new(scope)),
        })
        .is_ok()
}

/// Whether this server writes code.
pub fn is_code_changes_installed() -> bool {
    INSTALLED.get().is_some()
}

fn installed() -> Result<&'static CodeChanges, ActionFailure> {
    INSTALLED.get().ok_or_else(|| {
        ActionFailure::Failed("This server writes no repository's code.".to_string())
    })
}
