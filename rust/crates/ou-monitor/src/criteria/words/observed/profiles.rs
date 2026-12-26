//! What a Profiles monitor read of its window: how many profiles there were, and how much of them
//! ran through its function. That share is of the kinds of profile with one unit, so it is told
//! with their names.

use super::*;
use crate::criteria::words::explained::about;
use crate::json::items;
use ou_config::js::number_to_string;
use ou_telemetry::profile_kinds::kind_of;

/// The types of profile that a check has at `key` of its share.
fn types_at<'a>(check: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    let share = check.get("functionShare");
    let types = items(share.and_then(|share| share.get(key)));
    types.iter().filter_map(Value::as_str)
}

/// Each of `names` once, in their order.
fn each_once<T: PartialEq>(names: impl Iterator<Item = T>) -> Vec<T> {
    let mut once = Vec::new();
    for name in names {
        if !once.contains(&name) {
            once.push(name);
        }
    }
    once
}

/// What a type measures, "CPU time", or else its own name in quotes.
fn name_of(profile_type: &str) -> String {
    match kind_of(profile_type) {
        Some(kind) => kind.to_string(),
        None => format!("\"{profile_type}\""),
    }
}

pub(super) fn observed(judged: Judged<'_>) -> Option<EvaluationText> {
    let count = number_to_string(judged.number("/profileCount")?);
    if judged.check_on() == extra_check_on::PROFILE_COUNT {
        return Some(format!("Profile count was {count}.").into());
    }
    if judged.at("/functionShare").is_none() {
        return Some("No function is set on this monitor, so there is no share to compare.".into());
    }
    let name = judged.at("/functionShare/functionName");
    let name = name.map(Value::to_string).unwrap_or_default();
    let samples = judged.count("/functionShare/windowSampleCount");
    if samples <= 0.0 {
        return Some(
            format!("Nothing was profiled in the window, so {name} has no share to compare.")
                .into(),
        );
    }
    let share = number_to_string(judged.count("/functionShare/sharePercent"));
    let samples = number_to_string(samples);
    let read = each_once(types_at(judged.response, "profileTypes").map(name_of));
    let mut told = if read.is_empty() {
        format!("{name} was {share}% of the window ({samples} samples).")
    } else {
        let read = listed(&read);
        format!("{name} was {share}% of the window's {read} ({samples} samples).")
    };
    let left_out = types_at(judged.response, "leftOutProfileTypes").map(|left_out| {
        let name = name_of(left_out);
        // CPU time was read in one unit and not in the other: the type says which it is.
        if read.contains(&name) {
            format!("\"{left_out}\"")
        } else {
            name
        }
    });
    let left_out = each_once(left_out);
    if !left_out.is_empty() {
        let left_out = listed(&left_out);
        told.push_str(&format!(" In another unit, so left out: {left_out}."));
    }
    Some(told.into())
}

/// What was found of the share, with the kinds of profile it is of before it: "CPU time - Function
/// Share (in %) was 45, above the 30 threshold."
pub(in crate::criteria) fn share_found(check: &Value, found: EvaluationText) -> EvaluationText {
    let named = |profile_type: &str| {
        let kind = match kind_of(profile_type) {
            Some(kind) => SentenceValue::term(kind),
            None => SentenceValue::from(profile_type),
        };
        EvaluationSentence::new("{{kind}}").with("kind", kind)
    };
    let kinds = each_once(types_at(check, "profileTypes").map(named));
    if kinds.is_empty() {
        return found;
    }
    about(EvaluationSentence::list(kinds).into(), found)
}
