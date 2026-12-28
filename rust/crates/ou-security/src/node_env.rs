//! Settings read from the environment as Node's `EnvParse` and `EnvironmentConfig`
//! read them, and refused, when they cannot be read, in Node's words.

use crate::node_text::{js_safe_integer, js_trim, MAX_SAFE_INTEGER};
use ou_config::EnvSource;
use std::fmt::Display;
use std::sync::{Mutex, PoisonError};

/// Each setting, value and reason refused so far in this process, so a setting
/// read again is warned of once, as Node's `recordEnvironmentConfigWarningOnce`
/// keeps it.
static REFUSED: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());

/// Node's `readSet`: the value of `name`, or `None` when it is unset or blank.
fn read_set<'a>(env: &'a EnvSource, name: &str) -> Option<&'a str> {
    env.get(name).filter(|raw| !js_trim(raw).is_empty())
}

/// `parseBooleanEnvVar(name, default)`: `true` or `false` in any case, with
/// JavaScript's spaces around it. Anything else keeps `default`, with Node's
/// warning.
pub(crate) fn parse_boolean(env: &EnvSource, name: &str, default: bool) -> bool {
    let Some(raw) = read_set(env, name) else {
        return default;
    };
    let value = js_trim(raw);
    if value.eq_ignore_ascii_case("true") {
        return true;
    }
    if value.eq_ignore_ascii_case("false") {
        return false;
    }
    let hint = format!("Set {name}=true or {name}=false.");
    refuse(name, raw, &default, "expected true or false", Some(&hint));
    default
}

/// The least a whole-number setting may be: `parseNumberEnvVar`'s `min: 0`, with
/// or without `isMinExcluded`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Least {
    /// `{ min: 0 }`: 0 and up.
    Zero,
    /// `{ min: 0, isMinExcluded: true }`: 1 and up.
    MoreThanZero,
}

/// `parseNumberEnvVar(name, default, { min: 0, isMinExcluded, isInteger: true })`:
/// the whole number `Number()` reads, from `least` up. Anything else keeps
/// `default`, with Node's warning.
pub(crate) fn parse_whole_number(env: &EnvSource, name: &str, default: u64, least: Least) -> u64 {
    let Some(raw) = read_set(env, name) else {
        return default;
    };
    let reason = match js_safe_integer(raw) {
        None => "expected a whole number",
        Some(value) if least == Least::MoreThanZero && value <= 0 => "must be more than 0",
        Some(value) if value < 0 => "must be at least 0",
        Some(value) => return value.unsigned_abs(),
    };
    refuse(name, raw, &default, reason, None);
    default
}

/// `parseIntEnvVar(name, default)`: plain decimal digits, with an optional `-` and
/// JavaScript's spaces around them, for a whole number from 1 to
/// `Number.MAX_SAFE_INTEGER`. Anything else keeps `default`, with Node's warning.
pub(crate) fn parse_int(env: &EnvSource, name: &str, default: u64) -> u64 {
    let Some(raw) = read_set(env, name) else {
        return default;
    };
    let trimmed = js_trim(raw);
    let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let reason = if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        "expected an integer >= 1"
    } else {
        let safe = trimmed
            .parse::<i64>()
            .ok()
            .filter(|value| value.unsigned_abs() <= MAX_SAFE_INTEGER);
        match safe {
            None => "integer is out of safe range",
            Some(value) if value < 1 => "must be at least 1",
            Some(value) => return value.unsigned_abs(),
        }
    };
    refuse(name, raw, &default, reason, None);
    default
}

/// Node's `refuseEnvValue`: logs, once for each setting, value and reason, that
/// `raw` cannot be read and `default` is used instead, as Node's warning says it.
fn refuse(name: &str, raw: &str, default: &dyn Display, reason: &str, hint: Option<&str>) {
    {
        let mut refused = REFUSED.lock().unwrap_or_else(PoisonError::into_inner);
        if refused
            .iter()
            .any(|(n, r, why)| n == name && r == raw && why == reason)
        {
            return;
        }
        refused.push((name.to_string(), raw.to_string(), reason.to_string()));
    }
    let hint = hint.map(|hint| format!(" {hint}")).unwrap_or_default();
    let warning = format!(
        "Invalid environment variable {name}=\"{raw}\" ({reason}). Falling back to default {default}.{hint}"
    );
    tracing::warn!("{warning}");
}
