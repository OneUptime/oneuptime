//! PostgreSQL persistence for Data Sources, Dashboards, Calendar Feeds & On-Call Shifts,
//! Short Links, and Tool Import Runs.

use crate::live_data_source::decrypt_custom_headers;
use crate::pg_store::{failed, id_of, id_text, PgPlatformStore, SYSTEM_ACTOR};
use crate::state::{
    CalendarFeedKind, CalendarFeedRecord, CalendarShiftEvent, DashboardRecord, DataSourceRecord,
    HashedSecret, ShortLinkRecord, StoreResult, ToolImportOutcomeCounts, ToolImportProgress,
    ToolImportRunRecord, ToolImportRunStatus, ToolImportSource,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::PlanType;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

const PROJECT_METRICS_DATA_SOURCE_ID: &str = "oneuptime-metrics";
const MAX_UNWRAP_STEPS: usize = 4;

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

// ============================================================================
// Data Sources
// ============================================================================

impl PgPlatformStore {
    pub(crate) async fn pg_get_data_source(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<DataSourceRecord>> {
        let (Some(project_uuid), Some(source_uuid)) = (id_of(project_id), id_of(id)) else {
            return Ok(None);
        };
        let Some(row) = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "dataSourceType",
                      "url", "databaseHost", "databasePort", "databaseName",
                      "username", "password", "apiToken",
                      "customHeaders", "additionalOptions"
               FROM "DataSource"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(source_uuid)
        .bind(project_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?
        else {
            return Ok(None);
        };

        let url: Option<String> = row.try_get("url").map_err(failed)?;
        let db_host: Option<String> = row.try_get("databaseHost").map_err(failed)?;
        let db_port: Option<i32> = row.try_get("databasePort").map_err(failed)?;
        let db_name: Option<String> = row.try_get("databaseName").map_err(failed)?;
        let username: Option<String> = row.try_get("username").map_err(failed)?;
        let password = row
            .try_get::<Option<String>, _>("password")
            .map_err(failed)?
            .map(|s| self.decrypted(s))
            .filter(|s| !s.is_empty());
        let api_token = row
            .try_get::<Option<String>, _>("apiToken")
            .map_err(failed)?
            .map(|s| self.decrypted(s))
            .filter(|s| !s.is_empty());
        let custom_headers_raw: Option<Value> = row.try_get("customHeaders").map_err(failed)?;
        let custom_headers = decrypt_custom_headers(custom_headers_raw, |s| self.decrypted(s));
        let additional_options: Option<Value> = row.try_get("additionalOptions").map_err(failed)?;

        let endpoint = match url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(u) => u.to_string(),
            None => match db_host.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(host) => match db_port {
                    Some(port) => format!("{host}:{port}"),
                    None => host.to_string(),
                },
                None => String::new(),
            },
        };

        Ok(Some(DataSourceRecord {
            id: id_text(&row, "_id").map_err(failed)?,
            project_id: id_text(&row, "projectId").map_err(failed)?,
            name: row.try_get("name").map_err(failed)?,
            data_source_type: row.try_get("dataSourceType").map_err(failed)?,
            endpoint,
            database_host: db_host.filter(|s| !s.trim().is_empty()),
            database_port: db_port.and_then(|p| u16::try_from(p).ok()),
            database_name: db_name.filter(|s| !s.trim().is_empty()),
            username: username.filter(|s| !s.is_empty()),
            password,
            api_token,
            custom_headers,
            additional_options,
        }))
    }
}

// ============================================================================
// Dashboards & PromQL Widget Extraction (PublicDashboardPromQLPolicy)
// ============================================================================

const DASHBOARD_ASSET_COLUMNS: [(&str, &str); 3] = [
    ("faviconFileId", "favicon"),
    ("logoFileId", "logo"),
    ("darkThemeLogoFileId", "dark-theme-logo"),
];

fn unwrap_json_envelope(value: &Value, expected_type: &str) -> Option<Value> {
    let mut owned: Option<Value> = None;
    for _ in 0..MAX_UNWRAP_STEPS {
        let cur: &Value = owned.as_ref().unwrap_or(value);
        match cur {
            Value::String(text) => {
                let parsed: Value = serde_json::from_str(text.trim()).ok()?;
                owned = Some(parsed);
            }
            Value::Object(map) => {
                if map.get("_type").and_then(Value::as_str) == Some(expected_type) {
                    if let Some(inner) = map.get("value") {
                        owned = Some(inner.clone());
                        continue;
                    }
                }
                return Some(cur.clone());
            }
            _ => return None,
        }
    }
    let cur = owned.as_ref().unwrap_or(value);
    cur.is_object().then(|| cur.clone())
}

fn read_component_id(value: Option<&Value>) -> Option<String> {
    let value = value?;
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Object(map) => map
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        _ => None,
    }
}

fn read_arguments_object(entry: &serde_json::Map<String, Value>) -> Option<Value> {
    let raw = entry.get("arguments")?;
    match raw {
        Value::Object(_) => Some(raw.clone()),
        Value::String(s) => serde_json::from_str::<Value>(s.trim())
            .ok()
            .filter(Value::is_object),
        _ => None,
    }
}

fn is_configured_query(val: &Value) -> Option<(&str, &str)> {
    let obj = val.as_object()?;
    let ds = obj
        .get("dataSourceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let q = obj
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some((ds, q))
}

fn configured_data_source_queries(component_type: &str, args: &Value) -> Vec<(String, String)> {
    let Some(obj) = args.as_object() else {
        return Vec::new();
    };
    match component_type {
        "DataSourceChart" => obj
            .get("queries")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(is_configured_query)
                    .map(|(ds, q)| (ds.to_string(), q.to_string()))
                    .collect()
            })
            .unwrap_or_default(),
        "DataSourceValue" | "DataSourceGauge" | "DataSourceTable" => obj
            .get("query")
            .and_then(is_configured_query)
            .map(|(ds, q)| vec![(ds.to_string(), q.to_string())])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn is_data_source_component_type(component_type: &str) -> bool {
    matches!(
        component_type,
        "DataSourceChart" | "DataSourceValue" | "DataSourceGauge" | "DataSourceTable"
    )
}

/// Extracts public-safe stored PromQL queries from `dashboardViewConfig`,
/// matching Node's `PublicDashboardViewConfig` / `PublicDashboardPromQLPolicy`.
pub(crate) fn extract_stored_promql_queries(view_config: &Value) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(config_val) = unwrap_json_envelope(view_config, "DashboardViewConfig") else {
        return out;
    };
    let Some(config_obj) = config_val.as_object() else {
        return out;
    };
    let raw_components = match config_obj.get("components") {
        Some(Value::Array(arr)) => arr.clone(),
        Some(Value::String(s)) => serde_json::from_str::<Value>(s.trim())
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default(),
        _ => Vec::new(),
    };

    // Keep every served component in order (excluding DataSource widgets that
    // do not read exclusively oneuptime-metrics) so derived IDs stay aligned.
    let mut served: Vec<serde_json::Map<String, Value>> = Vec::new();
    for raw in &raw_components {
        let Some(unwrapped) = unwrap_json_envelope(raw, "DashboardComponent") else {
            continue;
        };
        let Some(entry) = unwrapped.as_object() else {
            continue;
        };
        let comp_type = entry
            .get("componentType")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if is_data_source_component_type(comp_type) {
            let queries = read_arguments_object(entry)
                .map(|args| configured_data_source_queries(comp_type, &args))
                .unwrap_or_default();
            let reads_only_project_metrics = !queries.is_empty()
                && queries
                    .iter()
                    .all(|(ds, _)| ds == PROJECT_METRICS_DATA_SOURCE_ID);
            if !reads_only_project_metrics {
                continue;
            }
        }
        served.push(entry.clone());
    }

    // Assign stable IDs matching StoredDashboardViewConfig.assignIds.
    let raw_ids: Vec<Option<String>> = served
        .iter()
        .map(|entry| read_component_id(entry.get("componentId").or_else(|| entry.get("id"))))
        .collect();
    let held: HashSet<String> = raw_ids.iter().flatten().cloned().collect();
    let mut claimed: HashSet<String> = HashSet::new();
    let mut seq: u64 = 0;

    for (entry, raw_id) in served.iter().zip(raw_ids) {
        let comp_id = match raw_id {
            Some(id) if !claimed.contains(&id) => {
                claimed.insert(id.clone());
                id
            }
            _ => loop {
                let candidate = format!("00000000-0000-4000-8000-{seq:012x}");
                seq = seq.saturating_add(1);
                if !held.contains(&candidate) && !claimed.contains(&candidate) {
                    claimed.insert(candidate.clone());
                    break candidate;
                }
            },
        };

        let comp_type = entry
            .get("componentType")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !is_data_source_component_type(comp_type) {
            continue;
        }
        if let Some(args) = read_arguments_object(entry) {
            let queries = configured_data_source_queries(comp_type, &args);
            if let Some((_, first_query)) = queries.into_iter().next() {
                out.insert(comp_id, first_query);
            }
        }
    }

    out
}

impl PgPlatformStore {
    pub(crate) async fn pg_find_dashboard(
        &self,
        id_or_domain: &str,
    ) -> StoreResult<Option<DashboardRecord>> {
        let needle = id_or_domain.trim();
        if needle.is_empty() {
            return Ok(None);
        }

        let (row, looked_up_host) = if let Some(dash_uuid) = id_of(needle) {
            let found = sqlx::query(
                r#"SELECT "_id", "projectId", "name", "description",
                          "dashboardViewConfig", "isPublicDashboard", "isArchived",
                          "enableMasterPassword", "masterPassword", "masterPasswordSalt",
                          "faviconFileId", "logoFileId", "darkThemeLogoFileId"
                   FROM "Dashboard"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(dash_uuid)
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?;
            (found, None)
        } else {
            let host = needle
                .split(':')
                .next()
                .unwrap_or(needle)
                .trim()
                .trim_end_matches('.');
            let found = sqlx::query(
                r#"SELECT d."_id", d."projectId", d."name", d."description",
                          d."dashboardViewConfig", d."isPublicDashboard", d."isArchived",
                          d."enableMasterPassword", d."masterPassword", d."masterPasswordSalt",
                          d."faviconFileId", d."logoFileId", d."darkThemeLogoFileId"
                   FROM "Dashboard" d
                   WHERE d."deletedAt" IS NULL
                     AND d."_id" = (
                         SELECT dd."dashboardId" FROM "DashboardDomain" dd
                         WHERE lower(dd."fullDomain") = lower($1) AND dd."deletedAt" IS NULL
                         ORDER BY dd."createdAt" DESC, dd."_id" DESC
                         LIMIT 1
                     )"#,
            )
            .bind(host)
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?;
            (found, Some(host.to_string()))
        };

        let Some(row) = row else {
            return Ok(None);
        };

        let dash_uuid: Uuid = row.try_get("_id").map_err(failed)?;
        let domains: Vec<String> = sqlx::query_scalar(
            r#"SELECT "fullDomain" FROM "DashboardDomain"
               WHERE "dashboardId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id" DESC"#,
        )
        .bind(dash_uuid)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let custom_domain = match looked_up_host.as_deref() {
            Some(host) => domains
                .iter()
                .find(|d| d.eq_ignore_ascii_case(host))
                .or_else(|| domains.first())
                .cloned(),
            None => domains.into_iter().next(),
        };

        let mut named: Vec<(Uuid, &str)> = Vec::new();
        for (column, key) in DASHBOARD_ASSET_COLUMNS {
            if let Some(fid) = row.try_get::<Option<Uuid>, _>(column).map_err(failed)? {
                named.push((fid, key));
            }
        }
        let mut assets = BTreeMap::new();
        if !named.is_empty() {
            let file_ids: Vec<Uuid> = named.iter().map(|(fid, _)| *fid).collect();
            let files = sqlx::query(
                r#"SELECT "_id", "file" FROM "File"
                   WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
            )
            .bind(&file_ids)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
            for file in &files {
                let fid: Uuid = file.try_get("_id").map_err(failed)?;
                let bytes: Vec<u8> = file.try_get("file").map_err(failed)?;
                for (_, key) in named.iter().filter(|(named_id, _)| *named_id == fid) {
                    assets.insert((*key).to_string(), bytes.clone());
                }
            }
        }

        let enabled_pw: bool = row.try_get("enableMasterPassword").map_err(failed)?;
        let master_password_salt = row
            .try_get::<Option<String>, _>("masterPasswordSalt")
            .map_err(failed)?
            .filter(|s| !s.is_empty());
        let master_password = row
            .try_get::<Option<String>, _>("masterPassword")
            .map_err(failed)?
            .filter(|p| enabled_pw && !p.is_empty())
            .map(|hash| HashedSecret {
                hash,
                salt: master_password_salt,
            });

        let view_config: Value = row.try_get("dashboardViewConfig").map_err(failed)?;
        let stored_promql_queries = extract_stored_promql_queries(&view_config);

        Ok(Some(DashboardRecord {
            id: dash_uuid.to_string(),
            project_id: id_text(&row, "projectId").map_err(failed)?,
            name: row.try_get("name").map_err(failed)?,
            description: row
                .try_get::<Option<String>, _>("description")
                .map_err(failed)?
                .unwrap_or_default(),
            custom_domain,
            is_public: row.try_get("isPublicDashboard").map_err(failed)?,
            is_archived: row.try_get("isArchived").map_err(failed)?,
            master_password,
            stored_promql_queries,
            view_config,
            assets,
        }))
    }

    pub(crate) async fn pg_update_dashboard_master_password(
        &self,
        dashboard_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        let Some(dash_uuid) = id_of(dashboard_id) else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "Dashboard"
               SET "masterPassword" = $2,
                   "masterPasswordSalt" = $3,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(dash_uuid)
        .bind(secret.hash)
        .bind(secret.salt)
        .execute(self.pool())
        .await
        .map_err(failed)?;
        Ok(())
    }
}

// ============================================================================
// Calendar Feeds & On-Call Shifts
// ============================================================================

fn calendar_feed_select(kind: CalendarFeedKind) -> &'static str {
    match kind {
        CalendarFeedKind::OnCallUser => {
            r#"SELECT f."_id", f."projectId", f."userId", NULL::uuid AS "scheduleId",
                      'My On-Call Shifts'::text AS "calendarName",
                      f."tokenHash", f."token", f."previousTokenHash", f."previousTokenExpiresAt",
                      f."tokenHint", f."isEnabled", f."pastDays", f."futureDays",
                      COALESCE(f."rotatedAt", f."updatedAt") AS "rotatedAt",
                      f."updatedAt", f."lastFetchedAt", f."lastFetchedClient",
                      f."fetchCount", f."lastRenderTruncated",
                      p."paymentProviderPlanId", p."paymentProviderSubscriptionStatus",
                      p."paymentProviderMeteredSubscriptionStatus",
                      EXISTS (
                          SELECT 1 FROM "TeamMember" tm
                          WHERE tm."projectId" = f."projectId"
                            AND tm."userId" = f."userId"
                            AND tm."hasAcceptedInvitation" = true
                            AND tm."deletedAt" IS NULL
                      ) AS "ownerIsProjectMember"
               FROM "UserOnCallCalendarFeed" f
               LEFT JOIN "Project" p ON p."_id" = f."projectId" AND p."deletedAt" IS NULL"#
        }
        CalendarFeedKind::OnCallSchedule => {
            r#"SELECT f."_id", f."projectId", NULL::uuid AS "userId",
                      f."onCallDutyPolicyScheduleId" AS "scheduleId",
                      COALESCE(s."name", 'On-Call Schedule')::text AS "calendarName",
                      f."tokenHash", f."token", f."previousTokenHash", f."previousTokenExpiresAt",
                      f."tokenHint", f."isEnabled", f."pastDays", f."futureDays",
                      COALESCE(f."rotatedAt", f."updatedAt") AS "rotatedAt",
                      f."updatedAt", f."lastFetchedAt", f."lastFetchedClient",
                      f."fetchCount", f."lastRenderTruncated",
                      p."paymentProviderPlanId", p."paymentProviderSubscriptionStatus",
                      p."paymentProviderMeteredSubscriptionStatus",
                      true AS "ownerIsProjectMember"
               FROM "OnCallDutyPolicyScheduleCalendarFeed" f
               LEFT JOIN "OnCallDutyPolicySchedule" s
                 ON s."_id" = f."onCallDutyPolicyScheduleId" AND s."deletedAt" IS NULL
               LEFT JOIN "Project" p ON p."_id" = f."projectId" AND p."deletedAt" IS NULL"#
        }
        CalendarFeedKind::OnCallProject => {
            r#"SELECT f."_id", f."projectId", NULL::uuid AS "userId", NULL::uuid AS "scheduleId",
                      COALESCE(p."name", 'Project On-Call')::text AS "calendarName",
                      f."tokenHash", f."token", f."previousTokenHash", f."previousTokenExpiresAt",
                      f."tokenHint", f."isEnabled", f."pastDays", f."futureDays",
                      COALESCE(f."rotatedAt", f."updatedAt") AS "rotatedAt",
                      f."updatedAt", f."lastFetchedAt", f."lastFetchedClient",
                      f."fetchCount", f."lastRenderTruncated",
                      p."paymentProviderPlanId", p."paymentProviderSubscriptionStatus",
                      p."paymentProviderMeteredSubscriptionStatus",
                      true AS "ownerIsProjectMember"
               FROM "ProjectOnCallCalendarFeed" f
               LEFT JOIN "Project" p ON p."_id" = f."projectId" AND p."deletedAt" IS NULL"#
        }
        CalendarFeedKind::ScheduledMaintenanceProject => {
            r#"SELECT f."_id", f."projectId", NULL::uuid AS "userId", NULL::uuid AS "scheduleId",
                      COALESCE(p."name", 'Scheduled Maintenance')::text AS "calendarName",
                      f."tokenHash", f."token", f."previousTokenHash", f."previousTokenExpiresAt",
                      f."tokenHint", f."isEnabled",
                      2::integer AS "pastDays", 90::integer AS "futureDays",
                      COALESCE(f."rotatedAt", f."updatedAt") AS "rotatedAt",
                      f."updatedAt", f."lastFetchedAt", f."lastFetchedClient",
                      f."fetchCount", false AS "lastRenderTruncated",
                      p."paymentProviderPlanId", p."paymentProviderSubscriptionStatus",
                      p."paymentProviderMeteredSubscriptionStatus",
                      true AS "ownerIsProjectMember"
               FROM "ScheduledMaintenanceCalendarFeed" f
               LEFT JOIN "Project" p ON p."_id" = f."projectId" AND p."deletedAt" IS NULL"#
        }
    }
}

fn calendar_feed_of(
    store: &PgPlatformStore,
    kind: CalendarFeedKind,
    row: &PgRow,
) -> Result<CalendarFeedRecord, sqlx::Error> {
    let past_i32: i32 = row.try_get("pastDays")?;
    let future_i32: i32 = row.try_get("futureDays")?;
    let fetch_i32: i32 = row.try_get("fetchCount")?;
    let plan_id: Option<String> = row.try_get("paymentProviderPlanId")?;
    let sub_status: Option<String> = row.try_get("paymentProviderSubscriptionStatus")?;
    let metered_status: Option<String> = row.try_get("paymentProviderMeteredSubscriptionStatus")?;
    let required_plan = match kind {
        CalendarFeedKind::OnCallUser
        | CalendarFeedKind::OnCallSchedule
        | CalendarFeedKind::OnCallProject => PlanType::Growth,
        CalendarFeedKind::ScheduledMaintenanceProject => PlanType::Free,
    };
    let plan_enabled = store.project_satisfies_plan(
        required_plan,
        plan_id.as_deref(),
        sub_status.as_deref(),
        metered_status.as_deref(),
    );
    Ok(CalendarFeedRecord {
        id: id_text(row, "_id")?,
        kind,
        project_id: id_text(row, "projectId")?,
        user_id: row
            .try_get::<Option<Uuid>, _>("userId")?
            .map(|u| u.to_string()),
        schedule_id: row
            .try_get::<Option<Uuid>, _>("scheduleId")?
            .map(|u| u.to_string()),
        calendar_name: row.try_get("calendarName")?,
        is_enabled: row.try_get("isEnabled")?,
        plan_enabled,
        owner_is_project_member: row.try_get("ownerIsProjectMember")?,
        // Stored already encrypted by ical_shortlink_import_ops — read verbatim!
        encrypted_token: row
            .try_get::<Option<String>, _>("token")?
            .unwrap_or_default(),
        token_hash: row.try_get("tokenHash")?,
        token_hint: row
            .try_get::<Option<String>, _>("tokenHint")?
            .unwrap_or_default(),
        rotated_at: row.try_get("rotatedAt")?,
        previous_token_hash: row.try_get("previousTokenHash")?,
        previous_token_expires_at: row.try_get("previousTokenExpiresAt")?,
        past_days: u32::try_from(past_i32).unwrap_or(2),
        future_days: u32::try_from(future_i32).unwrap_or(90),
        refresh_interval: "PT1H".to_string(),
        last_modified: row.try_get("updatedAt")?,
        fetch_count: u64::try_from(fetch_i32).unwrap_or(0),
        last_fetched_at: row.try_get("lastFetchedAt")?,
        last_fetched_client: row.try_get("lastFetchedClient")?,
        last_render_truncated: row.try_get("lastRenderTruncated")?,
        simulate_render_error: false,
        simulate_render_delay_ms: 0,
    })
}

impl PgPlatformStore {
    pub(crate) async fn pg_find_calendar_feed_by_token_hash(
        &self,
        kind: CalendarFeedKind,
        token_hash: &str,
    ) -> StoreResult<Option<(CalendarFeedRecord, bool)>> {
        let select = calendar_feed_select(kind);
        let sql = format!(
            r#"{select}
               WHERE f."deletedAt" IS NULL
                 AND (f."tokenHash" = $1 OR f."previousTokenHash" = $1)
               LIMIT 1"#
        );
        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(token_hash)
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?
        else {
            return Ok(None);
        };
        let record = calendar_feed_of(self, kind, &row).map_err(failed)?;
        let matched_previous = record.token_hash != token_hash;
        Ok(Some((record, matched_previous)))
    }

    pub(crate) async fn pg_find_calendar_feed_by_scope(
        &self,
        kind: CalendarFeedKind,
        project_id: &str,
        user_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> StoreResult<Option<CalendarFeedRecord>> {
        let Some(project_uuid) = id_of(project_id) else {
            return Ok(None);
        };
        let select = calendar_feed_select(kind);
        let row = match kind {
            CalendarFeedKind::OnCallUser => {
                let user_uuid = match user_id {
                    Some(u) => match id_of(u) {
                        Some(uuid) => Some(uuid),
                        None => return Ok(None),
                    },
                    None => None,
                };
                let sql = format!(
                    r#"{select}
                       WHERE f."deletedAt" IS NULL
                         AND f."projectId" = $1
                         AND ($2::uuid IS NULL OR f."userId" = $2)
                       LIMIT 1"#
                );
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(project_uuid)
                    .bind(user_uuid)
                    .fetch_optional(self.pool())
                    .await
                    .map_err(failed)?
            }
            CalendarFeedKind::OnCallSchedule => {
                let schedule_uuid = match schedule_id {
                    Some(s) => match id_of(s) {
                        Some(uuid) => Some(uuid),
                        None => return Ok(None),
                    },
                    None => None,
                };
                let sql = format!(
                    r#"{select}
                       WHERE f."deletedAt" IS NULL
                         AND f."projectId" = $1
                         AND ($2::uuid IS NULL OR f."onCallDutyPolicyScheduleId" = $2)
                       LIMIT 1"#
                );
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(project_uuid)
                    .bind(schedule_uuid)
                    .fetch_optional(self.pool())
                    .await
                    .map_err(failed)?
            }
            CalendarFeedKind::OnCallProject | CalendarFeedKind::ScheduledMaintenanceProject => {
                let sql = format!(
                    r#"{select}
                       WHERE f."deletedAt" IS NULL
                         AND f."projectId" = $1
                       LIMIT 1"#
                );
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(project_uuid)
                    .fetch_optional(self.pool())
                    .await
                    .map_err(failed)?
            }
        };
        row.as_ref()
            .map(|r| calendar_feed_of(self, kind, r))
            .transpose()
            .map_err(failed)
    }

    pub(crate) async fn pg_upsert_calendar_feed(
        &self,
        feed: CalendarFeedRecord,
    ) -> StoreResult<()> {
        let (Some(feed_uuid), Some(project_uuid)) = (id_of(&feed.id), id_of(&feed.project_id))
        else {
            return Err(failed(sqlx::Error::Protocol(
                "A calendar feed's IDs must be UUIDs.".to_string(),
            )));
        };

        let token_hash = truncate_chars(&feed.token_hash, 100);
        // Store encrypted_token verbatim (already encrypted by ical_shortlink_import_ops).
        let token_opt = (!feed.encrypted_token.is_empty()).then_some(feed.encrypted_token.as_str());
        let prev_hash = feed
            .previous_token_hash
            .as_deref()
            .map(|s| truncate_chars(s, 100));
        let token_hint =
            (!feed.token_hint.is_empty()).then(|| truncate_chars(&feed.token_hint, 100));
        let last_client = feed
            .last_fetched_client
            .as_deref()
            .map(|s| truncate_chars(s, 100));
        let past_i32 = i32::try_from(feed.past_days).unwrap_or(2);
        let future_i32 = i32::try_from(feed.future_days).unwrap_or(90);
        let fetch_i32 = i32::try_from(feed.fetch_count).unwrap_or(i32::MAX);

        match feed.kind {
            CalendarFeedKind::OnCallUser => {
                let Some(user_uuid) = feed.user_id.as_deref().and_then(id_of) else {
                    return Err(failed(sqlx::Error::Protocol(
                        "A user calendar feed requires a UUID user_id.".to_string(),
                    )));
                };
                sqlx::query(
                    r#"INSERT INTO "UserOnCallCalendarFeed" (
                           "_id", "projectId", "userId", "tokenHash", "token",
                           "previousTokenHash", "previousTokenExpiresAt", "tokenHint",
                           "isEnabled", "pastDays", "futureDays", "rotatedAt",
                           "lastFetchedAt", "lastFetchedClient", "fetchCount",
                           "lastRenderTruncated", "version", "createdByActorType",
                           "createdAt", "updatedAt"
                       )
                       VALUES (
                           $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12,
                           $13, $14, $15, $16, 1, $17, now(), now()
                       )
                       ON CONFLICT ("projectId", "userId") DO UPDATE SET
                           "tokenHash" = EXCLUDED."tokenHash",
                           "token" = EXCLUDED."token",
                           "previousTokenHash" = EXCLUDED."previousTokenHash",
                           "previousTokenExpiresAt" = EXCLUDED."previousTokenExpiresAt",
                           "tokenHint" = EXCLUDED."tokenHint",
                           "isEnabled" = EXCLUDED."isEnabled",
                           "pastDays" = EXCLUDED."pastDays",
                           "futureDays" = EXCLUDED."futureDays",
                           "rotatedAt" = EXCLUDED."rotatedAt",
                           "lastFetchedAt" = EXCLUDED."lastFetchedAt",
                           "lastFetchedClient" = EXCLUDED."lastFetchedClient",
                           "fetchCount" = EXCLUDED."fetchCount",
                           "lastRenderTruncated" = EXCLUDED."lastRenderTruncated",
                           "deletedAt" = NULL,
                           "version" = "UserOnCallCalendarFeed"."version" + 1,
                           "updatedAt" = now()"#,
                )
                .bind(feed_uuid)
                .bind(project_uuid)
                .bind(user_uuid)
                .bind(&token_hash)
                .bind(token_opt)
                .bind(prev_hash)
                .bind(feed.previous_token_expires_at)
                .bind(token_hint)
                .bind(feed.is_enabled)
                .bind(past_i32)
                .bind(future_i32)
                .bind(feed.rotated_at)
                .bind(feed.last_fetched_at)
                .bind(last_client)
                .bind(fetch_i32)
                .bind(feed.last_render_truncated)
                .bind(SYSTEM_ACTOR)
                .execute(self.pool())
                .await
                .map_err(failed)?;
            }
            CalendarFeedKind::OnCallSchedule => {
                let Some(schedule_uuid) = feed.schedule_id.as_deref().and_then(id_of) else {
                    return Err(failed(sqlx::Error::Protocol(
                        "A schedule calendar feed requires a UUID schedule_id.".to_string(),
                    )));
                };
                sqlx::query(
                    r#"INSERT INTO "OnCallDutyPolicyScheduleCalendarFeed" (
                           "_id", "projectId", "onCallDutyPolicyScheduleId", "tokenHash", "token",
                           "previousTokenHash", "previousTokenExpiresAt", "tokenHint",
                           "isEnabled", "pastDays", "futureDays", "rotatedAt",
                           "lastFetchedAt", "lastFetchedClient", "fetchCount",
                           "lastRenderTruncated", "version", "createdByActorType",
                           "createdAt", "updatedAt"
                       )
                       VALUES (
                           $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12,
                           $13, $14, $15, $16, 1, $17, now(), now()
                       )
                       ON CONFLICT ("onCallDutyPolicyScheduleId") DO UPDATE SET
                           "tokenHash" = EXCLUDED."tokenHash",
                           "token" = EXCLUDED."token",
                           "previousTokenHash" = EXCLUDED."previousTokenHash",
                           "previousTokenExpiresAt" = EXCLUDED."previousTokenExpiresAt",
                           "tokenHint" = EXCLUDED."tokenHint",
                           "isEnabled" = EXCLUDED."isEnabled",
                           "pastDays" = EXCLUDED."pastDays",
                           "futureDays" = EXCLUDED."futureDays",
                           "rotatedAt" = EXCLUDED."rotatedAt",
                           "lastFetchedAt" = EXCLUDED."lastFetchedAt",
                           "lastFetchedClient" = EXCLUDED."lastFetchedClient",
                           "fetchCount" = EXCLUDED."fetchCount",
                           "lastRenderTruncated" = EXCLUDED."lastRenderTruncated",
                           "deletedAt" = NULL,
                           "version" = "OnCallDutyPolicyScheduleCalendarFeed"."version" + 1,
                           "updatedAt" = now()"#,
                )
                .bind(feed_uuid)
                .bind(project_uuid)
                .bind(schedule_uuid)
                .bind(&token_hash)
                .bind(token_opt)
                .bind(prev_hash)
                .bind(feed.previous_token_expires_at)
                .bind(token_hint)
                .bind(feed.is_enabled)
                .bind(past_i32)
                .bind(future_i32)
                .bind(feed.rotated_at)
                .bind(feed.last_fetched_at)
                .bind(last_client)
                .bind(fetch_i32)
                .bind(feed.last_render_truncated)
                .bind(SYSTEM_ACTOR)
                .execute(self.pool())
                .await
                .map_err(failed)?;
            }
            CalendarFeedKind::OnCallProject => {
                sqlx::query(
                    r#"INSERT INTO "ProjectOnCallCalendarFeed" (
                           "_id", "projectId", "tokenHash", "token",
                           "previousTokenHash", "previousTokenExpiresAt", "tokenHint",
                           "isEnabled", "pastDays", "futureDays", "rotatedAt",
                           "lastFetchedAt", "lastFetchedClient", "fetchCount",
                           "lastRenderTruncated", "version", "createdByActorType",
                           "createdAt", "updatedAt"
                       )
                       VALUES (
                           $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,
                           $12, $13, $14, $15, 1, $16, now(), now()
                       )
                       ON CONFLICT ("projectId") DO UPDATE SET
                           "tokenHash" = EXCLUDED."tokenHash",
                           "token" = EXCLUDED."token",
                           "previousTokenHash" = EXCLUDED."previousTokenHash",
                           "previousTokenExpiresAt" = EXCLUDED."previousTokenExpiresAt",
                           "tokenHint" = EXCLUDED."tokenHint",
                           "isEnabled" = EXCLUDED."isEnabled",
                           "pastDays" = EXCLUDED."pastDays",
                           "futureDays" = EXCLUDED."futureDays",
                           "rotatedAt" = EXCLUDED."rotatedAt",
                           "lastFetchedAt" = EXCLUDED."lastFetchedAt",
                           "lastFetchedClient" = EXCLUDED."lastFetchedClient",
                           "fetchCount" = EXCLUDED."fetchCount",
                           "lastRenderTruncated" = EXCLUDED."lastRenderTruncated",
                           "deletedAt" = NULL,
                           "version" = "ProjectOnCallCalendarFeed"."version" + 1,
                           "updatedAt" = now()"#,
                )
                .bind(feed_uuid)
                .bind(project_uuid)
                .bind(&token_hash)
                .bind(token_opt)
                .bind(prev_hash)
                .bind(feed.previous_token_expires_at)
                .bind(token_hint)
                .bind(feed.is_enabled)
                .bind(past_i32)
                .bind(future_i32)
                .bind(feed.rotated_at)
                .bind(feed.last_fetched_at)
                .bind(last_client)
                .bind(fetch_i32)
                .bind(feed.last_render_truncated)
                .bind(SYSTEM_ACTOR)
                .execute(self.pool())
                .await
                .map_err(failed)?;
            }
            CalendarFeedKind::ScheduledMaintenanceProject => {
                // ScheduledMaintenanceCalendarFeed has no pastDays/futureDays/lastRenderTruncated columns.
                sqlx::query(
                    r#"INSERT INTO "ScheduledMaintenanceCalendarFeed" (
                           "_id", "projectId", "tokenHash", "token",
                           "previousTokenHash", "previousTokenExpiresAt", "tokenHint",
                           "isEnabled", "rotatedAt", "lastFetchedAt", "lastFetchedClient",
                           "fetchCount", "version", "createdByActorType",
                           "createdAt", "updatedAt"
                       )
                       VALUES (
                           $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 1, $13, now(), now()
                       )
                       ON CONFLICT ("projectId") DO UPDATE SET
                           "tokenHash" = EXCLUDED."tokenHash",
                           "token" = EXCLUDED."token",
                           "previousTokenHash" = EXCLUDED."previousTokenHash",
                           "previousTokenExpiresAt" = EXCLUDED."previousTokenExpiresAt",
                           "tokenHint" = EXCLUDED."tokenHint",
                           "isEnabled" = EXCLUDED."isEnabled",
                           "rotatedAt" = EXCLUDED."rotatedAt",
                           "lastFetchedAt" = EXCLUDED."lastFetchedAt",
                           "lastFetchedClient" = EXCLUDED."lastFetchedClient",
                           "fetchCount" = EXCLUDED."fetchCount",
                           "deletedAt" = NULL,
                           "version" = "ScheduledMaintenanceCalendarFeed"."version" + 1,
                           "updatedAt" = now()"#,
                )
                .bind(feed_uuid)
                .bind(project_uuid)
                .bind(&token_hash)
                .bind(token_opt)
                .bind(prev_hash)
                .bind(feed.previous_token_expires_at)
                .bind(token_hint)
                .bind(feed.is_enabled)
                .bind(feed.rotated_at)
                .bind(feed.last_fetched_at)
                .bind(last_client)
                .bind(fetch_i32)
                .bind(SYSTEM_ACTOR)
                .execute(self.pool())
                .await
                .map_err(failed)?;
            }
        }
        Ok(())
    }

    pub(crate) async fn pg_list_calendar_shifts(
        &self,
        project_id: &str,
        user_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> StoreResult<Vec<CalendarShiftEvent>> {
        let Some(project_uuid) = id_of(project_id) else {
            return Ok(Vec::new());
        };
        let user_uuid = match user_id {
            Some(u) => match id_of(u) {
                Some(uuid) => Some(uuid),
                None => return Ok(Vec::new()),
            },
            None => None,
        };
        let schedule_uuid = match schedule_id {
            Some(s) => match id_of(s) {
                Some(uuid) => Some(uuid),
                None => return Ok(Vec::new()),
            },
            None => None,
        };

        let rows = sqlx::query(
            r#"SELECT tl."_id", tl."onCallDutyPolicyScheduleId", tl."userId",
                      tl."startsAt", tl."endsAt", tl."moreInfo", tl."updatedAt",
                      s."name" AS "scheduleName",
                      u."name" AS "userName", u."email" AS "userEmail"
               FROM "OnCallDutyPolicyTimeLog" tl
               LEFT JOIN "OnCallDutyPolicySchedule" s
                 ON s."_id" = tl."onCallDutyPolicyScheduleId" AND s."deletedAt" IS NULL
               LEFT JOIN "User" u
                 ON u."_id" = tl."userId" AND u."deletedAt" IS NULL
               WHERE tl."projectId" = $1
                 AND tl."deletedAt" IS NULL
                 AND ($2::uuid IS NULL OR tl."userId" = $2)
                 AND ($3::uuid IS NULL OR tl."onCallDutyPolicyScheduleId" = $3)
               ORDER BY tl."startsAt" ASC, tl."_id" ASC"#,
        )
        .bind(project_uuid)
        .bind(user_uuid)
        .bind(schedule_uuid)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut events = Vec::with_capacity(rows.len());
        for row in &rows {
            let id = id_text(row, "_id").map_err(failed)?;
            let schedule_id_str = row
                .try_get::<Option<Uuid>, _>("onCallDutyPolicyScheduleId")
                .map_err(failed)?
                .map(|u| u.to_string())
                .unwrap_or_default();
            let schedule_name = row
                .try_get::<Option<String>, _>("scheduleName")
                .map_err(failed)?
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "On-Call".to_string());
            let user_id_str = id_text(row, "userId").map_err(failed)?;
            let user_name = row
                .try_get::<Option<String>, _>("userName")
                .map_err(failed)?
                .filter(|s| !s.trim().is_empty())
                .or(row
                    .try_get::<Option<String>, _>("userEmail")
                    .map_err(failed)?
                    .filter(|s| !s.trim().is_empty()))
                .unwrap_or_default();
            let start: DateTime<Utc> = row.try_get("startsAt").map_err(failed)?;
            let end = row
                .try_get::<Option<DateTime<Utc>>, _>("endsAt")
                .map_err(failed)?
                .unwrap_or_else(|| Utc::now().max(start) + Duration::hours(1));
            let summary = if user_name.is_empty() {
                format!("On-Call: {schedule_name}")
            } else {
                format!("{schedule_name} - {user_name}")
            };
            let description = row
                .try_get::<Option<String>, _>("moreInfo")
                .map_err(failed)?
                .filter(|s| !s.is_empty());
            let last_modified: DateTime<Utc> = row.try_get("updatedAt").map_err(failed)?;

            events.push(CalendarShiftEvent {
                uid: format!("on-call-shift-{id}@oneuptime"),
                schedule_id: schedule_id_str,
                schedule_name,
                user_id: user_id_str,
                user_name,
                start,
                end,
                summary,
                description,
                url: None,
                last_modified,
            });
        }
        Ok(events)
    }
}

// ============================================================================
// Short Links
// ============================================================================

impl PgPlatformStore {
    pub(crate) async fn pg_find_short_link(
        &self,
        short_id: &str,
    ) -> StoreResult<Option<ShortLinkRecord>> {
        let Some(row) = sqlx::query(
            r#"SELECT "_id", "shortId", "link", "createdAt"
               FROM "ShortLink"
               WHERE "shortId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, "_id" DESC
               LIMIT 1"#,
        )
        .bind(short_id)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?
        else {
            return Ok(None);
        };

        Ok(Some(ShortLinkRecord {
            id: id_text(&row, "_id").map_err(failed)?,
            short_id: row.try_get("shortId").map_err(failed)?,
            link: row.try_get("link").map_err(failed)?,
            created_at: row.try_get("createdAt").map_err(failed)?,
        }))
    }

    pub(crate) async fn pg_delete_short_link(&self, short_id: &str) -> StoreResult<()> {
        sqlx::query(
            r#"UPDATE "ShortLink"
               SET "deletedAt" = now(),
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "shortId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(short_id)
        .execute(self.pool())
        .await
        .map_err(failed)?;
        Ok(())
    }
}

// ============================================================================
// Tool Import Runs
// ============================================================================

fn tool_import_source_to_db(source: ToolImportSource) -> &'static str {
    match source {
        ToolImportSource::OpsGenie => "OpsGenie",
        ToolImportSource::PagerDuty => "PagerDuty",
        ToolImportSource::IncidentIo => "IncidentIo",
        ToolImportSource::SplunkOnCall => "SplunkOnCall",
        ToolImportSource::GrafanaOnCall => "GrafanaOnCall",
        ToolImportSource::UptimeRobot => "UptimeRobot",
        ToolImportSource::AtlassianStatuspage => "AtlassianStatuspage",
        ToolImportSource::BetterStack => "BetterStack",
        ToolImportSource::Pingdom => "Pingdom",
        ToolImportSource::StatusCake => "StatusCake",
        ToolImportSource::UptimeKuma => "UptimeKuma",
    }
}

fn tool_import_status_to_db(status: ToolImportRunStatus) -> &'static str {
    match status {
        ToolImportRunStatus::Reading => "Reading",
        ToolImportRunStatus::ReadyToReview => "ReadyToReview",
        ToolImportRunStatus::Importing => "Importing",
        ToolImportRunStatus::Completed => "Completed",
        ToolImportRunStatus::Failed => "Failed",
        ToolImportRunStatus::Cancelled => "Cancelled",
        ToolImportRunStatus::Expired => "Expired",
    }
}

fn parse_tool_import_status(raw: &str) -> ToolImportRunStatus {
    match raw {
        "Reading" => ToolImportRunStatus::Reading,
        "ReadyToReview" => ToolImportRunStatus::ReadyToReview,
        "Importing" => ToolImportRunStatus::Importing,
        "Completed" => ToolImportRunStatus::Completed,
        "Failed" => ToolImportRunStatus::Failed,
        "Cancelled" => ToolImportRunStatus::Cancelled,
        "Expired" => ToolImportRunStatus::Expired,
        _ => ToolImportRunStatus::Failed,
    }
}

fn derive_tool_import_counts(report: &Value) -> Option<ToolImportOutcomeCounts> {
    let obj = report.as_object()?;
    if let Some(counts_val) = obj.get("counts") {
        if let Ok(parsed) = serde_json::from_value::<ToolImportOutcomeCounts>(counts_val.clone()) {
            return Some(parsed);
        }
    }
    if let Some(items) = obj.get("items").and_then(Value::as_array) {
        let mut counts = ToolImportOutcomeCounts::default();
        for item in items {
            match item.get("outcome").and_then(Value::as_str) {
                Some("Created" | "Invited") => counts.created = counts.created.saturating_add(1),
                Some("Skipped" | "Matched" | "AlreadyImported") => {
                    counts.skipped = counts.skipped.saturating_add(1)
                }
                Some("Failed") => counts.failed = counts.failed.saturating_add(1),
                _ => {}
            }
        }
        return Some(counts);
    }
    if obj.contains_key("created") || obj.contains_key("skipped") || obj.contains_key("failed") {
        return Some(ToolImportOutcomeCounts {
            created: obj.get("created").and_then(Value::as_u64).unwrap_or(0),
            skipped: obj.get("skipped").and_then(Value::as_u64).unwrap_or(0),
            failed: obj.get("failed").and_then(Value::as_u64).unwrap_or(0),
        });
    }
    if let Some(imported) = obj.get("importedKeys").and_then(Value::as_array) {
        return Some(ToolImportOutcomeCounts {
            created: imported.len() as u64,
            skipped: 0,
            failed: 0,
        });
    }
    None
}

const TOOL_IMPORT_RUN_SELECT: &str = r#"
    SELECT r."_id", r."projectId", r."createdByUserId",
           u."name" AS "createdByUserName",
           r."source", r."region", r."apiKey", r."status",
           r."accountName", r."progress", r."snapshot", r."report",
           r."error", r."createdAt", r."completedAt"
    FROM "ToolImportRun" r
    LEFT JOIN "User" u ON u."_id" = r."createdByUserId" AND u."deletedAt" IS NULL
"#;

impl PgPlatformStore {
    fn tool_import_run_of(&self, row: &PgRow) -> Result<ToolImportRunRecord, sqlx::Error> {
        let source_raw: String = row.try_get("source")?;
        let status_raw: String = row.try_get("status")?;
        let transient_api_key = row
            .try_get::<Option<String>, _>("apiKey")?
            .map(|stored| self.decrypted(stored))
            .filter(|s| !s.is_empty());
        let progress = row
            .try_get::<Option<Value>, _>("progress")?
            .and_then(|v| serde_json::from_value::<ToolImportProgress>(v).ok());
        let report: Option<Value> = row.try_get("report")?;
        let counts = report.as_ref().and_then(derive_tool_import_counts);

        Ok(ToolImportRunRecord {
            id: id_text(row, "_id")?,
            project_id: id_text(row, "projectId")?,
            created_by_user_id: row
                .try_get::<Option<Uuid>, _>("createdByUserId")?
                .map(|u| u.to_string())
                .unwrap_or_default(),
            created_by_user_name: row
                .try_get::<Option<String>, _>("createdByUserName")?
                .filter(|s| !s.trim().is_empty()),
            source: ToolImportSource::parse(&source_raw).unwrap_or(ToolImportSource::PagerDuty),
            region: row.try_get("region")?,
            transient_api_key,
            status: parse_tool_import_status(&status_raw),
            account_name: row.try_get("accountName")?,
            progress,
            preview: row.try_get("snapshot")?,
            report,
            counts,
            error: row.try_get("error")?,
            created_at: row.try_get("createdAt")?,
            completed_at: row.try_get("completedAt")?,
        })
    }

    pub(crate) async fn pg_list_tool_import_runs(
        &self,
        project_id: &str,
        limit: usize,
    ) -> StoreResult<Vec<ToolImportRunRecord>> {
        let Some(project_uuid) = id_of(project_id) else {
            return Ok(Vec::new());
        };
        let limit_i64 = i64::try_from(limit).unwrap_or(100);
        let sql = format!(
            r#"{TOOL_IMPORT_RUN_SELECT}
               WHERE r."projectId" = $1 AND r."deletedAt" IS NULL
               ORDER BY r."createdAt" DESC, r."_id" DESC
               LIMIT $2"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_uuid)
            .bind(limit_i64)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?
            .iter()
            .map(|row| self.tool_import_run_of(row))
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)
    }

    pub(crate) async fn pg_get_tool_import_run(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> StoreResult<Option<ToolImportRunRecord>> {
        let (Some(project_uuid), Some(run_uuid)) = (id_of(project_id), id_of(run_id)) else {
            return Ok(None);
        };
        let sql = format!(
            r#"{TOOL_IMPORT_RUN_SELECT}
               WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(run_uuid)
            .bind(project_uuid)
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?
            .as_ref()
            .map(|row| self.tool_import_run_of(row))
            .transpose()
            .map_err(failed)
    }

    pub(crate) async fn pg_upsert_tool_import_run(
        &self,
        record: ToolImportRunRecord,
    ) -> StoreResult<()> {
        let (Some(run_uuid), Some(project_uuid)) = (id_of(&record.id), id_of(&record.project_id))
        else {
            return Err(failed(sqlx::Error::Protocol(
                "A tool import run's IDs must be UUIDs.".to_string(),
            )));
        };
        let created_by_uuid = id_of(&record.created_by_user_id);
        let encrypted_key = record
            .transient_api_key
            .as_deref()
            .filter(|k| !k.is_empty())
            .map(|k| self.encrypted(k));
        let region = record.region.as_deref().map(|r| truncate_chars(r, 100));
        let account_name = record
            .account_name
            .as_deref()
            .map(|a| truncate_chars(a, 100));
        let progress_json = record
            .progress
            .as_ref()
            .and_then(|p| serde_json::to_value(p).ok());

        sqlx::query(
            r#"INSERT INTO "ToolImportRun" (
                   "_id", "projectId", "source", "region", "status", "apiKey",
                   "accountName", "snapshot", "progress", "report", "error",
                   "createdByUserId", "completedAt", "version", "createdByActorType",
                   "createdAt", "updatedAt"
               )
               VALUES (
                   $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, 1, $14, $15, now()
               )
               ON CONFLICT ("_id") DO UPDATE SET
                   "source" = EXCLUDED."source",
                   "region" = EXCLUDED."region",
                   "status" = EXCLUDED."status",
                   "apiKey" = EXCLUDED."apiKey",
                   "accountName" = EXCLUDED."accountName",
                   "snapshot" = EXCLUDED."snapshot",
                   "progress" = EXCLUDED."progress",
                   "report" = EXCLUDED."report",
                   "error" = EXCLUDED."error",
                   "completedAt" = EXCLUDED."completedAt",
                   "deletedAt" = NULL,
                   "version" = "ToolImportRun"."version" + 1,
                   "updatedAt" = now()"#,
        )
        .bind(run_uuid)
        .bind(project_uuid)
        .bind(tool_import_source_to_db(record.source))
        .bind(region)
        .bind(tool_import_status_to_db(record.status))
        .bind(encrypted_key)
        .bind(account_name)
        .bind(&record.preview)
        .bind(&progress_json)
        .bind(&record.report)
        .bind(&record.error)
        .bind(created_by_uuid)
        .bind(record.completed_at)
        .bind(SYSTEM_ACTOR)
        .bind(record.created_at)
        .execute(self.pool())
        .await
        .map_err(failed)?;
        Ok(())
    }
}
