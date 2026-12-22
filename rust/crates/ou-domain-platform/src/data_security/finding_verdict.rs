//! OneUptime AI's verdict on a finding that waits for a person (Node's
//! `Types/DataSecurity/DataStoreFindingVerdict.ts`, `Utils/DataSecurity/FindingJudgement.ts`,
//! and `Server/Utils/AI/DataSecurity/FindingPrecedent.ts` at `9d77202ce4e`).
//!
//! Pure logic shared by `JudgeFindings` (`ai::finding_verdicts`) and the scan/precedent
//! selectors:
//! - [`get_wrong_match_signs`] and [`is_finding_awaiting_judgement`] decide which undecided
//!   findings wait for a person.
//! - [`select_finding_precedent`] picks the team's own earlier decisions (never AI confirmations)
//!   in two steps: deterministic same-field-name match first, then `ou_ai::meaning` ranking.
//! - [`get_finding_verdict_input_hash`] hashes what a verdict was written from so unchanged
//!   findings make no model call on later scans.

use crate::data_security::ai::facts::sha256_hex;
use crate::data_security::ai::proposals::stable_json_text;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_ai::meaning::{rank as meaning_rank, Terms};
use ou_ai::prompt_text;
use ou_data_classifier::field_name_hints::{field_name_words, hinted_data_type_ids};
use ou_data_classifier::js::JsString;
use ou_database_agent::js::utf16_prefix;
use serde_json::{json, Map, Value};
use std::collections::HashSet;

/// Stored verdict format version (`DATA_STORE_FINDING_VERDICT_VERSION`).
pub const DATA_STORE_FINDING_VERDICT_VERSION: i64 = 1;

/// The most precedent a verdict is told and cites (`maxPrecedent`).
pub const MAX_VERDICT_PRECEDENT: usize = 10;
/// The most of a verdict's reason, and of its draft, that is kept (`maxReasonLength`).
pub const MAX_VERDICT_REASON_LENGTH: usize = 400;
/// The most of a person's reason a precedent keeps and tells OneUptime AI (`maxPrecedentReasonLength`).
pub const MAX_PRECEDENT_REASON_LENGTH: usize = 300;
/// The most of a location a precedent keeps (`maxLocationLength`).
pub const MAX_VERDICT_LOCATION_LENGTH: usize = 500;

/// What separates an object's pattern from the field inside its objects (`OBJECT_FIELD_SEPARATOR`).
const OBJECT_FIELD_SEPARATOR: &str = " › ";
const FREE_TEXT_LOCATION_KINDS: [&str; 2] = ["Body", "Text"];
const OBJECT_LOCATION_KIND: &str = "Object";

const MAX_MEANING_TITLE_CHARS: usize = 300;
const MAX_MEANING_FIELD_CHARS: usize = 900;

/// Words that name no kind of data on their own (`GENERIC_FIELD_NAME_WORDS`).
const GENERIC_FIELD_NAME_WORDS: [&str; 43] = [
    "attr",
    "attribute",
    "attributes",
    "blob",
    "body",
    "code",
    "comment",
    "comments",
    "content",
    "contents",
    "data",
    "desc",
    "description",
    "detail",
    "details",
    "extra",
    "field",
    "id",
    "info",
    "item",
    "items",
    "json",
    "key",
    "line",
    "log",
    "message",
    "meta",
    "metadata",
    "msg",
    "no",
    "note",
    "notes",
    "num",
    "number",
    "object",
    "payload",
    "raw",
    "str",
    "string",
    "text",
    "token",
    "value",
    "values",
];

/// Data types whose validator is Luhn's check (`LUHN_DATA_TYPE_IDS`).
const LUHN_DATA_TYPE_IDS: [&str; 9] = [
    "credit-card-number",
    "ca-sin",
    "se-personnummer",
    "gr-amka",
    "il-teudat-zehut",
    "za-id",
    "ae-emirates-id",
    "sa-national-id",
    "us-npi",
];

/// Last words of a field's name that say it holds an identifier (`ID_LIKE_FIELD_WORDS`).
const ID_LIKE_FIELD_WORDS: [&str; 15] = [
    "code",
    "guid",
    "id",
    "identifier",
    "key",
    "no",
    "nr",
    "num",
    "number",
    "ref",
    "reference",
    "seq",
    "serial",
    "sku",
    "uuid",
];

/// `DataStoreFindingVerdict`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataStoreFindingVerdict {
    /// Real data of the type: a person confirms it, and it counts.
    Confirm,
    /// What the scan found is not that data: a person marks it Not Sensitive.
    NotSensitive,
    /// The facts and the team's decisions do not say.
    CannotTell,
}

impl DataStoreFindingVerdict {
    /// Wire string stored on `DataStoreFinding.aiVerdict`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Confirm => "Confirm",
            Self::NotSensitive => "NotSensitive",
            Self::CannotTell => "CannotTell",
        }
    }

    /// Parses a wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "Confirm" => Some(Self::Confirm),
            "NotSensitive" => Some(Self::NotSensitive),
            "CannotTell" => Some(Self::CannotTell),
            _ => None,
        }
    }
}

/// All verdicts in wire order (`DATA_STORE_FINDING_VERDICTS`).
pub const DATA_STORE_FINDING_VERDICTS: [&str; 3] = ["Confirm", "NotSensitive", "CannotTell"];

/// `DataStoreFindingDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataStoreFindingDecision {
    /// Marked not sensitive.
    NotSensitive,
    /// Confirmed by a person.
    Confirmed,
}

impl DataStoreFindingDecision {
    /// Wire string stored in precedent records.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotSensitive => "NotSensitive",
            Self::Confirmed => "Confirmed",
        }
    }

    /// Parses a wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "NotSensitive" => Some(Self::NotSensitive),
            "Confirmed" => Some(Self::Confirmed),
            _ => None,
        }
    }
}

/// `getPersonDecision`: a finding marked not sensitive counts as not sensitive; OneUptime AI's
/// own confirmation is nobody's decision.
pub fn get_person_decision(
    is_suppressed: bool,
    is_confirmed: bool,
    is_confirmed_by_ai: bool,
) -> Option<DataStoreFindingDecision> {
    if is_suppressed {
        return Some(DataStoreFindingDecision::NotSensitive);
    }
    if is_confirmed && !is_confirmed_by_ai {
        return Some(DataStoreFindingDecision::Confirmed);
    }
    None
}

/// `FindingWrongMatchSign`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FindingWrongMatchSign {
    /// More matches were well-known test values than real ones.
    MostlyTestValues,
    /// The field's name points at another data type, and not at this one.
    NamePointsElsewhere,
    /// An id-like field holds a Luhn-checked type its name does not point at.
    IdFieldWithLuhnNumbers,
}

impl FindingWrongMatchSign {
    /// Wire string stored in verdict records.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MostlyTestValues => "MostlyTestValues",
            Self::NamePointsElsewhere => "NamePointsElsewhere",
            Self::IdFieldWithLuhnNumbers => "IdFieldWithLuhnNumbers",
        }
    }

    /// Prompt label (`SIGN_WORDS`).
    pub const fn prompt_word(self) -> &'static str {
        match self {
            Self::MostlyTestValues => "mostMatchesAreTestValues",
            Self::NamePointsElsewhere => "fieldNamePointsAtAnotherDataType",
            Self::IdFieldWithLuhnNumbers => "idFieldHoldingNumbersThatPassTheLuhnCheck",
        }
    }

    /// Parses a wire string.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "MostlyTestValues" => Some(Self::MostlyTestValues),
            "NamePointsElsewhere" => Some(Self::NamePointsElsewhere),
            "IdFieldWithLuhnNumbers" => Some(Self::IdFieldWithLuhnNumbers),
            _ => None,
        }
    }
}

/// Signs in canonical order (`FINDING_WRONG_MATCH_SIGNS`).
pub const FINDING_WRONG_MATCH_SIGNS: [FindingWrongMatchSign; 3] = [
    FindingWrongMatchSign::MostlyTestValues,
    FindingWrongMatchSign::NamePointsElsewhere,
    FindingWrongMatchSign::IdFieldWithLuhnNumbers,
];

/// One earlier decision cited by a verdict (`DataStoreFindingPrecedent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataStoreFindingPrecedent {
    pub finding_id: String,
    pub data_store_id: String,
    pub location: String,
    pub decision: DataStoreFindingDecision,
    pub reason: String,
    pub is_same_name: bool,
    pub decided_at: Option<String>,
}

impl DataStoreFindingPrecedent {
    /// Serializes to JSON matching Node's stored format.
    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("findingId".to_string(), json!(self.finding_id));
        obj.insert("dataStoreId".to_string(), json!(self.data_store_id));
        obj.insert("location".to_string(), json!(self.location));
        obj.insert("decision".to_string(), json!(self.decision.as_str()));
        obj.insert("reason".to_string(), json!(self.reason));
        obj.insert("isSameName".to_string(), json!(self.is_same_name));
        if let Some(decided_at) = self.decided_at.as_deref().filter(|s| !s.is_empty()) {
            obj.insert("decidedAt".to_string(), json!(decided_at));
        }
        Value::Object(obj)
    }
}

/// A verdict as the finding keeps it (`DataStoreFindingVerdictRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataStoreFindingVerdictRecord {
    pub version: i64,
    pub verdict: DataStoreFindingVerdict,
    pub reason: String,
    pub draft: String,
    pub precedent: Vec<DataStoreFindingPrecedent>,
    pub signs: Vec<FindingWrongMatchSign>,
    pub language: String,
    pub written_at: String,
}

impl DataStoreFindingVerdictRecord {
    /// Serializes to JSON matching `toDataStoreFindingVerdictJson`.
    pub fn to_json(&self) -> Value {
        json!({
            "version": self.version,
            "verdict": self.verdict.as_str(),
            "reason": self.reason,
            "draft": self.draft,
            "precedent": self.precedent.iter().map(DataStoreFindingPrecedent::to_json).collect::<Vec<_>>(),
            "signs": self.signs.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
            "language": self.language,
            "writtenAt": self.written_at,
        })
    }
}

fn read_clean_text(value: Option<&Value>, max_length: usize) -> String {
    let Some(text) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let collapsed = collapse_whitespace(text);
    utf16_prefix(&collapsed, max_length).to_string()
}

/// Collapses any whitespace run into a single space and trims ends.
pub fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn read_precedent(value: &Value) -> Option<DataStoreFindingPrecedent> {
    let entry = value.as_object()?;
    let finding_id = read_clean_text(entry.get("findingId"), 64);
    let data_store_id = read_clean_text(entry.get("dataStoreId"), 64);
    let decision = entry
        .get("decision")
        .and_then(Value::as_str)
        .and_then(DataStoreFindingDecision::parse)?;
    if finding_id.is_empty() || data_store_id.is_empty() {
        return None;
    }
    let decided_at = read_clean_text(entry.get("decidedAt"), 40);
    Some(DataStoreFindingPrecedent {
        finding_id,
        data_store_id,
        location: read_clean_text(entry.get("location"), MAX_VERDICT_LOCATION_LENGTH),
        decision,
        reason: read_clean_text(entry.get("reason"), MAX_PRECEDENT_REASON_LENGTH),
        is_same_name: entry.get("isSameName").and_then(Value::as_bool) == Some(true),
        decided_at: (!decided_at.is_empty()).then_some(decided_at),
    })
}

/// `readDataStoreFindingVerdictRecord`.
pub fn read_finding_verdict_record(value: Option<&Value>) -> Option<DataStoreFindingVerdictRecord> {
    let record = value?.as_object()?;
    let verdict = record
        .get("verdict")
        .and_then(Value::as_str)
        .and_then(DataStoreFindingVerdict::parse)?;
    let precedent = record
        .get("precedent")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(read_precedent)
                .take(MAX_VERDICT_PRECEDENT)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let signs = record
        .get("signs")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter_map(FindingWrongMatchSign::parse)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let version = record
        .get("version")
        .and_then(Value::as_i64)
        .unwrap_or(DATA_STORE_FINDING_VERDICT_VERSION);
    let draft = if verdict == DataStoreFindingVerdict::NotSensitive {
        read_clean_text(record.get("draft"), MAX_VERDICT_REASON_LENGTH)
    } else {
        String::new()
    };
    Some(DataStoreFindingVerdictRecord {
        version,
        verdict,
        reason: read_clean_text(record.get("reason"), MAX_VERDICT_REASON_LENGTH),
        draft,
        precedent,
        signs,
        language: read_clean_text(record.get("language"), 20),
        written_at: read_clean_text(record.get("writtenAt"), 40),
    })
}

/// `getFindingVerdictInputHash`.
pub fn get_finding_verdict_input_hash(
    data: &Value,
    language: &str,
    version: Option<i64>,
) -> String {
    let payload = json!({
        "version": version.unwrap_or(DATA_STORE_FINDING_VERDICT_VERSION),
        "language": language,
        "data": data,
    });
    sha256_hex(&stable_json_text(&payload))
}

/// Facts of a finding's place (`FindingPlaceFacts`).
#[derive(Debug, Clone, Default)]
pub struct FindingPlaceFacts<'a> {
    pub location: Option<&'a str>,
    pub location_kind: Option<&'a str>,
    pub is_free_text: bool,
}

/// Facts that decide whether a finding waits for a person (`FindingJudgementFacts`).
#[derive(Debug, Clone, Default)]
pub struct FindingJudgementFacts<'a> {
    pub data_type_id: Option<&'a str>,
    pub location: Option<&'a str>,
    pub location_kind: Option<&'a str>,
    pub is_free_text: bool,
    pub confidence: Option<&'a str>,
    pub match_count: i64,
    pub test_value_count: i64,
    pub is_name_hinted: bool,
    pub is_ai_suggested: bool,
    pub is_suppressed: bool,
    pub is_confirmed: bool,
}

impl<'a> FindingJudgementFacts<'a> {
    fn place(&self) -> FindingPlaceFacts<'a> {
        FindingPlaceFacts {
            location: self.location,
            location_kind: self.location_kind,
            is_free_text: self.is_free_text,
        }
    }
}

/// `getFindingFieldName`.
pub fn finding_field_name(finding: &FindingPlaceFacts<'_>) -> Option<String> {
    let location = finding.location.unwrap_or_default().trim();
    let location_kind = finding.location_kind.unwrap_or_default();
    if location.is_empty()
        || finding.is_free_text
        || FREE_TEXT_LOCATION_KINDS.contains(&location_kind)
    {
        return None;
    }
    if let Some(separator) = location.rfind(OBJECT_FIELD_SEPARATOR) {
        let field = location[separator + OBJECT_FIELD_SEPARATOR.len()..].trim();
        return (!field.is_empty()).then(|| field.to_string());
    }
    (location_kind != OBJECT_LOCATION_KIND).then(|| location.to_string())
}

/// `getFindingNameWords`.
pub fn finding_name_words(finding: &FindingPlaceFacts<'_>) -> Vec<String> {
    let Some(field) = finding_field_name(finding) else {
        return Vec::new();
    };
    let field = JsString::from(field.as_str());
    let words = field_name_words(field.as_js());
    if words
        .iter()
        .any(|word| !GENERIC_FIELD_NAME_WORDS.contains(&word.as_str()))
    {
        words
    } else {
        Vec::new()
    }
}

/// `getFindingNameKey`.
pub fn finding_name_key(finding: &FindingPlaceFacts<'_>) -> Option<String> {
    let words = finding_name_words(finding);
    (!words.is_empty()).then(|| words.join(" "))
}

/// `areFindingsSimilar`.
pub fn are_findings_similar(
    a_type: Option<&str>,
    a_place: &FindingPlaceFacts<'_>,
    b_type: Option<&str>,
    b_place: &FindingPlaceFacts<'_>,
) -> bool {
    let Some(a_type) = a_type.filter(|s| !s.is_empty()) else {
        return false;
    };
    if Some(a_type) != b_type {
        return false;
    }
    finding_name_key(a_place).is_some_and(|key| Some(key) == finding_name_key(b_place))
}

/// `getWrongMatchSigns`.
pub fn get_wrong_match_signs(finding: &FindingJudgementFacts<'_>) -> Vec<FindingWrongMatchSign> {
    let mut signs: HashSet<FindingWrongMatchSign> = HashSet::new();
    if finding.test_value_count > 0 && finding.test_value_count > finding.match_count {
        signs.insert(FindingWrongMatchSign::MostlyTestValues);
    }

    let place = finding.place();
    let words = finding_name_words(&place);
    let data_type_id = finding.data_type_id.unwrap_or_default();
    if !words.is_empty() && !data_type_id.is_empty() && !finding.is_name_hinted {
        let field = finding_field_name(&place).unwrap_or_default();
        let field_js = JsString::from(field.as_str());
        let hinted: HashSet<String> = hinted_data_type_ids(field_js.as_js(), &[])
            .into_iter()
            .collect();
        if !hinted.is_empty() && !hinted.contains(data_type_id) {
            signs.insert(FindingWrongMatchSign::NamePointsElsewhere);
        }
        if LUHN_DATA_TYPE_IDS.contains(&data_type_id)
            && !hinted.contains(data_type_id)
            && words
                .last()
                .is_some_and(|last| ID_LIKE_FIELD_WORDS.contains(&last.as_str()))
        {
            signs.insert(FindingWrongMatchSign::IdFieldWithLuhnNumbers);
        }
    }

    FINDING_WRONG_MATCH_SIGNS
        .into_iter()
        .filter(|sign| signs.contains(sign))
        .collect()
}

/// `isFindingAwaitingJudgement`.
pub fn is_finding_awaiting_judgement(finding: &FindingJudgementFacts<'_>) -> bool {
    if finding.is_suppressed || finding.is_confirmed {
        return false;
    }
    let confidence = finding.confidence.unwrap_or_default();
    if finding.is_ai_suggested || confidence == "Low" || confidence.is_empty() {
        return true;
    }
    !get_wrong_match_signs(finding).is_empty()
}

/// A decided finding, as precedent is chosen from it (`PrecedentCandidate`).
#[derive(Debug, Clone)]
pub struct PrecedentCandidate {
    pub id: String,
    pub data_store_id: String,
    pub data_type_id: String,
    pub location: String,
    pub location_kind: String,
    pub is_free_text: bool,
    pub is_suppressed: bool,
    pub is_confirmed: bool,
    pub is_confirmed_by_ai: bool,
    pub suppressed_reason: String,
    pub decided_at: Option<DateTime<Utc>>,
}

impl PrecedentCandidate {
    fn place(&self) -> FindingPlaceFacts<'_> {
        FindingPlaceFacts {
            location: Some(&self.location),
            location_kind: Some(&self.location_kind),
            is_free_text: self.is_free_text,
        }
    }
}

/// The finding precedent is chosen for (`PrecedentSubject`).
#[derive(Debug, Clone)]
pub struct PrecedentSubject<'a> {
    pub id: &'a str,
    pub data_store_id: &'a str,
    pub data_type_id: &'a str,
    pub location: &'a str,
    pub location_kind: &'a str,
    pub is_free_text: bool,
}

impl<'a> PrecedentSubject<'a> {
    fn place(&self) -> FindingPlaceFacts<'a> {
        FindingPlaceFacts {
            location: Some(self.location),
            location_kind: Some(self.location_kind),
            is_free_text: self.is_free_text,
        }
    }
}

fn same_text_ci(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn compare_deterministic(
    subject: &PrecedentSubject<'_>,
    a: &PrecedentCandidate,
    b: &PrecedentCandidate,
) -> std::cmp::Ordering {
    let same_a = i32::from(same_text_ci(&a.location, subject.location));
    let same_b = i32::from(same_text_ci(&b.location, subject.location));
    same_b
        .cmp(&same_a)
        .then_with(|| {
            let ta = a.decided_at.map(|d| d.timestamp_millis()).unwrap_or(0);
            let tb = b.decided_at.map(|d| d.timestamp_millis()).unwrap_or(0);
            tb.cmp(&ta)
        })
        .then_with(|| a.id.cmp(&b.id))
}

fn to_precedent(
    candidate: &PrecedentCandidate,
    decision: DataStoreFindingDecision,
    is_same_name: bool,
) -> DataStoreFindingPrecedent {
    let reason = if decision == DataStoreFindingDecision::NotSensitive {
        let collapsed = collapse_whitespace(&candidate.suppressed_reason);
        utf16_prefix(&collapsed, MAX_PRECEDENT_REASON_LENGTH).to_string()
    } else {
        String::new()
    };
    DataStoreFindingPrecedent {
        finding_id: candidate.id.clone(),
        data_store_id: candidate.data_store_id.clone(),
        location: utf16_prefix(&candidate.location, MAX_VERDICT_LOCATION_LENGTH).to_string(),
        decision,
        reason,
        is_same_name,
        decided_at: candidate
            .decided_at
            .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
    }
}

fn meaning_document_text(title: &str, reason: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let title_cut = prompt_text::omit_embedded_data(title).text;
    let title_cut = utf16_prefix(&title_cut, MAX_MEANING_TITLE_CHARS);
    if !title_cut.is_empty() {
        parts.push(title_cut.to_string());
    }
    let reason_cut = prompt_text::omit_embedded_data(reason).text;
    let reason_cut = utf16_prefix(&reason_cut, MAX_MEANING_FIELD_CHARS);
    if !reason_cut.is_empty() {
        parts.push(reason_cut.to_string());
    }
    parts.join("\n")
}

/// `selectFindingPrecedent`: deterministic same-name precedent first, then `MeaningSearch` ranking.
pub fn select_finding_precedent(
    subject: &PrecedentSubject<'_>,
    candidates: &[PrecedentCandidate],
    limit: Option<usize>,
) -> Vec<DataStoreFindingPrecedent> {
    let limit = limit
        .unwrap_or(MAX_VERDICT_PRECEDENT)
        .min(MAX_VERDICT_PRECEDENT);
    if limit == 0 || candidates.is_empty() || subject.data_type_id.is_empty() {
        return Vec::new();
    }

    let mut decided: Vec<(&PrecedentCandidate, DataStoreFindingDecision)> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for candidate in candidates {
        let Some(decision) = get_person_decision(
            candidate.is_suppressed,
            candidate.is_confirmed,
            candidate.is_confirmed_by_ai,
        ) else {
            continue;
        };
        if candidate.id.is_empty()
            || candidate.id == subject.id
            || !seen.insert(candidate.id.as_str())
            || candidate.data_type_id != subject.data_type_id
        {
            continue;
        }
        decided.push((candidate, decision));
    }

    if decided.is_empty() {
        return Vec::new();
    }

    let subject_place = subject.place();
    let has_name = finding_name_key(&subject_place).is_some();

    // 1. Deterministic same-field-name match (or same free-text place on another store).
    let mut alike: Vec<(&PrecedentCandidate, DataStoreFindingDecision)> = decided
        .iter()
        .copied()
        .filter(|(candidate, _)| {
            let candidate_place = candidate.place();
            if has_name {
                are_findings_similar(
                    Some(subject.data_type_id),
                    &subject_place,
                    Some(&candidate.data_type_id),
                    &candidate_place,
                )
            } else {
                candidate.data_store_id != subject.data_store_id
                    && same_text_ci(&candidate.location, subject.location)
                    && same_text_ci(&candidate.location_kind, subject.location_kind)
                    && finding_name_key(&candidate_place).is_none()
            }
        })
        .collect();
    alike.sort_by(|(a, _), (b, _)| compare_deterministic(subject, a, b));

    let mut chosen: Vec<DataStoreFindingPrecedent> = alike
        .iter()
        .take(limit)
        .map(|(candidate, decision)| to_precedent(candidate, *decision, true))
        .collect();

    if chosen.len() >= limit || !has_name {
        return chosen;
    }

    // 2. Meaning ranking over remaining named decided findings of the same data type.
    let taken: HashSet<String> = chosen
        .iter()
        .map(|entry| entry.finding_id.clone())
        .collect();
    let mut rest: Vec<(&PrecedentCandidate, DataStoreFindingDecision)> = decided
        .into_iter()
        .filter(|(candidate, _)| {
            !taken.contains(&candidate.id) && finding_name_key(&candidate.place()).is_some()
        })
        .collect();
    rest.sort_by(|(a, _), (b, _)| compare_deterministic(subject, a, b));

    if rest.is_empty() {
        return chosen;
    }

    let query_text = finding_name_words(&subject_place).join(" ");
    let typed = query_text.to_lowercase().trim().to_string();
    let query_terms = Terms::read(&query_text);
    let doc_texts: Vec<String> = rest
        .iter()
        .map(|(candidate, _)| {
            let title = finding_name_words(&candidate.place()).join(" ");
            meaning_document_text(&title, &candidate.suppressed_reason)
        })
        .collect();
    let scores = if !query_terms.is_empty() {
        let doc_terms: Vec<Terms> = doc_texts.iter().map(|text| Terms::read(text)).collect();
        meaning_rank(&query_terms, &doc_terms)
    } else {
        vec![ou_ai::meaning::Score::default(); rest.len()]
    };

    let mut ranked: Vec<(usize, f64)> = rest
        .iter()
        .enumerate()
        .filter_map(|(index, _)| {
            let score = &scores[index];
            let is_literal = !typed.is_empty() && doc_texts[index].to_lowercase().contains(&typed);
            (is_literal || score.is_match()).then_some((index, score.similarity))
        })
        .collect();
    // Stable sort preserving newest-first order among equal similarities.
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

    for (index, _) in ranked.into_iter().take(limit - chosen.len()) {
        let (candidate, decision) = rest[index];
        chosen.push(to_precedent(candidate, decision, false));
    }

    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_match_signs_and_awaiting_judgement_match_node() {
        let luhn_order = FindingJudgementFacts {
            data_type_id: Some("credit-card-number"),
            location: Some("public.orders.order_number"),
            location_kind: Some("Column"),
            confidence: Some("High"),
            match_count: 50,
            test_value_count: 0,
            is_name_hinted: false,
            ..Default::default()
        };
        assert_eq!(
            get_wrong_match_signs(&luhn_order),
            vec![FindingWrongMatchSign::IdFieldWithLuhnNumbers]
        );
        assert!(is_finding_awaiting_judgement(&luhn_order));

        let mostly_test = FindingJudgementFacts {
            data_type_id: Some("email"),
            location: Some("public.users.email"),
            location_kind: Some("Column"),
            confidence: Some("High"),
            match_count: 10,
            test_value_count: 20,
            is_name_hinted: true,
            ..Default::default()
        };
        assert_eq!(
            get_wrong_match_signs(&mostly_test),
            vec![FindingWrongMatchSign::MostlyTestValues]
        );
        assert!(is_finding_awaiting_judgement(&mostly_test));

        let clean_high = FindingJudgementFacts {
            data_type_id: Some("email"),
            location: Some("public.users.email"),
            location_kind: Some("Column"),
            confidence: Some("High"),
            match_count: 50,
            test_value_count: 0,
            is_name_hinted: true,
            ..Default::default()
        };
        assert!(get_wrong_match_signs(&clean_high).is_empty());
        assert!(!is_finding_awaiting_judgement(&clean_high));

        let suppressed = FindingJudgementFacts {
            is_suppressed: true,
            ..luhn_order.clone()
        };
        assert!(!is_finding_awaiting_judgement(&suppressed));
    }

    #[test]
    fn precedent_picks_same_name_first_and_skips_ai_confirmations() {
        let subject = PrecedentSubject {
            id: "f-sub",
            data_store_id: "s1",
            data_type_id: "credit-card-number",
            location: "public.orders.order_number",
            location_kind: "Column",
            is_free_text: false,
        };
        let candidates = vec![
            PrecedentCandidate {
                id: "f-ai".to_string(),
                data_store_id: "s2".to_string(),
                data_type_id: "credit-card-number".to_string(),
                location: "billing.order_number".to_string(),
                location_kind: "Column".to_string(),
                is_free_text: false,
                is_suppressed: false,
                is_confirmed: true,
                is_confirmed_by_ai: true,
                suppressed_reason: String::new(),
                decided_at: None,
            },
            PrecedentCandidate {
                id: "f-human".to_string(),
                data_store_id: "s3".to_string(),
                data_type_id: "credit-card-number".to_string(),
                location: "billing.orderNumber".to_string(),
                location_kind: "Column".to_string(),
                is_free_text: false,
                is_suppressed: true,
                is_confirmed: false,
                is_confirmed_by_ai: false,
                suppressed_reason: "Internal order number".to_string(),
                decided_at: None,
            },
        ];
        let picked = select_finding_precedent(&subject, &candidates, None);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].finding_id, "f-human");
        assert!(picked[0].is_same_name);
        assert_eq!(picked[0].decision, DataStoreFindingDecision::NotSensitive);
    }

    #[test]
    fn verdict_record_round_trips_and_hashes_deterministically() {
        let record = DataStoreFindingVerdictRecord {
            version: DATA_STORE_FINDING_VERDICT_VERSION,
            verdict: DataStoreFindingVerdict::NotSensitive,
            reason: "Order numbers".to_string(),
            draft: "Internal order ids".to_string(),
            precedent: Vec::new(),
            signs: vec![FindingWrongMatchSign::IdFieldWithLuhnNumbers],
            language: "en".to_string(),
            written_at: "2026-01-01T00:00:00.000Z".to_string(),
        };
        let stored = record.to_json();
        let read = read_finding_verdict_record(Some(&stored));
        assert_eq!(read, Some(record));

        let hash_a = get_finding_verdict_input_hash(&json!({"b": 2, "a": 1}), "en", None);
        let hash_b = get_finding_verdict_input_hash(&json!({"a": 1, "b": 2}), "en", None);
        assert_eq!(hash_a, hash_b);
        assert_eq!(hash_a.len(), 64);
    }
}
