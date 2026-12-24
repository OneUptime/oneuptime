//! What a criteria filter asks of the checks behind it: how far back it looks, what of those
//! checks it reads, and what a window without enough of them means (`CriteriaFilterUtil`).

use super::{has_match_history, is_boolean_series};
use crate::criteria::{check_on, filter_type, js_number, INCOMING_REQUEST};
use crate::criteria_types::{extra_check_on, is_anomaly_filter_type, monitor_type, option_number};
use crate::infra_scoping::MAX_MONITOR_WINDOW_MINUTES;
use chrono::Duration as ChronoDuration;
use serde_json::{Map, Value};

/// What a filter asks of the checks in its window (`EvaluateOverTimeType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverTimeType {
    Average,
    Sum,
    Maximum,
    Minimum,
    Percentile,
    AllValues,
    AnyValue,
    /// How many checks matched.
    Count,
    /// The share of the checks that matched.
    Percentage,
    /// How often the checks went from matching to not matching, or back.
    StatusChanges,
    /// The check is compared with the one before it.
    PreviousCheck,
}

impl OverTimeType {
    const ALL: [Self; 11] = [
        Self::Average,
        Self::Sum,
        Self::Maximum,
        Self::Minimum,
        Self::Percentile,
        Self::AllValues,
        Self::AnyValue,
        Self::Count,
        Self::Percentage,
        Self::StatusChanges,
        Self::PreviousCheck,
    ];

    /// The one that a filter names.
    pub(crate) fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// How the filter names it.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Average => "Average",
            Self::Sum => "Sum",
            Self::Maximum => "Maximum Value",
            Self::Minimum => "Minimum Value",
            Self::Percentile => "Percentile",
            Self::AllValues => "All Values",
            Self::AnyValue => "Any Value",
            Self::Count => "Count",
            Self::Percentage => "Percentage",
            Self::StatusChanges => "Status Changes",
            Self::PreviousCheck => "Previous Check",
        }
    }

    /// Whether the checks of the window are counted (`isCountedWindowType`).
    pub(crate) fn is_counted(self) -> bool {
        matches!(self, Self::Count | Self::Percentage | Self::StatusChanges)
    }
}

/// What a filter does about a window its checks do not fill (`NoDataPolicy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoDataPolicy {
    /// It waits.
    Ignore,
    /// It matches.
    Trigger,
    /// It reads what is missing as 0, or as a check that did not match.
    TreatAsZero,
}

/// The window a filter is judged over.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FilterWindow {
    /// What is asked of the checks, as this kind of check can answer it. `None` for a type
    /// OneUptime does not have.
    pub(crate) kind: Option<OverTimeType>,
    /// How far back it looks; 0 when the filter does not say.
    pub(crate) minutes: f64,
    pub(crate) no_data: NoDataPolicy,
}

impl FilterWindow {
    /// The window of a filter that is evaluated over time.
    pub(crate) fn of_filter(filter: &Map<String, Value>, monitor_type: &str) -> Self {
        let options = filter.get("evaluateOverTimeOptions");
        let option = |name: &str| options.and_then(|options| options.get(name));
        Self {
            kind: effective_type(filter, monitor_type),
            minutes: option_number(option("timeValueInMinutes"))
                .filter(|minutes| *minutes > 0.0)
                .map_or(0.0, |minutes| {
                    minutes.min(MAX_MONITOR_WINDOW_MINUTES as f64)
                }),
            no_data: match option("onNoDataPolicy").and_then(Value::as_str) {
                Some("Trigger") => NoDataPolicy::Trigger,
                Some("Treat As Zero") => NoDataPolicy::TreatAsZero,
                _ => NoDataPolicy::Ignore,
            },
        }
    }

    /// How long the window is, in ms.
    pub(super) fn length_ms(self) -> i64 {
        (self.minutes * 60_000.0) as i64
    }

    pub(super) fn length(self) -> ChronoDuration {
        ChronoDuration::milliseconds(self.length_ms())
    }
}

/// A window as a sentence names it: "hour", "8 hours", "minute", "90 minutes"
/// (`CheckWindowCounts.describeWindow`).
pub(super) fn describe_window(minutes: f64) -> String {
    if minutes < 60.0 || minutes % 60.0 != 0.0 {
        return describe_minutes(minutes);
    }
    match minutes / 60.0 {
        1.0 => "hour".to_string(),
        hours => format!("{} hours", js_number(hours)),
    }
}

/// A window in minutes alone (`CriteriaFilterMatchHistory.getWindowName`).
pub(crate) fn describe_minutes(minutes: f64) -> String {
    if minutes == 1.0 {
        "minute".to_string()
    } else {
        format!("{} minutes", js_number(minutes))
    }
}

/// What a filter asks of its checks, as far as they can answer it
/// (`getEffectiveEvaluateOverTimeType`). A filter saved without a type asks what the form
/// offers first: that every check matched.
fn effective_type(filter: &Map<String, Value>, monitor_type: &str) -> Option<OverTimeType> {
    let check_on = check_on_of(filter);
    let stored = filter
        .get("evaluateOverTimeOptions")
        .and_then(|options| options.get("evaluateOverTimeType"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty());
    let Some(stored) = stored else {
        return Some(OverTimeType::AllValues);
    };
    let kind = OverTimeType::named(stored)?;
    let is_answered = match kind {
        OverTimeType::AllValues | OverTimeType::AnyValue => true,
        OverTimeType::PreviousCheck if check_on == extra_check_on::DNS_RECORD_VALUE => true,
        kind if kind.is_counted() || kind == OverTimeType::PreviousCheck => {
            can_count_checks(monitor_type, check_on)
        }
        // A yes or a no has no average.
        _ => !is_judged_check_by_check(monitor_type, check_on),
    };
    Some(if is_answered {
        kind
    } else {
        OverTimeType::AllValues
    })
}

/// Whether a check either matches or does not, and has no measured value of its own
/// (`isJudgedCheckByCheck`).
pub(crate) fn is_judged_check_by_check(monitor_type: &str, check_on: &str) -> bool {
    is_boolean_series(check_on) || has_match_history(monitor_type, check_on)
}

/// Whether the checks behind a filter are kept one by one, so that they can be counted and
/// compared (`canCountChecks`).
fn can_count_checks(monitor_type: &str, check_on: &str) -> bool {
    // An incoming request or email is no check that comes round, and a server is online or
    // not by how long ago it was last heard from.
    if matches!(
        monitor_type,
        INCOMING_REQUEST | monitor_type::INCOMING_EMAIL
    ) || (monitor_type == monitor_type::SERVER && check_on == check_on::IS_ONLINE)
    {
        return false;
    }
    has_match_history(monitor_type, check_on)
        || matches!(
            check_on,
            check_on::RESPONSE_STATUS_CODE
                | check_on::RESPONSE_TIME
                | check_on::PACKET_LOSS_PERCENT
                | check_on::JITTER
                | check_on::PORT_DNS_LOOKUP_TIME
                | check_on::PORT_TCP_CONNECT_TIME
                | check_on::IS_ONLINE
                | check_on::EXPIRES_IN_DAYS
                | extra_check_on::DISK_USAGE_PERCENT
                | extra_check_on::CPU_USAGE_PERCENT
                | extra_check_on::MEMORY_USAGE_PERCENT
                | extra_check_on::LOAD_AVERAGE_1M
                | extra_check_on::LOAD_AVERAGE_5M
                | extra_check_on::LOAD_AVERAGE_15M
                | extra_check_on::SWAP_USAGE_PERCENT
                | extra_check_on::CPU_IO_WAIT_PERCENT
                | extra_check_on::SNMP_RESPONSE_TIME
                | extra_check_on::SNMP_IS_ONLINE
                | extra_check_on::ICMP_IS_REACHABLE
                | extra_check_on::ICMP_RESPONSE_TIME
                | extra_check_on::ICMP_PACKET_LOSS
                | extra_check_on::DNS_RESPONSE_TIME
                | extra_check_on::DNS_IS_ONLINE
                | extra_check_on::EXT_STATUS_RESPONSE_TIME
                | extra_check_on::EXT_STATUS_IS_ONLINE
                | extra_check_on::NTP_IS_ONLINE
                | extra_check_on::NTP_IS_SYNCHRONIZED
                | extra_check_on::NTP_STRATUM
                | extra_check_on::NTP_CLOCK_OFFSET
                | extra_check_on::NTP_RESPONSE_TIME
                | extra_check_on::NTP_ROOT_DISPERSION
                | extra_check_on::DATABASE_IS_ONLINE
                | extra_check_on::DATABASE_METRIC
                | extra_check_on::CONNECTED_PROBES
                | extra_check_on::DISCONNECTED_PROBES
                | extra_check_on::PROBES_BEHIND
        )
}

/// `filter` as a check alone is judged by it.
pub(crate) fn without_window(filter: &Map<String, Value>) -> Map<String, Value> {
    let mut filter = filter.clone();
    filter.remove("evaluateOverTime");
    filter.remove("evaluateOverTimeOptions");
    filter
}

/// What the filter checks.
pub(super) fn check_on_of(filter: &Map<String, Value>) -> &str {
    filter
        .get("checkOn")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// How the filter compares.
pub(super) fn filter_type_of(filter: &Map<String, Value>) -> &str {
    filter
        .get("filterType")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// A filter as its findings name it: `Response Body Contains "error"`
/// (`CriteriaFilterMatchHistory.getFilterLabel`).
pub(super) fn filter_label(filter: &Map<String, Value>) -> String {
    let check_on = check_on_of(filter);
    let filter_type = filter_type_of(filter);
    let mut label = check_on.to_string();
    if !filter_type.is_empty() {
        label.push(' ');
        label.push_str(filter_type);
    }
    let value = match filter.get("value") {
        None | Some(Value::Null) => String::new(),
        Some(value) => ou_config::js::value_to_string(value),
    };
    if !value.is_empty() && has_value_field(check_on, filter_type) {
        label.push_str(&format!(" \"{value}\""));
    }
    label
}

/// Whether a filter compares with a value of its own (`CriteriaFilterUtil.hasValueField`).
fn has_value_field(check_on: &str, filter_type: &str) -> bool {
    let is_yes_or_no = matches!(
        check_on,
        check_on::IS_ONLINE
            | check_on::IS_REQUEST_TIMEOUT
            | check_on::IS_VALID_CERTIFICATE
            | check_on::IS_SELF_SIGNED_CERTIFICATE
            | check_on::IS_EXPIRED_CERTIFICATE
            | check_on::IS_NOT_A_VALID_CERTIFICATE
            | check_on::IS_REVOKED_CERTIFICATE
            | check_on::SUPPORTS_POST_QUANTUM_KEY_EXCHANGE
            | extra_check_on::SNMP_IS_ONLINE
            | extra_check_on::ICMP_IS_REACHABLE
            | extra_check_on::SNMP_WALK_SUCCEEDING
            | extra_check_on::SNMP_INTERFACE_IS_DOWN
            | extra_check_on::SNMP_TABLE_ROW_UNHEALTHY
            | extra_check_on::SNMP_TRANSCEIVER_NOT_DETECTED
            | extra_check_on::SNMP_TRANSCEIVER_ALARM
            | extra_check_on::SNMP_TRANSCEIVER_WARNING
            | extra_check_on::SNMP_OID_EXISTS
            | extra_check_on::DNS_IS_ONLINE
            | extra_check_on::DNS_RECORD_EXISTS
            | extra_check_on::DOMAIN_IS_EXPIRED
            | extra_check_on::DNSSEC_IS_VALID
            | extra_check_on::DNSSEC_CHAIN_VALID
            | extra_check_on::DNSSEC_DNSKEY_EXISTS
            | extra_check_on::DNSSEC_DS_EXISTS
            | extra_check_on::DNSSEC_RESOLVER_CONSENSUS
            | extra_check_on::DNSSEC_NAMESERVER_CONSISTENT
            | extra_check_on::NTP_IS_ONLINE
            | extra_check_on::NTP_IS_SYNCHRONIZED
            | extra_check_on::SQL_IS_ONLINE
            | extra_check_on::DATABASE_IS_ONLINE
            | extra_check_on::EXT_STATUS_IS_ONLINE
    );
    let compares_with_nothing = matches!(
        filter_type,
        "Is Empty" | "Is Not Empty" | filter_type::TRUE | filter_type::FALSE
    );
    !is_yes_or_no && !compares_with_nothing && !is_anomaly_filter_type(filter_type)
}
