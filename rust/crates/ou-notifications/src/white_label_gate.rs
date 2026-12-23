//! WHETHER THIS INSTALLATION MAY SHOW ITS OWN NAME AND LOGO (Node's `isWhiteLabelAllowed`).
//!
//! Every email asks before it shows the name, website and logo saved in the Admin Dashboard.
//! The license decides, and only the Enterprise module reads the license, so the server hands
//! this crate the question at start ([`set_white_label_gate`]). There is one gate for the whole
//! process, not one per mail service: mail services are made in many places, and an email must
//! not depend on which of them sends it. The gate is asked for every email, so a license that
//! lapses or is renewed counts from the next email on, with no restart. The Community Edition
//! sets no gate, and its emails always show OneUptime's own name and logo.

use std::sync::Arc;

use parking_lot::RwLock;

static WHITE_LABEL_GATE: RwLock<Option<Arc<dyn Fn() -> bool + Send + Sync>>> = RwLock::new(None);

/// Sets what says whether the installation may show its own name and logo now. The server calls
/// this at start, before it sends anything; called again, the last gate set is the one asked.
///
/// `gate` is called for every email: it answers from what is already in memory.
pub fn set_white_label_gate(gate: Arc<dyn Fn() -> bool + Send + Sync>) {
    *WHITE_LABEL_GATE.write() = Some(gate);
}

/// Whether the installation may show its own name and logo right now: no until a gate is set.
pub(crate) fn is_white_label_allowed() -> bool {
    // Called outside the lock, so a gate that itself sends an email or sets a gate cannot wait
    // for a lock this call holds.
    let gate = WHITE_LABEL_GATE.read().clone();
    gate.is_some_and(|gate| gate())
}
