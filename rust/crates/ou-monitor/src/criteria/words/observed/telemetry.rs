//! What was counted in the logs, spans, exceptions and profiles of a window.

use super::*;
use crate::anomaly::exception_history::{days_of_exceptions, describe_count, ExceptionBaseline};
use crate::anomaly::payload::{baselines_of, EXCEPTION_BASELINES};
use crate::anomaly::settings::AnomalySettings;
use crate::criteria::words::numbers::{counted, summarized};
use crate::criteria_types::{is_anomaly_filter_type, MetricReadings};
use ou_config::js::{number_to_string, utf16_len, utf16_prefix};

/// How much of the value of a label a sentence shows.
const LABEL_CHARS: usize = 100;

/// What a filter on a metric read, in the unit of its threshold.
pub(in crate::criteria::words) fn metric(readings: &MetricReadings) -> EvaluationText {
    let name = match &readings.variable {
        Some(variable) => format!("Metric Value ({variable})"),
        None => "Metric Value".to_string(),
    };
    let style = readings.style();
    match summarized(&readings.values, |value| style.write(value)) {
        Some(summary) => format!("{name} recorded {summary}.").into(),
        None => format!("{name} returned no data points.").into(),
    }
}

pub(super) fn logs(judged: Judged<'_>) -> Option<EvaluationText> {
    let count = number_to_string(judged.number("/logCount")?);
    if found_no_group(judged) {
        return Some("No logs matched, so there was no group to evaluate.".into());
    }
    let Some(group) = group_of(judged.response) else {
        return Some(format!("Log count was {count}.").into());
    };
    if is_anomaly_filter_type(judged.filter_type()) {
        return Some(
            "Anomaly detection is not evaluated per group - the baseline covers the whole monitor, \
             not each group."
                .into(),
        );
    }
    Some(format!("Log count for {group} was {count}.").into())
}

pub(super) fn spans(judged: Judged<'_>) -> Option<EvaluationText> {
    let count = judged.number("/spanCount")?;
    let written = number_to_string(count);
    if judged.at("/isQuietWindow") == Some(&Value::Bool(true)) {
        return Some(
            "No span matched in the window, from any group: the whole app went quiet, so no group \
             was evaluated."
                .into(),
        );
    }
    if found_no_group(judged) {
        return Some("No spans matched, so there was no group to evaluate.".into());
    }
    let Some(group) = group_of(judged.response) else {
        return Some(format!("Span count was {written}.").into());
    };
    // A group without a span is listed because it sent some in the week before.
    let silent = if count == 0.0 {
        ": it sent spans in the week before the window, and none in it"
    } else {
        ""
    };
    Some(format!("Span count for {group} was {written}{silent}.").into())
}

/// Whether the check looked for groups and there was none.
fn found_no_group(judged: Judged<'_>) -> bool {
    let groups = judged.at("/groupBreakdown").and_then(Value::as_array);
    groups.is_some_and(Vec::is_empty)
}

/// The group that a check of a grouped monitor was narrowed to: "service = cart, region = (not
/// set)".
pub(in crate::criteria::words) fn group_of(response: &Value) -> Option<String> {
    let labels = response.get("seriesLabels")?.as_object()?;
    let labels = labels.iter().map(|(name, value)| {
        let value = if value.is_null() {
            String::new()
        } else {
            js_string(value)
        };
        let value = match utf16_len(&value) {
            0 => "(not set)".to_string(),
            length if length > LABEL_CHARS => {
                format!("{}...", utf16_prefix(&value, LABEL_CHARS))
            }
            _ => value,
        };
        format!("{name} = {value}")
    });
    Some(labels.collect::<Vec<String>>().join(", "))
}

pub(super) fn security_events(judged: Judged<'_>) -> Option<EvaluationText> {
    let count = number_to_string(judged.number("/securityEventCount")?);
    Some(format!("Security event count was {count}.").into())
}

/// The same for each check of an AI monitor: how many answers there were, and how many of them
/// were bad.
pub(super) fn answers(judged: Judged<'_>) -> Option<EvaluationText> {
    let answers = judged.number("/llmAnswerCount")?;
    if answers == 0.0 {
        return Some("The AI gave no answers in the window.".into());
    }
    let bad = number_to_string(judged.count("/llmBadAnswerCount"));
    let percent = number_to_string(judged.count("/llmBadAnswerPercent"));
    let were = counted(answers, "AI answer was", "AI answers were");
    Some(format!("{bad} of {were} bad ({percent}%).").into())
}

pub(super) fn profiles(judged: Judged<'_>) -> Option<EvaluationText> {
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
    Some(format!("{name} was {share}% of the window ({samples} samples).").into())
}

pub(super) fn exceptions(judged: Judged<'_>) -> Option<EvaluationText> {
    let count = judged.number("/exceptionCount")?;
    let shown = |pointer: &str| number_to_string(judged.count(pointer));
    let share = |of: (&str, &str), field: &str, needs: &str| {
        let Some(percent) = judged.number(&format!("/{field}WithExceptionsPercent")) else {
            return format!(
                "No {} in the window to take a share of: the spans named no {needs}, or none \
                 arrived.",
                of.0
            );
        };
        let affected = shown(&format!("/{field}WithExceptionsCount"));
        let one = field.trim_end_matches('s');
        let all = counted(judged.count(&format!("/{one}Count")), of.0, of.1);
        format!(
            "{}% of the window's {} had a matching exception: {affected} of {all}.",
            number_to_string(percent),
            of.1
        )
    };
    let text = match judged.check_on() {
        extra_check_on::NEW_EXCEPTION_COUNT => {
            let new = judged.count("/newExceptionCount");
            let were = counted(new, "exception was", "exceptions were");
            format!("{were} seen for the first time in the window.")
        }
        extra_check_on::REGRESSED_EXCEPTION_COUNT => {
            let back = judged.count("/regressedExceptionCount");
            let exceptions = counted(back, "resolved exception", "resolved exceptions");
            format!("{exceptions} came back in the window.")
        }
        extra_check_on::EXCEPTION_INCREASE_PERCENT => format!(
            "Exception count was {}, {}% above the usual {} per window over the day before.",
            number_to_string(count),
            shown("/exceptionCountIncreasePercent"),
            shown("/exceptionCountBaseline"),
        ),
        extra_check_on::SESSIONS_WITH_EXCEPTIONS_PERCENT => {
            share(("session", "sessions"), "sessions", "session.id")
        }
        extra_check_on::SESSION_COUNT => {
            let sessions = judged.count("/sessionCount");
            let were = counted(sessions, "session was", "sessions were");
            format!("{were} in the window.")
        }
        extra_check_on::INSTALLS_WITH_EXCEPTIONS_PERCENT => share(
            ("install", "installs"),
            "installs",
            "app.installation.id or device.id",
        ),
        extra_check_on::INSTALL_COUNT => {
            let installs = judged.count("/installCount");
            let were = counted(installs, "install was", "installs were");
            format!("{were} in the window.")
        }
        _ if is_anomaly_filter_type(judged.filter_type()) => {
            let settings = AnomalySettings::of(judged.filter);
            let days = days_of_exceptions(&settings);
            let baselines = baselines_of::<ExceptionBaseline>(judged.response, EXCEPTION_BASELINES);
            let baseline = baselines
                .into_iter()
                .find(|known| known.window_days == days);
            describe_count(baseline.as_ref(), count, &settings)
        }
        _ => format!("Exception count was {}.", number_to_string(count)),
    };
    Some(text.into())
}
