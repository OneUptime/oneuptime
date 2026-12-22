//! Core types, evidence serialization, wording, cadence/settling state machine, and traits
//! for Response Plan step checks (`StepCheck.ts`, `SecurityCaseStepCheckState.ts`,
//! `SecurityCaseStepCheckEvidence.ts`, `SecurityCaseResponseLink.ts`, `StepCheckWords.ts`,
//! `StepCheckSentences.ts`, `MomentPhrases.ts`, `FixStepState.ts`, `#10340`, `#10347`, `#10603`).

mod evidence;
mod sentence_words;

pub use evidence::*;
pub use sentence_words::*;

use crate::security_case_context::matches::SecurityCaseMatchesJson;
use crate::security_case_step_checks::response_plan::{
    ResponsePlan, ResponseStep, ResponseStepCheck, ResponseTask,
};
use crate::security_signals::entities::SecurityEntity;
use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// The docs section that says what OneUptime needs to check a step (`STEP_CHECK_DOCS_PATH`).
pub const STEP_CHECK_DOCS_PATH: &str = "/telemetry/security-cases#how-oneuptime-checks-a-step";

/// Maximum facts kept on one check's evidence (`STEP_CHECK_MAX_FACTS`).
pub const STEP_CHECK_MAX_FACTS: usize = 24;

/// Maximum links kept on one check's evidence (`STEP_CHECK_MAX_LINKS`).
pub const STEP_CHECK_MAX_LINKS: usize = 6;

/// Maximum trace ids carried by an `OpenTraces` link (`RESPONSE_LINK_MAX_TRACES`).
pub const RESPONSE_LINK_MAX_TRACES: usize = 20;

/// Longest wait between checks of a step, in minutes (`STEP_CHECK_MAX_INTERVAL_IN_MINUTES`).
pub const STEP_CHECK_MAX_INTERVAL_IN_MINUTES: i64 = 60;

/// How long a step may go unchecked before consecutive read failures reset (`READ_FAILURES_LAPSE_MINUTES`).
pub const READ_FAILURES_LAPSE_MINUTES: i64 = 2 * STEP_CHECK_MAX_INTERVAL_IN_MINUTES;

/// When a case with no step to check is read again (`SECURITY_CASE_STEP_CHECK_IDLE_MINUTES`).
pub const SECURITY_CASE_STEP_CHECK_IDLE_MINUTES: i64 = 30;

pub(super) const MAX_TEXT_LENGTH: usize = 1000;
pub(super) const MAX_KEYS: usize = 24;
pub(super) const MAX_LINK_TEXT_LENGTH: usize = 2048;

/// What OneUptime found when it checked a Response Plan step (`SecurityCaseStepCheckState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SecurityCaseStepCheckState {
    /// OneUptime confirmed it.
    #[serde(rename = "Verified")]
    Verified,
    /// What OneUptime sees fits it being done, but a person confirms it.
    #[serde(rename = "Looks Done")]
    LooksDone,
    /// OneUptime sees it is not done.
    #[serde(rename = "Not Done")]
    NotDone,
    /// OneUptime has no data to check with, and its evidence says why.
    #[serde(rename = "Cannot Tell")]
    CannotTell,
    /// It was done, and stopped holding.
    #[serde(rename = "Regressed")]
    Regressed,
    /// The evidence says the step does not apply so far.
    #[serde(rename = "Not Needed")]
    NotNeeded,
}

impl SecurityCaseStepCheckState {
    /// Wire value stored in `"SecurityCaseStepCheck"."state"`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "Verified",
            Self::LooksDone => "Looks Done",
            Self::NotDone => "Not Done",
            Self::CannotTell => "Cannot Tell",
            Self::Regressed => "Regressed",
            Self::NotNeeded => "Not Needed",
        }
    }

    /// Parses a stored state string (`isSecurityCaseStepCheckState`).
    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw {
            "Verified" => Self::Verified,
            "Looks Done" => Self::LooksDone,
            "Not Done" => Self::NotDone,
            "Cannot Tell" => Self::CannotTell,
            "Regressed" => Self::Regressed,
            "Not Needed" => Self::NotNeeded,
            _ => return None,
        })
    }

    /// Whether this state counts a step done by OneUptime's own check (`isStepCheckDone`).
    pub const fn is_done(self) -> bool {
        matches!(self, Self::Verified | Self::NotNeeded)
    }

    /// Whether OneUptime last saw the step holding (`isStepCheckHolding`).
    pub const fn is_holding(self) -> bool {
        matches!(self, Self::Verified | Self::LooksDone)
    }
}

/// What a fact line says of the thing it names (`StepCheckFactMark`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StepCheckFactMark {
    /// OneUptime read it back, done.
    #[serde(rename = "Done")]
    Done,
    /// Still to do.
    #[serde(rename = "NotDone")]
    NotDone,
    /// A person confirms it.
    #[serde(rename = "Confirm")]
    Confirm,
    /// Why OneUptime could not read something back, and how to let it.
    #[serde(rename = "HowToCheck")]
    HowToCheck,
    /// Said under a change, of a way in it leaves open to anyone (`#11378`).
    #[serde(rename = "Exposed")]
    Exposed,
}

impl StepCheckFactMark {
    /// Parses a stored fact mark.
    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw {
            "Done" => Self::Done,
            "NotDone" => Self::NotDone,
            "Confirm" => Self::Confirm,
            "HowToCheck" => Self::HowToCheck,
            "Exposed" => Self::Exposed,
            _ => return None,
        })
    }
}

/// Whether `mark` belongs to a sub-line that travels with the line above it
/// (`isStepCheckFactMarkUnderLine`).
pub const fn is_step_check_fact_mark_under_line(mark: Option<StepCheckFactMark>) -> bool {
    matches!(mark, None | Some(StepCheckFactMark::Exposed))
}

/// A route-free descriptor for a link carried by a plan step or step-check evidence
/// (`ResponseLink`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum ResponseLink {
    /// The Traces explorer on these traces.
    #[serde(rename = "OpenTraces", rename_all = "camelCase")]
    OpenTraces {
        /// Trace IDs (up to 20, unique).
        trace_ids: Vec<String>,
        /// Window start ISO time (both start & end or neither).
        #[serde(skip_serializing_if = "Option::is_none")]
        start_time: Option<String>,
        /// Window end ISO time.
        #[serde(skip_serializing_if = "Option::is_none")]
        end_time: Option<String>,
    },
    /// The Security Events explorer on the events naming an observable.
    #[serde(rename = "OpenEvents", rename_all = "camelCase")]
    OpenEvents {
        /// Value the events name.
        observable: String,
        /// Window start ISO time.
        start_time: String,
        /// Window end ISO time.
        end_time: String,
    },
    /// A page of the connected product that holds the evidence.
    #[serde(rename = "OpenProvider", rename_all = "camelCase")]
    OpenProvider {
        /// Display name of the provider.
        provider: String,
        /// HTTPS URL in that product.
        url: String,
    },
    /// The Scrub Rules of logs or traces.
    #[serde(rename = "OpenScrubRules", rename_all = "camelCase")]
    OpenScrubRules {
        /// `"log"` or `"trace"`.
        signal: String,
    },
    /// The project's Blocklist on an address or range.
    #[serde(rename = "OpenBlocklist", rename_all = "camelCase")]
    OpenBlocklist {
        /// Address or CIDR range.
        value: String,
    },
    /// Cloud -> Connect, optionally focusing one connection by UUID.
    #[serde(rename = "OpenCloudConnection", rename_all = "camelCase")]
    OpenCloudConnection {
        /// Connection UUID (lowercase), or `None` for the page itself.
        #[serde(skip_serializing_if = "Option::is_none")]
        connection_id: Option<String>,
    },
    /// Security Events -> Connections, optionally focusing one connection by UUID.
    #[serde(rename = "OpenSecurityEventConnection", rename_all = "camelCase")]
    OpenSecurityEventConnection {
        /// Connection UUID (lowercase), or `None` for the page itself.
        #[serde(skip_serializing_if = "Option::is_none")]
        connection_id: Option<String>,
    },
}

pub(super) fn read_link_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(MAX_LINK_TEXT_LENGTH).collect())
        .unwrap_or_default()
}

pub(super) fn read_link_time(value: Option<&Value>) -> Option<String> {
    let text = read_link_text(value);
    if text.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(&text).ok()?;
    Some(text)
}

pub(super) fn is_https_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://") && url.len() > 8 && !url.chars().any(char::is_whitespace)
}

pub(super) fn is_block_value(value: &str) -> bool {
    if value.is_empty() || value.len() > 64 {
        return false;
    }
    let mut parts = value.split('/');
    let Some(addr) = parts.next() else {
        return false;
    };
    if addr.is_empty()
        || !addr
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == '.' || c == ':')
    {
        return false;
    }
    match parts.next() {
        None => true,
        Some(prefix) => {
            parts.next().is_none()
                && !prefix.is_empty()
                && prefix.len() <= 3
                && prefix.chars().all(|c| c.is_ascii_digit())
        }
    }
}

pub(super) fn is_docs_path(path: &str) -> bool {
    path.starts_with('/')
        && path
            .chars()
            .skip(1)
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '#' | '.' | '_' | '-'))
}

/// Validates and reads a stored [`ResponseLink`] (`readResponseLink`).
pub fn read_response_link(value: Option<&Value>) -> Option<ResponseLink> {
    let obj = value?.as_object()?;
    let kind = obj.get("kind").and_then(Value::as_str)?;
    match kind {
        "OpenTraces" => {
            let mut seen = HashSet::new();
            let mut trace_ids = Vec::new();
            if let Some(items) = obj.get("traceIds").and_then(Value::as_array) {
                for item in items {
                    let id = read_link_text(Some(item));
                    if !id.is_empty() && seen.insert(id.clone()) {
                        trace_ids.push(id);
                        if trace_ids.len() >= RESPONSE_LINK_MAX_TRACES {
                            break;
                        }
                    }
                }
            }
            if trace_ids.is_empty() {
                return None;
            }
            let start = read_link_time(obj.get("startTime"));
            let end = read_link_time(obj.get("endTime"));
            let (start_time, end_time) = match (start, end) {
                (Some(s), Some(e)) => (Some(s), Some(e)),
                _ => (None, None),
            };
            Some(ResponseLink::OpenTraces {
                trace_ids,
                start_time,
                end_time,
            })
        }
        "OpenEvents" => {
            let observable = read_link_text(obj.get("observable"));
            let start_time = read_link_time(obj.get("startTime"))?;
            let end_time = read_link_time(obj.get("endTime"))?;
            if observable.is_empty() {
                return None;
            }
            Some(ResponseLink::OpenEvents {
                observable,
                start_time,
                end_time,
            })
        }
        "OpenProvider" => {
            let provider = read_link_text(obj.get("provider"));
            let url = read_link_text(obj.get("url"));
            if provider.is_empty() || !is_https_url(&url) {
                return None;
            }
            Some(ResponseLink::OpenProvider { provider, url })
        }
        "OpenScrubRules" => {
            let signal = obj.get("signal").and_then(Value::as_str)?;
            if signal == "log" || signal == "trace" {
                Some(ResponseLink::OpenScrubRules {
                    signal: signal.to_string(),
                })
            } else {
                None
            }
        }
        "OpenBlocklist" => {
            let value = read_link_text(obj.get("value"));
            if is_block_value(&value) {
                Some(ResponseLink::OpenBlocklist { value })
            } else {
                None
            }
        }
        "OpenCloudConnection" => {
            let id = read_link_text(obj.get("connectionId"));
            let connection_id = Uuid::parse_str(&id).ok().map(|u| u.to_string());
            Some(ResponseLink::OpenCloudConnection { connection_id })
        }
        "OpenSecurityEventConnection" => {
            let id = read_link_text(obj.get("connectionId"));
            let connection_id = Uuid::parse_str(&id).ok().map(|u| u.to_string());
            Some(ResponseLink::OpenSecurityEventConnection { connection_id })
        }
        _ => None,
    }
}

/// Either a single English translation key or a count-dependent `{ one, other }` pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SentenceTemplate {
    /// Fixed template string.
    Single(String),
    /// Singular/plural templates keyed by `count`.
    Plural {
        /// Form for `count == 1`.
        one: String,
        /// General form.
        other: String,
    },
}

impl SentenceTemplate {
    /// Static helper for single template strings.
    pub fn single(s: impl Into<String>) -> Self {
        Self::Single(s.into())
    }

    /// Static helper for plural template pairs.
    pub fn plural(one: impl Into<String>, other: impl Into<String>) -> Self {
        Self::Plural {
            one: one.into(),
            other: other.into(),
        }
    }

    /// Canonical key of a sentence template (`getStepCheckSentenceKey`).
    pub fn key(&self) -> &str {
        match self {
            Self::Single(s) => s,
            Self::Plural { other, .. } => other,
        }
    }
}

/// Static plural template pair (`PluralTemplate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluralTemplate {
    /// Singular form (`count == 1`).
    pub one: &'static str,
    /// Plural/other form.
    pub other: &'static str,
}

impl From<PluralTemplate> for SentenceTemplate {
    fn from(value: PluralTemplate) -> Self {
        Self::Plural {
            one: value.one.to_string(),
            other: value.other.to_string(),
        }
    }
}

impl From<&'static str> for SentenceTemplate {
    fn from(value: &'static str) -> Self {
        Self::Single(value.to_string())
    }
}

impl From<String> for SentenceTemplate {
    fn from(value: String) -> Self {
        Self::Single(value)
    }
}

/// A structured sentence kept in step-check evidence (`SecurityCaseStepCheckSentence`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseStepCheckSentence {
    /// English translation key or plural pair.
    pub template: SentenceTemplate,
    /// Raw string substitutions.
    pub values: BTreeMap<String, String>,
    /// Numeric substitutions formatted in the reader's locale.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub numbers: Option<BTreeMap<String, f64>>,
    /// ISO timestamps worded in the reader's timezone/role.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub times: Option<BTreeMap<String, String>>,
    /// Pluralization count.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<i64>,
    /// Optional visual mark on a fact line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mark: Option<StepCheckFactMark>,
    /// Optional inline link on a fact line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<ResponseLink>,
}

/// Primitive values stored inside `evidence.data` (`SecurityCaseStepCheckData`).
pub type SecurityCaseStepCheckData = BTreeMap<String, Value>;

/// Evidence stored on `"SecurityCaseStepCheck"."evidence"` (`SecurityCaseStepCheckEvidence`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseStepCheckEvidence {
    /// Primary sentence shown beside the step.
    pub sentence: SecurityCaseStepCheckSentence,
    /// Additional lines in the "How We Know" fold.
    pub facts: Vec<SecurityCaseStepCheckSentence>,
    /// Evidence links (traces, events, provider pages, blocklist).
    pub links: Vec<ResponseLink>,
    /// Optional docs path when `CannotTell`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docs_path: Option<String>,
    /// Machine-readable figures and timestamps for subsequent checks.
    pub data: SecurityCaseStepCheckData,
}

/// Optional extras for constructing a [`SecurityCaseStepCheckSentence`].
#[derive(Debug, Default)]
pub struct SentenceExtras {
    /// Numeric substitutions.
    pub numbers: BTreeMap<String, f64>,
    /// Timestamp substitutions.
    pub times: BTreeMap<String, Option<DateTime<Utc>>>,
    /// Plural count.
    pub count: Option<i64>,
    /// Fact mark.
    pub mark: Option<StepCheckFactMark>,
    /// Fact link.
    pub link: Option<ResponseLink>,
}

/// Formats an ISO-8601 UTC timestamp with milliseconds matching JS `Date.prototype.toISOString()`.
pub fn iso_millis(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Builds a [`SecurityCaseStepCheckSentence`] (`sentence` in `StepCheck.ts`).
pub fn sentence<T, I, K, V>(
    template: T,
    values: I,
    extras: SentenceExtras,
) -> SecurityCaseStepCheckSentence
where
    T: Into<SentenceTemplate>,
    I: IntoIterator<Item = (K, V)>,
    K: Into<String>,
    V: Into<String>,
{
    let values_map: BTreeMap<String, String> = values
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    let times_map: BTreeMap<String, String> = extras
        .times
        .into_iter()
        .filter_map(|(k, v)| v.map(|dt| (k, iso_millis(dt))))
        .collect();
    SecurityCaseStepCheckSentence {
        template: template.into(),
        values: values_map,
        numbers: if extras.numbers.is_empty() {
            None
        } else {
            Some(extras.numbers)
        },
        times: if times_map.is_empty() {
            None
        } else {
            Some(times_map)
        },
        count: extras.count,
        mark: extras.mark,
        link: extras.link,
    }
}

/// Convenience for a sentence with only string substitutions.
pub fn plain_sentence<T, I, K, V>(template: T, values: I) -> SecurityCaseStepCheckSentence
where
    T: Into<SentenceTemplate>,
    I: IntoIterator<Item = (K, V)>,
    K: Into<String>,
    V: Into<String>,
{
    sentence(template, values, SentenceExtras::default())
}

/// Builder input for [`evidence_of`].
#[derive(Debug, Clone)]
pub struct EvidenceBuilder {
    /// Main sentence.
    pub sentence: SecurityCaseStepCheckSentence,
    /// Facts list.
    pub facts: Vec<SecurityCaseStepCheckSentence>,
    /// Links (None entries filtered out).
    pub links: Vec<Option<ResponseLink>>,
    /// Optional docs path.
    pub docs_path: Option<String>,
    /// Data map (`Value::Null` kept, absent keys omitted).
    pub data: BTreeMap<String, Value>,
}

/// Builds a [`SecurityCaseStepCheckEvidence`] (`evidenceOf` in `StepCheck.ts`).
pub fn evidence_of(builder: EvidenceBuilder) -> SecurityCaseStepCheckEvidence {
    SecurityCaseStepCheckEvidence {
        sentence: builder.sentence,
        facts: builder.facts,
        links: builder.links.into_iter().flatten().collect(),
        docs_path: builder.docs_path.filter(|p| !p.is_empty()),
        data: builder.data,
    }
}

pub(super) fn cut_evidence_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|s| s.chars().take(MAX_TEXT_LENGTH).collect())
        .unwrap_or_default()
}

/// Reads and sanitizes a stored [`SecurityCaseStepCheckSentence`] (`readStepCheckSentence`).
pub fn read_step_check_sentence(value: Option<&Value>) -> Option<SecurityCaseStepCheckSentence> {
    let obj = value?.as_object()?;
    let raw_template = obj.get("template")?;
    let template = if let Some(s) = raw_template.as_str() {
        if s.trim().is_empty() {
            return None;
        }
        SentenceTemplate::Single(s.chars().take(MAX_TEXT_LENGTH).collect())
    } else {
        let t_obj = raw_template.as_object()?;
        let one = cut_evidence_text(t_obj.get("one"));
        let other = cut_evidence_text(t_obj.get("other"));
        if one.is_empty() || other.is_empty() {
            return None;
        }
        SentenceTemplate::Plural { one, other }
    };

    let mut values = BTreeMap::new();
    if let Some(v_obj) = obj.get("values").and_then(Value::as_object) {
        for (k, v) in v_obj.iter().take(MAX_KEYS) {
            if let Some(s) = v.as_str() {
                values.insert(k.clone(), s.chars().take(MAX_TEXT_LENGTH).collect());
            }
        }
    }

    let mut numbers = BTreeMap::new();
    if let Some(n_obj) = obj.get("numbers").and_then(Value::as_object) {
        for (k, v) in n_obj.iter().take(MAX_KEYS) {
            if let Some(n) = v.as_f64().filter(|n| n.is_finite()) {
                numbers.insert(k.clone(), n);
            }
        }
    }

    let mut times = BTreeMap::new();
    if let Some(t_obj) = obj.get("times").and_then(Value::as_object) {
        for (k, v) in t_obj.iter().take(MAX_KEYS) {
            if let Some(s) = v.as_str() {
                if DateTime::parse_from_rfc3339(s).is_ok() {
                    times.insert(k.clone(), s.to_string());
                }
            }
        }
    }

    let count = obj
        .get("count")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .map(|n| (n.trunc() as i64).max(0));

    let mark = obj
        .get("mark")
        .and_then(Value::as_str)
        .and_then(StepCheckFactMark::parse);

    let link = read_response_link(obj.get("link"));

    Some(SecurityCaseStepCheckSentence {
        template,
        values,
        numbers: if numbers.is_empty() {
            None
        } else {
            Some(numbers)
        },
        times: if times.is_empty() { None } else { Some(times) },
        count,
        mark,
        link,
    })
}

/// Reads and sanitizes a stored [`SecurityCaseStepCheckEvidence`] (`readStepCheckEvidence`).
pub fn read_step_check_evidence(value: Option<&Value>) -> Option<SecurityCaseStepCheckEvidence> {
    let obj = value?.as_object()?;
    let sentence = read_step_check_sentence(obj.get("sentence"))?;
    let facts = obj
        .get("facts")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| read_step_check_sentence(Some(item)))
                .take(STEP_CHECK_MAX_FACTS)
                .collect()
        })
        .unwrap_or_default();
    let links = obj
        .get("links")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| read_response_link(Some(item)))
                .take(STEP_CHECK_MAX_LINKS)
                .collect()
        })
        .unwrap_or_default();
    let docs_path_raw = cut_evidence_text(obj.get("docsPath"));
    let docs_path = if !docs_path_raw.is_empty() && is_docs_path(&docs_path_raw) {
        Some(docs_path_raw)
    } else {
        None
    };

    let mut data = BTreeMap::new();
    if let Some(d_obj) = obj.get("data").and_then(Value::as_object) {
        for (k, v) in d_obj.iter().take(MAX_KEYS) {
            match v {
                Value::Null | Value::Bool(_) => {
                    data.insert(k.clone(), v.clone());
                }
                Value::Number(num) => {
                    if num.as_f64().is_some_and(f64::is_finite) {
                        data.insert(k.clone(), v.clone());
                    }
                }
                Value::String(s) => {
                    data.insert(
                        k.clone(),
                        Value::String(s.chars().take(MAX_TEXT_LENGTH).collect()),
                    );
                }
                _ => {}
            }
        }
    }

    Some(SecurityCaseStepCheckEvidence {
        sentence,
        facts,
        links,
        docs_path,
        data,
    })
}

/// Reads an ISO timestamp stored inside `evidence.data` (`readStepCheckDataTime`).
pub fn read_step_check_data_time(
    data: Option<&SecurityCaseStepCheckData>,
    key: &str,
) -> Option<DateTime<Utc>> {
    let raw = data?.get(key)?.as_str()?;
    if raw.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// The later of two optional moments (`laterOf`).
pub fn later_of(
    left: Option<DateTime<Utc>>,
    right: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    match (left, right) {
        (Some(l), Some(r)) => Some(if l >= r { l } else { r }),
        (l, r) => l.or(r),
    }
}

/// Since when a step is done, as far as anyone said (`getDoneSince`).
pub fn get_done_since(target: &StepCheckTarget) -> Option<DateTime<Utc>> {
    let ticked_at = target
        .task
        .as_ref()
        .filter(|t| t.is_done)
        .and_then(|t| t.done_at);
    let previous = target.previous.as_ref();

    if previous.is_some_and(|p| p.state == SecurityCaseStepCheckState::Regressed) {
        let regressed_since = previous.and_then(|p| p.state_since);
        return match (ticked_at, regressed_since) {
            (Some(t), Some(r)) if t > r => Some(t),
            _ => None,
        };
    }

    let seen_holding_since = previous.filter(|p| p.state.is_holding()).and_then(|p| {
        read_step_check_data_time(Some(&p.evidence.data), "doneSince").or(p.state_since)
    });

    later_of(ticked_at, seen_holding_since)
}

/// Whether a step that stopped holding is still the same regression (`isStillRegressed`).
pub fn is_still_regressed(target: &StepCheckTarget) -> bool {
    let Some(previous) = target.previous.as_ref() else {
        return false;
    };
    if previous.state != SecurityCaseStepCheckState::Regressed {
        return false;
    }
    let ticked_at = target
        .task
        .as_ref()
        .filter(|t| t.is_done)
        .and_then(|t| t.done_at);
    let since = previous.state_since;
    !matches!((ticked_at, since), (Some(t), Some(s)) if t > s)
}

/// When a step is checked next (`getNextCheckAt`).
pub fn get_next_check_at(
    state: SecurityCaseStepCheckState,
    state_since: DateTime<Utc>,
    now: DateTime<Utc>,
    interval_in_minutes: i64,
    recheck_in_minutes: Option<i64>,
) -> DateTime<Utc> {
    let held_for_ms = (now - state_since).num_milliseconds();
    let is_settled = matches!(
        state,
        SecurityCaseStepCheckState::Verified | SecurityCaseStepCheckState::NotNeeded
    );
    let mut interval = interval_in_minutes;

    if is_settled && held_for_ms >= 24 * 60 * 60 * 1000 {
        interval = interval.saturating_mul(6);
    } else if is_settled && held_for_ms >= 60 * 60 * 1000 {
        interval = interval.saturating_mul(3);
    }

    if let Some(recheck) = recheck_in_minutes {
        interval = interval.min(recheck);
    }

    interval = interval.clamp(1, STEP_CHECK_MAX_INTERVAL_IN_MINUTES);
    now + Duration::minutes(interval)
}

/// How many consecutive checks could not read their data (`getReadFailures`).
pub fn get_read_failures(previous: Option<&ResponseStepCheck>, now: DateTime<Utc>) -> i64 {
    let Some(previous) = previous else {
        return 0;
    };
    let failures = previous
        .evidence
        .data
        .get("readFailures")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if failures <= 0 {
        return 0;
    }
    if let Some(checked_at) = previous.checked_at {
        if (now - checked_at).num_milliseconds() > READ_FAILURES_LAPSE_MINUTES * 60 * 1000 {
            return 0;
        }
    }
    failures
}

/// Backoff cadence after consecutive read failures (`getReadFailedRecheckInMinutes`).
pub fn get_read_failed_recheck_in_minutes(failures: i64, first_recheck_in_minutes: i64) -> i64 {
    let doublings = (failures - 1).clamp(0, 10) as u32;
    let factor = 1_i64 << doublings;
    first_recheck_in_minutes
        .saturating_mul(factor)
        .clamp(1, STEP_CHECK_MAX_INTERVAL_IN_MINUTES)
}

/// What one step's check settled on, ready to write (`SettledStepCheck`).
#[derive(Debug, Clone)]
pub struct SettledStepCheck {
    /// Settled state.
    pub state: SecurityCaseStepCheckState,
    /// Settled evidence.
    pub evidence: SecurityCaseStepCheckEvidence,
    /// When the step entered `state`.
    pub state_since: DateTime<Utc>,
    /// Next check moment.
    pub next_check_at: DateTime<Utc>,
    /// Whether this check newly transitioned to (or re-detected) `Regressed`.
    pub is_new_regression: bool,
}

/// Settles a raw check result against its previous persisted check (`settleStepCheck`).
pub fn settle_step_check(
    previous: Option<&ResponseStepCheck>,
    raw_result: StepCheckResult,
    now: DateTime<Utc>,
    interval_in_minutes: i64,
) -> SettledStepCheck {
    let raw_recheck = raw_result.recheck_in_minutes;
    let mut result = raw_result;
    let is_read_failed = result.state == SecurityCaseStepCheckState::CannotTell
        && result
            .evidence
            .data
            .get("readFailed")
            .and_then(Value::as_bool)
            == Some(true);
    let is_still_reading = result
        .evidence
        .data
        .get("isStillReading")
        .and_then(Value::as_bool)
        == Some(true);
    let read_failures = if is_read_failed && !is_still_reading {
        get_read_failures(previous, now) + 1
    } else {
        0
    };

    if let Some(prev) = previous {
        if prev.state == SecurityCaseStepCheckState::Regressed && is_read_failed {
            result = StepCheckResult {
                state: prev.state,
                evidence: prev.evidence.clone(),
                recheck_in_minutes: result.recheck_in_minutes,
            };
        }
    }

    if read_failures > 0 || result.evidence.data.contains_key("readFailures") {
        result.evidence.data.remove("readFailures");
        if read_failures > 0 {
            result
                .evidence
                .data
                .insert("readFailures".to_string(), Value::from(read_failures));
        }
    }

    let is_same_state = previous.is_some_and(|p| p.state == result.state);
    let state_since = if is_same_state {
        previous.and_then(|p| p.state_since).unwrap_or(now)
    } else {
        now
    };

    let prev_regressed_at =
        previous.and_then(|p| read_step_check_data_time(Some(&p.evidence.data), "regressedAt"));
    let curr_regressed_at = read_step_check_data_time(Some(&result.evidence.data), "regressedAt");
    let is_new_regression = result.state == SecurityCaseStepCheckState::Regressed
        && (!is_same_state || prev_regressed_at != curr_regressed_at);

    let next_check_at = if read_failures > 0 {
        let minutes = get_read_failed_recheck_in_minutes(
            read_failures,
            raw_recheck.unwrap_or(interval_in_minutes),
        );
        now + Duration::minutes(minutes)
    } else {
        get_next_check_at(
            result.state,
            state_since,
            now,
            interval_in_minutes,
            result.recheck_in_minutes,
        )
    };

    SettledStepCheck {
        state: result.state,
        evidence: result.evidence,
        state_since,
        next_check_at,
        is_new_regression,
    }
}

/// When the case is next read (`getCaseNextStepCheckAt`).
pub fn get_case_next_step_check_at(
    next_check_ats: &[DateTime<Utc>],
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let mut soonest = now + Duration::minutes(SECURITY_CASE_STEP_CHECK_IDLE_MINUTES);
    for &next in next_check_ats {
        if next < soonest {
            soonest = next;
        }
    }
    if soonest <= now {
        now + Duration::minutes(1)
    } else {
        soonest
    }
}

/// What one check found (`StepCheckResult`).
#[derive(Debug, Clone)]
pub struct StepCheckResult {
    /// Result state.
    pub state: SecurityCaseStepCheckState,
    /// Structured evidence.
    pub evidence: SecurityCaseStepCheckEvidence,
    /// Optional shorter recheck cadence while in flux.
    pub recheck_in_minutes: Option<i64>,
}

/// Case snapshot passed to step checks (`StepCheckCase`).
#[derive(Debug, Clone)]
pub struct StepCheckCase {
    /// Project UUID.
    pub project_id: Uuid,
    /// SecurityCase UUID.
    pub security_case_id: Uuid,
    /// Case creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Earliest detection timestamp.
    pub first_detected_at: Option<DateTime<Utc>>,
    /// Latest detection timestamp.
    pub last_detected_at: Option<DateTime<Utc>>,
    /// Case entities.
    pub entities: Vec<SecurityEntity>,
    /// Case matched detections (or `None` if read failed).
    pub matches: Option<SecurityCaseMatchesJson>,
    /// Built Response Plan.
    pub plan: ResponsePlan,
    /// Whether the case already has a linked incident.
    pub has_incident: bool,
}

/// Target step passed to a check (`StepCheckTarget`).
#[derive(Debug, Clone)]
pub struct StepCheckTarget {
    /// Plan step.
    pub step: ResponseStep,
    /// Value the step acts on (address, user, host, etc.).
    pub value: String,
    /// Last persisted step check, if any.
    pub previous: Option<ResponseStepCheck>,
    /// Linked task tick, if any.
    pub task: Option<ResponseTask>,
}

/// Context passed into a [`StepCheck`].
pub struct StepCheckContext<'a> {
    /// Case snapshot.
    pub security_case: &'a StepCheckCase,
    /// Target step.
    pub target: &'a StepCheckTarget,
    /// Current clock time.
    pub now: DateTime<Utc>,
    /// Evidence readers (memoized for the case run).
    pub evidence: &'a dyn StepCheckEvidence,
}

impl std::fmt::Debug for StepCheckContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StepCheckContext")
            .field("security_case", &self.security_case)
            .field("target", &self.target)
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

/// A check of one kind of Response Plan step (`StepCheck`).
#[async_trait]
pub trait StepCheck: Send + Sync {
    /// Step kind prefix (`RESPONSE_STEP_KINDS.*`).
    fn kind(&self) -> &'static str;
    /// Default cadence in minutes while in flux.
    fn interval_in_minutes(&self) -> i64;
    /// Evaluates the step, returning `None` when not applicable to this case.
    async fn check(&self, context: &StepCheckContext<'_>) -> Option<StepCheckResult>;
}
