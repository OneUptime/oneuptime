//! The values of a criteria's filters, written another way (`CriteriaFilterValues`).
//!
//! Every check compares a filter's values with the ones OneUptime writes: a condition that is
//! not one of them matches nothing, for ever. So a value written in another case or spacing
//! ("GreaterThan"), as a symbol (">") or by a short name ("gte") is read as the one it means,
//! and one that means none is refused with the values it can be.
//!
//! The Dashboard's form and the Terraform provider read them by the same names
//! (`Common/Types/Monitor/CriteriaFilterValues.ts`, `monitorstepsvalues.go`).

use crate::js;
use serde_json::{Map, Value};

/// The longest text read as a value, in UTF-16 units: every value is far shorter.
const MAX_VALUE_TEXT_LENGTH: usize = 128;
/// The longest part of a written value a refusal quotes back.
const MAX_QUOTED_LENGTH: usize = 64;

pub(super) const PERCENTILE: &str = "Percentile";
pub(super) const COUNT: &str = "Count";
pub(super) const PERCENTAGE: &str = "Percentage";
pub(super) const STATUS_CHANGES: &str = "Status Changes";
pub(super) const PREVIOUS_CHECK: &str = "Previous Check";
pub(super) const EQUAL_TO: &str = "Equal To";
pub(super) const NOT_EQUAL_TO: &str = "Not Equal To";
/// The condition a list of filters has when it names none.
pub(super) const ALL: &str = "All";

/// The values a field takes, and what else each is read by.
struct ValueSet {
    values: &'static [&'static str],
    /// Other names, each with the value it means.
    other_names: &'static [(&'static str, &'static str)],
    /// Symbols, each with the value it means.
    symbols: &'static [(&'static str, &'static str)],
}

const FILTER_TYPES: ValueSet = ValueSet {
    values: &[
        EQUAL_TO,
        NOT_EQUAL_TO,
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
    other_names: &[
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
        ("eq", EQUAL_TO),
        ("equal", EQUAL_TO),
        ("equals", EQUAL_TO),
        ("exactly", EQUAL_TO),
        ("ne", NOT_EQUAL_TO),
        ("neq", NOT_EQUAL_TO),
        ("not equal", NOT_EQUAL_TO),
        ("not equals", NOT_EQUAL_TO),
        ("anything but", NOT_EQUAL_TO),
        ("does not contain", "Not Contains"),
    ],
    symbols: &[
        (">", "Greater Than"),
        (">=", "Greater Than Or Equal To"),
        ("≥", "Greater Than Or Equal To"),
        ("<", "Less Than"),
        ("<=", "Less Than Or Equal To"),
        ("≤", "Less Than Or Equal To"),
        ("=", EQUAL_TO),
        ("==", EQUAL_TO),
        ("===", EQUAL_TO),
        ("!=", NOT_EQUAL_TO),
        ("!==", NOT_EQUAL_TO),
        ("<>", NOT_EQUAL_TO),
        ("≠", NOT_EQUAL_TO),
    ],
};

/// What a filter can check, in the order a refusal lists them (`CheckOn`).
const CHECK_ONS: ValueSet = ValueSet {
    values: &[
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
    other_names: &[],
    symbols: &[],
};

const FILTER_CONDITIONS: ValueSet = ValueSet {
    values: &[ALL, "Any"],
    other_names: &[("and", ALL), ("or", "Any")],
    symbols: &[],
};

const EVALUATE_OVER_TIME_TYPES: ValueSet = ValueSet {
    values: &[
        "Average",
        "Sum",
        "Maximum Value",
        "Minimum Value",
        "All Values",
        "Any Value",
        PERCENTILE,
        COUNT,
        PERCENTAGE,
        STATUS_CHANGES,
        PREVIOUS_CHECK,
    ],
    other_names: &[
        ("avg", "Average"),
        ("mean", "Average"),
        ("max", "Maximum Value"),
        ("maximum", "Maximum Value"),
        ("min", "Minimum Value"),
        ("minimum", "Minimum Value"),
        ("any", "Any Value"),
        ("all", "All Values"),
        ("percent", PERCENTAGE),
        ("flapping", STATUS_CHANGES),
    ],
    symbols: &[],
};

const NO_DATA_POLICIES: ValueSet = ValueSet {
    values: &["Ignore", "Treat As Zero", "Trigger"],
    other_names: &[],
    symbols: &[],
};

/// How far a check is from the one before it: an amount, or a share of it.
const PREVIOUS_CHECK_CHANGE_TYPES: ValueSet = ValueSet {
    values: &["Amount", PERCENTAGE],
    other_names: &[("percent", PERCENTAGE)],
    symbols: &[("%", PERCENTAGE)],
};

/// The fields of a filter read by name, in the order a refusal looks at them: the options they
/// are in, none for the filter's own, the field, and the values it takes.
const FILTER_FIELDS: [(Option<&str>, &str, &ValueSet); 8] = [
    (None, "checkOn", &CHECK_ONS),
    (None, "filterType", &FILTER_TYPES),
    (
        Some("metricMonitorOptions"),
        "metricAggregationType",
        &EVALUATE_OVER_TIME_TYPES,
    ),
    (
        Some("metricMonitorOptions"),
        "onNoDataPolicy",
        &NO_DATA_POLICIES,
    ),
    (
        Some("evaluateOverTimeOptions"),
        "evaluateOverTimeType",
        &EVALUATE_OVER_TIME_TYPES,
    ),
    (
        Some("evaluateOverTimeOptions"),
        "onNoDataPolicy",
        &NO_DATA_POLICIES,
    ),
    (
        Some("evaluateOverTimeOptions"),
        "countFilterType",
        &FILTER_TYPES,
    ),
    (
        Some("evaluateOverTimeOptions"),
        "changeType",
        &PREVIOUS_CHECK_CHANGE_TYPES,
    ),
];

/// The numbers of a window's options, which a caller may write as their digits: "30", "99.5".
const WINDOW_NUMBERS: [&str; 3] = ["countValue", "percentile", "changeValue"];

/// A text's letters and digits in lower case: "Greater Than" is "greaterthan".
fn letters_and_digits(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

impl ValueSet {
    /// The value of the set `written` means, or none (`readValue`).
    fn read(&self, written: &Value) -> Option<&'static str> {
        let text = written.as_str()?;
        if let Some(value) = self.values.iter().find(|value| **value == text) {
            return Some(value);
        }
        let trimmed = js::trim(text);
        if trimmed.is_empty() || js::length(trimmed) > MAX_VALUE_TEXT_LENGTH {
            return None;
        }
        // Spaces, underscores and dashes are no part of a symbol: "> =" is ">=".
        let symbol: String = trimmed
            .chars()
            .filter(|c| !js::is_space(*c) && !matches!(c, '_' | '-'))
            .collect();
        if let Some((_, value)) = self.symbols.iter().find(|(name, _)| *name == symbol) {
            return Some(value);
        }
        let key = letters_and_digits(trimmed);
        if key.is_empty() {
            return None;
        }
        let own_names = self.values.iter().map(|value| (*value, *value));
        let mut meant = own_names
            .chain(self.other_names.iter().copied())
            .filter(|(name, _)| letters_and_digits(name) == key)
            .map(|(_, value)| value);
        // Letters two values share mean neither.
        let value = meant.next()?;
        meant.all(|other| other == value).then_some(value)
    }

    /// Why what is written at `path` means none of the set's values, or nothing when it means
    /// one or is not written at all (`getUnreadableValueError`).
    fn problem(&self, written: Option<&Value>, criteria: &str, path: &str) -> Option<String> {
        let written = written.filter(|written| !is_absent(written))?;
        if self.read(written).is_some() {
            return None;
        }
        Some(format!(
            "Criteria {}: {path} {} is not a value OneUptime reads there. Use one of {}.",
            quoted(criteria),
            describe_written(written),
            listed(self.values)
        ))
    }
}

/// Whether a value says nothing: whether it is required is for others to say.
pub(super) fn is_absent(value: &Value) -> bool {
    value.is_null() || value.as_str() == Some("")
}

/// A text in JSON's quotes.
pub(super) fn quoted(text: &str) -> String {
    Value::String(text.to_string()).to_string()
}

/// A written value, as a refusal quotes it back.
pub(super) fn describe_written(value: &Value) -> String {
    match value {
        Value::String(text) => {
            let kept = js::slice(text, MAX_QUOTED_LENGTH);
            let cut = if kept.len() < text.len() { "…" } else { "" };
            quoted(&format!("{kept}{cut}"))
        }
        Value::Array(_) => "a list".to_string(),
        Value::Object(_) => "a value of type object".to_string(),
        other => js::to_string(other),
    }
}

/// Values, quoted and listed for a sentence: `"All" or "Any"`.
pub(super) fn listed(values: &[&str]) -> String {
    let mut quoted: Vec<String> = values.iter().map(|value| format!("\"{value}\"")).collect();
    match quoted.pop() {
        Some(last) if !quoted.is_empty() => format!("{} or {last}", quoted.join(", ")),
        Some(last) => last,
        None => String::new(),
    }
}

/// Reads the text at `key` as the value of `set` it means, when it is another way to write one.
fn read_at(options: &mut Map<String, Value>, key: &str, set: &ValueSet) {
    let meant = options.get(key).and_then(|written| set.read(written));
    if let Some(value) = meant {
        options.insert(key.to_string(), Value::String(value.to_string()));
    }
}

/// Reads the condition a list of filters is joined with at `key`.
pub(super) fn read_condition(criteria: &mut Map<String, Value>, key: &str) {
    read_at(criteria, key, &FILTER_CONDITIONS);
}

/// The number a text of digits writes.
fn number_in_digits(text: &str) -> Option<Value> {
    let text = js::trim(text);
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    let is_digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    (is_digits(whole) && is_digits(fraction)).then(|| js::number_value(js::string_to_number(text)))
}

/// A filter as it is to be stored: each value written another way read as the one it means,
/// each number written as its digits a number (`readFilter`). One that means none is left as
/// it is written, for [`filter_problems`] to name.
pub(super) fn read_filter(filter: &mut Value) {
    let Some(filter) = filter.as_object_mut() else {
        return;
    };
    for (options, key, set) in FILTER_FIELDS {
        match options {
            None => read_at(filter, key, set),
            Some(options) => {
                if let Some(Value::Object(options)) = filter.get_mut(options) {
                    read_at(options, key, set);
                }
            }
        }
    }
    if let Some(Value::Object(window)) = filter.get_mut("evaluateOverTimeOptions") {
        for key in WINDOW_NUMBERS {
            let number = window
                .get(key)
                .and_then(Value::as_str)
                .and_then(number_in_digits);
            if let Some(number) = number {
                window.insert(key.to_string(), number);
            }
        }
    }
}

/// The first value of a criteria's filters, or of the condition that joins them, that means
/// none of the values its field takes, in the words a refusal says it in
/// (`getUnreadableErrors`). `condition` and `filters` are the keys the criteria has them at.
pub(super) fn filters_problem(
    criteria: &Map<String, Value>,
    name: &str,
    condition: &str,
    filters: &str,
) -> Option<String> {
    if let Some(problem) = FILTER_CONDITIONS.problem(criteria.get(condition), name, condition) {
        return Some(problem);
    }
    let list = criteria.get(filters)?.as_array()?;
    list.iter().enumerate().find_map(|(index, filter)| {
        let filter = filter.as_object()?;
        FILTER_FIELDS.iter().find_map(|(options, key, set)| {
            let (written, path) = match options {
                None => (filter.get(*key), format!("{filters}[{index}].{key}")),
                Some(options) => (
                    filter.get(*options).and_then(|options| options.get(*key)),
                    format!("{filters}[{index}].{options}.{key}"),
                ),
            };
            set.problem(written, name, &path)
        })
    })
}
