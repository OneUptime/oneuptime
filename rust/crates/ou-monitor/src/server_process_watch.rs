//! The processes a Server monitor's process filters name, for its agent to
//! look for among every process it lists (`ServerProcessWatch`, #12655):
//! what OneUptime answers the agent's key check with.

use crate::incoming_secrets::item_text;
use ou_config::js::trim as js_trim;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The most values of a kind an agent is asked to look for
/// (`MAX_WATCHED_VALUES_PER_KIND`).
pub const MAX_WATCHED_VALUES_PER_KIND: usize = 50;

/// The longest text read as a filter's `checkOn` written another way
/// (`MAX_VALUE_TEXT_LENGTH`), in UTF-16 units as JavaScript counts them.
const MAX_VALUE_TEXT_LENGTH: usize = 128;

/// What a Server monitor's process filters name (`WatchedProcesses`): each
/// value once, trimmed and in lower case.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchedProcesses {
    pub names: Vec<String>,
    pub commands: Vec<String>,
    pub pids: Vec<String>,
}

/// A filter's value, or a process's name, command line or PID, as the two
/// are compared (`normalize`): `String(value)`, trimmed, in lower case;
/// nothing for no value.
pub fn normalize(value: &Value) -> String {
    js_trim(&item_text(value)).to_lowercase()
}

/// What of a process a filter compares (`ProcessFilterKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Names,
    Commands,
    Pids,
}

impl Kind {
    /// The kind of a filter by its `checkOn` as OneUptime writes it.
    fn of_written(check_on: &str) -> Option<Self> {
        match check_on {
            "Server Process Name" => Some(Self::Names),
            "Server Process Command" => Some(Self::Commands),
            "Server Process PID" => Some(Self::Pids),
            _ => None,
        }
    }
}

/// The kind of a filter (`kindOf`), its `checkOn` read as Node reads a
/// stored criteria (`CriteriaFilterValues.readFilter`): as written, or in
/// another case, with other spaces, underscores or dashes or none
/// (`"ServerProcessName"`, `"server_process_pid"`). `None` for a filter
/// that is not on a process.
fn kind_of(check_on: &Value) -> Option<Kind> {
    let written = check_on.as_str()?;
    if let Some(kind) = Kind::of_written(written) {
        return Some(kind);
    }
    let trimmed = js_trim(written);
    let length = trimmed.encode_utf16().count();
    if length == 0 || length > MAX_VALUE_TEXT_LENGTH {
        return None;
    }
    // Its letters and digits, in lower case (`lettersAndDigitsOf`).
    let letters: String = trimmed
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    match letters.as_str() {
        "serverprocessname" => Some(Kind::Names),
        "serverprocesscommand" => Some(Kind::Commands),
        "serverprocesspid" => Some(Kind::Pids),
        _ => None,
    }
}

/// `value[key]`, as `?.` reads it: nothing unless `value` is an object
/// with it.
fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}

/// The items of a list; nothing for anything else.
fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// What the monitor's process filters name (`fromMonitorSteps`), from its
/// steps as they are stored: each value once, of every criteria that is
/// on, recovery filters included, at most [`MAX_WATCHED_VALUES_PER_KIND`]
/// of a kind.
pub fn from_monitor_steps(monitor_steps: &Value) -> WatchedProcesses {
    let mut watched = WatchedProcesses::default();
    let steps = field(field(monitor_steps, "value"), "monitorStepsInstanceArray");
    for step in items(steps) {
        let criteria = field(field(field(step, "value"), "monitorCriteria"), "value");
        for instance in items(field(criteria, "monitorCriteriaInstanceArray")) {
            let data = field(instance, "value");
            if !data.is_object() || data.get("isEnabled") == Some(&Value::Bool(false)) {
                continue;
            }
            let filters = items(field(data, "filters"))
                .iter()
                .chain(items(field(data, "recoveryFilters")));
            for filter in filters {
                let Some(kind) = kind_of(field(filter, "checkOn")) else {
                    continue;
                };
                let list = match kind {
                    Kind::Names => &mut watched.names,
                    Kind::Commands => &mut watched.commands,
                    Kind::Pids => &mut watched.pids,
                };
                let value = normalize(field(filter, "value"));
                if !value.is_empty()
                    && !list.contains(&value)
                    && list.len() < MAX_WATCHED_VALUES_PER_KIND
                {
                    list.push(value);
                }
            }
        }
    }
    watched
}
