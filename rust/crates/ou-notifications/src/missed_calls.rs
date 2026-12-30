//! Calls to an incoming call policy that reached nobody (`MissedIncomingCall`): why, the job that
//! tells the policy's owners, and those that end a call whose caller hung up while a text was read
//! to them. `ou_workers::executors::missed_calls` runs them.

use ou_db_pg::job_with_record::JobWithRecord;
use serde_json::json;
use std::time::Duration;
use uuid::Uuid;

mod ended;

pub use ended::{end_forgotten_calls, CallEnd};

/// What the log says of a call to a policy that is switched off.
pub const POLICY_IS_DISABLED: &str = "Policy is disabled";

/// What the log says of a call that none of the policy's rules had somebody for.
pub const NO_ONE_IS_AVAILABLE: &str = "No on-call user available in any escalation rule";

/// What the log says of a call nobody told the end of.
const END_NOT_TOLD: &str = "OneUptime was not told how this call ended. Most likely the caller hung up while a message was read to them.";

/// The job that tells the policy's owners.
pub const TELL_OWNERS_OF_MISSED_CALL_JOB: &str =
    "IncomingCallPolicyOwner:SendMissedCallNotification";

/// The job that ends a call its provider said is over ([`CallEnd`]).
pub const END_CALL_JOB: &str = "IncomingCallPolicy:EndCall";

/// The job that ends the calls nobody told the end of ([`end_forgotten_calls`]).
pub const END_FORGOTTEN_CALLS_JOB: &str = "IncomingCallPolicy:EndForgottenCalls";

/// Why a call reached nobody.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissedCallReason {
    /// Every rule was tried, and nobody answered.
    NoAnswer,
    /// The caller hung up before anybody answered.
    CallerHungUp,
    /// Most likely they did as well, but nobody told OneUptime, as its log says.
    EndNotTold,
    /// Nobody was rung, as no rule had anybody.
    NoOneAvailable,
    /// Nobody was rung, as the policy is switched off.
    PolicyDisabled,
    /// It could not be routed for another reason, which its log says.
    Failed,
}

impl MissedCallReason {
    /// Why the call reached nobody whose log says this; `None` for one that did, or is not over.
    pub fn of(status: &str, status_message: Option<&str>) -> Option<Self> {
        match (status, status_message) {
            ("NoAnswer", _) => Some(Self::NoAnswer),
            ("CallerHungUp", Some(END_NOT_TOLD)) => Some(Self::EndNotTold),
            ("CallerHungUp", _) => Some(Self::CallerHungUp),
            ("Failed", Some(NO_ONE_IS_AVAILABLE)) => Some(Self::NoOneAvailable),
            ("Failed", Some(POLICY_IS_DISABLED)) => Some(Self::PolicyDisabled),
            ("Failed", _) => Some(Self::Failed),
            _ => None,
        }
    }
}

/// The job for the call `call_log_id` is the log of, to be queued with the write that ends it: so
/// no provider's webhook waits for the owners' emails, and no server that stops loses them.
pub(crate) fn tell_owners_of_missed_call(call_log_id: Uuid) -> JobWithRecord {
    JobWithRecord {
        queue: "Worker",
        idempotency_key: format!("missed-call-{call_log_id}"),
        payload: json!({
            "jobName": TELL_OWNERS_OF_MISSED_CALL_JOB,
            "data": { "incomingCallLogId": call_log_id },
        }),
        held_for: Duration::ZERO,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_is_missed_when_it_ended_and_reached_nobody() {
        use MissedCallReason as Reason;
        for (status, message, reason) in [
            ("NoAnswer", None, Some(Reason::NoAnswer)),
            ("CallerHungUp", None, Some(Reason::CallerHungUp)),
            (
                "CallerHungUp",
                Some("OneUptime was not told how this call ended. Most likely the caller hung up while a message was read to them."),
                Some(Reason::EndNotTold),
            ),
            (
                "Failed",
                Some("No on-call user available in any escalation rule"),
                Some(Reason::NoOneAvailable),
            ),
            (
                "Failed",
                Some("Policy is disabled"),
                Some(Reason::PolicyDisabled),
            ),
            ("Failed", Some("The line is down"), Some(Reason::Failed)),
            ("Failed", None, Some(Reason::Failed)),
            ("Completed", None, None),
            ("Escalated", None, None),
            ("Initiated", None, None),
        ] {
            assert_eq!(
                MissedCallReason::of(status, message),
                reason,
                "{status} {message:?}"
            );
        }
    }
}
