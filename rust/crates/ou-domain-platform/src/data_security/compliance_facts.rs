//! What the compliance paperwork is drafted from (Node's `Types/DataSecurity/ComplianceFacts.ts`,
//! #10375, at `9d77202ce4e`): the facts Data Security's code read of a store, as a draft keeps
//! them, read back and hashed.
//!
//! A fact has two names. Its id (`F3`) is what one draft's answer cites; it is given again on
//! every read, in the order the facts were read. Its key (`service:<id>`, `store`) says what it
//! is about, and stays the same from one read to the next: a confirmed draft keeps the keys of
//! the facts it rests on, and is redrafted only when one of them changed ([`facts_hash`] over
//! those keys).
//!
//! A fact is kept as the JSON object Node wrote; [`read_compliance_fact`] reads one back as this
//! build reads it - every field of its kind, held to its length - and leaves out what it cannot
//! read rather than guess at it. What drafts the facts, and holds a draft's words to them, is
//! OneUptime AI's work (`RecordOfProcessingDossier`, `holdTextToFacts`).

use super::ai::data::Data;
use super::ai::facts::sha256_hex;
use serde_json::{json, Map, Number, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

/// The kinds of fact (`ComplianceFactKind`), as they are stored.
pub mod kind {
    /// What the store holds: its data types, their categories, its sensitivity and about how
    /// many records.
    pub const STORE_HOLDS: &str = "StoreHolds";
    /// What the store is: its name, kind, provider and environment, and its description.
    pub const STORE_IDENTITY: &str = "StoreIdentity";
    /// Its cloud tags.
    pub const STORE_TAGS: &str = "StoreTags";
    /// Where it is: its region and that region's country, where it is copied to, and whose data
    /// it holds.
    pub const LOCATION: &str = "Location";
    /// A service the service map shows using it.
    pub const SERVICE_USE: &str = "ServiceUse";
    /// A host outside the project that a service using the store calls.
    pub const EXTERNAL_HOST: &str = "ExternalHost";
    /// An AI provider the store's data, or a service using it, is sent to.
    pub const AI_PROVIDER: &str = "AiProvider";
    /// A copy of the store's data in another store, or the other way round.
    pub const COPY: &str = "Copy";
    /// How it is backed up and recovered.
    pub const BACKUPS: &str = "Backups";
    /// How long OneUptime keeps a telemetry store's records.
    pub const TELEMETRY_RETENTION: &str = "TelemetryRetention";
    /// The repository and files that declare it as code.
    pub const DECLARED_CODE: &str = "DeclaredCode";
    /// How exposed it is.
    pub const EXPOSURE: &str = "Exposure";
    /// How it is encrypted, at rest and in transit.
    pub const ENCRYPTION: &str = "Encryption";
    /// Who can reach it, counted.
    pub const REACH: &str = "Reach";
    /// One of its open issues.
    pub const OPEN_ISSUE: &str = "OpenIssue";
    /// One of its issues fixed lately.
    pub const FIXED_ISSUE: &str = "FixedIssue";
    /// What its record of processing says of one field.
    pub const RECORD_ENTRY: &str = "RecordEntry";
    /// A framework requirement's scope.
    pub const REQUIREMENT_SCOPE: &str = "RequirementScope";
    /// A check that is evidence for a requirement, and where it stands.
    pub const CHECK_STATE: &str = "CheckState";
    /// A requirement's issues in the period.
    pub const ISSUE_HISTORY: &str = "IssueHistory";
    /// An accepted risk under a requirement.
    pub const ACCEPTED_RISK: &str = "AcceptedRisk";
    /// A resource that turned a requirement off, and why.
    pub const TURNED_OFF: &str = "TurnedOff";
    /// One of an exposure's issues (#10377).
    pub const EXPOSURE_ISSUE: &str = "ExposureIssue";
    /// The window an exposure was open.
    pub const EXPOSURE_WINDOW: &str = "ExposureWindow";
    /// Whether an exposure's reads were logged, and who could read it.
    pub const EXPOSURE_READS: &str = "ExposureReads";
    /// A secret found in the store.
    pub const SECRET_FOUND: &str = "SecretFound";
    /// Where a person said the people live.
    pub const PEOPLE_LIVE_IN: &str = "PeopleLiveIn";
    /// A notice a breach law may ask for.
    pub const BREACH_OBLIGATION: &str = "BreachObligation";
    /// The US states' notices that may apply (#10952).
    pub const US_STATE_LAWS: &str = "UsStateLaws";
    /// Whether the organization holds the exposed data for another (#11513).
    pub const DATA_HELD_FOR: &str = "DataHeldFor";
}

/// `COMPLIANCE_FACT_KINDS`.
pub const COMPLIANCE_FACT_KINDS: [&str; 30] = [
    kind::STORE_HOLDS,
    kind::STORE_IDENTITY,
    kind::STORE_TAGS,
    kind::LOCATION,
    kind::SERVICE_USE,
    kind::EXTERNAL_HOST,
    kind::AI_PROVIDER,
    kind::COPY,
    kind::BACKUPS,
    kind::TELEMETRY_RETENTION,
    kind::DECLARED_CODE,
    kind::EXPOSURE,
    kind::ENCRYPTION,
    kind::REACH,
    kind::OPEN_ISSUE,
    kind::FIXED_ISSUE,
    kind::RECORD_ENTRY,
    kind::REQUIREMENT_SCOPE,
    kind::CHECK_STATE,
    kind::ISSUE_HISTORY,
    kind::ACCEPTED_RISK,
    kind::TURNED_OFF,
    kind::EXPOSURE_ISSUE,
    kind::EXPOSURE_WINDOW,
    kind::EXPOSURE_READS,
    kind::SECRET_FOUND,
    kind::PEOPLE_LIVE_IN,
    kind::BREACH_OBLIGATION,
    kind::US_STATE_LAWS,
    kind::DATA_HELD_FOR,
];

/// How long ago an issue was fixed, in buckets (`ComplianceRecency`): no fact changes by the
/// hour.
pub const COMPLIANCE_RECENCIES: [&str; 3] = ["Week", "Month", "Quarter"];

/// What a telemetry store's retention is kept by (`TelemetryRetentionSignal`), as stored.
pub mod signal {
    /// Logs.
    pub const LOGS: &str = "logs";
    /// Traces: exceptions and AI conversations are spans too.
    pub const TRACES: &str = "traces";
    /// Metrics.
    pub const METRICS: &str = "metrics";
    /// A RUM application's session replays.
    pub const SESSION_REPLAYS: &str = "sessionReplays";
}

/// `TelemetryRetentionSignal`'s values.
pub const TELEMETRY_RETENTION_SIGNALS: [&str; 4] = [
    signal::LOGS,
    signal::TRACES,
    signal::METRICS,
    signal::SESSION_REPLAYS,
];

/// The most facts one read keeps (`MAX_COMPLIANCE_FACTS`).
pub const MAX_COMPLIANCE_FACTS: usize = 120;
/// The longest text a fact keeps, in UTF-16 code units (`MAX_COMPLIANCE_FACT_TEXT_LENGTH`).
pub const MAX_COMPLIANCE_FACT_TEXT_LENGTH: usize = 600;
/// The most items a fact's list keeps (`MAX_FACT_LIST`).
const MAX_FACT_LIST: usize = 40;

/// `FACT_ID_PATTERN`: `/^[A-Z][0-9]{1,3}$/`.
fn is_fact_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let digits: Vec<char> = chars.collect();
    first.is_ascii_uppercase()
        && (1..=3).contains(&digits.len())
        && digits.iter().all(char::is_ascii_digit)
}

/// `text`: a string, held to the longest a fact keeps; `""` for anything else.
fn text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| {
            ou_database_agent::js::utf16_prefix(text, MAX_COMPLIANCE_FACT_TEXT_LENGTH).to_string()
        })
        .unwrap_or_default()
}

/// A number as JavaScript keeps it: a whole one as a whole number.
pub(crate) fn number_value(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.007_199_254_740_992e15 {
        // Whole, and within what a double holds exactly.
        #[allow(clippy::cast_possible_truncation)]
        return Value::Number(Number::from(value as i64));
    }
    Number::from_f64(value).map_or(Value::Null, Value::Number)
}

/// A finite number, as JavaScript reads `typeof value === "number" && Number.isFinite(value)`.
fn finite(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

/// `count`: a finite number not below zero, rounded; `0` otherwise.
fn count(value: Option<&Value>) -> Value {
    number_value(
        finite(value)
            .filter(|number| *number >= 0.0)
            .map_or(0.0, f64::round),
    )
}

/// `texts`: the non-empty strings of a list, at most 40, each held to its length.
fn texts(value: Option<&Value>) -> Value {
    let items: Vec<Value> = value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|item| !item.is_empty())
                .take(MAX_FACT_LIST)
                .map(|item| {
                    Value::String(
                        ou_database_agent::js::utf16_prefix(item, MAX_COMPLIANCE_FACT_TEXT_LENGTH)
                            .to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    Value::Array(items)
}

/// `pairs`: the `[string, string]` pairs of a list, at most 40, each held to its length.
fn pairs(value: Option<&Value>) -> Value {
    let held = |text: &str| {
        ou_database_agent::js::utf16_prefix(text, MAX_COMPLIANCE_FACT_TEXT_LENGTH).to_string()
    };
    let items: Vec<Value> = value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| match item.as_array().map(Vec::as_slice) {
                    Some([Value::String(name), Value::String(value)]) => {
                        Some(json!([held(name), held(value)]))
                    }
                    _ => None,
                })
                .take(MAX_FACT_LIST)
                .collect()
        })
        .unwrap_or_default();
    Value::Array(items)
}

/// One fact as it is read, its fields put in as its kind has them; a field with no value (an
/// `undefined` in Node's object) is left out.
struct Read<'a> {
    kept: &'a Map<String, Value>,
    fact: Map<String, Value>,
}

impl Read<'_> {
    fn put(&mut self, name: &str, value: Value) -> &mut Self {
        self.fact.insert(name.to_string(), value);
        self
    }

    /// `text(value[name])`.
    fn text(&mut self, name: &str) -> &mut Self {
        let read = text(self.kept.get(name));
        self.put(name, Value::String(read))
    }

    /// `optionalText(value[name])`.
    fn optional_text(&mut self, name: &str) -> &mut Self {
        let read = text(self.kept.get(name));
        if !read.is_empty() {
            self.put(name, Value::String(read));
        }
        self
    }

    /// `count(value[name])`.
    fn count(&mut self, name: &str) -> &mut Self {
        let read = count(self.kept.get(name));
        self.put(name, read)
    }

    /// `optionalNumber(value[name])`.
    fn optional_number(&mut self, name: &str) -> &mut Self {
        if let Some(number) = finite(self.kept.get(name)) {
            self.put(name, number_value(number));
        }
        self
    }

    /// `optionalFlag(value[name])`.
    fn optional_flag(&mut self, name: &str) -> &mut Self {
        if let Some(flag) = self.kept.get(name).and_then(Value::as_bool) {
            self.put(name, Value::Bool(flag));
        }
        self
    }

    /// `value[name] === true`.
    fn flag(&mut self, name: &str) -> &mut Self {
        let set = self.is(name);
        self.put(name, Value::Bool(set))
    }

    /// `texts(value[name])`.
    fn texts(&mut self, name: &str) -> &mut Self {
        let read = texts(self.kept.get(name));
        self.put(name, read)
    }

    /// Whether `value[name] === true`.
    fn is(&self, name: &str) -> bool {
        self.kept.get(name) == Some(&Value::Bool(true))
    }

    /// `text(value[name]) || undefined`, as a spread puts it.
    fn text_or_none(&mut self, name: &str) -> &mut Self {
        self.optional_text(name)
    }
}

/// `readComplianceFact`: a fact as it was kept, or `None` - one this build cannot read is left
/// out rather than guessed at.
pub fn read_compliance_fact(value: &Value) -> Option<Value> {
    let kept = value.as_object()?;
    let id = text(kept.get("id"));
    let key = text(kept.get("key"));
    let fact_kind = kept.get("kind").and_then(Value::as_str)?;
    if !is_fact_id(&id) || key.is_empty() || !COMPLIANCE_FACT_KINDS.contains(&fact_kind) {
        return None;
    }
    let mut read = Read {
        kept,
        fact: Map::new(),
    };
    read.put("id", Value::String(id))
        .put("key", Value::String(key))
        .put("kind", Value::String(fact_kind.to_string()));
    match fact_kind {
        kind::STORE_HOLDS => {
            read.texts("dataTypes")
                .texts("categories")
                .text("sensitivity")
                .optional_number("records");
        }
        kind::STORE_IDENTITY => {
            read.text("name")
                .text("storeKind")
                .optional_text("provider")
                .optional_text("environment")
                .optional_text("description");
        }
        kind::STORE_TAGS => {
            let tags = pairs(kept.get("tags"));
            read.put("tags", tags);
        }
        kind::LOCATION => {
            read.optional_text("region")
                .optional_text("country")
                .optional_flag("isInEea")
                .texts("replicationRegions")
                .texts("subjectCountries");
        }
        kind::SERVICE_USE => {
            read.text("service").optional_text("description");
        }
        kind::EXTERNAL_HOST => {
            read.text("host").text("via");
        }
        kind::AI_PROVIDER => {
            read.text("provider").optional_text("via");
        }
        kind::COPY => {
            read.text("otherStore")
                .optional_text("otherRegion")
                .optional_text("otherCountry")
                .optional_text("otherEnvironment")
                .flag("isCopyOfThisStore");
        }
        kind::BACKUPS => {
            read.optional_flag("backupsEnabled")
                .optional_number("backupRetentionDays")
                .optional_flag("pointInTimeRecovery")
                .optional_flag("versioning")
                .optional_flag("softDelete")
                .optional_flag("deletionProtection");
        }
        kind::TELEMETRY_RETENTION => {
            let signal = kept.get("signal").and_then(Value::as_str)?;
            if !TELEMETRY_RETENTION_SIGNALS.contains(&signal) {
                return None;
            }
            read.put("signal", Value::String(signal.to_string()))
                .count("days")
                .optional_number("maxDays");
        }
        kind::DECLARED_CODE => {
            read.text("repository").texts("paths").text("codeKind");
        }
        kind::EXPOSURE => {
            read.text("exposure")
                .flag("isPublicByDesign")
                .optional_text("publicReason");
        }
        kind::ENCRYPTION => {
            read.optional_flag("encryptedAtRest")
                .optional_flag("customerManagedKey")
                .optional_flag("encryptionInTransitEnforced")
                .optional_text("minimumTlsVersion");
        }
        kind::REACH => {
            read.count("identities")
                .count("publicGrants")
                .count("externalGrants")
                .count("writeGrants")
                .count("servicesSeen");
        }
        kind::OPEN_ISSUE => {
            read.text("title").text("checkId").text("severity");
        }
        kind::FIXED_ISSUE => {
            let fixed = kept
                .get("fixed")
                .and_then(Value::as_str)
                .filter(|fixed| COMPLIANCE_RECENCIES.contains(fixed))
                .unwrap_or("Quarter")
                .to_string();
            read.text("title")
                .text("checkId")
                .put("fixed", Value::String(fixed));
        }
        kind::RECORD_ENTRY => {
            read.text("field").text("value").text("status");
        }
        kind::REQUIREMENT_SCOPE => {
            read.count("stores")
                .texts("storeNames")
                .text("framework")
                .text("requirement");
        }
        kind::CHECK_STATE => {
            read.count("checks")
                .texts("failingChecks")
                .count("failingStores")
                .count("openIssues");
        }
        kind::ISSUE_HISTORY => {
            read.count("periodInDays")
                .count("opened")
                .count("fixed")
                .count("stillOpen")
                .optional_number("medianHoursToFix")
                .optional_number("medianDaysToFix");
        }
        kind::ACCEPTED_RISK => {
            read.text("issueTitle")
                .text("store")
                .text("reason")
                .optional_text("until");
        }
        kind::TURNED_OFF => {
            read.text("resource")
                .text("resourceKind")
                .text("reason")
                .flag("isWholeFramework");
        }
        kind::EXPOSURE_ISSUE => {
            read.text("title")
                .text("checkId")
                .text("severity")
                .text("status")
                .optional_text("firstDetectedAt")
                .optional_text("resolvedAt");
        }
        kind::EXPOSURE_WINDOW => {
            read.text("foundAt")
                .text("start")
                .flag("startIsExact")
                .optional_text("startOperation")
                .optional_text("end")
                .optional_text("endKind")
                .flag("isStillOpen")
                .count("hours")
                .count("days");
        }
        kind::EXPOSURE_READS => {
            read.text("logged")
                .flag("isPublic")
                .count("outsideAccounts")
                .count("outsideAccountsUsedInWindow")
                .flag("isTreatedAsRead");
            if read.is("logsRead") {
                read.put("logsRead", Value::Bool(true))
                    .flag("logsComplete")
                    .count("logFilesRead")
                    .text_or_none("logsReadThrough")
                    .count("readsFromOutside")
                    .count("anonymousReads")
                    .count("anonymousAddresses")
                    .count("outsideAccountReads")
                    .count("outsideAccountsThatRead")
                    .count("unplacedReads")
                    .count("objectsReadFromOutside")
                    .text_or_none("sentToOutside")
                    .count("listingsFromOutside");
            }
        }
        kind::SECRET_FOUND => {
            read.text("dataType")
                .text("location")
                .optional_text("locationKind")
                .flag("isStillThere");
        }
        kind::PEOPLE_LIVE_IN => {
            read.texts("places");
        }
        kind::BREACH_OBLIGATION => {
            read.text("ruleId")
                .text("family")
                .text("law")
                .text("status")
                .text("action")
                .text("recipient")
                .text("deadline")
                .optional_number("deadlineAmount")
                .text("deadlineUnit")
                .optional_text("dueAt")
                .text("countsFrom")
                .texts("checks");
            if read.is("toDataOwner") {
                read.put("toDataOwner", Value::Bool(true))
                    .optional_text("deadlineWords")
                    .optional_text("note");
            }
        }
        kind::US_STATE_LAWS => {
            read.count("states").count("notices");
        }
        kind::DATA_HELD_FOR => {
            read.flag("forAnother");
        }
        _ => return None,
    }
    Some(Value::Object(read.fact))
}

/// `readComplianceFacts`: every fact that could be read, at most [`MAX_COMPLIANCE_FACTS`] of
/// the list, each id once.
pub fn read_compliance_facts(value: Option<&Value>) -> Vec<Value> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut ids: HashSet<String> = HashSet::new();
    let mut facts = Vec::new();
    for item in items.iter().take(MAX_COMPLIANCE_FACTS) {
        let Some(fact) = read_compliance_fact(item) else {
            continue;
        };
        let id = fact_text(&fact, "id").to_string();
        if ids.insert(id) {
            facts.push(fact);
        }
    }
    facts
}

/// A fact's text field.
pub fn fact_text<'a>(fact: &'a Value, name: &str) -> &'a str {
    fact.get(name).and_then(Value::as_str).unwrap_or_default()
}

/// `getFactContent`: a fact as data, without its id - what it says, whatever it was called in a
/// read.
pub fn fact_content(fact: &Value) -> Value {
    let mut content = fact.as_object().cloned().unwrap_or_default();
    content.remove("id");
    Value::Object(content)
}

/// A JSON value as [`Data`], to be written as `toStableJsonText` writes it.
pub(crate) fn data_of(value: &Value) -> Data {
    match value {
        Value::Null => Data::Null,
        Value::Bool(flag) => Data::Bool(*flag),
        Value::Number(number) => Data::Number(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => Data::text(text.as_str()),
        Value::Array(items) => Data::List(items.iter().map(data_of).collect()),
        Value::Object(fields) => Data::Object(
            fields
                .iter()
                .map(|(name, value)| (name.clone(), data_of(value)))
                .collect(),
        ),
    }
}

/// `getFactsHash`: what a set of facts says, in sixty-four hex digits, by their keys - the same
/// facts read twice, under other ids or in another order, hash the same, and a key the facts no
/// longer hold hashes as missing.
pub fn facts_hash(facts: &[Value], keys: &[String]) -> String {
    let mut by_key: HashMap<&str, &Value> = HashMap::new();
    for fact in facts {
        // A later fact of one key stands for it, as a `Map` built from the list keeps it.
        by_key.insert(fact_text(fact, "key"), fact);
    }
    // `[...new Set(keys)].sort()`: by UTF-16 code unit.
    let mut sorted: Vec<&String> = keys.iter().collect::<BTreeSet<_>>().into_iter().collect();
    sorted.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let contents: Vec<Value> = sorted
        .into_iter()
        .map(|key| match by_key.get(key.as_str()) {
            Some(fact) => fact_content(fact),
            None => json!({ "key": key, "missing": true }),
        })
        .collect();
    sha256_hex(&data_of(&Value::Array(contents)).to_stable_text())
}

/// `getFactKeys`: the keys of the facts an answer cited by id, each known id once.
pub fn fact_keys(facts: &[Value], ids: &[String]) -> Vec<String> {
    let by_id: HashMap<&str, &Value> = facts
        .iter()
        .map(|fact| (fact_text(fact, "id"), fact))
        .collect();
    let mut keys: Vec<String> = Vec::new();
    for id in ids {
        let cited = ou_database_agent::js::js_trim(id).to_uppercase();
        if let Some(fact) = by_id.get(cited.as_str()) {
            let key = fact_text(fact, "key");
            if !keys.iter().any(|known| known == key) {
                keys.push(key.to_string());
            }
        }
    }
    keys
}

/// The facts of a list that `keys` name (`factsOf`).
pub fn facts_of(facts: &[Value], keys: &[String]) -> Vec<Value> {
    facts
        .iter()
        .filter(|fact| keys.iter().any(|key| key == fact_text(fact, "key")))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fact_is_read_as_its_kind_has_it_and_one_this_build_cannot_read_is_left_out() {
        let fact = read_compliance_fact(&json!({
            "id": "F1",
            "key": "store",
            "kind": "StoreHolds",
            "dataTypes": ["Email address", "", 3, "IBAN"],
            "categories": "Financial",
            "sensitivity": "Restricted",
            "records": 12000,
            "planted": "words a model wrote",
        }));
        assert_eq!(
            fact,
            Some(json!({
                "id": "F1",
                "key": "store",
                "kind": "StoreHolds",
                "dataTypes": ["Email address", "IBAN"],
                "categories": [],
                "sensitivity": "Restricted",
                "records": 12000,
            }))
        );
        // An id no draft cites, no key, a kind nobody wrote: none of them is a fact.
        for kept in [
            json!({ "id": "f1", "key": "store", "kind": "StoreHolds" }),
            json!({ "id": "F1234", "key": "store", "kind": "StoreHolds" }),
            json!({ "id": "F1", "key": "", "kind": "StoreHolds" }),
            json!({ "id": "F1", "key": "store", "kind": "Gossip" }),
            json!({ "id": "F1", "key": "store", "kind": "TelemetryRetention", "signal": "dreams" }),
            json!(["F1"]),
        ] {
            assert_eq!(read_compliance_fact(&kept), None, "{kept}");
        }
    }

    #[test]
    fn counts_are_rounded_and_what_is_not_a_count_is_none() {
        let fact = read_compliance_fact(&json!({
            "id": "R2",
            "key": "reach",
            "kind": "Reach",
            "identities": 4.6,
            "publicGrants": -2,
            "externalGrants": "3",
            "writeGrants": 1,
        }))
        .unwrap_or_default();
        assert_eq!(fact["identities"], 5);
        assert_eq!(fact["publicGrants"], 0);
        assert_eq!(fact["externalGrants"], 0);
        assert_eq!(fact["writeGrants"], 1);
        assert_eq!(fact["servicesSeen"], 0);
    }

    #[test]
    fn a_fact_s_optional_fields_are_left_out_when_they_say_nothing() {
        let fact = read_compliance_fact(&json!({
            "id": "L1",
            "key": "location",
            "kind": "Location",
            "region": "",
            "country": "DE",
            "isInEea": "yes",
            "subjectCountries": ["DE", "FR"],
        }))
        .unwrap_or_default();
        assert_eq!(
            fact,
            json!({
                "id": "L1",
                "key": "location",
                "kind": "Location",
                "country": "DE",
                "replicationRegions": [],
                "subjectCountries": ["DE", "FR"],
            })
        );
        let reads = read_compliance_fact(&json!({
            "id": "E1", "key": "reads", "kind": "ExposureReads", "logged": "partly",
            "logsComplete": true,
        }))
        .unwrap_or_default();
        assert!(reads.get("logsComplete").is_none(), "{reads}");
        let reads = read_compliance_fact(&json!({
            "id": "E1", "key": "reads", "kind": "ExposureReads", "logsRead": true,
            "logsReadThrough": "",
        }))
        .unwrap_or_default();
        assert_eq!(reads["logsRead"], true);
        assert_eq!(reads["logsComplete"], false);
        assert!(reads.get("logsReadThrough").is_none(), "{reads}");
    }

    #[test]
    fn a_list_keeps_each_id_once() {
        let facts = read_compliance_facts(Some(&json!([
            { "id": "F1", "key": "a", "kind": "DataHeldFor", "forAnother": true },
            { "id": "F1", "key": "b", "kind": "DataHeldFor" },
            { "id": "F2", "key": "b", "kind": "DataHeldFor" },
            "noise",
        ])));
        assert_eq!(facts.len(), 2);
        assert_eq!(facts[0]["forAnother"], true);
        assert_eq!(facts[1]["forAnother"], false);
        assert!(read_compliance_facts(Some(&json!({}))).is_empty());
        assert!(read_compliance_facts(None).is_empty());
    }

    #[test]
    fn the_same_facts_hash_the_same_under_other_ids_and_in_another_order() {
        let first = read_compliance_facts(Some(&json!([
            { "id": "F1", "key": "store", "kind": "StoreHolds", "sensitivity": "Restricted",
              "dataTypes": ["Email address"] },
            { "id": "F2", "key": "service:1", "kind": "ServiceUse", "service": "checkout" },
        ])));
        let again = read_compliance_facts(Some(&json!([
            { "id": "S9", "key": "service:1", "kind": "ServiceUse", "service": "checkout" },
            { "id": "S8", "key": "store", "kind": "StoreHolds", "sensitivity": "Restricted",
              "dataTypes": ["Email address"] },
        ])));
        let keys = vec!["store".to_string(), "service:1".to_string()];
        assert_eq!(facts_hash(&first, &keys), facts_hash(&again, &keys));
        assert_eq!(facts_hash(&first, &keys).len(), 64);
        // A key the facts no longer hold hashes as missing, so the hash changes.
        let gone = vec!["store".to_string(), "service:2".to_string()];
        assert_ne!(facts_hash(&first, &keys), facts_hash(&first, &gone));
        // What Node hashes: the facts' content, sorted by key, in stable JSON.
        assert_eq!(
            facts_hash(&first, &["store".to_string()]),
            sha256_hex(
                r#"[{"categories":[],"dataTypes":["Email address"],"key":"store","kind":"StoreHolds","sensitivity":"Restricted"}]"#
            )
        );
        assert_eq!(
            facts_hash(&[], &["store".to_string()]),
            sha256_hex(r#"[{"key":"store","missing":true}]"#)
        );
    }

    #[test]
    fn an_answer_s_citations_are_read_to_the_keys_of_the_facts_they_name() {
        let facts = read_compliance_facts(Some(&json!([
            { "id": "F1", "key": "store", "kind": "DataHeldFor" },
            { "id": "F2", "key": "service:1", "kind": "DataHeldFor" },
        ])));
        assert_eq!(
            fact_keys(
                &facts,
                &[
                    " f2 ".to_string(),
                    "F1".to_string(),
                    "F2".to_string(),
                    "F7".to_string()
                ]
            ),
            vec!["service:1".to_string(), "store".to_string()]
        );
        assert_eq!(
            facts_of(&facts, &["store".to_string()]),
            vec![facts[0].clone()]
        );
    }
}
