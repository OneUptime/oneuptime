//! The values this process keeps out of its logs: those of the secrets that a probe runs its
//! checks with.
//!
//! A probe is handed each monitor with its secrets filled in, and what it logs while it runs the
//! check can say one: the address a page failed at, what a script threw, the host a library
//! connects to. So OneUptime hands it their values too, and the probe keeps those out of its logs
//! until the check is over ([`keep_out_of_logs`]).
//!
//! That holds for every line the process logs in the meantime, not for the check's alone. A part
//! of a check runs in tasks and threads of its own, such as those of a library's connections, and
//! nothing says of a line of theirs which check it is about.

use ou_log_redaction::{HiddenSecretValues, REDACTED};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// How long a line waits for another thread that has the list. None has it for anywhere near as
/// long. A thread that panicked while it had it would wait for itself.
const LONGEST_WAIT: Duration = Duration::from_secs(1);

/// Whether there is a value to hide. Every line asks, and only a probe ever has one.
static IS_HIDING: AtomicBool = AtomicBool::new(false);

static HIDDEN: Mutex<Hidden> = parking_lot::const_mutex(Hidden {
    each: BTreeMap::new(),
    all: None,
});

struct Hidden {
    /// Each value: how many of [`KeptOutOfLogs`] name it, and what it is looked for by.
    each: BTreeMap<String, (usize, HiddenSecretValues)>,
    /// All of them. None once one came or went.
    all: Option<Arc<HiddenSecretValues>>,
}

/// Values that no line of the log says until this is dropped.
#[must_use = "the values are kept out of the logs until this is dropped"]
pub struct KeptOutOfLogs(Vec<String>);

/// The values are never printed.
impl fmt::Debug for KeptOutOfLogs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("KeptOutOfLogs").field(&self.0.len()).finish()
    }
}

/// Keeps `values` out of all that this process logs, until what this gives is dropped.
pub fn keep_out_of_logs(values: Vec<String>) -> KeptOutOfLogs {
    for value in &values {
        // Before the list is locked: it takes a moment for a long value.
        let looked_for = HiddenSecretValues::compile([value.as_str()]);
        let mut hidden = HIDDEN.lock();
        let kept = hidden.each.entry(value.clone());
        kept.or_insert((0, looked_for)).0 += 1;
        hidden.all = None;
        IS_HIDING.store(true, Ordering::Release);
    }
    KeptOutOfLogs(values)
}

impl Drop for KeptOutOfLogs {
    fn drop(&mut self) {
        for value in &self.0 {
            let mut hidden = HIDDEN.lock();
            if let Some((named, _)) = hidden.each.get_mut(value) {
                *named -= 1;
                if *named == 0 {
                    hidden.each.remove(value);
                }
            }
            hidden.all = None;
            IS_HIDING.store(!hidden.each.is_empty(), Ordering::Release);
        }
    }
}

/// `text` with `[REDACTED]` for each value that is kept out of the logs now. None when it says
/// none of them.
pub fn without_values_kept_out(text: &str) -> Option<String> {
    if !IS_HIDING.load(Ordering::Acquire) {
        return None;
    }
    let Some(mut hidden) = HIDDEN.try_lock_for(LONGEST_WAIT) else {
        return Some(REDACTED.to_string());
    };
    let Hidden { each, all } = &mut *hidden;
    let all = all.get_or_insert_with(|| {
        let values = each.values().map(|(_, value)| value);
        Arc::new(values.collect())
    });
    let all = Arc::clone(all);
    drop(hidden);
    all.redact_text(text)
}

/// What a line says in one of its fields, without those values. A number, a true or a false that
/// says one becomes `[REDACTED]`.
pub(crate) fn hide_in_field(value: Value) -> Value {
    let hidden = match &value {
        Value::String(text) => without_values_kept_out(text),
        _ if IS_HIDING.load(Ordering::Acquire) => {
            without_values_kept_out(&value.to_string()).map(|_| REDACTED.to_string())
        }
        _ => None,
    };
    hidden.map_or(value, Value::String)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_kept_out_as_long_as_anything_names_it() {
        let value = "hidden-values-test-1";
        let says = |text: &str| without_values_kept_out(text).unwrap_or_else(|| text.to_string());
        assert_eq!(says(value), value);
        let one = keep_out_of_logs(vec![value.to_string(), "abc".to_string()]);
        let other = keep_out_of_logs(vec![value.to_string(), value.to_string()]);
        assert_eq!(says("at hidden%2Dvalues-TEST-1, abc"), "at [REDACTED], abc");
        assert!(!format!("{one:?}").contains(value), "{one:?}");
        drop(one);
        assert_eq!(says(value), "[REDACTED]");
        drop(other);
        assert_eq!(says(value), value);
    }
}
