//! Why a data alert most likely happened, and what it reaches (Node's `DataAlertExplanation.ts`,
//! `DataAlertCauseTitles.ts`, and `DataAlertFeedback.ts` ranking at `9d77202ce4e`).
//!
//! Reads the deterministic facts next to an alert — each source on its own so one that fails
//! leaves only itself out — and ranks them: an alert upstream, a failed run of a pipeline that
//! writes the table, a deploy of a service that writes it, its failing writes, a column that
//! changed, and the database or server itself. Then reads what depends on the table: tables down
//! its lineage (most relied on first), dashboards, services reading them, and the teams and people
//! who own them.
//!
//! Only the tables and pipelines its reader may read are told (#9526, #9562), matching the alert's
//! Lineage card beside it; and an alert, an exception, a change of a service or a database server
//! that a cause names is told by its name and words only to who may read that record, and to
//! everybody else in general words ("An alert upstream"). Every server-worded cause carries its English `title` plus its
//! `titleWords` (`code` + `values`) so the Dashboard can render it in the reader's language
//! (#8343), while a record's own words (an upstream alert's title, a deploy's change, a schema
//! feed line) carry no `titleWords`.

use crate::data_observability::js::{clamp_utf16, is_js_white_space, js_trim};
use crate::data_observability::lineage::columns::compare_js;
use crate::data_observability::lineage::readable::{keep_readable_writes, Readable, ScopeReadable};
use crate::data_observability::lineage::reader::EdgeRow;
use crate::data_observability::read_scope::{
    db, is_refusal, iso, query, readable_ids, table, DatabaseUse, ReadScope,
};
use crate::data_observability::table_reads::table_dashboards;
use crate::telemetry_reads::readable_services;
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, parse_datetime_value, ChParamType, ClickHouseClient,
    QuerySettings, Statement,
};
use ou_db_pg::{DbError, FindBy, InteractionProps, PgService};
use ou_telemetry::otlp_codec::TABLE_CHANGE_EVENT_V1;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

const CHANGES_BEFORE_IN_HOURS: i64 = 24;
const CHANGES_AFTER_IN_HOURS: i64 = 1;
const MAX_CAUSES_OF_A_KIND: usize = 3;
/// The exceptions read to tell that many of those the reader may open.
const MAX_EXCEPTIONS_READ: i64 = 20;
const LINEAGE_DEPTH: usize = 3;
const MAX_DOWNSTREAM_TABLES: usize = 100;
const MAX_LISTED: usize = 10;
const MAX_DETAIL_LENGTH: usize = 300;
/// A shorter table name is too common a word to look for in exception messages (`MIN_NAME_LENGTH`).
const MIN_TABLE_NAME_FOR_EXCEPTIONS: usize = 4;

const SCHEMA_EVENTS: [&str; 4] = [
    "ColumnRemoved",
    "ColumnRenamed",
    "ColumnTypeChanged",
    "ColumnNullabilityChanged",
];

/// What kind of fact a likely cause is (`DataAlertCauseKind`), ordered most telling first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CauseKind {
    /// An alert upstream that this alert is a consequence of.
    UpstreamAlert,
    /// A failed run of a pipeline that writes the table (or the alerted pipeline itself).
    FailedRun,
    /// A recent change/deploy on a service that writes the table.
    Deploy,
    /// Open exceptions or failing write spans from a service that writes the table.
    FailingWrites,
    /// A column removal, rename, type change, or nullability change on the table.
    SchemaChange,
    /// An unreadable database or degraded/unhealthy database server under the table.
    Database,
}

impl CauseKind {
    /// Wire string matching Node's `DataAlertCauseKind`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UpstreamAlert => "Upstream Alert",
            Self::FailedRun => "Failed Run",
            Self::Deploy => "Deploy",
            Self::FailingWrites => "Failing Writes",
            Self::SchemaChange => "Schema Change",
            Self::Database => "Database",
        }
    }

    const fn rank(self) -> u8 {
        match self {
            Self::UpstreamAlert => 0,
            Self::FailedRun => 1,
            Self::Deploy => 2,
            Self::FailingWrites => 3,
            Self::SchemaChange => 4,
            Self::Database => 5,
        }
    }
}

/// Sentence codes the Dashboard translates into the reader's language (`DataAlertCauseTitleCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CauseTitleCode {
    /// `A private alert upstream`
    PrivateUpstreamAlert,
    /// `An alert upstream`
    UnnamedUpstreamAlert,
    /// `{{pipeline}} failed`
    PipelineFailed,
    /// `A pipeline failed`
    UnnamedPipelineFailed,
    /// `{{service}} keeps raising {{error}} naming this table`
    ServiceRaisesError,
    /// `{{service}} keeps raising an error naming this table`
    ServiceRaisesAnError,
    /// `A service keeps raising {{error}} naming this table`
    UnnamedServiceRaisesError,
    /// `A service keeps raising an error naming this table`
    UnnamedServiceRaisesAnError,
    /// `{{service}}: {{failed}} of {{total}} writes failed`
    WritesFailed,
    /// `A service: {{failed}} of {{total}} writes failed`
    UnnamedServiceWritesFailed,
    /// `A change to a service that writes this table`
    UnnamedServiceChanged,
    /// `A column changed`
    ColumnChanged,
    /// `{{database}} could not be read`
    DatabaseUnreadable,
    /// `The database could not be read`
    UnnamedDatabaseUnreadable,
    /// `{{server}} is degraded`
    ServerDegraded,
    /// `The database server is degraded`
    UnnamedServerDegraded,
    /// `{{server}} is unhealthy`
    ServerUnhealthy,
    /// `The database server is unhealthy`
    UnnamedServerUnhealthy,
}

impl CauseTitleCode {
    /// Wire code string matching Node's `DataAlertCauseTitleCode`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PrivateUpstreamAlert => "PrivateUpstreamAlert",
            Self::UnnamedUpstreamAlert => "UnnamedUpstreamAlert",
            Self::PipelineFailed => "PipelineFailed",
            Self::UnnamedPipelineFailed => "UnnamedPipelineFailed",
            Self::ServiceRaisesError => "ServiceRaisesError",
            Self::ServiceRaisesAnError => "ServiceRaisesAnError",
            Self::UnnamedServiceRaisesError => "UnnamedServiceRaisesError",
            Self::UnnamedServiceRaisesAnError => "UnnamedServiceRaisesAnError",
            Self::WritesFailed => "WritesFailed",
            Self::UnnamedServiceWritesFailed => "UnnamedServiceWritesFailed",
            Self::UnnamedServiceChanged => "UnnamedServiceChanged",
            Self::ColumnChanged => "ColumnChanged",
            Self::DatabaseUnreadable => "DatabaseUnreadable",
            Self::UnnamedDatabaseUnreadable => "UnnamedDatabaseUnreadable",
            Self::ServerDegraded => "ServerDegraded",
            Self::UnnamedServerDegraded => "UnnamedServerDegraded",
            Self::ServerUnhealthy => "ServerUnhealthy",
            Self::UnnamedServerUnhealthy => "UnnamedServerUnhealthy",
        }
    }

    /// English template matching `DATA_ALERT_CAUSE_TITLES`.
    pub const fn template(self) -> &'static str {
        match self {
            Self::PrivateUpstreamAlert => "A private alert upstream",
            Self::UnnamedUpstreamAlert => "An alert upstream",
            Self::PipelineFailed => "{{pipeline}} failed",
            Self::UnnamedPipelineFailed => "A pipeline failed",
            Self::ServiceRaisesError => "{{service}} keeps raising {{error}} naming this table",
            Self::ServiceRaisesAnError => "{{service}} keeps raising an error naming this table",
            Self::UnnamedServiceRaisesError => {
                "A service keeps raising {{error}} naming this table"
            }
            Self::UnnamedServiceRaisesAnError => {
                "A service keeps raising an error naming this table"
            }
            Self::WritesFailed => "{{service}}: {{failed}} of {{total}} writes failed",
            Self::UnnamedServiceWritesFailed => "A service: {{failed}} of {{total}} writes failed",
            Self::UnnamedServiceChanged => "A change to a service that writes this table",
            Self::ColumnChanged => "A column changed",
            Self::DatabaseUnreadable => "{{database}} could not be read",
            Self::UnnamedDatabaseUnreadable => "The database could not be read",
            Self::ServerDegraded => "{{server}} is degraded",
            Self::UnnamedServerDegraded => "The database server is degraded",
            Self::ServerUnhealthy => "{{server}} is unhealthy",
            Self::UnnamedServerUnhealthy => "The database server is unhealthy",
        }
    }
}

/// Translatable sentence code and placeholder values (`DataAlertCauseTitleWords`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CauseTitleWords {
    /// Sentence code.
    pub code: CauseTitleCode,
    /// Names and counts placed into the template.
    pub values: BTreeMap<String, Value>,
}

impl CauseTitleWords {
    fn to_json(&self) -> Value {
        let mut values = Map::new();
        for (k, v) in &self.values {
            values.insert(k.clone(), v.clone());
        }
        json!({
            "code": self.code.as_str(),
            "values": values,
        })
    }
}

/// A cause's English title and optional translatable words (`DataAlertCauseTitle`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CauseTitle {
    /// English sentence or record's own words.
    pub title: String,
    /// Present only when the server worded the sentence itself.
    pub title_words: Option<CauseTitleWords>,
}

/// One likely cause of a data alert (`DataAlertLikelyCause`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LikelyCause {
    /// Kind of cause.
    pub kind: CauseKind,
    /// English title.
    pub title: String,
    /// Optional structured title for Dashboard localization.
    pub title_words: Option<CauseTitleWords>,
    /// Optional source detail (error message, exception message, collection error).
    pub detail: Option<String>,
    /// Optional ISO-8601 UTC timestamp.
    pub at: Option<String>,
}

impl LikelyCause {
    fn new(kind: CauseKind, title: CauseTitle, detail: Option<String>, at: Option<String>) -> Self {
        Self {
            kind,
            title: title.title,
            title_words: title.title_words,
            detail,
            at,
        }
    }

    /// A cause whose record its reader may not open: counted, without its name, its words or its
    /// time.
    fn in_general_words(kind: CauseKind, title: CauseTitle) -> Self {
        Self::new(kind, title, None, None)
    }

    /// Serializes to the JSON shape expected by the Dashboard (`DataAlertLikelyCause`).
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("kind".to_string(), json!(self.kind.as_str()));
        map.insert("title".to_string(), json!(self.title));
        if let Some(words) = &self.title_words {
            map.insert("titleWords".to_string(), words.to_json());
        }
        if let Some(detail) = &self.detail {
            map.insert("detail".to_string(), json!(detail));
        }
        if let Some(at) = &self.at {
            map.insert("at".to_string(), json!(at));
        }
        Value::Object(map)
    }
}

/// One downstream table reached by the alert (`DataAlertImpactItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactItem {
    /// `assetKey` or `name`.
    pub name: String,
    /// How many readable tables depend on this table in turn.
    pub dependents: usize,
}

/// What depends on the alerted table (`DataAlertExplanation["impact"]`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlertImpact {
    /// Downstream tables, most depended-on first.
    pub tables: Vec<ImpactItem>,
    /// Dashboards reading the table or its downstream tables.
    pub dashboards: Vec<String>,
    /// Services reading the table or its downstream tables.
    pub services: Vec<String>,
    /// Owning teams and users of the table and its downstream tables.
    pub people: Vec<String>,
}

/// Full deterministic explanation of a data alert (`DataAlertExplanation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertExplanation {
    /// Ranked likely causes.
    pub causes: Vec<LikelyCause>,
    /// Downstream impact.
    pub impact: AlertImpact,
    /// Recorded user feedback (`Useful`, `Expected`, `Not an Issue`), if any.
    pub feedback: Option<String>,
    /// Whether the user confirmed the likely cause, if answered.
    pub is_cause_confirmed: Option<bool>,
}

impl AlertExplanation {
    /// Serializes to the JSON shape returned under `{ "explanation": ... }`.
    pub fn to_json(&self) -> Value {
        json!({
            "causes": self.causes.iter().map(LikelyCause::to_json).collect::<Vec<_>>(),
            "impact": {
                "tables": self.impact.tables.iter().map(|item| json!({
                    "name": item.name,
                    "dependents": item.dependents,
                })).collect::<Vec<_>>(),
                "dashboards": self.impact.dashboards,
                "services": self.impact.services,
                "people": self.impact.people,
            },
            "feedback": self.feedback,
            "isCauseConfirmed": self.is_cause_confirmed,
        })
    }
}

/// Fills `{{key}}` placeholders matching `fillTemplate`.
fn fill_template(template: &str, values: &BTreeMap<String, Value>) -> String {
    let mut out = template.to_string();
    for (key, value) in values {
        let replacement = match value {
            Value::String(text) => text.clone(),
            Value::Number(num) => num.to_string(),
            other => other.to_string(),
        };
        out = out.replace(&format!("{{{{{key}}}}}"), &replacement);
    }
    out
}

/// Builds a server-worded cause title (`wordDataAlertCauseTitle`).
pub fn word_cause_title(code: CauseTitleCode, values: BTreeMap<String, Value>) -> CauseTitle {
    CauseTitle {
        title: fill_template(code.template(), &values),
        title_words: Some(CauseTitleWords { code, values }),
    }
}

/// Builds a verbatim record title (`titleAsWritten`), with no `titleWords`.
pub fn title_as_written(title: impl Into<String>) -> CauseTitle {
    CauseTitle {
        title: title.into(),
        title_words: None,
    }
}

fn has_name(name: Option<&str>) -> Option<&str> {
    name.filter(|text| !js_trim(text).is_empty())
}

/// `getUpstreamAlertCauseTitle`.
pub fn upstream_alert_cause_title(
    is_private: bool,
    alert_number_with_prefix: Option<&str>,
    title: Option<&str>,
) -> CauseTitle {
    if is_private {
        return word_cause_title(CauseTitleCode::PrivateUpstreamAlert, BTreeMap::new());
    }
    let parts: Vec<&str> = [alert_number_with_prefix, title]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    title_as_written(parts.join(" "))
}

/// `getFailedRunCauseTitle`.
pub fn failed_run_cause_title(pipeline_name: Option<&str>) -> CauseTitle {
    match has_name(pipeline_name) {
        Some(name) => word_cause_title(
            CauseTitleCode::PipelineFailed,
            BTreeMap::from([("pipeline".to_string(), json!(name))]),
        ),
        None => word_cause_title(CauseTitleCode::UnnamedPipelineFailed, BTreeMap::new()),
    }
}

/// `getRaisedErrorCauseTitle`.
pub fn raised_error_cause_title(
    service_name: Option<&str>,
    error_type: Option<&str>,
) -> CauseTitle {
    match (has_name(service_name), has_name(error_type)) {
        (Some(service), Some(error)) => word_cause_title(
            CauseTitleCode::ServiceRaisesError,
            BTreeMap::from([
                ("service".to_string(), json!(service)),
                ("error".to_string(), json!(error)),
            ]),
        ),
        (Some(service), None) => word_cause_title(
            CauseTitleCode::ServiceRaisesAnError,
            BTreeMap::from([("service".to_string(), json!(service))]),
        ),
        (None, Some(error)) => word_cause_title(
            CauseTitleCode::UnnamedServiceRaisesError,
            BTreeMap::from([("error".to_string(), json!(error))]),
        ),
        (None, None) => {
            word_cause_title(CauseTitleCode::UnnamedServiceRaisesAnError, BTreeMap::new())
        }
    }
}

/// `getFailedWritesCauseTitle`.
pub fn failed_writes_cause_title(
    service_name: Option<&str>,
    failed: i64,
    total: i64,
) -> CauseTitle {
    match has_name(service_name) {
        Some(service) => word_cause_title(
            CauseTitleCode::WritesFailed,
            BTreeMap::from([
                ("service".to_string(), json!(service)),
                ("failed".to_string(), json!(failed)),
                ("total".to_string(), json!(total)),
            ]),
        ),
        None => word_cause_title(
            CauseTitleCode::UnnamedServiceWritesFailed,
            BTreeMap::from([
                ("failed".to_string(), json!(failed)),
                ("total".to_string(), json!(total)),
            ]),
        ),
    }
}

/// `getSchemaChangeCauseTitle`.
pub fn schema_change_cause_title(feed_line: Option<&str>) -> CauseTitle {
    match has_name(feed_line) {
        Some(line) => title_as_written(line),
        None => word_cause_title(CauseTitleCode::ColumnChanged, BTreeMap::new()),
    }
}

/// `getUnreadableDatabaseCauseTitle`.
pub fn unreadable_database_cause_title(database_name: Option<&str>) -> CauseTitle {
    match has_name(database_name) {
        Some(name) => word_cause_title(
            CauseTitleCode::DatabaseUnreadable,
            BTreeMap::from([("database".to_string(), json!(name))]),
        ),
        None => word_cause_title(CauseTitleCode::UnnamedDatabaseUnreadable, BTreeMap::new()),
    }
}

/// `getUnwellServerCauseTitle`.
pub fn unwell_server_cause_title(server_name: Option<&str>, health: &str) -> CauseTitle {
    let name = has_name(server_name);
    if health == "degraded" {
        return match name {
            Some(name) => word_cause_title(
                CauseTitleCode::ServerDegraded,
                BTreeMap::from([("server".to_string(), json!(name))]),
            ),
            None => word_cause_title(CauseTitleCode::UnnamedServerDegraded, BTreeMap::new()),
        };
    }
    if health == "unhealthy" {
        return match name {
            Some(name) => word_cause_title(
                CauseTitleCode::ServerUnhealthy,
                BTreeMap::from([("server".to_string(), json!(name))]),
            ),
            None => word_cause_title(CauseTitleCode::UnnamedServerUnhealthy, BTreeMap::new()),
        };
    }
    title_as_written(format!(
        "{} is {health}",
        name.unwrap_or("The database server")
    ))
}

/// Ranks causes most telling kind first, then newest timestamp first (`rankLikelyCauses`).
pub fn rank_likely_causes(mut causes: Vec<LikelyCause>) -> Vec<LikelyCause> {
    causes.sort_by(|a, b| {
        a.kind.rank().cmp(&b.kind.rank()).then_with(|| {
            let b_at = b.at.as_deref().unwrap_or("");
            let a_at = a.at.as_deref().unwrap_or("");
            b_at.cmp(a_at)
        })
    });
    causes
}

/// Collapses runs of JS whitespace, trims, and caps to [`MAX_DETAIL_LENGTH`] UTF-16 units (`clip`).
fn clip(text: Option<&str>) -> Option<String> {
    let collapsed = text?
        .split(is_js_white_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.is_empty() {
        None
    } else {
        Some(clamp_utf16(&collapsed, MAX_DETAIL_LENGTH).into_owned())
    }
}

/// Replaces markdown links `[label](url)` with `label` (matching `/\[([^\]]*)\]\([^)]*\)/g`).
fn strip_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open_bracket) = rest.find('[') {
        out.push_str(&rest[..open_bracket]);
        let after_open = &rest[open_bracket + 1..];
        let Some(close_bracket) = after_open.find(']') else {
            out.push_str(&rest[open_bracket..]);
            return out;
        };
        let label = &after_open[..close_bracket];
        let after_bracket = &after_open[close_bracket + 1..];
        if let Some(after_paren) = after_bracket.strip_prefix('(') {
            if let Some(close_paren) = after_paren.find(')') {
                out.push_str(label);
                rest = &after_paren[close_paren + 1..];
                continue;
            }
        }
        // Not a valid `[label](url)` link: keep the `[` and keep scanning right after it.
        out.push('[');
        rest = after_open;
    }
    out.push_str(rest);
    out
}

/// Strips bold, inline code, and link syntax from a feed markdown line while preserving escaped
/// punctuation and underscores inside identifiers (`getFeedLineAsPlainText`).
pub fn get_feed_line_as_plain_text(markdown: &str) -> String {
    let mut escaped: Vec<char> = Vec::new();
    let mut held = String::with_capacity(markdown.len());
    let mut chars = markdown.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(&next) = chars.peek() {
                if next.is_ascii_punctuation() {
                    chars.next();
                    let index = escaped.len();
                    escaped.push(next);
                    held.push('\u{E000}');
                    held.push_str(&index.to_string());
                    held.push('\u{E000}');
                    continue;
                }
            }
        }
        held.push(ch);
    }

    let stripped = strip_markdown_links(&held)
        .replace("**", "")
        .replace('`', "");

    // Restore `\u{E000}<index>\u{E000}` tokens.
    let mut out = String::with_capacity(stripped.len());
    let mut rest = stripped.as_str();
    while let Some(start) = rest.find('\u{E000}') {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + '\u{E000}'.len_utf8()..];
        if let Some(end) = after_start.find('\u{E000}') {
            let digits = &after_start[..end];
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(index) = digits.parse::<usize>() {
                    if let Some(&mark) = escaped.get(index) {
                        out.push(mark);
                    }
                }
                rest = &after_start[end + '\u{E000}'.len_utf8()..];
                continue;
            }
        }
        out.push('\u{E000}');
        rest = after_start;
    }
    out.push_str(rest);
    out
}

/// `LIKE` pattern matching `text` literally.
fn holding_like(text: &str) -> String {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

/// Verifies the caller may read `Alert` `alert_id` in `project_id`, matching Node's
/// `AlertService.findOneBy({ query: { _id: alertId, projectId }, select: { _id: true }, props })`.
pub async fn assert_can_read_alert(
    service: &PgService,
    project_id: Uuid,
    alert_id: Uuid,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let mut find = FindBy::new(
        query([
            ("_id", json!(alert_id.to_string())),
            ("projectId", json!(project_id.to_string())),
        ]),
        props.clone(),
    );
    find.select = Some(query([("_id", json!(true))]));
    find.limit = 1;
    let found = service.find_with(table("Alert")?, find).await?;
    if found.rows.is_empty() {
        return Err(DbError::BadData("Alert not found.".to_string()));
    }
    Ok(())
}

/// `DataAlert` row fields read for explanation.
#[derive(Debug, Clone)]
struct DataAlertSubject {
    data_asset_id: Option<Uuid>,
    data_pipeline_id: Option<Uuid>,
    data_store_id: Option<Uuid>,
    cause_alert_id: Option<Uuid>,
    feedback: Option<String>,
    is_cause_confirmed: Option<bool>,
}

/// Reads the deterministic explanation of `alert_id` in `project_id` within `scope`
/// (`DataAlertExplanationReader.read`). Returns `Ok(None)` when `alert_id` has no `DataAlert` row.
pub async fn read_alert_explanation(
    service: &PgService,
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    scope: &ReadScope<'_>,
    alert_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<AlertExplanation>, DbError> {
    let project_id = scope.project_id;
    let found = sqlx::query(
        r#"SELECT "dataAssetId", "dataPipelineId", "dataStoreId", "causeAlertId",
                  "feedback", "isCauseConfirmed"
           FROM "DataAlert"
           WHERE "projectId" = $1 AND "alertId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?;

    let Some(found) = found else {
        return Ok(None);
    };
    let found = DataAlertSubject {
        data_asset_id: found.try_get("dataAssetId").map_err(db)?,
        data_pipeline_id: found.try_get("dataPipelineId").map_err(db)?,
        data_store_id: found.try_get("dataStoreId").map_err(db)?,
        cause_alert_id: found.try_get("causeAlertId").map_err(db)?,
        feedback: found
            .try_get::<Option<String>, _>("feedback")
            .map_err(db)?
            .filter(|text| !text.is_empty()),
        is_cause_confirmed: found.try_get("isCauseConfirmed").map_err(db)?,
    };

    let scope_readable = (!scope.is_whole_project()).then_some(ScopeReadable { service, scope });
    let readable: Option<&dyn Readable> = scope_readable
        .as_ref()
        .map(|reader| reader as &dyn Readable);
    let row = keep_readable_subject(found, readable).await?;

    let alerted_at: DateTime<Utc> = sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
        r#"SELECT "createdAt" FROM "Alert"
           WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(alert_id)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .flatten()
    .unwrap_or(now);

    let window_start = alerted_at - Duration::hours(CHANGES_BEFORE_IN_HOURS);
    let window_end = alerted_at + Duration::hours(CHANGES_AFTER_IN_HOURS);

    let (upstream, failed_runs, writers, schema_changes, database) = tokio::join!(
        read_upstream(service, pool, scope, &row),
        read_failed_runs(pool, project_id, &row, window_start, readable),
        read_writers(
            service,
            pool,
            clickhouse,
            scope,
            &row,
            (window_start, window_end)
        ),
        read_schema_changes(pool, project_id, &row, window_start, window_end),
        read_database(service, pool, scope, &row),
    );

    let mut causes = Vec::new();
    causes.extend(upstream);
    causes.extend(failed_runs);
    causes.extend(writers);
    causes.extend(schema_changes);
    causes.extend(database);

    let impact = read_impact(service, pool, scope, &row, readable).await;

    Ok(Some(AlertExplanation {
        causes: rank_likely_causes(causes),
        impact,
        feedback: row.feedback,
        is_cause_confirmed: row.is_cause_confirmed,
    }))
}

async fn keep_readable_subject(
    row: DataAlertSubject,
    readable: Option<&dyn Readable>,
) -> Result<DataAlertSubject, DbError> {
    let Some(readable) = readable else {
        return Ok(row);
    };
    let mut kept = DataAlertSubject {
        data_asset_id: None,
        data_pipeline_id: None,
        data_store_id: None,
        cause_alert_id: row.cause_alert_id,
        feedback: row.feedback,
        is_cause_confirmed: row.is_cause_confirmed,
    };
    if let Some(asset_id) = row.data_asset_id {
        let tables = readable.readable_table_ids(&[asset_id]).await?;
        if !tables.contains(&asset_id) {
            return Ok(kept);
        }
        kept.data_asset_id = Some(asset_id);
    }
    if let Some(pipeline_id) = row.data_pipeline_id {
        let pipelines = readable.readable_pipeline_ids(&[pipeline_id]).await?;
        if !pipelines.contains(&pipeline_id) {
            return Ok(kept);
        }
        kept.data_pipeline_id = Some(pipeline_id);
    }
    kept.data_store_id = row.data_store_id;
    Ok(kept)
}

/// Of these records of `table_name`, the ones the reader may open.
async fn openable(
    service: &PgService,
    scope: &ReadScope<'_>,
    table_name: &str,
    ids: &[Uuid],
) -> HashSet<Uuid> {
    match readable_ids(service, table_name, scope.project_id, ids, scope.reader()).await {
        Ok(ids) => ids,
        Err(error) => {
            if !is_refusal(&error) {
                tracing::debug!(
                    "Data Observability alert explanation {table_name} permission read failed: {error}"
                );
            }
            HashSet::new()
        }
    }
}

async fn read_upstream(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    row: &DataAlertSubject,
) -> Vec<LikelyCause> {
    let project_id = scope.project_id;
    let Some(cause_alert_id) = row.cause_alert_id else {
        return Vec::new();
    };
    let result = sqlx::query(
        r#"SELECT "title", "alertNumberWithPrefix", "createdAt", "isPrivate"
           FROM "Alert"
           WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(cause_alert_id)
    .fetch_optional(pool)
    .await;
    let cause = match result {
        Ok(Some(cause)) => cause,
        Ok(None) => return Vec::new(),
        Err(error) => {
            tracing::debug!("Data Observability alert explanation upstream read failed: {error}");
            return Vec::new();
        }
    };
    let title: Option<String> = cause.try_get("title").ok().flatten();
    let number: Option<String> = cause.try_get("alertNumberWithPrefix").ok().flatten();
    let created_at: Option<DateTime<Utc>> = cause.try_get("createdAt").ok().flatten();
    let is_private: bool = cause
        .try_get::<Option<bool>, _>("isPrivate")
        .ok()
        .flatten()
        .unwrap_or(false);
    let is_openable = is_private
        || openable(service, scope, "Alert", &[cause_alert_id])
            .await
            .contains(&cause_alert_id);
    if !is_openable {
        return vec![LikelyCause::in_general_words(
            CauseKind::UpstreamAlert,
            word_cause_title(CauseTitleCode::UnnamedUpstreamAlert, BTreeMap::new()),
        )];
    }
    vec![LikelyCause::new(
        CauseKind::UpstreamAlert,
        upstream_alert_cause_title(is_private, number.as_deref(), title.as_deref()),
        None,
        created_at.map(iso),
    )]
}

async fn read_failed_runs(
    pool: &PgPool,
    project_id: Uuid,
    row: &DataAlertSubject,
    window_start: DateTime<Utc>,
    readable: Option<&dyn Readable>,
) -> Vec<LikelyCause> {
    let edges: Vec<EdgeRow> = match row.data_asset_id {
        Some(asset_id) => {
            type RawEdgeRow = (Option<Uuid>, Uuid, Option<Uuid>);
            let fetched: Result<Vec<RawEdgeRow>, sqlx::Error> = sqlx::query_as(
                r#"SELECT "upstreamDataAssetId", "downstreamDataAssetId", "dataPipelineId"
                       FROM "DataAssetLineage"
                       WHERE "projectId" = $1 AND "downstreamDataAssetId" = $2
                         AND "dataPipelineId" IS NOT NULL AND "deletedAt" IS NULL
                       LIMIT 20"#,
            )
            .bind(project_id)
            .bind(asset_id)
            .fetch_all(pool)
            .await;
            match fetched {
                Ok(rows) => {
                    let raw: Vec<EdgeRow> = rows
                        .into_iter()
                        .map(|(upstream, downstream, pipeline)| EdgeRow {
                            upstream_data_asset_id: upstream,
                            downstream_data_asset_id: downstream,
                            data_pipeline_id: pipeline,
                            source: None,
                            last_seen_at: None,
                        })
                        .collect();
                    match keep_readable_writes(raw, readable).await {
                        Ok(kept) => kept,
                        Err(error) => {
                            tracing::debug!(
                                "Data Observability alert explanation keep_readable_writes failed: {error}"
                            );
                            Vec::new()
                        }
                    }
                }
                Err(error) => {
                    tracing::debug!(
                        "Data Observability alert explanation lineage writes read failed: {error}"
                    );
                    Vec::new()
                }
            }
        }
        None => Vec::new(),
    };

    let mut pipeline_ids: Vec<Uuid> = Vec::new();
    for edge in edges {
        if let Some(pid) = edge.data_pipeline_id {
            if !pipeline_ids.contains(&pid) {
                pipeline_ids.push(pid);
            }
        }
    }
    if let Some(pid) = row.data_pipeline_id {
        if !pipeline_ids.contains(&pid) {
            pipeline_ids.push(pid);
        }
    }

    type RunRow = (String, Option<DateTime<Utc>>, Option<String>);
    let mut causes = Vec::new();
    for pipeline_id in pipeline_ids.into_iter().take(10) {
        let runs: Vec<RunRow> = match sqlx::query_as(
            r#"SELECT "state", "startedAt", "errorMessage"
               FROM "DataPipelineRun"
               WHERE "projectId" = $1 AND "dataPipelineId" = $2 AND "startedAt" >= $3
                 AND "deletedAt" IS NULL
               ORDER BY "startedAt" DESC
               LIMIT 5"#,
        )
        .bind(project_id)
        .bind(pipeline_id)
        .bind(window_start)
        .fetch_all(pool)
        .await
        {
            Ok(runs) => runs,
            Err(error) => {
                tracing::debug!(
                    "Data Observability alert explanation pipeline runs read failed: {error}"
                );
                continue;
            }
        };

        let failed = runs
            .into_iter()
            .find(|(state, ..)| matches!(state.as_str(), "FAIL" | "ABORT"));
        let Some((_, started_at, error_message)) = failed else {
            continue;
        };

        let job_name: Option<String> = sqlx::query_scalar(
            r#"SELECT "jobName" FROM "DataPipeline"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(pipeline_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();

        causes.push(LikelyCause::new(
            CauseKind::FailedRun,
            failed_run_cause_title(job_name.as_deref()),
            clip(error_message.as_deref()),
            started_at.map(iso),
        ));
        if causes.len() >= MAX_CAUSES_OF_A_KIND {
            break;
        }
    }

    causes
}

/// One writer row read from `DataAssetUsage`.
struct WriterUsage {
    service_id: Option<Uuid>,
    service_name: Option<String>,
    call_count: i64,
    error_count: i64,
    last_seen_at: Option<DateTime<Utc>>,
}

/// The newest deploys and other changes of some services in a time.
pub(super) fn change_events_statement(
    project_id: Uuid,
    service_ids: &[Uuid],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    limit: usize,
) -> Statement {
    let mut statement = Statement::from_sql(
        "SELECT eventType, title, primaryEntityId, time FROM ChangeEventV1 WHERE projectId = ",
    );
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND time >= ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window_start),
    );
    statement.push_sql(" AND time <= ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window_end),
    );
    statement.push_sql(" AND primaryEntityId IN (");
    for (index, service_id) in service_ids.iter().enumerate() {
        if index > 0 {
            statement.push_sql(", ");
        }
        statement.push_param(ChParamType::String, service_id.to_string());
    }
    statement.push_sql(&format!(") ORDER BY time DESC LIMIT {limit}"));
    statement
}

async fn read_writers(
    service: &PgService,
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    scope: &ReadScope<'_>,
    row: &DataAlertSubject,
    window: (DateTime<Utc>, DateTime<Utc>),
) -> Vec<LikelyCause> {
    let project_id = scope.project_id;
    let Some(asset_id) = row.data_asset_id else {
        return Vec::new();
    };

    let writers: Vec<WriterUsage> = match sqlx::query(
        r#"SELECT "serviceId", "serviceName", "callCount", "errorCount", "lastSeenAt"
           FROM "DataAssetUsage"
           WHERE "projectId" = $1 AND "dataAssetId" = $2 AND "accessKind" = 'Write'
             AND "deletedAt" IS NULL
           ORDER BY "lastSeenAt" DESC, "_id" ASC
           LIMIT 10"#,
    )
    .bind(project_id)
    .bind(asset_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows
            .into_iter()
            .map(|r| WriterUsage {
                service_id: r.try_get("serviceId").ok().flatten(),
                service_name: r.try_get("serviceName").ok().flatten(),
                call_count: i64::from(
                    r.try_get::<Option<i32>, _>("callCount")
                        .ok()
                        .flatten()
                        .unwrap_or(0),
                ),
                error_count: i64::from(
                    r.try_get::<Option<i32>, _>("errorCount")
                        .ok()
                        .flatten()
                        .unwrap_or(0),
                ),
                last_seen_at: r.try_get("lastSeenAt").ok().flatten(),
            })
            .collect(),
        Err(error) => {
            tracing::debug!("Data Observability alert explanation writers read failed: {error}");
            Vec::new()
        }
    };

    let mut causes = Vec::new();

    let mut service_ids: Vec<Uuid> = Vec::new();
    let mut service_names: HashMap<Uuid, String> = HashMap::new();
    for writer in &writers {
        if let Some(service_id) = writer.service_id {
            if !service_ids.contains(&service_id) {
                service_ids.push(service_id);
            }
            service_names.insert(service_id, writer.service_name.clone().unwrap_or_default());
        }
    }

    causes.extend(read_exceptions(service, pool, scope, asset_id, &service_names).await);

    for writer in &writers {
        if writer.error_count > 0 {
            causes.push(LikelyCause::new(
                CauseKind::FailingWrites,
                failed_writes_cause_title(
                    writer.service_name.as_deref(),
                    writer.error_count,
                    writer.call_count,
                ),
                None,
                writer.last_seen_at.map(iso),
            ));
        }
    }

    if let Some(clickhouse) = clickhouse.filter(|_| !service_ids.is_empty()) {
        causes.extend(
            read_changes(
                pool,
                clickhouse,
                scope,
                &service_names,
                &service_ids,
                window,
            )
            .await,
        );
    }

    causes
}

/// The open exceptions in the services that write the table, that name it: the latest the reader
/// may open, and one cause in general words for the ones they may not.
async fn read_exceptions(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    asset_id: Uuid,
    service_names: &HashMap<Uuid, String>,
) -> Vec<LikelyCause> {
    if service_names.is_empty() {
        return Vec::new();
    }
    let table_name: String = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "name" FROM "DataAsset"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(asset_id)
    .bind(scope.project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten()
    .unwrap_or_default();
    if table_name.encode_utf16().count() < MIN_TABLE_NAME_FOR_EXCEPTIONS {
        return Vec::new();
    }
    type ExceptionRow = (
        Uuid,
        Option<String>,
        Option<String>,
        Option<DateTime<Utc>>,
        Option<Uuid>,
    );
    let services: Vec<Uuid> = service_names.keys().copied().collect();
    let exceptions: Vec<ExceptionRow> = match sqlx::query_as(
        r#"SELECT "_id", "exceptionType", "message", "lastSeenAt", "primaryEntityId"
           FROM "TelemetryException"
           WHERE "projectId" = $1 AND "primaryEntityId" = ANY($2) AND "message" ILIKE $3
             AND "isResolved" = false AND "isArchived" = false AND "deletedAt" IS NULL
             AND "mergedIntoTelemetryExceptionId" IS NULL
           ORDER BY "lastSeenAt" DESC NULLS LAST, "_id" ASC
           LIMIT $4"#,
    )
    .bind(scope.project_id)
    .bind(&services)
    .bind(holding_like(&table_name))
    .bind(MAX_EXCEPTIONS_READ)
    .fetch_all(pool)
    .await
    {
        Ok(exceptions) => exceptions,
        Err(error) => {
            tracing::debug!("Data Observability alert explanation exceptions read failed: {error}");
            return Vec::new();
        }
    };
    let ids: Vec<Uuid> = exceptions.iter().map(|(id, ..)| *id).collect();
    let open = openable(service, scope, "TelemetryException", &ids).await;
    let mut causes: Vec<LikelyCause> = exceptions
        .iter()
        .filter(|(id, ..)| open.contains(id))
        .take(MAX_CAUSES_OF_A_KIND)
        .map(|(_, error_type, message, last_seen_at, raised_by)| {
            let service_name = raised_by
                .and_then(|id| service_names.get(&id))
                .map(String::as_str);
            LikelyCause::new(
                CauseKind::FailingWrites,
                raised_error_cause_title(service_name, error_type.as_deref()),
                clip(message.as_deref()),
                last_seen_at.map(iso),
            )
        })
        .collect();
    if open.len() < ids.len() {
        causes.push(LikelyCause::in_general_words(
            CauseKind::FailingWrites,
            raised_error_cause_title(None, None),
        ));
    }
    causes
}

/// The changes, around the alert, of the services that write the table: the latest of the services
/// whose changes the reader may read, and one cause in general words when another changed too.
async fn read_changes(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    scope: &ReadScope<'_>,
    service_names: &HashMap<Uuid, String>,
    services: &[Uuid],
    window: (DateTime<Utc>, DateTime<Utc>),
) -> Vec<LikelyCause> {
    let readable =
        match readable_services(pool, scope.reader(), TABLE_CHANGE_EVENT_V1, services).await {
            Ok(readable) => readable,
            Err(error) => {
                tracing::debug!(
                    "Data Observability alert explanation change permission read failed: {error}"
                );
                HashSet::new()
            }
        };
    let (told, others): (Vec<Uuid>, Vec<Uuid>) = services
        .iter()
        .partition(|service| readable.contains(*service));
    let changes = |services: Vec<Uuid>, limit: usize| async move {
        if services.is_empty() {
            return Vec::new();
        }
        let statement =
            change_events_statement(scope.project_id, &services, window.0, window.1, limit);
        clickhouse
            .query_statement_json_values(&statement, &QuerySettings::interactive())
            .await
            .unwrap_or_else(|error| {
                tracing::debug!(
                    "Data Observability alert explanation change events read failed: {error}"
                );
                Vec::new()
            })
    };
    let (changes, of_others) =
        tokio::join!(changes(told, MAX_CAUSES_OF_A_KIND), changes(others, 1));
    let mut causes: Vec<LikelyCause> = changes
        .iter()
        .map(|change| {
            let service_name = change
                .get("primaryEntityId")
                .and_then(Value::as_str)
                .and_then(|id| Uuid::parse_str(id).ok())
                .and_then(|id| service_names.get(&id))
                .map(String::as_str)
                .filter(|name| !name.is_empty());
            let title = change
                .get("title")
                .and_then(Value::as_str)
                .filter(|title| !title.is_empty());
            let combined: Vec<&str> = [service_name, title].into_iter().flatten().collect();
            let at = change
                .get("time")
                .and_then(|time| parse_datetime_value(time).ok())
                .map(iso);
            LikelyCause::new(
                CauseKind::Deploy,
                title_as_written(combined.join(": ")),
                None,
                at,
            )
        })
        .collect();
    if !of_others.is_empty() {
        causes.push(LikelyCause::in_general_words(
            CauseKind::Deploy,
            word_cause_title(CauseTitleCode::UnnamedServiceChanged, BTreeMap::new()),
        ));
    }
    causes
}

async fn read_schema_changes(
    pool: &PgPool,
    project_id: Uuid,
    row: &DataAlertSubject,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> Vec<LikelyCause> {
    let Some(asset_id) = row.data_asset_id else {
        return Vec::new();
    };
    type FeedRow = (Option<String>, Option<DateTime<Utc>>);
    let items: Vec<FeedRow> = match sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "postedAt"
           FROM "DataAssetFeed"
           WHERE "projectId" = $1 AND "dataAssetId" = $2
             AND "dataAssetFeedEventType" = ANY($3)
             AND "postedAt" >= $4 AND "postedAt" <= $5
             AND "deletedAt" IS NULL
           ORDER BY "postedAt" DESC
           LIMIT $6"#,
    )
    .bind(project_id)
    .bind(asset_id)
    .bind(&SCHEMA_EVENTS[..])
    .bind(window_start)
    .bind(window_end)
    .bind(i64::try_from(MAX_CAUSES_OF_A_KIND).unwrap_or(3))
    .fetch_all(pool)
    .await
    {
        Ok(items) => items,
        Err(error) => {
            tracing::debug!(
                "Data Observability alert explanation schema changes read failed: {error}"
            );
            return Vec::new();
        }
    };

    items
        .into_iter()
        .map(|(markdown, posted_at)| {
            let plain = get_feed_line_as_plain_text(markdown.as_deref().unwrap_or_default());
            let clipped = clip(Some(&plain));
            LikelyCause::new(
                CauseKind::SchemaChange,
                schema_change_cause_title(clipped.as_deref()),
                None,
                posted_at.map(iso),
            )
        })
        .collect()
}

async fn read_database(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    row: &DataAlertSubject,
) -> Vec<LikelyCause> {
    let project_id = scope.project_id;
    let mut store_id = row.data_store_id;
    if store_id.is_none() {
        if let Some(asset_id) = row.data_asset_id {
            store_id = sqlx::query_scalar::<_, Option<Uuid>>(
                r#"SELECT "dataStoreId" FROM "DataAsset"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(asset_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .flatten();
        }
    }
    let Some(store_id) = store_id else {
        return Vec::new();
    };

    let store = match sqlx::query(
        r#"SELECT "name", "tableHealthStatus", "tableHealthMessage",
                  "tableHealthCollectedAt", "databaseServerId"
           FROM "DataStore"
           WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(store_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(store)) => store,
        Ok(None) => return Vec::new(),
        Err(error) => {
            tracing::debug!("Data Observability alert explanation store read failed: {error}");
            return Vec::new();
        }
    };

    let store_name: Option<String> = store.try_get("name").ok().flatten();
    let status: Option<String> = store.try_get("tableHealthStatus").ok().flatten();
    let message: Option<String> = store.try_get("tableHealthMessage").ok().flatten();
    let collected_at: Option<DateTime<Utc>> =
        store.try_get("tableHealthCollectedAt").ok().flatten();
    let server_id: Option<Uuid> = store.try_get("databaseServerId").ok().flatten();

    let mut causes = Vec::new();
    if status.as_deref() == Some("Failed") {
        let reads_it = scope
            .databases(service)
            .reaches(store_id, DatabaseUse::Read)
            .await
            .unwrap_or_else(|error| {
                tracing::debug!(
                    "Data Observability alert explanation database permission read failed: {error}"
                );
                false
            });
        causes.push(if reads_it {
            LikelyCause::new(
                CauseKind::Database,
                unreadable_database_cause_title(store_name.as_deref()),
                clip(message.as_deref()),
                collected_at.map(iso),
            )
        } else {
            LikelyCause::in_general_words(
                CauseKind::Database,
                unreadable_database_cause_title(None),
            )
        });
    }

    if let Some(server_id) = server_id {
        match sqlx::query(
            r#"SELECT "name", "engineHealth", "engineReadingsAt"
               FROM "DatabaseServer"
               WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(server_id)
        .fetch_optional(pool)
        .await
        {
            Ok(Some(server)) => {
                let server_name: Option<String> = server.try_get("name").ok().flatten();
                let engine_health: Option<String> = server.try_get("engineHealth").ok().flatten();
                let readings_at: Option<DateTime<Utc>> =
                    server.try_get("engineReadingsAt").ok().flatten();
                if let Some(health) = engine_health
                    .as_deref()
                    .filter(|h| !h.is_empty() && *h != "healthy")
                {
                    let open = openable(service, scope, "DatabaseServer", &[server_id]).await;
                    causes.push(if open.contains(&server_id) {
                        LikelyCause::new(
                            CauseKind::Database,
                            unwell_server_cause_title(server_name.as_deref(), health),
                            None,
                            readings_at.map(iso),
                        )
                    } else {
                        LikelyCause::in_general_words(
                            CauseKind::Database,
                            unwell_server_cause_title(None, health),
                        )
                    });
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::debug!(
                    "Data Observability alert explanation database server read failed: {error}"
                );
            }
        }
    }

    causes
}

async fn read_impact(
    service: &PgService,
    pool: &PgPool,
    scope: &ReadScope<'_>,
    row: &DataAlertSubject,
    readable: Option<&dyn Readable>,
) -> AlertImpact {
    let mut impact = AlertImpact::default();
    let Some(asset_id) = row.data_asset_id else {
        return impact;
    };
    let project_id = scope.project_id;

    // Walk up to LINEAGE_DEPTH levels downstream through readable tables only.
    let mut dependents: HashMap<Uuid, usize> = HashMap::new();
    let mut frontier: Vec<Uuid> = vec![asset_id];
    let mut seen_order: Vec<Uuid> = vec![asset_id];
    let mut seen: HashSet<Uuid> = HashSet::from([asset_id]);
    let mut unreadable: HashSet<Uuid> = HashSet::new();

    for _ in 0..LINEAGE_DEPTH {
        if frontier.is_empty() || seen.len() > MAX_DOWNSTREAM_TABLES {
            break;
        }
        let edges: Vec<(Uuid, Uuid)> = match sqlx::query_as(
            r#"SELECT "upstreamDataAssetId", "downstreamDataAssetId"
               FROM "DataAssetLineage"
               WHERE "projectId" = $1 AND "upstreamDataAssetId" = ANY($2)
                 AND "downstreamDataAssetId" IS NOT NULL AND "deletedAt" IS NULL
               LIMIT 500"#,
        )
        .bind(project_id)
        .bind(&frontier)
        .fetch_all(pool)
        .await
        {
            Ok(edges) => edges,
            Err(error) => {
                tracing::debug!(
                    "Data Observability alert explanation downstream lineage read failed: {error}"
                );
                Vec::new()
            }
        };

        if let Some(readable) = readable {
            let mut reached: Vec<Uuid> = Vec::new();
            for &(_, downstream) in &edges {
                if !seen.contains(&downstream)
                    && !unreadable.contains(&downstream)
                    && !reached.contains(&downstream)
                {
                    reached.push(downstream);
                }
            }
            if !reached.is_empty() {
                match readable.readable_table_ids(&reached).await {
                    Ok(allowed) => {
                        for id in reached {
                            if !allowed.contains(&id) {
                                unreadable.insert(id);
                            }
                        }
                    }
                    Err(error) => {
                        tracing::debug!(
                            "Data Observability alert explanation readable tables check failed: {error}"
                        );
                        unreadable.extend(reached);
                    }
                }
            }
        }

        let mut next: Vec<Uuid> = Vec::new();
        for (upstream, downstream) in edges {
            if unreadable.contains(&downstream) {
                continue;
            }
            *dependents.entry(upstream).or_insert(0) += 1;
            if seen.insert(downstream) {
                seen_order.push(downstream);
                next.push(downstream);
            }
        }
        frontier = next;
    }

    let downstream_ids: Vec<Uuid> = seen_order
        .into_iter()
        .filter(|id| *id != asset_id)
        .take(MAX_DOWNSTREAM_TABLES)
        .collect();

    if !downstream_ids.is_empty() {
        if let Ok(assets) = sqlx::query_as::<_, (Uuid, Option<String>, Option<String>)>(
            r#"SELECT "_id", "assetKey", "name"
               FROM "DataAsset"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&downstream_ids)
        .fetch_all(pool)
        .await
        {
            let mut items: Vec<ImpactItem> = assets
                .into_iter()
                .map(|(id, asset_key, name)| {
                    let display = asset_key
                        .filter(|s| !s.is_empty())
                        .or_else(|| name.filter(|s| !s.is_empty()))
                        .unwrap_or_default();
                    ImpactItem {
                        name: display,
                        dependents: dependents.get(&id).copied().unwrap_or(0),
                    }
                })
                .collect();
            items.sort_by(|a, b| {
                b.dependents
                    .cmp(&a.dependents)
                    .then_with(|| compare_js(&a.name, &b.name))
            });
            items.truncate(MAX_LISTED);
            impact.tables = items;
        }
    }

    if let Ok(dashboards) = table_dashboards(service, pool, scope, asset_id).await {
        impact.dashboards = dashboards
            .into_iter()
            .take(MAX_LISTED)
            .filter_map(|d| d.get("name").and_then(Value::as_str).map(str::to_string))
            .collect();
    }

    let mut all_ids: Vec<Uuid> = Vec::with_capacity(downstream_ids.len() + 1);
    all_ids.push(asset_id);
    all_ids.extend_from_slice(&downstream_ids);

    if let Ok(readers) = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "serviceName" FROM "DataAssetUsage"
           WHERE "projectId" = $1 AND "dataAssetId" = ANY($2)
             AND "accessKind" = 'Read' AND "deletedAt" IS NULL
           LIMIT 100"#,
    )
    .bind(project_id)
    .bind(&all_ids)
    .fetch_all(pool)
    .await
    {
        let mut seen_services: HashSet<String> = HashSet::new();
        for name in readers.into_iter().flatten() {
            if !name.is_empty() && seen_services.insert(name.clone()) {
                impact.services.push(name);
                if impact.services.len() >= MAX_LISTED {
                    break;
                }
            }
        }
    }

    let team_names: Vec<String> = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT t."name"
           FROM "DataAssetOwnerTeam" o
           JOIN "Team" t ON t."_id" = o."teamId" AND t."deletedAt" IS NULL
           WHERE o."projectId" = $1 AND o."dataAssetId" = ANY($2) AND o."deletedAt" IS NULL
           LIMIT 50"#,
    )
    .bind(project_id)
    .bind(&all_ids)
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .flatten()
    .collect();

    let user_names: Vec<String> = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT u."name"
           FROM "DataAssetOwnerUser" o
           JOIN "User" u ON u."_id" = o."userId" AND u."deletedAt" IS NULL
           WHERE o."projectId" = $1 AND o."dataAssetId" = ANY($2) AND o."deletedAt" IS NULL
           LIMIT 50"#,
    )
    .bind(project_id)
    .bind(&all_ids)
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .flatten()
    .collect();

    let mut seen_people: HashSet<String> = HashSet::new();
    for person in team_names.into_iter().chain(user_names) {
        if !person.is_empty() && seen_people.insert(person.clone()) {
            impact.people.push(person);
            if impact.people.len() >= MAX_LISTED {
                break;
            }
        }
    }

    impact
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_line_as_plain_text_preserves_underscores_and_escaped_marks_and_strips_formatting() {
        assert_eq!(
            get_feed_line_as_plain_text(r"Column **customer\_id** (`int\_4`) was removed."),
            "Column customer_id (int_4) was removed."
        );
        assert_eq!(
            get_feed_line_as_plain_text(r"Column **a\*b** was renamed to **order\_\_total**."),
            "Column a*b was renamed to order__total."
        );
        assert_eq!(
            get_feed_line_as_plain_text("Column **status** changed type from `text` to `varchar`."),
            "Column status changed type from text to varchar."
        );
        assert_eq!(
            get_feed_line_as_plain_text("See [the orders table](/tables/1) for more."),
            "See the orders table for more."
        );
        assert_eq!(
            get_feed_line_as_plain_text(r"Column **a\[b\]\(c\)** was added."),
            "Column a[b](c) was added."
        );
        assert_eq!(
            get_feed_line_as_plain_text(r"Path **C:\\data** moved."),
            r"Path C:\data moved."
        );
        assert_eq!(
            get_feed_line_as_plain_text("A column changed"),
            "A column changed"
        );
        assert_eq!(get_feed_line_as_plain_text(""), "");
    }

    #[test]
    fn every_cause_title_helper_matches_nodes_english_and_codes() {
        // Upstream alert (public vs private)
        let public = upstream_alert_cause_title(false, Some("#42"), Some("raw.orders is late"));
        assert_eq!(public.title, "#42 raw.orders is late");
        assert!(public.title_words.is_none());

        let private = upstream_alert_cause_title(true, Some("#43"), Some("Payroll export is late"));
        assert_eq!(private.title, "A private alert upstream");
        assert_eq!(
            private.title_words.as_ref().map(|w| w.code),
            Some(CauseTitleCode::PrivateUpstreamAlert)
        );
        assert!(!private.title.contains("Payroll"));

        // Failed runs
        let named_pipe = failed_run_cause_title(Some("nightly_orders"));
        assert_eq!(named_pipe.title, "nightly_orders failed");
        assert_eq!(
            named_pipe.title_words.as_ref().map(|w| w.code),
            Some(CauseTitleCode::PipelineFailed)
        );
        let unnamed_pipe = failed_run_cause_title(Some("  "));
        assert_eq!(unnamed_pipe.title, "A pipeline failed");
        assert_eq!(
            unnamed_pipe.title_words.as_ref().map(|w| w.code),
            Some(CauseTitleCode::UnnamedPipelineFailed)
        );

        // Raised errors (all 4 combinations)
        assert_eq!(
            raised_error_cause_title(Some("orders-api"), Some("PSQLException")).title,
            "orders-api keeps raising PSQLException naming this table"
        );
        assert_eq!(
            raised_error_cause_title(Some("orders-api"), None).title,
            "orders-api keeps raising an error naming this table"
        );
        assert_eq!(
            raised_error_cause_title(None, Some("PSQLException")).title,
            "A service keeps raising PSQLException naming this table"
        );
        assert_eq!(
            raised_error_cause_title(None, None).title,
            "A service keeps raising an error naming this table"
        );

        // Failed writes
        let writes = failed_writes_cause_title(Some("orders-api"), 3, 120);
        assert_eq!(writes.title, "orders-api: 3 of 120 writes failed");
        assert_eq!(
            writes.title_words.as_ref().map(|w| w.code),
            Some(CauseTitleCode::WritesFailed)
        );
        let unnamed_writes = failed_writes_cause_title(None, 2, 10);
        assert_eq!(unnamed_writes.title, "A service: 2 of 10 writes failed");
        assert_eq!(
            unnamed_writes.title_words.as_ref().map(|w| w.code),
            Some(CauseTitleCode::UnnamedServiceWritesFailed)
        );

        // Schema change
        let line = schema_change_cause_title(Some("Column status was removed."));
        assert_eq!(line.title, "Column status was removed.");
        assert!(line.title_words.is_none());
        let blank = schema_change_cause_title(Some(""));
        assert_eq!(blank.title, "A column changed");
        assert_eq!(
            blank.title_words.as_ref().map(|w| w.code),
            Some(CauseTitleCode::ColumnChanged)
        );

        // Database & Server
        assert_eq!(
            unreadable_database_cause_title(Some("orders-db")).title,
            "orders-db could not be read"
        );
        assert_eq!(
            unreadable_database_cause_title(None).title,
            "The database could not be read"
        );
        assert_eq!(
            unwell_server_cause_title(Some("pg-main"), "degraded").title,
            "pg-main is degraded"
        );
        assert_eq!(
            unwell_server_cause_title(None, "degraded").title,
            "The database server is degraded"
        );
        assert_eq!(
            unwell_server_cause_title(Some("pg-main"), "unhealthy").title,
            "pg-main is unhealthy"
        );
        assert_eq!(
            unwell_server_cause_title(None, "unhealthy").title,
            "The database server is unhealthy"
        );
        let unknown = unwell_server_cause_title(Some("pg-main"), "restarting");
        assert_eq!(unknown.title, "pg-main is restarting");
        assert!(unknown.title_words.is_none());
    }

    #[test]
    fn rank_likely_causes_orders_by_kind_then_latest_timestamp_first() {
        let make = |kind: CauseKind, title: &str, at: Option<&str>| {
            LikelyCause::new(kind, title_as_written(title), None, at.map(str::to_string))
        };
        let ranked = rank_likely_causes(vec![
            make(CauseKind::Database, "db", Some("2026-11-04T08:00:00.000Z")),
            make(
                CauseKind::Deploy,
                "older deploy",
                Some("2026-11-03T12:00:00.000Z"),
            ),
            make(
                CauseKind::Deploy,
                "newer deploy",
                Some("2026-11-04T07:30:00.000Z"),
            ),
            make(CauseKind::UpstreamAlert, "upstream", None),
            make(
                CauseKind::FailedRun,
                "run",
                Some("2026-11-04T07:00:00.000Z"),
            ),
            make(CauseKind::SchemaChange, "col", None),
            make(CauseKind::FailingWrites, "writes", None),
        ]);
        let titles: Vec<&str> = ranked.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(
            titles,
            vec![
                "upstream",
                "run",
                "newer deploy",
                "older deploy",
                "writes",
                "col",
                "db",
            ]
        );
    }

    #[test]
    fn json_serialization_omits_absent_optional_fields() {
        let cause = LikelyCause::new(
            CauseKind::Deploy,
            title_as_written("orders-api: v1.4.2"),
            None,
            Some("2026-11-04T07:30:00.000Z".to_string()),
        );
        assert_eq!(
            cause.to_json(),
            json!({
                "kind": "Deploy",
                "title": "orders-api: v1.4.2",
                "at": "2026-11-04T07:30:00.000Z",
            })
        );

        // Every CauseTitleCode wire string, template, and CauseTitleWords::to_json.
        let all_codes = [
            CauseTitleCode::PrivateUpstreamAlert,
            CauseTitleCode::UnnamedUpstreamAlert,
            CauseTitleCode::PipelineFailed,
            CauseTitleCode::UnnamedPipelineFailed,
            CauseTitleCode::ServiceRaisesError,
            CauseTitleCode::ServiceRaisesAnError,
            CauseTitleCode::UnnamedServiceRaisesError,
            CauseTitleCode::UnnamedServiceRaisesAnError,
            CauseTitleCode::WritesFailed,
            CauseTitleCode::UnnamedServiceWritesFailed,
            CauseTitleCode::UnnamedServiceChanged,
            CauseTitleCode::ColumnChanged,
            CauseTitleCode::DatabaseUnreadable,
            CauseTitleCode::UnnamedDatabaseUnreadable,
            CauseTitleCode::ServerDegraded,
            CauseTitleCode::UnnamedServerDegraded,
            CauseTitleCode::ServerUnhealthy,
            CauseTitleCode::UnnamedServerUnhealthy,
        ];
        for code in all_codes {
            assert!(!code.as_str().is_empty());
            assert!(!code.template().is_empty());
            let words = CauseTitleWords {
                code,
                values: BTreeMap::from([("k".to_string(), json!("v"))]),
            };
            assert_eq!(words.to_json()["code"], json!(code.as_str()));
        }

        // Feed plain-text stripping, clip, and holding_like edge cases.
        assert_eq!(
            get_feed_line_as_plain_text(
                r"**Bold** `code` [link](https://example.com) \*kept\* [unclosed and [not](a"
            ),
            "Bold code link *kept* [unclosed and [not](a"
        );
        assert_eq!(clip(None), None);
        assert_eq!(clip(Some("   \t\n  ")), None);
        assert_eq!(
            clip(Some("  hello   world ")),
            Some("hello world".to_string())
        );
        assert_eq!(holding_like(r"a\b%c_d"), r"%a\\b\%c\_d%");
    }
}
