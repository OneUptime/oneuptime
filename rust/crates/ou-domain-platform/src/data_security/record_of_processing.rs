//! The record of processing, completed (Node's `Types/DataSecurity/RecordOfProcessing.ts`,
//! #10375, at `9d77202ce4e`).
//!
//! GDPR Article 30 asks, for each processing activity, why it holds personal data, the
//! categories of people it is about, its recipients, its transfers to other countries and how
//! long it keeps the data. A store's record has four fields people answer for, and two worked
//! out by plain code:
//!
//! - Purpose, Retention, Legal basis (one of Article 6's six) and the People it is about are
//!   drafted by OneUptime AI from the facts the scans know ([`super::compliance_facts`]), each
//!   marked Drafted until a person confirms it. A telemetry store's retention is not drafted: it
//!   is the retention set for its records, filled in by plain code, as are the stores OneUptime
//!   declares (#10398);
//! - Recipients and Transfers are worked out from the store's flows and regions
//!   ([`record_recipients`], [`record_transfers`]), never drafted.
//!
//! Drafts never overwrite a person. The store's columns (`purpose`, `retention`, `legalBasis`,
//! `dataSubjects`) hold only what a person wrote or confirmed; OneUptime AI's drafts are kept
//! beside them (`DataStore.recordDrafts`, [`StoreRecordDrafts`]), so a draft can never pass for a
//! person's words, and no draft lands on them: a field a person wrote is never redrafted; a
//! confirmed draft is redrafted only when a fact it rests on changed, and the new draft is
//! proposed beside it ([`record_field_draft_action`]); only a person's press puts a draft into
//! the record ([`apply_record_field_action`]).

use super::ai::facts::sha256_hex;
use super::cloud_region_country::{cloud_region_location, is_eea_country, CloudRegionLocation};
use super::compliance_facts::{data_of, facts_hash, facts_of, read_compliance_facts};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_database_agent::js::{is_js_white_space, js_trim, locale_compare, utf16_prefix};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// GDPR Article 6(1)'s lawful bases (`RecordLegalBasis`), as `DataStore.legalBasis` keeps them
/// and the API sends them: never rename one.
pub mod legal_basis {
    /// Art. 6(1)(a).
    pub const CONSENT: &str = "Consent";
    /// Art. 6(1)(b).
    pub const CONTRACT: &str = "Contract";
    /// Art. 6(1)(c).
    pub const LEGAL_OBLIGATION: &str = "Legal obligation";
    /// Art. 6(1)(d).
    pub const VITAL_INTERESTS: &str = "Vital interests";
    /// Art. 6(1)(e).
    pub const PUBLIC_TASK: &str = "Public task";
    /// Art. 6(1)(f).
    pub const LEGITIMATE_INTERESTS: &str = "Legitimate interests";
}

/// `RECORD_LEGAL_BASES`, with each one's point of Article 6(1) as the record cites it and what it
/// means (`RECORD_LEGAL_BASIS_INFO`).
pub const RECORD_LEGAL_BASES: [(&str, &str, &str); 6] = [
    (
        legal_basis::CONSENT,
        "Art. 6(1)(a)",
        "The people it is about agreed to it, for this purpose.",
    ),
    (
        legal_basis::CONTRACT,
        "Art. 6(1)(b)",
        "It is needed for a contract with them, or to take a step they asked for before one.",
    ),
    (
        legal_basis::LEGAL_OBLIGATION,
        "Art. 6(1)(c)",
        "A law the organization must follow requires it.",
    ),
    (
        legal_basis::VITAL_INTERESTS,
        "Art. 6(1)(d)",
        "It protects someone's life.",
    ),
    (
        legal_basis::PUBLIC_TASK,
        "Art. 6(1)(e)",
        "It is needed for a task in the public interest, or official authority.",
    ),
    (
        legal_basis::LEGITIMATE_INTERESTS,
        "Art. 6(1)(f)",
        "It is needed for the organization's legitimate interests, which outweigh the people's own.",
    ),
];

/// The basis the record gives a store OneUptime keeps for the project's security (#10398) until
/// the team picks its own (`DECLARED_STORE_LEGAL_BASIS`): legitimate interests, as GDPR Recital
/// 49 says of network and information security.
pub const DECLARED_STORE_LEGAL_BASIS: &str = legal_basis::LEGITIMATE_INTERESTS;

/// `isRecordLegalBasis`.
pub fn is_record_legal_basis(value: &str) -> bool {
    RECORD_LEGAL_BASES
        .iter()
        .any(|(basis, _, _)| *basis == value)
}

/// The categories of people a store's data is about (`RECORD_PEOPLE`, Article 30(1)(c)), as
/// `DataStore.dataSubjects` keeps them, with who each is in English - what OneUptime AI is told
/// of it (`RECORD_PEOPLE_DESCRIPTIONS`). Never rename one.
pub const RECORD_PEOPLE: [(&str, &str); 12] = [
    ("Customers", "People who buy from the organization."),
    ("Users", "People who use its product or service."),
    ("Prospects", "Leads and people it markets to."),
    ("Website visitors", "People who visit its websites."),
    ("Employees", "Its staff, past and present."),
    ("Job applicants", "People who apply to work there."),
    (
        "Contractors",
        "Freelancers and contractors who work for it.",
    ),
    (
        "Business contacts",
        "People at its suppliers, partners and business customers.",
    ),
    ("Patients", "People it gives care or health services to."),
    ("Students", "People it teaches."),
    ("Children", "People under 16."),
    ("Members of the public", "Anyone else."),
];

/// `isRecordPeople`.
pub fn is_record_people(value: &str) -> bool {
    RECORD_PEOPLE.iter().any(|(people, _)| *people == value)
}

/// The fields of a store's record people answer for (`RecordField`), each named by its
/// `DataStore` column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub enum RecordField {
    /// Why the store holds the data.
    #[serde(rename = "purpose")]
    Purpose,
    /// How long it keeps it.
    #[serde(rename = "retention")]
    Retention,
    /// One of Article 6's six.
    #[serde(rename = "legalBasis")]
    LegalBasis,
    /// The people it is about.
    #[serde(rename = "dataSubjects")]
    People,
}

/// `RECORD_FIELDS`: in the order the record and the walk-through read them.
pub const RECORD_FIELDS: [RecordField; 4] = [
    RecordField::Purpose,
    RecordField::Retention,
    RecordField::LegalBasis,
    RecordField::People,
];

impl RecordField {
    /// Its column, as the API names it.
    pub fn column(self) -> &'static str {
        match self {
            Self::Purpose => "purpose",
            Self::Retention => "retention",
            Self::LegalBasis => "legalBasis",
            Self::People => "dataSubjects",
        }
    }

    /// `isRecordField`: the field a request names.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let named = value.and_then(Value::as_str)?;
        RECORD_FIELDS
            .into_iter()
            .find(|field| field.column() == named)
    }
}

/// The longest purpose the record keeps (`RECORD_PURPOSE_MAX_LENGTH`): its column's length.
pub const RECORD_PURPOSE_MAX_LENGTH: usize = 500;
/// The longest retention the record keeps (`RECORD_RETENTION_MAX_LENGTH`).
pub const RECORD_RETENTION_MAX_LENGTH: usize = 100;

/// Where a field of a store's record stands (`RecordFieldStatus`), read from the store's column
/// and its drafts ([`record_field_status`]). Sent by the API: never rename one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RecordFieldStatus {
    /// Nothing yet: no person wrote it, and no draft is waiting.
    Empty,
    /// OneUptime AI's draft, waiting for a person.
    Drafted,
    /// A person confirmed OneUptime AI's draft.
    Confirmed,
    /// A confirmed draft, a fact it rests on has changed since, and OneUptime AI's new draft
    /// waits beside it for a person to take or leave.
    ChangeProposed,
    /// A person's own words: never redrafted.
    Written,
    /// Worked out by plain code: a telemetry store's retention, and what OneUptime declares of
    /// the stores it keeps for the project's security.
    FilledIn,
}

/// `isRecordFieldToReview`: whether a field waits for a person - a draft to confirm, or a change
/// to take or leave.
pub fn is_record_field_to_review(status: RecordFieldStatus) -> bool {
    matches!(
        status,
        RecordFieldStatus::Drafted | RecordFieldStatus::ChangeProposed
    )
}

/// What a field holds (`RecordFieldValue`): a sentence, a legal basis, or the people it is
/// about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum RecordFieldValue {
    /// A sentence, or a legal basis.
    Text(String),
    /// The people it is about, in the record's order.
    People(Vec<String>),
}

impl RecordFieldValue {
    /// `isRecordFieldValueEmpty`.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Text(text) => js_trim(text).is_empty(),
            Self::People(people) => people.is_empty(),
        }
    }

    /// The value as the column keeps it.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Text(text) => Value::String(text.clone()),
            Self::People(people) => json!(people),
        }
    }

    /// The text it is, if it is one.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            Self::People(_) => None,
        }
    }

    /// `getRecordValueText`: a value as one line of English - a fact OneUptime AI reads.
    pub fn to_text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::People(people) => people.join(", "),
        }
    }

    /// `getRecordValueHash`: a value in sixty-four hex digits - what a confirmation keeps, so a
    /// value a person changed after confirming it reads as their own.
    pub fn hash(&self) -> String {
        let stable = match self {
            Self::People(people) => {
                let mut sorted = people.clone();
                sorted.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                json!(sorted)
            }
            Self::Text(text) => Value::String(js_trim(&collapse_white_space(text)).to_string()),
        };
        sha256_hex(&data_of(&stable).to_stable_text())
    }
}

/// `value.replace(/\s+/g, " ")`.
fn collapse_white_space(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for c in text.chars() {
        if is_js_white_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

/// `readRecordFieldValue`: a field's value as the store's column holds it, read - `""` or `[]`
/// for none. A legal basis no build of OneUptime wrote, and a category of people it does not
/// know, read as none.
pub fn read_record_field_value(field: RecordField, value: Option<&Value>) -> RecordFieldValue {
    match field {
        RecordField::People => {
            let held: Vec<&str> = value
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            RecordFieldValue::People(
                RECORD_PEOPLE
                    .iter()
                    .map(|(people, _)| *people)
                    .filter(|people| held.contains(people))
                    .map(str::to_string)
                    .collect(),
            )
        }
        RecordField::LegalBasis => RecordFieldValue::Text(
            value
                .and_then(Value::as_str)
                .filter(|basis| is_record_legal_basis(basis))
                .unwrap_or_default()
                .to_string(),
        ),
        RecordField::Purpose | RecordField::Retention => RecordFieldValue::Text(
            value
                .and_then(Value::as_str)
                .map(|text| js_trim(text).to_string())
                .unwrap_or_default(),
        ),
    }
}

/// An empty value of `field`: `""`, or `[]` for the people it is about.
pub fn empty_value(field: RecordField) -> RecordFieldValue {
    match field {
        RecordField::People => RecordFieldValue::People(Vec::new()),
        _ => RecordFieldValue::Text(String::new()),
    }
}

// ---------------------------------------------------------------------------------------------
// The drafts a store keeps (`DataStore.recordDrafts`)
// ---------------------------------------------------------------------------------------------

/// OneUptime AI's draft of one field (`RecordFieldDraft`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordFieldDraft {
    /// What it drafted.
    pub value: RecordFieldValue,
    /// Why, in one sentence: the drafted legal basis and people say it.
    pub reason: String,
    /// The keys of the facts it rests on.
    pub fact_keys: Vec<String>,
    /// What those facts said when it was drafted ([`facts_hash`]).
    pub facts_hash: String,
    /// ISO 8601.
    pub drafted_at: String,
    /// The language its words are in (`en`, `de`).
    pub language: String,
}

/// How a person confirmed a draft into the record (`RecordFieldConfirmation`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordFieldConfirmation {
    /// The value a person confirmed ([`RecordFieldValue::hash`]).
    pub value_hash: String,
    /// The facts the confirmed draft rested on, and what they said then.
    pub fact_keys: Vec<String>,
    /// Their hash.
    pub facts_hash: String,
    /// Those facts as they were: what Review Drafts sets beside them when one changed.
    pub facts: Vec<Value>,
    /// ISO 8601.
    pub confirmed_at: String,
    /// Who confirmed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed_by_user_id: Option<String>,
}

/// One field's drafts (`RecordFieldState`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RecordFieldState {
    /// OneUptime AI's draft of a field nobody confirmed or wrote.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<RecordFieldDraft>,
    /// How a person confirmed a draft into the record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<RecordFieldConfirmation>,
    /// A new draft for a confirmed field whose facts changed, waiting beside it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposed: Option<RecordFieldDraft>,
}

impl RecordFieldState {
    fn holds_anything(&self) -> bool {
        self.draft.is_some() || self.confirmed.is_some() || self.proposed.is_some()
    }
}

/// `STORE_RECORD_DRAFTS_VERSION`.
pub const STORE_RECORD_DRAFTS_VERSION: i64 = 1;

/// The drafts a store keeps (`StoreRecordDrafts`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreRecordDrafts {
    /// [`STORE_RECORD_DRAFTS_VERSION`].
    pub version: i64,
    /// The facts the latest drafts were written from.
    pub facts: Vec<Value>,
    /// Each field's drafts, by its column.
    pub fields: BTreeMap<RecordField, RecordFieldState>,
    /// What the latest drafts were written from, hashed: a read with the same input asks
    /// nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_hash: Option<String>,
    /// When they were drafted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drafted_at: Option<String>,
}

impl Default for StoreRecordDrafts {
    /// `emptyStoreRecordDrafts`.
    fn default() -> Self {
        Self {
            version: STORE_RECORD_DRAFTS_VERSION,
            facts: Vec::new(),
            fields: BTreeMap::new(),
            input_hash: None,
            drafted_at: None,
        }
    }
}

impl StoreRecordDrafts {
    /// `toStoreRecordDraftsJson`: the drafts as JSON, for the column - each field under its
    /// column's name.
    pub fn to_value(&self) -> Value {
        let mut fields = Map::new();
        for (field, state) in &self.fields {
            fields.insert(
                field.column().to_string(),
                serde_json::to_value(state).unwrap_or(Value::Null),
            );
        }
        let mut drafts = Map::new();
        drafts.insert("version".to_string(), json!(self.version));
        drafts.insert("facts".to_string(), Value::Array(self.facts.clone()));
        drafts.insert("fields".to_string(), Value::Object(fields));
        if let Some(hash) = &self.input_hash {
            drafts.insert("inputHash".to_string(), Value::String(hash.clone()));
        }
        if let Some(at) = &self.drafted_at {
            drafts.insert("draftedAt".to_string(), Value::String(at.clone()));
        }
        Value::Object(drafts)
    }

    /// One field's drafts, or none.
    pub fn field(&self, field: RecordField) -> Option<&RecordFieldState> {
        self.fields.get(&field)
    }
}

/// `readText`: a string held to `max_length` UTF-16 code units; `""` for anything else.
fn read_text(value: Option<&Value>, max_length: usize) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| utf16_prefix(text, max_length).to_string())
        .unwrap_or_default()
}

/// `readText(...) || undefined`.
fn read_optional_text(value: Option<&Value>, max_length: usize) -> Option<String> {
    Some(read_text(value, max_length)).filter(|text| !text.is_empty())
}

/// `readKeys`: the non-empty strings of a list, at most 40.
fn read_keys(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|keys| {
            keys.iter()
                .filter_map(Value::as_str)
                .filter(|key| !key.is_empty())
                .take(40)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// `readDraft`.
fn read_draft(field: RecordField, value: Option<&Value>) -> Option<RecordFieldDraft> {
    let kept = value?.as_object()?;
    let draft_value = read_record_field_value(field, kept.get("value"));
    if draft_value.is_empty() {
        return None;
    }
    Some(RecordFieldDraft {
        value: draft_value,
        reason: read_text(kept.get("reason"), 600),
        fact_keys: read_keys(kept.get("factKeys")),
        facts_hash: read_text(kept.get("factsHash"), 64),
        drafted_at: read_text(kept.get("draftedAt"), 40),
        language: read_optional_text(kept.get("language"), 20).unwrap_or_else(|| "en".to_string()),
    })
}

/// `readConfirmation`.
fn read_confirmation(value: Option<&Value>) -> Option<RecordFieldConfirmation> {
    let kept = value?.as_object()?;
    kept.get("valueHash")?.as_str()?;
    Some(RecordFieldConfirmation {
        value_hash: read_text(kept.get("valueHash"), 64),
        fact_keys: read_keys(kept.get("factKeys")),
        facts_hash: read_text(kept.get("factsHash"), 64),
        facts: read_compliance_facts(kept.get("facts")),
        confirmed_at: read_text(kept.get("confirmedAt"), 40),
        confirmed_by_user_id: read_optional_text(kept.get("confirmedByUserId"), 40),
    })
}

/// `readStoreRecordDrafts`: the drafts a store keeps, read - what this build cannot read is left
/// out, never guessed at, and nothing at all reads as no drafts.
pub fn read_store_record_drafts(value: Option<&Value>) -> StoreRecordDrafts {
    let Some(kept) = value.and_then(Value::as_object) else {
        return StoreRecordDrafts::default();
    };
    let mut fields = BTreeMap::new();
    let kept_fields = kept.get("fields").and_then(Value::as_object);
    for field in RECORD_FIELDS {
        let Some(state) = kept_fields
            .and_then(|fields| fields.get(field.column()))
            .and_then(Value::as_object)
        else {
            continue;
        };
        let read = RecordFieldState {
            draft: read_draft(field, state.get("draft")),
            confirmed: read_confirmation(state.get("confirmed")),
            proposed: read_draft(field, state.get("proposed")),
        };
        if read.holds_anything() {
            fields.insert(field, read);
        }
    }
    StoreRecordDrafts {
        version: STORE_RECORD_DRAFTS_VERSION,
        facts: read_compliance_facts(kept.get("facts")),
        fields,
        input_hash: read_optional_text(kept.get("inputHash"), 64),
        drafted_at: read_optional_text(kept.get("draftedAt"), 40),
    }
}

// ---------------------------------------------------------------------------------------------
// Where a field stands, and what OneUptime AI may do with it
// ---------------------------------------------------------------------------------------------

/// `getRecordFieldStatus`: a field's standing, from the store's column, its drafts and whether
/// plain code fills it in - a value in the column is a person's: Confirmed when it is the draft
/// they confirmed (ChangeProposed while a new draft waits beside it), Written otherwise; an empty
/// column is filled in by plain code where that applies, else Drafted while OneUptime AI's draft
/// waits, else Empty.
pub fn record_field_status(
    value: &RecordFieldValue,
    state: Option<&RecordFieldState>,
    is_filled_in: bool,
) -> RecordFieldStatus {
    if !value.is_empty() {
        let confirmed = state.and_then(|state| state.confirmed.as_ref());
        if confirmed.is_some_and(|confirmed| confirmed.value_hash == value.hash()) {
            return if state.is_some_and(|state| state.proposed.is_some()) {
                RecordFieldStatus::ChangeProposed
            } else {
                RecordFieldStatus::Confirmed
            };
        }
        return RecordFieldStatus::Written;
    }
    if is_filled_in {
        return RecordFieldStatus::FilledIn;
    }
    if state.is_some_and(|state| state.draft.is_some()) {
        RecordFieldStatus::Drafted
    } else {
        RecordFieldStatus::Empty
    }
}

/// What OneUptime AI does with one field when it drafts a store's record
/// (`RecordFieldDraftAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordFieldDraftAction {
    /// Draft it: nothing stands there yet, or its draft's facts changed.
    Draft,
    /// Draft a change beside the confirmed value: a fact it rests on changed.
    Propose,
    /// Leave it as it is.
    Leave,
}

/// `getRecordFieldDraftAction`: what OneUptime AI may do with a field, given the facts it would
/// draft from now. Never anything with a person's words or with what plain code fills in; a
/// draft nobody confirmed is drafted again when what it was drafted from changed; a confirmed
/// one is proposed again only when a fact it rests on changed - and, once proposed, again only
/// when one changed since the proposal. `force` - a person pressed Draft Again - drafts again
/// what no person confirmed, whatever changed.
pub fn record_field_draft_action(
    status: RecordFieldStatus,
    state: Option<&RecordFieldState>,
    facts: &[Value],
    previous_input_hash: Option<&str>,
    input_hash: &str,
    force: bool,
) -> RecordFieldDraftAction {
    match status {
        RecordFieldStatus::Written | RecordFieldStatus::FilledIn => RecordFieldDraftAction::Leave,
        RecordFieldStatus::Empty => RecordFieldDraftAction::Draft,
        RecordFieldStatus::Drafted => {
            if force || previous_input_hash != Some(input_hash) {
                RecordFieldDraftAction::Draft
            } else {
                RecordFieldDraftAction::Leave
            }
        }
        RecordFieldStatus::Confirmed => match state.and_then(|state| state.confirmed.as_ref()) {
            Some(confirmed) if facts_hash(facts, &confirmed.fact_keys) != confirmed.facts_hash => {
                RecordFieldDraftAction::Propose
            }
            _ => RecordFieldDraftAction::Leave,
        },
        RecordFieldStatus::ChangeProposed => {
            match state.and_then(|state| state.proposed.as_ref()) {
                Some(proposed) if facts_hash(facts, &proposed.fact_keys) != proposed.facts_hash => {
                    RecordFieldDraftAction::Propose
                }
                _ => RecordFieldDraftAction::Leave,
            }
        }
    }
}

/// `getChangedFactKeys`: the keys of the facts a confirmed field rests on whose words changed
/// since it was confirmed - what Review Drafts says changed beside a proposal. A key the facts
/// no longer hold is one of them.
pub fn changed_fact_keys(previous: &[Value], current: &[Value], keys: &[String]) -> Vec<String> {
    keys.iter()
        .filter(|key| {
            let one = [(*key).clone()];
            facts_hash(previous, &one) != facts_hash(current, &one)
        })
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------------------------
// What a person does with a field
// ---------------------------------------------------------------------------------------------

/// What a person's press does to a field (`RecordFieldAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordFieldAction {
    /// Put OneUptime AI's draft into the record, as it is.
    Confirm,
    /// Put a person's own words into the record.
    Write,
    /// Take the change OneUptime AI proposed for a confirmed field.
    UseProposal,
    /// Keep the confirmed value, and drop the change proposed for it.
    KeepConfirmed,
}

impl RecordFieldAction {
    /// `isRecordFieldAction`: the action a request names.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        match value.and_then(Value::as_str)? {
            "Confirm" => Some(Self::Confirm),
            "Write" => Some(Self::Write),
            "UseProposal" => Some(Self::UseProposal),
            "KeepConfirmed" => Some(Self::KeepConfirmed),
            _ => None,
        }
    }
}

/// `RECORD_DRAFT_GONE_MESSAGE`.
pub const RECORD_DRAFT_GONE_MESSAGE: &str = "This draft changed or was confirmed since you opened it, so nothing was done. Look at the field again.";
/// `RECORD_NO_PROPOSAL_MESSAGE`.
pub const RECORD_NO_PROPOSAL_MESSAGE: &str = "There is no change waiting for this field any more, so nothing was done. Look at the field again.";
/// `RECORD_VALUE_TOO_LONG_MESSAGE`.
pub const RECORD_VALUE_TOO_LONG_MESSAGE: &str =
    "This is longer than the record keeps. Shorten it, then save it again.";
/// `RECORD_VALUE_NOT_ALLOWED_MESSAGE`.
pub const RECORD_VALUE_NOT_ALLOWED_MESSAGE: &str =
    "Pick one of the listed values, then save it again.";

/// What a press did (`RecordFieldActionResult`): the store's new column value, if it changes,
/// and its new drafts - or why it cannot be done, in a sentence a person reads.
#[derive(Debug, Clone, PartialEq)]
pub enum RecordFieldActionResult {
    /// Done.
    Done {
        /// The column's new value: `None` when it does not change, `Some(None)` to empty it.
        value: Option<Option<RecordFieldValue>>,
        /// The store's drafts now.
        drafts: StoreRecordDrafts,
    },
    /// Refused, in words.
    Refused(&'static str),
}

/// `withField`: the drafts with `field`'s state, or without it.
fn with_field(
    drafts: &StoreRecordDrafts,
    field: RecordField,
    state: Option<RecordFieldState>,
) -> StoreRecordDrafts {
    let mut changed = drafts.clone();
    match state.filter(RecordFieldState::holds_anything) {
        Some(state) => {
            changed.fields.insert(field, state);
        }
        None => {
            changed.fields.remove(&field);
        }
    }
    changed
}

/// `readWrittenRecordValue`: a value a person wrote, checked - a sentence within its column's
/// length, a legal basis of the six, people of the listed categories. `Ok(None)` empties the
/// field.
pub fn read_written_record_value(
    field: RecordField,
    value: Option<&Value>,
) -> Result<Option<RecordFieldValue>, &'static str> {
    let value = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(value) => value,
    };
    if field == RecordField::People {
        let Some(items) = value.as_array() else {
            return Err(RECORD_VALUE_NOT_ALLOWED_MESSAGE);
        };
        if !items
            .iter()
            .all(|item| item.as_str().is_some_and(is_record_people))
        {
            return Err(RECORD_VALUE_NOT_ALLOWED_MESSAGE);
        }
        let people = read_record_field_value(field, Some(value));
        return Ok(Some(people).filter(|people| !people.is_empty()));
    }
    let Some(written) = value.as_str() else {
        return Err(RECORD_VALUE_NOT_ALLOWED_MESSAGE);
    };
    let written = js_trim(written);
    if written.is_empty() {
        return Ok(None);
    }
    if field == RecordField::LegalBasis {
        return if is_record_legal_basis(written) {
            Ok(Some(RecordFieldValue::Text(written.to_string())))
        } else {
            Err(RECORD_VALUE_NOT_ALLOWED_MESSAGE)
        };
    }
    let max_length = if field == RecordField::Purpose {
        RECORD_PURPOSE_MAX_LENGTH
    } else {
        RECORD_RETENTION_MAX_LENGTH
    };
    // `Array.from(written).length`: in characters, as the column counts them.
    if written.chars().count() > max_length {
        Err(RECORD_VALUE_TOO_LONG_MESSAGE)
    } else {
        Ok(Some(RecordFieldValue::Text(written.to_string())))
    }
}

/// What one press asks of a field (the input of [`apply_record_field_action`]).
#[derive(Debug, Clone, Copy)]
pub struct RecordFieldPress<'a> {
    /// The field.
    pub field: RecordField,
    /// What the person pressed.
    pub action: RecordFieldAction,
    /// The field's value in the record now.
    pub value: &'a RecordFieldValue,
    /// The store's drafts now.
    pub drafts: &'a StoreRecordDrafts,
    /// The facts as they are now, for KeepConfirmed.
    pub facts: &'a [Value],
    /// The draft the person was shown, by when it was drafted.
    pub shown_drafted_at: Option<&'a str>,
    /// A person's own words, for Write.
    pub written: Option<&'a Value>,
    /// Who pressed.
    pub user_id: Option<&'a str>,
    /// Now.
    pub now: DateTime<Utc>,
}

/// `toISOString`.
pub fn iso_instant(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The confirmation of `draft`, as `press` makes it.
fn confirmation_of(draft: &RecordFieldDraft, press: &RecordFieldPress<'_>) -> RecordFieldState {
    RecordFieldState {
        confirmed: Some(RecordFieldConfirmation {
            value_hash: draft.value.hash(),
            fact_keys: draft.fact_keys.clone(),
            facts_hash: draft.facts_hash.clone(),
            facts: facts_of(&press.drafts.facts, &draft.fact_keys),
            confirmed_at: iso_instant(press.now),
            confirmed_by_user_id: press.user_id.map(str::to_string),
        }),
        ..RecordFieldState::default()
    }
}

/// `applyRecordFieldAction`: what a person's press does to one field of a store's record.
///
/// - Confirm puts the waiting draft into the record - only the draft the person was shown (its
///   `draftedAt`), so one drafted again since is not confirmed unseen - and keeps what it rests
///   on, for a change to be proposed when one of those facts changes;
/// - Write puts the person's own words in: never redrafted from then on;
/// - UseProposal takes the proposed change, as Confirm takes a draft;
/// - KeepConfirmed keeps the confirmed value and drops the proposal: the person read the changed
///   facts, so the value now rests on them as they are, and is proposed again only when they
///   change again.
pub fn apply_record_field_action(press: &RecordFieldPress<'_>) -> RecordFieldActionResult {
    let state = press.drafts.field(press.field).cloned().unwrap_or_default();
    let status = record_field_status(press.value, Some(&state), false);
    let shown_other = |drafted_at: &str| {
        press
            .shown_drafted_at
            .is_some_and(|shown| shown != drafted_at)
    };
    match press.action {
        RecordFieldAction::Confirm => match &state.draft {
            Some(draft)
                if status == RecordFieldStatus::Drafted && !shown_other(&draft.drafted_at) =>
            {
                RecordFieldActionResult::Done {
                    value: Some(Some(draft.value.clone())),
                    drafts: with_field(
                        press.drafts,
                        press.field,
                        Some(confirmation_of(draft, press)),
                    ),
                }
            }
            _ => RecordFieldActionResult::Refused(RECORD_DRAFT_GONE_MESSAGE),
        },
        RecordFieldAction::UseProposal => match &state.proposed {
            Some(proposed)
                if status == RecordFieldStatus::ChangeProposed
                    && !shown_other(&proposed.drafted_at) =>
            {
                RecordFieldActionResult::Done {
                    value: Some(Some(proposed.value.clone())),
                    drafts: with_field(
                        press.drafts,
                        press.field,
                        Some(confirmation_of(proposed, press)),
                    ),
                }
            }
            _ => RecordFieldActionResult::Refused(RECORD_NO_PROPOSAL_MESSAGE),
        },
        RecordFieldAction::KeepConfirmed => match &state.confirmed {
            Some(confirmed) if status == RecordFieldStatus::ChangeProposed => {
                let kept = RecordFieldState {
                    confirmed: Some(RecordFieldConfirmation {
                        facts_hash: facts_hash(press.facts, &confirmed.fact_keys),
                        facts: facts_of(press.facts, &confirmed.fact_keys),
                        confirmed_at: iso_instant(press.now),
                        confirmed_by_user_id: press.user_id.map(str::to_string),
                        ..confirmed.clone()
                    }),
                    ..RecordFieldState::default()
                };
                RecordFieldActionResult::Done {
                    value: None,
                    drafts: with_field(press.drafts, press.field, Some(kept)),
                }
            }
            _ => RecordFieldActionResult::Refused(RECORD_NO_PROPOSAL_MESSAGE),
        },
        RecordFieldAction::Write => match read_written_record_value(press.field, press.written) {
            // A person's own words: nothing of OneUptime AI's stays beside them. Emptied, the
            // field is left for OneUptime AI to draft again.
            Ok(value) => RecordFieldActionResult::Done {
                value: Some(value),
                drafts: with_field(press.drafts, press.field, None),
            },
            Err(refusal) => RecordFieldActionResult::Refused(refusal),
        },
    }
}

// ---------------------------------------------------------------------------------------------
// Recipients and transfers, by plain code
// ---------------------------------------------------------------------------------------------

/// Who receives a store's data (`RecordRecipientKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RecordRecipientKind {
    /// A host outside the project that a service using the store calls.
    ExternalHost,
    /// An AI provider the store's data, or a service using it, is sent to.
    AiProvider,
    /// Another store that holds a copy of its data.
    Copy,
}

impl RecordRecipientKind {
    /// Its place in the record: outside hosts, then AI providers, then copies.
    fn order(self) -> u8 {
        match self {
            Self::ExternalHost => 0,
            Self::AiProvider => 1,
            Self::Copy => 2,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::ExternalHost => "ExternalHost",
            Self::AiProvider => "AiProvider",
            Self::Copy => "Copy",
        }
    }
}

/// One who receives a store's data (`RecordRecipient`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordRecipient {
    /// What it is.
    pub kind: RecordRecipientKind,
    /// The host, the provider, or the other store's name.
    pub name: String,
    /// The services through which it receives the data, by name.
    pub via: Vec<String>,
    /// The other store, for a copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_store_id: Option<String>,
}

/// What the recipients are worked out from (`RecordFlowInput`): the store's flows, as Data Flows
/// lists them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordFlowInput {
    /// `DataSecurityFlow`'s kind: Uses, External Host, AI Provider, Copy.
    pub kind: String,
    /// Its source store.
    pub source_data_store_id: Option<String>,
    /// Its destination store.
    pub destination_data_store_id: Option<String>,
    /// The service it goes through.
    pub service_id: Option<String>,
    /// Where it goes.
    pub destination: Option<String>,
}

/// The store a record's recipients and transfers are worked out for (`RecordStoreInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordStoreInput {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its region.
    pub region: Option<String>,
    /// The regions its cloud copies it to.
    pub replication_regions: Vec<String>,
    /// The countries the people its data is about are in.
    pub subject_countries: Vec<String>,
}

/// The kinds of `DataSecurityFlow`'s flows, as they are stored (`RECORD_FLOW_KINDS`).
pub mod flow_kind {
    /// A service uses the store.
    pub const USES: &str = "Uses";
    /// The store's data, or a service using it, goes to an AI provider.
    pub const AI_PROVIDER: &str = "AI Provider";
    /// A service using the store calls a host outside the project.
    pub const EXTERNAL_HOST: &str = "External Host";
    /// Another store holds a copy of its data.
    pub const COPY: &str = "Copy";
}

/// The most recipients one store's record lists (`MAX_RECORD_RECIPIENTS`).
pub const MAX_RECORD_RECIPIENTS: usize = 30;

fn lower(id: Option<&str>) -> String {
    id.unwrap_or_default().to_lowercase()
}

/// `getRecordRecipients`: who receives a store's data, from its flows (Article 30(1)(d)) - each
/// host outside the project a service using the store calls, each AI provider the store's own
/// data is sent to or a service using it sends calls to, and each other store holding a copy of
/// its data. The services a store's data reaches inside the project are not recipients: they are
/// the project's own. Sorted by kind, then name.
pub fn record_recipients(
    store: &RecordStoreInput,
    flows: &[RecordFlowInput],
    store_names: &HashMap<String, String>,
    service_names: &HashMap<String, String>,
) -> Vec<RecordRecipient> {
    let store_id = store.id.to_lowercase();
    let services_using: HashSet<String> = flows
        .iter()
        .filter(|flow| {
            flow.kind == flow_kind::USES && lower(flow.source_data_store_id.as_deref()) == store_id
        })
        .filter_map(|flow| flow.service_id.as_deref().filter(|id| !id.is_empty()))
        .map(str::to_lowercase)
        .collect();
    let mut order: Vec<String> = Vec::new();
    let mut by_key: HashMap<String, RecordRecipient> = HashMap::new();
    let mut add = |kind: RecordRecipientKind,
                   name: &str,
                   via: Option<&String>,
                   data_store_id: Option<String>| {
        let trimmed = js_trim(name);
        if trimmed.is_empty() {
            return;
        }
        let key = format!("{}:{}", kind.as_str(), trimmed.to_lowercase());
        let recipient = by_key.entry(key.clone()).or_insert_with(|| {
            order.push(key);
            RecordRecipient {
                kind,
                name: trimmed.to_string(),
                via: Vec::new(),
                data_store_id: data_store_id.filter(|id| !id.is_empty()),
            }
        });
        if let Some(via) = via {
            if !recipient.via.contains(via) {
                recipient.via.push(via.clone());
            }
        }
    };
    for flow in flows {
        let service_id = lower(flow.service_id.as_deref());
        let via = if service_id.is_empty() {
            None
        } else {
            service_names.get(&service_id)
        };
        let destination = flow.destination.as_deref().unwrap_or_default();
        let from_store = lower(flow.source_data_store_id.as_deref()) == store_id;
        let through_user = !service_id.is_empty() && services_using.contains(&service_id);
        if flow.kind == flow_kind::EXTERNAL_HOST && through_user {
            add(RecordRecipientKind::ExternalHost, destination, via, None);
        } else if flow.kind == flow_kind::AI_PROVIDER && (from_store || through_user) {
            add(RecordRecipientKind::AiProvider, destination, via, None);
        } else if flow.kind == flow_kind::COPY && from_store {
            if let Some(other) = flow
                .destination_data_store_id
                .as_deref()
                .filter(|id| !id.is_empty())
            {
                let other = other.to_lowercase();
                let name = store_names.get(&other).cloned().unwrap_or_default();
                add(RecordRecipientKind::Copy, &name, None, Some(other));
            }
        }
    }
    let mut recipients: Vec<RecordRecipient> = order
        .into_iter()
        .filter_map(|key| by_key.remove(&key))
        .collect();
    recipients.sort_by(|a, b| {
        a.kind
            .order()
            .cmp(&b.kind.order())
            .then_with(|| locale_compare(&a.name, &b.name))
    });
    recipients.truncate(MAX_RECORD_RECIPIENTS);
    recipients
}

/// How a store's data reaches another country (`RecordTransferRoute`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RecordTransferRoute {
    /// The store itself is kept there.
    Store,
    /// Its cloud copies it to a region there.
    Replication,
    /// Another store, which holds a copy of its data, is kept there.
    Copy,
}

impl RecordTransferRoute {
    fn as_str(self) -> &'static str {
        match self {
            Self::Store => "Store",
            Self::Replication => "Replication",
            Self::Copy => "Copy",
        }
    }
}

/// One way a store's data leaves its people's countries (`RecordTransfer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordTransfer {
    /// How.
    pub route: RecordTransferRoute,
    /// The countries the data's people are in that it leaves, ISO 3166-1 alpha-2.
    pub from_countries: Vec<String>,
    /// Where it goes: its country (`null` for a multi-region area).
    pub to_country: Option<&'static str>,
    /// And the region.
    pub to_region: String,
    /// Whether it leaves the European Economic Area for a country outside it.
    pub leaves_eea: bool,
    /// The other store, for a copy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_store_name: Option<String>,
}

/// Why transfers could not be worked out (`RecordTransfersUnknownReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RecordTransfersUnknownReason {
    /// No data type the store holds says which country its people are in.
    NoSubjectCountries,
    /// The store's region is not one OneUptime knows the country of.
    UnknownRegion,
}

/// A store's transfers (`RecordTransfers`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordTransfers {
    /// Where its data goes outside its people's countries.
    pub transfers: Vec<RecordTransfer>,
    /// Why transfers could not be worked out, when they could not.
    pub unknown_because: Option<RecordTransfersUnknownReason>,
}

/// Whether data about a person in `from` kept in `to` leaves their country (`leaves`): never
/// inside the European Economic Area, where it moves freely; otherwise whenever the countries
/// differ. A multi-region area inside the EEA keeps EEA people's data inside it.
fn leaves(from: &str, to: &CloudRegionLocation) -> bool {
    if is_eea_country(Some(from)) && to.is_in_eea {
        return false;
    }
    to.country.is_none_or(|country| country != from)
}

/// Another store that holds a copy of a store's data: its name, and its region.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordCopy {
    /// Its name; `""` when it is not known.
    pub name: String,
    /// Its region.
    pub region: Option<String>,
}

/// `getRecordTransfers`: where a store's data goes outside the countries its people are in
/// (Article 30(1)(e)), by plain code - the store's own region, each region its cloud copies it
/// to, and each other store holding a copy, each against the countries its data is about. Leaving
/// the EEA for a country outside it is marked: that is where GDPR's transfer rules apply. Where
/// the countries its people are in are not known, nothing is guessed: the record says why.
pub fn record_transfers(store: &RecordStoreInput, copies: &[RecordCopy]) -> RecordTransfers {
    let mut subjects: Vec<String> = store
        .subject_countries
        .iter()
        .map(|country| country.to_uppercase())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    subjects.sort();
    if subjects.is_empty() {
        return RecordTransfers {
            transfers: Vec::new(),
            unknown_because: Some(RecordTransfersUnknownReason::NoSubjectCountries),
        };
    }
    let own = cloud_region_location(store.region.as_deref());
    let mut transfers: Vec<RecordTransfer> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut check = |route: RecordTransferRoute, region: Option<&str>, copy_store_name: &str| {
        let Some(location) = cloud_region_location(region) else {
            return;
        };
        let from: Vec<String> = subjects
            .iter()
            .filter(|country| leaves(country, &location))
            .cloned()
            .collect();
        if from.is_empty() {
            return;
        }
        let key = format!("{}:{}:{copy_store_name}", route.as_str(), location.region);
        if !seen.insert(key) {
            return;
        }
        transfers.push(RecordTransfer {
            route,
            leaves_eea: from.iter().any(|country| is_eea_country(Some(country)))
                && !location.is_in_eea,
            from_countries: from,
            to_country: location.country,
            to_region: location.region,
            copy_store_name: Some(copy_store_name.to_string()).filter(|name| !name.is_empty()),
        });
    };
    check(RecordTransferRoute::Store, store.region.as_deref(), "");
    for region in &store.replication_regions {
        check(RecordTransferRoute::Replication, Some(region), "");
    }
    for copy in copies {
        check(
            RecordTransferRoute::Copy,
            copy.region.as_deref(),
            &copy.name,
        );
    }
    // Nothing leaves only where the store's own place is known.
    let unknown_because = (transfers.is_empty() && own.is_none())
        .then_some(RecordTransfersUnknownReason::UnknownRegion);
    RecordTransfers {
        transfers,
        unknown_because,
    }
}

/// Why OneUptime AI drafted nothing for a store (`RecordDraftSkip`), as the API sends it: never
/// rename one.
pub mod draft_skip {
    /// The store holds no personal data: it is not in the record.
    pub const NOT_PERSONAL_DATA: &str = "not-personal-data";
    /// OneUptime declares the store and fills in its record itself (#10398).
    pub const DECLARED: &str = "declared";
    /// Every field is a person's, filled in by OneUptime, or up to date.
    pub const NOTHING_TO_DRAFT: &str = "nothing-to-draft";
    /// OneUptime AI's answer could not be read, or none of it held to its facts.
    pub const NOTHING_HELD: &str = "nothing-held";
    /// No LLM provider is set up for the project.
    pub const NO_LLM_PROVIDER: &str = "no-llm-provider";
    /// The project has no AI credits left.
    pub const NO_AI_CREDITS: &str = "no-ai-credits";
    /// The project reached its AI limit for today.
    pub const AI_DAILY_LIMIT_REACHED: &str = "ai-daily-limit-reached";
    /// OneUptime AI could not draft it.
    pub const FAILED: &str = "failed";
}

/// What a store's record says of one field, as the API sends it (`RecordFieldView`): the value in
/// the record (a person's, or what plain code fills in), where it stands, and what waits for a
/// person.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordFieldView {
    /// The field.
    pub field: RecordField,
    /// Where it stands.
    pub status: RecordFieldStatus,
    /// The value the record says: a person's, what plain code fills in, or `""` / `[]`.
    pub value: RecordFieldValue,
    /// OneUptime AI's draft, while the field is Drafted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<RecordFieldDraft>,
    /// OneUptime AI's proposed change, while the field is ChangeProposed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposed: Option<RecordFieldDraft>,
    /// The keys of the facts that changed under a confirmed field, beside a proposal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_fact_keys: Option<Vec<String>>,
    /// Those facts as they were when the value was confirmed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_facts: Option<Vec<Value>>,
}

/// A country's English name, for the exports and prompts (`getCountryNameInEnglish`).
pub fn country_name_in_english(country: Option<&str>) -> String {
    let Some(code) = country.filter(|s| !s.is_empty()) else {
        return "the European Economic Area".to_string();
    };
    let upper = code.to_uppercase();
    let name = match upper.as_str() {
        "AE" => "United Arab Emirates",
        "AR" => "Argentina",
        "AT" => "Austria",
        "AU" => "Australia",
        "BE" => "Belgium",
        "BG" => "Bulgaria",
        "BH" => "Bahrain",
        "BR" => "Brazil",
        "CA" => "Canada",
        "CH" => "Switzerland",
        "CL" => "Chile",
        "CN" => "China",
        "CO" => "Colombia",
        "CY" => "Cyprus",
        "CZ" => "Czechia",
        "DE" => "Germany",
        "DK" => "Denmark",
        "EE" => "Estonia",
        "ES" => "Spain",
        "FI" => "Finland",
        "FR" => "France",
        "GB" => "United Kingdom",
        "GR" => "Greece",
        "HK" => "Hong Kong SAR China",
        "HR" => "Croatia",
        "HU" => "Hungary",
        "ID" => "Indonesia",
        "IE" => "Ireland",
        "IL" => "Israel",
        "IN" => "India",
        "IS" => "Iceland",
        "IT" => "Italy",
        "JP" => "Japan",
        "KR" => "South Korea",
        "LI" => "Liechtenstein",
        "LT" => "Lithuania",
        "LU" => "Luxembourg",
        "LV" => "Latvia",
        "MT" => "Malta",
        "MX" => "Mexico",
        "MY" => "Malaysia",
        "NL" => "Netherlands",
        "NO" => "Norway",
        "NZ" => "New Zealand",
        "PH" => "Philippines",
        "PL" => "Poland",
        "PT" => "Portugal",
        "QA" => "Qatar",
        "RO" => "Romania",
        "SA" => "Saudi Arabia",
        "SE" => "Sweden",
        "SG" => "Singapore",
        "SI" => "Slovenia",
        "SK" => "Slovakia",
        "TH" => "Thailand",
        "TW" => "Taiwan",
        "US" => "United States",
        "ZA" => "South Africa",
        _ => return code.to_string(),
    };
    name.to_string()
}

/// `describeRecordTransfer`: a transfer as one English line (`"Germany to United States (us-east-1)"`).
pub fn describe_record_transfer(transfer: &RecordTransfer) -> String {
    let from = transfer
        .from_countries
        .iter()
        .map(|code| country_name_in_english(Some(code.as_str())))
        .collect::<Vec<_>>()
        .join(", ");
    let to = country_name_in_english(transfer.to_country);
    let through = match transfer.route {
        RecordTransferRoute::Replication => ", by replication".to_string(),
        RecordTransferRoute::Copy => format!(
            ", in {}",
            transfer
                .copy_store_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("another store")
        ),
        RecordTransferRoute::Store => String::new(),
    };
    format!("{from} to {to} ({}{through})", transfer.to_region)
}

/// Why OneUptime AI drafted nothing for a store (`RecordDraftSkip`). Sent by the API: never rename.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RecordDraftSkip {
    /// The store holds no personal data: it is not in the record.
    #[serde(rename = "not-personal-data")]
    NotPersonalData,
    /// OneUptime declares the store and fills in its record itself.
    #[serde(rename = "declared")]
    Declared,
    /// Every field is a person's, filled in by OneUptime, or up to date.
    #[serde(rename = "nothing-to-draft")]
    NothingToDraft,
    /// OneUptime AI's answer could not be read, or none of it held to its facts.
    #[serde(rename = "nothing-held")]
    NothingHeld,
    /// No LLM provider is configured.
    #[serde(rename = "no-llm-provider")]
    NoLlmProvider,
    /// AI credit balance is exhausted.
    #[serde(rename = "no-ai-credits")]
    NoAiCredits,
    /// Project daily AI limit reached.
    #[serde(rename = "ai-daily-limit-reached")]
    AiDailyLimitReached,
    /// Drafting failed.
    #[serde(rename = "failed")]
    Failed,
}

impl RecordDraftSkip {
    /// Wire value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotPersonalData => "not-personal-data",
            Self::Declared => "declared",
            Self::NothingToDraft => "nothing-to-draft",
            Self::NothingHeld => "nothing-held",
            Self::NoLlmProvider => "no-llm-provider",
            Self::NoAiCredits => "no-ai-credits",
            Self::AiDailyLimitReached => "ai-daily-limit-reached",
            Self::Failed => "failed",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 18, 9, 30, 0)
            .single()
            .unwrap_or_default()
    }

    fn text(value: &str) -> RecordFieldValue {
        RecordFieldValue::Text(value.to_string())
    }

    fn draft(value: RecordFieldValue, drafted_at: &str) -> RecordFieldDraft {
        RecordFieldDraft {
            value,
            reason: "From what the store holds.".to_string(),
            fact_keys: vec!["store".to_string()],
            facts_hash: "kept".to_string(),
            drafted_at: drafted_at.to_string(),
            language: "en".to_string(),
        }
    }

    fn holds(sensitivity: &str) -> Value {
        json!({ "id": "F1", "key": "store", "kind": "StoreHolds", "sensitivity": sensitivity })
    }

    #[test]
    fn a_column_s_value_is_read_as_the_record_keeps_it() {
        assert_eq!(
            read_record_field_value(RecordField::Purpose, Some(&json!("  Billing  "))),
            text("Billing")
        );
        assert_eq!(
            read_record_field_value(RecordField::Retention, Some(&json!(30))),
            text("")
        );
        assert_eq!(
            read_record_field_value(RecordField::LegalBasis, Some(&json!("Contract"))),
            text("Contract")
        );
        assert_eq!(
            read_record_field_value(RecordField::LegalBasis, Some(&json!("Because"))),
            text("")
        );
        // The people it is about in the record's order, once each, none it does not know.
        assert_eq!(
            read_record_field_value(
                RecordField::People,
                Some(&json!(["Employees", "Aliens", "Customers", "Employees"]))
            ),
            RecordFieldValue::People(vec!["Customers".to_string(), "Employees".to_string()])
        );
        assert_eq!(
            read_record_field_value(RecordField::People, Some(&json!("Customers"))),
            RecordFieldValue::People(Vec::new())
        );
    }

    #[test]
    fn a_value_hashes_as_node_hashes_it_white_space_and_order_aside() {
        assert_eq!(
            text("  Billing   and  invoices ").hash(),
            sha256_hex(r#""Billing and invoices""#)
        );
        assert_eq!(
            text("Billing and invoices").hash(),
            text("Billing\n and invoices").hash()
        );
        let people = |list: &[&str]| {
            RecordFieldValue::People(list.iter().map(|people| (*people).to_string()).collect())
        };
        assert_eq!(
            people(&["Users", "Customers"]).hash(),
            sha256_hex(r#"["Customers","Users"]"#)
        );
        assert_eq!(
            people(&["Users", "Customers"]).hash(),
            people(&["Customers", "Users"]).hash()
        );
    }

    #[test]
    fn drafts_are_read_back_and_what_this_build_cannot_read_is_left_out() {
        let drafts = read_store_record_drafts(Some(&json!({
            "version": 1,
            "facts": [holds("Restricted"), { "id": "nope" }],
            "inputHash": "abc",
            "fields": {
                "purpose": {
                    "draft": { "value": " Billing ", "reason": "Invoices.", "factKeys": ["store", ""],
                               "factsHash": "h", "draftedAt": "2026-12-01T00:00:00.000Z" },
                },
                "legalBasis": { "draft": { "value": "Gut feeling" } },
                "dataSubjects": { "confirmed": { "valueHash": "v", "facts": [holds("Public")] } },
                "retention": "30 days",
                "somethingElse": { "draft": { "value": "x" } },
            },
        })));
        assert_eq!(
            drafts.facts,
            vec![holds("Restricted")
                .as_object()
                .map(|fact| {
                    let mut fact = fact.clone();
                    fact.insert("dataTypes".to_string(), json!([]));
                    fact.insert("categories".to_string(), json!([]));
                    Value::Object(fact)
                })
                .unwrap_or_default()]
        );
        assert_eq!(drafts.input_hash.as_deref(), Some("abc"));
        let purpose = drafts
            .field(RecordField::Purpose)
            .and_then(|state| state.draft.clone());
        assert_eq!(
            purpose,
            Some(RecordFieldDraft {
                value: text("Billing"),
                reason: "Invoices.".to_string(),
                fact_keys: vec!["store".to_string()],
                facts_hash: "h".to_string(),
                drafted_at: "2026-12-01T00:00:00.000Z".to_string(),
                language: "en".to_string(),
            })
        );
        // A legal basis nobody can confirm is no draft, so the field keeps nothing.
        assert!(drafts.field(RecordField::LegalBasis).is_none());
        assert!(drafts.field(RecordField::Retention).is_none());
        let people = drafts
            .field(RecordField::People)
            .and_then(|state| state.confirmed.clone());
        assert_eq!(people.map(|confirmed| confirmed.facts.len()), Some(1));
        assert_eq!(
            read_store_record_drafts(Some(&json!("x"))),
            StoreRecordDrafts::default()
        );
        // Written back as Node writes it: each field under its column, nothing undefined.
        let written = drafts.to_value();
        assert_eq!(written["version"], 1);
        assert_eq!(written["fields"]["purpose"]["draft"]["value"], "Billing");
        assert!(written["fields"]["purpose"].get("confirmed").is_none());
        assert!(written.get("draftedAt").is_none());
        assert_eq!(read_store_record_drafts(Some(&written)), drafts);
    }

    #[test]
    fn a_field_stands_where_its_column_and_its_drafts_put_it() {
        let empty = text("");
        assert_eq!(
            record_field_status(&empty, None, false),
            RecordFieldStatus::Empty
        );
        assert_eq!(
            record_field_status(&empty, None, true),
            RecordFieldStatus::FilledIn
        );
        let drafted = RecordFieldState {
            draft: Some(draft(text("Billing"), "t1")),
            ..RecordFieldState::default()
        };
        assert_eq!(
            record_field_status(&empty, Some(&drafted), false),
            RecordFieldStatus::Drafted
        );
        // What plain code fills in stands before a draft.
        assert_eq!(
            record_field_status(&empty, Some(&drafted), true),
            RecordFieldStatus::FilledIn
        );
        let confirmed = RecordFieldState {
            confirmed: Some(RecordFieldConfirmation {
                value_hash: text("Billing").hash(),
                fact_keys: vec![],
                facts_hash: String::new(),
                facts: vec![],
                confirmed_at: String::new(),
                confirmed_by_user_id: None,
            }),
            ..RecordFieldState::default()
        };
        assert_eq!(
            record_field_status(&text(" Billing "), Some(&confirmed), false),
            RecordFieldStatus::Confirmed
        );
        // A value changed after confirming it is the person's own.
        assert_eq!(
            record_field_status(&text("Billing, and more"), Some(&confirmed), false),
            RecordFieldStatus::Written
        );
        let proposed = RecordFieldState {
            proposed: Some(draft(text("Billing and refunds"), "t2")),
            ..confirmed
        };
        assert_eq!(
            record_field_status(&text("Billing"), Some(&proposed), false),
            RecordFieldStatus::ChangeProposed
        );
    }

    #[test]
    fn oneuptime_ai_drafts_again_only_what_no_person_holds_or_what_moved_under_it() {
        let facts = vec![read_compliance_facts(Some(&json!([holds("Restricted")]))).remove(0)];
        let keys = vec!["store".to_string()];
        let now_hash = facts_hash(&facts, &keys);
        let action = |status, state: Option<&RecordFieldState>, previous: Option<&str>, force| {
            record_field_draft_action(status, state, &facts, previous, "input", force)
        };
        assert_eq!(
            action(RecordFieldStatus::Written, None, None, true),
            RecordFieldDraftAction::Leave
        );
        assert_eq!(
            action(RecordFieldStatus::FilledIn, None, None, true),
            RecordFieldDraftAction::Leave
        );
        assert_eq!(
            action(RecordFieldStatus::Empty, None, Some("input"), false),
            RecordFieldDraftAction::Draft
        );
        assert_eq!(
            action(RecordFieldStatus::Drafted, None, Some("input"), false),
            RecordFieldDraftAction::Leave
        );
        assert_eq!(
            action(RecordFieldStatus::Drafted, None, Some("before"), false),
            RecordFieldDraftAction::Draft
        );
        assert_eq!(
            action(RecordFieldStatus::Drafted, None, Some("input"), true),
            RecordFieldDraftAction::Draft
        );
        let confirmed = |facts_hash: &str| RecordFieldState {
            confirmed: Some(RecordFieldConfirmation {
                value_hash: String::new(),
                fact_keys: keys.clone(),
                facts_hash: facts_hash.to_string(),
                facts: vec![],
                confirmed_at: String::new(),
                confirmed_by_user_id: None,
            }),
            ..RecordFieldState::default()
        };
        assert_eq!(
            action(
                RecordFieldStatus::Confirmed,
                Some(&confirmed(&now_hash)),
                None,
                true
            ),
            RecordFieldDraftAction::Leave
        );
        assert_eq!(
            action(
                RecordFieldStatus::Confirmed,
                Some(&confirmed("before")),
                None,
                false
            ),
            RecordFieldDraftAction::Propose
        );
        let mut proposal = draft(text("x"), "t");
        proposal.facts_hash = now_hash.clone();
        let proposed = RecordFieldState {
            proposed: Some(proposal),
            ..confirmed("before")
        };
        assert_eq!(
            action(
                RecordFieldStatus::ChangeProposed,
                Some(&proposed),
                None,
                false
            ),
            RecordFieldDraftAction::Leave
        );
    }

    #[test]
    fn the_facts_that_changed_under_a_confirmed_field_are_named() {
        let before = read_compliance_facts(Some(&json!([holds("Internal"),
            { "id": "F2", "key": "service:1", "kind": "ServiceUse", "service": "checkout" }])));
        let after = read_compliance_facts(Some(&json!([holds("Restricted"),
            { "id": "F9", "key": "service:1", "kind": "ServiceUse", "service": "checkout" }])));
        assert_eq!(
            changed_fact_keys(
                &before,
                &after,
                &[
                    "store".to_string(),
                    "service:1".to_string(),
                    "gone".to_string()
                ]
            ),
            vec!["store".to_string()]
        );
        assert_eq!(
            changed_fact_keys(&before, &after[1..], &["store".to_string()]),
            vec!["store".to_string()]
        );
    }

    fn press<'a>(
        action: RecordFieldAction,
        value: &'a RecordFieldValue,
        drafts: &'a StoreRecordDrafts,
    ) -> RecordFieldPress<'a> {
        RecordFieldPress {
            field: RecordField::Purpose,
            action,
            value,
            drafts,
            facts: &drafts.facts,
            shown_drafted_at: None,
            written: None,
            user_id: Some("user-1"),
            now: now(),
        }
    }

    /// What a press that was done did: the column's new value and the drafts.
    fn done(
        result: RecordFieldActionResult,
    ) -> Result<(Option<Option<RecordFieldValue>>, StoreRecordDrafts), String> {
        match result {
            RecordFieldActionResult::Done { value, drafts } => Ok((value, drafts)),
            RecordFieldActionResult::Refused(why) => Err(why.to_string()),
        }
    }

    #[test]
    fn confirm_puts_the_draft_the_person_was_shown_into_the_record() -> Result<(), String> {
        let mut drafts = StoreRecordDrafts {
            facts: read_compliance_facts(Some(&json!([holds("Restricted")]))),
            ..StoreRecordDrafts::default()
        };
        drafts.fields.insert(
            RecordField::Purpose,
            RecordFieldState {
                draft: Some(draft(text("Billing"), "t1")),
                ..RecordFieldState::default()
            },
        );
        let empty = text("");
        let (value, after) = done(apply_record_field_action(&press(
            RecordFieldAction::Confirm,
            &empty,
            &drafts,
        )))?;
        assert_eq!(value, Some(Some(text("Billing"))));
        let confirmed = after
            .field(RecordField::Purpose)
            .and_then(|state| state.confirmed.clone());
        assert_eq!(
            confirmed,
            Some(RecordFieldConfirmation {
                value_hash: text("Billing").hash(),
                fact_keys: vec!["store".to_string()],
                facts_hash: "kept".to_string(),
                facts: drafts.facts.clone(),
                confirmed_at: "2026-12-18T09:30:00.000Z".to_string(),
                confirmed_by_user_id: Some("user-1".to_string()),
            })
        );
        assert!(after
            .field(RecordField::Purpose)
            .is_some_and(|state| state.draft.is_none()));
        // A draft drafted again since the person opened it is not confirmed unseen.
        let mut stale = press(RecordFieldAction::Confirm, &empty, &drafts);
        stale.shown_drafted_at = Some("t0");
        assert_eq!(
            apply_record_field_action(&stale),
            RecordFieldActionResult::Refused(RECORD_DRAFT_GONE_MESSAGE)
        );
        // Nor a draft beside the person's own words.
        let written = text("Mine");
        assert_eq!(
            apply_record_field_action(&press(RecordFieldAction::Confirm, &written, &drafts)),
            RecordFieldActionResult::Refused(RECORD_DRAFT_GONE_MESSAGE)
        );
        assert_eq!(
            apply_record_field_action(&press(RecordFieldAction::UseProposal, &empty, &drafts)),
            RecordFieldActionResult::Refused(RECORD_NO_PROPOSAL_MESSAGE)
        );
        Ok(())
    }

    #[test]
    fn a_proposal_is_taken_or_left_and_kept_values_rest_on_the_facts_as_they_are(
    ) -> Result<(), String> {
        let facts = read_compliance_facts(Some(&json!([holds("Restricted")])));
        let mut drafts = StoreRecordDrafts {
            facts: facts.clone(),
            ..StoreRecordDrafts::default()
        };
        drafts.fields.insert(
            RecordField::Purpose,
            RecordFieldState {
                confirmed: Some(RecordFieldConfirmation {
                    value_hash: text("Billing").hash(),
                    fact_keys: vec!["store".to_string()],
                    facts_hash: "before".to_string(),
                    facts: vec![],
                    confirmed_at: "2026-01-01T00:00:00.000Z".to_string(),
                    confirmed_by_user_id: None,
                }),
                proposed: Some(draft(text("Billing and refunds"), "t2")),
                ..RecordFieldState::default()
            },
        );
        let value = text("Billing");
        let (taken_value, after) = done(apply_record_field_action(&press(
            RecordFieldAction::UseProposal,
            &value,
            &drafts,
        )))?;
        assert_eq!(taken_value, Some(Some(text("Billing and refunds"))));
        let state = after
            .field(RecordField::Purpose)
            .cloned()
            .unwrap_or_default();
        assert!(state.proposed.is_none());
        assert_eq!(
            state.confirmed.map(|confirmed| confirmed.value_hash),
            Some(text("Billing and refunds").hash())
        );
        let (kept_value, after) = done(apply_record_field_action(&press(
            RecordFieldAction::KeepConfirmed,
            &value,
            &drafts,
        )))?;
        assert_eq!(kept_value, None);
        let state = after
            .field(RecordField::Purpose)
            .cloned()
            .unwrap_or_default();
        assert!(state.proposed.is_none());
        let confirmed = state.confirmed.ok_or("no confirmation")?;
        assert_eq!(confirmed.value_hash, text("Billing").hash());
        assert_eq!(
            confirmed.facts_hash,
            facts_hash(&facts, &["store".to_string()])
        );
        assert_eq!(confirmed.facts, facts);
        assert_eq!(confirmed.confirmed_at, "2026-12-18T09:30:00.000Z");
        Ok(())
    }

    /// What writing `written` into a purpose `drafts` holds a draft of does.
    fn write_purpose(drafts: &StoreRecordDrafts, written: &Value) -> RecordFieldActionResult {
        let empty = text("");
        let mut asked = press(RecordFieldAction::Write, &empty, drafts);
        asked.written = Some(written);
        apply_record_field_action(&asked)
    }

    #[test]
    fn a_person_s_own_words_are_checked_and_leave_nothing_of_oneuptime_ai_s_beside_them(
    ) -> Result<(), String> {
        let mut drafts = StoreRecordDrafts::default();
        drafts.fields.insert(
            RecordField::Purpose,
            RecordFieldState {
                draft: Some(draft(text("Billing"), "t1")),
                ..RecordFieldState::default()
            },
        );
        let write = |written: Value| write_purpose(&drafts, &written);
        let (value, after) = done(write(json!("  Invoices  ")))?;
        assert_eq!(value, Some(Some(text("Invoices"))));
        assert!(after.field(RecordField::Purpose).is_none());
        assert_eq!(
            write(json!("x".repeat(501))),
            RecordFieldActionResult::Refused(RECORD_VALUE_TOO_LONG_MESSAGE)
        );
        assert_eq!(
            write(json!(7)),
            RecordFieldActionResult::Refused(RECORD_VALUE_NOT_ALLOWED_MESSAGE)
        );
        assert!(matches!(
            write(json!("   ")),
            RecordFieldActionResult::Done {
                value: Some(None),
                ..
            }
        ));
        assert_eq!(
            read_written_record_value(RecordField::LegalBasis, Some(&json!("Contract"))),
            Ok(Some(text("Contract")))
        );
        assert_eq!(
            read_written_record_value(RecordField::LegalBasis, Some(&json!("Hunch"))),
            Err(RECORD_VALUE_NOT_ALLOWED_MESSAGE)
        );
        assert_eq!(
            read_written_record_value(RecordField::People, Some(&json!(["Users", "Customers"]))),
            Ok(Some(RecordFieldValue::People(vec![
                "Customers".to_string(),
                "Users".to_string()
            ])))
        );
        assert_eq!(
            read_written_record_value(RecordField::People, Some(&json!(["Users", "Martians"]))),
            Err(RECORD_VALUE_NOT_ALLOWED_MESSAGE)
        );
        assert_eq!(
            read_written_record_value(RecordField::People, Some(&json!([]))),
            Ok(None)
        );
        assert_eq!(
            read_written_record_value(RecordField::Retention, None),
            Ok(None)
        );
        // A retention is held to its column's 100 characters, counted as characters.
        assert_eq!(
            read_written_record_value(RecordField::Retention, Some(&json!("é".repeat(100)))),
            Ok(Some(text(&"é".repeat(100))))
        );
        Ok(())
    }

    fn flow(
        kind: &str,
        source: &str,
        service: &str,
        destination: &str,
        other: &str,
    ) -> RecordFlowInput {
        let some = |text: &str| Some(text.to_string()).filter(|text| !text.is_empty());
        RecordFlowInput {
            kind: kind.to_string(),
            source_data_store_id: some(source),
            destination_data_store_id: some(other),
            service_id: some(service),
            destination: some(destination),
        }
    }

    #[test]
    fn a_store_s_recipients_are_who_its_data_reaches_outside_the_project() {
        let store = RecordStoreInput {
            id: "STORE".to_string(),
            name: "orders".to_string(),
            ..RecordStoreInput::default()
        };
        let flows = vec![
            flow(flow_kind::USES, "store", "svc-a", "", ""),
            flow(flow_kind::EXTERNAL_HOST, "", "SVC-A", "api.stripe.com", ""),
            flow(flow_kind::EXTERNAL_HOST, "", "svc-b", "api.other.com", ""),
            flow(flow_kind::AI_PROVIDER, "store", "", "OpenAI", ""),
            flow(flow_kind::AI_PROVIDER, "", "svc-a", "openai", ""),
            flow(flow_kind::COPY, "store", "", "", "REPLICA"),
            flow(flow_kind::COPY, "other", "", "", "replica"),
            flow(flow_kind::EXTERNAL_HOST, "", "svc-a", "  ", ""),
            flow(flow_kind::EXTERNAL_HOST, "", "svc-a", "api.adyen.com", ""),
        ];
        let store_names = HashMap::from([("replica".to_string(), "orders-replica".to_string())]);
        let service_names = HashMap::from([("svc-a".to_string(), "checkout".to_string())]);
        let recipients = record_recipients(&store, &flows, &store_names, &service_names);
        assert_eq!(
            serde_json::to_value(&recipients).unwrap_or_default(),
            json!([
                { "kind": "ExternalHost", "name": "api.adyen.com", "via": ["checkout"] },
                { "kind": "ExternalHost", "name": "api.stripe.com", "via": ["checkout"] },
                { "kind": "AiProvider", "name": "OpenAI", "via": ["checkout"] },
                { "kind": "Copy", "name": "orders-replica", "via": [], "dataStoreId": "replica" },
            ])
        );
    }

    #[test]
    fn transfers_are_where_the_data_leaves_its_people_s_countries() {
        let store = RecordStoreInput {
            id: "store".to_string(),
            name: "orders".to_string(),
            region: Some("eu-central-1".to_string()),
            replication_regions: vec![
                "eu-west-1".to_string(),
                "us-east-1".to_string(),
                "us-east-1".to_string(),
            ],
            subject_countries: vec!["de".to_string(), "US".to_string(), "DE".to_string()],
        };
        let copies = vec![
            RecordCopy {
                name: "analytics".to_string(),
                region: Some("europe-west3".to_string()),
            },
            RecordCopy {
                name: String::new(),
                region: Some("mars-1".to_string()),
            },
        ];
        let transfers = record_transfers(&store, &copies);
        assert_eq!(transfers.unknown_because, None);
        assert_eq!(
            serde_json::to_value(&transfers.transfers).unwrap_or_default(),
            json!([
                { "route": "Store", "fromCountries": ["US"], "toCountry": "DE", "toRegion": "eu-central-1", "leavesEea": false },
                { "route": "Replication", "fromCountries": ["US"], "toCountry": "IE", "toRegion": "eu-west-1", "leavesEea": false },
                { "route": "Replication", "fromCountries": ["DE"], "toCountry": "US", "toRegion": "us-east-1", "leavesEea": true },
                { "route": "Copy", "fromCountries": ["US"], "toCountry": "DE", "toRegion": "europe-west3", "leavesEea": false, "copyStoreName": "analytics" },
            ])
        );
        // Whose data it is not known: nothing is guessed.
        let unknown = RecordStoreInput {
            subject_countries: vec![],
            ..store.clone()
        };
        assert_eq!(
            record_transfers(&unknown, &[]),
            RecordTransfers {
                transfers: vec![],
                unknown_because: Some(RecordTransfersUnknownReason::NoSubjectCountries),
            }
        );
        // Kept where nobody knows the country of: not known either.
        let nowhere = RecordStoreInput {
            region: Some("on-prem".to_string()),
            replication_regions: vec![],
            ..store.clone()
        };
        assert_eq!(
            record_transfers(&nowhere, &[]).unknown_because,
            Some(RecordTransfersUnknownReason::UnknownRegion)
        );
        // An EEA multi-region keeps EEA people's data inside it.
        let in_eu = RecordStoreInput {
            region: Some("EU".to_string()),
            replication_regions: vec![],
            subject_countries: vec!["FR".to_string()],
            ..store
        };
        assert_eq!(
            record_transfers(&in_eu, &[]),
            RecordTransfers {
                transfers: vec![],
                unknown_because: None
            }
        );
    }
}
