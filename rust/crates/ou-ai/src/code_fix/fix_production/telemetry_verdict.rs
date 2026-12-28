//! Whether a merged AI telemetry improvement - `ImproveInstrumentation`, `ImproveLogging`,
//! `ImproveTracing` - sends what it adds once it runs (Node's `TelemetryFixVerdict`): the pure
//! decisions behind the Telemetry check, so every rule is pinned by tests.
//!
//! What a fix adds is read from its pull request's diff: the text quoted on the lines it adds - a
//! span's name, an attribute's key, a log's message ([`read_added_quoted_text`]). Text the
//! service (or, with no service, the project) already sent in the week before the merge is not
//! new, so it is left out; what is left is looked for in the deployed fix. That ties the verdict
//! to this fix's own changes: a name that arrives was quoted by the fix and was never sent before.
//!
//! - Verified: something the fix adds arrives from the deployed fix, or a service that sent no
//!   spans (or logs) before starts sending them;
//! - Regressed: a service whose spans (or logs) arrived steadily before sends none at all after
//!   the rollout grace - the change broke them;
//! - Unverifiable: `max_watch_days` pass with neither, or the fix quotes nothing to look for and
//!   names no service to watch.
//!
//! Nothing is decided before the fix has run `min_watch_hours`: a whole day, so a service that
//! only sends at some hours is not taken for one that stopped, and something that arrived is not
//! Verified by a deploy that broke the rest of its telemetry.

use std::collections::HashSet;
use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use regex_automata::meta::Regex;
use serde::{Deserialize, Serialize};

use super::check::FixProductionStatus;
use super::verdict::{
    capitalize, describe_duration, fit_verdict, format_count, quote_name, watched_milliseconds,
    FixProductionVerdict, FIX_PRODUCTION_THRESHOLDS, HOUR_IN_MS,
};

/// The Telemetry check's thresholds (`TELEMETRY_FIX_THRESHOLDS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TelemetryFixThresholds {
    pub rollout_grace_minutes: i64,
    pub min_watch_hours: i64,
    pub max_watch_days: i64,
    /// The window before the merge that says what was sent already.
    pub baseline_days: i64,
    /// How many spans (or logs) the service's rate before the fix must predict for the watched
    /// time before none arriving means the fix stopped them.
    pub min_expected_signal: i64,
}

/// The thresholds of a telemetry improvement.
pub const TELEMETRY_FIX_THRESHOLDS: TelemetryFixThresholds = TelemetryFixThresholds {
    rollout_grace_minutes: FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
    min_watch_hours: 24,
    max_watch_days: 7,
    baseline_days: 7,
    min_expected_signal: 100,
};

/// How much of a diff is read (`TELEMETRY_FIX_DIFF_LIMITS`). The diff is the customer's code,
/// read on a schedule: every limit is a count, and the scan is one pass, never a regular
/// expression over a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TelemetryFixDiffLimits {
    /// The most quoted texts kept.
    pub max_texts: usize,
    pub min_text_length: usize,
    pub max_text_length: usize,
    /// A line is read only this far: past it is generated or minified code.
    pub max_line_length: usize,
    /// The most diff text read in all.
    pub max_diff_characters: usize,
}

/// The limits a diff is read within.
pub const TELEMETRY_FIX_DIFF_LIMITS: TelemetryFixDiffLimits = TelemetryFixDiffLimits {
    max_texts: 200,
    min_text_length: 3,
    max_text_length: 200,
    max_line_length: 2000,
    max_diff_characters: 2_000_000,
};

/// The telemetry a telemetry improvement adds to (`TelemetryFixSignal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub enum TelemetryFixSignal {
    Spans,
    Logs,
}

impl TelemetryFixSignal {
    /// Its word in a summary.
    fn words(self) -> &'static str {
        match self {
            Self::Spans => "spans",
            Self::Logs => "logs",
        }
    }

    /// Where what it adds arrives (`ARRIVAL_KINDS_BY_SIGNAL`).
    pub fn arrival_kinds(self) -> [TelemetryArrivalKind; 2] {
        match self {
            Self::Spans => [
                TelemetryArrivalKind::SpanName,
                TelemetryArrivalKind::SpanAttribute,
            ],
            Self::Logs => [
                TelemetryArrivalKind::LogAttribute,
                TelemetryArrivalKind::LogBody,
            ],
        }
    }
}

/// Where a text the fix adds arrived (`TelemetryArrivalKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TelemetryArrivalKind {
    SpanName,
    SpanAttribute,
    LogAttribute,
    LogBody,
}

impl TelemetryArrivalKind {
    fn words(self) -> &'static str {
        match self {
            Self::SpanName => "span",
            Self::SpanAttribute => "span attribute",
            Self::LogAttribute => "log attribute",
            Self::LogBody => "log",
        }
    }
}

/// A text the fix adds that arrived, and where (`TelemetryArrival`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryArrival {
    pub text: String,
    pub kind: TelemetryArrivalKind,
}

/// The spans and logs a service sent over a window (`TelemetrySignalCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TelemetrySignalCounts {
    pub spans: u64,
    pub logs: u64,
}

impl TelemetrySignalCounts {
    fn of(self, signal: TelemetryFixSignal) -> u64 {
        match signal {
            TelemetryFixSignal::Spans => self.spans,
            TelemetryFixSignal::Logs => self.logs,
        }
    }
}

/// The most arrivals a summary names; the rest are counted (`MAX_NAMED_ARRIVALS`).
const MAX_NAMED_ARRIVALS: usize = 3;

const QUOTES: [u16; 3] = [b'"' as u16, b'\'' as u16, b'`' as u16];
const BACKSLASH: u16 = b'\\' as u16;
const PLUS: u16 = b'+' as u16;
const NEWLINE: u16 = b'\n' as u16;

/// A letter of any script (`/\p{L}/u`).
fn letter() -> Option<&'static Regex> {
    static LETTER: OnceLock<Option<Regex>> = OnceLock::new();
    LETTER.get_or_init(|| Regex::new(r"\p{L}").ok()).as_ref()
}

/// What a diff's added lines quote (`readAddedQuotedText`'s answer).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddedQuotedText {
    pub texts: Vec<String>,
    /// Whether a limit stopped the read before the end of the diff.
    pub is_truncated: bool,
}

/// The text quoted on the lines a diff adds, in the order it appears, each once
/// (`readAddedQuotedText`): what a telemetry improvement names. A patch is the host's per-file
/// unified diff; its added lines start with "+". A quote that does not close on its line, a text
/// with an escape or an interpolation in it (its value at run time is not the text), and one
/// without a letter are left out. Read as JavaScript reads it, in UTF-16 units.
pub fn read_added_quoted_text(patches: &[String]) -> AddedQuotedText {
    let limits = TELEMETRY_FIX_DIFF_LIMITS;
    let mut seen: HashSet<String> = HashSet::new();
    let mut read = AddedQuotedText::default();
    let mut characters_read = 0usize;
    for patch in patches {
        let units: Vec<u16> = patch.encode_utf16().collect();
        let mut line_start = 0usize;
        while line_start < units.len() {
            if characters_read >= limits.max_diff_characters || read.texts.len() >= limits.max_texts
            {
                read.is_truncated = true;
                return read;
            }
            let line_end = units[line_start..]
                .iter()
                .position(|unit| *unit == NEWLINE)
                .map_or(units.len(), |offset| line_start + offset);
            // An added line; "+++ " heads a file in a whole diff.
            let heads_a_file = units[line_start..].starts_with(&[PLUS, PLUS, PLUS, b' ' as u16]);
            if units[line_start] == PLUS && !heads_a_file {
                let end = line_end.min(line_start + 1 + limits.max_line_length);
                for text in quoted_on_line(&units, line_start + 1, end) {
                    if read.texts.len() < limits.max_texts && seen.insert(text.clone()) {
                        read.texts.push(text);
                    }
                }
            }
            characters_read += line_end - line_start + 1;
            line_start = line_end + 1;
        }
    }
    read
}

/// The quoted texts between `start` and `end` of one line (`readQuotedOnLine`).
fn quoted_on_line(units: &[u16], start: usize, end: usize) -> Vec<String> {
    let mut found = Vec::new();
    let mut index = start;
    while index < end {
        let quote = units[index];
        if !QUOTES.contains(&quote) {
            index += 1;
            continue;
        }
        let mut close = index + 1;
        let mut has_escape = false;
        while close < end && units[close] != quote {
            if units[close] == BACKSLASH {
                has_escape = true;
                close += 1;
            }
            close += 1;
        }
        // Unclosed on this line: an apostrophe in a comment, or a string that goes on.
        if close >= end {
            return found;
        }
        let value = String::from_utf16_lossy(&units[index + 1..close]);
        let value = value.trim_matches(crate::llm::is_js_white_space);
        if !has_escape && is_name_like(value) {
            found.push(value.to_string());
        }
        index = close + 1;
    }
    found
}

/// Whether a quoted text names something (`isNameLike`): long enough, not too long, no
/// interpolation or line break, and at least one letter, in any script - "200", "..." and "-->"
/// name nothing.
fn is_name_like(value: &str) -> bool {
    let limits = TELEMETRY_FIX_DIFF_LIMITS;
    let length = value.encode_utf16().count();
    if length < limits.min_text_length
        || length > limits.max_text_length
        || value.contains("${")
        || value.contains('\n')
    {
        return false;
    }
    letter().is_some_and(|letter| letter.is_match(value))
}

/// A fix with nothing to look for (`decideTelemetryBaseline`): one that quotes nothing new and
/// names no service whose spans and logs can be followed is Unverifiable at once.
pub fn decide_telemetry_baseline(
    candidate_count: usize,
    is_service_scoped: bool,
) -> Option<FixProductionVerdict> {
    if candidate_count > 0 || is_service_scoped {
        return None;
    }
    Some(FixProductionVerdict::new(
        FixProductionStatus::Unverifiable,
        "The fix's changes quote no span name, attribute key or log text that was not sent already, and it names no service whose telemetry to follow, so there is nothing to look for in production.",
    ))
}

/// `span "checkout.pay", log attribute "order.id" and 2 more` (`describeArrivals`).
pub fn describe_arrivals(arrivals: &[TelemetryArrival]) -> String {
    let named: Vec<String> = arrivals
        .iter()
        .take(MAX_NAMED_ARRIVALS)
        .map(|arrival| format!("{} {}", arrival.kind.words(), quote_name(&arrival.text)))
        .collect();
    let more = arrivals.len() - named.len();
    if more > 0 {
        return format!(
            "{} and {} more",
            named.join(", "),
            format_count(more as f64)
        );
    }
    match named.as_slice() {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// What a deployed telemetry improvement is decided on (`decideTelemetryVerdict`'s input).
#[derive(Debug, Clone)]
pub struct TelemetryVerdictInput<'a> {
    pub deployed_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub signals: &'a [TelemetryFixSignal],
    /// How many texts the fix adds are looked for.
    pub candidate_count: usize,
    /// The texts that arrived from the deployed fix.
    pub arrivals: &'a [TelemetryArrival],
    /// The service's spans and logs before the merge and since the rollout grace - none when no
    /// service is followed.
    pub baseline_counts: Option<TelemetrySignalCounts>,
    pub since_counts: Option<TelemetrySignalCounts>,
    /// `describeDeploy`'s words for the deploy.
    pub deploy_label: &'a str,
}

/// A deployed telemetry improvement, watched (`decideTelemetryVerdict`; see the module's
/// comment). The counts are the service's, read after the rollout grace whatever version sent
/// them - a broken exporter sends no version.
pub fn decide_telemetry_verdict(input: &TelemetryVerdictInput<'_>) -> FixProductionVerdict {
    let thresholds = TELEMETRY_FIX_THRESHOLDS;
    let watched = watched_milliseconds(
        input.deployed_at,
        input.now,
        thresholds.rollout_grace_minutes,
    );
    let watched_hours = watched as f64 / HOUR_IN_MS as f64;
    let has_run_a_day = watched_hours >= thresholds.min_watch_hours as f64;
    let deploy = input.deploy_label;
    // A signal the service sent steadily before, and none of since.
    if let (true, Some(before), Some(since)) =
        (has_run_a_day, input.baseline_counts, input.since_counts)
    {
        for signal in input.signals {
            let sent = before.of(*signal);
            let expected = (sent as f64 / (thresholds.baseline_days * 24) as f64) * watched_hours;
            if expected >= thresholds.min_expected_signal as f64 && since.of(*signal) == 0 {
                return fit_verdict(FixProductionVerdict::new(
                    FixProductionStatus::Regressed,
                    format!(
                        "The service sent {} {} in the {} days before the fix merged, and none in the {} since {deploy} shipped it, so the fix stopped them.",
                        format_count(sent as f64),
                        signal.words(),
                        thresholds.baseline_days,
                        describe_duration(watched)
                    ),
                ));
            }
        }
    }
    // A signal the service never sent before, and sends since.
    let started = match (input.baseline_counts, input.since_counts) {
        (Some(before), Some(since)) => input
            .signals
            .iter()
            .copied()
            .find(|signal| before.of(*signal) == 0 && since.of(*signal) > 0),
        _ => None,
    };
    if !input.arrivals.is_empty() || started.is_some() {
        let what = match started.filter(|_| input.arrivals.is_empty()) {
            Some(signal) => format!(
                "The service sent no {} in the {} days before the fix merged, and sends them since {deploy} shipped it",
                signal.words(),
                thresholds.baseline_days
            ),
            None => format!(
                "{} sends what the fix adds: {}",
                capitalize(deploy),
                describe_arrivals(input.arrivals)
            ),
        };
        if !has_run_a_day {
            return fit_verdict(FixProductionVerdict::new(
                FixProductionStatus::Watching,
                format!(
                    "{what}. It counts once the fix has run for a day without stopping the rest of the service's telemetry."
                ),
            ));
        }
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Verified,
            format!("{what}."),
        ));
    }
    let looked_for = if input.candidate_count == 1 {
        "the 1 name it adds".to_string()
    } else {
        format!(
            "the {} names it adds",
            format_count(input.candidate_count as f64)
        )
    };
    if watched_hours >= (thresholds.max_watch_days * 24) as f64 {
        return fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            if input.candidate_count > 0 {
                format!(
                    "None of {looked_for} arrived in the {} since {deploy} shipped the fix: the code that sends them may not have run.",
                    describe_duration(watched)
                )
            } else {
                format!(
                    "The fix's changes quote nothing new to look for, and the service's telemetry kept arriving in the {} since {deploy} shipped the fix.",
                    describe_duration(watched)
                )
            },
        ));
    }
    // Worded the same on every check, so a check that learns nothing writes nothing.
    fit_verdict(FixProductionVerdict::new(
        FixProductionStatus::Watching,
        if input.candidate_count > 0 {
            format!(
                "{} shipped the fix; none of {looked_for} has arrived yet.",
                capitalize(deploy)
            )
        } else {
            format!(
                "{} shipped the fix; the service's telemetry is followed to see it keeps arriving.",
                capitalize(deploy)
            )
        },
    ))
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};

    use super::*;

    fn deployed_at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, 20, 10, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn watched(hours: f64) -> DateTime<Utc> {
        deployed_at()
            + Duration::minutes(TELEMETRY_FIX_THRESHOLDS.rollout_grace_minutes)
            + Duration::milliseconds((hours * HOUR_IN_MS as f64) as i64)
    }

    fn span() -> TelemetryArrival {
        TelemetryArrival {
            text: "checkout.pay".to_string(),
            kind: TelemetryArrivalKind::SpanName,
        }
    }

    struct Case {
        signals: Vec<TelemetryFixSignal>,
        candidates: usize,
        arrivals: Vec<TelemetryArrival>,
        before: Option<TelemetrySignalCounts>,
        since: Option<TelemetrySignalCounts>,
    }

    impl Default for Case {
        fn default() -> Self {
            Self {
                signals: vec![TelemetryFixSignal::Spans],
                candidates: 4,
                arrivals: Vec::new(),
                before: Some(TelemetrySignalCounts {
                    spans: 52_000,
                    logs: 0,
                }),
                since: Some(TelemetrySignalCounts {
                    spans: 9_000,
                    logs: 0,
                }),
            }
        }
    }

    fn decide(now: DateTime<Utc>, case: Case) -> FixProductionVerdict {
        decide_telemetry_verdict(&TelemetryVerdictInput {
            deployed_at: deployed_at(),
            now,
            signals: &case.signals,
            candidate_count: case.candidates,
            arrivals: &case.arrivals,
            baseline_counts: case.before,
            since_counts: case.since,
            deploy_label: "version 2.3.2",
        })
    }

    fn counts(spans: u64, logs: u64) -> Option<TelemetrySignalCounts> {
        Some(TelemetrySignalCounts { spans, logs })
    }

    fn texts(patches: &[&str]) -> Vec<String> {
        read_added_quoted_text(&patches.iter().map(|p| (*p).to_string()).collect::<Vec<_>>()).texts
    }

    #[test]
    fn the_thresholds_and_the_diffs_limits_are_pinned() {
        assert_eq!(
            TELEMETRY_FIX_THRESHOLDS,
            TelemetryFixThresholds {
                rollout_grace_minutes: 10,
                min_watch_hours: 24,
                max_watch_days: 7,
                baseline_days: 7,
                min_expected_signal: 100,
            }
        );
        assert_eq!(
            TELEMETRY_FIX_DIFF_LIMITS,
            TelemetryFixDiffLimits {
                max_texts: 200,
                min_text_length: 3,
                max_text_length: 200,
                max_line_length: 2000,
                max_diff_characters: 2_000_000,
            }
        );
    }

    #[test]
    fn span_names_attribute_keys_and_log_messages_are_read_in_order_each_once() {
        let patch = [
            "@@ -10,6 +10,12 @@ export async function pay(order) {",
            "   const total = sum(order);",
            "-  logger.info(`Paid ${order.id}`);",
            "+  return tracer.startActiveSpan(\"checkout.pay\", async (span) => {",
            "+    span.setAttribute(\"order.id\", order.id);",
            "+    logger.info('Payment captured', { orderId: order.id });",
            "+    span.setAttribute(\"order.id\", order.id);",
            "+    // don't record the card number",
            "+    logger.info(`Paid ${order.id}`);",
            "+    const empty = \"\";",
            "+    const status = \"200\";",
            "+    log.debug(\"escaped \\\"quote\\\" inside\");",
            "+++ b/not-a-line-of-code.ts",
            "     const unchanged = \"context line\";",
        ]
        .join("\n");
        assert_eq!(
            read_added_quoted_text(&[patch]),
            AddedQuotedText {
                texts: vec![
                    "checkout.pay".to_string(),
                    "order.id".to_string(),
                    "Payment captured".to_string()
                ],
                is_truncated: false,
            }
        );
        // Context and removed lines are not what the fix adds.
        assert!(texts(&["-  log(\"removed text\")", " log(\"context text\")"]).is_empty());
        // An interpolation, an escape, no letter, or too short a text is left out.
        assert!(
            texts(&["+ a(\"${x} paid\") b(\"\\tTab name\") c(\"404\") d(\"ok\") e(\"--->\")"])
                .is_empty()
        );
        // Any script counts, and a quote unclosed on its line ends the line.
        assert_eq!(
            texts(&["+ log.info(\"注文を受け付けました\") // it's \"kept\""]),
            vec!["注文を受け付けました".to_string()]
        );
        // Files are read in order; a file without a diff adds nothing.
        assert_eq!(
            texts(&["+ span(\"first.span\")", "", "+ span(\"second.span\")"]),
            vec!["first.span".to_string(), "second.span".to_string()]
        );
    }

    #[test]
    fn a_diff_is_read_within_its_limits() {
        let patch: String = (0..250)
            .map(|n| format!("+ span(\"span.number.{n}\")"))
            .collect::<Vec<_>>()
            .join("\n");
        let read = read_added_quoted_text(&[patch]);
        assert_eq!(read.texts.len(), 200);
        assert_eq!(read.texts[199], "span.number.199");
        assert!(read.is_truncated);
        // A minified line is read only as far as 2,000 characters.
        assert!(texts(&[&format!("+{}span(\"too.far.in\")", " ".repeat(2100))]).is_empty());
        // A text over 200 characters is not a name.
        assert!(texts(&[&format!("+ log(\"{}\")", "a".repeat(201))]).is_empty());
        // Megabytes of diff stop at 2,000,000 characters.
        let line = "+ span(\"a.b\") log(\"text with 'quotes' in it\") x(\"\n";
        let big = line.repeat(60_000);
        assert!(big.len() > 2_000_000);
        assert_eq!(
            read_added_quoted_text(&[big.clone(), big]),
            AddedQuotedText {
                texts: vec!["a.b".to_string(), "text with 'quotes' in it".to_string()],
                is_truncated: true,
            }
        );
        // One line of megabytes is read only as far as its first 2,000 characters.
        assert_eq!(
            texts(&[&format!(
                "+ span(\"first.one\") {}",
                "x(\"".repeat(1_500_000)
            )]),
            vec!["first.one".to_string()]
        );
    }

    #[test]
    fn what_arrived_is_named_as_what_it_is_and_the_rest_counted() {
        assert_eq!(describe_arrivals(&[span()]), "span \"checkout.pay\"");
        let attribute = TelemetryArrival {
            text: "order.id".to_string(),
            kind: TelemetryArrivalKind::SpanAttribute,
        };
        assert_eq!(
            describe_arrivals(&[span(), attribute]),
            "span \"checkout.pay\" and span attribute \"order.id\""
        );
        let arrival = |text: &str, kind| TelemetryArrival {
            text: text.to_string(),
            kind,
        };
        assert_eq!(
            describe_arrivals(&[
                span(),
                arrival("orderId", TelemetryArrivalKind::LogAttribute),
                arrival("Payment captured", TelemetryArrivalKind::LogBody),
                arrival("a.b", TelemetryArrivalKind::SpanName),
                arrival("c.d", TelemetryArrivalKind::SpanName),
            ]),
            "span \"checkout.pay\", log attribute \"orderId\", log \"Payment captured\" and 2 more"
        );
    }

    #[test]
    fn a_fix_with_nothing_to_look_for_cannot_be_verified() {
        assert_eq!(
            decide_telemetry_baseline(0, false),
            Some(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The fix's changes quote no span name, attribute key or log text that was not sent already, and it names no service whose telemetry to follow, so there is nothing to look for in production."
            ))
        );
        assert_eq!(decide_telemetry_baseline(0, true), None);
        assert_eq!(decide_telemetry_baseline(2, false), None);
    }

    #[test]
    fn what_arrives_or_starts_is_verified_after_a_day() {
        assert_eq!(
            decide(watched(2.0), Case { arrivals: vec![span()], ..Case::default() }),
            FixProductionVerdict::new(
                FixProductionStatus::Watching,
                "Version 2.3.2 sends what the fix adds: span \"checkout.pay\". It counts once the fix has run for a day without stopping the rest of the service's telemetry."
            )
        );
        assert_eq!(
            decide(
                watched(24.0),
                Case {
                    arrivals: vec![span()],
                    ..Case::default()
                }
            ),
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "Version 2.3.2 sends what the fix adds: span \"checkout.pay\"."
            )
        );
        assert_eq!(
            decide(
                watched(30.0),
                Case {
                    candidates: 0,
                    before: counts(0, 900),
                    since: counts(400, 120),
                    ..Case::default()
                }
            ),
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "The service sent no spans in the 7 days before the fix merged, and sends them since version 2.3.2 shipped it."
            )
        );
    }

    #[test]
    fn a_service_that_sent_steadily_and_sends_nothing_after_a_day_is_regressed() {
        assert_eq!(
            decide(
                watched(26.0),
                Case {
                    arrivals: vec![span()],
                    since: counts(0, 0),
                    ..Case::default()
                }
            ),
            FixProductionVerdict::new(
                FixProductionStatus::Regressed,
                "The service sent 52,000 spans in the 7 days before the fix merged, and none in the 26 hours since version 2.3.2 shipped it, so the fix stopped them."
            )
        );
        // Not within the first day, nor when little was expected: 600 spans a week is 3.6 an
        // hour, so 100 are expected only after 28 hours.
        let silent = || Case {
            since: counts(0, 0),
            ..Case::default()
        };
        assert_eq!(
            decide(watched(23.0), silent()).status,
            FixProductionStatus::Watching
        );
        let rare = || Case {
            before: counts(600, 0),
            since: counts(0, 0),
            ..Case::default()
        };
        assert_eq!(
            decide(watched(27.0), rare()).status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            decide(watched(28.0), rare()).status,
            FixProductionStatus::Regressed
        );
        // Only the signals the fix improves are followed.
        assert_eq!(
            decide(
                watched(30.0),
                Case {
                    signals: vec![TelemetryFixSignal::Logs],
                    since: counts(0, 0),
                    ..Case::default()
                }
            )
            .status,
            FixProductionStatus::Watching
        );
    }

    #[test]
    fn nothing_arriving_in_a_week_is_unverifiable_and_the_watch_keeps_its_words() {
        assert_eq!(
            decide(watched(7.0 * 24.0), Case::default()),
            FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "None of the 4 names it adds arrived in the 7 days since version 2.3.2 shipped the fix: the code that sends them may not have run."
            )
        );
        assert_eq!(
            decide(watched(7.0 * 24.0), Case { candidates: 0, ..Case::default() }).summary,
            "The fix's changes quote nothing new to look for, and the service's telemetry kept arriving in the 7 days since version 2.3.2 shipped the fix."
        );
        // A project-wide fix is decided by what arrives alone.
        let project_wide = |arrivals: Vec<TelemetryArrival>| Case {
            arrivals,
            before: None,
            since: None,
            ..Case::default()
        };
        assert_eq!(
            decide(watched(30.0), project_wide(vec![span()])).status,
            FixProductionStatus::Verified
        );
        assert_eq!(
            decide(watched(30.0), project_wide(Vec::new())).status,
            FixProductionStatus::Watching
        );
        assert_eq!(
            decide(watched(1.0), Case::default()),
            decide(watched(100.0), Case::default())
        );
        assert_eq!(
            decide(watched(1.0), Case::default()).summary,
            "Version 2.3.2 shipped the fix; none of the 4 names it adds has arrived yet."
        );
        assert_eq!(
            decide(
                watched(1.0),
                Case {
                    candidates: 1,
                    ..Case::default()
                }
            )
            .summary,
            "Version 2.3.2 shipped the fix; none of the 1 name it adds has arrived yet."
        );
    }

    #[test]
    fn verified_means_something_arrived_or_started_after_a_day_with_no_signal_stopped() {
        let mut state: u64 = 5097;
        let mut random = |below: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % below
        };
        for _ in 0..2000 {
            let hours = random(8 * 24) as f64;
            let before = TelemetrySignalCounts {
                spans: if random(3) == 0 { 0 } else { random(100_000) },
                logs: if random(3) == 0 { 0 } else { random(100_000) },
            };
            let since = TelemetrySignalCounts {
                spans: if random(2) == 0 { 0 } else { random(5000) },
                logs: if random(2) == 0 { 0 } else { random(5000) },
            };
            let arrivals = if random(2) == 0 {
                Vec::new()
            } else {
                vec![span()]
            };
            let signals = [
                vec![TelemetryFixSignal::Spans],
                vec![TelemetryFixSignal::Logs],
                vec![TelemetryFixSignal::Spans, TelemetryFixSignal::Logs],
            ][random(3) as usize]
                .clone();
            let verdict = decide(
                watched(hours),
                Case {
                    signals: signals.clone(),
                    arrivals: arrivals.clone(),
                    before: Some(before),
                    since: Some(since),
                    ..Case::default()
                },
            );
            if verdict.status == FixProductionStatus::Verified {
                assert!(hours >= 24.0);
                assert!(
                    !arrivals.is_empty()
                        || signals
                            .iter()
                            .any(|s| before.of(*s) == 0 && since.of(*s) > 0)
                );
            }
            if verdict.status == FixProductionStatus::Regressed {
                assert!(hours >= 24.0);
                assert!(signals
                    .iter()
                    .any(|s| before.of(*s) > 0 && since.of(*s) == 0));
            }
            if hours >= 7.0 * 24.0 {
                assert_ne!(verdict.status, FixProductionStatus::Watching);
            }
        }
    }
}
