//! Wording for:
//! 1. What people and channels are told when OneUptime AI's hold of a security case ends
//!    (Node's `Common/Server/Utils/SecurityCase/SecurityCaseAiHoldWords.ts` and
//!    `Common/Types/SecurityCase/SecurityCaseAiHold.ts`).
//! 2. Rendering a Response Plan step-check sentence in a recipient's timezone & clock
//!    (Node's `Common/Utils/SecurityCase/ResponsePlan/StepCheckSentences.ts` and
//!    `Common/Utils/MomentPhrases.ts`).

use crate::security_case_ai_hold::ATTACK_WINDOW_IN_MINUTES;
use crate::security_case_ai_weekly_digest::{hold_end_of, AiHoldEnd};
use crate::security_case_notifications::hand_off_sentence;
use chrono::{DateTime, Utc};
use ou_i18n::dates::{Clock, DateShape};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_workers::node_dates::{clock_is_twelve_hour, date_in_timezone, zone_abbreviation};
use serde_json::{Map, Value};
use std::collections::HashMap;

const NBSP: &str = "\u{00a0}";

/// Whether the hold's end sends what it held (`isSecurityCaseAiHoldAlerting`):
/// every end except `Resolved` and `TakenByPerson`.
pub fn is_ai_hold_alerting(outcome: Option<&str>) -> bool {
    match hold_end_of(outcome) {
        Some(AiHoldEnd::HandedToPeople) => true,
        Some(AiHoldEnd::Stopped) => outcome != Some("TakenByPerson"),
        Some(AiHoldEnd::Resolved) | None => false,
    }
}

/// Whether the hold ended because OneUptime AI or a rule handed the case to people
/// (`isSecurityCaseAiHoldHandedOff`): channel rules watching `WorkspaceUpdateKind::Ai` post too.
pub fn is_ai_hold_handed_off(outcome: Option<&str>) -> bool {
    hold_end_of(outcome) == Some(AiHoldEnd::HandedToPeople)
}

/// One of OneUptime AI's actions on a held case (`SecurityCaseAiHoldAction`).
#[derive(Debug, Clone)]
pub struct AiHoldAction {
    /// Stored `kind`.
    pub kind: String,
    /// Stored `status`.
    pub status: String,
    /// Optional `target`.
    pub target: Option<String>,
    /// Optional `evidence.verdict`.
    pub verdict: Option<String>,
}

/// A block a held case made (`SecurityCaseAiHoldBlock`).
#[derive(Debug, Clone)]
pub struct AiHoldBlock {
    /// Blocked IP/CIDR/value.
    pub value: String,
    /// When the block was created.
    pub created_at: Option<DateTime<Utc>>,
    /// When the block expires (`None` = until someone lifts it).
    pub expires_at: Option<DateTime<Utc>>,
    /// True if `expiresAt` column was explicitly `NULL` (permanent block).
    pub is_until_lifted: bool,
}

fn fill_action_template(template: &str, action: &AiHoldAction) -> String {
    template
        .replace("{{value}}", action.target.as_deref().unwrap_or_default())
        .replace("{{verdict}}", action.verdict.as_deref().unwrap_or_default())
}

fn action_done_title(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "TakeCase" => "Took the case",
        "SetPriority" => "Raised the priority",
        "MarkStepDone" => "Marked a step done",
        "MarkContained" => "Moved the case to Contained",
        "BlockAddress" => "Blocked {{value}} for 24 hours",
        "ContainAccount" => "Contained the account {{value}}",
        "ContainHost" => "Contained the host {{value}}",
        "DeclareIncident" => "Declared an incident",
        "RequestCodeFix" => "Asked Fix With AI for a pull request",
        "CloseCase" => "Closed the case as {{verdict}}",
        "LiftBlock" => "Lifted the case's blocks: {{value}}",
        "OfferRuleException" => "The rule's exception for {{value}} was added",
        "StepForPeople" => "A person did a step",
        "HandToPeople" => "Handed the case to people",
        _ => return None,
    })
}

fn action_ask_phrase(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "TakeCase" => "take the case",
        "SetPriority" => "raise the case's priority",
        "MarkStepDone" => "mark a step done",
        "MarkContained" => "move the case to Contained",
        "BlockAddress" => "block {{value}} for 24 hours",
        "ContainAccount" => "contain the account {{value}}",
        "ContainHost" => "contain the host {{value}}",
        "DeclareIncident" => "declare an incident",
        "RequestCodeFix" => "have Fix With AI open a pull request",
        "CloseCase" => "close the case as {{verdict}}",
        "LiftBlock" => "lift the case's blocks",
        "OfferRuleException" => "add an exception to the case's rule",
        "StepForPeople" => "do a step",
        "HandToPeople" => "hand the case over",
        _ => return None,
    })
}

/// `"a, b and c"` (`joinWithAnd`).
pub fn join_with_and(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// What OneUptime AI already did on the case (`describeAiHoldDone`).
pub fn describe_ai_hold_done(actions: &[AiHoldAction]) -> Vec<String> {
    actions
        .iter()
        .filter(|a| a.status == "Done" && a.kind != "StepForPeople" && a.kind != "HandToPeople")
        .filter_map(|a| Some(fill_action_template(action_done_title(&a.kind)?, a)))
        .collect()
}

/// What OneUptime AI waits for a person's approval to do (`describeAiHoldAsked`).
pub fn describe_ai_hold_asked(actions: &[AiHoldAction]) -> String {
    let phrases: Vec<String> = actions
        .iter()
        .filter(|a| a.status == "Asked")
        .filter_map(|a| Some(fill_action_template(action_ask_phrase(&a.kind)?, a)))
        .collect();
    join_with_and(&phrases)
}

/// `"52s"`, `"1m 52s"`, `"2h 5m"` (`describeAiHoldDuration`).
pub fn describe_ai_hold_duration(ms: i64) -> String {
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let seconds = ((ms as f64) / 1000.0).round().max(0.0) as i64;
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        let rest = seconds % 60;
        return if rest > 0 {
            format!("{minutes}m{NBSP}{rest}s")
        } else {
            format!("{minutes}m")
        };
    }
    let hours = minutes / 60;
    let rest_minutes = minutes % 60;
    if rest_minutes > 0 {
        format!("{hours}h{NBSP}{rest_minutes}m")
    } else {
        format!("{hours}h")
    }
}

/// `"24 hours"`, `"1 hour"`, `"30 minutes"` (`describeBlockLength`).
pub fn describe_block_length(ms: i64) -> String {
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let minutes = ((ms as f64) / 60_000.0).round().max(1.0) as i64;
    if minutes < 60 {
        return format!(
            "{minutes}{NBSP}{}",
            if minutes == 1 { "minute" } else { "minutes" }
        );
    }
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let hours = (minutes as f64 / 60.0).round() as i64;
    if hours < 48 {
        return format!("{hours}{NBSP}{}", if hours == 1 { "hour" } else { "hours" });
    }
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let days = (hours as f64 / 24.0).round() as i64;
    format!("{days}{NBSP}days")
}

/// `"Blocked 35.205.11.131 at Cloudflare for 24 hours."` (`describeAiHoldBlock`).
pub fn describe_ai_hold_block(block: &AiHoldBlock, destinations: &[String]) -> String {
    let at = if destinations.is_empty() {
        String::new()
    } else {
        format!(" at {}", join_with_and(destinations))
    };
    let length = match (block.expires_at, block.created_at) {
        (Some(expires), Some(created)) => {
            format!(
                " for {}",
                describe_block_length((expires - created).num_milliseconds())
            )
        }
        (None, _) if block.is_until_lifted => " until someone lifts it".to_owned(),
        _ => String::new(),
    };
    format!("Blocked {}{at}{length}.", block.value)
}

/// Inputs to [`describe_ai_hold_end`].
#[derive(Debug, Clone)]
pub struct DescribeAiHoldEndInput<'a> {
    pub outcome: &'a str,
    pub ai_name: &'a str,
    pub hand_off_reason: Option<&'a str>,
    pub asked: Option<&'a str>,
    pub ai_verdict: Option<&'a str>,
    pub held_minutes: Option<i64>,
    pub priority_name: Option<&'a str>,
    pub person_name: Option<&'a str>,
}

/// Why people are alerted now (`describeAiHoldEnd`).
pub fn describe_ai_hold_end(input: &DescribeAiHoldEndInput<'_>) -> String {
    let ai = input.ai_name;
    let person = input
        .person_name
        .filter(|s| !s.is_empty())
        .unwrap_or("Someone");

    match input.outcome {
        "NeedsApproval" => match input.asked.filter(|s| !s.is_empty()) {
            Some(asked) => format!("{ai} responded first and is waiting for approval to {asked}."),
            None => format!("{ai} responded first and is waiting for a person to approve a step."),
        },
        "HandedOff" => match input.hand_off_reason.and_then(hand_off_sentence) {
            Some(sentence) => format!("{ai} responded first, then handed the case to people. {sentence}"),
            None => format!("{ai} responded first, then handed the case to people."),
        },
        "TimeRanOut" => match input.held_minutes.filter(|m| *m > 0) {
            Some(mins) => format!(
                "{ai} responded first but did not finish within {mins}{NBSP}{}.",
                if mins == 1 { "minute" } else { "minutes" }
            ),
            None => format!("{ai} responded first but did not finish in time."),
        },
        "NotStarted" => format!("{ai} could not start working the case."),
        "NotMalicious" => match input
            .ai_verdict
            .filter(|v| !v.is_empty() && *v != "Inconclusive")
        {
            Some(verdict) => format!(
                "{ai}'s triage read the case as {verdict}, and it works only cases it reads as Likely Malicious on its own, so a person decides."
            ),
            None => format!("{ai}'s triage could not tell whether the case is real, so a person decides."),
        },
        "NotVerified" => {
            "The case was marked Contained, but OneUptime could not check every step that contains it."
                .to_owned()
        }
        "ActiveAttack" => format!(
            "Several security cases opened within {ATTACK_WINDOW_IN_MINUTES}{NBSP}minutes, which looks like an active attack."
        ),
        "TurnedOff" => format!("Letting {ai} respond first was turned off."),
        "ProductOff" => format!("Security Events is off on this server, so {ai} stopped responding first."),
        "PageNow" => format!("{person} pressed Page now."),
        "RoseInPriority" => match input.priority_name.filter(|s| !s.is_empty()) {
            Some(priority) => format!("The case rose to {priority}, which alerts people at once."),
            None => "The case rose to a priority that alerts people at once.".to_owned(),
        },
        "TakenByPerson" => {
            format!("{person} took the case while {ai} was on it, so nobody else was alerted.")
        }
        "Resolved" => format!("{ai} responded first, and nobody had to be alerted."),
        _ => format!("{ai} is working the case before anyone is alerted."),
    }
}

/// Summary lines for a held case resolved with nobody alerted (`buildAiHoldResolvedLines`).
#[derive(Debug, Clone)]
pub struct AiHoldResolvedLines {
    pub headline: String,
    pub facts: Vec<String>,
}

/// Builds the headline and fact bullets for a resolved held case (`buildAiHoldResolvedLines`).
#[allow(clippy::too_many_arguments)]
pub fn build_ai_hold_resolved_lines(
    ai_name: &str,
    case_number: &str,
    is_worked_by_ai: bool,
    is_closed: bool,
    took_ms: Option<i64>,
    blocks: &[AiHoldBlock],
    destinations: &[String],
    actions: &[AiHoldAction],
    is_nothing_through: bool,
) -> AiHoldResolvedLines {
    let took = took_ms
        .map(|ms| format!(" in {}", describe_ai_hold_duration(ms)))
        .unwrap_or_default();
    let verb = if is_closed { "closed" } else { "contained" };
    let headline = if is_worked_by_ai {
        format!("{ai_name} {verb} {case_number}{took}, so nobody was alerted.")
    } else {
        format!("{case_number} was {verb}{took}, before anyone had to be alerted.")
    };

    let mut facts: Vec<String> = blocks
        .iter()
        .map(|block| describe_ai_hold_block(block, destinations))
        .collect();

    for action in actions {
        if action.status == "Done"
            && (action.kind == "ContainAccount" || action.kind == "ContainHost")
        {
            if let Some(title) = action_done_title(&action.kind) {
                facts.push(format!("{}.", fill_action_template(title, action)));
            }
        }
    }

    if is_nothing_through {
        facts.push("Nothing reached the app: OneUptime saw every request turned away.".to_owned());
    }

    AiHoldResolvedLines { headline, facts }
}

/// Markdown headline & bullet list for a resolved held case (`buildAiHoldResolvedMarkdown`).
pub fn build_ai_hold_resolved_markdown(lines: &AiHoldResolvedLines) -> MarkdownText {
    let headline = FeedMarkdown::builder()
        .lit("✅ **")
        .text(&lines.headline)
        .lit("**")
        .build();
    if lines.facts.is_empty() {
        return headline;
    }
    let items: Vec<MarkdownArg<'_>> = lines.facts.iter().map(MarkdownArg::from).collect();
    let list = FeedMarkdown::bullet_list(&items, None);
    FeedMarkdown::join(
        &[
            MarkdownArg::Markdown(&headline),
            MarkdownArg::Markdown(&list),
        ],
        "\n\n",
    )
}

/// Channel headline when a held case alerts people (`buildAiHoldAlertMarkdown`).
pub fn build_ai_hold_alert_markdown(
    priority_name: &str,
    reason: &str,
    done: &[String],
) -> MarkdownText {
    let headline = FeedMarkdown::builder()
        .lit("🛡️ **New ")
        .text(priority_name)
        .lit(" security case.** ")
        .text(reason)
        .build();
    if done.is_empty() {
        return headline;
    }
    let done_items: Vec<MarkdownText> = done
        .iter()
        .map(|line| FeedMarkdown::builder().text(line).lit(".").build())
        .collect();
    let args: Vec<MarkdownArg<'_>> = done_items.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&args, " ");
    let already_done = FeedMarkdown::builder()
        .lit("Already done: ")
        .markdown(&joined)
        .build();
    FeedMarkdown::join(
        &[
            MarkdownArg::Markdown(&headline),
            MarkdownArg::Markdown(&already_done),
        ],
        "\n\n",
    )
}

/// `"Took the case. Blocked 35.205.11.131 for 24 hours."` (`describeAiHoldDoneLine`).
pub fn describe_ai_hold_done_line(done: &[String]) -> String {
    done.iter()
        .map(|line| format!("{line}."))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Elapsed minutes between `opened_at` and `ended_at`, rounded to whole minutes (at least 1)
/// (`getHeldMinutes`).
pub fn held_minutes(
    opened_at: Option<DateTime<Utc>>,
    ended_at: Option<DateTime<Utc>>,
) -> Option<i64> {
    let opened = opened_at?;
    let ended = ended_at?;
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let mins = ((ended - opened).num_milliseconds() as f64 / 60_000.0).round() as i64;
    Some(mins.max(1))
}

/// Whether `step_key` is of Response Plan step `kind` (`isResponseStepOfKind`).
pub fn is_response_step_of_kind(step_key: &str, kind: &str) -> bool {
    step_key == kind
        || step_key
            .strip_prefix(kind)
            .is_some_and(|rest| rest.starts_with(':'))
}

// ---------- Step-check sentence rendering (`StepCheckSentences.ts` + `MomentPhrases.ts`) ----------

const MAX_TEXT_LENGTH: usize = 1000;
const MAX_KEYS: usize = 24;

/// Sentences written before `#10622` that carry their own preposition before their moment
/// (`STEP_CHECK_SENTENCES_BEFORE_MOMENT_PHRASES`).
const LEGACY_PREPOSITION_SENTENCES: [&str; 32] = [
    "No request from {{address}} has reached your app since {{since}}. It sent {{count}} in the hour before.",
    "{{address}} still reaches your app: {{count}} requests in the last 30 minutes, the latest at {{latest}}.",
    "{{address}} got through again at {{time}}: the block is not holding.",
    "{{count}} requests from {{address}} have reached your app since {{time}}.",
    "No request from {{address}} has reached your app since {{since}}.",
    "{{address}} is blocked at {{destination}} since {{since}}, last confirmed {{confirmed}}.",
    "{{address}} is challenged at {{destination}} since {{since}}, last confirmed {{confirmed}}.",
    "{{range}}, which holds {{address}}, is blocked at {{destination}} since {{since}}, last confirmed {{confirmed}}.",
    "{{range}}, which holds {{address}}, is challenged at {{destination}} since {{since}}, last confirmed {{confirmed}}.",
    "Cloudflare has stopped {{count}} requests from {{address}} since the block at {{time}}.",
    "Cloudflare has stopped about {{count}} requests from {{address}} since the block at {{time}}.",
    "Cloudflare has challenged {{count}} requests from {{address}} since the challenge at {{time}}.",
    "Cloudflare has challenged about {{count}} requests from {{address}} since the challenge at {{time}}.",
    "Counted since {{time}}, when the case's first detection began.",
    "{{user}} is suspended in {{provider}} (since {{since}}).",
    "{{user}} is disabled in {{provider}}, and their sessions were ended at {{since}}.",
    "{{value}} is blocked on every machine with {{destination}} since {{since}}, until {{until}}.",
    "{{value}} is blocked on every machine with {{destination}} since {{since}}, until someone lifts it.",
    "The block on {{value}} ended at {{time}}, so your machines no longer block it.",
    "Since {{change}} shipped at {{time}}, all {{count}} attack requests to {{route}} were turned away.",
    "Since {{change}} shipped at {{time}}, none of the {{count}} attack requests to {{route}} reached the database.",
    "No attempts on {{route}} since {{change}} shipped at {{time}}.",
    "{{through}} of the {{count}} attack requests to {{route}} since {{change}} shipped at {{time}} got past your app's checks.",
    "{{through}} of the {{count}} attack requests to {{route}} since {{change}} shipped at {{time}} reached the database.",
    "An attack request to {{route}} got past your app's checks at {{time}}, after {{change}} shipped: the fix is not holding.",
    "An attack request to {{route}} reached the database at {{time}}, after {{change}} shipped: the fix is not holding.",
    "The fix {{pullRequest}} merged at {{time}}, but OneUptime has seen no deploy of it yet.",
    "Watching {{route}} until {{until}}: verified once {{count}} attack requests are turned away.",
    "Watching {{route}} until {{until}}: verified once {{count}} attack requests are kept out of the database.",
    "OneUptime watched {{route}} until {{until}}, and too few attacks came to verify the fix.",
    "{{user}}'s password was changed in {{provider}} at {{time}}, and their sessions were ended at {{ended}}.",
    "{{user}}'s password was changed in {{provider}} at {{time}}, but their sessions were not ended after the case opened.",
];

/// Parsed `SecurityCaseStepCheck.evidence.sentence` (`SecurityCaseStepCheckSentence`).
#[derive(Debug, Clone)]
pub struct StepCheckSentence {
    /// Singular / plain template or `(one, other)` plural template.
    pub template: StepCheckTemplate,
    /// Literal string values.
    pub values: HashMap<String, String>,
    /// Numeric values formatted in English.
    pub numbers: HashMap<String, f64>,
    /// ISO-8601 timestamps rendered in the recipient's timezone and clock.
    pub times: HashMap<String, DateTime<Utc>>,
    /// Count selecting `one` vs `other` for plural templates.
    pub count: i64,
}

/// Template form of a [`StepCheckSentence`].
#[derive(Debug, Clone)]
pub enum StepCheckTemplate {
    /// Fixed template string.
    Plain(String),
    /// Plural template (`one` when `count == 1`, else `other`).
    Plural { one: String, other: String },
}

fn clip_text_slice(text: &str) -> String {
    text.chars().take(MAX_TEXT_LENGTH).collect()
}

/// Reads `SecurityCaseStepCheck.evidence.sentence` safely (`readStepCheckEvidence`).
pub fn read_step_check_sentence_from_evidence(
    evidence: Option<&Value>,
) -> Option<StepCheckSentence> {
    let sentence = evidence?.get("sentence")?.as_object()?;
    let template = match sentence.get("template")? {
        Value::String(s) if !s.trim().is_empty() => StepCheckTemplate::Plain(clip_text_slice(s)),
        Value::Object(obj) => {
            let one = obj
                .get("one")
                .and_then(Value::as_str)
                .map(clip_text_slice)?;
            let other = obj
                .get("other")
                .and_then(Value::as_str)
                .map(clip_text_slice)?;
            if one.is_empty() || other.is_empty() {
                return None;
            }
            StepCheckTemplate::Plural { one, other }
        }
        _ => return None,
    };

    let mut values = HashMap::new();
    if let Some(map) = sentence.get("values").and_then(Value::as_object) {
        for (k, v) in map.iter().take(MAX_KEYS) {
            if let Some(s) = v.as_str() {
                values.insert(k.clone(), clip_text_slice(s));
            }
        }
    }

    let mut numbers = HashMap::new();
    if let Some(map) = sentence.get("numbers").and_then(Value::as_object) {
        for (k, v) in map.iter().take(MAX_KEYS) {
            if let Some(n) = v.as_f64().filter(|n| n.is_finite()) {
                numbers.insert(k.clone(), n);
            }
        }
    }

    let mut times = HashMap::new();
    if let Some(map) = sentence.get("times").and_then(Value::as_object) {
        for (k, v) in map.iter().take(MAX_KEYS) {
            if let Some(ts) = v
                .as_str()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc))
            {
                times.insert(k.clone(), ts);
            }
        }
    }

    let count = sentence
        .get("count")
        .and_then(|v| {
            v.as_i64().or_else(|| {
                #[allow(clippy::cast_possible_truncation)]
                v.as_f64().filter(|n| n.is_finite()).map(|n| n as i64)
            })
        })
        .unwrap_or(0);

    Some(StepCheckSentence {
        template,
        values,
        numbers,
        times,
        count,
    })
}

fn format_english_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        #[allow(clippy::cast_possible_truncation)]
        let int_val = n as i64;
        let negative = int_val < 0;
        let digits = int_val.unsigned_abs().to_string();
        let mut out =
            String::with_capacity(digits.len() + digits.len() / 3 + usize::from(negative));
        if negative {
            out.push('-');
        }
        for (i, ch) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push(',');
            }
            out.push(ch);
        }
        out
    } else {
        format!("{n}")
    }
}

fn format_moment_in_timezone(
    at: DateTime<Utc>,
    timezone: &str,
    use_12_hour: bool,
) -> (String, String, String) {
    let zone: ou_tz::Tz = timezone.trim().parse().unwrap_or(ou_tz::UTC);
    let local = at.with_timezone(&zone).naive_local();
    let day = date_in_timezone(at, timezone, DateShape::DAY, "en");
    let time_only = if use_12_hour {
        let hour24 = chrono::Timelike::hour(&local);
        let minute = chrono::Timelike::minute(&local);
        let suffix = if hour24 < 12 { "AM" } else { "PM" };
        let hour12 = match hour24 % 12 {
            0 => 12,
            h => h,
        };
        format!("{hour12}:{minute:02} {suffix}")
    } else {
        let hour24 = chrono::Timelike::hour(&local);
        let minute = chrono::Timelike::minute(&local);
        format!("{hour24:02}:{minute:02}")
    };
    let abbr = zone_abbreviation(zone, at);
    let clock = if abbr.is_empty() {
        time_only
    } else {
        format!("{time_only} {abbr}")
    };
    let whole = date_in_timezone(
        at,
        timezone,
        DateShape::day_and_time(Clock::twelve_hour(use_12_hour)),
        "en",
    );
    (day, clock, whole)
}

/// Renders a [`StepCheckSentence`] in English for `recipient_timezone` & `recipient_clock_format`
/// (defaulting to 24-hour on Automatic/None, matching Node's `wordStepCheckSentence` +
/// `writeMomentInTimezone` with `getPrefers12HourFormatFor(recipient, false)`).
pub fn word_step_check_sentence(
    sentence: &StepCheckSentence,
    recipient_timezone: Option<&str>,
    recipient_clock_format: Option<&str>,
) -> String {
    let timezone = recipient_timezone
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("UTC");
    // 24-hour on Automatic / None, 12-hour only when the user explicitly chose 12-hour.
    let use_12_hour = recipient_clock_format
        .and_then(clock_is_twelve_hour)
        .unwrap_or(false);

    let key = match &sentence.template {
        StepCheckTemplate::Plain(s) => s.as_str(),
        StepCheckTemplate::Plural { other, .. } => other.as_str(),
    };
    let is_legacy = LEGACY_PREPOSITION_SENTENCES.contains(&key);

    let mut replacements: Map<String, Value> = Map::new();
    for (k, v) in &sentence.values {
        replacements.insert(k.clone(), Value::String(v.clone()));
    }
    for (k, n) in &sentence.numbers {
        replacements.insert(k.clone(), Value::String(format_english_number(*n)));
    }
    for (k, at) in &sentence.times {
        let (day, clock, whole) = format_moment_in_timezone(*at, timezone, use_12_hour);
        let rendered = if is_legacy {
            whole
        } else {
            match k.as_str() {
                "since" => format!("since {day} at {clock}"),
                "until" => format!("until {day} at {clock}"),
                _ => format!("on {day} at {clock}"),
            }
        };
        replacements.insert(k.clone(), Value::String(rendered));
    }

    let template_str = match &sentence.template {
        StepCheckTemplate::Plain(s) => s.as_str(),
        StepCheckTemplate::Plural { one, other } => {
            if sentence.count == 1 {
                one.as_str()
            } else {
                other.as_str()
            }
        }
    };

    let mut out = template_str.to_owned();
    for (k, v) in &replacements {
        if let Some(text) = v.as_str() {
            out = out.replace(&format!("{{{{{k}}}}}"), text);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn ai_hold_words_match_node_for_resolved_and_alerting_outcomes() {
        assert!(!is_ai_hold_alerting(Some("Resolved")));
        assert!(!is_ai_hold_alerting(Some("TakenByPerson")));
        assert!(is_ai_hold_alerting(Some("TimeRanOut")));
        assert!(is_ai_hold_alerting(Some("PageNow")));
        assert!(is_ai_hold_handed_off(Some("NeedsApproval")));
        assert!(!is_ai_hold_handed_off(Some("PageNow")));

        let reason = describe_ai_hold_end(&DescribeAiHoldEndInput {
            outcome: "NeedsApproval",
            ai_name: "OneUptime AI",
            hand_off_reason: None,
            asked: Some("block 203.0.113.5 for 24 hours"),
            ai_verdict: None,
            held_minutes: None,
            priority_name: Some("High"),
            person_name: None,
        });
        assert_eq!(
            reason,
            "OneUptime AI responded first and is waiting for approval to block 203.0.113.5 for 24 hours."
        );

        let t0 = Utc
            .with_ymd_and_hms(2026, 12, 16, 10, 0, 0)
            .single()
            .unwrap_or_default();
        let t1 = t0 + chrono::Duration::hours(24);
        let lines = build_ai_hold_resolved_lines(
            "OneUptime AI",
            "SEC-12",
            true,
            false,
            Some(112_000),
            &[AiHoldBlock {
                value: "35.205.11.131".to_owned(),
                created_at: Some(t0),
                expires_at: Some(t1),
                is_until_lifted: false,
            }],
            &["Cloudflare".to_owned()],
            &[],
            true,
        );
        assert_eq!(
            lines.headline,
            format!("OneUptime AI contained SEC-12 in 1m{NBSP}52s, so nobody was alerted.")
        );
        assert_eq!(
            lines.facts,
            vec![
                format!("Blocked 35.205.11.131 at Cloudflare for 24{NBSP}hours."),
                "Nothing reached the app: OneUptime saw every request turned away.".to_owned(),
            ]
        );
    }

    #[test]
    fn step_check_sentence_formats_moments_in_recipient_timezone_and_clock() {
        let evidence = json!({
            "sentence": {
                "template": "{{address}} got through again {{time}}: the block is not holding.",
                "values": { "address": "35.205.11.131" },
                "times": { "time": "2026-12-16T10:15:00Z" }
            }
        });
        let sentence = read_step_check_sentence_from_evidence(Some(&evidence));
        assert!(sentence.is_some());
        if let Some(s) = sentence {
            assert_eq!(
                word_step_check_sentence(&s, Some("Europe/Berlin"), Some("24-hour")),
                "35.205.11.131 got through again on Dec 16, 2026 at 11:15 CET: the block is not holding."
            );
            assert_eq!(
                word_step_check_sentence(&s, Some("America/New_York"), Some("12-hour")),
                "35.205.11.131 got through again on Dec 16, 2026 at 5:15 AM EST: the block is not holding."
            );
            // Automatic defaults to 24-hour for step-check sentences.
            assert_eq!(
                word_step_check_sentence(&s, Some("UTC"), Some("Automatic")),
                "35.205.11.131 got through again on Dec 16, 2026 at 10:15 UTC: the block is not holding."
            );
        }
    }
}
