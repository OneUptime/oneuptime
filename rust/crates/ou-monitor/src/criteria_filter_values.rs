//! The values of a criteria's filters, written another way (`CriteriaFilterValues`).
//!
//! A criteria's filters are stored as JSON, and a check compares their values with the ones
//! OneUptime writes. The API, the MCP server and scripts have also written them in another case,
//! with other spaces or none (`"GreaterThan"`, `"greater_than"`), as a symbol (`">="`), by a
//! short name (`"gte"`) or in the words the Dashboard shows (`"At least"`). Each is read as the
//! value it means where a monitor's steps come from the database ([`read_criteria_values`]), so
//! everything after that compares OneUptime's own values. One that means none stays as written,
//! and is never met.

use ou_config::js;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::LazyLock;

/// The longest text read as a value (`MAX_VALUE_TEXT_LENGTH`), in UTF-16 units as JavaScript
/// counts them: every value is far shorter.
const MAX_VALUE_TEXT_LENGTH: usize = 128;

/// A name a value is read by, and the value.
type Name = (&'static str, &'static str);

/// The values a field can have, and what each is also read by.
struct ValueSet {
    values: &'static [&'static str],
    /// Each value by its letters and digits and by those of its other names. `None` where two
    /// values have the same ones: neither is guessed.
    by_letters_and_digits: HashMap<String, Option<&'static str>>,
    /// Each value by a symbol written for it.
    symbols: &'static [Name],
}

impl ValueSet {
    fn new(
        values: &'static [&'static str],
        other_names: &[Name],
        symbols: &'static [Name],
    ) -> Self {
        let mut by_letters_and_digits = HashMap::new();
        let own_names = values.iter().map(|&value| (value, value));
        for (name, value) in own_names.chain(other_names.iter().copied()) {
            by_letters_and_digits
                .entry(letters_and_digits_of(name))
                .and_modify(|known| {
                    if *known != Some(value) {
                        *known = None;
                    }
                })
                .or_insert(Some(value));
        }
        Self {
            values,
            by_letters_and_digits,
            symbols,
        }
    }

    /// The value `written` means (`readValue`); `None` when it means none of them.
    fn read(&self, written: &Value) -> Option<&'static str> {
        let written = written.as_str()?;
        if let Some(value) = self.values.iter().find(|&&value| value == written) {
            return Some(value);
        }
        let written = js::trim(written);
        if js::utf16_len(written) > MAX_VALUE_TEXT_LENGTH {
            return None;
        }
        // Spaces, underscores and dashes are no part of a symbol: `"> ="` is `">="`.
        let is_no_part = |c: char| js::is_whitespace(c) || matches!(c, '_' | '-');
        let symbol = written.replace(is_no_part, "");
        if let Some((_, value)) = self.symbols.iter().find(|(name, _)| *name == symbol) {
            return Some(value);
        }
        *self
            .by_letters_and_digits
            .get(&letters_and_digits_of(written))?
    }
}

/// The letters and digits of `text`, in lower case: `"Greater Than"` is `"greaterthan"`.
fn letters_and_digits_of(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect()
}

/// How a filter compares (`FilterType`).
static FILTER_TYPES: LazyLock<ValueSet> = LazyLock::new(|| {
    ValueSet::new(
        &[
            "Equal To",
            "Not Equal To",
            "Greater Than",
            "Less Than",
            "Greater Than Or Equal To",
            "Less Than Or Equal To",
            "Contains",
            "Not Contains",
            "Starts With",
            "Ends With",
            "Is Empty",
            "Is Not Empty",
            "True",
            "False",
            "Not Recieved In Minutes",
            "Recieved In Minutes",
            "Evaluates To True",
            "Is Executing",
            "Is Not Executing",
            "Anomalously High",
            "Anomalously Low",
            "Anomalous",
            "Forecast Above",
            "Forecast Below",
        ],
        &[
            ("gt", "Greater Than"),
            ("above", "Greater Than"),
            ("more than", "Greater Than"),
            ("gte", "Greater Than Or Equal To"),
            ("ge", "Greater Than Or Equal To"),
            ("greater than or equal", "Greater Than Or Equal To"),
            ("greater or equal", "Greater Than Or Equal To"),
            ("at least", "Greater Than Or Equal To"),
            ("lt", "Less Than"),
            ("below", "Less Than"),
            ("fewer than", "Less Than"),
            ("lte", "Less Than Or Equal To"),
            ("le", "Less Than Or Equal To"),
            ("less than or equal", "Less Than Or Equal To"),
            ("less or equal", "Less Than Or Equal To"),
            ("at most", "Less Than Or Equal To"),
            ("eq", "Equal To"),
            ("equal", "Equal To"),
            ("equals", "Equal To"),
            ("exactly", "Equal To"),
            ("ne", "Not Equal To"),
            ("neq", "Not Equal To"),
            ("not equal", "Not Equal To"),
            ("not equals", "Not Equal To"),
            ("anything but", "Not Equal To"),
            ("does not contain", "Not Contains"),
        ],
        &[
            (">", "Greater Than"),
            (">=", "Greater Than Or Equal To"),
            ("≥", "Greater Than Or Equal To"),
            ("<", "Less Than"),
            ("<=", "Less Than Or Equal To"),
            ("≤", "Less Than Or Equal To"),
            ("=", "Equal To"),
            ("==", "Equal To"),
            ("===", "Equal To"),
            ("!=", "Not Equal To"),
            ("!==", "Not Equal To"),
            ("<>", "Not Equal To"),
            ("≠", "Not Equal To"),
        ],
    )
});

/// What a filter checks (`CheckOn`).
static CHECK_ONS: LazyLock<ValueSet> = LazyLock::new(|| {
    ValueSet::new(
        &[
            "Response Time (in ms)",
            "Packet Loss (in %)",
            "Jitter (in ms)",
            "Port DNS Lookup Time (in ms)",
            "Port TCP Connect Time (in ms)",
            "Response Status Code",
            "Response Header",
            "Response Header Value",
            "Response Body",
            "Is Online",
            "Incoming Request",
            "Server Process Name",
            "Server Process Command",
            "Server Process PID",
            "Request Body",
            "Request Header",
            "Request Header Value",
            "JavaScript Expression",
            "Disk Usage (in %)",
            "CPU Usage (in %)",
            "Memory Usage (in %)",
            "Load Average (1 minute)",
            "Load Average (5 minute)",
            "Load Average (15 minute)",
            "Swap Usage (in %)",
            "CPU IO Wait (in %)",
            "Expires In Hours",
            "Expires In Days",
            "Is Self Signed Certificate",
            "Is Expired Certificate",
            "Is Valid Certificate",
            "Is Not A Valid Certificate",
            "Is Revoked Certificate",
            "Supports Post-Quantum Key Exchange",
            "Is Request Timeout",
            "Result Value",
            "Error",
            "Execution Time (in ms)",
            "Screen Size",
            "Browser Type",
            "Log Count",
            "Security Event Count",
            "Span Count",
            "Bad AI Answers (in %)",
            "Bad AI Answers",
            "AI Answers",
            "Exception Count",
            "New Exceptions",
            "Regressed Exceptions",
            "Exception Increase (in %)",
            "Sessions With Exceptions (in %)",
            "Sessions",
            "Installs With Exceptions (in %)",
            "Installs",
            "Profile Count",
            "Function Share (in %)",
            "Metric Value",
            "Email Subject",
            "Email From Address",
            "Email Body",
            "Email To Address",
            "Email Received",
            "SNMP OID Value",
            "SNMP OID Exists",
            "SNMP OID Rate (per second)",
            "SNMP Response Time (in ms)",
            "SNMP Device Is Online",
            "Device Is Reachable (ICMP)",
            "ICMP Response Time (in ms)",
            "ICMP Packet Loss (in %)",
            "SNMP Walk Is Succeeding",
            "SNMP Interface Is Down",
            "SNMP Trap Received (Trap OID)",
            "SNMP Interface Utilization (in %)",
            "SNMP Interface Errors (per second)",
            "SNMP Table Value",
            "SNMP Table Row Count",
            "SNMP Table Row Is Unhealthy",
            "SNMP Trap Varbind Value",
            "SNMP Transceiver Not Detected",
            "SNMP Transceiver Past Alarm Threshold",
            "SNMP Transceiver Past Warning Threshold",
            "SNMP Transceiver Reading",
            "SNMP Transceiver RX Power Drop (in dB)",
            "SNMP Fibre Channel Counter (per second)",
            "DNS Response Time (in ms)",
            "DNS Is Online",
            "DNS Record Value",
            "DNSSEC Is Valid",
            "DNS Record Exists",
            "Domain Expires In Days",
            "Domain Registrar",
            "Domain Name Server",
            "Domain Status Code",
            "Domain Is Expired",
            "DNSSEC Chain Is Valid",
            "DNSSEC DNSKEY Record Exists",
            "DNSSEC DS Record Exists At Parent",
            "DNSSEC Signature Expires In Days",
            "DNSSEC Resolver Consensus (AD Flag)",
            "DNSSEC Nameservers Are Consistent",
            "NTP Is Online",
            "NTP Is Synchronized",
            "NTP Stratum",
            "NTP Clock Offset (in ms)",
            "NTP Response Time (in ms)",
            "NTP Root Dispersion (in ms)",
            "SQL Is Online",
            "SQL Query Row Count",
            "SQL Query Scalar Value",
            "SQL Query Execution Time (in ms)",
            "SQL Query Error",
            "Database Is Online",
            "Database Metric",
            "Database Collection Error",
            "External Status Page Is Online",
            "External Status Page Overall Status",
            "External Status Page Component Status",
            "External Status Page Active Incidents",
            "External Status Page Response Time (in ms)",
            "Connected Probes",
            "Disconnected Probes",
            "Probes Behind",
        ],
        &[],
        &[],
    )
});

/// Whether all of a criteria's filters are to be met or any one (`FilterCondition`).
static FILTER_CONDITIONS: LazyLock<ValueSet> =
    LazyLock::new(|| ValueSet::new(&["All", "Any"], &[("and", "All"), ("or", "Any")], &[]));

/// How the checks of a filter's window are judged together (`EvaluateOverTimeType`), and how a
/// metric's points are.
static EVALUATE_OVER_TIME_TYPES: LazyLock<ValueSet> = LazyLock::new(|| {
    ValueSet::new(
        &[
            "Average",
            "Sum",
            "Maximum Value",
            "Minimum Value",
            "All Values",
            "Any Value",
            "Percentile",
            "Count",
            "Percentage",
            "Status Changes",
            "Previous Check",
        ],
        &[
            ("avg", "Average"),
            ("mean", "Average"),
            ("max", "Maximum Value"),
            ("maximum", "Maximum Value"),
            ("min", "Minimum Value"),
            ("minimum", "Minimum Value"),
            ("any", "Any Value"),
            ("all", "All Values"),
            ("percent", "Percentage"),
            ("flapping", "Status Changes"),
        ],
        &[],
    )
});

/// What a filter does when there is no data to judge (`NoDataPolicy`).
static NO_DATA_POLICIES: LazyLock<ValueSet> =
    LazyLock::new(|| ValueSet::new(&["Ignore", "Treat As Zero", "Trigger"], &[], &[]));

/// How far a check is to be from the one before it (`PreviousCheckChangeType`).
static PREVIOUS_CHECK_CHANGE_TYPES: LazyLock<ValueSet> = LazyLock::new(|| {
    ValueSet::new(
        &["Amount", "Percentage"],
        &[("percent", "Percentage")],
        &[("%", "Percentage")],
    )
});

/// What `written`, a filter's `checkOn`, says it checks, as OneUptime writes it; `None` when it
/// is not one of the things a filter can check.
pub fn read_check_on(written: &Value) -> Option<&'static str> {
    CHECK_ONS.read(written)
}

/// Reads the values of every criteria in `monitor_steps`, a monitor's or a monitor test's steps
/// as they are stored, as `MonitorCriteriaInstance.fromJSON` does.
pub fn read_criteria_values(monitor_steps: &mut Value) {
    let steps = monitor_steps
        .pointer_mut("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array_mut);
    for step in steps.into_iter().flatten() {
        let instances = step
            .pointer_mut("/value/monitorCriteria/value/monitorCriteriaInstanceArray")
            .and_then(Value::as_array_mut);
        for instance in instances.into_iter().flatten() {
            if let Some(criteria) = instance.get_mut("value").and_then(Value::as_object_mut) {
                read_criteria(criteria);
            }
        }
    }
}

fn read_criteria(criteria: &mut Map<String, Value>) {
    for (condition, filters) in [
        ("filterCondition", "filters"),
        ("recoveryFilterCondition", "recoveryFilters"),
    ] {
        read_value(criteria, condition, &FILTER_CONDITIONS);
        let filters = criteria.get_mut(filters).and_then(Value::as_array_mut);
        for filter in filters.into_iter().flatten() {
            if let Some(filter) = filter.as_object_mut() {
                read_filter(filter);
            }
        }
    }
}

/// Reads each value of `filter`, one of a criteria's (`readFilter`): what it checks, its
/// condition, and those of its options.
fn read_filter(filter: &mut Map<String, Value>) {
    read_value(filter, "checkOn", &CHECK_ONS);
    read_value(filter, "filterType", &FILTER_TYPES);
    if let Some(options) = filter
        .get_mut("metricMonitorOptions")
        .and_then(Value::as_object_mut)
    {
        read_value(options, "metricAggregationType", &EVALUATE_OVER_TIME_TYPES);
        read_value(options, "onNoDataPolicy", &NO_DATA_POLICIES);
    }
    if let Some(options) = filter
        .get_mut("evaluateOverTimeOptions")
        .and_then(Value::as_object_mut)
    {
        read_value(options, "evaluateOverTimeType", &EVALUATE_OVER_TIME_TYPES);
        read_value(options, "onNoDataPolicy", &NO_DATA_POLICIES);
        read_value(options, "countFilterType", &FILTER_TYPES);
        read_value(options, "changeType", &PREVIOUS_CHECK_CHANGE_TYPES);
        for number in ["countValue", "percentile", "changeValue"] {
            read_number(options, number);
        }
    }
}

/// Puts the value `fields[key]` means in its place, when it is one of `set` written another way.
fn read_value(fields: &mut Map<String, Value>, key: &str, set: &ValueSet) {
    let Some(written) = fields.get_mut(key) else {
        return;
    };
    if let Some(value) = set.read(written).filter(|value| *written != *value) {
        *written = Value::from(value);
    }
}

/// Puts a number in the place of `fields[key]` when that is one written as its digits (`"30"`,
/// `"99.5"`).
fn read_number(fields: &mut Map<String, Value>, key: &str) {
    let Some(written) = fields.get_mut(key) else {
        return;
    };
    let digits = js::trim(written.as_str().unwrap_or_default());
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
    let are_digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if are_digits(whole) && are_digits(fraction) {
        *written = js::json_number(js::number(digits));
    }
}
