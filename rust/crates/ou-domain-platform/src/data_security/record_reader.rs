//! The GDPR record of processing, as one reader reads it (Node's
//! `Server/Utils/DataSecurity/RecordOfProcessingReader.ts`, #10398 and #10375, at
//! `9d77202ce4e`).
//!
//! One row per store that holds personal data, of the stores the reader may read - a role held
//! to some labels reads those stores' rows alone - with what the scans know (its kind, place,
//! data, owners, frameworks) and what Article 30 asks beside it:
//!
//! - Purpose, Retention, Legal basis and the People it is about, each as the record says it - a
//!   person's words, or what plain code fills in - and where it stands ([`RecordFieldView`]):
//!   Drafted while OneUptime AI's draft waits, Change proposed while a change to a confirmed
//!   value waits, with the draft itself; never the draft in the record;
//! - Recipients and Transfers, worked out now from the store's flows and regions;
//! - a telemetry store's retention, read now from the retention set for its records
//!   ([`super::store_telemetry_retention`]), and what OneUptime declares of the stores it keeps
//!   for the project's security ([`super::declared_store_record`]);
//! - whether the store needs an impact assessment, and how far it is.
//!
//! Each row is built by plain code ([`build_record_row`]) from what is read once for the whole
//! record: the flows, the services and the stores' names, the retention of every telemetry
//! store.

use super::ai::engine::read_data_types;
use super::ai::input::DataTypeNamer;
use super::declared_store_record::describe;
use super::declared_stores::Declare;
use super::impact_assessment::{
    impact_assessment_status, impact_assessment_triggers, read_store_impact_assessment,
    ImpactAssessmentStatus, ImpactAssessmentTriggerView,
};
use super::record_of_processing::{
    changed_fact_keys, flow_kind, is_record_field_to_review, read_record_field_value,
    read_store_record_drafts, record_field_status, record_recipients, record_transfers, RecordCopy,
    RecordField, RecordFieldStatus, RecordFieldValue, RecordFieldView, RecordFlowInput,
    RecordRecipient, RecordStoreInput, RecordTransfer, RecordTransfersUnknownReason,
    DECLARED_STORE_LEGAL_BASIS, RECORD_FIELDS,
};
use super::risk::PERSONAL_DATA_CATEGORIES;
use super::store_change_access::{may_change, may_change_any};
use super::store_telemetry_retention::{
    read_for_stores, telemetry_retention_text, TelemetryStoreRef, TelemetryStoreRetention,
};
use chrono::{DateTime, Utc};
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_database_agent::js::{is_js_uuid, js_trim};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService, UserType};
use ou_model_hooks::DashboardUrl;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The most stores one record lists (`MAX_STORES`).
const MAX_STORES: u32 = 10_000;
/// The most flows one record reads (`MAX_FLOWS`).
const MAX_FLOWS: i64 = 20_000;
/// The most owners a store's row names (`MAX_NOTIFIED_OWNERS`, as `getOwnerUsers` reads them).
const MAX_OWNERS: i64 = 50;

/// What a store the reader may not read answers: one they are not told of.
pub const STORE_NOT_FOUND: &str = "This data store could not be found.";

/// `NOT_IN_THE_RECORD_MESSAGE`: said when one store's row is asked for, and it holds no personal
/// data.
pub const NOT_IN_THE_RECORD_MESSAGE: &str =
    "This data store holds no personal data, so it is not in the record of processing.";

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// What a row reads of a store (`RECORD_ROW_STORE_SELECT`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecordStore {
    /// Its id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// Its kind.
    pub kind: String,
    /// Its provider.
    pub provider: Option<String>,
    /// Its region.
    pub region: Option<String>,
    /// Its environment.
    pub environment: Option<String>,
    /// How sensitive its scans found it.
    pub sensitivity: Option<String>,
    /// How sensitive a person said it is.
    pub sensitivity_override: Option<String>,
    /// What it holds, by category, as stored.
    pub data_categories: Option<Value>,
    /// What it holds, by data type.
    pub data_type_ids: Vec<String>,
    /// The countries the people its data is about are in.
    pub subject_countries: Vec<String>,
    /// About how many records it holds.
    pub estimated_records: Option<i64>,
    /// The regions its cloud copies it to (`posture.replicationRegions`).
    pub replication_regions: Vec<String>,
    /// The service it is the telemetry of.
    pub service_id: Option<Uuid>,
    /// Its key.
    pub store_key: Option<String>,
    /// The record's columns.
    pub purpose: Option<Value>,
    /// The record's columns.
    pub retention: Option<Value>,
    /// The record's columns.
    pub legal_basis: Option<Value>,
    /// The record's columns.
    pub data_subjects: Option<Value>,
    /// OneUptime AI's drafts beside them.
    pub record_drafts: Option<Value>,
    /// Its impact assessment.
    pub impact_assessment: Option<Value>,
}

impl RecordStore {
    /// The store's record column of `field` (`columnOf`).
    pub fn column(&self, field: RecordField) -> Option<&Value> {
        match field {
            RecordField::Purpose => self.purpose.as_ref(),
            RecordField::Retention => self.retention.as_ref(),
            RecordField::LegalBasis => self.legal_basis.as_ref(),
            RecordField::People => self.data_subjects.as_ref(),
        }
    }

    /// The categories it holds, as texts.
    fn categories(&self) -> Vec<String> {
        texts(self.data_categories.as_ref())
    }

    /// Whether it holds personal data: it is in the record then.
    fn holds_personal_data(&self) -> bool {
        self.categories()
            .iter()
            .any(|category| PERSONAL_DATA_CATEGORIES.contains(&category.as_str()))
    }
}

fn texts(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Every store of the project that is not archived, as a row reads it - newest first, as Node's
/// read of them orders them when it is asked for no order.
async fn read_stores(pool: &PgPool, project_id: Uuid) -> Result<Vec<RecordStore>, DbError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "kind", "provider", "region", "environment", "sensitivity",
                  "sensitivityOverride", "dataCategories", "dataTypeIds", "subjectCountries",
                  "estimatedRecords", "posture", "serviceId", "storeKey",
                  to_jsonb("purpose") AS "purpose", to_jsonb("retention") AS "retention",
                  to_jsonb("legalBasis") AS "legalBasis", "dataSubjects", "recordDrafts",
                  "impactAssessment"
           FROM "DataStore"
           WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(i64::from(MAX_STORES))
    .fetch_all(pool)
    .await
    .map_err(db)?;
    rows.iter()
        .map(|row| -> Result<RecordStore, sqlx::Error> {
            let json = |column: &str| -> Result<Option<Value>, sqlx::Error> {
                Ok(row
                    .try_get::<Option<Value>, _>(column)?
                    .filter(|value| !value.is_null()))
            };
            let posture = json("posture")?;
            Ok(RecordStore {
                id: row.try_get("_id")?,
                name: row
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                kind: row
                    .try_get::<Option<String>, _>("kind")?
                    .unwrap_or_default(),
                provider: row.try_get("provider")?,
                region: row.try_get("region")?,
                environment: row.try_get("environment")?,
                sensitivity: row.try_get("sensitivity")?,
                sensitivity_override: row.try_get("sensitivityOverride")?,
                data_categories: json("dataCategories")?,
                data_type_ids: texts(json("dataTypeIds")?.as_ref()),
                subject_countries: texts(json("subjectCountries")?.as_ref()),
                estimated_records: row.try_get("estimatedRecords")?,
                replication_regions: texts(
                    posture
                        .as_ref()
                        .and_then(|posture| posture.get("replicationRegions")),
                ),
                service_id: row.try_get("serviceId")?,
                store_key: row.try_get("storeKey")?,
                purpose: json("purpose")?,
                retention: json("retention")?,
                legal_basis: json("legalBasis")?,
                data_subjects: json("dataSubjects")?,
                record_drafts: json("recordDrafts")?,
                impact_assessment: json("impactAssessment")?,
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(db)
}

/// A flow as the record reads it: its kind, its source store, its destination store, its
/// service and where it goes.
type FlowRow = (
    String,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
    Option<String>,
);

/// `readFlows`: the project's flows a record reads - what its recipients and transfers are
/// worked out from.
pub async fn read_flows(pool: &PgPool, project_id: Uuid) -> Result<Vec<RecordFlowInput>, DbError> {
    let rows: Vec<FlowRow> = sqlx::query_as(
        r#"SELECT "kind", "sourceDataStoreId", "destinationDataStoreId", "serviceId",
                      "destination"
               FROM "DataSecurityFlow"
               WHERE "projectId" = $1 AND "kind" = ANY($2) AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#,
    )
    .bind(project_id)
    .bind(
        [
            flow_kind::USES,
            flow_kind::EXTERNAL_HOST,
            flow_kind::AI_PROVIDER,
            flow_kind::COPY,
        ]
        .map(str::to_string)
        .to_vec(),
    )
    .bind(MAX_FLOWS)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .map(
            |(kind, source, destination_store, service, destination)| RecordFlowInput {
                kind,
                source_data_store_id: source.map(|id| id.to_string()),
                destination_data_store_id: destination_store.map(|id| id.to_string()),
                service_id: service.map(|id| id.to_string()),
                destination: destination.filter(|destination| !destination.is_empty()),
            },
        )
        .collect())
}

/// `readServiceNames`: the names of the services the flows name, by id - and a service OneUptime
/// holds no record of by the name its Uses flow gave it.
async fn read_service_names(
    pool: &PgPool,
    project_id: Uuid,
    flows: &[RecordFlowInput],
) -> Result<HashMap<String, String>, DbError> {
    let ids: Vec<Uuid> = flows
        .iter()
        .filter_map(|flow| flow.service_id.as_deref())
        .map(str::to_lowercase)
        .filter(|id| is_js_uuid(id))
        .collect::<HashSet<_>>()
        .into_iter()
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect();
    let mut names = HashMap::new();
    if ids.is_empty() {
        return Ok(names);
    }
    let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "Service"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&ids)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    for (id, name) in rows {
        names.insert(id.to_string(), name.unwrap_or_default());
    }
    for flow in flows {
        let id = flow
            .service_id
            .as_deref()
            .unwrap_or_default()
            .to_lowercase();
        if let (false, Some(destination)) = (id.is_empty(), flow.destination.as_deref()) {
            if flow.kind == flow_kind::USES && !names.contains_key(&id) {
                names.insert(id, destination.to_string());
            }
        }
    }
    Ok(names)
}

/// One of a store's owners, as OneUptime read them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Owner {
    id: Uuid,
    name: Option<String>,
    email: Option<String>,
}

/// `DataSecurityIntegrations.getOwnerUsers`: a store's owners, directly or as accepted members of
/// an owning team, by the owner rows of its project - at most 50, newest account first.
async fn owner_users(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<Vec<Owner>, DbError> {
    let direct: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "DataStoreOwnerUser"
           WHERE "dataStoreId" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT $2"#,
    )
    .bind(data_store_id)
    .bind(MAX_OWNERS)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let teams: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "teamId" FROM "DataStoreOwnerTeam"
           WHERE "dataStoreId" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT $2"#,
    )
    .bind(data_store_id)
    .bind(MAX_OWNERS)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let mut user_ids: Vec<Uuid> = Vec::new();
    let mut add = |id: Uuid| {
        if !user_ids.contains(&id) {
            user_ids.push(id);
        }
    };
    direct.into_iter().for_each(&mut add);
    if !teams.is_empty() {
        let members: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "userId" FROM "TeamMember"
               WHERE "teamId" = ANY($1) AND "hasAcceptedInvitation" = true
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT $2"#,
        )
        .bind(&teams)
        .bind(MAX_OWNERS)
        .fetch_all(pool)
        .await
        .map_err(db)?;
        members.into_iter().for_each(&mut add);
    }
    if user_ids.is_empty() {
        return Ok(Vec::new());
    }
    user_ids.truncate(usize::try_from(MAX_OWNERS).unwrap_or(usize::MAX));
    let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name"::text, "email"::text FROM "User"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT $2"#,
    )
    .bind(&user_ids)
    .bind(MAX_OWNERS)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .map(|(id, name, email)| Owner { id, name, email })
        .collect())
}

/// What the project calls a person only invited to it (`WithheldProfile`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Withheld {
    name: Option<String>,
    email: Option<String>,
}

fn trimmed(text: Option<String>) -> Option<String> {
    text.map(|text| js_trim(&text).to_string())
        .filter(|text| !text.is_empty())
}

/// `PendingInviteeProfiles.readWithheldProfilesInProject`: who of `user_ids` is only invited to
/// the project - none of their memberships of it accepted - with the name typed with their
/// newest invitation that has one, and the address of their newest that kept one.
async fn withheld_in_project(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: &[Uuid],
) -> Result<HashMap<Uuid, Withheld>, DbError> {
    let mut withheld: HashMap<Uuid, Withheld> = HashMap::new();
    if user_ids.is_empty() {
        return Ok(withheld);
    }
    let rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT m."userId", m."inviteeName"::text, m."inviteeEmail"::text FROM "TeamMember" m
           WHERE m."projectId" = $1 AND m."userId" = ANY($2)
             AND m."hasAcceptedInvitation" = false AND m."deletedAt" IS NULL
             AND NOT EXISTS (
                 SELECT 1 FROM "TeamMember" a
                 WHERE a."projectId" = $1 AND a."userId" = m."userId"
                   AND a."hasAcceptedInvitation" = true AND a."deletedAt" IS NULL)
           ORDER BY m."createdAt" DESC"#,
    )
    .bind(project_id)
    .bind(user_ids)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    for (user, name, email) in rows {
        let entry = withheld.entry(user).or_default();
        if entry.name.is_none() {
            entry.name = trimmed(name);
        }
        if entry.email.is_none() {
            entry.email = trimmed(email);
        }
    }
    Ok(withheld)
}

/// `getNameInProject`: someone only invited by the name typed for them, else the address they
/// were invited at, else their account's; anyone else by their name, else their address.
fn name_in_project(owner: &Owner, withheld: &HashMap<Uuid, Withheld>) -> String {
    let email = owner
        .email
        .as_deref()
        .map(js_trim)
        .unwrap_or_default()
        .to_string();
    if let Some(profile) = withheld.get(&owner.id) {
        return profile
            .name
            .clone()
            .or_else(|| profile.email.clone())
            .unwrap_or(email);
    }
    Some(owner.name.as_deref().map(js_trim).unwrap_or_default())
        .filter(|name| !name.is_empty())
        .map_or(email, str::to_string)
}

/// Where a store's row stands as a whole (`RecordRowState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RecordRowState {
    /// A draft or a change waits for a person.
    ToReview,
    /// Every field is answered.
    Complete,
    /// Some field is empty.
    Incomplete,
    /// OneUptime declares the store and fills in its record itself.
    Declared,
}

/// A store's impact assessment, as its row says it (`DataSecurityRecordImpactAssessment`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordImpactAssessment {
    /// How far it is.
    pub status: ImpactAssessmentStatus,
    /// Why the store needs one.
    pub triggers: Vec<ImpactAssessmentTriggerView>,
}

/// One store's row of the record (`DataSecurityRecordOfProcessingRow`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordRow {
    /// The store.
    pub data_store_id: String,
    /// Its name.
    pub name: String,
    /// Its kind.
    pub kind: String,
    /// Its provider.
    pub provider: String,
    /// Its region.
    pub region: String,
    /// Its environment.
    pub environment: String,
    /// How sensitive it is.
    pub sensitivity: String,
    /// What it holds, by category.
    pub data_categories: Value,
    /// What it holds, by data type name.
    pub data_type_names: Vec<String>,
    /// Its owners, as the project names them.
    pub owners: Vec<String>,
    /// The team's words, or what plain code fills in.
    pub purpose: String,
    /// The team's words, or what plain code fills in.
    pub retention: String,
    /// The frameworks that protect what it holds.
    pub frameworks: Vec<String>,
    /// What OneUptime declares of it, on the stores it declares and only on them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declared: Option<Value>,
    /// The legal basis, as the record says it.
    pub legal_basis: String,
    /// The people it is about, as the record says them.
    pub data_subjects: Vec<String>,
    /// Where each field stands.
    pub fields: Vec<RecordFieldView>,
    /// Who receives its data.
    pub recipients: Vec<RecordRecipient>,
    /// Where its data leaves its people's countries.
    pub transfers: Vec<RecordTransfer>,
    /// Why transfers could not be worked out, when they could not.
    pub transfers_unknown_because: Option<RecordTransfersUnknownReason>,
    /// How long OneUptime keeps a telemetry store's records.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telemetry_retention: Option<TelemetryStoreRetention>,
    /// Where the row stands as a whole.
    pub state: RecordRowState,
    /// Whether it needs an impact assessment, and how far that is.
    pub impact_assessment: RecordImpactAssessment,
    /// For one store's row: the facts its drafts rest on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub facts: Option<Vec<Value>>,
}

/// What a row is built from (`RecordRowInput`).
#[derive(Debug, Clone, Copy)]
pub struct RecordRowInput<'a> {
    /// The store.
    pub store: &'a RecordStore,
    /// Its owners' names.
    pub owners: &'a [String],
    /// Its data types' names.
    pub data_type_names: &'a [String],
    /// What OneUptime declares of it (`DataSecurityDeclaredStore`).
    pub declared: Option<&'a Value>,
    /// The project's flows.
    pub flows: &'a [RecordFlowInput],
    /// Every store of the project, by id in lower case: its name.
    pub store_names: &'a HashMap<String, String>,
    /// And its region, for copies.
    pub store_regions: &'a HashMap<String, String>,
    /// Every service a flow names, by id.
    pub service_names: &'a HashMap<String, String>,
    /// How long OneUptime keeps its records, for a telemetry store.
    pub telemetry_retention: Option<&'a TelemetryStoreRetention>,
    /// One store's row: the facts its drafts rest on.
    pub with_facts: bool,
}

/// `buildRecordRow`: one store's row of the record, by plain code from what was read for it.
pub fn build_record_row(input: &RecordRowInput<'_>) -> RecordRow {
    let store = input.store;
    let store_id = store.id.to_string();
    let drafts = read_store_record_drafts(store.record_drafts.as_ref());
    let categories = store.categories();
    let mut frameworks: Vec<String> = Vec::new();
    for data_type_id in &store.data_type_ids {
        for framework in built_in_data_type(data_type_id)
            .map(|info| info.frameworks)
            .unwrap_or_default()
        {
            if !frameworks.iter().any(|known| known == framework) {
                frameworks.push((*framework).to_string());
            }
        }
    }
    // What plain code fills in of each field, where nobody wrote it.
    let mut filled_in: HashMap<RecordField, RecordFieldValue> = HashMap::new();
    let declared_text = |name: &str| {
        input
            .declared
            .and_then(|declared| declared.get(name))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    if input.declared.is_some() {
        filled_in.insert(
            RecordField::Purpose,
            RecordFieldValue::Text(declared_text("purpose")),
        );
        filled_in.insert(
            RecordField::Retention,
            RecordFieldValue::Text(declared_text("retentionText")),
        );
        filled_in.insert(
            RecordField::LegalBasis,
            RecordFieldValue::Text(DECLARED_STORE_LEGAL_BASIS.to_string()),
        );
    } else if let Some(retention) = input.telemetry_retention {
        filled_in.insert(
            RecordField::Retention,
            RecordFieldValue::Text(telemetry_retention_text(retention)),
        );
    }
    let fields: Vec<RecordFieldView> = RECORD_FIELDS
        .into_iter()
        .map(|field| {
            let column = read_record_field_value(field, store.column(field));
            let state = drafts.field(field);
            let filled = filled_in.get(&field);
            let status = record_field_status(&column, state, filled.is_some());
            let mut view = RecordFieldView {
                field,
                status,
                value: match (status, filled) {
                    (RecordFieldStatus::FilledIn, Some(filled)) => filled.clone(),
                    _ => column,
                },
                draft: None,
                proposed: None,
                changed_fact_keys: None,
                previous_facts: None,
            };
            if status == RecordFieldStatus::Drafted {
                view.draft = state.and_then(|state| state.draft.clone());
            }
            if let (RecordFieldStatus::ChangeProposed, Some(proposed), Some(confirmed)) = (
                status,
                state.and_then(|state| state.proposed.as_ref()),
                state.and_then(|state| state.confirmed.as_ref()),
            ) {
                view.proposed = Some(proposed.clone());
                view.changed_fact_keys = Some(changed_fact_keys(
                    &confirmed.facts,
                    &drafts.facts,
                    &confirmed.fact_keys,
                ));
                view.previous_facts = Some(confirmed.facts.clone());
            }
            view
        })
        .collect();
    let value_of = |field: RecordField| {
        fields
            .iter()
            .find(|view| view.field == field)
            .map(|view| view.value.clone())
    };
    // The stores holding a copy of this store's data, for its transfers.
    let lower_id = store_id.to_lowercase();
    let copies: Vec<RecordCopy> = input
        .flows
        .iter()
        .filter(|flow| {
            flow.kind == flow_kind::COPY
                && flow
                    .source_data_store_id
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase()
                    == lower_id
        })
        .filter_map(|flow| flow.destination_data_store_id.as_deref())
        .filter(|other| !other.is_empty())
        .map(|other| {
            let other = other.to_lowercase();
            RecordCopy {
                name: input.store_names.get(&other).cloned().unwrap_or_default(),
                region: input.store_regions.get(&other).cloned(),
            }
        })
        .collect();
    let record_store = RecordStoreInput {
        id: lower_id,
        name: store.name.clone(),
        region: store.region.clone().filter(|region| !region.is_empty()),
        replication_regions: store.replication_regions.clone(),
        subject_countries: store.subject_countries.clone(),
    };
    let transfers = record_transfers(&record_store, &copies);
    let triggers = impact_assessment_triggers(
        &categories,
        store.estimated_records.map(|records| records as f64),
        &transfers.transfers,
        input.declared.is_some(),
    );
    let statuses: Vec<RecordFieldStatus> = fields.iter().map(|view| view.status).collect();
    let text_of = |field: RecordField| match value_of(field) {
        Some(RecordFieldValue::Text(text)) => text,
        _ => String::new(),
    };
    let state = if input.declared.is_some() {
        RecordRowState::Declared
    } else if statuses.iter().copied().any(is_record_field_to_review) {
        RecordRowState::ToReview
    } else if statuses.contains(&RecordFieldStatus::Empty) {
        RecordRowState::Incomplete
    } else {
        RecordRowState::Complete
    };
    let some_text = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    RecordRow {
        data_store_id: store_id,
        name: store.name.clone(),
        kind: store.kind.clone(),
        provider: store.provider.clone().unwrap_or_default(),
        region: store.region.clone().unwrap_or_default(),
        environment: store.environment.clone().unwrap_or_default(),
        sensitivity: some_text(&store.sensitivity_override)
            .or_else(|| some_text(&store.sensitivity))
            .unwrap_or_else(|| "Public".to_string()),
        data_categories: store.data_categories.clone().unwrap_or_else(|| json!([])),
        data_type_names: input.data_type_names.to_vec(),
        owners: input.owners.to_vec(),
        purpose: text_of(RecordField::Purpose),
        retention: text_of(RecordField::Retention),
        frameworks,
        declared: input.declared.cloned(),
        legal_basis: text_of(RecordField::LegalBasis),
        data_subjects: match value_of(RecordField::People) {
            Some(RecordFieldValue::People(people)) => people,
            _ => Vec::new(),
        },
        recipients: record_recipients(
            &record_store,
            input.flows,
            input.store_names,
            input.service_names,
        ),
        fields,
        transfers: transfers.transfers,
        transfers_unknown_because: transfers.unknown_because,
        telemetry_retention: input.telemetry_retention.cloned(),
        state,
        impact_assessment: RecordImpactAssessment {
            status: impact_assessment_status(
                &triggers,
                read_store_impact_assessment(store.impact_assessment.as_ref()).as_ref(),
            ),
            triggers,
        },
        facts: input.with_facts.then_some(drafts.facts),
    }
}

/// The record's rows by where they stand (`DataSecurityRecordCounts`): the stores OneUptime
/// declares count as none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordCounts {
    /// A draft or a change waits for a person.
    pub to_review: u64,
    /// Every field is answered.
    pub complete: u64,
    /// Some field is empty.
    pub incomplete: u64,
}

/// `countRecordRows`.
pub fn count_record_rows(rows: &[RecordRow]) -> RecordCounts {
    let mut counts = RecordCounts::default();
    for row in rows {
        match row.state {
            RecordRowState::ToReview => counts.to_review += 1,
            RecordRowState::Complete => counts.complete += 1,
            RecordRowState::Incomplete => counts.incomplete += 1,
            RecordRowState::Declared => {}
        }
    }
    counts
}

/// The record as one reader reads it (`DataSecurityRecordOfProcessingResponse`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordOfProcessing {
    /// One row per store with personal data the reader may read.
    pub rows: Vec<RecordRow>,
    /// The rows by where they stand, the declared stores left out.
    pub counts: RecordCounts,
    /// Whether the project's OneUptime AI is on.
    pub is_ai_enabled: bool,
    /// And drafts on its own.
    pub is_automatic_ai_on: bool,
    /// Whether the reader may change a store's record.
    pub can_edit: bool,
    /// And may ask OneUptime AI for drafts now.
    pub can_draft: bool,
}

/// What the record reads with: the records' service, hooks and all, the database, the telemetry
/// database, and where the dashboard is - what declaring the stores OneUptime keeps writes on
/// their timelines.
#[derive(Debug, Clone, Copy)]
pub struct RecordReader<'a> {
    /// The records' service.
    pub service: &'a PgService,
    /// The database.
    pub pool: &'a PgPool,
    /// The telemetry database.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// Where the dashboard is.
    pub dashboard: &'a DashboardUrl,
}

impl RecordReader<'_> {
    /// `RecordOfProcessingReader.read`: the record as the reader may read it - every store with
    /// personal data they may read, or one of them (`data_store_id`), whose row then carries the
    /// facts its drafts rest on. A store they may not read is not found; one with no personal
    /// data has no row - its Settings keep the plain purpose and retention.
    pub async fn read(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        data_store_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<RecordOfProcessing, DbError> {
        Declare {
            service: self.service,
            pool: self.pool,
            clickhouse: self.clickhouse,
            dashboard: self.dashboard,
        }
        .before_read(project_id, now)
        .await;
        let readable = self.readable(project_id, props, data_store_id).await?;
        if let Some(id) = data_store_id {
            if !readable.contains(&id) {
                return Err(DbError::NotFound(STORE_NOT_FOUND.to_string()));
            }
        }
        let stores = read_stores(self.pool, project_id).await?;
        let recorded: Vec<&RecordStore> = stores
            .iter()
            .filter(|store| {
                readable.contains(&store.id)
                    && data_store_id.is_none_or(|id| id == store.id)
                    && store.holds_personal_data()
            })
            .collect();
        let flags = self.flags(project_id, props, data_store_id).await?;
        if recorded.is_empty() {
            return Ok(RecordOfProcessing {
                rows: Vec::new(),
                counts: RecordCounts::default(),
                ..flags
            });
        }
        let flows = read_flows(self.pool, project_id).await?;
        let retention = read_for_stores(
            self.pool,
            project_id,
            &recorded
                .iter()
                .map(|store| TelemetryStoreRef {
                    id: store.id.to_string(),
                    kind: Some(store.kind.clone()),
                    service_id: store.service_id.map(|id| id.to_string()),
                    store_key: store.store_key.clone(),
                })
                .collect::<Vec<_>>(),
        )
        .await
        .map_err(db)?;
        // What an auditor reads each data type as: the project's own by the name it gave it,
        // one it deleted as deleted - never an id (#10363).
        let namer: DataTypeNamer = read_data_types(self.pool, project_id).await.map_err(db)?.0;
        let service_names = read_service_names(self.pool, project_id, &flows).await?;
        let mut store_names: HashMap<String, String> = HashMap::new();
        let mut store_regions: HashMap<String, String> = HashMap::new();
        for store in &stores {
            store_names.insert(store.id.to_string(), store.name.clone());
            if let Some(region) = store.region.as_ref().filter(|region| !region.is_empty()) {
                store_regions.insert(store.id.to_string(), region.clone());
            }
        }
        // The stores' owners, each as the project knows them (#10697).
        let mut owners: Vec<Vec<Owner>> = Vec::new();
        for store in &recorded {
            owners.push(owner_users(self.pool, project_id, store.id).await?);
        }
        let mut owner_ids: Vec<Uuid> = Vec::new();
        for owner in owners.iter().flatten() {
            if !owner_ids.contains(&owner.id) {
                owner_ids.push(owner.id);
            }
        }
        let withheld = withheld_in_project(self.pool, project_id, &owner_ids).await?;
        let mut rows = Vec::new();
        for (store, store_owners) in recorded.iter().zip(&owners) {
            let names: Vec<String> = store_owners
                .iter()
                .map(|owner| name_in_project(owner, &withheld))
                .filter(|name| !name.is_empty())
                .collect();
            let declared = describe(
                self.pool,
                project_id,
                Some(store.kind.as_str()),
                store.purpose.as_ref().and_then(Value::as_str),
                store.retention.as_ref().and_then(Value::as_str),
            )
            .await?
            .and_then(|described| described.get("declared").cloned());
            rows.push(build_record_row(&RecordRowInput {
                store,
                owners: &names,
                data_type_names: &namer.names_of(&store.data_type_ids),
                declared: declared.as_ref(),
                flows: &flows,
                store_names: &store_names,
                store_regions: &store_regions,
                service_names: &service_names,
                telemetry_retention: retention.get(&store.id.to_string()),
                with_facts: data_store_id.is_some(),
            }));
        }
        Ok(RecordOfProcessing {
            counts: count_record_rows(&rows),
            rows,
            ..flags
        })
    }

    /// `readRow`: one store's row, as the reader may read it, with its facts.
    pub async fn read_row(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        data_store_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<RecordRow, DbError> {
        self.read(project_id, props, Some(data_store_id), now)
            .await?
            .rows
            .into_iter()
            .next()
            .ok_or_else(|| DbError::NotFound(NOT_IN_THE_RECORD_MESSAGE.to_string()))
    }

    /// The stores the reader may read: a role held to labels reads its own.
    async fn readable(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        data_store_id: Option<Uuid>,
    ) -> Result<HashSet<Uuid>, DbError> {
        let table = find_table("DataStore")
            .ok_or_else(|| DbError::Database("DataStore is not in the schema.".to_string()))?;
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(project_id.to_string()));
        query.insert("isArchived".to_string(), json!(false));
        if let Some(id) = data_store_id {
            query.insert("_id".to_string(), json!(id.to_string()));
        }
        let mut select = Map::new();
        select.insert("_id".to_string(), json!(true));
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                MAX_STORES,
                props,
                false,
            )
            .await?;
        Ok(found
            .rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(Value::as_str))
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect())
    }

    /// `readFlags`: whether OneUptime AI may draft, and whether the reader may change the record -
    /// by rows, as its writes are decided: one store by its own row, the whole record by whether
    /// any of the project's stores is one the reader may change.
    async fn flags(
        &self,
        project_id: Uuid,
        props: &InteractionProps,
        data_store_id: Option<Uuid>,
    ) -> Result<RecordOfProcessing, DbError> {
        let project: Option<(Option<bool>, Option<bool>)> = sqlx::query_as(
            r#"SELECT "enableAi", "enableAutomaticDataSecurityAi" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(self.pool)
        .await
        .map_err(db)?;
        let is_ai_enabled = project.and_then(|(enable_ai, _)| enable_ai) != Some(false);
        let can_edit = match data_store_id {
            Some(id) => may_change(self.service, id, props).await?,
            None => may_change_any(self.service, project_id, props).await?,
        };
        Ok(RecordOfProcessing {
            rows: Vec::new(),
            counts: RecordCounts::default(),
            is_ai_enabled,
            is_automatic_ai_on: is_ai_enabled
                && project.and_then(|(_, automatic)| automatic) == Some(true),
            can_edit,
            // A draft takes a person, whatever an API key may write.
            can_draft: can_edit && is_ai_enabled && props.user_type != UserType::Api,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> RecordStore {
        RecordStore {
            id: Uuid::nil(),
            name: "orders".to_string(),
            kind: "PostgreSQL".to_string(),
            region: Some("eu-central-1".to_string()),
            environment: Some("Production".to_string()),
            sensitivity: Some("Confidential".to_string()),
            data_categories: Some(json!(["Contact and identity", "Health"])),
            data_type_ids: vec!["email-address".to_string(), "us-ssn".to_string()],
            subject_countries: vec!["DE".to_string()],
            estimated_records: Some(150_000),
            ..RecordStore::default()
        }
    }

    fn row(
        store: &RecordStore,
        declared: Option<&Value>,
        retention: Option<&TelemetryStoreRetention>,
    ) -> RecordRow {
        let empty: HashMap<String, String> = HashMap::new();
        build_record_row(&RecordRowInput {
            store,
            owners: &["Ada".to_string()],
            data_type_names: &["Email address".to_string()],
            declared,
            flows: &[],
            store_names: &empty,
            store_regions: &empty,
            service_names: &empty,
            telemetry_retention: retention,
            with_facts: false,
        })
    }

    #[test]
    fn a_store_nobody_answered_for_is_incomplete_and_says_what_its_data_needs() {
        let built = row(&store(), None, None);
        assert_eq!(built.state, RecordRowState::Incomplete);
        assert_eq!(built.sensitivity, "Confidential");
        assert_eq!(built.purpose, "");
        assert_eq!(built.legal_basis, "");
        assert!(built
            .fields
            .iter()
            .all(|view| view.status == RecordFieldStatus::Empty));
        // The frameworks of what it holds, each once, in the order its types name them.
        assert!(
            built.frameworks.contains(&"GDPR".to_string()),
            "{:?}",
            built.frameworks
        );
        assert_eq!(
            built.frameworks.len(),
            built.frameworks.iter().collect::<HashSet<_>>().len()
        );
        assert_eq!(built.transfers_unknown_because, None);
        assert_eq!(
            built.impact_assessment.status,
            ImpactAssessmentStatus::Needed
        );
        assert_eq!(built.impact_assessment.triggers.len(), 2);
        assert!(built.facts.is_none());
    }

    #[test]
    fn a_person_s_words_complete_the_row_and_a_draft_puts_it_to_review() {
        let mut answered = store();
        answered.purpose = Some(json!("Billing"));
        answered.retention = Some(json!("7 years"));
        answered.legal_basis = Some(json!("Contract"));
        answered.data_subjects = Some(json!(["Customers"]));
        let built = row(&answered, None, None);
        assert_eq!(built.state, RecordRowState::Complete);
        assert_eq!(built.purpose, "Billing");
        assert_eq!(built.data_subjects, vec!["Customers".to_string()]);
        assert!(built
            .fields
            .iter()
            .all(|view| view.status == RecordFieldStatus::Written));
        let mut drafted = store();
        drafted.record_drafts = Some(json!({
            "fields": { "purpose": { "draft": { "value": "Billing", "draftedAt": "t1" } } },
        }));
        let built = row(&drafted, None, None);
        assert_eq!(built.state, RecordRowState::ToReview);
        // A draft is never the record's value: it waits beside it.
        assert_eq!(built.purpose, "");
        let purpose = &built.fields[0];
        assert_eq!(purpose.status, RecordFieldStatus::Drafted);
        assert_eq!(
            purpose.draft.as_ref().map(|draft| draft.value.clone()),
            Some(RecordFieldValue::Text("Billing".to_string()))
        );
    }

    #[test]
    fn a_telemetry_store_s_retention_and_a_declared_store_s_record_are_filled_in() {
        let mut logs = store();
        logs.kind = "Logs".to_string();
        let retention = TelemetryStoreRetention {
            signal: "logs",
            days: 30,
            max_days: Some(90),
        };
        let built = row(&logs, None, Some(&retention));
        assert_eq!(built.retention, "30 days, some records up to 90 days");
        assert_eq!(built.fields[1].status, RecordFieldStatus::FilledIn);
        assert_eq!(
            serde_json::to_value(&built.telemetry_retention).unwrap_or_default(),
            json!({ "signal": "logs", "days": 30, "maxDays": 90 })
        );
        let declared = json!({ "purpose": "Network and information security (GDPR Recital 49)",
                               "retentionText": "15\u{a0}days" });
        let mut events = store();
        events.retention = Some(json!("Ours"));
        let built = row(&events, Some(&declared), None);
        assert_eq!(built.state, RecordRowState::Declared);
        assert_eq!(
            built.purpose,
            "Network and information security (GDPR Recital 49)"
        );
        // The team's own retention stands before OneUptime's.
        assert_eq!(built.retention, "Ours");
        assert_eq!(built.fields[1].status, RecordFieldStatus::Written);
        assert_eq!(built.legal_basis, "Legitimate interests");
        assert_eq!(built.fields[3].status, RecordFieldStatus::Empty);
        // A store OneUptime declares never needs an assessment here.
        assert_eq!(
            built.impact_assessment.status,
            ImpactAssessmentStatus::NotNeeded
        );
        assert_eq!(count_record_rows(&[built]), RecordCounts::default());
    }

    #[test]
    fn someone_only_invited_is_named_as_the_project_named_them() {
        let owner = Owner {
            id: Uuid::nil(),
            name: Some(" Ada Lovelace ".to_string()),
            email: Some(" ada@example.com ".to_string()),
        };
        assert_eq!(name_in_project(&owner, &HashMap::new()), "Ada Lovelace");
        let typed = HashMap::from([(
            Uuid::nil(),
            Withheld {
                name: Some("Ada from Ops".to_string()),
                email: Some("ada@ops.example.com".to_string()),
            },
        )]);
        assert_eq!(name_in_project(&owner, &typed), "Ada from Ops");
        let addressed = HashMap::from([(
            Uuid::nil(),
            Withheld {
                name: None,
                email: Some("ada@ops.example.com".to_string()),
            },
        )]);
        assert_eq!(name_in_project(&owner, &addressed), "ada@ops.example.com");
        let unnamed = Owner {
            name: Some("  ".to_string()),
            ..owner
        };
        assert_eq!(
            name_in_project(&unnamed, &HashMap::new()),
            "ada@example.com"
        );
    }
}
