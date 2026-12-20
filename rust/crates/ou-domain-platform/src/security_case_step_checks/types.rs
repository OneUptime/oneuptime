//! Core types, evidence serialization, wording, cadence/settling state machine, and traits
//! for Response Plan step checks (`StepCheck.ts`, `SecurityCaseStepCheckState.ts`,
//! `SecurityCaseStepCheckEvidence.ts`, `SecurityCaseResponseLink.ts`, `StepCheckWords.ts`,
//! `StepCheckSentences.ts`, `MomentPhrases.ts`, `FixStepState.ts`, `#10340`, `#10347`, `#10603`).

use crate::security_case_context::matches::SecurityCaseMatchesJson;
use crate::security_case_step_checks::helpers::{
    AccountChange, AwsTrustedIdentityProvider, RouteAttackScope,
};
use crate::security_case_step_checks::response_plan::{
    get_response_step_key, ResponsePlan, ResponseStep, ResponseStepCheck, ResponseTask,
    RESPONSE_STEP_KINDS,
};
use crate::security_signals::entities::SecurityEntity;
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration, SecondsFormat, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row};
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

const MAX_TEXT_LENGTH: usize = 1000;
const MAX_KEYS: usize = 24;
const MAX_LINK_TEXT_LENGTH: usize = 2048;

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

fn read_link_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|s| s.trim().chars().take(MAX_LINK_TEXT_LENGTH).collect())
        .unwrap_or_default()
}

fn read_link_time(value: Option<&Value>) -> Option<String> {
    let text = read_link_text(value);
    if text.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(&text).ok()?;
    Some(text)
}

fn is_https_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://") && url.len() > 8 && !url.chars().any(char::is_whitespace)
}

fn is_block_value(value: &str) -> bool {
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

fn is_docs_path(path: &str) -> bool {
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

fn cut_evidence_text(value: Option<&Value>) -> String {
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

// ---------- Evidence data structures ----------

/// Error returned by evidence readers, distinguishing progressing bucket catch-up from hard read errors.
#[derive(Debug, Clone)]
pub enum EvidenceReadError {
    /// Quarter-hour bucket catch-up paused at time budget (`AddressRequestsStillReading`).
    StillReading {
        /// Remaining uncounted buckets.
        uncounted: usize,
        /// Buckets counted and stored in this run.
        kept: usize,
    },
    /// Any other read failure.
    Failed(String),
}

impl EvidenceReadError {
    /// Whether this error represents a progressing catch-up (`isProgressing`).
    pub const fn is_still_reading_progressing(&self) -> bool {
        matches!(self, Self::StillReading { kept, .. } if *kept > 0)
    }
}

impl std::fmt::Display for EvidenceReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StillReading { uncounted, kept } => write!(
                f,
                "{uncounted} quarter hours of the address's requests are still to be counted; {kept} were counted and kept."
            ),
            Self::Failed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for EvidenceReadError {}

/// What OneUptime can see of the app's requests by address (`AddressCoverage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressCoverage {
    /// Sees requests by address.
    Sees,
    /// No traces or logs from the app at all.
    NoTelemetry,
    /// Server spans carry no client address.
    NoClientAddress,
    /// Client addresses are all Cloudflare proxy addresses.
    ProxyAddresses,
    /// Client addresses are all private load balancer addresses.
    LoadBalancerAddresses,
}

impl AddressCoverage {
    /// Wire reason name stored in `evidence.data.reason`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sees => "Sees",
            Self::NoTelemetry => "NoTelemetry",
            Self::NoClientAddress => "NoClientAddress",
            Self::ProxyAddresses => "ProxyAddresses",
            Self::LoadBalancerAddresses => "LoadBalancerAddresses",
        }
    }
}

/// Coverage reading over the last hour (`AddressCoverageReading`).
#[derive(Debug, Clone, Default)]
pub struct AddressCoverageReading {
    /// Coverage classification.
    pub coverage: Option<AddressCoverage>,
    /// Top client addresses observed in server spans.
    pub top_addresses: Vec<String>,
    /// Distinct client address count.
    pub address_count: i64,
}

impl AddressCoverageReading {
    /// Resolved coverage enum (defaults to `Sees`).
    pub fn kind(&self) -> AddressCoverage {
        self.coverage.unwrap_or(AddressCoverage::Sees)
    }
}

/// Requests from one address over a window (`AddressRequestsReading`).
#[derive(Debug, Clone)]
pub struct AddressRequestsReading {
    /// Canonical address.
    pub address: String,
    /// Window start.
    pub window_start: DateTime<Utc>,
    /// Window end.
    pub window_end: DateTime<Utc>,
    /// Threshold moment asked about.
    pub since: Option<DateTime<Utc>>,
    /// Total requests seen.
    pub total: i64,
    /// Earliest request timestamp.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// Latest request timestamp.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Requests strictly after `since`.
    pub after_since: i64,
    /// Earliest request after `since`.
    pub first_after_since: Option<DateTime<Utc>>,
    /// 4xx rejected requests.
    pub rejected: i64,
    /// Requests past the app's checks (2xx/3xx/5xx/error span).
    pub through: i64,
    /// Requests with unreadable HTTP status.
    pub unknown: i64,
    /// Through requests strictly after `since`.
    pub through_after_since: i64,
    /// Earliest through request after `since`.
    pub first_through_after_since: Option<DateTime<Utc>>,
    /// Requests in the last 30 minutes (`recentSince`).
    pub recent: i64,
    /// Up to 20 trace IDs of requests that got through.
    pub through_trace_ids: Vec<String>,
}

/// Evidence of a block on an address at a destination (`AddressBlockEvidence`).
#[derive(Debug, Clone)]
pub struct AddressBlockEvidence {
    /// Destination display name.
    pub destination: String,
    /// When the block was applied/sampled there.
    pub applied_at: DateTime<Utc>,
    /// Evidence sentence.
    pub sentence: SecurityCaseStepCheckSentence,
    /// Optional evidence link.
    pub link: Option<ResponseLink>,
    /// Additional destination facts (e.g., Cloudflare stopped counts).
    pub facts: Vec<SecurityCaseStepCheckSentence>,
    /// True when recorded on the blocklist but held nowhere yet.
    pub is_not_enforced: bool,
    /// True when at least one enforcement is still Pending or Applied.
    pub is_applying: bool,
}

/// One destination holding an indicator block (`IndicatorBlockDestination`).
#[derive(Debug, Clone)]
pub struct IndicatorBlockDestination {
    /// Destination name.
    pub destination: String,
    /// Destination provider wire value.
    pub provider: String,
    /// Applied timestamp.
    pub applied_at: Option<DateTime<Utc>>,
}

/// One destination not holding an indicator block.
#[derive(Debug, Clone)]
pub struct IndicatorBlockNotHolding {
    /// Destination name.
    pub destination: String,
    /// Destination provider wire value.
    pub provider: String,
    /// Error/refusal reason.
    pub reason: Option<String>,
}

/// An active block on an indicator (`IndicatorBlock`).
#[derive(Debug, Clone)]
pub struct IndicatorBlock {
    /// SecurityBlock UUID.
    pub id: String,
    /// `"Edge"` or `"Everywhere"`.
    pub reach: String,
    /// `"Block"`, `"Challenge"`, `"Block and Quarantine"`.
    pub action: String,
    /// Created timestamp.
    pub created_at: DateTime<Utc>,
    /// Optional expiry timestamp.
    pub expires_at: Option<DateTime<Utc>>,
    /// Destinations currently holding it.
    pub holding: Vec<IndicatorBlockDestination>,
    /// Destinations not holding it.
    pub not_holding: Vec<IndicatorBlockNotHolding>,
}

/// Reading of a value's indicator blocks (`IndicatorBlockReading`).
#[derive(Debug, Clone, Default)]
pub struct IndicatorBlockReading {
    /// Active blocks in force, newest first.
    pub blocks: Vec<IndicatorBlock>,
    /// Latest end timestamp among lifted/expired blocks.
    pub last_ended_at: Option<DateTime<Utc>>,
}

/// Containment state read back from an external product (`ProductContainment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductContainment {
    /// Contained / suspended / isolated.
    Contained,
    /// Pending containment.
    Pending,
    /// Active / not contained.
    NotContained,
    /// Target not found in product.
    NotFound,
}

/// Mechanism of containment (`ProductContainmentHow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProductContainmentHow {
    /// Account suspended.
    Suspended,
    /// Account disabled (requires session sign-out after case open).
    Disabled,
    /// Host network-contained (CrowdStrike).
    NetworkContained,
    /// Device isolated (Defender).
    Isolated,
    /// Workload quarantined (NeuVector).
    Quarantined,
}

/// Read-back containment result for one product (`ProductContainmentReading`).
#[derive(Debug, Clone)]
pub struct ProductContainmentReading {
    /// Display name of the product.
    pub provider: String,
    /// Containment status.
    pub containment: ProductContainment,
    /// How it is contained.
    pub how: Option<ProductContainmentHow>,
    /// Since when.
    pub since: Option<DateTime<Utc>>,
    /// Sessions invalidated timestamp (Entra ID).
    pub sessions_ended_at: Option<DateTime<Utc>>,
    /// HTTPS URL in the product console.
    pub url: Option<String>,
}

/// One product's containment answer or error (`ContainmentProductAnswer`).
#[derive(Debug, Clone)]
pub struct ContainmentProductAnswer {
    /// Product display name.
    pub provider: String,
    /// Successful reading.
    pub reading: Option<ProductContainmentReading>,
    /// Error text when the read failed.
    pub error: Option<String>,
}

/// All connected products' answers for a user or host (`ContainmentStateReading`).
#[derive(Debug, Clone, Default)]
pub struct ContainmentStateReading {
    /// Per-connection answers.
    pub answers: Vec<ContainmentProductAnswer>,
}

/// Account credential / MFA read-back facts (`AccountFixFacts`).
#[derive(Debug, Clone)]
pub struct AccountFixFacts {
    /// Product display name.
    pub provider: String,
    /// Whether this product reports password change times (`false` for Google Workspace).
    pub can_tell_password: bool,
    /// Last password change timestamp.
    pub password_changed_at: Option<DateTime<Utc>>,
    /// Last session revocation timestamp.
    pub sessions_ended_at: Option<DateTime<Utc>>,
    /// Whether MFA is configured.
    pub has_mfa: Option<bool>,
    /// HTTPS URL in the product console.
    pub url: Option<String>,
}

/// One product's account fix answer or error (`AccountProductAnswer`).
#[derive(Debug, Clone)]
pub struct AccountProductAnswer {
    /// Product display name.
    pub provider: String,
    /// Account facts (`None` if user not found or read failed).
    pub facts: Option<AccountFixFacts>,
    /// Error text when the read failed.
    pub error: Option<String>,
}

/// All connected products' answers for account credentials or MFA (`AccountFixReading`).
#[derive(Debug, Clone, Default)]
pub struct AccountFixReading {
    /// Per-connection answers.
    pub answers: Vec<AccountProductAnswer>,
}

/// One monitor summary (`MonitorsDownReading`).
#[derive(Debug, Clone)]
pub struct MonitorSummary {
    /// Monitor UUID.
    pub id: String,
    /// Monitor name.
    pub name: String,
}

/// One monitor outage entry.
#[derive(Debug, Clone)]
pub struct MonitorOutage {
    /// Monitor UUID.
    pub id: String,
    /// Monitor name.
    pub name: String,
    /// Outage start timestamp.
    pub since: Option<DateTime<Utc>>,
}

/// Monitors associated with the case's services and any that went down (`MonitorsDownReading`).
#[derive(Debug, Clone, Default)]
pub struct MonitorsDownReading {
    /// Monitors attached to the case's services.
    pub monitors: Vec<MonitorSummary>,
    /// Monitors that were non-operational while the case was open.
    pub down: Vec<MonitorOutage>,
}

/// What the project knows of an address (`AddressFactsReading`).
#[derive(Debug, Clone, Default)]
pub struct AddressFactsReading {
    /// Name of one of the project's records holding the address, or `""`.
    pub record_name: String,
    /// Distinct active threat intel feeds listing the address.
    pub threat_intel_feeds: i64,
    /// Distinct signed-in users from the address in the last 30 days.
    pub signed_in_users: i64,
    /// One sample signed-in user.
    pub signed_in_user: String,
}

/// Counts of route attack requests on one side of a change (`RouteAttackCounts`).
#[derive(Debug, Clone, Default)]
pub struct RouteAttackCounts {
    /// Total requests.
    pub requests: i64,
    /// Rejected (4xx).
    pub rejected: i64,
    /// Reached app (2xx/3xx).
    pub reached_app: i64,
    /// Errored (5xx).
    pub errored: i64,
    /// Reached database.
    pub reached_database: i64,
    /// Unfollowed / unknown outcome.
    pub unknown: i64,
    /// Earliest request.
    pub first_at: Option<DateTime<Utc>>,
    /// Latest request.
    pub last_at: Option<DateTime<Utc>>,
}

/// Route attacks read before and after a change (`RouteAttacksReading`).
#[derive(Debug, Clone)]
pub struct RouteAttacksReading {
    /// Scope evaluated.
    pub scope: RouteAttackScope,
    /// Window start.
    pub window_start: DateTime<Utc>,
    /// Window end.
    pub window_end: DateTime<Utc>,
    /// Change deploy moment.
    pub split_at: Option<DateTime<Utc>>,
    /// End of rollout grace.
    pub settled_at: Option<DateTime<Utc>>,
    /// Counts strictly before `split_at`.
    pub before: RouteAttackCounts,
    /// Counts at or after `settled_at`.
    pub after: RouteAttackCounts,
    /// Counts over whole window.
    pub all: RouteAttackCounts,
    /// Latest request reaching app or worse.
    pub last_through_at: Option<DateTime<Utc>>,
    /// Latest request erroring or reaching database.
    pub last_harm_at: Option<DateTime<Utc>>,
    /// First through request after rollout.
    pub first_through_after_at: Option<DateTime<Utc>>,
    /// First harmful request after rollout.
    pub first_harm_after_at: Option<DateTime<Utc>>,
    /// Up to 20 trace IDs of through requests after rollout.
    pub through_after_trace_ids: Vec<String>,
    /// Attacks stopped at the edge since `split_at`.
    pub edge_stopped_after: i64,
}

/// One pull request fixing a case (`FixPullRequest`).
#[derive(Debug, Clone)]
pub struct FixPullRequest {
    /// Row UUID.
    pub id: String,
    /// True for a human-linked `SecurityCasePullRequest`, false for `AIAgentTaskPullRequest`.
    pub is_linked: bool,
    /// Pull request number.
    pub number: Option<i64>,
    /// HTTPS pull request URL, or `""`.
    pub url: String,
    /// Code host display name (`"GitHub"`, `"GitLab"`, etc.).
    pub host: String,
    /// Pull request state (`"Open"`, `"Merged"`, `"Closed"`).
    pub state: String,
    /// Merged timestamp.
    pub merged_at: Option<DateTime<Utc>>,
    /// Deployed timestamp (only when merged).
    pub deployed_at: Option<DateTime<Utc>>,
    /// Deployed version label.
    pub deployed_version: String,
    /// Deployed commit SHA.
    pub deployed_commit_sha: String,
}

/// One deploy of a service behind the route (`ServiceDeploy`).
#[derive(Debug, Clone)]
pub struct ServiceDeploy {
    /// ChangeEvent UUID.
    pub id: String,
    /// Deploy timestamp.
    pub time: DateTime<Utc>,
    /// Service UUID.
    pub service_id: String,
    /// Display label (version, revision, ReplicaSet, or short SHA).
    pub label: String,
}

/// Pull requests and deploys for a route fix check (`FixChangesReading`).
#[derive(Debug, Clone, Default)]
pub struct FixChangesReading {
    /// AI and human-linked pull requests.
    pub pull_requests: Vec<FixPullRequest>,
    /// Service deploys since `since`, oldest first.
    pub deploys: Vec<ServiceDeploy>,
    /// Whether OneUptime has deploy data for the service (since or in 90-day lookback).
    pub has_deploy_data: bool,
    /// Service display names by UUID.
    pub service_names: BTreeMap<String, String>,
}

/// Read-back state of one attack account change (`AccountChangeState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountChangeState {
    /// Change is gone / undone.
    Undone,
    /// Change is still present.
    StillThere,
    /// Could not be determined.
    Unknown,
}

/// Reason an account change read-back returned `Unknown` (`AccountChangeUnknownReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountChangeUnknownReason {
    /// API cannot read back this change kind.
    NotReadBack,
    /// Account still holds something of the kind, cannot distinguish which.
    CannotTellWhich,
    /// Event did not name the object.
    NotNamed,
    /// Connection lacks permission / scope / setting.
    NotGranted,
}

/// Comparison of an IAM inline policy document against attack writes (`AccountChangePolicyDocument`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountChangePolicyDocument {
    /// Matches the latest document written by the attack.
    Attack,
    /// Matches an earlier document written in the case's events.
    Earlier,
    /// Matches none of the case's whole documents.
    Changed,
    /// Could not compare (truncated or malformed policy).
    NotComparable,
}

/// Read-back facts for one account change (`AccountChangeFacts`).
#[derive(Debug, Clone)]
pub struct AccountChangeFacts {
    /// Product display name.
    pub provider: String,
    /// Undone, StillThere, or Unknown.
    pub state: AccountChangeState,
    /// Reason when `Unknown`.
    pub reason: Option<AccountChangeUnknownReason>,
    /// Inline policy comparison result (`#11377`).
    pub policy_document: Option<AccountChangePolicyDocument>,
    /// True when the user or role no longer exists.
    pub is_account_gone: bool,
    /// Sample held items when `CannotTellWhich`.
    pub holding: Vec<String>,
    /// Outside AWS accounts trusted by an IAM role (`#11038`).
    pub trusted: Vec<String>,
    /// Identity providers trusted by an IAM role (`#11378`).
    pub providers: Vec<AwsTrustedIdentityProvider>,
    /// HTTPS console URL.
    pub url: Option<String>,
}

/// AWS connection that reaches the account of an AWS change (`AccountChangeReader`).
#[derive(Debug, Clone)]
pub struct AccountChangeReader {
    /// CloudConnection UUID.
    pub connection_id: String,
    /// Whether `SecurityCaseChecks` is enabled on the connection.
    pub is_checking: bool,
}

/// Answer for one account change across connections (`AccountChangeAnswer`).
#[derive(Debug, Clone)]
pub struct AccountChangeAnswer {
    /// The change checked.
    pub change: AccountChange,
    /// Merged product facts, if any connection answered.
    pub facts: Option<AccountChangeFacts>,
    /// Error text if a connection read failed.
    pub error: Option<String>,
    /// Whether a connection exists for this product/account.
    pub has_connection: bool,
    /// AWS cloud connection reaching the account.
    pub reader: Option<AccountChangeReader>,
    /// SecurityEventConnection UUID that answered (e.g., Google Workspace).
    pub connection_id: Option<String>,
}

/// All answers for a case's account changes (`AccountChangesReading`).
#[derive(Debug, Clone, Default)]
pub struct AccountChangesReading {
    /// One answer per input change, in order.
    pub answers: Vec<AccountChangeAnswer>,
}

/// Evidence reader interface for one case run (`StepCheckEvidence`).
#[async_trait]
pub trait StepCheckEvidence: Send + Sync {
    /// App's requests from `address` over `[start, end]`, plus counts after `since`.
    async fn read_address_requests(
        &self,
        address: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        since: Option<DateTime<Utc>>,
    ) -> Result<AddressRequestsReading, EvidenceReadError>;

    /// Total requests from `address` reaching the app over `[start, end]`.
    async fn count_address_requests(
        &self,
        address: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<i64, EvidenceReadError>;

    /// What OneUptime can see of the app's requests by address.
    async fn read_address_coverage(&self) -> Result<AddressCoverageReading, EvidenceReadError>;

    /// Blocks of `address` applied/sampled at destinations (and un-enforced blocklist entries).
    async fn read_address_blocks(
        &self,
        address: &str,
    ) -> Result<Vec<AddressBlockEvidence>, EvidenceReadError>;

    /// Blocks on an indicator (domain, file hash, C2 IP) on the blocklist.
    async fn read_indicator_blocks(
        &self,
        value: &str,
    ) -> Result<IndicatorBlockReading, EvidenceReadError>;

    /// User containment state across connected identity providers.
    async fn read_user_state(
        &self,
        user: &str,
    ) -> Result<ContainmentStateReading, EvidenceReadError>;

    /// Host containment state across connected EDR products.
    async fn read_host_state(
        &self,
        host: &str,
    ) -> Result<ContainmentStateReading, EvidenceReadError>;

    /// Monitors of the services the case's requests went to.
    async fn read_monitors_down(&self) -> Result<MonitorsDownReading, EvidenceReadError>;

    /// Project records, threat intel, and signed-in users for an address.
    async fn read_address_facts(
        &self,
        address: &str,
    ) -> Result<AddressFactsReading, EvidenceReadError>;

    /// Attack requests to a route before and after a change.
    async fn read_route_attacks(
        &self,
        scope: &RouteAttackScope,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        split_at: Option<DateTime<Utc>>,
        settled_at: Option<DateTime<Utc>>,
    ) -> Result<RouteAttacksReading, EvidenceReadError>;

    /// Pull requests and service deploys since `since`.
    async fn read_fix_changes(
        &self,
        service_ids: &[String],
        since: DateTime<Utc>,
    ) -> Result<FixChangesReading, EvidenceReadError>;

    /// Account password change and session sign-out state since `since`.
    async fn read_account_credentials(
        &self,
        user: &str,
        since: DateTime<Utc>,
    ) -> Result<AccountFixReading, EvidenceReadError>;

    /// Account MFA state across connected identity providers.
    async fn read_account_mfa(&self, user: &str) -> Result<AccountFixReading, EvidenceReadError>;

    /// Kept event snapshots on `SecurityCaseEvidence`.
    async fn read_kept_events(&self) -> Result<Vec<Value>, EvidenceReadError>;

    /// Read-back of attack account changes across connected products / AWS IAM.
    async fn read_account_changes(
        &self,
        changes: &[AccountChange],
    ) -> Result<AccountChangesReading, EvidenceReadError>;
}

// ---------- FixStepState (`FixStepState.ts`) ----------

/// Persisted route-fix step state (`RouteFixState`).
#[derive(Debug, Clone, Default)]
pub struct RouteFixState {
    /// State, or `None` while never checked.
    pub state: Option<SecurityCaseStepCheckState>,
    /// True iff `state == Some(Verified)`.
    pub is_verified: bool,
    /// Route named by the check.
    pub route: String,
    /// Change label named by the check.
    pub change: String,
    /// When the change shipped.
    pub shipped_at: Option<DateTime<Utc>>,
    /// Since when it has been in `state`.
    pub state_since: Option<DateTime<Utc>>,
    /// Last checked timestamp.
    pub checked_at: Option<DateTime<Utc>>,
    /// Parsed evidence.
    pub evidence: Option<SecurityCaseStepCheckEvidence>,
}

/// Step key for the public-app route fix (`ROUTE_FIX_STEP_KEY`).
pub fn route_fix_step_key() -> String {
    get_response_step_key(RESPONSE_STEP_KINDS.fix_public_app, None)
}

/// Reads a case's latest route-fix step check from Postgres (`FixStepState.readRouteFix`).
pub async fn read_route_fix_state_from_pg(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<RouteFixState, String> {
    let key = route_fix_step_key();
    let row = sqlx::query(
        r#"SELECT "state", "evidence", "stateSince", "checkedAt"
           FROM "SecurityCaseStepCheck"
           WHERE "projectId" = $1
             AND "securityCaseId" = $2
             AND "stepKey" = $3
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(security_case_id)
    .bind(&key)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to read route fix step check: {e}"))?;

    let Some(row) = row else {
        return Ok(RouteFixState::default());
    };
    let state_raw: Option<String> = row.try_get("state").ok().flatten();
    let Some(state) = state_raw
        .as_deref()
        .and_then(SecurityCaseStepCheckState::parse)
    else {
        return Ok(RouteFixState::default());
    };
    let evidence_raw: Option<Value> = row.try_get("evidence").ok().flatten();
    let evidence = read_step_check_evidence(evidence_raw.as_ref());
    let route = evidence
        .as_ref()
        .and_then(|e| e.data.get("route"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let change = evidence
        .as_ref()
        .and_then(|e| e.data.get("change"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let shipped_at = evidence
        .as_ref()
        .and_then(|e| read_step_check_data_time(Some(&e.data), "shippedAt"));
    let state_since: Option<DateTime<Utc>> = row.try_get("stateSince").ok().flatten();
    let checked_at: Option<DateTime<Utc>> = row.try_get("checkedAt").ok().flatten();

    Ok(RouteFixState {
        state: Some(state),
        is_verified: state == SecurityCaseStepCheckState::Verified,
        route,
        change,
        shipped_at,
        state_since,
        checked_at,
        evidence,
    })
}

// ---------- MomentPhrases + StepCheckSentences (English UTC timeline wording) ----------

/// A moment written in a timezone (`WrittenMoment`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenMoment {
    /// Day with year (e.g., `"Nov 27, 2026"`), or `None` for today-only formatting.
    pub date: Option<String>,
    /// Clock time with zone (e.g., `"14:25 UTC"`).
    pub time: String,
    /// Full form used by pre-#10622 sentences (e.g., `"Nov 27, 2026, 14:25 UTC"`).
    pub whole: String,
}

const MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Writes a UTC moment exactly as Node's `writeTimelineMoment` (`writeMomentInTimezone` in UTC).
pub fn write_timeline_moment(time: DateTime<Utc>) -> WrittenMoment {
    let month_idx = time.month().saturating_sub(1).min(11) as usize;
    let month = MONTHS_SHORT[month_idx];
    let day = time.day();
    let year = time.year();
    let date = format!("{month} {day}, {year}");
    let clock = format!("{:02}:{:02} UTC", time.hour(), time.minute());
    let whole = format!("{date}, {clock}");
    WrittenMoment {
        date: Some(date),
        time: clock,
        whole,
    }
}

/// Sentences written before `#10622` that carry their own preposition before their moment.
const SENTENCES_BEFORE_MOMENT_PHRASES: &[&str] = &[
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

/// Formats an integer or finite float with English US grouping commas (`Intl.NumberFormat("en")`).
pub fn format_english_number(n: f64) -> String {
    if !n.is_finite() {
        return "0".to_string();
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        let int_val = n as i64;
        let negative = int_val < 0;
        let digits = int_val.unsigned_abs().to_string();
        let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
        if negative {
            out.push('-');
        }
        let len = digits.len();
        for (idx, ch) in digits.chars().enumerate() {
            if idx > 0 && (len - idx).is_multiple_of(3) {
                out.push(',');
            }
            out.push(ch);
        }
        out
    } else {
        format!("{n}")
    }
}

/// Replaces `{{key}}` placeholders in `template` using `values` (matching `Translator.translateTemplate`).
pub fn render_english_template(template: &str, values: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        if let Some(close) = after_open.find("}}") {
            let key = after_open[..close].trim();
            if let Some(val) = values.get(key) {
                out.push_str(val);
            } else {
                out.push_str("{{");
                out.push_str(&after_open[..close]);
                out.push_str("}}");
            }
            rest = &after_open[close + 2..];
        } else {
            out.push_str(&rest[open..]);
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Words a [`SecurityCaseStepCheckSentence`] in English UTC (`wordStepCheckSentence`).
pub fn word_step_check_sentence_english_utc(sentence: &SecurityCaseStepCheckSentence) -> String {
    let mut values = sentence.values.clone();
    let is_before_phrases = SENTENCES_BEFORE_MOMENT_PHRASES.contains(&sentence.template.key());

    if let Some(numbers) = &sentence.numbers {
        for (k, &n) in numbers {
            values.insert(k.clone(), format_english_number(n));
        }
    }

    if let Some(times) = &sentence.times {
        for (k, raw) in times {
            let Ok(parsed) = DateTime::parse_from_rfc3339(raw) else {
                continue;
            };
            let written = write_timeline_moment(parsed.with_timezone(&Utc));
            let rendered = if is_before_phrases {
                written.whole
            } else {
                let role_prefix = match k.as_str() {
                    "since" => ("since", "since"),
                    "until" => ("until", "until"),
                    _ => ("at", "on"),
                };
                match written.date {
                    Some(day) => format!("{} {day} at {}", role_prefix.1, written.time),
                    None => format!("{} {}", role_prefix.0, written.time),
                }
            };
            values.insert(k.clone(), rendered);
        }
    }

    match &sentence.template {
        SentenceTemplate::Single(t) => render_english_template(t, &values),
        SentenceTemplate::Plural { one, other } => {
            let count = sentence.count.unwrap_or(0);
            values
                .entry("count".to_string())
                .or_insert_with(|| format_english_number(count as f64));
            let chosen = if count == 1 { one } else { other };
            render_english_template(chosen, &values)
        }
    }
}

/// All English template keys of step-check evidence (`StepCheckWords.ts`).
pub mod words {
    use super::PluralTemplate;

    // ---------- Block an address (contain:block-ip) ----------
    pub const CHECK_BLOCK_QUIET: PluralTemplate = PluralTemplate {
        one: "No request from {{address}} has reached your app {{since}}. It sent {{count}} in the hour before.",
        other: "No request from {{address}} has reached your app {{since}}. It sent {{count}} in the hour before.",
    };
    pub const CHECK_BLOCK_STILL_REACHING: PluralTemplate = PluralTemplate {
        one: "{{address}} still reaches your app: {{count}} request in the last 30 minutes, the latest {{latest}}.",
        other: "{{address}} still reaches your app: {{count}} requests in the last 30 minutes, the latest {{latest}}.",
    };
    pub const CHECK_BLOCK_REGRESSED: &str =
        "{{address}} got through again {{time}}: the block is not holding.";
    pub const CHECK_BLOCK_SINCE_AGAIN: PluralTemplate = PluralTemplate {
        one: "{{count}} request from {{address}} has reached your app {{since}}.",
        other: "{{count}} requests from {{address}} have reached your app {{since}}.",
    };
    pub const CHECK_BLOCK_QUIET_SINCE: &str =
        "No request from {{address}} has reached your app {{since}}.";
    pub const CHECK_BLOCK_NOT_PROOF: &str =
        "An address that goes quiet may have been blocked, or may simply have stopped: OneUptime cannot tell which.";
    pub const CHECK_BLOCK_AWS_WAF_SAMPLED: &str =
        "AWS WAF blocked requests from {{address}} at {{webAcl}} (sampled).";
    pub const CHECK_CHALLENGE_AWS_WAF_SAMPLED: &str =
        "AWS WAF challenged requests from {{address}} at {{webAcl}} (sampled).";
    pub const CHECK_BLOCK_ENFORCED_AT: &str =
        "{{address}} is blocked at {{destination}} {{since}}, last confirmed {{confirmed}}.";
    pub const CHECK_BLOCK_CHALLENGED_AT: &str =
        "{{address}} is challenged at {{destination}} {{since}}, last confirmed {{confirmed}}.";
    pub const CHECK_BLOCK_RANGE_ENFORCED_AT: &str =
        "{{range}}, which holds {{address}}, is blocked at {{destination}} {{since}}, last confirmed {{confirmed}}.";
    pub const CHECK_BLOCK_RANGE_CHALLENGED_AT: &str =
        "{{range}}, which holds {{address}}, is challenged at {{destination}} {{since}}, last confirmed {{confirmed}}.";
    pub const CHECK_BLOCK_CLOUDFLARE_STOPPED: PluralTemplate = PluralTemplate {
        one: "Cloudflare has stopped {{count}} request from {{address}} since the block {{time}}.",
        other:
            "Cloudflare has stopped {{count}} requests from {{address}} since the block {{time}}.",
    };
    pub const CHECK_BLOCK_CLOUDFLARE_STOPPED_ABOUT: PluralTemplate = PluralTemplate {
        one: "Cloudflare has stopped about {{count}} request from {{address}} since the block {{time}}.",
        other: "Cloudflare has stopped about {{count}} requests from {{address}} since the block {{time}}.",
    };
    pub const CHECK_BLOCK_CLOUDFLARE_CHALLENGED: PluralTemplate = PluralTemplate {
        one: "Cloudflare has challenged {{count}} request from {{address}} since the challenge {{time}}.",
        other: "Cloudflare has challenged {{count}} requests from {{address}} since the challenge {{time}}.",
    };
    pub const CHECK_BLOCK_CLOUDFLARE_CHALLENGED_ABOUT: PluralTemplate = PluralTemplate {
        one: "Cloudflare has challenged about {{count}} request from {{address}} since the challenge {{time}}.",
        other: "Cloudflare has challenged about {{count}} requests from {{address}} since the challenge {{time}}.",
    };
    pub const CHECK_BLOCK_NOT_ENFORCED: &str =
        "{{value}} is on your Blocklist, but no destination enforces it yet, so it is not blocked anywhere.";

    // ---------- Check nothing else got through (confirm:requests) ----------
    pub const CHECK_REQUESTS_ALL_TURNED_AWAY: PluralTemplate = PluralTemplate {
        one: "The request from {{address}} was turned away by your app.",
        other: "All {{count}} requests from {{address}} were turned away by your app.",
    };
    pub const CHECK_REQUESTS_GOT_THROUGH: PluralTemplate = PluralTemplate {
        one: "{{through}} of {{count}} request from {{address}} got past your app's checks.",
        other: "{{through}} of {{count}} requests from {{address}} got past your app's checks.",
    };
    pub const CHECK_REQUESTS_SOME_UNREAD: PluralTemplate = PluralTemplate {
        one: "{{rejected}} of the {{count}} request from {{address}} was turned away. OneUptime could not read your app's answer to the rest.",
        other: "{{rejected}} of the {{count}} requests from {{address}} were turned away. OneUptime could not read your app's answer to the rest.",
    };
    pub const CHECK_REQUESTS_SINCE: &str =
        "Counted {{since}}, when the case's first detection began.";

    // ---------- Rule out a false positive (confirm:false-positive) ----------
    pub const CHECK_FALSE_POSITIVE_JUDGEMENT: &str = "Only you can rule this out.";
    pub const CHECK_FACT_OWN_ADDRESS: &str = "It is one of your addresses: {{name}} has it.";
    pub const CHECK_FACT_NOT_OWN_ADDRESS: &str =
        "None of your records in OneUptime has this address.";
    pub const CHECK_FACT_THREAT_INTEL: PluralTemplate = PluralTemplate {
        one: "Listed by {{count}} threat intel feed.",
        other: "Listed by {{count}} threat intel feeds.",
    };
    pub const CHECK_FACT_NO_THREAT_INTEL: &str = "No threat intel feed lists it.";
    pub const CHECK_FACT_SIGNED_IN_USERS: PluralTemplate = PluralTemplate {
        one: "{{count}} signed-in user has used it: {{user}}.",
        other: "{{count}} signed-in users have used it, {{user}} among them.",
    };
    pub const CHECK_FACT_NO_SIGNED_IN_USERS: &str =
        "No signed-in user has used it in the last 30 days.";

    // ---------- Suspend a user, contain a host ----------
    pub const CHECK_USER_SUSPENDED_SINCE: &str =
        "{{user}} is suspended in {{provider}} ({{since}}).";
    pub const CHECK_USER_SUSPENDED: &str = "{{user}} is suspended in {{provider}}.";
    pub const CHECK_USER_DISABLED_SIGNED_OUT: &str =
        "{{user}} is disabled in {{provider}}, and their sessions were ended {{time}}.";
    pub const CHECK_USER_DISABLED_NOT_SIGNED_OUT: &str =
        "{{user}} is disabled in {{provider}}, but their sessions were not ended after the case opened.";
    pub const CHECK_USER_ACTIVE: &str = "{{user}} is active in {{provider}}.";
    pub const CHECK_USER_ACTIVE_AGAIN: &str =
        "{{user}} is active again in {{provider}}: the suspension is not holding.";
    pub const CHECK_USER_NOT_FOUND: &str =
        "OneUptime found {{user}} in none of the products it is connected to.";
    pub const CHECK_FACT_NO_ACCOUNT: &str = "{{provider}} has no account {{value}}.";
    pub const CHECK_USER_NO_CONNECTION: &str =
        "OneUptime has no connection to Okta, Microsoft Entra ID or Google Workspace to read {{user}} in.";
    pub const CHECK_HOST_CONTAINED: &str = "{{host}} is network-contained in {{provider}}.";
    pub const CHECK_HOST_ISOLATED: &str = "{{host}} is isolated in {{provider}}.";
    pub const CHECK_HOST_PENDING: &str = "{{host}} is waiting to be contained in {{provider}}.";
    pub const CHECK_HOST_NOT_CONTAINED: &str = "{{host}} is not contained in {{provider}}.";
    pub const CHECK_HOST_RELEASED_AGAIN: &str =
        "{{host}} is no longer contained in {{provider}}: the containment is not holding.";
    pub const CHECK_HOST_NOT_FOUND: &str =
        "OneUptime found {{host}} in none of the products it is connected to.";
    pub const CHECK_FACT_NO_DEVICE: &str = "{{provider}} has no device {{value}}.";
    pub const CHECK_HOST_NO_CONNECTION: &str =
        "OneUptime has no connection to CrowdStrike Falcon or Microsoft Defender to read {{host}} in.";
    pub const CHECK_PRODUCT_READ_FAILED: &str =
        "OneUptime could not read {{value}} in {{provider}} just now. It tries again in a few minutes.";
    pub const CHECK_PRODUCT_SAID: &str = "{{provider}} said: {{error}}";
    pub const CHECK_COULD_NOT_CHECK: &str =
        "OneUptime could not check this step just now. It tries again in a few minutes.";

    // ---------- Block on every machine ----------
    pub const CHECK_BLOCKED_EVERYWHERE: &str =
        "{{value}} is blocked on every machine with {{destination}} {{since}}, {{until}}.";
    pub const CHECK_BLOCKED_EVERYWHERE_UNTIL_LIFTED: &str =
        "{{value}} is blocked on every machine with {{destination}} {{since}}, until someone lifts it.";
    pub const CHECK_BLOCK_NOT_HELD: &str =
        "{{value}} is on the blocklist, but nothing blocks it on your machines yet.";
    pub const CHECK_BLOCK_NOT_HELD_AT: &str = "Not blocked by {{destination}}: {{reason}}";
    pub const CHECK_BLOCK_NONE: &str = "{{value}} is not blocked on your machines.";
    pub const CHECK_BLOCK_ENDED: &str =
        "The block on {{value}} ended {{time}}, so your machines no longer block it.";

    // ---------- Declare an incident ----------
    pub const CHECK_INCIDENT_NOT_NEEDED: &str =
        "Not needed so far: no request got past your app's checks, and its monitors stayed up.";
    pub const CHECK_INCIDENT_NOT_NEEDED_NO_MONITORS: &str =
        "Not needed so far: no request got past your app's checks.";
    pub const CHECK_INCIDENT_REQUESTS_THROUGH: PluralTemplate = PluralTemplate {
        one: "{{count}} request got past your app's checks while the case was open.",
        other: "{{count}} requests got past your app's checks while the case was open.",
    };
    pub const CHECK_INCIDENT_MONITOR_DOWN: &str = "{{monitor}} went down while the case was open.";
    pub const CHECK_INCIDENT_NOT_FOLLOWED: &str =
        "None of this case's requests could be followed into a trace, so OneUptime cannot tell whether any got past your app's checks.";

    // ---------- Why OneUptime cannot see an address's requests ----------
    pub const CHECK_CANNOT_NO_TELEMETRY: &str =
        "OneUptime receives no traces or logs from your app, so it cannot see the requests from {{address}}.";
    pub const CHECK_CANNOT_NO_CLIENT_ADDRESS: &str =
        "Your app's traces do not say which address each request came from: set the client address on its server spans.";
    pub const CHECK_CANNOT_PROXY_ADDRESSES: &str =
        "Your app's traces carry Cloudflare's addresses, not your visitors': set the client address from CF-Connecting-IP.";
    pub const CHECK_CANNOT_LOAD_BALANCER_ADDRESSES: &str =
        "Your app's traces carry your load balancer's addresses, not your visitors': set the client address from X-Forwarded-For.";
    pub const CHECK_CANNOT_ADDRESS_IS_PROXY: &str =
        "{{address}} is one of Cloudflare's addresses: it is how your visitors reach your app, not who sent the requests.";
    pub const CHECK_CANNOT_NO_TRAFFIC: &str =
        "OneUptime has seen no request from {{address}} reach your app, so it cannot tell whether a block holds.";
    pub const CHECK_CANNOT_NO_TRAFFIC_REQUESTS: &str =
        "OneUptime has seen no request from {{address}} reach your app, so it cannot tell how far its requests got.";
    pub const CHECK_CANNOT_READ_FAILED: &str =
        "OneUptime could not read your app's requests just now. It tries again in a few minutes.";
    pub const CHECK_FACT_SEEN_ADDRESSES: PluralTemplate = PluralTemplate {
        one: "In the last hour your app's traces carried {{count}} address as the client's, {{address}}.",
        other: "In the last hour your app's traces carried {{count}} addresses as the client's, {{address}} the most.",
    };

    // ---------- Fix the route (fix:public-app) ----------
    pub const CHECK_FIX_ROUTE_TURNED_AWAY: PluralTemplate = PluralTemplate {
        one: "Since {{change}} shipped {{time}}, the {{count}} attack request to {{route}} was turned away.",
        other: "Since {{change}} shipped {{time}}, all {{count}} attack requests to {{route}} were turned away.",
    };
    pub const CHECK_FIX_ROUTE_KEPT_OUT: PluralTemplate = PluralTemplate {
        one: "Since {{change}} shipped {{time}}, the {{count}} attack request to {{route}} did not reach the database.",
        other: "Since {{change}} shipped {{time}}, none of the {{count}} attack requests to {{route}} reached the database.",
    };
    pub const CHECK_FIX_ROUTE_NO_ATTEMPTS: &str =
        "No attempts on {{route}} since {{change}} shipped {{time}}.";
    pub const CHECK_FIX_ROUTE_STILL_THROUGH: PluralTemplate = PluralTemplate {
        one: "{{through}} of the {{count}} attack request to {{route}} since {{change}} shipped {{time}} got past your app's checks.",
        other: "{{through}} of the {{count}} attack requests to {{route}} since {{change}} shipped {{time}} got past your app's checks.",
    };
    pub const CHECK_FIX_ROUTE_STILL_DATABASE: PluralTemplate = PluralTemplate {
        one: "{{through}} of the {{count}} attack request to {{route}} since {{change}} shipped {{time}} reached the database.",
        other: "{{through}} of the {{count}} attack requests to {{route}} since {{change}} shipped {{time}} reached the database.",
    };
    pub const CHECK_FIX_ROUTE_REGRESSED: &str =
        "An attack request to {{route}} got past your app's checks {{time}}, after {{change}} shipped: the fix is not holding.";
    pub const CHECK_FIX_ROUTE_REGRESSED_DATABASE: &str =
        "An attack request to {{route}} reached the database {{time}}, after {{change}} shipped: the fix is not holding.";
    pub const CHECK_FIX_NOTHING_SHIPPED: &str =
        "No new version of {{service}} has shipped since the case opened.";
    pub const CHECK_FIX_PULL_REQUEST_OPEN: &str =
        "OneUptime AI's fix {{pullRequest}} is waiting for review.";
    pub const CHECK_FIX_LINKED_PULL_REQUEST_OPEN: &str =
        "The fix {{pullRequest}} linked to this case has not merged yet.";
    pub const CHECK_FIX_PULL_REQUEST_NOT_SHIPPED: &str =
        "The fix {{pullRequest}} merged {{time}}, but OneUptime has seen no deploy of it yet.";
    pub const CHECK_FIX_CANNOT_NO_DEPLOYS: &str =
        "OneUptime records no deploys of {{service}}, so it cannot tell when a fix ships.";
    pub const CHECK_FIX_CANNOT_NO_SERVICE: &str =
        "OneUptime cannot tell which service answers {{route}}, so it cannot tell when a fix ships.";
    pub const CHECK_FIX_CANNOT_NOT_FOLLOWED: PluralTemplate = PluralTemplate {
        one: "OneUptime cannot tell how far the {{count}} attack request to {{route}} since {{change}} shipped got: it could not be followed into your app's traces or logs.",
        other: "OneUptime cannot tell how far the {{count}} attack requests to {{route}} since {{change}} shipped got: none could be followed into your app's traces or logs.",
    };
    pub const CHECK_FIX_FACT_BEFORE_THROUGH: PluralTemplate = PluralTemplate {
        one: "Before it, {{through}} of {{count}} attack request got past your app's checks.",
        other: "Before it, {{through}} of {{count}} attack requests got past your app's checks.",
    };
    pub const CHECK_FIX_FACT_BEFORE_DATABASE: PluralTemplate = PluralTemplate {
        one: "Before it, {{through}} of {{count}} attack request reached the database.",
        other: "Before it, {{through}} of {{count}} attack requests reached the database.",
    };
    pub const CHECK_FIX_FACT_WATCHING: PluralTemplate = PluralTemplate {
        one: "Watching {{route}} {{until}}: verified once {{count}} attack request is turned away.",
        other:
            "Watching {{route}} {{until}}: verified once {{count}} attack requests are turned away.",
    };
    pub const CHECK_FIX_FACT_WATCHING_DATABASE: PluralTemplate = PluralTemplate {
        one: "Watching {{route}} {{until}}: verified once {{count}} attack request is kept out of the database.",
        other: "Watching {{route}} {{until}}: verified once {{count}} attack requests are kept out of the database.",
    };
    pub const CHECK_FIX_FACT_WATCH_ENDED: &str =
        "OneUptime watched {{route}} {{until}}, and too few attacks came to verify the fix.";
    pub const CHECK_FIX_FACT_NONE_BEFORE: &str =
        "Before it, no attack request to {{route}} got past your app's checks either, so the attacks cannot show the fix worked.";
    pub const CHECK_FIX_FACT_TOO_FEW_BEFORE: &str =
        "Before it, so few attack requests to {{route}} got through that the attacks since cannot show the fix worked.";
    pub const CHECK_FIX_FACT_EDGE_STOPPED: PluralTemplate = PluralTemplate {
        one: "Since then, {{count}} attack request to {{route}} was stopped at the edge and never reached your app, so it says nothing of the fix.",
        other: "Since then, {{count}} attack requests to {{route}} were stopped at the edge and never reached your app, so they say nothing of the fix.",
    };
    pub const CHECK_FIX_FACT_UNFOLLOWED: PluralTemplate = PluralTemplate {
        one: "{{count}} more attack request since could not be followed into your app's traces or logs.",
        other: "{{count}} more attack requests since could not be followed into your app's traces or logs.",
    };

    // ---------- Reset the password (fix:credentials) ----------
    pub const CHECK_FIX_PASSWORD_RESET: &str =
        "{{user}}'s password was changed in {{provider}} {{time}}, and their sessions were ended {{ended}}.";
    pub const CHECK_FIX_PASSWORD_SESSIONS_OPEN: &str =
        "{{user}}'s password was changed in {{provider}} {{time}}, but their sessions were not ended after the case opened.";
    pub const CHECK_FIX_PASSWORD_NOT_RESET: &str =
        "{{user}}'s password has not changed in {{provider}} since the case opened.";
    pub const CHECK_FIX_PASSWORD_GOOGLE_CANNOT_TELL: &str =
        "Google Workspace does not say when {{user}}'s password last changed, so OneUptime cannot tell whether it was reset.";

    // ---------- MFA on the accounts it went after (fix:brute-force) ----------
    pub const CHECK_FIX_MFA_ALL: PluralTemplate = PluralTemplate {
        one: "The {{count}} account the attack went after has MFA set up.",
        other: "All {{count}} accounts the attack went after have MFA set up.",
    };
    pub const CHECK_FIX_MFA_MISSING: PluralTemplate = PluralTemplate {
        one: "{{user}}, {{count}} of the {{total}} accounts the attack went after, has no MFA set up.",
        other: "{{count}} of the {{total}} accounts the attack went after have no MFA set up, {{user}} among them.",
    };
    pub const CHECK_FIX_FACT_MFA_ON: &str = "{{user}} has MFA set up in {{provider}}.";
    pub const CHECK_FIX_FACT_MFA_OFF: &str = "{{user}} has no MFA set up in {{provider}}.";

    // ---------- Undo what changed on the account (fix:account-changes) ----------
    pub const CHECK_ACCOUNT_CHANGES_STILL_THERE: PluralTemplate = PluralTemplate {
        one: "{{count}} change the attack made to an account is still there.",
        other: "{{count}} changes the attack made to accounts are still there.",
    };
    pub const CHECK_ACCOUNT_CHANGES_BACK: PluralTemplate = PluralTemplate {
        one: "{{count}} change the attack made to an account is back: the undo is not holding.",
        other: "{{count}} changes the attack made to accounts are back: the undo is not holding.",
    };
    pub const CHECK_ACCOUNT_CHANGES_ALL_UNDONE: PluralTemplate = PluralTemplate {
        one: "The change the attack made to an account is undone.",
        other: "All {{count}} changes the attack made to accounts are undone.",
    };
    pub const CHECK_ACCOUNT_CHANGES_CONFIRM_REST: PluralTemplate = PluralTemplate {
        one: "What OneUptime could read back is undone. Confirm the other change yourself: OneUptime cannot read it back.",
        other: "What OneUptime could read back is undone. Confirm the other {{count}} changes yourself: OneUptime cannot read them back.",
    };
    pub const CHECK_ACCOUNT_CHANGES_CANNOT_READ: PluralTemplate = PluralTemplate {
        one: "OneUptime cannot read back the change the attack made to an account, so confirm it yourself.",
        other: "OneUptime cannot read back the {{count}} changes the attack made to accounts, so confirm each yourself.",
    };
    pub const CHECK_ACCOUNT_CHANGES_NONE_FOUND: &str =
        "OneUptime found no change to an account in this case's events, so it cannot tell what to undo.";

    pub const CHECK_ACCOUNT_CHANGE_ROLE_STILL: &str =
        "{{account}} still holds the admin role {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_POLICY_STILL: &str =
        "{{account}} still has the policy {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_PASSWORD_STILL: &str =
        "The password the attack set for {{account}} still works in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_GROUP_STILL: &str =
        "{{account}} is still in the group {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_APP_STILL: &str =
        "{{account}} still has access to {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_MFA_STILL: &str =
        "The MFA device the attack added to {{account}} is still set up in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_KEY_STILL: &str =
        "The key {{object}} the attack made for {{account}} still works in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ACCOUNT_STILL: &str =
        "The account {{account}} the attack made is still active in {{provider}}.";

    pub const CHECK_ACCOUNT_CHANGE_ROLE_UNDONE: &str =
        "{{account}} no longer holds the admin role {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_POLICY_UNDONE: &str =
        "{{account}} no longer has the policy {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_PASSWORD_UNDONE: &str =
        "The password the attack set for {{account}} no longer works in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_GROUP_UNDONE: &str =
        "{{account}} is no longer in the group {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_APP_UNDONE: &str =
        "{{account}} no longer has access to {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_MFA_UNDONE: &str =
        "The MFA device the attack added to {{account}} is gone from {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_KEY_UNDONE: &str =
        "The key {{object}} the attack made for {{account}} no longer works in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ACCOUNT_UNDONE: &str =
        "The account {{account}} the attack made is gone or disabled in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ACCOUNT_GONE: &str =
        "{{account}} no longer exists in {{provider}}, so nothing the attack gave it is left.";

    pub const CHECK_ACCOUNT_CHANGE_ROLE_CONFIRM: &str =
        "Confirm {{account}} no longer holds the admin role {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_POLICY_CONFIRM: &str =
        "Confirm {{account}} no longer has the policy {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_PASSWORD_CONFIRM: &str =
        "Confirm the password the attack set for {{account}} no longer works in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_GROUP_CONFIRM: &str =
        "Confirm {{account}} is no longer in the group {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_APP_CONFIRM: &str =
        "Confirm {{account}} no longer has access to {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_MFA_CONFIRM: &str =
        "Confirm the MFA device the attack added to {{account}} is gone from {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_KEY_CONFIRM: &str =
        "Confirm the key {{object}} the attack made for {{account}} no longer works in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ACCOUNT_CONFIRM: &str =
        "Confirm the account {{account}} the attack made is gone or disabled in {{provider}}.";

    pub const CHECK_ACCOUNT_CHANGE_ROLE_MADE_STILL: &str =
        "The role {{account}} the attack made is still in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_MADE_UNDONE: &str =
        "The role {{account}} the attack made is gone from {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_MADE_CONFIRM: &str =
        "Confirm the role {{account}} the attack made is gone from {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_TRUST_STILL: &str =
        "The role {{account}} still has the trust policy the attack set in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_TRUST_UNDONE: &str =
        "The role {{account}} in {{provider}} no longer trusts the outside accounts the attack's trust policy let in.";
    pub const CHECK_ACCOUNT_CHANGE_TRUST_CONFIRM: &str =
        "Confirm the role {{account}} in {{provider}} trusts only whom you expect: the attack changed its trust policy.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_POLICY_STILL: &str =
        "The role {{account}} still has the policy {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_POLICY_UNDONE: &str =
        "The role {{account}} no longer has the policy {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_POLICY_CONFIRM: &str =
        "Confirm the role {{account}} no longer has the policy {{object}} in {{provider}}.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_GONE: &str =
        "The role {{account}} no longer exists in {{provider}}, so nothing the attack gave it is left.";

    pub const CHECK_ACCOUNT_CHANGE_INLINE_POLICY_STILL: &str =
        "The inline policy {{object}} of {{account}} in {{provider}} still has the document the attack wrote.";
    pub const CHECK_ACCOUNT_CHANGE_INLINE_POLICY_CHANGED: &str =
        "The inline policy {{object}} of {{account}} in {{provider}} no longer has the document the attack wrote.";
    pub const CHECK_ACCOUNT_CHANGE_INLINE_POLICY_CONFIRM: &str =
        "Confirm the inline policy {{object}} of {{account}} in {{provider}} is gone, or no longer has the document the attack wrote.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_INLINE_POLICY_STILL: &str =
        "The inline policy {{object}} of the role {{account}} in {{provider}} still has the document the attack wrote.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_INLINE_POLICY_CHANGED: &str =
        "The inline policy {{object}} of the role {{account}} in {{provider}} no longer has the document the attack wrote.";
    pub const CHECK_ACCOUNT_CHANGE_ROLE_INLINE_POLICY_CONFIRM: &str =
        "Confirm the inline policy {{object}} of the role {{account}} in {{provider}} is gone, or no longer has the document the attack wrote.";

    pub const CHECK_ACCOUNT_CHANGE_TRUSTS_ACCOUNT: &str =
        "The role {{account}} trusts {{trusted}}, an AWS account outside {{cloudAccount}}.";
    pub const CHECK_ACCOUNT_CHANGE_TRUSTS_ACCOUNTS: PluralTemplate = PluralTemplate {
        one: "The role {{account}} trusts {{count}} AWS account outside {{cloudAccount}}: {{trusted}}.",
        other: "The role {{account}} trusts {{count}} AWS accounts outside {{cloudAccount}}, {{trusted}} among them.",
    };
    pub const CHECK_ACCOUNT_CHANGE_TRUSTS_EVERY_ACCOUNT: &str =
        "Anyone in AWS may assume the role {{account}}: its trust policy trusts every AWS account.";

    pub const CHECK_ACCOUNT_CHANGE_PROVIDER_HELD: &str =
        "Tokens from {{provider}} may assume the role {{account}} when their {{claim}} matches {{value}}.";
    pub const CHECK_ACCOUNT_CHANGE_PROVIDER_HELD_TO_SEVERAL: PluralTemplate = PluralTemplate {
        one: "Tokens from {{provider}} may assume the role {{account}} when their {{claim}} matches one of {{count}} values, {{value}} among them.",
        other: "Tokens from {{provider}} may assume the role {{account}} when their {{claim}} matches one of {{count}} values, {{value}} among them.",
    };
    pub const CHECK_ACCOUNT_CHANGE_PROVIDER_ANY_ORGANIZATION: &str =
        "Anyone with a token from {{provider}}, in any organization, may assume the role {{account}}: its trust policy does not limit the token's {{claim}}.";
    pub const CHECK_ACCOUNT_CHANGE_PROVIDER_ANYONE: &str =
        "Anyone with a token from {{provider}} may assume the role {{account}}: its trust policy does not limit the token's {{claim}}.";
    pub const CHECK_ACCOUNT_CHANGE_PROVIDER_SAML: &str =
        "The SAML provider {{provider}} may sign people in to AWS as the role {{account}}.";

    pub const CHECK_ACCOUNT_CHANGES_FACT_NO_CONNECTION: &str =
        "OneUptime has no connection to {{provider}}, so it cannot read the changes there back.";
    pub const CHECK_ACCOUNT_CHANGES_FACT_AWS_NO_CONNECTION: &str =
        "No AWS connection reads the account {{cloudAccount}}, so OneUptime cannot read its IAM back. Connect it under Cloud → Connect, with Security case checks on.";
    pub const CHECK_ACCOUNT_CHANGES_FACT_AWS_NOT_GRANTED: &str =
        "To read IAM back in the account {{cloudAccount}}, edit its AWS connection under Cloud → Connect, turn on Security case checks, and run the command it shows.";
    pub const CHECK_ACCOUNT_CHANGES_FACT_AWS_RUN_AGAIN: &str =
        "AWS refused OneUptime's read of IAM in the account {{cloudAccount}}, though its AWS connection has Security case checks on. Edit the connection under Cloud → Connect and run the command it shows again.";
    pub const CHECK_ACCOUNT_CHANGES_FACT_GOOGLE_GROUPS_SCOPE: &str =
        "To read Google Workspace groups back, add the scope {{scope}} to the domain-wide delegation of the Google Workspace connection under Security Events → Connections, for an administrator who may read groups.";
    pub const CHECK_ACCOUNT_CHANGES_FACT_CANNOT_TELL_WHICH: &str =
        "{{provider}} says {{account}} still has something of the kind the attack gave, but not whether it is that one.";
}
