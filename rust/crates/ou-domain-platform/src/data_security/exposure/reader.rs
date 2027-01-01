//! What Data Security knows of a case's exposure, read (Node's
//! `Server/Utils/DataSecurity/ExposureAssessmentReader.ts` at `9d77202ce4e`, #10377).
//!
//! An exposure's assessment is worked out by plain code ([`super::view`]) from what Data Security
//! keeps:
//!
//! - the case, its entities, and which of them is a data store;
//! - the store's exposure issues - the ones the case holds, else the store's own - and their
//!   timelines: when each opened, reopened and resolved;
//! - the store's timeline: Data Security's own response that closed it, Block public access or
//!   Revoke sharing;
//! - the cloud's change log: the changes of who can reach the store around the exposure, matched
//!   to it as the change signals match them ([`super::changes`]) - best effort, read with a bound;
//! - who can reach the store: counted, never named;
//! - the secrets found in it: each type and where - never a sample, which is not read;
//! - the store's configuration: whether reads are logged, its region, what it holds, about how
//!   many records, the countries its data types say its people are in, and the people its record
//!   of processing says it is about;
//! - the case's tasks, matched to the playbook's checklist ([`super::checklist`]).
//!
//! Who reads it: the case's readers who may read the store and its findings too ([`may_read`]),
//! since it names what the store holds. The case, its stores and whether they read the findings
//! of each are asked as the reader first - a case or a store a label keeps from them is not
//! found - and the rest is read as OneUptime, once that passed.

use super::breach_laws::BreachPlace;
use super::changes::{
    attribute, closes_exposure, snapshot_ids_of_posture, store_changes, StoreChangeMatcher,
    StoreForChange, CLOUD_SOURCE,
};
use super::checklist::{checklist_answers, ChecklistAnswer, ChecklistTask};
use super::log_reads::{LogRead, LogUnreadReason};
use super::reads::{exposure_reads, Grant, ReadsFacts, EXPOSURE_CHECK_IDS};
use super::s3_access_logs::{
    connection_data_security_level, read_s3_access_logs_for_window, unread_logs, AwsS3LogReader,
    S3LogReadLimits, S3LogReadLimitsInTime, WindowLogReadParams,
};
use super::stored::{read_stored, StoredAssessment};
use super::view::{build_view, AssessmentView, IssueView, StoreView, ViewFacts};
use super::whose::{whose_data, DataType, Secret, WhoseFacts, MAX_EXPOSURE_SECRETS};
use super::window::{
    exposure_change_operations, exposure_window, to_iso, IssueEntry, IssueEvent, IssueFacts,
    ResponseEntry, StoreChange, Window, WindowFacts, EXPOSING_CHANGE_LOOKBACK_IN_DAYS,
};
use crate::caller_guard::{holds_any_of, Model};
use crate::data_security::ai::engine::read_data_types;
use crate::data_security::ai::input::{effective_sensitivity_of, DataTypeNamer, StoreRecord};
use crate::data_security::cloud_region_country::cloud_region_location;
use crate::data_security::kinds::{data_store_key_of_entity, kind, name_in_cloud};
use crate::data_security::posture::Posture;
use crate::security_signals::entities::{read_security_entities, ENTITY_DATA_STORE};
use chrono::{DateTime, Duration, Utc};
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_db_ch::{
    format_clickhouse_datetime64, to_array_text, ChParamType, ClickHouseClient, QuerySettings,
    Statement,
};
use ou_db_pg::{find_table, DatabaseRequestType, DbError, InteractionProps, PgRow, PgService};
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::target::AWS;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::time::Instant;
use uuid::Uuid;

/// `READ_REFUSED_MESSAGE`.
pub const READ_REFUSED_MESSAGE: &str = "An exposure assessment names what a data store holds, so it takes reading the security case, the data store and the store's findings. Ask a Project Admin for a role that reads all three.";

/// `CHANGE_REFUSED_MESSAGE`.
pub const CHANGE_REFUSED_MESSAGE: &str = "Changing an exposure assessment takes permission to edit the security case, and to read the data store and its findings.";

/// `NOT_ABOUT_A_STORE_MESSAGE`.
pub const NOT_ABOUT_A_STORE_MESSAGE: &str =
    "This security case is about no data store you may read, so there is no exposure to assess.";

/// A case the caller may not read, or none.
pub const CASE_NOT_FOUND_MESSAGE: &str = "Security case not found.";

// The most exposure issues, timeline entries, grants and changes one assessment reads.
const MAX_EXPOSURE_ISSUES: i64 = 20;
const MAX_ISSUE_FEED_ITEMS: i64 = 500;
const MAX_STORE_RESPONSES: i64 = 100;
const MAX_GRANTS: i64 = 1000;
const MAX_CHANGES: usize = 500;
const MAX_TASKS: u32 = 200;
const MAX_CASE_STORES: usize = 20;

fn table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("{name} is not in the schema.")))
}

fn select(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect()
}

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

fn text_of(row: &PgRow, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn millis(at: Option<DateTime<Utc>>) -> Option<i64> {
    at.map(|at| at.timestamp_millis())
}

/// `holdsModelPermission` of a model's read.
fn holds_model_read(props: &InteractionProps, table: &'static str) -> bool {
    let model = Model::Table(table);
    holds_any_of(
        props,
        model.permissions(DatabaseRequestType::Read),
        model.wildcard(DatabaseRequestType::Read),
        false,
    )
}

/// `mayRead`: whether a caller may read a case's exposure assessment - one who may read security
/// cases, data stores and the stores' findings.
pub fn may_read(props: &InteractionProps) -> bool {
    props.is_root
        || (holds_model_read(props, "SecurityCase")
            && holds_model_read(props, "DataStore")
            && holds_model_read(props, "DataStoreFinding"))
}

/// `mayReadAccess`: whether a caller may read who can reach a data store, of any.
pub fn may_read_access(props: &InteractionProps) -> bool {
    props.is_root || holds_model_read(props, "DataStoreAccess")
}

/// Whether a reader of the assessment may see who read its store by name (#10951): one who may
/// read who can reach this very store, as its Who Can Reach It page decides. Everyone else sees
/// the counts.
pub(super) async fn may_read_access_of(
    service: &PgService,
    project_id: Uuid,
    data_store_id: &str,
    props: &InteractionProps,
) -> Result<bool, DbError> {
    Ok(may_read_access(props)
        && reads_about_store(service, "DataStoreAccess", project_id, data_store_id, props).await?)
}

/// Whether the caller reads the records of `table_name` that are about a store: their permission
/// to read such records may reach those of other stores alone.
async fn reads_about_store(
    service: &PgService,
    table_name: &str,
    project_id: Uuid,
    data_store_id: &str,
    props: &InteractionProps,
) -> Result<bool, DbError> {
    let about_it = json!({ "projectId": project_id, "dataStoreId": data_store_id });
    let read = service
        .would_read(table(table_name)?, &about_it, props)
        .await;
    match read {
        Err(DbError::NotAuthorized(_)) => Ok(false),
        answer => answer,
    }
}

/// `mayChange`: whether a reader may change the assessment - start it, draft it, edit a draft,
/// say where the people live. One who may update this case, by its own row, as an update of it
/// through the API would decide: the assessment is a column of the case, written as OneUptime,
/// and holding a case-editing permission somewhere in the project does not decide a change of
/// one case.
pub async fn may_change(
    service: &PgService,
    security_case_id: Uuid,
    props: &InteractionProps,
) -> Result<bool, DbError> {
    if props.is_root {
        return Ok(true);
    }
    if !may_read(props) {
        return Ok(false);
    }
    match service
        .find_one_updatable_by_id(
            table("SecurityCase")?,
            security_case_id,
            &select(&["_id"]),
            props,
        )
        .await
    {
        Ok(row) => Ok(row.is_some()),
        // A caller who may not update security cases at all, or not on their plan.
        Err(DbError::NotAuthorized(_) | DbError::PaymentRequired(_)) => Ok(false),
        Err(error) => Err(error),
    }
}

/// A store the case is about, as the caller may read it (`ExposureCaseStore`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseStore {
    /// Its id.
    pub data_store_id: String,
    /// Its name.
    pub name: String,
    /// Its kind.
    pub kind: String,
    /// How sensitive it is.
    pub sensitivity: String,
}

impl CaseStore {
    /// As the server answers it.
    pub fn to_json(&self) -> Value {
        json!({
            "dataStoreId": self.data_store_id,
            "name": self.name,
            "kind": self.kind,
            "sensitivity": self.sensitivity,
        })
    }
}

/// The case as the reader may read it, its stores, and the assessment it keeps
/// (`ExposureCaseScope`).
#[derive(Debug, Clone, PartialEq)]
pub struct CaseScope {
    /// The case.
    pub security_case_id: Uuid,
    /// The stores it is about that the reader may read.
    pub stores: Vec<CaseStore>,
    /// Its assessment, when it has one.
    pub stored: Option<StoredAssessment>,
}

fn case_store(row: &PgRow) -> CaseStore {
    let sensitivity = row.get("sensitivity").and_then(Value::as_str);
    let sensitivity_override = row.get("sensitivityOverride").and_then(Value::as_str);
    CaseStore {
        data_store_id: text_of(row, "_id"),
        name: text_of(row, "name"),
        kind: text_of(row, "kind"),
        sensitivity: effective_sensitivity_of(sensitivity, sensitivity_override),
    }
}

/// `readScope`: the case as the caller may read it, the stores it is about that they may read
/// with their findings, and the assessment it keeps. A caller who may read no store's findings
/// is refused before anything is read, and one who may not read the assessed store's is refused.
pub async fn read_scope(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
) -> Result<CaseScope, DbError> {
    if !may_read(props) {
        return Err(DbError::NotAuthorized(READ_REFUSED_MESSAGE.to_string()));
    }
    let security_case = service
        .find_by(
            table("SecurityCase")?,
            Map::from_iter([
                ("_id".to_string(), json!(security_case_id.to_string())),
                ("projectId".to_string(), json!(project_id.to_string())),
            ]),
            Some(&select(&["_id", "entities"])),
            None,
            0,
            1,
            props,
            false,
        )
        .await?
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| DbError::NotFound(CASE_NOT_FOUND_MESSAGE.to_string()))?;
    let kept: Option<Value> = sqlx::query_scalar(
        r#"SELECT "exposureAssessment" FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(security_case_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .flatten();
    let stored = read_stored(kept.as_ref());

    let mut store_keys: Vec<String> = Vec::new();
    for entity in read_security_entities(security_case.get("entities")) {
        if entity.entity_type != ENTITY_DATA_STORE {
            continue;
        }
        let Some(key) = data_store_key_of_entity(&entity.value) else {
            continue;
        };
        if !store_keys.iter().any(|known| known == key) {
            store_keys.push(key.to_string());
        }
    }
    store_keys.truncate(MAX_CASE_STORES);

    let stores = table("DataStore")?;
    let store_select = select(&["_id", "name", "kind", "sensitivity", "sensitivityOverride"]);
    let mut readable: Vec<PgRow> = Vec::new();
    if !store_keys.is_empty() {
        let named = service
            .find_by(
                stores,
                Map::from_iter([
                    ("projectId".to_string(), json!(project_id.to_string())),
                    (
                        "storeKey".to_string(),
                        json!({ "_type": "Includes", "value": store_keys }),
                    ),
                    ("isArchived".to_string(), json!(false)),
                ]),
                Some(&store_select),
                None,
                0,
                u32::try_from(MAX_CASE_STORES).unwrap_or(u32::MAX),
                props,
                false,
            )
            .await?
            .rows;
        for store in named {
            let id = text_of(&store, "_id");
            if reads_about_store(service, "DataStoreFinding", project_id, &id, props).await? {
                readable.push(store);
            }
        }
    }

    // The store the assessment is about, though the case no longer names it.
    if let Some(stored) = &stored {
        if !readable
            .iter()
            .any(|store| text_of(store, "_id") == stored.data_store_id)
        {
            let assessed = match Uuid::parse_str(&stored.data_store_id) {
                Ok(data_store_id) => service
                    .find_by(
                        stores,
                        Map::from_iter([
                            ("_id".to_string(), json!(data_store_id.to_string())),
                            ("projectId".to_string(), json!(project_id.to_string())),
                        ]),
                        Some(&store_select),
                        None,
                        0,
                        1,
                        props,
                        false,
                    )
                    .await?
                    .rows
                    .into_iter()
                    .next(),
                Err(_) => None,
            };
            let refused = || DbError::NotAuthorized(READ_REFUSED_MESSAGE.to_string());
            let assessed = assessed.ok_or_else(refused)?;
            let id = &stored.data_store_id;
            if !reads_about_store(service, "DataStoreFinding", project_id, id, props).await? {
                return Err(refused());
            }
            readable.push(assessed);
        }
    }

    Ok(CaseScope {
        security_case_id,
        stores: readable
            .iter()
            .filter(|store| !text_of(store, "_id").is_empty())
            .map(case_store)
            .collect(),
        stored,
    })
}

/// What the store is read with (`EXPOSURE_STORE_SELECT`): what plain code assesses, and what
/// OneUptime AI may be told of it.
#[derive(Debug, Clone, Default, PartialEq)]
struct ExposureStore {
    id: Uuid,
    name: Option<String>,
    kind: Option<String>,
    provider: Option<String>,
    region: Option<String>,
    environment: Option<String>,
    sensitivity: Option<String>,
    sensitivity_override: Option<String>,
    exposure: Option<String>,
    is_public_by_design: bool,
    posture: Option<Value>,
    data_type_ids: Option<Value>,
    data_categories: Option<Value>,
    subject_countries: Option<Value>,
    estimated_records: Option<i64>,
    data_subjects: Option<Value>,
    first_seen_at: Option<DateTime<Utc>>,
    cloud_resource_id: Option<Uuid>,
    provider_resource_id: Option<String>,
    cloud_account_number: Option<String>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for ExposureStore {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            kind: row.try_get("kind")?,
            provider: row.try_get("provider")?,
            region: row.try_get("region")?,
            environment: row.try_get("environment")?,
            sensitivity: row.try_get("sensitivity")?,
            sensitivity_override: row.try_get("sensitivityOverride")?,
            exposure: row.try_get("exposure")?,
            is_public_by_design: row.try_get("isPublicByDesign")?,
            posture: row.try_get("posture")?,
            data_type_ids: row.try_get("dataTypeIds")?,
            data_categories: row.try_get("dataCategories")?,
            subject_countries: row.try_get("subjectCountries")?,
            estimated_records: row.try_get("estimatedRecords")?,
            data_subjects: row.try_get("dataSubjects")?,
            first_seen_at: row.try_get("firstSeenAt")?,
            cloud_resource_id: row.try_get("cloudResourceId")?,
            provider_resource_id: row.try_get("providerResourceId")?,
            cloud_account_number: row.try_get("cloudAccountNumber")?,
        })
    }
}

/// The texts of a JSON list; none for anything else.
fn texts_of(value: Option<&Value>) -> Vec<String> {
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

impl ExposureStore {
    fn sensitivity(&self) -> String {
        effective_sensitivity_of(
            self.sensitivity.as_deref(),
            self.sensitivity_override.as_deref(),
        )
    }

    /// The store as OneUptime AI may be told of it (`AiStoreRecord`).
    fn record(&self) -> StoreRecord {
        StoreRecord {
            id: self.id.to_string(),
            name: self.name.clone(),
            kind: self.kind.clone(),
            provider: self.provider.clone(),
            region: self.region.clone(),
            environment: self.environment.clone(),
            sensitivity: self.sensitivity.clone(),
            sensitivity_override: self.sensitivity_override.clone(),
            data_type_ids: texts_of(self.data_type_ids.as_ref()),
            data_categories: texts_of(self.data_categories.as_ref()),
            exposure: self.exposure.clone(),
            is_public_by_design: self.is_public_by_design,
            posture: self.posture.clone(),
            estimated_records: self.estimated_records.map(|records| records as f64),
            ..StoreRecord::default()
        }
    }
}

/// What a person said of the exposure, as the case keeps it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Said<'a> {
    /// Where the people live.
    pub places_named: Option<&'a [BreachPlace]>,
    /// Whether the organization holds the data for another (#11427).
    pub holds_for_another: Option<bool>,
    /// What OneUptime last read of the store's access logs (#10951).
    pub log_read: Option<&'a LogRead>,
}

/// The assessment of a store as plain code works it out, and the store as OneUptime AI may be
/// told of it (`ReadExposure`).
#[derive(Debug, Clone, PartialEq)]
pub struct ReadExposure {
    /// The store.
    pub store: StoreRecord,
    /// The assessment.
    pub view: AssessmentView,
}

/// `readView`: everything plain code assesses an exposure from, read as OneUptime - the caller's
/// reads of the case and the store passed already ([`read_scope`]) - and worked out.
pub async fn read_view(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    security_case_id: Uuid,
    data_store_id: Uuid,
    said: Said<'_>,
    now: DateTime<Utc>,
) -> Result<ReadExposure, DbError> {
    let store: ExposureStore = sqlx::query_as(
        r#"SELECT "_id", "name", "kind", "provider", "region", "environment", "sensitivity",
                  "sensitivityOverride", "exposure", COALESCE("isPublicByDesign", false) AS "isPublicByDesign",
                  "posture", "dataTypeIds", "dataCategories", "subjectCountries",
                  "estimatedRecords"::bigint AS "estimatedRecords", "dataSubjects", "firstSeenAt",
                  "cloudResourceId", "providerResourceId", "cloudAccountNumber"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .ok_or_else(|| DbError::NotFound(NOT_ABOUT_A_STORE_MESSAGE.to_string()))?;
    let now_ms = now.timestamp_millis();

    let issues = read_exposure_issues(pool, project_id, security_case_id, store.id).await?;
    let mut timelines = read_issue_timelines(pool, project_id, &issues).await?;
    let issue_facts: Vec<IssueFacts> = issues
        .iter()
        .map(|issue| IssueFacts {
            id: issue.id.to_string(),
            check_id: issue.check_id.clone(),
            title: Some(issue.title.clone().unwrap_or_default()),
            severity: Some(issue.severity.clone().unwrap_or_default()),
            status: Some(issue.status.clone().unwrap_or_default()),
            first_detected_at: millis(issue.first_detected_at),
            resolved_at: millis(issue.resolved_at),
            timeline: timelines.remove(&issue.id).unwrap_or_default(),
        })
        .collect();
    let first_found = issue_facts
        .iter()
        .map(|issue| issue.first_detected_at.unwrap_or(now_ms))
        .chain([now_ms])
        .min()
        .unwrap_or(now_ms);
    let since = DateTime::<Utc>::from_timestamp_millis(first_found).unwrap_or(now)
        - Duration::days(EXPOSING_CHANGE_LOOKBACK_IN_DAYS);
    let changes = match clickhouse {
        Some(clickhouse) => read_store_changes(clickhouse, project_id, &store, since, now).await,
        None => Vec::new(),
    };
    let responses = read_store_responses(pool, project_id, store.id).await?;
    let window = exposure_window(&WindowFacts {
        issues: &issue_facts,
        changes: &changes,
        responses: &responses,
        store_first_seen_at: millis(store.first_seen_at),
        now: now_ms,
    });

    let grants = read_grants(pool, project_id, store.id).await?;
    let check_ids: Vec<String> = issue_facts
        .iter()
        .map(|issue| issue.check_id.clone())
        .collect();
    let reads = exposure_reads(&ReadsFacts {
        access_logging: store
            .posture
            .as_ref()
            .and_then(|posture| posture.get("accessLogging"))
            .and_then(Value::as_bool),
        exposure_check_ids: &check_ids,
        is_store_public: store.exposure.as_deref() == Some("Public"),
        grants: &grants,
        window: window.as_ref(),
        now: now_ms,
        log_read: said.log_read,
    });

    let location = cloud_region_location(store.region.as_deref());
    let data_types =
        read_exposure_data_types(pool, project_id, &texts_of(store.data_type_ids.as_ref())).await?;
    // Node works out whose data it is without a custom type's category (`categoryOf`): a custom
    // type names no breach element here.
    let category_of: HashMap<String, String> = HashMap::new();
    let subject_countries = texts_of(store.subject_countries.as_ref());
    let people = texts_of(store.data_subjects.as_ref());
    let whose = whose_data(&WhoseFacts {
        data_types: &data_types,
        category_of: &category_of,
        estimated_records: store.estimated_records.map(|records| records as f64),
        subject_countries: &subject_countries,
        places_named: said.places_named,
        region: store.region.as_deref(),
        region_country: location.as_ref().and_then(|location| location.country),
        region_is_in_eea: location.as_ref().map(|location| location.is_in_eea),
        people: &people,
    });
    let (secrets_to_rotate, has_more_secrets) =
        read_secrets_to_rotate(pool, project_id, store.id, window.as_ref()).await?;

    let view = build_view(ViewFacts {
        store: StoreView {
            id: store.id.to_string(),
            name: store.name.clone().unwrap_or_default(),
            kind: store.kind.clone().unwrap_or_default(),
            provider: store
                .provider
                .clone()
                .filter(|provider| !provider.is_empty()),
            region: store.region.clone().filter(|region| !region.is_empty()),
            environment: store
                .environment
                .clone()
                .filter(|environment| !environment.is_empty()),
            sensitivity: store.sensitivity(),
            exposure: store
                .exposure
                .clone()
                .filter(|exposure| !exposure.is_empty())
                .unwrap_or_else(|| "Unknown".to_string()),
        },
        exposure_issues: issues
            .iter()
            .map(|issue| IssueView {
                id: issue.id.to_string(),
                check_id: issue.check_id.clone(),
                title: issue.title.clone().unwrap_or_default(),
                severity: issue.severity.clone().unwrap_or_default(),
                status: issue.status.clone().unwrap_or_default(),
                first_detected_at: millis(issue.first_detected_at).map(to_iso),
                resolved_at: millis(issue.resolved_at).map(to_iso),
            })
            .collect(),
        window,
        reads,
        whose,
        secrets_to_rotate,
        has_more_secrets,
        holds_for_another: said.holds_for_another,
        now: now_ms,
    });
    Ok(ReadExposure {
        store: store.record(),
        view,
    })
}

/// One of the store's exposure issues, as the assessment reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExposureIssue {
    id: Uuid,
    check_id: String,
    title: Option<String>,
    severity: Option<String>,
    status: Option<String>,
    first_detected_at: Option<DateTime<Utc>>,
    resolved_at: Option<DateTime<Utc>>,
    security_case_id: Option<Uuid>,
}

type IssueRow = (
    Uuid,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<Uuid>,
);

/// A line of an issue's timeline: its issue, its event and when.
type TimelineRow = (Option<Uuid>, String, Option<DateTime<Utc>>);

/// A grant: its principal, whether it is outside, public or seen in traces, and its last use.
type GrantRow = (Option<String>, bool, bool, bool, Option<DateTime<Utc>>);

/// A secret's finding: its type, the type's name, where, what kind of place, and when it was fixed.
type SecretRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
);

/// `readExposureIssues`: the store's exposure issues - those the case holds, else the store's own
/// (a case a person opened, or one about a store whose issue joined another case).
async fn read_exposure_issues(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
    data_store_id: Uuid,
) -> Result<Vec<ExposureIssue>, DbError> {
    let rows: Vec<IssueRow> = sqlx::query_as(
        r#"SELECT "_id", "checkId", "title", "severity", "status", "firstDetectedAt", "resolvedAt",
                  "securityCaseId"
           FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "checkId" = ANY($3) AND "deletedAt" IS NULL
           ORDER BY "firstDetectedAt" DESC
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(data_store_id)
    .bind(EXPOSURE_CHECK_IDS.map(str::to_string).to_vec())
    .bind(MAX_EXPOSURE_ISSUES)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let issues: Vec<ExposureIssue> = rows
        .into_iter()
        .map(
            |(
                id,
                check_id,
                title,
                severity,
                status,
                first_detected_at,
                resolved_at,
                security_case_id,
            )| {
                ExposureIssue {
                    id,
                    check_id,
                    title,
                    severity,
                    status,
                    first_detected_at,
                    resolved_at,
                    security_case_id,
                }
            },
        )
        .collect();
    let of_case: Vec<ExposureIssue> = issues
        .iter()
        .filter(|issue| issue.security_case_id == Some(security_case_id))
        .cloned()
        .collect();
    Ok(if of_case.is_empty() { issues } else { of_case })
}

/// `readIssueTimelines`: when each issue opened, reopened and resolved, from its timeline.
async fn read_issue_timelines(
    pool: &PgPool,
    project_id: Uuid,
    issues: &[ExposureIssue],
) -> Result<HashMap<Uuid, Vec<IssueEntry>>, DbError> {
    let mut timelines: HashMap<Uuid, Vec<IssueEntry>> = HashMap::new();
    if issues.is_empty() {
        return Ok(timelines);
    }
    let ids: Vec<Uuid> = issues.iter().map(|issue| issue.id).collect();
    let rows: Vec<TimelineRow> = sqlx::query_as(
        r#"SELECT "dataSecurityIssueId", "dataSecurityIssueFeedEventType", COALESCE("postedAt", "createdAt")
           FROM "DataSecurityIssueFeed"
           WHERE "projectId" = $1 AND "dataSecurityIssueId" = ANY($2)
             AND "dataSecurityIssueFeedEventType" IN ('IssueOpened', 'Reopened', 'Resolved')
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&ids)
    .bind(MAX_ISSUE_FEED_ITEMS)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    for (issue_id, event_type, at) in rows {
        let event = match event_type.as_str() {
            "IssueOpened" => IssueEvent::Opened,
            "Reopened" => IssueEvent::Reopened,
            "Resolved" => IssueEvent::Resolved,
            _ => continue,
        };
        let (Some(issue_id), Some(at)) = (issue_id, at) else {
            continue;
        };
        timelines.entry(issue_id).or_default().push(IssueEntry {
            event,
            at: Some(at.timestamp_millis()),
        });
    }
    Ok(timelines)
}

/// `readStoreResponses`: Data Security's own responses that closed the store - Block public
/// access, Revoke sharing - from its timeline.
async fn read_store_responses(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<Vec<ResponseEntry>, DbError> {
    let rows: Vec<(String, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", COALESCE("postedAt", "createdAt")
           FROM "DataStoreFeed"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "dataStoreFeedEventType" = 'ResponseActionTaken'
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(data_store_id)
    .bind(MAX_STORE_RESPONSES)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .filter_map(|(markdown, at)| {
            Some(ResponseEntry {
                at: Some(at?.timestamp_millis()),
                closes_exposure: closes_exposure(&markdown)?,
            })
        })
        .collect())
}

/// `readStoreChanges`: the changes of the cloud's log that moved who can reach the store, between
/// two moments - read from the change events by their time, the way the change signals read them,
/// and matched to the store as they match them. Best effort: a log that cannot be read gives none,
/// and the window then says "at least since".
async fn read_store_changes(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    store: &ExposureStore,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Vec<StoreChange> {
    let mut statement = Statement::from_sql(
        "SELECT toUnixTimestamp64Milli(time) AS timeInMs, attributes FROM ChangeEventV1 WHERE projectId = ",
    );
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND time >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    statement.push_sql(" AND time <= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(until));
    statement.push_sql(" AND attributes[");
    statement.push_param(ChParamType::String, attribute::SOURCE);
    statement.push_sql("] = ");
    statement.push_param(ChParamType::String, CLOUD_SOURCE);
    statement.push_sql(" AND attributes[");
    statement.push_param(ChParamType::String, attribute::CLOUD_OPERATION);
    statement.push_sql("] IN ");
    let operations: Vec<String> = exposure_change_operations()
        .into_iter()
        .map(str::to_string)
        .collect();
    statement.push_param(ChParamType::ArrayString, to_array_text(&operations));
    statement.push_sql(&format!(
        " AND retentionDate >= now() ORDER BY time ASC LIMIT {MAX_CHANGES}"
    ));
    let settings = QuerySettings {
        max_execution_time_secs: Some(30),
        ..QuerySettings::background()
    };
    match clickhouse
        .query_statement_json_values(&statement, &settings)
        .await
    {
        Ok(rows) => {
            let matcher = StoreChangeMatcher::new(&[StoreForChange {
                id: store.id.to_string(),
                kind: store.kind.clone().unwrap_or_default(),
                cloud_resource_id: store.cloud_resource_id.map(|id| id.to_string()),
                provider_resource_id: store.provider_resource_id.clone(),
                cloud_account_number: store.cloud_account_number.clone(),
                snapshot_ids: snapshot_ids_of_posture(&Posture::of(store.posture.as_ref())),
            }]);
            store_changes(&rows, &matcher)
        }
        Err(error) => {
            tracing::error!(
                "DataSecurity: could not read the change log around store {}'s exposure; its window says \"at least since\": {error}",
                store.id
            );
            Vec::new()
        }
    }
}

/// Connected cloud account IDs for `project_id` and `provider` (`DataSecurityRunner.connectedAccounts`).
pub async fn connected_accounts(
    pool: &PgPool,
    project_id: Uuid,
    provider: &str,
) -> Result<Vec<String>, DbError> {
    let rows: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT DISTINCT "accountId" FROM "CloudAccount"
           WHERE "projectId" = $1 AND "provider" = $2 AND "deletedAt" IS NULL
           LIMIT 5000"#,
    )
    .bind(project_id)
    .bind(provider)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .flatten()
        .filter(|account_id| !account_id.is_empty())
        .collect())
}

/// What `read_access_logs` reads from `DataStore`.
type StoreForLogsRow = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Value>,
    Option<Uuid>,
    Option<String>,
);

/// What `read_access_logs` reads from `CloudConnection`.
type CloudConnectionForLogsRow = (Uuid, String, Option<Value>, Option<String>);

/// `readAccessLogs`: what the store's server access logs say of the exposure's window (#10951),
/// read as far as `limits` let it, never failing — a store whose logs cannot be read says why.
#[allow(clippy::too_many_arguments)]
pub async fn read_access_logs(
    pool: &PgPool,
    clouds: Option<&Clouds>,
    secrets: (&str, Option<&str>),
    project_id: Uuid,
    data_store_id: Uuid,
    window: Option<&Window>,
    limits: S3LogReadLimitsInTime,
    now: DateTime<Utc>,
) -> LogRead {
    let Some(window) = window else {
        return unread_logs(LogUnreadReason::NoWindow, now, None, None, None);
    };

    let window_start_str = window.start.clone();
    let window_end_str = window
        .end
        .clone()
        .unwrap_or_else(|| to_iso(now.timestamp_millis()));

    let fail_unreadable = |error: &str| {
        tracing::error!(
            "DataSecurity: could not read the access logs of store {data_store_id} for its exposure: {error}"
        );
        unread_logs(
            LogUnreadReason::LogsUnreadable,
            now,
            None,
            Some(window_start_str.clone()),
            Some(window_end_str.clone()),
        )
    };

    let (Ok(window_start), Ok(window_end)) = (
        DateTime::parse_from_rfc3339(&window_start_str).map(|dt| dt.with_timezone(&Utc)),
        DateTime::parse_from_rfc3339(&window_end_str).map(|dt| dt.with_timezone(&Utc)),
    ) else {
        return fail_unreadable("invalid exposure window timestamp");
    };

    let store: Option<StoreForLogsRow> = match sqlx::query_as(
        r#"SELECT "kind", "providerResourceId", "region", "posture", "cloudConnectionId",
                  "cloudAccountNumber"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(row) => row,
        Err(error) => return fail_unreadable(&error.to_string()),
    };

    let Some((kind, cloud_id, region, posture, cloud_connection_id, cloud_account_number)) = store
    else {
        return unread_logs(
            LogUnreadReason::NotSupported,
            now,
            None,
            Some(window_start_str),
            Some(window_end_str),
        );
    };

    // By its id: people may call the store something else.
    let bucket_name = kind
        .as_deref()
        .filter(|kind| *kind == kind::AWS_S3_BUCKET)
        .and_then(|kind| name_in_cloud(kind, cloud_id.as_deref().unwrap_or_default()));
    let Some(bucket_name) = bucket_name else {
        return unread_logs(
            LogUnreadReason::NotSupported,
            now,
            None,
            Some(window_start_str),
            Some(window_end_str),
        );
    };

    let access_logging = posture
        .as_ref()
        .and_then(|p| p.get("accessLogging"))
        .and_then(Value::as_bool);
    if access_logging != Some(true) {
        return unread_logs(
            LogUnreadReason::LoggingOff,
            now,
            None,
            Some(window_start_str),
            Some(window_end_str),
        );
    }

    let Some(connection_id) = cloud_connection_id else {
        return unread_logs(
            LogUnreadReason::NoContentAccess,
            now,
            None,
            Some(window_start_str),
            Some(window_end_str),
        );
    };

    let connection: Option<CloudConnectionForLogsRow> = match sqlx::query_as(
        r#"SELECT "_id", "provider", "config", "secrets"::text AS "secretsText"
           FROM "CloudConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "isEnabled" = true AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(row) => row,
        Err(error) => return fail_unreadable(&error.to_string()),
    };

    let Some((conn_id, provider, config, secrets_text)) = connection else {
        return unread_logs(
            LogUnreadReason::NoContentAccess,
            now,
            None,
            Some(window_start_str),
            Some(window_end_str),
        );
    };

    if connection_data_security_level(config.as_ref()) != "content" {
        return unread_logs(
            LogUnreadReason::NoContentAccess,
            now,
            None,
            Some(window_start_str),
            Some(window_end_str),
        );
    }

    let settings = match ConnectionSettings::from_row(
        project_id,
        conn_id,
        &provider,
        config.as_ref(),
        secrets_text.as_deref().unwrap_or(""),
        secrets.0,
        secrets.1,
    ) {
        Ok(settings) => settings,
        Err(error) => return fail_unreadable(&error.message),
    };

    let Some(clouds) = clouds else {
        return fail_unreadable("cloud HTTP client is not configured");
    };

    let mut own_account_ids: HashSet<String> = match connected_accounts(pool, project_id, AWS).await
    {
        Ok(ids) => ids.into_iter().collect(),
        Err(error) => return fail_unreadable(&error.to_string()),
    };
    let account_number = cloud_account_number.unwrap_or_default();
    if !account_number.is_empty() {
        own_account_ids.insert(account_number.clone());
    }

    let source_region = region
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .unwrap_or("us-east-1")
        .to_string();

    let reader = AwsS3LogReader::new(
        clouds.clone(),
        settings,
        bucket_name.to_string(),
        source_region.clone(),
        account_number.clone(),
    );

    let started = Instant::now();
    let deadline_at = now.timestamp_millis().saturating_add(limits.time_in_ms);
    read_s3_access_logs_for_window(
        WindowLogReadParams {
            reader: &reader,
            source_bucket: bucket_name,
            source_account_id: &account_number,
            source_region: &source_region,
            window_start,
            window_end,
            own_account_ids,
            limits: S3LogReadLimits {
                deadline_at,
                max_files: limits.max_files,
                max_bytes: limits.max_bytes,
                max_bytes_per_file: limits.max_bytes_per_file,
                concurrency: limits.concurrency,
            },
        },
        || now + Duration::from_std(started.elapsed()).unwrap_or_default(),
    )
    .await
}

/// `readGrants`: who can reach the store, but a service traces saw using it - the company's own.
async fn read_grants(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<Vec<Grant>, DbError> {
    let rows: Vec<GrantRow> = sqlx::query_as(
        r#"SELECT "principal", "isExternal", "isPublic", "isSeenInTraces", "lastUsedAt"
           FROM "DataStoreAccess"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(data_store_id)
    .bind(MAX_GRANTS)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    Ok(rows
        .into_iter()
        .filter(|(principal, _, _, is_seen_in_traces, _)| {
            !is_seen_in_traces
                && principal
                    .as_deref()
                    .is_some_and(|principal| !principal.is_empty())
        })
        .map(
            |(principal, is_external, is_public, _, last_used_at)| Grant {
                principal: principal.unwrap_or_default(),
                is_external,
                is_public,
                last_used_at: millis(last_used_at),
            },
        )
        .collect())
}

/// `readDataTypes`: the store's data types, each once, by the project's names for them and their
/// categories.
async fn read_exposure_data_types(
    pool: &PgPool,
    project_id: Uuid,
    data_type_ids: &[String],
) -> Result<Vec<DataType>, DbError> {
    let mut ids: Vec<&String> = Vec::new();
    for id in data_type_ids {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let (namer, category_of) = if ids.iter().any(|id| built_in_data_type(id).is_none()) {
        read_data_types(pool, project_id).await.map_err(db)?
    } else {
        (DataTypeNamer::new(HashMap::new()), HashMap::new())
    };
    let types = ids
        .into_iter()
        .map(|id| DataType {
            id: id.clone(),
            name: namer.name_of(id, None),
            category: built_in_data_type(id)
                .map(|info| info.category.to_string())
                .filter(|category| !category.is_empty())
                .or_else(|| category_of.get(id).cloned())
                .unwrap_or_default(),
        })
        .collect();
    Ok(types)
}

/// `readSecretsToRotate`: the secrets found in the store that were there while it was exposed -
/// each type and where, never a sample: a secret fixed before the window opened was never
/// exposed. The most recent first.
async fn read_secrets_to_rotate(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
    window: Option<&Window>,
) -> Result<(Vec<Secret>, bool), DbError> {
    let rows: Vec<SecretRow> =
        sqlx::query_as(
            r#"SELECT "dataTypeId", "dataTypeName", "location", "locationKind", "fixedAt"
               FROM "DataStoreFinding"
               WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "dataCategory" = 'Secrets and credentials'
                 AND "isSuppressed" = false AND "deletedAt" IS NULL
               ORDER BY "lastSeenAt" DESC
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(data_store_id)
        .bind(i64::try_from(MAX_EXPOSURE_SECRETS * 2).unwrap_or(i64::MAX))
        .fetch_all(pool)
        .await
        .map_err(db)?;
    let opened = window.and_then(|window| {
        DateTime::parse_from_rfc3339(&window.start)
            .ok()
            .map(|start| start.timestamp_millis())
    });
    let exposed: Vec<Secret> = rows
        .into_iter()
        .filter(|(_, _, _, _, fixed_at)| match (fixed_at, opened) {
            (Some(fixed_at), Some(opened)) => fixed_at.timestamp_millis() >= opened,
            _ => true,
        })
        .map(
            |(data_type_id, data_type_name, location, location_kind, fixed_at)| Secret {
                data_type_name: data_type_name
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| data_type_id.clone()),
                data_type_id,
                location: location.unwrap_or_default(),
                location_kind: location_kind.filter(|kind| !kind.is_empty()),
                is_still_there: fixed_at.is_none(),
            },
        )
        .collect();
    let has_more = exposed.len() > MAX_EXPOSURE_SECRETS;
    Ok((
        exposed.into_iter().take(MAX_EXPOSURE_SECRETS).collect(),
        has_more,
    ))
}

/// `readChecklist`: the playbook's checklist, matched to the case's tasks as the caller may read
/// them - a caller who may not read the case's tasks sees each line without its task.
pub async fn read_checklist(
    service: &PgService,
    project_id: Uuid,
    security_case_id: Uuid,
    props: &InteractionProps,
) -> Result<Vec<ChecklistAnswer>, DbError> {
    let tasks = match service
        .find_by(
            table("SecurityCaseTask")?,
            Map::from_iter([
                ("projectId".to_string(), json!(project_id.to_string())),
                (
                    "securityCaseId".to_string(),
                    json!(security_case_id.to_string()),
                ),
            ]),
            Some(&select(&["_id", "title", "responseStepKey", "isDone"])),
            Some(&Map::from_iter([("createdAt".to_string(), json!("ASC"))])),
            0,
            MAX_TASKS,
            props,
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(DbError::NotAuthorized(_)) => Vec::new(),
        Err(error) => return Err(error),
    };
    let tasks: Vec<ChecklistTask> = tasks
        .iter()
        .filter(|task| !text_of(task, "_id").is_empty())
        .map(|task| ChecklistTask {
            id: text_of(task, "_id"),
            title: task
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_string),
            response_step_key: task
                .get("responseStepKey")
                .and_then(Value::as_str)
                .map(str::to_string),
            is_done: task.get("isDone").and_then(Value::as_bool),
        })
        .collect();
    Ok(checklist_answers(&tasks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_s_sensitivity_stands_over_the_scans() {
        assert_eq!(
            effective_sensitivity_of(Some("Internal"), Some("Restricted")),
            "Restricted"
        );
        assert_eq!(
            effective_sensitivity_of(Some("Internal"), Some("")),
            "Internal"
        );
        assert_eq!(effective_sensitivity_of(Some("Secret"), None), "Public");
        assert_eq!(effective_sensitivity_of(None, None), "Public");
    }
}
