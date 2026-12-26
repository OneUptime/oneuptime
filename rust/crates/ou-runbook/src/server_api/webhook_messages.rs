//! What a call to a runbook's webhook is answered when it starts no run (Node's
//! `RunbookWebhookMessages`). Each says what to do about it: the log of the tool that called may
//! be the only place where it is read. The page "Runbook Triggers" quotes some of them.

/// What a call is told while the shared counter cannot be reached, or the run cannot be queued
/// (`counterUnavailable`).
pub const RUNBOOK_WEBHOOK_COUNTER_UNAVAILABLE_MESSAGE: &str =
    "Runbook webhooks cannot start runs right now. Try again in a minute.";

pub(super) const NOT_FOUND: &str = "No runbook webhook answers at this URL. Copy the URL again from the runbook's Triggers page: it changes when someone resets it.";

pub(super) const GET_NOT_ALLOWED: &str = "Send a POST request to start this runbook. A GET request never starts it, so a link preview cannot run it by accident.";

pub(super) const WEBHOOK_OFF: &str = "This runbook's webhook is turned off, so the runbook was not started. Turn it on under the runbook's Triggers.";

pub(super) const RUNBOOK_OFF: &str = "This runbook is turned off, so it was not started. Turn it on with Run this runbook, under the runbook's Settings.";

pub(super) const NO_STEPS: &str =
    "This runbook has no steps to run, so it was not started. Add steps under the runbook's Steps.";

pub(super) const TOO_MANY_CALLS: &str =
    "Too many calls to runbook webhooks from your network. Try again in a minute.";

pub(super) const BODY_TOO_LARGE: &str = "The request body is larger than 64 KB, so the runbook was not started. Send only the values the runbook needs.";

pub(super) const BODY_NOT_AN_OBJECT: &str = "Send a JSON object as the request body, or no body: its top-level values become the run's inputs.";

pub(super) const BODY_TOO_DEEP: &str = "The request body is nested too deeply, so the runbook was not started. Send at most 32 levels of objects and lists.";

pub(super) const NUL_CHARACTER: &str = "A value in the request body contains a NUL character, which a step cannot receive, so the runbook was not started.";

/// Past `limit` runs of the webhook that are not over yet.
pub(super) fn too_many_active_runs(limit: usize) -> String {
    format!("This runbook already has {limit} runs started by its webhook that are queued, running or waiting for someone, so this call did not start another. Wait for one to end, or cancel one.")
}

/// Past `limit` runs that the webhook started within a minute.
pub(super) fn too_many_starts(limit: u64) -> String {
    format!("This runbook's webhook started {limit} runs in the last minute, so this call did not start another. Try again in a minute.")
}
