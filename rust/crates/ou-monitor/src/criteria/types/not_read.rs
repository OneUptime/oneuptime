//! What a check did not read. A filter on it is not met, and nobody knows whether it should be:
//! what its criteria opened stays open until a check says more.
//!
//! OneUptime makes some checks itself, by the clock: whether an email, the report of a server or
//! the poll of a device did not come in time. Such a look answers the filters on that. What the
//! others ask for is in the next email, report or poll.

use super::snmp_not_read::why_poll_did_not_read;
use super::{device_says_nothing_of, extra_check_on, is_only_missed, monitor_type, text_of};
use crate::criteria::check_on;
use serde_json::{Map, Value};

/// Whether the check is a look for an email that did not come.
pub(crate) fn is_look_for_email(check: &Value) -> bool {
    check.get("onlyCheckForIncomingEmailReceivedAt") == Some(&Value::Bool(true))
}

/// Whether the check is a look for the report of a server or the poll of a device that did not
/// come.
pub(crate) fn is_unheard_of(check: &Value) -> bool {
    is_only_missed(check) || check.get("isStalePoll") == Some(&Value::Bool(true))
}

/// Why `check` did not read what `filter` asks for. `None` when it did.
pub(crate) fn why_not_read(
    monitor_type: &str,
    check: &Value,
    filter: &Map<String, Value>,
) -> Option<String> {
    let check_on = text_of(filter, "checkOn");
    let (is_answered, why, next) = match monitor_type {
        monitor_type::INCOMING_EMAIL if is_look_for_email(check) => (
            // An expression has nothing of the email to read.
            matches!(
                check_on,
                extra_check_on::EMAIL_RECEIVED_AT | check_on::JAVASCRIPT_EXPRESSION
            ),
            "This check only looks for missing email",
            "the next email",
        ),
        monitor_type::SERVER if is_only_missed(check) => (
            check_on == check_on::IS_ONLINE,
            "The server has not reported",
            "its next report",
        ),
        monitor_type::NETWORK_DEVICE if is_unheard_of(check) => (
            check_on != extra_check_on::ICMP_RESPONSE_TIME
                && !device_says_nothing_of(check, check_on),
            "The device was not polled",
            "its next poll",
        ),
        monitor_type::NETWORK_DEVICE => return why_poll_did_not_read(check, filter),
        _ => return None,
    };
    (!is_answered).then(|| format!("{why}. {check_on} is judged on {next}."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Issue #18653: which filters a look for silence answers, by the monitor it is made for.
    #[test]
    fn a_look_for_silence_leaves_the_other_filters_to_what_comes_next() {
        const EMAIL: &str = monitor_type::INCOMING_EMAIL;
        const SERVER: &str = monitor_type::SERVER;
        const DEVICE: &str = monitor_type::NETWORK_DEVICE;
        let no_email = json!({
            "onlyCheckForIncomingEmailReceivedAt": true,
            "emailSubject": "CRITICAL",
        });
        let no_report = json!({ "onlyCheckRequestReceivedAt": true });
        let no_poll = json!({ "isStalePoll": true, "pingResponse": { "isReachable": false } });
        let said = |monitor_type: &str, check: &Value, check_on: &str| {
            let filter = json!({ "checkOn": check_on, "filterType": "Contains", "value": "x" });
            why_not_read(monitor_type, check, filter.as_object()?)
        };
        let left = [
            (EMAIL, &no_email, extra_check_on::EMAIL_SUBJECT),
            (EMAIL, &no_email, extra_check_on::EMAIL_FROM),
            (EMAIL, &no_email, extra_check_on::EMAIL_TO),
            (EMAIL, &no_email, extra_check_on::EMAIL_BODY),
            (SERVER, &no_report, extra_check_on::CPU_USAGE_PERCENT),
            (SERVER, &no_report, extra_check_on::DISK_USAGE_PERCENT),
            (DEVICE, &no_poll, extra_check_on::SNMP_INTERFACE_IS_DOWN),
            (DEVICE, &no_poll, extra_check_on::SNMP_OID_VALUE),
            (DEVICE, &no_poll, extra_check_on::ICMP_RESPONSE_TIME),
        ];
        for (monitor_type, look, check_on) in left {
            let why = said(monitor_type, look, check_on).unwrap_or_default();
            assert!(why.contains(&format!("{check_on} is judged on ")), "{why}");
            let came = json!({ "emailSubject": "CRITICAL", "basicInfrastructureMetrics": {} });
            assert_eq!(said(monitor_type, &came, check_on), None, "{check_on}");
        }
        let answered = [
            (EMAIL, &no_email, extra_check_on::EMAIL_RECEIVED_AT),
            (EMAIL, &no_email, check_on::JAVASCRIPT_EXPRESSION),
            (SERVER, &no_report, check_on::IS_ONLINE),
            (DEVICE, &no_poll, extra_check_on::SNMP_IS_ONLINE),
            (DEVICE, &no_poll, extra_check_on::ICMP_IS_REACHABLE),
            (DEVICE, &no_poll, extra_check_on::ICMP_PACKET_LOSS),
            // Of a trap no poll says anything.
            (DEVICE, &no_poll, extra_check_on::SNMP_TRAP_RECEIVED),
        ];
        for (monitor_type, look, check_on) in answered {
            assert_eq!(said(monitor_type, look, check_on), None, "{check_on}");
        }
    }
}
