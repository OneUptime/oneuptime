//! PostgreSQL persistence for Data Sources, Dashboards, Calendar Feeds & On-Call Shifts,
//! and Short Links.

use crate::live_data_source::decrypt_custom_headers;
use crate::maintenance_calendar::{
    is_called_off, MaintenanceStateMeta, MaintenanceTimelineRow, TeamMaintenanceCalendarData,
    TeamMaintenanceCalendarEvent, MAINTENANCE_CALENDAR_MAX_EVENTS,
};
use crate::oncall_calendar_feed::{segments_from_materialized, ScheduleSegments, SegmentsFallback};
use crate::pg_files::DASHBOARD_IMAGES;
use crate::pg_store::{failed, id_of, id_text, PgPlatformStore, SYSTEM_ACTOR};
use crate::public_dashboard::extract_stored_promql_queries;
use crate::state::{
    CalendarFeedFacts, CalendarFeedKind, CalendarFeedRecord, CalendarFeedSchedule, DashboardRecord,
    DataSourceRecord, HashedSecret, ShortLinkRecord, StoreResult, UserShiftSchedule,
};
use crate::PlatformError;
use chrono::{DateTime, Utc};
use ou_db_pg::list_order::in_list_order;
use ou_db_pg::PlanType;
use ou_domain_incidents::pg::PgOnCallStore;
use ou_domain_incidents::policy_runs::shift_materializer::materialize_for_schedules;
use ou_security::page_ip_allowlist_entries;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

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
                          "pageTitle", "pageDescription", "theme", "ipWhitelist", "requireSignIn",
                          "requireSsoForLogin",
                          "dashboardViewConfig", "isPublicDashboard", "isArchived",
                          "enableMasterPassword", "masterPassword", "masterPasswordSalt",
                          "faviconFileId", "logoFileId", "darkThemeLogoFileId",
                          EXISTS (SELECT 1 FROM "Project" p
                                  WHERE p."_id" = "Dashboard"."projectId" AND p."isBlocked"
                          ) AS "isProjectBlocked"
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
                          d."pageTitle", d."pageDescription", d."theme", d."ipWhitelist",
                          d."requireSignIn", d."requireSsoForLogin",
                          d."dashboardViewConfig", d."isPublicDashboard", d."isArchived",
                          d."enableMasterPassword", d."masterPassword", d."masterPasswordSalt",
                          d."faviconFileId", d."logoFileId", d."darkThemeLogoFileId",
                          EXISTS (SELECT 1 FROM "Project" p
                                  WHERE p."_id" = d."projectId" AND p."isBlocked"
                          ) AS "isProjectBlocked"
                   FROM "Dashboard" d
                   WHERE d."deletedAt" IS NULL
                     AND d."_id" = (
                         SELECT dd."dashboardId" FROM "DashboardDomain" dd
                         JOIN "Domain" parent ON parent."_id" = dd."domainId"
                           AND parent."isVerified" = true AND parent."deletedAt" IS NULL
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
        let project_uuid: Uuid = row.try_get("projectId").map_err(failed)?;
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
        for (column, key) in DASHBOARD_IMAGES {
            if let Some(fid) = row.try_get::<Option<Uuid>, _>(column).map_err(failed)? {
                named.push((fid, key));
            }
        }
        let mut owned_ids: BTreeMap<&str, String> = BTreeMap::new();
        if !named.is_empty() {
            let file_ids: Vec<Uuid> = named.iter().map(|(fid, _)| *fid).collect();
            let owned: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "File"
                   WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(&file_ids)
            .bind(project_uuid)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
            named.retain(|(fid, _)| owned.contains(fid));
            owned_ids.extend(named.iter().map(|(fid, key)| (*key, fid.to_string())));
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
        let ip_whitelist = page_ip_allowlist_entries(
            row.try_get::<Option<&str>, _>("ipWhitelist")
                .map_err(failed)?
                .unwrap_or_default(),
        );

        let view_config: Value = row.try_get("dashboardViewConfig").map_err(failed)?;
        let stored_promql_queries = extract_stored_promql_queries(&view_config);

        Ok(Some(DashboardRecord {
            id: dash_uuid.to_string(),
            project_id: project_uuid.to_string(),
            name: row.try_get("name").map_err(failed)?,
            description: row
                .try_get::<Option<String>, _>("description")
                .map_err(failed)?
                .unwrap_or_default(),
            page_title: row
                .try_get::<Option<String>, _>("pageTitle")
                .map_err(failed)?
                .unwrap_or_default(),
            page_description: row
                .try_get::<Option<String>, _>("pageDescription")
                .map_err(failed)?
                .unwrap_or_default(),
            theme: row.try_get("theme").map_err(failed)?,
            custom_domain,
            is_public: row.try_get("isPublicDashboard").map_err(failed)?,
            is_archived: row.try_get("isArchived").map_err(failed)?,
            enable_master_password: enabled_pw,
            master_password,
            ip_whitelist,
            require_sign_in: row.try_get("requireSignIn").map_err(failed)?,
            require_sso_for_login: row.try_get("requireSsoForLogin").map_err(failed)?,
            is_project_blocked: row.try_get("isProjectBlocked").map_err(failed)?,
            favicon_file_id: owned_ids.remove("favicon"),
            logo_file_id: owned_ids.remove("logo"),
            dark_theme_logo_file_id: owned_ids.remove("dark-theme-logo"),
            stored_promql_queries,
            view_config,
            assets: BTreeMap::new(),
            asset_file_types: BTreeMap::new(),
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
                      ) AS "ownerIsProjectMember",
                      f."includeCoveringShifts",
                      false AS "includeCoverageGaps", 60 AS "minimumGapMinutes",
                      false AS "rotateWhenMemberLeaves"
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
                      true AS "ownerIsProjectMember", true AS "includeCoveringShifts",
                      f."includeCoverageGaps", f."minimumGapMinutes", f."rotateWhenMemberLeaves"
               FROM "OnCallDutyPolicyScheduleCalendarFeed" f
               LEFT JOIN "OnCallDutyPolicySchedule" s
                 ON s."_id" = f."onCallDutyPolicyScheduleId" AND s."projectId" = f."projectId"
                AND s."deletedAt" IS NULL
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
                      true AS "ownerIsProjectMember", true AS "includeCoveringShifts",
                      f."includeCoverageGaps", f."minimumGapMinutes", f."rotateWhenMemberLeaves"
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
                      true AS "ownerIsProjectMember", true AS "includeCoveringShifts",
                      false AS "includeCoverageGaps", 60 AS "minimumGapMinutes",
                      false AS "rotateWhenMemberLeaves"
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
        include_covering_shifts: row.try_get("includeCoveringShifts")?,
        include_coverage_gaps: row.try_get("includeCoverageGaps")?,
        minimum_gap_minutes: i64::from(row.try_get::<i32, _>("minimumGapMinutes")?),
        rotate_when_member_leaves: row.try_get("rotateWhenMemberLeaves")?,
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
                let written = sqlx::query(
                    r#"INSERT INTO "OnCallDutyPolicyScheduleCalendarFeed" (
                           "_id", "projectId", "onCallDutyPolicyScheduleId", "tokenHash", "token",
                           "previousTokenHash", "previousTokenExpiresAt", "tokenHint",
                           "isEnabled", "pastDays", "futureDays", "rotatedAt",
                           "lastFetchedAt", "lastFetchedClient", "fetchCount",
                           "lastRenderTruncated", "version", "createdByActorType",
                           "createdAt", "updatedAt"
                       )
                       SELECT $1, s."projectId", s."_id", $4, $5, $6, $7, $8, $9, $10, $11, $12,
                              $13, $14, $15, $16, 1, $17, now(), now()
                       FROM "OnCallDutyPolicySchedule" s
                       WHERE s."_id" = $3 AND s."projectId" = $2 AND s."deletedAt" IS NULL
                       ON CONFLICT ("onCallDutyPolicyScheduleId") DO UPDATE SET
                           "projectId" = EXCLUDED."projectId",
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
                if written.rows_affected() == 0 {
                    return Err(PlatformError::NotFound(
                        "On-call schedule not found.".to_string(),
                    ));
                }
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

    /// `recordFetch`'s `updateOneById`: the fetch's columns alone, and the row's version and
    /// update time, as TypeORM moves them on with any update.
    pub(crate) async fn pg_record_calendar_feed_fetch(
        &self,
        fetched: &CalendarFeedRecord,
    ) -> StoreResult<()> {
        let Some(feed_uuid) = id_of(&fetched.id) else {
            return Ok(());
        };
        let client = fetched
            .last_fetched_client
            .as_deref()
            .map(|s| truncate_chars(s, 100));
        let fetch_i32 = i32::try_from(fetched.fetch_count).unwrap_or(i32::MAX);
        let sql = match fetched.kind {
            CalendarFeedKind::OnCallUser => {
                r#"UPDATE "UserOnCallCalendarFeed" SET "lastFetchedAt" = $2,
                       "lastFetchedClient" = $3, "fetchCount" = $4, "lastRenderTruncated" = $5,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
            CalendarFeedKind::OnCallSchedule => {
                r#"UPDATE "OnCallDutyPolicyScheduleCalendarFeed" SET "lastFetchedAt" = $2,
                       "lastFetchedClient" = $3, "fetchCount" = $4, "lastRenderTruncated" = $5,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
            CalendarFeedKind::OnCallProject => {
                r#"UPDATE "ProjectOnCallCalendarFeed" SET "lastFetchedAt" = $2,
                       "lastFetchedClient" = $3, "fetchCount" = $4, "lastRenderTruncated" = $5,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
            // ScheduledMaintenanceCalendarFeed has no lastRenderTruncated column.
            CalendarFeedKind::ScheduledMaintenanceProject => {
                r#"UPDATE "ScheduledMaintenanceCalendarFeed" SET "lastFetchedAt" = $2,
                       "lastFetchedClient" = $3, "fetchCount" = $4,
                       "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
        };
        let mut query = sqlx::query(sql)
            .bind(feed_uuid)
            .bind(fetched.last_fetched_at)
            .bind(client)
            .bind(fetch_i32);
        if fetched.kind != CalendarFeedKind::ScheduledMaintenanceProject {
            query = query.bind(fetched.last_render_truncated);
        }
        query.execute(self.pool()).await.map_err(failed)?;
        Ok(())
    }

    /// `ProjectMembership.getMemberProjectIds`: the projects of the person's accepted
    /// memberships that are not deleted, each once.
    pub(crate) async fn pg_list_member_project_ids(
        &self,
        user_id: &str,
    ) -> StoreResult<Vec<String>> {
        let Some(user_uuid) = id_of(user_id) else {
            return Ok(Vec::new());
        };
        let rows: Vec<(Uuid,)> = sqlx::query_as(
            r#"SELECT DISTINCT "projectId" FROM "TeamMember"
               WHERE "userId" = $1 AND "hasAcceptedInvitation" = true
                 AND "deletedAt" IS NULL AND "projectId" IS NOT NULL
               ORDER BY "projectId""#,
        )
        .bind(user_uuid)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        Ok(rows.into_iter().map(|(id,)| id.to_string()).collect())
    }

    /// `getCandidateScheduleIdsForUser` over `project_ids`, with the shifts the person covers
    /// for, then `loadSchedules`: the schedules of those projects whose layers have them or
    /// someone they cover for through an override overlapping the window, each with its
    /// project's name.
    pub(crate) async fn pg_list_user_shift_schedules(
        &self,
        user_id: &str,
        project_ids: &[String],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<Vec<UserShiftSchedule>> {
        let Some(user_uuid) = id_of(user_id) else {
            return Ok(Vec::new());
        };
        let projects: Vec<Uuid> = project_ids.iter().filter_map(|id| id_of(id)).collect();
        if projects.is_empty() {
            return Ok(Vec::new());
        }
        type ScheduleRow = (
            Uuid,
            Uuid,
            Option<String>,
            i32,
            Option<String>,
            Option<String>,
        );
        let rows: Vec<ScheduleRow> = sqlx::query_as(
            r#"SELECT s."_id", s."projectId", p."name", s."shiftConfigVersion", s."name",
                      s."timezone"
               FROM "OnCallDutyPolicySchedule" s
               LEFT JOIN "Project" p ON p."_id" = s."projectId" AND p."deletedAt" IS NULL
               WHERE s."projectId" = ANY($2) AND s."deletedAt" IS NULL
                 AND s."_id" IN (
                     SELECT lu."onCallDutyPolicyScheduleId"
                     FROM "OnCallDutyPolicyScheduleLayerUser" lu
                     WHERE lu."userId" = $1 AND lu."projectId" = ANY($2)
                       AND lu."deletedAt" IS NULL
                     UNION
                     SELECT lu."onCallDutyPolicyScheduleId"
                     FROM "OnCallDutyPolicyUserOverride" o
                     JOIN "OnCallDutyPolicyScheduleLayerUser" lu
                       ON lu."userId" = o."overrideUserId"
                      AND lu."projectId" = o."projectId"
                      AND (o."onCallDutyPolicyScheduleId" IS NULL
                           OR o."onCallDutyPolicyScheduleId" = lu."onCallDutyPolicyScheduleId")
                      AND lu."deletedAt" IS NULL
                     WHERE o."routeAlertsToUserId" = $1 AND o."projectId" = ANY($2)
                       AND o."deletedAt" IS NULL
                       AND o."startsAt" <= $4 AND o."endsAt" >= $3
                 )
               ORDER BY s."projectId", s."_id""#,
        )
        .bind(user_uuid)
        .bind(&projects)
        .bind(window_start)
        .bind(window_end)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        Ok(rows
            .into_iter()
            .map(
                |(id, project_id, project_name, version, name, timezone)| UserShiftSchedule {
                    project_id: project_id.to_string(),
                    project_name: project_name.filter(|name| !name.is_empty()),
                    schedule: CalendarFeedSchedule {
                        id: id.to_string(),
                        shift_config_version: i64::from(version),
                        name: name.unwrap_or_default(),
                        timezone: timezone.filter(|zone| !zone.is_empty()),
                    },
                },
            )
            .collect())
    }

    /// `resolveContext`'s reads: the owner (and their zone), the project (and its name), the
    /// schedule a `?schedule=` names, and the feed's schedules, each with its version.
    pub(crate) async fn pg_read_calendar_feed_facts(
        &self,
        feed: &CalendarFeedRecord,
        schedule_filter: Option<&str>,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<CalendarFeedFacts> {
        let mut facts = CalendarFeedFacts::default();
        let Some(project_uuid) = id_of(&feed.project_id) else {
            return Ok(facts);
        };
        let project: Option<(Option<String>,)> = sqlx::query_as(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        facts.project_exists = project.is_some();
        facts.project_name = project
            .and_then(|(name,)| name)
            .filter(|name| !name.is_empty());
        // A filter that names no schedule leaves nothing to show.
        let filter_uuid = match schedule_filter {
            Some(filter) => match id_of(filter) {
                Some(uuid) => Some(uuid),
                None => return Ok(facts),
            },
            None => None,
        };
        type ScheduleRow = (Uuid, i32, Option<String>, Option<String>);
        let rows: Vec<ScheduleRow> = match feed.kind {
            CalendarFeedKind::ScheduledMaintenanceProject => Vec::new(),
            // `getCandidateScheduleIdsForUser`: the schedules whose layers have the owner,
            // and, unless the feed leaves them out, those whose layers have someone the owner
            // covers for through an override overlapping the feed's window - of one on a schedule,
            // that schedule alone.
            CalendarFeedKind::OnCallUser => {
                let Some(user_uuid) = feed.user_id.as_deref().and_then(id_of) else {
                    return Ok(facts);
                };
                let owner: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                    r#"SELECT "timezone", "clockFormat" FROM "User"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(user_uuid)
                .fetch_optional(self.pool())
                .await
                .map_err(failed)?;
                facts.owner_exists = owner.is_some();
                let (timezone, clock_format) = owner.unwrap_or_default();
                facts.owner_timezone = timezone.filter(|zone| !zone.is_empty());
                facts.owner_clock_format = clock_format;
                if let Some(filter) = filter_uuid {
                    // Only a schedule of the feed's own project is ever named.
                    let named: Option<(Option<String>,)> = sqlx::query_as(
                        r#"SELECT "name" FROM "OnCallDutyPolicySchedule"
                           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                    )
                    .bind(filter)
                    .bind(project_uuid)
                    .fetch_optional(self.pool())
                    .await
                    .map_err(failed)?;
                    facts.filter_schedule_name = named.map(|(name,)| name.unwrap_or_default());
                }
                sqlx::query_as(
                    r#"SELECT s."_id", s."shiftConfigVersion", s."name", s."timezone"
                       FROM "OnCallDutyPolicySchedule" s
                       WHERE s."projectId" = $1 AND s."deletedAt" IS NULL
                         AND ($3::uuid IS NULL OR s."_id" = $3)
                         AND s."_id" IN (
                             SELECT lu."onCallDutyPolicyScheduleId"
                             FROM "OnCallDutyPolicyScheduleLayerUser" lu
                             WHERE lu."userId" = $2 AND lu."projectId" = $1
                               AND lu."deletedAt" IS NULL
                             UNION
                             SELECT lu."onCallDutyPolicyScheduleId"
                             FROM "OnCallDutyPolicyUserOverride" o
                             JOIN "OnCallDutyPolicyScheduleLayerUser" lu
                               ON lu."userId" = o."overrideUserId"
                              AND lu."projectId" = o."projectId"
                              AND (o."onCallDutyPolicyScheduleId" IS NULL
                                   OR o."onCallDutyPolicyScheduleId" = lu."onCallDutyPolicyScheduleId")
                              AND lu."deletedAt" IS NULL
                             WHERE $4 AND o."routeAlertsToUserId" = $2
                               AND o."projectId" = $1 AND o."deletedAt" IS NULL
                               AND o."startsAt" <= $6 AND o."endsAt" >= $5
                         )
                       ORDER BY s."_id""#,
                )
                .bind(project_uuid)
                .bind(user_uuid)
                .bind(filter_uuid)
                .bind(feed.include_covering_shifts)
                .bind(window_start)
                .bind(window_end)
                .fetch_all(self.pool())
                .await
                .map_err(failed)?
            }
            CalendarFeedKind::OnCallSchedule => {
                let Some(schedule_uuid) = feed.schedule_id.as_deref().and_then(id_of) else {
                    return Ok(facts);
                };
                sqlx::query_as(
                    r#"SELECT s."_id", s."shiftConfigVersion", s."name", s."timezone"
                       FROM "OnCallDutyPolicySchedule" s
                       WHERE s."_id" = $1 AND s."projectId" = $2 AND s."deletedAt" IS NULL"#,
                )
                .bind(schedule_uuid)
                .bind(project_uuid)
                .fetch_all(self.pool())
                .await
                .map_err(failed)?
            }
            // Every schedule of the project, by name, as many as Node read (`LIMIT_PER_PROJECT`).
            CalendarFeedKind::OnCallProject => sqlx::query_as(
                r#"SELECT s."_id", s."shiftConfigVersion", s."name", s."timezone"
                   FROM "OnCallDutyPolicySchedule" s
                   WHERE s."projectId" = $1 AND s."deletedAt" IS NULL
                   ORDER BY s."name" ASC, s."_id" ASC
                   LIMIT 10000"#,
            )
            .bind(project_uuid)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?,
        };
        facts.schedules = rows
            .into_iter()
            .map(|(id, version, name, timezone)| CalendarFeedSchedule {
                id: id.to_string(),
                shift_config_version: i64::from(version),
                name: name.unwrap_or_default(),
                timezone: timezone.filter(|zone| !zone.is_empty()),
            })
            .collect();
        Ok(facts)
    }

    /// `renderScheduleSegments`: every schedule in one pass of the shift materializer, over
    /// this store's database, then split back into one entry per schedule.
    pub(crate) async fn pg_materialize_calendar_schedules(
        &self,
        project_id: &str,
        schedules: &[CalendarFeedSchedule],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> StoreResult<Vec<ScheduleSegments>> {
        let ids: Vec<Uuid> = schedules
            .iter()
            .filter_map(|schedule| id_of(&schedule.id))
            .collect();
        let (secret, previous) = self.encryption_secrets();
        let oncall = PgOnCallStore::for_server(
            self.pool().clone(),
            secret,
            previous.map(str::to_string),
            self.milestones(),
        );
        let materialized = materialize_for_schedules(
            self.pool(),
            &oncall,
            &ids,
            window_start,
            window_end,
        )
        .await
        .map_err(|err| {
            tracing::warn!(%err, "an on-call calendar feed's schedules could not be worked out");
            PlatformError::Internal(err.to_string())
        })?;
        let fallbacks: Vec<SegmentsFallback<'_>> = schedules
            .iter()
            .map(|schedule| SegmentsFallback {
                id: &schedule.id,
                name: &schedule.name,
                timezone: schedule.timezone.as_deref(),
                project_id,
                shift_config_version: schedule.shift_config_version,
            })
            .collect();
        Ok(segments_from_materialized(
            &materialized,
            &fallbacks,
            window_start,
            window_end,
            now,
        ))
    }

    /// Reads the project's name for maintenance calendar headers (`TeamMaintenanceCalendar.getProjectName`).
    pub(crate) async fn pg_read_project_name(
        &self,
        project_id: &str,
    ) -> StoreResult<Option<String>> {
        let Some(project_uuid) = id_of(project_id) else {
            return Ok(None);
        };
        let project: Option<(Option<String>,)> = sqlx::query_as(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        Ok(project
            .and_then(|(name,)| name)
            .filter(|name| !name.is_empty()))
    }

    /// Reads the project's team maintenance calendar in Node's three-query pattern
    /// (`TeamMaintenanceCalendar.readEvents` + `findCalledOffEvents`):
    /// 1. Overlapping events with current state, monitors, status pages, and labels (up to 1001).
    /// 2. The project's `ScheduledMaintenanceState` rows (only when events are non-empty).
    /// 3. `ScheduledMaintenanceStateTimeline` rows for the events currently in phase `Over`.
    pub(crate) async fn pg_read_team_maintenance_calendar(
        &self,
        project_id: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<TeamMaintenanceCalendarData> {
        let project_name = self
            .pg_read_project_name(project_id)
            .await?
            .unwrap_or_default();
        let Some(project_uuid) = id_of(project_id) else {
            return Ok(TeamMaintenanceCalendarData {
                project_name,
                events: Vec::new(),
                is_truncated: false,
            });
        };

        let fetch_limit = i64::try_from(MAINTENANCE_CALENDAR_MAX_EVENTS + 1).unwrap_or(1001);
        let rows = sqlx::query(
            r#"SELECT
                   sm."_id",
                   sm."title",
                   sm."description",
                   sm."startsAt",
                   sm."endsAt",
                   sm."createdAt",
                   sm."updatedAt",
                   sm."version",
                   sm."currentScheduledMaintenanceStateId",
                   st."name" AS "stateName",
                   st."order" AS "stateOrder",
                   st."isScheduledState",
                   st."isOngoingState",
                   st."isEndedState",
                   st."isResolvedState",
                   COALESCE(
                       ARRAY(
                           SELECT m."name"
                           FROM "ScheduledMaintenanceMonitor" smm
                           JOIN "Monitor" m ON m."_id" = smm."monitorId" AND m."deletedAt" IS NULL
                           WHERE smm."scheduledMaintenanceId" = sm."_id"
                           ORDER BY m."name" ASC, m."_id" ASC
                       ),
                       ARRAY[]::text[]
                   ) AS "monitorNames",
                   COALESCE(
                       ARRAY(
                           SELECT sp."name"
                           FROM "ScheduledMaintenanceStatusPage" smsp
                           JOIN "StatusPage" sp ON sp."_id" = smsp."statusPageId" AND sp."deletedAt" IS NULL
                           WHERE smsp."scheduledMaintenanceId" = sm."_id"
                           ORDER BY sp."name" ASC, sp."_id" ASC
                       ),
                       ARRAY[]::text[]
                   ) AS "statusPageNames",
                   COALESCE(
                       ARRAY(
                           SELECT l."name"
                           FROM "ScheduledMaintenanceLabel" sml
                           JOIN "Label" l ON l."_id" = sml."labelId" AND l."deletedAt" IS NULL
                           WHERE sml."scheduledMaintenanceId" = sm."_id"
                       ),
                       ARRAY[]::text[]
                   ) AS "labelNames"
               FROM "ScheduledMaintenance" sm
               LEFT JOIN "ScheduledMaintenanceState" st
                 ON st."_id" = sm."currentScheduledMaintenanceStateId" AND st."deletedAt" IS NULL
               WHERE sm."projectId" = $1
                 AND sm."deletedAt" IS NULL
                 AND sm."startsAt" <= $3
                 AND sm."endsAt" >= $2
               ORDER BY sm."startsAt" ASC, sm."_id" ASC
               LIMIT $4"#,
        )
        .bind(project_uuid)
        .bind(window_start)
        .bind(window_end)
        .bind(fetch_limit)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let is_truncated = rows.len() > MAINTENANCE_CALENDAR_MAX_EVENTS;
        let rows: Vec<PgRow> = rows
            .into_iter()
            .take(MAINTENANCE_CALENDAR_MAX_EVENTS)
            .collect();
        if rows.is_empty() {
            return Ok(TeamMaintenanceCalendarData {
                project_name,
                events: Vec::new(),
                is_truncated: false,
            });
        }

        let state_rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "name", "order", "isScheduledState", "isOngoingState",
                      "isEndedState", "isResolvedState"
               FROM "ScheduledMaintenanceState"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY {}"#,
            in_list_order("ScheduledMaintenanceState")
        )))
        .bind(project_uuid)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut states: Vec<MaintenanceStateMeta> = Vec::with_capacity(state_rows.len());
        for srow in state_rows {
            states.push(MaintenanceStateMeta {
                id: id_text(&srow, "_id").map_err(failed)?,
                name: srow.try_get("name").map_err(failed)?,
                order: Some(i32::from(srow.try_get::<i16, _>("order").map_err(failed)?)),
                is_scheduled_state: srow.try_get("isScheduledState").map_err(failed)?,
                is_ongoing_state: srow.try_get("isOngoingState").map_err(failed)?,
                is_ended_state: srow.try_get("isEndedState").map_err(failed)?,
                is_resolved_state: srow.try_get("isResolvedState").map_err(failed)?,
            });
        }

        struct RawEvent {
            uuid: Uuid,
            id: String,
            title: String,
            description: Option<String>,
            starts_at: DateTime<Utc>,
            ends_at: DateTime<Utc>,
            created_at: DateTime<Utc>,
            updated_at: DateTime<Utc>,
            version: i32,
            current_state: Option<MaintenanceStateMeta>,
            monitors: Vec<String>,
            status_pages: Vec<String>,
            labels: Vec<String>,
        }

        let mut raw_events: Vec<RawEvent> = Vec::with_capacity(rows.len());
        let mut over_ids: Vec<Uuid> = Vec::new();
        for row in rows {
            let uuid: Uuid = row.try_get("_id").map_err(failed)?;
            let state_id: Uuid = row
                .try_get("currentScheduledMaintenanceStateId")
                .map_err(failed)?;
            let state_name: Option<String> = row.try_get("stateName").map_err(failed)?;
            let current_state = match state_name {
                Some(name) => Some(MaintenanceStateMeta {
                    id: state_id.to_string(),
                    name,
                    order: row
                        .try_get::<Option<i16>, _>("stateOrder")
                        .map_err(failed)?
                        .map(i32::from),
                    is_scheduled_state: row
                        .try_get::<Option<bool>, _>("isScheduledState")
                        .map_err(failed)?
                        .unwrap_or(false),
                    is_ongoing_state: row
                        .try_get::<Option<bool>, _>("isOngoingState")
                        .map_err(failed)?
                        .unwrap_or(false),
                    is_ended_state: row
                        .try_get::<Option<bool>, _>("isEndedState")
                        .map_err(failed)?
                        .unwrap_or(false),
                    is_resolved_state: row
                        .try_get::<Option<bool>, _>("isResolvedState")
                        .map_err(failed)?
                        .unwrap_or(false),
                }),
                None => None,
            };
            if is_called_off(&states, current_state.as_ref(), &[]) {
                over_ids.push(uuid);
            }
            raw_events.push(RawEvent {
                uuid,
                id: uuid.to_string(),
                title: row.try_get("title").map_err(failed)?,
                description: row.try_get("description").map_err(failed)?,
                starts_at: row.try_get("startsAt").map_err(failed)?,
                ends_at: row.try_get("endsAt").map_err(failed)?,
                created_at: row.try_get("createdAt").map_err(failed)?,
                updated_at: row.try_get("updatedAt").map_err(failed)?,
                version: row.try_get("version").map_err(failed)?,
                current_state,
                monitors: row.try_get("monitorNames").map_err(failed)?,
                status_pages: row.try_get("statusPageNames").map_err(failed)?,
                labels: row.try_get("labelNames").map_err(failed)?,
            });
        }

        let mut timelines: HashMap<Uuid, Vec<MaintenanceTimelineRow>> = HashMap::new();
        if !over_ids.is_empty() {
            let timeline_rows = sqlx::query(
                r#"SELECT "scheduledMaintenanceId", "scheduledMaintenanceStateId", "startsAt"
                   FROM "ScheduledMaintenanceStateTimeline"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND "scheduledMaintenanceId" = ANY($2)
                     AND "startsAt" IS NOT NULL
                   ORDER BY "startsAt" ASC"#,
            )
            .bind(project_uuid)
            .bind(&over_ids)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;

            for trow in timeline_rows {
                let event_uuid: Uuid = trow.try_get("scheduledMaintenanceId").map_err(failed)?;
                let state_uuid: Uuid = trow
                    .try_get("scheduledMaintenanceStateId")
                    .map_err(failed)?;
                let starts_at: Option<DateTime<Utc>> = trow.try_get("startsAt").map_err(failed)?;
                timelines
                    .entry(event_uuid)
                    .or_default()
                    .push(MaintenanceTimelineRow {
                        state_id: state_uuid.to_string(),
                        starts_at,
                    });
            }
        }

        let events: Vec<TeamMaintenanceCalendarEvent> = raw_events
            .into_iter()
            .map(|raw| {
                let timeline = timelines.get(&raw.uuid).map(Vec::as_slice).unwrap_or(&[]);
                let called_off = is_called_off(&states, raw.current_state.as_ref(), timeline);
                TeamMaintenanceCalendarEvent {
                    id: raw.id,
                    title: raw.title,
                    description: raw.description,
                    starts_at: raw.starts_at,
                    ends_at: Some(raw.ends_at),
                    state_name: raw.current_state.map(|s| s.name),
                    is_called_off: called_off,
                    created_at: Some(raw.created_at),
                    updated_at: Some(raw.updated_at),
                    version: Some(i64::from(raw.version)),
                    monitors: raw.monitors,
                    status_pages: raw.status_pages,
                    labels: raw.labels,
                }
            })
            .collect();

        Ok(TeamMaintenanceCalendarData {
            project_name,
            events,
            is_truncated,
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::PlatformConfig;
    use chrono::Duration;
    use serde_json::json;

    fn sample_feed(
        kind: CalendarFeedKind,
        project_id: Uuid,
        user_id: Option<Uuid>,
        schedule_id: Option<Uuid>,
        token_hash: &str,
    ) -> CalendarFeedRecord {
        let now = Utc::now();
        CalendarFeedRecord {
            id: Uuid::new_v4().to_string(),
            kind,
            project_id: project_id.to_string(),
            user_id: user_id.map(|u| u.to_string()),
            schedule_id: schedule_id.map(|s| s.to_string()),
            calendar_name: "Test Calendar".to_string(),
            is_enabled: true,
            plan_enabled: true,
            owner_is_project_member: true,
            include_covering_shifts: true,
            include_coverage_gaps: true,
            minimum_gap_minutes: 60,
            rotate_when_member_leaves: false,
            encrypted_token: "enc-tok".to_string(),
            token_hash: token_hash.to_string(),
            token_hint: "hint".to_string(),
            rotated_at: now,
            previous_token_hash: Some(format!("prev-{token_hash}")),
            previous_token_expires_at: Some(now + Duration::hours(1)),
            past_days: 2,
            future_days: 30,
            refresh_interval: "PT1H".to_string(),
            last_modified: now,
            fetch_count: 1,
            last_fetched_at: Some(now),
            last_fetched_client: Some("Apple Calendar".to_string()),
            last_render_truncated: false,
        }
    }

    async fn seed_project_and_user(
        pool: &sqlx::PgPool,
        project_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), Box<dyn std::error::Error>> {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'PgOps Project', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("pgops-{}", project_id.simple()))
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug", "timezone", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'UTC', NOW(), NOW())"#,
        )
        .bind(user_id)
        .bind(format!("user-{}@example.com", user_id.simple()))
        .bind(format!("u-{}", user_id.simple()))
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, true, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn exercise_data_sources_and_dashboards(
        pool: &sqlx::PgPool,
        store: &PgPlatformStore,
        project_id: Uuid,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let domain_id = Uuid::new_v4();
        let dashboard_id = Uuid::new_v4();
        let favicon_id = Uuid::new_v4();
        let logo_id = Uuid::new_v4();

        assert!(store.pg_get_data_source("bad", "bad").await?.is_none());
        assert!(store
            .pg_get_data_source(&project_id.to_string(), &Uuid::new_v4().to_string())
            .await?
            .is_none());

        for (idx, (url, host, port)) in [
            (Some("https://prom.example.com"), None, None),
            (None, Some("db.example.com"), Some(5432i32)),
            (None, Some("db-only.example.com"), None),
            (None, None, None),
        ]
        .into_iter()
        .enumerate()
        {
            let ds_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "DataSource"
                     ("_id", "version", "projectId", "name", "slug", "dataSourceType",
                      "url", "databaseHost", "databasePort", "databaseName",
                      "username", "password", "apiToken", "customHeaders", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, 'PostgreSQL', $5, $6, $7, 'app', 'u', 'p', 't', $8, NOW(), NOW())"#,
            )
            .bind(ds_id)
            .bind(project_id)
            .bind(format!("DS {idx}"))
            .bind(format!("ds-{idx}-{}", ds_id.simple()))
            .bind(url)
            .bind(host)
            .bind(port)
            .bind(json!({"X-Env": "test"}))
            .execute(pool)
            .await?;
            let ds = store
                .pg_get_data_source(&project_id.to_string(), &ds_id.to_string())
                .await?
                .ok_or("expected data source")?;
            assert_eq!(
                ds.custom_headers.get("X-Env").map(String::as_str),
                Some("test")
            );
            if idx == 1 {
                assert_eq!(ds.endpoint, "db.example.com:5432");
            } else if idx == 2 {
                assert_eq!(ds.endpoint, "db-only.example.com");
            } else if idx == 3 {
                assert!(ds.endpoint.is_empty());
            }
        }

        assert!(store.pg_find_dashboard("   ").await?.is_none());
        assert!(store
            .pg_find_dashboard(&Uuid::new_v4().to_string())
            .await?
            .is_none());

        sqlx::query(
            r#"INSERT INTO "File" ("_id", "version", "projectId", "name", "slug", "fileType", "file", "isPublic", "createdAt", "updatedAt")
               VALUES
                 ($1, 1, $3, 'fav.ico', $4, 'image/x-icon', E'\\x0001', true, NOW(), NOW()),
                 ($2, 1, $3, 'logo.png', $5, 'image/png', E'\\x8950', true, NOW(), NOW())"#,
        )
        .bind(favicon_id)
        .bind(logo_id)
        .bind(project_id)
        .bind(format!("fav-{}", favicon_id.simple()))
        .bind(format!("logo-{}", logo_id.simple()))
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Dashboard"
                 ("_id", "version", "projectId", "name", "slug", "dashboardViewConfig",
                  "isPublicDashboard", "enableMasterPassword", "masterPassword", "masterPasswordSalt",
                  "faviconFileId", "logoFileId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Ops Dash', $3, $4, true, true, 'hash-1', 'salt-1', $5, $6, NOW(), NOW())"#,
        )
        .bind(dashboard_id)
        .bind(project_id)
        .bind(format!("dash-{}", dashboard_id.simple()))
        .bind(json!({"_type": "DashboardViewConfig", "components": []}))
        .bind(favicon_id)
        .bind(logo_id)
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Domain"
                 ("_id", "version", "projectId", "domain", "slug", "domainVerificationText", "isVerified", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'example.com', $3, 'verify-txt', true, NOW(), NOW())"#,
        )
        .bind(domain_id)
        .bind(project_id)
        .bind(format!("dom-{}", domain_id.simple()))
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "DashboardDomain"
                 ("_id", "version", "projectId", "domainId", "dashboardId", "subdomain", "fullDomain", "cnameVerificationToken", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'dash', 'dash.example.com', 'cname-tok', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(domain_id)
        .bind(dashboard_id)
        .execute(pool)
        .await?;

        let by_id = store
            .pg_find_dashboard(&dashboard_id.to_string())
            .await?
            .ok_or("expected dashboard by id")?;
        assert_eq!(
            by_id.favicon_file_id.as_deref(),
            Some(favicon_id.to_string().as_str())
        );
        assert_eq!(
            by_id.logo_file_id.as_deref(),
            Some(logo_id.to_string().as_str())
        );
        assert!(by_id.master_password.is_some());

        let by_domain = store
            .pg_find_dashboard("dash.example.com:443.")
            .await?
            .ok_or("expected dashboard by custom domain")?;
        assert_eq!(by_domain.custom_domain.as_deref(), Some("dash.example.com"));

        store
            .pg_update_dashboard_master_password(
                "not-a-uuid",
                HashedSecret {
                    hash: "h".to_string(),
                    salt: None,
                },
            )
            .await?;
        store
            .pg_update_dashboard_master_password(
                &dashboard_id.to_string(),
                HashedSecret {
                    hash: "hash-2".to_string(),
                    salt: Some("salt-2".to_string()),
                },
            )
            .await?;
        Ok(())
    }

    async fn exercise_calendar_feeds_and_shifts(
        pool: &sqlx::PgPool,
        store: &PgPlatformStore,
        project_id: Uuid,
        user_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let schedule_id = Uuid::new_v4();
        let layer_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicySchedule"
                 ("_id", "version", "projectId", "name", "slug", "timezone", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Primary', $3, 'UTC', NOW(), NOW())"#,
        )
        .bind(schedule_id)
        .bind(project_id)
        .bind(format!("sched-{}", schedule_id.simple()))
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayer"
                 ("_id", "version", "projectId", "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Layer 1', 1, $4, $4, NOW(), NOW())"#,
        )
        .bind(layer_id)
        .bind(project_id)
        .bind(schedule_id)
        .bind(now - Duration::days(1))
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser"
                 ("_id", "version", "projectId", "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "order", "userId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 1, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(schedule_id)
        .bind(layer_id)
        .bind(user_id)
        .execute(pool)
        .await?;

        let mut bad_feed =
            sample_feed(CalendarFeedKind::OnCallProject, project_id, None, None, "t");
        bad_feed.id = "not-uuid".to_string();
        assert!(store.pg_upsert_calendar_feed(bad_feed).await.is_err());
        assert!(store
            .pg_upsert_calendar_feed(sample_feed(
                CalendarFeedKind::OnCallUser,
                project_id,
                None,
                None,
                "t2"
            ))
            .await
            .is_err());
        assert!(store
            .pg_upsert_calendar_feed(sample_feed(
                CalendarFeedKind::OnCallSchedule,
                project_id,
                None,
                None,
                "t3"
            ))
            .await
            .is_err());

        assert!(store
            .pg_find_calendar_feed_by_scope(CalendarFeedKind::OnCallProject, "bad", None, None)
            .await?
            .is_none());
        assert!(store
            .pg_find_calendar_feed_by_scope(
                CalendarFeedKind::OnCallUser,
                &project_id.to_string(),
                Some("bad-user"),
                None
            )
            .await?
            .is_none());
        assert!(store
            .pg_find_calendar_feed_by_scope(
                CalendarFeedKind::OnCallSchedule,
                &project_id.to_string(),
                None,
                Some("bad-sched")
            )
            .await?
            .is_none());

        let feeds = [
            sample_feed(
                CalendarFeedKind::OnCallUser,
                project_id,
                Some(user_id),
                None,
                "hash-user",
            ),
            sample_feed(
                CalendarFeedKind::OnCallSchedule,
                project_id,
                None,
                Some(schedule_id),
                "hash-sched",
            ),
            sample_feed(
                CalendarFeedKind::OnCallProject,
                project_id,
                None,
                None,
                "hash-proj",
            ),
            sample_feed(
                CalendarFeedKind::ScheduledMaintenanceProject,
                project_id,
                None,
                None,
                "hash-maint",
            ),
        ];

        let mut bad_fetch = feeds[0].clone();
        bad_fetch.id = "not-uuid".to_string();
        store.pg_record_calendar_feed_fetch(&bad_fetch).await?;

        for feed in &feeds {
            store.pg_upsert_calendar_feed(feed.clone()).await?;
            let found_scope = store
                .pg_find_calendar_feed_by_scope(
                    feed.kind,
                    &feed.project_id,
                    feed.user_id.as_deref(),
                    feed.schedule_id.as_deref(),
                )
                .await?
                .ok_or("expected calendar feed by scope")?;
            assert_eq!(found_scope.token_hash, feed.token_hash);

            let (found_prev, matched_prev) = store
                .pg_find_calendar_feed_by_token_hash(
                    feed.kind,
                    feed.previous_token_hash.as_deref().ok_or("prev hash")?,
                )
                .await?
                .ok_or("expected feed by previous hash")?;
            assert!(matched_prev);
            assert_eq!(found_prev.id, found_scope.id);

            let mut updated = found_scope.clone();
            updated.fetch_count += 1;
            store.pg_record_calendar_feed_fetch(&updated).await?;

            let facts = store
                .pg_read_calendar_feed_facts(
                    feed,
                    (feed.kind == CalendarFeedKind::OnCallUser)
                        .then_some(schedule_id.to_string())
                        .as_deref(),
                    now - Duration::days(1),
                    now + Duration::days(7),
                )
                .await?;
            assert!(facts.project_exists);
        }

        let mut bad_proj_feed = feeds[0].clone();
        bad_proj_feed.project_id = "bad".to_string();
        assert!(
            !store
                .pg_read_calendar_feed_facts(&bad_proj_feed, None, now, now + Duration::days(1))
                .await?
                .project_exists
        );
        let filtered_bad = store
            .pg_read_calendar_feed_facts(&feeds[0], Some("bad-sched"), now, now + Duration::days(1))
            .await?;
        assert!(filtered_bad.schedules.is_empty());

        assert!(store
            .pg_list_member_project_ids("bad-uuid")
            .await?
            .is_empty());
        let member_projects = store
            .pg_list_member_project_ids(&user_id.to_string())
            .await?;
        assert_eq!(member_projects, vec![project_id.to_string()]);
        assert!(store
            .pg_list_user_shift_schedules("bad", &member_projects, now, now + Duration::days(1))
            .await?
            .is_empty());
        assert!(store
            .pg_list_user_shift_schedules(&user_id.to_string(), &[], now, now + Duration::days(1))
            .await?
            .is_empty());
        let shift_scheds = store
            .pg_list_user_shift_schedules(
                &user_id.to_string(),
                &member_projects,
                now - Duration::days(1),
                now + Duration::days(2),
            )
            .await?;
        assert_eq!(shift_scheds.len(), 1);
        let segs = store
            .pg_materialize_calendar_schedules(
                &project_id.to_string(),
                &[shift_scheds[0].schedule.clone()],
                now - Duration::hours(1),
                now + Duration::hours(6),
                now,
            )
            .await?;
        assert_eq!(segs.len(), 1);
        Ok(())
    }

    async fn exercise_maintenance_and_short_links(
        pool: &sqlx::PgPool,
        store: &PgPlatformStore,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert!(store.pg_read_project_name("bad").await?.is_none());
        assert!(store
            .pg_read_team_maintenance_calendar("bad", now, now + Duration::days(1))
            .await?
            .events
            .is_empty());
        assert!(store
            .pg_read_team_maintenance_calendar(
                &project_id.to_string(),
                now - Duration::days(1),
                now + Duration::days(2)
            )
            .await?
            .events
            .is_empty());

        let state_sched_id = Uuid::new_v4();
        let state_ongoing_id = Uuid::new_v4();
        let state_ended_id = Uuid::new_v4();
        for (sid, name, order, is_sched, is_ongoing, is_ended) in [
            (state_sched_id, "Scheduled", 1i16, true, false, false),
            (state_ongoing_id, "Ongoing", 2i16, false, true, false),
            (state_ended_id, "Ended", 3i16, false, false, true),
        ] {
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenanceState"
                     ("_id", "version", "projectId", "name", "slug", "color", "order",
                      "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, $3, $4, '#000000', $5, $6, $7, $8, false, NOW(), NOW())"#,
            )
            .bind(sid)
            .bind(project_id)
            .bind(name)
            .bind(format!("ms-{}-{}", order, sid.simple()))
            .bind(order)
            .bind(is_sched)
            .bind(is_ongoing)
            .bind(is_ended)
            .execute(pool)
            .await?;
        }

        let maint_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance"
                 ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId",
                  "startsAt", "endsAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'DB Upgrade', $3, $4, $5, $6, NOW(), NOW())"#,
        )
        .bind(maint_id)
        .bind(project_id)
        .bind(format!("maint-{}", maint_id.simple()))
        .bind(state_ended_id)
        .bind(now)
        .bind(now + Duration::hours(2))
        .execute(pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceStateTimeline"
                 ("_id", "version", "projectId", "scheduledMaintenanceId", "scheduledMaintenanceStateId", "startsAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(maint_id)
        .bind(state_ended_id)
        .bind(now + Duration::minutes(10))
        .execute(pool)
        .await?;

        let maint_cal = store
            .pg_read_team_maintenance_calendar(
                &project_id.to_string(),
                now - Duration::hours(1),
                now + Duration::hours(4),
            )
            .await?;
        assert_eq!(maint_cal.project_name, "PgOps Project");
        assert_eq!(maint_cal.events.len(), 1);
        assert!(maint_cal.events[0].is_called_off);

        assert!(store.pg_find_short_link("missing-short").await?.is_none());
        sqlx::query(
            r#"INSERT INTO "ShortLink" ("_id", "version", "shortId", "link", "createdAt", "updatedAt")
               VALUES ($1, 1, 'sl-pgops', 'https://oneuptime.com/status', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .execute(pool)
        .await?;
        let found_sl = store
            .pg_find_short_link("sl-pgops")
            .await?
            .ok_or("expected short link")?;
        assert_eq!(found_sl.link, "https://oneuptime.com/status");
        store.pg_delete_short_link("sl-pgops").await?;
        assert!(store.pg_find_short_link("sl-pgops").await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn pg_ops_covers_data_sources_dashboards_calendar_feeds_maintenance_and_short_links(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let cfg = PlatformConfig::default();
        let store = PgPlatformStore::new(pool.clone(), &cfg);
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let now = Utc::now();

        seed_project_and_user(&pool, project_id, user_id).await?;
        exercise_data_sources_and_dashboards(&pool, &store, project_id).await?;
        exercise_calendar_feeds_and_shifts(&pool, &store, project_id, user_id, now).await?;
        exercise_maintenance_and_short_links(&pool, &store, project_id, now).await?;
        Ok(())
    }
}
