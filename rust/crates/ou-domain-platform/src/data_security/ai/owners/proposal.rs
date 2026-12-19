//! What the evidence of who owns a store is, and what OneUptime AI proposes from it (Node's
//! `Types/DataSecurity/DataStoreOwnerProposal.ts` at `9d77202ce4e`).
//!
//! Everything in Data Security is routed to a store's owners, and a store with none has nobody
//! to tell. OneUptime already holds most of the answer, spread across products, and plain code
//! reads it ([`super::reader`]): the store's cloud tags that name an owner ([`EvidenceSource::CloudTag`]),
//! the services that use it and their owners ([`EvidenceSource::ServiceOwners`]), who changed it in
//! the cloud ([`EvidenceSource::ChangedBy`]) and who added it to OneUptime
//! ([`EvidenceSource::AddedBy`]). Each piece says where it came from and whom it names, or why it
//! names nobody in OneUptime. OneUptime AI picks the owners from the candidates the evidence names,
//! and from nothing else ([`super::answer`]); the owners it picks are a proposal a person approves.
//!
//! Where three or more stores' owners rest on the same fact - the same tag, the same name prefix -
//! the owner rule that says so is proposed too ([`super::rules`]).
//!
//! Pure: ids, names and counts - never a value of a store's data.

use crate::data_observability::js::js_string;
use ou_database_agent::js::{js_trim, utf16_prefix};
use ou_model_hooks::rule_matching::escape_reg_exp;
use ou_sandbox::js::regexp::JsRegExp;
use serde_json::{json, Map, Value};

/// Where a piece of evidence of who owns a store came from (`DataStoreOwnerEvidenceSource`).
/// Stored: never rename one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceSource {
    /// A tag on the store that names an owner.
    CloudTag,
    /// A service that uses the store, or whose telemetry it is, and its owners.
    ServiceOwners,
    /// The code owners of the file that declares the store.
    CodeOwners,
    /// Who changed the store, as the cloud's change log names them.
    ChangedBy,
    /// Who added the store to OneUptime.
    AddedBy,
}

/// Every source, in their order.
pub const EVIDENCE_SOURCES: [EvidenceSource; 5] = [
    EvidenceSource::CloudTag,
    EvidenceSource::ServiceOwners,
    EvidenceSource::CodeOwners,
    EvidenceSource::ChangedBy,
    EvidenceSource::AddedBy,
];

impl EvidenceSource {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CloudTag => "CloudTag",
            Self::ServiceOwners => "ServiceOwners",
            Self::CodeOwners => "CodeOwners",
            Self::ChangedBy => "ChangedBy",
            Self::AddedBy => "AddedBy",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        EVIDENCE_SOURCES
            .into_iter()
            .find(|source| source.as_str() == value)
    }
}

/// How sure OneUptime AI is of the owners it proposes (`DataStoreOwnerConfidence`). Stored:
/// never rename one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    /// Strong evidence agrees.
    High,
    /// One piece of strong evidence, or only a service's owners.
    Medium,
    /// The evidence is weak or disagrees.
    Low,
}

/// `DATA_STORE_OWNER_CONFIDENCES`.
pub const CONFIDENCES: [Confidence; 3] = [Confidence::High, Confidence::Medium, Confidence::Low];

impl Confidence {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::High => "High",
            Self::Medium => "Medium",
            Self::Low => "Low",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        CONFIDENCES
            .into_iter()
            .find(|confidence| confidence.as_str() == value)
    }
}

/// An owner is a person or a team, as a store's Owners page holds them (`DataStoreOwnerKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OwnerKind {
    /// A person.
    User,
    /// A team.
    Team,
}

impl OwnerKind {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "User",
            Self::Team => "Team",
        }
    }

    /// The kind stored as `value`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "User" => Some(Self::User),
            "Team" => Some(Self::Team),
            _ => None,
        }
    }
}

/// Why a piece of evidence names nobody in OneUptime (`DataStoreOwnerUnmatched`). Stored: never
/// rename one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unmatched {
    /// A team's name or handle no team of the project has.
    NoTeamNamed,
    /// An email address no member of the project has.
    NoMemberWithEmail,
    /// Not a person: a role, a service account, an automation.
    NotAPerson,
    /// A service that uses the store, and has no owners itself.
    ServiceHasNoOwners,
    /// A person's handle on the code host, no member is known by.
    UnknownHandle,
}

const UNMATCHED: [Unmatched; 5] = [
    Unmatched::NoTeamNamed,
    Unmatched::NoMemberWithEmail,
    Unmatched::NotAPerson,
    Unmatched::ServiceHasNoOwners,
    Unmatched::UnknownHandle,
];

impl Unmatched {
    /// Its stored name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoTeamNamed => "NoTeamNamed",
            Self::NoMemberWithEmail => "NoMemberWithEmail",
            Self::NotAPerson => "NotAPerson",
            Self::ServiceHasNoOwners => "ServiceHasNoOwners",
            Self::UnknownHandle => "UnknownHandle",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        UNMATCHED
            .into_iter()
            .find(|unmatched| unmatched.as_str() == value)
    }
}

/// The most evidence one store's proposal keeps, and sends (`MAX_DATA_STORE_OWNER_EVIDENCE`).
pub const MAX_EVIDENCE: usize = 20;
/// The most candidates one store's proposal keeps, and sends (`MAX_DATA_STORE_OWNER_CANDIDATES`).
pub const MAX_CANDIDATES: usize = 12;
/// The most owners one proposal names (`MAX_PROPOSED_DATA_STORE_OWNERS`).
pub const MAX_PROPOSED_OWNERS: usize = 5;
/// The longest reason, and the longest disagreement, a proposal keeps
/// (`MAX_DATA_STORE_OWNER_REASON_LENGTH`).
pub const MAX_REASON_LENGTH: usize = 300;
/// How many stores resting on one fact make an owner rule (`MIN_STORES_FOR_DATA_STORE_OWNER_RULE`).
pub const MIN_STORES_FOR_RULE: usize = 3;

/// An owner, by its kind and id (`DataStoreOwnerRef`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OwnerRef {
    /// A person or a team.
    pub kind: OwnerKind,
    /// Its id.
    pub id: String,
}

impl OwnerRef {
    /// A team.
    pub fn team(id: &str) -> Self {
        Self {
            kind: OwnerKind::Team,
            id: id.to_string(),
        }
    }

    /// A person.
    pub fn user(id: &str) -> Self {
        Self {
            kind: OwnerKind::User,
            id: id.to_string(),
        }
    }

    /// Whether `other` is the same owner, its id whatever its case.
    pub fn is(&self, kind: OwnerKind, id: &str) -> bool {
        self.kind == kind && self.id.to_lowercase() == id.to_lowercase()
    }

    fn to_json(&self) -> Value {
        json!({ "kind": self.kind.as_str(), "id": self.id })
    }
}

/// A piece of evidence of who owns a store (`DataStoreOwnerEvidence`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Evidence {
    /// "E1": what a proposal, and OneUptime AI, call it.
    pub id: String,
    /// Where it came from.
    pub source: Option<EvidenceSource>,
    /// A tag's key, as the cloud holds it.
    pub tag_key: Option<String>,
    /// Its value.
    pub tag_value: Option<String>,
    /// A service's id.
    pub service_id: Option<String>,
    /// Its name.
    pub service_name: Option<String>,
    /// Whether the store is the service's own telemetry.
    pub is_service_telemetry: bool,
    /// The repository of the file that declares the store.
    pub repository_name: Option<String>,
    /// That file.
    pub file_path: Option<String>,
    /// The code owners file.
    pub code_owners_path: Option<String>,
    /// The handle it names.
    pub code_owner: Option<String>,
    /// What was done in the cloud.
    pub operation: Option<String>,
    /// How often.
    pub change_count: Option<i64>,
    /// The last time.
    pub last_changed_at: Option<String>,
    /// Whom it names in OneUptime.
    pub owners: Vec<OwnerRef>,
    /// Why it names nobody.
    pub unmatched: Option<Unmatched>,
}

impl Evidence {
    /// The piece as a plan keeps it: what it does not say left out.
    pub fn to_json(&self) -> Value {
        fn put(out: &mut Map<String, Value>, key: &str, value: &Option<String>) {
            if let Some(value) = value {
                out.insert(key.to_string(), json!(value));
            }
        }
        let mut out = Map::new();
        out.insert("id".to_string(), json!(self.id));
        if let Some(source) = self.source {
            out.insert("source".to_string(), json!(source.as_str()));
        }
        put(&mut out, "tagKey", &self.tag_key);
        put(&mut out, "tagValue", &self.tag_value);
        put(&mut out, "serviceId", &self.service_id);
        put(&mut out, "serviceName", &self.service_name);
        if self.is_service_telemetry {
            out.insert("isServiceTelemetry".to_string(), json!(true));
        }
        put(&mut out, "repositoryName", &self.repository_name);
        put(&mut out, "filePath", &self.file_path);
        put(&mut out, "codeOwnersPath", &self.code_owners_path);
        put(&mut out, "codeOwner", &self.code_owner);
        put(&mut out, "operation", &self.operation);
        if let Some(count) = self.change_count {
            out.insert("changeCount".to_string(), json!(count));
        }
        put(&mut out, "lastChangedAt", &self.last_changed_at);
        out.insert(
            "owners".to_string(),
            Value::Array(self.owners.iter().map(OwnerRef::to_json).collect()),
        );
        if let Some(unmatched) = self.unmatched {
            out.insert("unmatched".to_string(), json!(unmatched.as_str()));
        }
        Value::Object(out)
    }
}

/// A person or a team the evidence names (`DataStoreOwnerCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// A person or a team.
    pub kind: OwnerKind,
    /// Its id.
    pub id: String,
    /// "T1" for a team, "P1" for a person: all OneUptime AI calls them.
    pub reference: String,
    /// A team's name, or a person's as every line names a member: shown to people only, never
    /// sent to OneUptime AI, never an address.
    pub name: String,
    /// The evidence that names it.
    pub evidence_ids: Vec<String>,
    /// Whether it can open the store in Data Security.
    pub can_open_store: bool,
}

impl Candidate {
    /// Whether it is `owner`.
    pub fn is(&self, owner: &OwnerRef) -> bool {
        owner.is(self.kind, &self.id)
    }

    /// The candidate as a plan keeps it.
    pub fn to_json(&self) -> Value {
        json!({
            "kind": self.kind.as_str(),
            "id": self.id,
            "ref": self.reference,
            "name": self.name,
            "evidenceIds": self.evidence_ids,
            "canOpenStore": self.can_open_store,
        })
    }
}

/// A fact of a store an owner rule can say (`DataStoreOwnerRuleFact`): one of its cloud tags
/// whose key names an owner, or the start of its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleFact {
    /// A cloud tag.
    CloudTag {
        /// Its key.
        key: String,
        /// Its value.
        value: String,
    },
    /// The start of the store's name.
    NamePrefix {
        /// "payments-".
        prefix: String,
    },
}

impl RuleFact {
    /// The fact as a plan keeps it.
    pub fn to_json(&self) -> Value {
        match self {
            Self::CloudTag { key, value } => {
                json!({ "kind": "CloudTag", "key": key, "value": value })
            }
            Self::NamePrefix { prefix } => json!({ "kind": "NamePrefix", "prefix": prefix }),
        }
    }

    /// `getOwnerRuleFactKey`: what makes two facts the same.
    pub fn key(&self) -> String {
        match self {
            Self::CloudTag { key, value } => {
                format!("tag:{}={}", key.to_lowercase(), value.to_lowercase())
            }
            Self::NamePrefix { prefix } => format!("prefix:{}", prefix.to_lowercase()),
        }
    }

    /// `getOwnerRulePattern`: the owner rule's pattern for the fact, as Data Security > Settings >
    /// Owner Rules holds one - a cloud tag matched whole, written key=value, or a name's start.
    pub fn pattern(&self) -> RulePattern {
        match self {
            Self::CloudTag { key, value } => RulePattern {
                cloud_tag_pattern: Some(format!("^{}$", escape_reg_exp(&format!("{key}={value}")))),
                name_regex_pattern: None,
            },
            Self::NamePrefix { prefix } => RulePattern {
                cloud_tag_pattern: None,
                name_regex_pattern: Some(format!("^{}", escape_reg_exp(prefix))),
            },
        }
    }

    /// `describeOwnerRuleFact`: the fact in words, for a rule's name and a proposal's title.
    pub fn describe(&self) -> String {
        match self {
            Self::CloudTag { key, value } => format!("tagged {key}={value}"),
            Self::NamePrefix { prefix } => format!("whose names start with {prefix}"),
        }
    }

    fn read(value: &Value) -> Option<Self> {
        let raw = value.as_object()?;
        match raw.get("kind").and_then(Value::as_str) {
            Some("CloudTag") => {
                let key = read_text(raw.get("key"), 500);
                let value = read_text(raw.get("value"), 500);
                (!key.is_empty() && !value.is_empty()).then_some(Self::CloudTag { key, value })
            }
            Some("NamePrefix") => {
                let prefix = read_text(raw.get("prefix"), 100);
                (!prefix.is_empty()).then_some(Self::NamePrefix { prefix })
            }
            _ => None,
        }
    }
}

/// An owner rule's pattern: one of them is set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RulePattern {
    /// A cloud tag, matched as key=value.
    pub cloud_tag_pattern: Option<String>,
    /// The store's name.
    pub name_regex_pattern: Option<String>,
}

/// What a store's owners are proposed as (`DataStoreOwnersPlan`): a SetStoreOwners proposal's
/// plan. Every candidate the evidence names is kept, so a person can pick another before
/// approving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnersPlan {
    /// The store.
    pub data_store_id: String,
    /// Its name.
    pub data_store_name: String,
    /// The owners OneUptime AI picked, each one of the candidates.
    pub owners: Vec<Candidate>,
    /// How sure it is.
    pub confidence: Confidence,
    /// Why, in one sentence, each owner by its name.
    pub reason: String,
    /// Where the evidence disagrees, in one sentence; "" where it does not.
    pub disagreement: String,
    /// The evidence the owners rest on, by id.
    pub rests_on: Vec<String>,
    /// All of it.
    pub evidence: Vec<Evidence>,
    /// Every candidate.
    pub candidates: Vec<Candidate>,
    /// What a rule could say of the store.
    pub rule_facts: Vec<RuleFact>,
    /// The store is sensitive: its owners go first.
    pub is_sensitive: bool,
}

impl OwnersPlan {
    /// The plan as the proposal keeps it.
    pub fn to_json(&self) -> Value {
        json!({
            "dataStoreId": self.data_store_id,
            "dataStoreName": self.data_store_name,
            "owners": self.owners.iter().map(Candidate::to_json).collect::<Vec<_>>(),
            "confidence": self.confidence.as_str(),
            "reason": self.reason,
            "disagreement": self.disagreement,
            "restsOn": self.rests_on,
            "evidence": self.evidence.iter().map(Evidence::to_json).collect::<Vec<_>>(),
            "candidates": self.candidates.iter().map(Candidate::to_json).collect::<Vec<_>>(),
            "ruleFacts": self.rule_facts.iter().map(RuleFact::to_json).collect::<Vec<_>>(),
            "isSensitive": self.is_sensitive,
        })
    }

    /// `readDataStoreOwnersPlan`: a plan as it was stored, read defensively - what is not of its
    /// shape is left out. `None` when it names no store or no owner.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let raw = value?.as_object()?;
        let data_store_id = read_text(raw.get("dataStoreId"), 100);
        if data_store_id.is_empty() {
            return None;
        }
        let owners: Vec<Candidate> = read_array(raw.get("owners"))
            .iter()
            .filter_map(read_candidate)
            .collect();
        if owners.is_empty() {
            return None;
        }
        let ids = |key: &str| -> Vec<String> {
            read_array(raw.get(key))
                .iter()
                .map(|id| read_text(Some(id), 20))
                .filter(|id| !id.is_empty())
                .collect()
        };
        Some(Self {
            data_store_id,
            data_store_name: read_text(raw.get("dataStoreName"), 500),
            owners,
            confidence: raw
                .get("confidence")
                .and_then(Value::as_str)
                .and_then(Confidence::parse)
                .unwrap_or(Confidence::Low),
            reason: read_text(raw.get("reason"), MAX_REASON_LENGTH),
            disagreement: read_text(raw.get("disagreement"), MAX_REASON_LENGTH),
            rests_on: ids("restsOn"),
            evidence: read_array(raw.get("evidence"))
                .iter()
                .filter_map(read_evidence)
                .collect(),
            candidates: read_array(raw.get("candidates"))
                .iter()
                .filter_map(read_candidate)
                .collect(),
            rule_facts: read_array(raw.get("ruleFacts"))
                .iter()
                .filter_map(RuleFact::read)
                .collect(),
            is_sensitive: raw.get("isSensitive") == Some(&Value::Bool(true)),
        })
    }
}

/// An owner with the name a line says it by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedOwner {
    /// Who it is.
    pub owner: OwnerRef,
    /// Its name.
    pub name: String,
}

impl NamedOwner {
    fn to_json(&self) -> Value {
        json!({ "kind": self.owner.kind.as_str(), "id": self.owner.id, "name": self.name })
    }
}

/// `readNamedOwners`: owners as a change's result keeps them - each its kind, id and name.
pub fn read_named_owners(value: Option<&Value>) -> Vec<NamedOwner> {
    read_array(value)
        .iter()
        .filter_map(|item| {
            let owner = read_owner_ref(item)?;
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            Some(NamedOwner { owner, name })
        })
        .collect()
}

/// What the rule engine said a proposed rule would do, when it was proposed
/// (`DataStoreOwnerRulePreview`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RulePreview {
    /// The stores the rule matches.
    pub matching_stores: usize,
    /// Of those, the ones that already have owners.
    pub already_owned: usize,
    /// A few of the stores it matches, by name.
    pub store_names: Vec<String>,
    /// When.
    pub previewed_at: String,
}

/// An owner rule OneUptime AI proposes (`DataStoreOwnerRulePlan`): a CreateOwnerRule proposal's
/// plan - a rule that matches the fact and adds the owners, telling them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RulePlan {
    /// What it matches.
    pub fact: RuleFact,
    /// Its name.
    pub rule_name: String,
    /// Its pattern.
    pub pattern: RulePattern,
    /// Whom it adds.
    pub owners: Vec<NamedOwner>,
    /// The stores whose owner proposals rest on the fact.
    pub data_store_ids: Vec<String>,
    /// What it would do now.
    pub preview: RulePreview,
}

impl RulePlan {
    /// `readDataStoreOwnerRulePlan`: a plan as it was stored, read as defensively as a store's
    /// owners plan. `None` when it says no fact, no pattern or no owner.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let raw = value?.as_object()?;
        let fact = raw.get("fact").and_then(RuleFact::read)?;
        let owners: Vec<NamedOwner> = read_array(raw.get("owners"))
            .iter()
            .filter_map(|item| {
                let owner = read_owner_ref(item)?;
                Some(NamedOwner {
                    owner,
                    name: read_text(item.get("name"), 500),
                })
            })
            .collect();
        let optional =
            |key: &str| Some(read_text(raw.get(key), 500)).filter(|text| !text.is_empty());
        let pattern = RulePattern {
            cloud_tag_pattern: optional("cloudTagPattern"),
            name_regex_pattern: optional("nameRegexPattern"),
        };
        if owners.is_empty()
            || (pattern.cloud_tag_pattern.is_none() && pattern.name_regex_pattern.is_none())
        {
            return None;
        }
        let preview = raw.get("preview").filter(|preview| preview.is_object());
        let count = |key: &str| {
            preview
                .and_then(|preview| preview.get(key))
                .and_then(Value::as_f64)
                .filter(|count| count.is_finite() && *count >= 0.0)
                .map_or(0, |count| count.floor() as usize)
        };
        Some(Self {
            fact,
            rule_name: read_text(raw.get("ruleName"), 100),
            pattern,
            owners,
            data_store_ids: read_array(raw.get("dataStoreIds"))
                .iter()
                .map(|id| read_text(Some(id), 100))
                .filter(|id| !id.is_empty())
                .collect(),
            preview: RulePreview {
                matching_stores: count("matchingStores"),
                already_owned: count("alreadyOwned"),
                store_names: read_array(preview.and_then(|preview| preview.get("storeNames")))
                    .iter()
                    .map(|name| read_text(Some(name), 500))
                    .filter(|name| !name.is_empty())
                    .collect(),
                previewed_at: read_text(preview.and_then(|preview| preview.get("previewedAt")), 40),
            },
        })
    }

    /// The plan as the proposal keeps it.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("fact".to_string(), self.fact.to_json());
        out.insert("ruleName".to_string(), json!(self.rule_name));
        if let Some(pattern) = &self.pattern.cloud_tag_pattern {
            out.insert("cloudTagPattern".to_string(), json!(pattern));
        }
        if let Some(pattern) = &self.pattern.name_regex_pattern {
            out.insert("nameRegexPattern".to_string(), json!(pattern));
        }
        out.insert(
            "owners".to_string(),
            Value::Array(self.owners.iter().map(NamedOwner::to_json).collect()),
        );
        out.insert("dataStoreIds".to_string(), json!(self.data_store_ids));
        out.insert(
            "preview".to_string(),
            json!({
                "matchingStores": self.preview.matching_stores,
                "alreadyOwned": self.preview.already_owned,
                "storeNames": self.preview.store_names,
                "previewedAt": self.preview.previewed_at,
            }),
        );
        Value::Object(out)
    }
}

/// `DATA_STORE_OWNER_TAG_KEYS`: tag keys that name who owns a resource, compared folded.
pub const OWNER_TAG_KEYS: [&str; 26] = [
    "owner",
    "owners",
    "owned-by",
    "ownedby",
    "owner-team",
    "owning-team",
    "team",
    "team-name",
    "squad",
    "contact",
    "owner-email",
    "contact-email",
    "email",
    "maintainer",
    "maintainers",
    "data-owner",
    "data-steward",
    "steward",
    "technical-owner",
    "business-owner",
    "responsible",
    "point-of-contact",
    "poc",
    "created-by",
    "createdby",
    "creator",
];

/// `text.replace(new RegExp(pattern, flags), replacement)`, as JavaScript does it; `text` as it
/// is should the pattern not compile, which none of this module's does.
fn js_replace(text: &str, pattern: &str, flags: &str, replacement: &str) -> String {
    let Ok(regex) = JsRegExp::compile(pattern, flags) else {
        return text.to_string();
    };
    let found = if regex.global {
        regex.find_all(text)
    } else {
        regex.match_at(text, 0, false).into_iter().collect()
    };
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for found in found {
        out.push_str(&text[at..found.byte_start]);
        out.push_str(&ou_sandbox::js::regexp::expand_replacement(
            replacement,
            text,
            &found,
        ));
        at = found.byte_end;
    }
    out.push_str(&text[at..]);
    out
}

/// `foldOwnerTagKey`: a tag key as it is compared - lower case, its separators one "-".
pub fn fold_owner_tag_key(key: &str) -> String {
    let folded = js_replace(&js_trim(key).to_lowercase(), r"[\s_.:/]+", "g", "-");
    let folded = js_replace(&folded, "-+", "g", "-");
    js_replace(&folded, "^-|-$", "g", "")
}

/// `isOwnerTagKey`: whether a tag's key names who owns the resource - one of
/// [`OWNER_TAG_KEYS`], also under a prefix of the team's own ("acme:owner", "app/team").
pub fn is_owner_tag_key(key: &str) -> bool {
    let folded = fold_owner_tag_key(key);
    if folded.is_empty() {
        return false;
    }
    OWNER_TAG_KEYS
        .iter()
        .any(|owner_key| folded == *owner_key || folded.ends_with(&format!("-{owner_key}")))
}

/// `foldOwnerName`: a team's name, a code owners handle or a tag's value as names are compared -
/// lower case, an "@org/" or "org/" handle's team part only, every run of separators one space.
pub fn fold_owner_name(name: &str) -> String {
    let mut text = js_trim(name).to_lowercase();
    if let Some(rest) = text.strip_prefix('@') {
        text = rest.to_string();
    }
    if let Some(slash) = text.rfind('/') {
        text = text[slash + 1..].to_string();
    }
    let text = js_replace(&text, r"[\s_.\-:]+", "g", " ");
    let text = js_replace(&text, r"\s+", "g", " ");
    js_trim(&text).to_string()
}

/// `getOwnerNameForms`: the forms of a name a team may go by - as written, and without a last
/// word that only says it is a team ("payments team" is "payments" too).
pub fn owner_name_forms(name: &str) -> Vec<String> {
    let folded = fold_owner_name(name);
    if folded.is_empty() {
        return Vec::new();
    }
    let words: Vec<&str> = folded.split(' ').collect();
    let last = words.last().copied().unwrap_or_default();
    let mut forms = vec![folded.clone()];
    if words.len() > 1 && ["team", "squad", "group", "crew"].contains(&last) {
        forms.push(words[..words.len() - 1].join(" "));
    }
    forms
}

/// `findEmailAddresses`: the email addresses in a text, lower case, each once.
pub fn find_email_addresses(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    // Bounded: a tag's value or an actor is short, and is read no further.
    let Ok(regex) = JsRegExp::compile(
        r"[a-z0-9._%+-]{1,64}@[a-z0-9-]{1,63}(?:\.[a-z0-9-]{1,63})+",
        "gi",
    ) else {
        return found;
    };
    let text = utf16_prefix(text, 1000);
    for matched in regex.find_all(text) {
        let email = text[matched.byte_start..matched.byte_end].to_lowercase();
        let email = email.trim_end_matches(['.', '-']).to_string();
        if !found.contains(&email) {
            found.push(email);
        }
    }
    found
}

/// `GENERIC_NAME_PREFIXES`: the words a store's name may start with that say nothing of who
/// owns it - a kind, a stage, a cloud - so no rule is made of them.
const GENERIC_NAME_PREFIXES: &[&str] = &[
    "prod",
    "production",
    "prd",
    "staging",
    "stage",
    "stg",
    "dev",
    "development",
    "test",
    "testing",
    "qa",
    "uat",
    "sandbox",
    "demo",
    "tmp",
    "temp",
    "backup",
    "backups",
    "bak",
    "logs",
    "log",
    "data",
    "db",
    "database",
    "bucket",
    "storage",
    "store",
    "default",
    "shared",
    "common",
    "public",
    "private",
    "internal",
    "my",
    "new",
    "old",
    "archive",
    "aws",
    "gcp",
    "azure",
    "s3",
    "gcs",
    "cdn",
    "terraform",
    "tf",
    "cloudtrail",
    "config",
    "us",
    "eu",
    "ap",
    "global",
];

/// The shortest name prefix a rule is made of (`MIN_NAME_PREFIX_LENGTH`).
const MIN_NAME_PREFIX_LENGTH: usize = 3;

/// `getStoreNamePrefix`: the start of a store's name an owner rule could match - its first word,
/// where the name has more than one ("payments-ledger" starts "payments-"). None for a one-word
/// name, a short word or a word that says nothing of who owns it.
pub fn store_name_prefix(name: &str) -> Option<String> {
    let text = js_trim(name).to_lowercase();
    let regex = JsRegExp::compile(r"^([a-z][a-z0-9]{1,62})([-_.])[a-z0-9]", "").ok()?;
    let found = regex.match_at(&text, 0, false)?;
    let word = found.groups.get(1).cloned().flatten()?;
    let separator = found.groups.get(2).cloned().flatten()?;
    if word.len() < MIN_NAME_PREFIX_LENGTH || GENERIC_NAME_PREFIXES.contains(&word.as_str()) {
        return None;
    }
    Some(format!("{word}{separator}"))
}

/// The most tags a resource keeps (`CLOUD_TAGS_MAX`).
const CLOUD_TAGS_MAX: usize = 50;
/// The longest tag key kept (`CLOUD_TAG_KEY_MAX_LENGTH`).
const CLOUD_TAG_KEY_MAX_LENGTH: usize = 128;
/// The longest tag value kept (`CLOUD_TAG_VALUE_MAX_LENGTH`).
const CLOUD_TAG_VALUE_MAX_LENGTH: usize = 256;

/// `asText`: strings trimmed, numbers and booleans as written.
fn tag_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => js_trim(text).to_string(),
        Some(number @ Value::Number(_)) => js_string(number),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

/// `readCloudTags`: the tags kept on a row, read back - a `{ key: value }` map, as a store keeps
/// them (`normalizeCloudTags` wrote them so), with at most [`CLOUD_TAGS_MAX`] of them, keys and
/// values clamped and empty keys dropped. In the order they were read. Anything else - AWS's
/// `[{ Key, Value }]` list too, which only `normalizeCloudTags` reads - is no tags.
pub fn read_cloud_tags(value: Option<&Value>) -> Vec<(String, String)> {
    let mut tags: Vec<(String, String)> = Vec::new();
    let mut add = |key: Option<&Value>, value: Option<&Value>| {
        if tags.len() >= CLOUD_TAGS_MAX {
            return;
        }
        let name = utf16_prefix(&tag_text(key), CLOUD_TAG_KEY_MAX_LENGTH).to_string();
        if name.is_empty() || tags.iter().any(|(known, _)| *known == name) {
            return;
        }
        let text = utf16_prefix(&tag_text(value), CLOUD_TAG_VALUE_MAX_LENGTH).to_string();
        tags.push((name, text));
    };
    if let Some(Value::Object(object)) = value {
        for (key, value) in object {
            add(Some(&Value::String(key.clone())), Some(value));
        }
    }
    tags
}

/// `Object.keys(tags).sort()`: the tags by key, as JavaScript sorts them.
pub fn sorted_tags(tags: &[(String, String)]) -> Vec<(String, String)> {
    let mut sorted = tags.to_vec();
    sorted.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    sorted
}

/// `getStoreOwnerRuleFacts`: what an owner rule could say of a store - each cloud tag whose key
/// names an owner, and the start of its name.
pub fn store_owner_rule_facts(name: &str, cloud_tags: Option<&Value>) -> Vec<RuleFact> {
    let mut facts: Vec<RuleFact> = sorted_tags(&read_cloud_tags(cloud_tags))
        .into_iter()
        .filter_map(|(key, value)| {
            let value = js_trim(&value).to_string();
            (!value.is_empty() && is_owner_tag_key(&key))
                .then_some(RuleFact::CloudTag { key, value })
        })
        .collect();
    if let Some(prefix) = store_name_prefix(name) {
        facts.push(RuleFact::NamePrefix { prefix });
    }
    facts
}

/// `getOwnersKey`: what makes two sets of owners the same - their kinds and ids, in order.
pub fn owners_key<'a>(owners: impl IntoIterator<Item = &'a OwnerRef>) -> String {
    let mut keys: Vec<String> = Vec::new();
    for owner in owners {
        let key = format!("{}:{}", owner.kind.as_str(), owner.id.to_lowercase());
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    keys.join("|")
}

/// `listOwnerNames`: the owners, by name, as a sentence lists them - "Payments and Alice".
pub fn list_owner_names<S: AsRef<str>>(names: &[S]) -> String {
    let kept: Vec<&str> = names
        .iter()
        .map(AsRef::as_ref)
        .filter(|name| !js_trim(name).is_empty())
        .collect();
    match kept.as_slice() {
        [] => String::new(),
        [one] => (*one).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `readText`: a text, held to `max_length`; "" for anything else.
fn read_text(value: Option<&Value>, max_length: usize) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| utf16_prefix(text, max_length).to_string())
        .unwrap_or_default()
}

/// `readOptionalText`.
fn read_optional_text(value: Option<&Value>, max_length: usize) -> Option<String> {
    Some(read_text(value, max_length)).filter(|text| !text.is_empty())
}

fn read_array(value: Option<&Value>) -> Vec<Value> {
    value.and_then(Value::as_array).cloned().unwrap_or_default()
}

/// `readDataStoreOwnerRef`.
pub fn read_owner_ref(value: &Value) -> Option<OwnerRef> {
    let raw = value.as_object()?;
    let kind = raw
        .get("kind")
        .and_then(Value::as_str)
        .and_then(OwnerKind::parse)?;
    let id = read_text(raw.get("id"), 100);
    (!id.is_empty()).then_some(OwnerRef { kind, id })
}

fn read_evidence(value: &Value) -> Option<Evidence> {
    let raw = value.as_object()?;
    let source = raw
        .get("source")
        .and_then(Value::as_str)
        .and_then(EvidenceSource::parse)?;
    let id = read_text(raw.get("id"), 20);
    if id.is_empty() {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    let change_count = raw
        .get("changeCount")
        .and_then(Value::as_f64)
        .filter(|count| count.is_finite())
        .map(|count| count as i64);
    Some(Evidence {
        id,
        source: Some(source),
        tag_key: read_optional_text(raw.get("tagKey"), 500),
        tag_value: read_optional_text(raw.get("tagValue"), 500),
        service_id: read_optional_text(raw.get("serviceId"), 100),
        service_name: read_optional_text(raw.get("serviceName"), 500),
        is_service_telemetry: raw.get("isServiceTelemetry") == Some(&Value::Bool(true)),
        repository_name: read_optional_text(raw.get("repositoryName"), 500),
        file_path: read_optional_text(raw.get("filePath"), 500),
        code_owners_path: read_optional_text(raw.get("codeOwnersPath"), 500),
        code_owner: read_optional_text(raw.get("codeOwner"), 500),
        operation: read_optional_text(raw.get("operation"), 500),
        change_count,
        last_changed_at: read_optional_text(raw.get("lastChangedAt"), 40),
        owners: read_array(raw.get("owners"))
            .iter()
            .filter_map(read_owner_ref)
            .collect(),
        unmatched: raw
            .get("unmatched")
            .and_then(Value::as_str)
            .and_then(Unmatched::parse),
    })
}

fn read_candidate(value: &Value) -> Option<Candidate> {
    let owner = read_owner_ref(value)?;
    let raw = value.as_object()?;
    let reference = read_text(raw.get("ref"), 20);
    if reference.is_empty() {
        return None;
    }
    Some(Candidate {
        kind: owner.kind,
        id: owner.id,
        reference,
        name: read_text(raw.get("name"), 500),
        evidence_ids: read_array(raw.get("evidenceIds"))
            .iter()
            .map(|id| read_text(Some(id), 20))
            .filter(|id| !id.is_empty())
            .collect(),
        can_open_store: raw.get("canOpenStore") != Some(&Value::Bool(false)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_key_names_an_owner_folded_and_under_a_prefix() {
        assert!(is_owner_tag_key("Owner"));
        assert!(is_owner_tag_key("owner_email"));
        assert!(is_owner_tag_key("acme:owner"));
        assert!(is_owner_tag_key("app/Team"));
        assert!(is_owner_tag_key(" Data.Steward "));
        assert!(!is_owner_tag_key("env"));
        assert!(!is_owner_tag_key("teamwork"));
        assert!(!is_owner_tag_key(":::"));
        assert_eq!(fold_owner_tag_key("--A__B..c--"), "a-b-c");
    }

    #[test]
    fn a_name_folds_to_its_team_part_and_its_short_form() {
        assert_eq!(fold_owner_name("@acme/payments-team"), "payments team");
        assert_eq!(fold_owner_name("  Payments Team "), "payments team");
        assert_eq!(
            owner_name_forms("Payments Team"),
            vec!["payments team", "payments"]
        );
        assert_eq!(owner_name_forms("team"), vec!["team"]);
        assert!(owner_name_forms(" @ ").is_empty());
    }

    #[test]
    fn email_addresses_are_found_lower_case_and_once() {
        assert_eq!(
            find_email_addresses("User@Example.com, user2@example.co.uk; user@example.com."),
            vec!["user@example.com", "user2@example.co.uk"]
        );
        assert_eq!(
            find_email_addresses("arn:aws:sts::1:assumed-role/admin/user@example.com-"),
            vec!["user@example.com"]
        );
        assert!(find_email_addresses("payments").is_empty());
    }

    #[test]
    fn a_name_prefix_is_a_first_word_that_says_who_owns_it() {
        assert_eq!(
            store_name_prefix("Payments-Ledger").as_deref(),
            Some("payments-")
        );
        assert_eq!(store_name_prefix("billing_eu").as_deref(), Some("billing_"));
        assert_eq!(store_name_prefix("prod-ledger"), None);
        assert_eq!(store_name_prefix("ab-ledger"), None);
        assert_eq!(store_name_prefix("ledger"), None);
        assert_eq!(store_name_prefix("ledger-"), None);
    }

    #[test]
    fn rule_facts_are_the_owner_tags_by_key_then_the_name_prefix() {
        let facts = store_owner_rule_facts(
            "payments-ledger",
            Some(&json!({ "team": " payments ", "env": "prod", "Owner": "" })),
        );
        assert_eq!(
            facts,
            vec![
                RuleFact::CloudTag {
                    key: "team".to_string(),
                    value: "payments".to_string()
                },
                RuleFact::NamePrefix {
                    prefix: "payments-".to_string()
                },
            ]
        );
        assert_eq!(facts[0].key(), "tag:team=payments");
        assert_eq!(
            facts[0].pattern().cloud_tag_pattern.as_deref(),
            Some("^team=payments$")
        );
        assert_eq!(
            RuleFact::NamePrefix {
                prefix: "a.b-".to_string()
            }
            .pattern()
            .name_regex_pattern
            .as_deref(),
            Some(r"^a\.b-")
        );
        // A store keeps its tags as a map, values read as written; a list is no tags, as in
        // Node's `readCloudTags`.
        assert_eq!(
            read_cloud_tags(Some(&json!({ "team": " ops ", "n": 5, "": "x" }))),
            vec![
                ("n".to_string(), "5".to_string()),
                ("team".to_string(), "ops".to_string())
            ]
        );
        assert!(read_cloud_tags(Some(&json!([{ "Key": "team", "Value": "ops" }]))).is_empty());
    }

    #[test]
    fn owners_and_names_read_as_a_sentence_and_a_key() {
        assert_eq!(
            list_owner_names(&["Payments", "", "Example User", "Second User"]),
            "Payments, Example User and Second User"
        );
        assert_eq!(list_owner_names(&["Payments"]), "Payments");
        assert_eq!(list_owner_names::<&str>(&[]), "");
        let owners = [
            OwnerRef::user("B"),
            OwnerRef::team("a"),
            OwnerRef::user("b"),
        ];
        assert_eq!(owners_key(&owners), "Team:a|User:b");
    }

    #[test]
    fn a_plan_reads_back_what_it_wrote() {
        let candidate = Candidate {
            kind: OwnerKind::Team,
            id: "t1".to_string(),
            reference: "T1".to_string(),
            name: "Payments".to_string(),
            evidence_ids: vec!["E1".to_string()],
            can_open_store: false,
        };
        let plan = OwnersPlan {
            data_store_id: "s1".to_string(),
            data_store_name: "ledger".to_string(),
            owners: vec![candidate.clone()],
            confidence: Confidence::High,
            reason: "Tagged.".to_string(),
            disagreement: String::new(),
            rests_on: vec!["E1".to_string()],
            evidence: vec![Evidence {
                id: "E1".to_string(),
                source: Some(EvidenceSource::CloudTag),
                tag_key: Some("team".to_string()),
                tag_value: Some("payments".to_string()),
                owners: vec![OwnerRef::team("t1")],
                ..Evidence::default()
            }],
            candidates: vec![candidate],
            rule_facts: vec![RuleFact::CloudTag {
                key: "team".to_string(),
                value: "payments".to_string(),
            }],
            is_sensitive: true,
        };
        let json = plan.to_json();
        assert_eq!(OwnersPlan::read(Some(&json)), Some(plan));
        assert_eq!(
            OwnersPlan::read(Some(&json!({ "dataStoreId": "s1", "owners": [] }))),
            None
        );
    }
}
