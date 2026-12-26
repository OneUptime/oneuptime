//! What a workspace summary needs before it can be sent at all: a project, a channel to post in,
//! something to say, and the days it says it of (Node's `WorkspaceSummarySetup`). The hooks hold a
//! write to it, and the job that sends a summary reads a stored one the same way.

use serde_json::{json, Map, Value};

/// `WORKSPACE_SUMMARY_NO_PROJECT_REASON`.
pub const NO_PROJECT_REASON: &str = "Summary project ID not found";
/// `WORKSPACE_SUMMARY_NO_CHANNELS_REASON`.
const NO_CHANNELS_REASON: &str = "The summary has no channel to post in.";
/// `WORKSPACE_SUMMARY_NO_ITEMS_REASON`.
const NO_ITEMS_REASON: &str = "The summary has no items picked under What to Include.";
/// `WORKSPACE_SUMMARY_LOOKBACK_REASON`.
const LOOKBACK_REASON: &str =
    "Lookback Period (Days) must be a whole number of days from 1 to 365 (a year).";

/// The days a summary covers when it says none it can (`DEFAULT_LOOKBACK_DAYS`).
pub(crate) const DEFAULT_LOOKBACK_DAYS: i64 = 7;
/// The most days a summary covers (`MAX_LOOKBACK_DAYS`).
const MAX_LOOKBACK_DAYS: i64 = 365;

/// Texts of a list - or the comma-separated names of one text, for channels -
/// each trimmed, none blank, in their order (`readTexts`).
fn read_texts<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    values
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .collect()
}

/// The channels a summary names: a list's texts, or the names between the
/// commas of one text (`readChannelNames`).
pub fn read_channel_names(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) => read_texts(text.split(',')),
        Some(Value::Array(values)) => read_texts(values.iter().filter_map(Value::as_str)),
        _ => Vec::new(),
    }
}

/// What a summary includes: a list's texts, or one text as one item
/// (`readSummaryItems`).
pub fn read_summary_items(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) => read_texts(std::iter::once(text.as_str())),
        Some(Value::Array(values)) => read_texts(values.iter().filter_map(Value::as_str)),
        _ => Vec::new(),
    }
}

/// The whole days, one or more, that a number says, or a text that spells one.
fn whole_days(value: Option<&Value>) -> Option<i64> {
    let days = match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }?;
    (days.fract() == 0.0 && days >= 1.0).then_some(days as i64)
}

/// The days a stored summary covers (`getLookbackDays`): its own, a year at
/// most, and 7 for one stored with less than a day, or with none.
pub fn lookback_days(value: Option<&Value>) -> i64 {
    whole_days(value).map_or(DEFAULT_LOOKBACK_DAYS, |days| days.min(MAX_LOOKBACK_DAYS))
}

/// Why a summary cannot be sent as it is set up, or none (`getSendProblem`).
pub fn send_problem(
    has_project: bool,
    channel_names: &[String],
    summary_items: &[String],
) -> Option<&'static str> {
    if !has_project {
        Some(NO_PROJECT_REASON)
    } else if channel_names.is_empty() {
        Some(NO_CHANNELS_REASON)
    } else if summary_items.is_empty() {
        Some(NO_ITEMS_REASON)
    } else {
        None
    }
}

/// Writes the channels, the items and the days a write sends as a summary keeps them, and answers
/// why it cannot be sent with them (`normalizeWrite`). What the write leaves out is not asked for:
/// a summary's name can be changed whatever else it holds.
pub(crate) fn normalize_write(write: &mut Map<String, Value>) -> Option<&'static str> {
    let mut problem = None;
    if let Some(channels) = write.get_mut("channelNames") {
        let names = read_channel_names(Some(channels));
        problem = names.is_empty().then_some(NO_CHANNELS_REASON);
        *channels = json!(names);
    }
    if let Some(items) = write.get_mut("summaryItems") {
        let picked = read_summary_items(Some(items));
        problem = problem.or(picked.is_empty().then_some(NO_ITEMS_REASON));
        *items = json!(picked);
    }
    if let Some(covers) = write.get_mut("numberOfDaysOfData") {
        match whole_days(Some(covers)).filter(|days| *days <= MAX_LOOKBACK_DAYS) {
            Some(days) => *covers = json!(days),
            None => problem = problem.or(Some(LOOKBACK_REASON)),
        }
    }
    problem
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_keeps_what_it_names_and_says_what_is_missing() {
        for (written, kept, problem) in [
            (
                json!({
                    "channelNames": "#ops, #alerts ,",
                    "summaryItems": [" Total ", ""],
                    "numberOfDaysOfData": " 30 ",
                }),
                json!({
                    "channelNames": ["#ops", "#alerts"],
                    "summaryItems": ["Total"],
                    "numberOfDaysOfData": 30,
                }),
                None,
            ),
            (
                json!({ "name": "Weekly" }),
                json!({ "name": "Weekly" }),
                None,
            ),
            (
                json!({ "channelNames": [" "], "summaryItems": [] }),
                json!({ "channelNames": [], "summaryItems": [] }),
                Some("The summary has no channel to post in."),
            ),
            (
                json!({ "channelNames": ["#ops"], "summaryItems": null }),
                json!({ "channelNames": ["#ops"], "summaryItems": [] }),
                Some("The summary has no items picked under What to Include."),
            ),
        ] {
            let mut write = written.as_object().cloned().unwrap_or_default();
            assert_eq!(normalize_write(&mut write), problem, "{written}");
            assert_eq!(Value::Object(write), kept);
        }
    }

    #[test]
    fn a_write_covers_a_whole_day_to_a_year() {
        let refused =
            "Lookback Period (Days) must be a whole number of days from 1 to 365 (a year).";
        for days in [
            json!(0),
            json!(-3),
            json!(1.5),
            json!(366),
            json!("soon"),
            json!(null),
        ] {
            let mut write = Map::from_iter([("numberOfDaysOfData".to_owned(), days.clone())]);
            assert_eq!(normalize_write(&mut write), Some(refused), "{days}");
        }
        for (days, kept) in [(json!(1), 1), (json!("365"), 365), (json!(7.0), 7)] {
            let mut write = Map::from_iter([("numberOfDaysOfData".to_owned(), days)]);
            assert_eq!(normalize_write(&mut write), None);
            assert_eq!(write["numberOfDaysOfData"], kept);
        }
    }

    #[test]
    fn a_stored_summary_never_covers_a_window_in_the_future() {
        assert_eq!(lookback_days(Some(&json!(14))), 14);
        assert_eq!(lookback_days(Some(&json!(0))), DEFAULT_LOOKBACK_DAYS);
        assert_eq!(lookback_days(Some(&json!(-3))), DEFAULT_LOOKBACK_DAYS);
        assert_eq!(lookback_days(Some(&json!(4000))), MAX_LOOKBACK_DAYS);
        assert_eq!(lookback_days(Some(&json!(" 30 "))), 30);
        assert_eq!(lookback_days(None), DEFAULT_LOOKBACK_DAYS);
    }

    #[test]
    fn channels_and_items_are_read_however_they_were_stored() {
        assert_eq!(
            read_channel_names(Some(&json!("#ops, dev ,,"))),
            ["#ops", "dev"]
        );
        assert_eq!(read_channel_names(Some(&json!([" ops ", 5, ""]))), ["ops"]);
        assert_eq!(read_summary_items(Some(&json!("All"))), ["All"]);
        assert!(read_summary_items(None).is_empty());
        assert_eq!(send_problem(false, &[], &[]), Some(NO_PROJECT_REASON));
        assert_eq!(send_problem(true, &[], &[]), Some(NO_CHANNELS_REASON));
        assert_eq!(
            send_problem(true, &["ops".to_string()], &[]),
            Some(NO_ITEMS_REASON)
        );
    }
}
