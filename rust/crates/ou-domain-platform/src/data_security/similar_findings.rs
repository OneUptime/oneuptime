//! One decision settles every finding like it (Node's `FindingApplyToSimilar.ts`, #10372, with the
//! parts of `Utils/DataSecurity/FindingJudgement.ts` and `DataStoreFindingVerdict.ts` it reads, at
//! `9d77202ce4e`). After a person confirms a finding or marks it not sensitive, Apply to similar
//! lists the findings alike it - the same data type, in a field of the same name - on this store
//! and every other one, that nobody decided yet, and makes the same decision on the ones the
//! person keeps ticked, with the reason they gave.
//!
//! Everything is the person's own, never OneUptime's: the finding they decided, the similar ones
//! and the stores they are on are read with their own permissions - a store they may not read is
//! not listed, and its findings are not changed; each decision is written as their own update of
//! the finding, under its permission check and hooks (`DataStoreFinding`'s); and the page sends
//! only which findings stay ticked: the server lists the similar ones again and decides only those
//! still similar, still undecided and still readable.

use ou_data_classifier::field_name_hints::field_name_words;
use ou_data_classifier::js::JsString;
use ou_database_agent::js::locale_compare;
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

/// The most similar findings listed, and decided at once (`MAX_SIMILAR_FINDINGS`).
pub const MAX_SIMILAR_FINDINGS: usize = 200;

/// The most undecided findings of the type read to find the similar ones
/// (`MAX_FINDINGS_OF_TYPE_READ`).
pub const MAX_FINDINGS_OF_TYPE_READ: u32 = 5000;

/// `SIMILAR_FINDING_NOT_FOUND_MESSAGE`.
pub const NOT_FOUND: &str = "This finding could not be found.";

/// `DECIDE_FIRST_MESSAGE`.
pub const DECIDE_FIRST: &str = "Confirm this finding or mark it as not sensitive first: Apply to similar makes the same decision on the findings like it.";

/// What a page that names no findings to decide is told (`readTickedFindingIds`).
pub const SAY_WHICH: &str = "Say which findings to apply the decision to, as a list of their ids.";

/// `DataStoreFindingDecision.NotSensitive`.
pub const NOT_SENSITIVE: &str = "NotSensitive";
/// `DataStoreFindingDecision.Confirmed`.
pub const CONFIRMED: &str = "Confirmed";

/// What separates an object's pattern from the field it names (`OBJECT_FIELD_SEPARATOR`).
const OBJECT_FIELD_SEPARATOR: &str = " › ";

/// The location kinds whose findings sit in free text, not in a named field.
const FREE_TEXT_LOCATION_KINDS: [&str; 2] = ["Body", "Text"];

/// An object read whole, as text: its pattern names no field.
const OBJECT_LOCATION_KIND: &str = "Object";

/// The words of a field's name that say nothing of what it holds (`GENERIC_FIELD_NAME_WORDS`).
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

/// The columns a finding is read with (`FINDING_SELECT`).
const FINDING_COLUMNS: [&str; 13] = [
    "_id",
    "dataStoreId",
    "dataTypeId",
    "dataTypeName",
    "location",
    "locationKind",
    "isFreeText",
    "confidence",
    "aiVerdict",
    "isSuppressed",
    "isConfirmed",
    "isConfirmedByAi",
    "suppressedReason",
];

fn text<'a>(row: &'a PgRow, column: &str) -> &'a str {
    row.get(column).and_then(Value::as_str).unwrap_or_default()
}

fn flag(row: &PgRow, column: &str) -> Option<bool> {
    row.get(column).and_then(Value::as_bool)
}

fn id_of(row: &PgRow, column: &str) -> String {
    text(row, column).to_lowercase()
}

fn select(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect()
}

/// The name of the field a finding sits in (`getFindingFieldName`): none for free text, nor for
/// an object read whole as text.
pub fn finding_field_name(row: &PgRow) -> Option<String> {
    let location = text(row, "location").trim();
    let location_kind = text(row, "locationKind");
    if location.is_empty()
        || flag(row, "isFreeText") == Some(true)
        || FREE_TEXT_LOCATION_KINDS.contains(&location_kind)
    {
        return None;
    }
    if let Some(separator) = location.rfind(OBJECT_FIELD_SEPARATOR) {
        let field = location[separator + OBJECT_FIELD_SEPARATOR.len()..].trim();
        return (!field.is_empty()).then(|| field.to_string());
    }
    // An object's pattern alone: the object was read as text.
    (location_kind != OBJECT_LOCATION_KIND).then(|| location.to_string())
}

/// The words of a finding's field's own name, as the scanner reads them (`getFindingNameWords`):
/// none when it sits in free text or its name is nothing but generic words.
pub fn finding_name_words(row: &PgRow) -> Vec<String> {
    let Some(field) = finding_field_name(row) else {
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

/// The name two findings are alike by (`getFindingNameKey`): `order number` for `order_number`,
/// `orderNumber` and `public.orders.order_number`; none for a finding with no name to be alike by.
pub fn finding_name_key(row: &PgRow) -> Option<String> {
    let words = finding_name_words(row);
    (!words.is_empty()).then(|| words.join(" "))
}

/// Whether two findings are alike (`areFindingsSimilar`): the same data type, and fields of the
/// same name.
pub fn are_findings_similar(a: &PgRow, b: &PgRow) -> bool {
    let data_type = text(a, "dataTypeId");
    if data_type.is_empty() || data_type != text(b, "dataTypeId") {
        return false;
    }
    finding_name_key(a).is_some_and(|key| Some(key) == finding_name_key(b))
}

/// What a person decided about a finding (`getPersonDecision`), or none when nobody did. A
/// finding confirmed and then marked not sensitive is not sensitive; OneUptime AI's own
/// confirmation is nobody's decision.
pub fn person_decision(row: &PgRow) -> Option<&'static str> {
    if flag(row, "isSuppressed") == Some(true) {
        return Some(NOT_SENSITIVE);
    }
    if flag(row, "isConfirmed") == Some(true) && flag(row, "isConfirmedByAi") != Some(true) {
        return Some(CONFIRMED);
    }
    None
}

/// The ticked findings a page sends (`readTickedFindingIds`): ids, each once, at most
/// [`MAX_SIMILAR_FINDINGS`].
pub fn read_ticked_finding_ids(value: Option<&Value>) -> Result<Vec<String>, DbError> {
    let Some(entries) = value.and_then(Value::as_array) else {
        return Err(DbError::BadData(SAY_WHICH.to_string()));
    };
    let mut ids: Vec<String> = Vec::new();
    for entry in entries {
        let id = entry
            .as_str()
            .map(|id| id.trim().to_lowercase())
            .unwrap_or_default();
        if ou_database_agent::js::is_js_uuid(&id) && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids.truncate(MAX_SIMILAR_FINDINGS);
    Ok(ids)
}

/// What [`list_similar`] read: the finding decided, and the similar ones listed.
#[derive(Debug, Clone, PartialEq)]
pub struct Similar {
    /// The finding decided.
    pub finding_id: String,
    /// The decision on it: [`NOT_SENSITIVE`], [`CONFIRMED`], or none.
    pub decision: Option<&'static str>,
    /// The reason given, for a mark of not sensitive.
    pub reason: String,
    /// Whether it has a field's name to be alike by.
    pub has_name: bool,
    /// The similar findings, as the page lists them.
    pub findings: Vec<Value>,
}

impl Similar {
    /// As the page reads it (`DataSecuritySimilarFindings`).
    pub fn to_json(&self) -> Value {
        json!({
            "findingId": self.finding_id,
            "decision": self.decision.unwrap_or_default(),
            "reason": self.reason,
            "hasName": self.has_name,
            "findings": self.findings,
        })
    }
}

/// The finding `finding_id` of the project, read as the person: one they may not read is not
/// found.
async fn read_source(
    service: &PgService,
    props: &InteractionProps,
    project_id: Uuid,
    finding_id: &str,
) -> Result<PgRow, DbError> {
    let id = finding_id.trim();
    if !ou_database_agent::js::is_js_uuid(id) {
        return Err(DbError::NotFound(NOT_FOUND.to_string()));
    }
    let table = find_table("DataStoreFinding")
        .ok_or_else(|| DbError::Database("DataStoreFinding is not in the schema.".to_string()))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(id.to_lowercase()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let found = service
        .find_by(
            table,
            query,
            Some(&select(&FINDING_COLUMNS)),
            None,
            0,
            1,
            props,
            false,
        )
        .await?;
    found
        .rows
        .into_iter()
        .next()
        .filter(|row| !text(row, "_id").is_empty())
        .ok_or_else(|| DbError::NotFound(NOT_FOUND.to_string()))
}

/// The stores of `ids` the person may read, by id (`readStores`).
async fn read_stores(
    service: &PgService,
    props: &InteractionProps,
    project_id: Uuid,
    ids: &BTreeSet<String>,
) -> Result<HashMap<String, PgRow>, DbError> {
    let ids: Vec<&String> = ids
        .iter()
        .filter(|id| ou_database_agent::js::is_js_uuid(id))
        .collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let table = find_table("DataStore")
        .ok_or_else(|| DbError::Database("DataStore is not in the schema.".to_string()))?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let found = service
        .find_by(
            table,
            query,
            Some(&select(&["_id", "name", "kind", "isArchived"])),
            None,
            0,
            limit,
            props,
            false,
        )
        .await?;
    Ok(found
        .rows
        .into_iter()
        .map(|row| (id_of(&row, "_id"), row))
        .collect())
}

/// The finding a person decided, and the undecided findings like it they may read, on the stores
/// they may read - this store's other places first, then by store and place (`listSimilar`).
pub async fn list_similar(
    service: &PgService,
    props: &InteractionProps,
    project_id: Uuid,
    finding_id: &str,
) -> Result<Similar, DbError> {
    let source = read_source(service, props, project_id, finding_id).await?;
    let source_id = id_of(&source, "_id");
    let decision = person_decision(&source);
    let mut similar = Similar {
        finding_id: source_id.clone(),
        decision,
        reason: if decision == Some(NOT_SENSITIVE) {
            text(&source, "suppressedReason").to_string()
        } else {
            String::new()
        },
        has_name: finding_name_key(&source).is_some(),
        findings: Vec::new(),
    };
    if !similar.has_name {
        return Ok(similar);
    }
    let table = find_table("DataStoreFinding")
        .ok_or_else(|| DbError::Database("DataStoreFinding is not in the schema.".to_string()))?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    query.insert("dataTypeId".to_string(), json!(text(&source, "dataTypeId")));
    query.insert("isSuppressed".to_string(), json!(false));
    query.insert("isConfirmed".to_string(), json!(false));
    query.insert(
        "_id".to_string(),
        json!({ "_type": "NotEqual", "value": source_id }),
    );
    let candidates = service
        .find_by(
            table,
            query,
            Some(&select(&FINDING_COLUMNS)),
            None,
            0,
            MAX_FINDINGS_OF_TYPE_READ,
            props,
            false,
        )
        .await?
        .rows;
    let alike: Vec<&PgRow> = candidates
        .iter()
        .filter(|candidate| {
            id_of(candidate, "_id") != source_id && are_findings_similar(&source, candidate)
        })
        .collect();
    if alike.is_empty() {
        return Ok(similar);
    }
    let store_ids: BTreeSet<String> = alike
        .iter()
        .map(|finding| id_of(finding, "dataStoreId"))
        .collect();
    let stores = read_stores(service, props, project_id, &store_ids).await?;
    let source_store = id_of(&source, "dataStoreId");
    let mut listed: Vec<(bool, String, String, Value)> = Vec::new();
    for finding in alike {
        let store_id = id_of(finding, "dataStoreId");
        // A store the person may not read, or one gone from its cloud: not listed.
        let Some(store) = stores
            .get(&store_id)
            .filter(|store| flag(store, "isArchived") != Some(true))
        else {
            continue;
        };
        let is_same_store = store_id == source_store;
        let store_name = text(store, "name").to_string();
        let location = text(finding, "location").to_string();
        listed.push((
            is_same_store,
            store_name.clone(),
            location.clone(),
            json!({
                "findingId": id_of(finding, "_id"),
                "dataStoreId": store_id,
                "storeName": store_name,
                "storeKind": text(store, "kind"),
                "location": location,
                "locationKind": text(finding, "locationKind"),
                "dataTypeId": text(finding, "dataTypeId"),
                "dataTypeName": text(finding, "dataTypeName"),
                "confidence": text(finding, "confidence"),
                "aiVerdict": text(finding, "aiVerdict"),
                "isSameStore": is_same_store,
            }),
        ));
    }
    listed.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| locale_compare(&a.1, &b.1))
            .then_with(|| locale_compare(&a.2, &b.2))
    });
    similar.findings = listed
        .into_iter()
        .take(MAX_SIMILAR_FINDINGS)
        .map(|(_, _, _, finding)| finding)
        .collect();
    Ok(similar)
}

/// The person's decision on the finding they decided, made on each ticked finding still like it,
/// undecided and readable - as their own update (`applyToSimilar`).
pub async fn apply_to_similar(
    service: &PgService,
    props: &InteractionProps,
    project_id: Uuid,
    finding_id: &str,
    finding_ids: Option<&Value>,
) -> Result<Value, DbError> {
    let ticked = read_ticked_finding_ids(finding_ids)?;
    let listed = list_similar(service, props, project_id, finding_id).await?;
    let Some(decision) = listed.decision else {
        return Err(DbError::BadData(DECIDE_FIRST.to_string()));
    };
    let still_similar: BTreeSet<&str> = listed
        .findings
        .iter()
        .filter_map(|finding| finding["findingId"].as_str())
        .collect();
    let mut update = Map::new();
    if decision == NOT_SENSITIVE {
        update.insert("isSuppressed".to_string(), json!(true));
        update.insert("suppressedReason".to_string(), json!(listed.reason));
    } else {
        update.insert("isConfirmed".to_string(), json!(true));
    }
    let table = find_table("DataStoreFinding")
        .ok_or_else(|| DbError::Database("DataStoreFinding is not in the schema.".to_string()))?;
    let (mut applied, mut skipped) = (0_u64, 0_u64);
    for id in ticked {
        let Some(uuid) = still_similar
            .contains(id.as_str())
            .then(|| Uuid::parse_str(&id).ok())
            .flatten()
        else {
            skipped += 1;
            continue;
        };
        match service
            .update_one_by_id(table, uuid, update.clone(), None, props)
            .await
        {
            Ok(_) => applied += 1,
            // Refused for this one (its permission, a store changed): the rest go on.
            Err(error) => {
                tracing::debug!(
                    "DataSecurity: a decision was not applied to finding {id}: {error}"
                );
                skipped += 1;
            }
        }
    }
    Ok(json!({ "decision": decision, "applied": applied, "skipped": skipped }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(value: Value) -> PgRow {
        serde_json::from_value(value).unwrap_or_default()
    }

    #[test]
    fn a_finding_is_alike_by_its_field_s_own_name_never_by_free_text() {
        let column =
            finding(json!({ "location": "public.orders.card_number", "locationKind": "Column" }));
        assert_eq!(
            finding_field_name(&column).as_deref(),
            Some("public.orders.card_number")
        );
        assert_eq!(finding_name_key(&column).as_deref(), Some("card number"));
        let camel =
            finding(json!({ "location": "shop.payments.cardNumber", "locationKind": "Column" }));
        assert_eq!(finding_name_key(&camel).as_deref(), Some("card number"));
        // An object's field, after its pattern.
        let object = finding(
            json!({ "location": "exports/*.json › customer.email", "locationKind": "Object" }),
        );
        assert_eq!(
            finding_field_name(&object).as_deref(),
            Some("customer.email")
        );
        // An object read whole as text, free text, and a name of generic words alone: none.
        for none in [
            json!({ "location": "exports/*.csv", "locationKind": "Object" }),
            json!({ "location": "body", "locationKind": "Body" }),
            json!({ "location": "public.notes.text", "isFreeText": true }),
            json!({ "location": "public.notes.body", "locationKind": "Column" }),
            json!({ "location": "  " }),
        ] {
            assert_eq!(finding_name_key(&finding(none.clone())), None, "{none}");
        }
    }

    #[test]
    fn findings_are_similar_of_one_data_type_in_fields_of_one_name() {
        let card = |location: &str, data_type: &str| {
            finding(
                json!({ "location": location, "locationKind": "Column", "dataTypeId": data_type }),
            )
        };
        let source = card("public.orders.card_number", "credit-card-number");
        assert!(are_findings_similar(
            &source,
            &card("billing.cardNumber", "credit-card-number")
        ));
        assert!(!are_findings_similar(
            &source,
            &card("public.orders.card_number", "iban")
        ));
        assert!(!are_findings_similar(
            &source,
            &card("public.orders.pan", "credit-card-number")
        ));
        assert!(!are_findings_similar(
            &card("x.card_number", ""),
            &card("x.card_number", "")
        ));
    }

    #[test]
    fn a_person_s_decision_is_not_sensitive_over_confirmed_and_never_oneuptime_ai_s() {
        let decided = |value: Value| person_decision(&finding(value));
        assert_eq!(
            decided(json!({ "isSuppressed": true, "isConfirmed": true })),
            Some(NOT_SENSITIVE)
        );
        assert_eq!(decided(json!({ "isConfirmed": true })), Some(CONFIRMED));
        assert_eq!(
            decided(json!({ "isConfirmed": true, "isConfirmedByAi": true })),
            None
        );
        assert_eq!(decided(json!({})), None);
    }

    #[test]
    fn the_ticked_findings_are_ids_each_once() -> Result<(), DbError> {
        let id = "8d3c2a7e-6f1b-4c2d-9e8f-1a2b3c4d5e6f";
        let ticked = read_ticked_finding_ids(Some(&json!([id.to_uppercase(), id, " ", 4, "x"])))?;
        assert_eq!(ticked, vec![id.to_string()]);
        let many: Vec<String> = (0..250).map(|_| Uuid::new_v4().to_string()).collect();
        assert_eq!(
            read_ticked_finding_ids(Some(&json!(many)))?.len(),
            MAX_SIMILAR_FINDINGS
        );
        assert_eq!(
            read_ticked_finding_ids(Some(&json!("all"))),
            Err(DbError::BadData(SAY_WHICH.to_string()))
        );
        assert_eq!(
            read_ticked_finding_ids(None),
            Err(DbError::BadData(SAY_WHICH.to_string()))
        );
        Ok(())
    }
}
