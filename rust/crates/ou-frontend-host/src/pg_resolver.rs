//! The PostgreSQL [`FrontendDomainResolver`]: custom domains, status pages'
//! and public dashboards' page data, the first account a server waits for,
//! and sessions, read from Node's rows as Node's frontend serving reads them
//! (`packages/App/FeatureSet/Frontend`).
//!
//! Every read is Node's query: the same tables, columns and conditions, a
//! row soft-deleted (`deletedAt`) - or joined through one - as absent, as
//! TypeORM leaves it out. A custom domain's rows are read by
//! [`PgCustomDomainLookup`], the reader the certificate route
//! (`/api/status-page/custom-domain-allowed`) answers from, so the two never
//! read a name differently; each of Node's questions about a name - which page
//! it opens, which page's data it serves, whether a page's own code is served
//! there - is asked of those rows. Nothing is kept between requests but the answer
//! that a server has had an account, as Node keeps it: a page's data is read
//! fresh on each request, so a change is served at once where Node's caches
//! serve it within a minute.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::{header, HeaderMap, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_admin::certificates::CustomDomainKind as DomainKind;
use ou_admin::custom_domain_allowed::{CustomDomainRow, PgCustomDomainLookup};
use ou_auth::account_links::js_trim;
use ou_base_api::session_token::{decode_session_token, object_id_text, verify_claims};
use ou_base_api::{AuthResolver, PgAuthResolver};
use ou_db_pg::{DbError, PlanType};
use ou_http_kit::request_host::normalize_request_host;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::feeds::{
    affected_resource_labels, is_maintenance_called_off, is_maintenance_state_in_progress,
    is_maintenance_state_waiting_to_start, status_page_history_in_days, IncidentDisplayMode,
    MaintenanceCalendarEvent, ScheduledMaintenanceStateMeta, StatusPageMaintenanceFeedData,
    StatusPageResourceMeta, StatusPageRssAnnouncement, StatusPageRssEpisode, StatusPageRssFeedData,
    StatusPageRssIncident, StatusPageRssMaintenance, MAINTENANCE_CALENDAR_MAX_EVENTS,
    STATUS_PAGE_CALENDAR_PRIVATE_REASON,
};
use crate::public_pages::{
    custom_domain_name, is_primary_status_page_host, is_search_engine_indexing_allowed, is_uuid,
    is_valid_domain, public_page_theme_setting, status_page_custom_code_classes,
    status_page_favicon_url, status_page_language_head, status_page_style_setting,
    StatusPageBootstrap, DEFAULT_PUBLIC_DASHBOARD_DESCRIPTION, DEFAULT_PUBLIC_DASHBOARD_TITLE,
    DEFAULT_STATUS_PAGE_DESCRIPTION, DEFAULT_STATUS_PAGE_TITLE,
};
use crate::spa::{
    request_access_token, CustomDomainKind, FrontendDomainResolver, PublicDashboardDocumentMeta,
    RequestSession, SessionReadError, StatusPageDocumentMeta,
};

/// What `PgAuthResolver` answers a token that does not verify, has expired, or whose session
/// has ended (Node's `{ kind: "invalid" }`).
const INVALID_TOKEN_MESSAGE: &str = "AccessToken is invalid or expired. Please refresh your token.";

/// `UserService.isAwaitingFirstAccount`: no user and no project.
const AWAITING_FIRST_ACCOUNT: &str = r#"
SELECT NOT EXISTS (SELECT 1 FROM "User" WHERE "deletedAt" IS NULL)
   AND NOT EXISTS (SELECT 1 FROM "Project" WHERE "deletedAt" IS NULL)"#;

/// What `StatusPageAPI.readSeoEntry` reads of a page, and whether a master admin blocked its
/// project (`BlockedProjectStatusPages.isStatusPageOfBlockedProject`). Whether a master
/// password is set is read, never the password.
const STATUS_PAGE_SEO: &str = r#"
SELECT sp."_id"::text AS "id", sp."pageTitle", sp."pageDescription", sp."name",
  sp."defaultLanguage", sp."enableSearchEngineIndexing", sp."theme", sp."visualTheme",
  sp."isArchived", sp."isPublicStatusPage", sp."ipWhitelist", sp."enableMasterPassword",
  COALESCE(sp."masterPassword", '') <> '' AS "hasMasterPassword", sp."requireSsoForLogin",
  sp."headerHTML", sp."footerHTML", sp."customJavaScript",
  COALESCE((SELECT p."isBlocked" FROM "Project" p
            WHERE p."_id" = sp."projectId" AND p."deletedAt" IS NULL), false) AS "isProjectBlocked"
FROM "StatusPage" sp
WHERE sp."_id" = $1::uuid AND sp."deletedAt" IS NULL"#;

/// What `DashboardService.getPublicAccessForEveryone` and `DashboardAPI.getSeoByIdOrDomain`
/// read of a dashboard, and whether its project is blocked.
const DASHBOARD_SEO: &str = r#"
SELECT db."_id"::text AS "id", db."name", db."pageTitle", db."description",
  db."pageDescription", db."theme", db."isPublicDashboard", db."ipWhitelist",
  db."enableMasterPassword", db."isArchived", db."requireSignIn",
  COALESCE((SELECT p."isBlocked" FROM "Project" p
            WHERE p."_id" = db."projectId" AND p."deletedAt" IS NULL), false) AS "isProjectBlocked"
FROM "Dashboard" db
WHERE db."_id" = $1::uuid AND db."deletedAt" IS NULL"#;

/// The form a verified domain opens, by its share key (`FormDomainService
/// .getShareKeyOfFormOnDomain`), found by that key as a visit finds it
/// (`FormService.findFormByShareKey`), with what `assertPubliclyReachable` checks.
const FORM_OF_DOMAIN: &str = r#"
SELECT f."projectId"::text AS "projectId", f."name", f."isEnabled", f."ipWhitelist"
FROM "Form" f
WHERE f."deletedAt" IS NULL AND f."shareKey" = (
  SELECT linked."shareKey" FROM "Form" linked
  WHERE linked."_id" = $1::uuid AND linked."deletedAt" IS NULL
)
LIMIT 1"#;

/// StatusPage row for RSS and scheduled maintenance calendar feeds, including project block check.
const STATUS_PAGE_FEED_ROW: &str = r#"
SELECT
  sp."_id",
  sp."projectId",
  sp."pageTitle",
  sp."pageDescription",
  sp."name",
  sp."updatedAt",
  sp."enableSearchEngineIndexing",
  sp."isArchived",
  sp."isPublicStatusPage",
  sp."ipWhitelist",
  sp."enableMasterPassword",
  COALESCE(sp."masterPassword", '') <> '' AS "hasMasterPassword",
  sp."requireSsoForLogin",
  sp."privateUserSessionLengthInHours",
  sp."showIncidentsOnStatusPage",
  sp."showEpisodesOnStatusPage",
  sp."groupIncidentsByEpisode",
  sp."showRelatedIncidentsOnEpisodes",
  sp."onlyShowScopedIncidents",
  sp."showIncidentHistoryInDays",
  sp."showEpisodeHistoryInDays",
  sp."showAnnouncementsOnStatusPage",
  sp."showAnnouncementHistoryInDays",
  sp."showScheduledMaintenanceEventsOnStatusPage",
  sp."showScheduledEventHistoryInDays",
  sp."showScheduledEventLabelsOnStatusPage",
  COALESCE((SELECT p."isBlocked" FROM "Project" p
            WHERE p."_id" = sp."projectId" AND p."deletedAt" IS NULL), false) AS "isProjectBlocked"
FROM "StatusPage" sp
WHERE sp."_id" = $1 AND sp."deletedAt" IS NULL"#;

/// Non-archived resources listed on a status page, in page display order.
const STATUS_PAGE_RESOURCES_SQL: &str = r#"
SELECT
  spr."monitorId"::text AS "monitorId",
  spr."monitorGroupId"::text AS "monitorGroupId",
  spr."displayName",
  spr."rowAxisValue",
  spr."columnAxisValue",
  spg."name" AS "groupName",
  spg."viewMode" AS "groupViewMode"
FROM "StatusPageResource" spr
LEFT JOIN "Monitor" m ON m."_id" = spr."monitorId" AND m."deletedAt" IS NULL
LEFT JOIN "StatusPageGroup" spg ON spg."_id" = spr."statusPageGroupId" AND spg."deletedAt" IS NULL
WHERE spr."statusPageId" = $1
  AND spr."deletedAt" IS NULL
  AND (spr."monitorId" IS NULL OR (m."_id" IS NOT NULL AND m."isArchived" = false))
ORDER BY spr."order" ASC, spr."createdAt" ASC"#;

/// Non-archived monitors inside monitor groups listed on a status page.
const MONITOR_GROUP_RESOURCES_SQL: &str = r#"
SELECT
  mgr."monitorGroupId"::text AS "monitorGroupId",
  mgr."monitorId"::text AS "monitorId"
FROM "MonitorGroupResource" mgr
INNER JOIN "Monitor" m
  ON m."_id" = mgr."monitorId" AND m."deletedAt" IS NULL AND m."isArchived" = false
WHERE mgr."monitorGroupId" = ANY($1)
  AND mgr."deletedAt" IS NULL"#;

/// Project incident states (to identify unresolved states).
const INCIDENT_STATES_SQL: &str = r#"
SELECT "_id", "order", "isResolvedState"
FROM "IncidentState"
WHERE "projectId" = $1 AND "deletedAt" IS NULL"#;

/// Incidents shown on a status page (visibility, privacy, monitors, scope, history or unresolved).
const SHOWN_INCIDENTS_SQL: &str = r#"
SELECT
  i."_id"::text AS "id",
  i."title",
  COALESCE(i."description", '') AS "description",
  i."declaredAt",
  i."createdAt"
FROM "Incident" i
WHERE i."projectId" = $1
  AND i."deletedAt" IS NULL
  AND i."isVisibleOnStatusPage" = true
  AND COALESCE(i."isPrivate", false) = false
  AND EXISTS (
    SELECT 1 FROM "IncidentMonitor" im
    WHERE im."incidentId" = i."_id" AND im."monitorId" = ANY($3)
  )
  AND (
    (i."isScopedToStatusPages" = true AND EXISTS (
      SELECT 1 FROM "IncidentStatusPage" isp
      WHERE isp."incidentId" = i."_id" AND isp."statusPageId" = $2
    ))
    OR (i."isScopedToStatusPages" = false AND $4 = false)
  )
  AND (
    (i."createdAt" >= $5 AND i."createdAt" <= $6)
    OR i."currentIncidentStateId" = ANY($7)
  )
ORDER BY COALESCE(i."declaredAt", i."createdAt") DESC, i."createdAt" DESC
LIMIT 1000"#;

/// Incident episodes shown on a status page that hold at least one shown member incident.
const SHOWN_EPISODES_SQL: &str = r#"
SELECT
  ie."_id",
  ie."title",
  COALESCE(ie."description", '') AS "description",
  ie."declaredAt",
  ie."createdAt"
FROM "IncidentEpisode" ie
WHERE ie."projectId" = $1
  AND ie."deletedAt" IS NULL
  AND ie."isVisibleOnStatusPage" = true
  AND COALESCE(ie."isPrivate", false) = false
  AND EXISTS (
    SELECT 1
    FROM "IncidentEpisodeMember" iem
    INNER JOIN "Incident" i ON i."_id" = iem."incidentId" AND i."deletedAt" IS NULL
    WHERE iem."incidentEpisodeId" = ie."_id"
      AND iem."deletedAt" IS NULL
      AND i."isVisibleOnStatusPage" = true
      AND COALESCE(i."isPrivate", false) = false
      AND EXISTS (
        SELECT 1 FROM "IncidentMonitor" im
        WHERE im."incidentId" = i."_id" AND im."monitorId" = ANY($3)
      )
      AND (
        (i."isScopedToStatusPages" = true AND EXISTS (
          SELECT 1 FROM "IncidentStatusPage" isp
          WHERE isp."incidentId" = i."_id" AND isp."statusPageId" = $2
        ))
        OR (i."isScopedToStatusPages" = false AND $4 = false)
      )
      AND (
        (i."createdAt" >= $5 AND i."createdAt" <= $6)
        OR ie."currentIncidentStateId" = ANY($7)
      )
  )
ORDER BY COALESCE(ie."declaredAt", ie."createdAt") DESC, ie."createdAt" DESC
LIMIT 1000"#;

/// Shown member incidents for a batch of episodes (newest first).
const EPISODE_MEMBER_INCIDENTS_SQL: &str = r#"
SELECT
  iem."incidentEpisodeId"::text AS "episodeId",
  i."_id"::text AS "incidentId",
  i."title"
FROM "IncidentEpisodeMember" iem
INNER JOIN "Incident" i ON i."_id" = iem."incidentId" AND i."deletedAt" IS NULL
WHERE iem."incidentEpisodeId" = ANY($1)
  AND iem."projectId" = $2
  AND iem."deletedAt" IS NULL
  AND i."isVisibleOnStatusPage" = true
  AND COALESCE(i."isPrivate", false) = false
  AND EXISTS (
    SELECT 1 FROM "IncidentMonitor" im
    WHERE im."incidentId" = i."_id" AND im."monitorId" = ANY($4)
  )
  AND (
    (i."isScopedToStatusPages" = true AND EXISTS (
      SELECT 1 FROM "IncidentStatusPage" isp
      WHERE isp."incidentId" = i."_id" AND isp."statusPageId" = $3
    ))
    OR (i."isScopedToStatusPages" = false AND $5 = false)
  )
ORDER BY COALESCE(i."declaredAt", i."createdAt") DESC, i."createdAt" DESC"#;

/// Announcements shown on a status page within its history window up to now.
const SHOWN_ANNOUNCEMENTS_SQL: &str = r#"
SELECT
  a."_id"::text AS "id",
  a."title",
  a."description",
  a."showAnnouncementAt",
  a."createdAt"
FROM "StatusPageAnnouncement" a
WHERE a."projectId" = $1
  AND a."deletedAt" IS NULL
  AND EXISTS (
    SELECT 1 FROM "AnnouncementStatusPage" asp
    WHERE asp."announcementId" = a."_id" AND asp."statusPageId" = $2
  )
  AND a."showAnnouncementAt" >= $3
  AND a."showAnnouncementAt" <= $4
ORDER BY a."showAnnouncementAt" DESC, a."createdAt" DESC
LIMIT 1000"#;

/// Project scheduled maintenance states in display order.
const SCHEDULED_MAINTENANCE_STATES_SQL: &str = r#"
SELECT
  "_id",
  "name",
  "order",
  "isScheduledState",
  "isOngoingState",
  "isEndedState",
  "isResolvedState"
FROM "ScheduledMaintenanceState"
WHERE "projectId" = $1 AND "deletedAt" IS NULL
ORDER BY "order" ASC, "createdAt" ASC"#;

/// Scheduled maintenance events shown on a status page (history window, waiting to start, or in progress).
const SHOWN_MAINTENANCE_LIST_SQL: &str = r#"
SELECT
  sm."_id",
  sm."title",
  sm."description",
  sm."startsAt",
  sm."endsAt",
  sm."createdAt",
  sm."updatedAt",
  sm."version",
  sm."currentScheduledMaintenanceStateId"::text AS "currentStateId"
FROM "ScheduledMaintenance" sm
WHERE sm."projectId" = $1
  AND sm."deletedAt" IS NULL
  AND sm."isVisibleOnStatusPage" = true
  AND (sm."publishOnStatusPageAt" IS NULL OR sm."publishOnStatusPageAt" <= $4)
  AND EXISTS (
    SELECT 1 FROM "ScheduledMaintenanceStatusPage" smsp
    WHERE smsp."scheduledMaintenanceId" = sm."_id" AND smsp."statusPageId" = $2
  )
  AND (
    (sm."startsAt" >= $3 AND sm."startsAt" <= $4)
    OR sm."currentScheduledMaintenanceStateId" = ANY($5)
  )
ORDER BY sm."startsAt" ASC, sm."_id" ASC
LIMIT 1001"#;

/// One scheduled maintenance event shown on a status page (`?event=<uuid>`, no history window).
const SHOWN_MAINTENANCE_ONE_SQL: &str = r#"
SELECT
  sm."_id",
  sm."title",
  sm."description",
  sm."startsAt",
  sm."endsAt",
  sm."createdAt",
  sm."updatedAt",
  sm."version",
  sm."currentScheduledMaintenanceStateId"::text AS "currentStateId"
FROM "ScheduledMaintenance" sm
WHERE sm."projectId" = $1
  AND sm."_id" = $3
  AND sm."deletedAt" IS NULL
  AND sm."isVisibleOnStatusPage" = true
  AND (sm."publishOnStatusPageAt" IS NULL OR sm."publishOnStatusPageAt" <= $4)
  AND EXISTS (
    SELECT 1 FROM "ScheduledMaintenanceStatusPage" smsp
    WHERE smsp."scheduledMaintenanceId" = sm."_id" AND smsp."statusPageId" = $2
  )
LIMIT 1"#;

/// Monitor IDs linked to a batch of scheduled maintenance events.
const MAINTENANCE_MONITORS_SQL: &str = r#"
SELECT
  "scheduledMaintenanceId"::text AS "eventId",
  "monitorId"::text AS "monitorId"
FROM "ScheduledMaintenanceMonitor"
WHERE "scheduledMaintenanceId" = ANY($1)"#;

/// State timeline entries for a batch of scheduled maintenance events (used to detect called-off events).
const MAINTENANCE_TIMELINES_SQL: &str = r#"
SELECT
  "scheduledMaintenanceId"::text AS "eventId",
  "scheduledMaintenanceStateId"::text AS "stateId"
FROM "ScheduledMaintenanceStateTimeline"
WHERE "scheduledMaintenanceId" = ANY($1)
  AND "deletedAt" IS NULL
  AND COALESCE("startsAt", "createdAt") IS NOT NULL"#;

/// Labels linked to a batch of scheduled maintenance events.
const MAINTENANCE_LABELS_SQL: &str = r#"
SELECT
  sml."scheduledMaintenanceId"::text AS "eventId",
  l."name"
FROM "ScheduledMaintenanceLabel" sml
INNER JOIN "Label" l ON l."_id" = sml."labelId" AND l."deletedAt" IS NULL
WHERE sml."scheduledMaintenanceId" = ANY($1)"#;

/// Active signed-in status page private user session (matches `StatusPageService.findSignedInSession`
/// + `StatusPagePrivateUserSessionService.addSignInRule`).
const STATUS_PAGE_PRIVATE_SESSION_SQL: &str = r#"
SELECT s."additionalInfo"
FROM "StatusPagePrivateUserSession" s
INNER JOIN "StatusPagePrivateUser" u
  ON u."_id" = s."statusPagePrivateUserId"
LEFT JOIN "StatusPageSSO" sso
  ON sso."_id" = s."statusPageSsoId"
LEFT JOIN "StatusPageOIDC" oidc
  ON oidc."_id" = s."statusPageOidcId"
WHERE s."_id" = $1
  AND s."statusPageId" = $2
  AND s."statusPagePrivateUserId" = $3
  AND s."deletedAt" IS NULL
  AND u."statusPageId" = $2
  AND u."deletedAt" IS NULL
  AND s."isRevoked" = false
  AND s."refreshTokenExpiresAt" > NOW()
  AND (
    (
      s."statusPageSsoId" IS NOT NULL
      AND sso."_id" = s."statusPageSsoId"
      AND sso."statusPageId" = s."statusPageId"
      AND sso."isEnabled" = true
      AND sso."deletedAt" IS NULL
      AND (sso."signInsEndedAt" IS NULL OR sso."signInsEndedAt" < s."createdAt")
    )
    OR (
      s."statusPageOidcId" IS NOT NULL
      AND oidc."_id" = s."statusPageOidcId"
      AND oidc."statusPageId" = s."statusPageId"
      AND oidc."isEnabled" = true
      AND oidc."deletedAt" IS NULL
      AND (oidc."signInsEndedAt" IS NULL OR oidc."signInsEndedAt" < s."createdAt")
    )
    OR (
      $4 = false
      AND s."statusPageSsoId" IS NULL
      AND s."statusPageOidcId" IS NULL
    )
  )
  AND (
    $5::integer IS NULL
    OR s."createdAt" > NOW() - make_interval(hours => $5::integer)
  )
LIMIT 1"#;

/// Whether a signed-in OneUptime user is an active accepted member of `projectId`.
const PROJECT_MEMBER_ACCESS_SQL: &str = r#"
SELECT EXISTS (
  SELECT 1
  FROM "TeamMember" tm
  LEFT JOIN "Team" t ON t."_id" = tm."teamId"
  WHERE tm."projectId" = $1
    AND tm."userId" = $2
    AND tm."hasAcceptedInvitation" = true
    AND tm."deletedAt" IS NULL
    AND (tm."teamId" IS NULL OR (t."_id" IS NOT NULL AND t."deletedAt" IS NULL))
)"#;

const STATUS_PAGE_SESSION_PURPOSE: &str = "status-page-session";
const STATUS_PAGE_MASTER_PASSWORD_COOKIE_PREFIX: &str = "status-page-master-password-";
const STATUS_PAGE_MASTER_PASSWORD_TYPE: &str = "status-page-master-password";
const STATUS_PAGE_LOGIN_CODE_PURPOSE_KEY: &str = "oneuptimeStatusPageSessionPurpose";
const STATUS_PAGE_LOGIN_CODE_PURPOSE_VALUE: &str = "login-code";

/// The installation's settings the pages depend on.
#[derive(Debug, Clone, Default)]
pub struct PgFrontendSettings {
    /// `BILLING_ENABLED`: such a server never waits for its first account, and holds a
    /// form's page to its project's plan.
    pub billing_enabled: bool,
    /// `HOST` as it is set: the installation's own host, where no status page's own code is
    /// served (`isPrimaryStatusPageHost`).
    pub host: String,
}

/// [`FrontendDomainResolver`] over Node's PostgreSQL tables (see the module).
#[derive(Debug)]
pub struct PgFrontendResolver {
    pool: PgPool,
    /// The custom domains' rows, read as the certificate route reads them.
    domains: PgCustomDomainLookup,
    auth: Arc<PgAuthResolver>,
    settings: PgFrontendSettings,
    /// Whether this server has had an account: it then never waits for one again.
    has_had_an_account: AtomicBool,
}

/// What `StatusPageAPI.getSeoByIdOrDomain` answers of a page that answers.
struct StatusPageSeo {
    id: String,
    title: String,
    description: Option<String>,
    default_language: Option<String>,
    indexing_flag: Option<bool>,
    theme: Option<String>,
    visual_theme: Option<String>,
    has_custom_code: bool,
    custom_code_classes: Option<Vec<String>>,
    is_open_to_everyone: bool,
}

/// What `DashboardAPI.getSeoByIdOrDomain` answers of a dashboard that answers.
struct DashboardSeo {
    id: String,
    title: String,
    description: String,
    /// The theme's head setting; `None` where the answer names none (an address the
    /// dashboard's IP allowlist refuses).
    theme: Option<&'static str>,
}

/// A text that is not empty, as JavaScript's `||` takes it.
fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

/// `getStatusPagePublicName`: the page's title, trimmed, else its name, trimmed.
fn status_page_public_name(page_title: Option<&str>, name: Option<&str>) -> String {
    let title = js_trim(page_title.unwrap_or_default());
    if title.is_empty() {
        js_trim(name.unwrap_or_default()).to_string()
    } else {
        title.to_string()
    }
}

/// The page the first of a name's rows on a verified domain opens: what
/// `findOneBy({ fullDomain, domain: { isVerified: true } })` finds.
fn on_verified_domain(rows: &[CustomDomainRow]) -> Option<String> {
    rows.iter()
        .find(|row| row.is_domain_verified)
        .map(|row| row.page_id.to_string())
}

/// `readSeoEntry` of the row read, or `None` for an archived page or a blocked project's.
fn status_page_seo_of(row: &PgRow) -> Result<Option<StatusPageSeo>, sqlx::Error> {
    let is_true = |column: &str| -> Result<bool, sqlx::Error> {
        Ok(row.try_get::<Option<bool>, _>(column)? == Some(true))
    };
    if is_true("isProjectBlocked")? || is_true("isArchived")? {
        return Ok(None);
    }
    let header_html: Option<String> = row.try_get("headerHTML")?;
    let footer_html: Option<String> = row.try_get("footerHTML")?;
    let custom_java_script: Option<String> = row.try_get("customJavaScript")?;
    let ip_whitelist: Option<String> = row.try_get("ipWhitelist")?;
    let page_title: Option<String> = row.try_get("pageTitle")?;
    let name: Option<String> = row.try_get("name")?;
    let is_open_to_everyone = is_true("isPublicStatusPage")?
        && js_trim(ip_whitelist.as_deref().unwrap_or_default()).is_empty()
        && !is_true("requireSsoForLogin")?
        && !(is_true("enableMasterPassword")? && is_true("hasMasterPassword")?);
    Ok(Some(StatusPageSeo {
        id: row.try_get("id")?,
        title: status_page_public_name(page_title.as_deref(), name.as_deref()),
        description: row.try_get("pageDescription")?,
        default_language: non_empty(row.try_get("defaultLanguage")?),
        indexing_flag: row.try_get("enableSearchEngineIndexing")?,
        theme: row.try_get("theme")?,
        visual_theme: row.try_get("visualTheme")?,
        has_custom_code: [&header_html, &footer_html, &custom_java_script]
            .iter()
            .any(|code| code.as_deref().is_some_and(|code| !code.is_empty())),
        custom_code_classes: status_page_custom_code_classes(
            header_html.as_deref(),
            footer_html.as_deref(),
            custom_java_script.as_deref(),
        ),
        is_open_to_everyone,
    }))
}

/// `DashboardAPI.getSeoByIdOrDomain` of the row read, with an unknown visitor
/// (`PublicDashboardAccessPolicy.decide`): `None` for a dashboard that answers nobody.
fn dashboard_seo_of(row: &PgRow) -> Result<Option<DashboardSeo>, sqlx::Error> {
    let is_true = |column: &str| -> Result<bool, sqlx::Error> {
        Ok(row.try_get::<Option<bool>, _>(column)? == Some(true))
    };
    if is_true("isProjectBlocked")? || is_true("isArchived")? || !is_true("isPublicDashboard")? {
        return Ok(None);
    }
    let id: String = row.try_get("id")?;
    // An unknown visitor's address is outside every list (`getAddressRefusal`).
    if non_empty(row.try_get("ipWhitelist")?).is_some() {
        return Ok(Some(DashboardSeo {
            id,
            title: DEFAULT_PUBLIC_DASHBOARD_TITLE.to_string(),
            description: DEFAULT_PUBLIC_DASHBOARD_DESCRIPTION.to_string(),
            theme: None,
        }));
    }
    // Granted to everyone, or locked behind a sign-in or a password.
    let is_open_to_everyone = !is_true("requireSignIn")? && !is_true("enableMasterPassword")?;
    let theme: Option<String> = row.try_get("theme")?;
    let description = if is_open_to_everyone {
        non_empty(row.try_get("pageDescription")?).or(non_empty(row.try_get("description")?))
    } else {
        None
    };
    Ok(Some(DashboardSeo {
        id,
        title: non_empty(row.try_get("pageTitle")?)
            .or(non_empty(row.try_get("name")?))
            .unwrap_or_else(|| DEFAULT_PUBLIC_DASHBOARD_TITLE.to_string()),
        description: description
            .unwrap_or_else(|| DEFAULT_PUBLIC_DASHBOARD_DESCRIPTION.to_string()),
        theme: Some(public_page_theme_setting(theme.as_deref())),
    }))
}

/// The refusal a session that could not be read is answered with.
fn session_read_error(error: &DbError) -> SessionReadError {
    SessionReadError {
        status: StatusCode::from_u16(error.http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        message: error.to_string(),
    }
}

impl PgFrontendResolver {
    /// A resolver reading `pool`, reading sessions through `auth` - the server's
    /// `PgAuthResolver`, whose caches every route shares.
    pub fn new(pool: PgPool, auth: Arc<PgAuthResolver>, settings: PgFrontendSettings) -> Self {
        Self {
            domains: PgCustomDomainLookup::new(pool.clone()),
            pool,
            auth,
            settings,
            has_had_an_account: AtomicBool::new(false),
        }
    }

    /// The page an id or a domain names (`resolveStatusPageIdOrThrow`,
    /// `resolveDashboardIdOrThrow`): a domain - a name with a dot - on a verified
    /// domain, as it is asked for, else an id.
    async fn page_id_of(
        &self,
        kind: DomainKind,
        id_or_domain: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        if id_or_domain.contains('.') {
            return Ok(on_verified_domain(
                &self.domains.rows(kind, id_or_domain).await?,
            ));
        }
        Ok(is_uuid(id_or_domain).then(|| id_or_domain.to_string()))
    }

    /// `StatusPageAPI.getSeoByIdOrDomain`: `Ok(None)` where no page answers.
    async fn status_page_seo(
        &self,
        id_or_domain: &str,
    ) -> Result<Option<StatusPageSeo>, sqlx::Error> {
        let Some(id) = self
            .page_id_of(DomainKind::StatusPage, id_or_domain)
            .await?
        else {
            return Ok(None);
        };
        let row = sqlx::query(STATUS_PAGE_SEO)
            .bind(&id)
            .fetch_optional(&self.pool)
            .await?;
        match row {
            Some(row) => status_page_seo_of(&row),
            None => Ok(None),
        }
    }

    /// `DashboardAPI.getSeoByIdOrDomain`: `Ok(None)` where no dashboard answers.
    async fn dashboard_seo(&self, id_or_domain: &str) -> Result<Option<DashboardSeo>, sqlx::Error> {
        let Some(id) = self.page_id_of(DomainKind::Dashboard, id_or_domain).await? else {
            return Ok(None);
        };
        let row = sqlx::query(DASHBOARD_SEO)
            .bind(&id)
            .fetch_optional(&self.pool)
            .await?;
        match row {
            Some(row) => dashboard_seo_of(&row),
            None => Ok(None),
        }
    }

    /// `FormService.isProjectOnPlan`: always without billing; else a paid plan that includes
    /// forms (Growth and above). A plan that cannot be read is below plan.
    async fn is_project_on_plan(&self, project_id: &str) -> bool {
        if !self.settings.billing_enabled {
            return true;
        }
        match self.auth.get_current_plan(project_id).await {
            Ok(Some(plan)) => !plan.is_subscription_unpaid && plan.plan.satisfies(PlanType::Growth),
            Ok(None) => true,
            Err(error) => {
                tracing::warn!(%error, project_id, "Could not read a project's plan; its form is treated as below plan.");
                false
            }
        }
    }

    /// `FormService.getFormNameOnCustomDomain`, which never fails: `None` for any doubt.
    async fn form_name(
        &self,
        hostname: &str,
        client_ip: Option<&str>,
    ) -> Result<Option<String>, sqlx::Error> {
        let name = js_trim(hostname).to_lowercase();
        if !is_valid_domain(&name) {
            return Ok(None);
        }
        let Some(form_id) = on_verified_domain(&self.domains.rows(DomainKind::Form, &name).await?)
        else {
            return Ok(None);
        };
        let Some(form) = sqlx::query(FORM_OF_DOMAIN)
            .bind(&form_id)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        let project_id: String = form.try_get("projectId")?;
        if form.try_get::<Option<bool>, _>("isEnabled")? != Some(true)
            || !self.is_project_on_plan(&project_id).await
        {
            return Ok(None);
        }
        // `getFormIpAllowlistEntries`: one entry a line.
        let ip_whitelist: Option<String> = form.try_get("ipWhitelist")?;
        let entries: Vec<String> = ip_whitelist
            .unwrap_or_default()
            .split('\n')
            .map(|line| js_trim(line.strip_suffix('\r').unwrap_or(line)).to_string())
            .filter(|entry| !entry.is_empty())
            .collect();
        if !ou_domain_platform::ip_allowlist_allows(&entries, client_ip) {
            return Ok(None);
        }
        let form_name: Option<String> = form.try_get("name")?;
        let form_name = js_trim(form_name.as_deref().unwrap_or_default());
        Ok((!form_name.is_empty()).then(|| form_name.to_string()))
    }

    /// Loads the core StatusPage row for RSS and calendar feeds (returning `None` for
    /// missing, archived, or blocked-project pages).
    async fn load_feed_page(
        &self,
        id_or_host: &str,
    ) -> Result<Option<StatusPageFeedRow>, sqlx::Error> {
        let Some(page_id_str) = self.page_id_of(DomainKind::StatusPage, id_or_host).await? else {
            return Ok(None);
        };
        let Ok(page_uuid) = Uuid::parse_str(&page_id_str) else {
            return Ok(None);
        };
        let Some(row) = sqlx::query(STATUS_PAGE_FEED_ROW)
            .bind(page_uuid)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        let is_true = |col: &str| -> Result<bool, sqlx::Error> {
            Ok(row.try_get::<Option<bool>, _>(col)? == Some(true))
        };
        if is_true("isProjectBlocked")? || is_true("isArchived")? {
            return Ok(None);
        }
        let ip_whitelist: Option<String> = row.try_get("ipWhitelist")?;
        let is_public_status_page = is_true("isPublicStatusPage")?;
        let enable_master_password = is_true("enableMasterPassword")?;
        let has_master_password = is_true("hasMasterPassword")?;
        let require_sso_for_login = is_true("requireSsoForLogin")?;
        let private_user_session_length_in_hours: Option<i32> =
            row.try_get("privateUserSessionLengthInHours")?;
        let is_open_to_everyone = is_public_status_page
            && js_trim(ip_whitelist.as_deref().unwrap_or_default()).is_empty()
            && !require_sso_for_login
            && !(enable_master_password && has_master_password);
        let page_title: Option<String> = row.try_get("pageTitle")?;
        let name: Option<String> = row.try_get("name")?;
        let public_name = status_page_public_name(page_title.as_deref(), name.as_deref());
        let description = non_empty(row.try_get("pageDescription")?)
            .unwrap_or_else(|| DEFAULT_STATUS_PAGE_DESCRIPTION.to_string());
        Ok(Some(StatusPageFeedRow {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            title: if public_name.is_empty() {
                DEFAULT_STATUS_PAGE_TITLE.to_string()
            } else {
                public_name
            },
            description,
            updated_at: row.try_get("updatedAt")?,
            indexing_flag: row.try_get("enableSearchEngineIndexing")?,
            is_public_status_page,
            ip_whitelist,
            enable_master_password,
            has_master_password,
            require_sso_for_login,
            private_user_session_length_in_hours: private_user_session_length_in_hours
                .filter(|&h| h > 0),
            is_open_to_everyone,
            show_incidents: is_true("showIncidentsOnStatusPage")?,
            show_episodes: is_true("showEpisodesOnStatusPage")?,
            group_incidents_by_episode: is_true("groupIncidentsByEpisode")?,
            show_related_incidents_on_episodes: row
                .try_get::<Option<bool>, _>("showRelatedIncidentsOnEpisodes")?
                != Some(false),
            only_show_scoped_incidents: is_true("onlyShowScopedIncidents")?,
            incident_history_days: status_page_history_in_days(
                row.try_get("showIncidentHistoryInDays")?,
            ),
            episode_history_days: status_page_history_in_days(
                row.try_get("showEpisodeHistoryInDays")?,
            ),
            show_announcements: is_true("showAnnouncementsOnStatusPage")?,
            announcement_history_days: status_page_history_in_days(
                row.try_get("showAnnouncementHistoryInDays")?,
            ),
            show_scheduled_maintenance: is_true("showScheduledMaintenanceEventsOnStatusPage")?,
            scheduled_event_history_days: status_page_history_in_days(
                row.try_get("showScheduledEventHistoryInDays")?,
            ),
            show_scheduled_event_labels: is_true("showScheduledEventLabelsOnStatusPage")?,
        }))
    }

    /// Loads non-archived status page resources, monitors on the page, and group membership.
    async fn load_status_page_resources(
        &self,
        status_page_id: Uuid,
    ) -> Result<StatusPageMonitors, sqlx::Error> {
        let rows = sqlx::query(STATUS_PAGE_RESOURCES_SQL)
            .bind(status_page_id)
            .fetch_all(&self.pool)
            .await?;

        let mut resources = Vec::with_capacity(rows.len());
        let mut monitor_uuids: Vec<Uuid> = Vec::new();
        let mut seen_monitors: HashSet<Uuid> = HashSet::new();
        let mut group_uuids: Vec<Uuid> = Vec::new();
        let mut seen_groups: HashSet<Uuid> = HashSet::new();

        for row in rows {
            let monitor_id: Option<String> = row.try_get("monitorId")?;
            let monitor_group_id: Option<String> = row.try_get("monitorGroupId")?;
            if let Some(mid) = monitor_id.as_deref().and_then(|s| Uuid::parse_str(s).ok()) {
                if seen_monitors.insert(mid) {
                    monitor_uuids.push(mid);
                }
            }
            if let Some(gid) = monitor_group_id
                .as_deref()
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                if seen_groups.insert(gid) {
                    group_uuids.push(gid);
                }
            }
            resources.push(StatusPageResourceMeta {
                monitor_id,
                monitor_group_id,
                display_name: row
                    .try_get::<Option<String>, _>("displayName")?
                    .unwrap_or_default(),
                group_name: row.try_get("groupName")?,
                group_view_mode: row.try_get("groupViewMode")?,
                row_axis_value: row.try_get("rowAxisValue")?,
                column_axis_value: row.try_get("columnAxisValue")?,
            });
        }

        let mut monitors_in_group: HashMap<String, Vec<String>> = HashMap::new();
        if !group_uuids.is_empty() {
            let group_rows = sqlx::query(MONITOR_GROUP_RESOURCES_SQL)
                .bind(&group_uuids)
                .fetch_all(&self.pool)
                .await?;
            for row in group_rows {
                let group_id: String = row.try_get("monitorGroupId")?;
                let monitor_id: String = row.try_get("monitorId")?;
                if let Ok(mid) = Uuid::parse_str(&monitor_id) {
                    if seen_monitors.insert(mid) {
                        monitor_uuids.push(mid);
                    }
                }
                monitors_in_group
                    .entry(group_id)
                    .or_default()
                    .push(monitor_id);
            }
        }

        Ok(StatusPageMonitors {
            resources,
            monitor_uuids,
            monitors_in_group,
        })
    }

    async fn load_unresolved_incident_state_ids(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<Uuid>, sqlx::Error> {
        let rows = sqlx::query(INCIDENT_STATES_SQL)
            .bind(project_id)
            .fetch_all(&self.pool)
            .await?;
        let mut parsed: Vec<(Uuid, i16, bool)> = Vec::with_capacity(rows.len());
        let mut min_resolved_order: Option<i16> = None;
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let order: i16 = row.try_get("order")?;
            let is_resolved: bool = row.try_get("isResolvedState")?;
            if is_resolved {
                min_resolved_order = Some(match min_resolved_order {
                    Some(cur) if cur <= order => cur,
                    _ => order,
                });
            }
            parsed.push((id, order, is_resolved));
        }
        Ok(parsed
            .into_iter()
            .filter(|&(_, order, is_resolved)| {
                !is_resolved && min_resolved_order.is_none_or(|ro| order < ro)
            })
            .map(|(id, _, _)| id)
            .collect())
    }

    async fn load_maintenance_states(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<ScheduledMaintenanceStateMeta>, sqlx::Error> {
        let rows = sqlx::query(SCHEDULED_MAINTENANCE_STATES_SQL)
            .bind(project_id)
            .fetch_all(&self.pool)
            .await?;
        let mut states = Vec::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("_id")?;
            let order: i16 = row.try_get("order")?;
            states.push(ScheduledMaintenanceStateMeta {
                id: id.to_string(),
                name: row.try_get("name")?,
                order: i32::from(order),
                is_scheduled_state: row.try_get("isScheduledState")?,
                is_ongoing_state: row.try_get("isOngoingState")?,
                is_ended_state: row.try_get("isEndedState")?,
                is_resolved_state: row.try_get("isResolvedState")?,
            });
        }
        Ok(states)
    }

    /// Evaluates full status-page read access (`StatusPageService.hasReadAccess`) for RSS and
    /// maintenance calendar requests: IP allowlist first, then public flag, then private user/SSO
    /// session cookie, then master-password cookie, then signed-in project member / master admin.
    async fn has_status_page_read_access(
        &self,
        page: &StatusPageFeedRow,
        headers: &HeaderMap,
        client_ip: Option<IpAddr>,
    ) -> Result<bool, sqlx::Error> {
        if let Some(ref whitelist_raw) = page.ip_whitelist {
            if !js_trim(whitelist_raw).is_empty() {
                let Some(ip) = client_ip else {
                    return Ok(false);
                };
                if !is_ip_in_whitelist(ip, whitelist_raw) {
                    return Ok(false);
                }
            }
        }

        if page.is_public_status_page {
            return Ok(true);
        }

        let now_ms = Utc::now().timestamp_millis();
        let signing_key = self.auth.signing_key();

        // 1. Private status page user / SSO / OIDC session cookie (`user-token-{statusPageId}`).
        if let Some((session_id, private_user_id)) =
            verify_status_page_session_cookie(headers, page.id, signing_key, now_ms)
        {
            let row = sqlx::query(STATUS_PAGE_PRIVATE_SESSION_SQL)
                .bind(session_id)
                .bind(page.id)
                .bind(private_user_id)
                .bind(page.require_sso_for_login)
                .bind(page.private_user_session_length_in_hours)
                .fetch_optional(&self.pool)
                .await?;
            if let Some(session_row) = row {
                let additional_info: Option<Value> = session_row.try_get("additionalInfo")?;
                let is_login_code = additional_info
                    .as_ref()
                    .and_then(|v| v.get(STATUS_PAGE_LOGIN_CODE_PURPOSE_KEY))
                    .and_then(Value::as_str)
                    == Some(STATUS_PAGE_LOGIN_CODE_PURPOSE_VALUE);
                if !is_login_code {
                    return Ok(true);
                }
            }
        }

        // 2. Master password cookie (`status-page-master-password-{statusPageId}`).
        if page.enable_master_password
            && page.has_master_password
            && verify_master_password_cookie(headers, page.id, signing_key, now_ms)
        {
            return Ok(true);
        }

        // 3. Signed-in OneUptime project member / master admin (`user-token` cookie or Bearer).
        if let Some(token) = request_access_token(headers) {
            if let Ok(claims) = self.auth.resolve_user_session(token).await {
                if !matches!(self.auth.is_user_blocked(&claims.user_id).await, Ok(true)) {
                    if claims.is_master_admin {
                        return Ok(true);
                    }
                    if let Ok(user_uuid) = Uuid::parse_str(&claims.user_id) {
                        let is_member: bool = sqlx::query_scalar(PROJECT_MEMBER_ACCESS_SQL)
                            .bind(page.project_id)
                            .bind(user_uuid)
                            .fetch_one(&self.pool)
                            .await?;
                        if is_member {
                            return Ok(true);
                        }
                    }
                }
            }
        }

        Ok(false)
    }

    async fn rss_data_inner(
        &self,
        id_or_host: &str,
        is_preview: bool,
        headers: &HeaderMap,
        client_ip: Option<IpAddr>,
    ) -> Result<Option<StatusPageRssFeedData>, sqlx::Error> {
        let Some(page) = self.load_feed_page(id_or_host).await? else {
            return Ok(None);
        };
        let mode = IncidentDisplayMode::from_switches(
            page.show_incidents,
            page.show_episodes,
            page.group_incidents_by_episode,
        );
        let indexing = is_search_engine_indexing_allowed(is_preview, page.indexing_flag);
        let status_page_id = if is_preview {
            id_or_host.to_string()
        } else {
            page.id.to_string()
        };

        let has_read_access = self
            .has_status_page_read_access(&page, headers, client_ip)
            .await?;

        if !has_read_access {
            return Ok(Some(StatusPageRssFeedData {
                status_page_id,
                title: page.title,
                description: page.description,
                is_search_engine_indexing_enabled: indexing,
                is_open_to_everyone: false,
                has_read_access: Some(false),
                incident_display_mode: mode,
                incidents: Vec::new(),
                episodes: Vec::new(),
                announcements: Vec::new(),
                scheduled_maintenances: Vec::new(),
                last_build_date: Some(page.updated_at),
            }));
        }

        let now = Utc::now();
        let mut incidents = Vec::new();
        let mut episodes = Vec::new();

        if page.show_incidents || page.show_episodes {
            let monitors = self.load_status_page_resources(page.id).await?;
            if !monitors.monitor_uuids.is_empty() {
                let unresolved_states = self
                    .load_unresolved_incident_state_ids(page.project_id)
                    .await?;

                if page.show_incidents {
                    let since = now - Duration::days(page.incident_history_days);
                    let rows = sqlx::query(SHOWN_INCIDENTS_SQL)
                        .bind(page.project_id)
                        .bind(page.id)
                        .bind(&monitors.monitor_uuids)
                        .bind(page.only_show_scoped_incidents)
                        .bind(since)
                        .bind(now)
                        .bind(&unresolved_states)
                        .fetch_all(&self.pool)
                        .await?;
                    for row in rows {
                        incidents.push(StatusPageRssIncident {
                            id: row.try_get("id")?,
                            title: row.try_get("title")?,
                            description: row.try_get("description")?,
                            declared_at: row.try_get("declaredAt")?,
                            created_at: row.try_get("createdAt")?,
                        });
                    }
                }

                if page.show_episodes {
                    let since = now - Duration::days(page.episode_history_days);
                    let ep_rows = sqlx::query(SHOWN_EPISODES_SQL)
                        .bind(page.project_id)
                        .bind(page.id)
                        .bind(&monitors.monitor_uuids)
                        .bind(page.only_show_scoped_incidents)
                        .bind(since)
                        .bind(now)
                        .bind(&unresolved_states)
                        .fetch_all(&self.pool)
                        .await?;
                    let ep_uuids: Vec<Uuid> = ep_rows
                        .iter()
                        .filter_map(|row| row.try_get::<Uuid, _>("_id").ok())
                        .collect();

                    let mut member_ids_by_ep: HashMap<String, Vec<String>> = HashMap::new();
                    let mut member_titles_by_ep: HashMap<String, Vec<String>> = HashMap::new();

                    if !ep_uuids.is_empty() {
                        let member_rows = sqlx::query(EPISODE_MEMBER_INCIDENTS_SQL)
                            .bind(&ep_uuids)
                            .bind(page.project_id)
                            .bind(page.id)
                            .bind(&monitors.monitor_uuids)
                            .bind(page.only_show_scoped_incidents)
                            .fetch_all(&self.pool)
                            .await?;
                        let include_titles = page.show_related_incidents_on_episodes
                            && mode.links_incidents_and_episodes();
                        for mrow in member_rows {
                            let ep_id: String = mrow.try_get("episodeId")?;
                            let inc_id: String = mrow.try_get("incidentId")?;
                            let inc_title: String = mrow.try_get("title")?;
                            let ids = member_ids_by_ep.entry(ep_id.clone()).or_default();
                            if !ids.contains(&inc_id) {
                                ids.push(inc_id);
                                if include_titles {
                                    member_titles_by_ep
                                        .entry(ep_id)
                                        .or_default()
                                        .push(inc_title);
                                }
                            }
                        }
                    }

                    for row in ep_rows {
                        let ep_uuid: Uuid = row.try_get("_id")?;
                        let ep_id = ep_uuid.to_string();
                        let member_incident_ids =
                            member_ids_by_ep.remove(&ep_id).unwrap_or_default();
                        let related_incident_titles =
                            member_titles_by_ep.remove(&ep_id).unwrap_or_default();
                        episodes.push(StatusPageRssEpisode {
                            id: ep_id,
                            title: row.try_get("title")?,
                            description: row.try_get("description")?,
                            declared_at: row.try_get("declaredAt")?,
                            created_at: row.try_get("createdAt")?,
                            member_incident_ids,
                            related_incident_titles,
                        });
                    }
                }
            }
        }

        let mut announcements = Vec::new();
        if page.show_announcements {
            let since = now - Duration::days(page.announcement_history_days);
            let rows = sqlx::query(SHOWN_ANNOUNCEMENTS_SQL)
                .bind(page.project_id)
                .bind(page.id)
                .bind(since)
                .bind(now)
                .fetch_all(&self.pool)
                .await?;
            for row in rows {
                announcements.push(StatusPageRssAnnouncement {
                    id: row.try_get("id")?,
                    title: row.try_get("title")?,
                    description: row.try_get("description")?,
                    show_announcement_at: row.try_get("showAnnouncementAt")?,
                    created_at: row.try_get("createdAt")?,
                });
            }
        }

        let mut scheduled_maintenances = Vec::new();
        if page.show_scheduled_maintenance {
            let states = self.load_maintenance_states(page.project_id).await?;
            let active_or_waiting: Vec<Uuid> = states
                .iter()
                .filter(|s| {
                    is_maintenance_state_waiting_to_start(&states, s)
                        || is_maintenance_state_in_progress(&states, s)
                })
                .filter_map(|s| Uuid::parse_str(&s.id).ok())
                .collect();
            let since = now - Duration::days(page.scheduled_event_history_days);
            let rows = sqlx::query(SHOWN_MAINTENANCE_LIST_SQL)
                .bind(page.project_id)
                .bind(page.id)
                .bind(since)
                .bind(now)
                .bind(&active_or_waiting)
                .fetch_all(&self.pool)
                .await?;
            for row in rows.into_iter().take(MAINTENANCE_CALENDAR_MAX_EVENTS) {
                let id: Uuid = row.try_get("_id")?;
                scheduled_maintenances.push(StatusPageRssMaintenance {
                    id: id.to_string(),
                    title: row.try_get("title")?,
                    description: row
                        .try_get::<Option<String>, _>("description")?
                        .unwrap_or_default(),
                    starts_at: row.try_get("startsAt")?,
                    ends_at: row.try_get("endsAt")?,
                    created_at: row.try_get("createdAt")?,
                });
            }
        }

        Ok(Some(StatusPageRssFeedData {
            status_page_id,
            title: page.title,
            description: page.description,
            is_search_engine_indexing_enabled: indexing,
            is_open_to_everyone: page.is_open_to_everyone,
            has_read_access: Some(true),
            incident_display_mode: mode,
            incidents,
            episodes,
            announcements,
            scheduled_maintenances,
            last_build_date: Some(page.updated_at),
        }))
    }

    async fn maintenance_calendar_data_inner(
        &self,
        id_or_host: &str,
        is_preview: bool,
        event_id: Option<&str>,
        headers: &HeaderMap,
        client_ip: Option<IpAddr>,
    ) -> Result<Option<StatusPageMaintenanceFeedData>, sqlx::Error> {
        let Some(page) = self.load_feed_page(id_or_host).await? else {
            return Ok(None);
        };
        let status_page_id = if is_preview {
            id_or_host.to_string()
        } else {
            page.id.to_string()
        };

        let has_read_access = self
            .has_status_page_read_access(&page, headers, client_ip)
            .await?;

        if !has_read_access {
            return Ok(Some(StatusPageMaintenanceFeedData {
                status_page_id,
                page_title: page.title,
                is_open_to_everyone: false,
                has_read_access: Some(false),
                shows_maintenance: page.show_scheduled_maintenance,
                events: Vec::new(),
                empty_reason: Some(STATUS_PAGE_CALENDAR_PRIVATE_REASON.to_string()),
                is_truncated: false,
                last_modified: Some(page.updated_at),
            }));
        }

        if !page.show_scheduled_maintenance {
            return Ok(Some(StatusPageMaintenanceFeedData {
                status_page_id,
                page_title: page.title,
                is_open_to_everyone: page.is_open_to_everyone,
                has_read_access: Some(true),
                shows_maintenance: false,
                events: Vec::new(),
                empty_reason: None,
                is_truncated: false,
                last_modified: Some(page.updated_at),
            }));
        }

        let now = Utc::now();
        let states = self.load_maintenance_states(page.project_id).await?;
        let state_names: HashMap<String, String> = states
            .iter()
            .map(|s| (s.id.to_ascii_lowercase(), s.name.clone()))
            .collect();

        let event_rows = if let Some(raw_event_id) = event_id {
            let Ok(event_uuid) = Uuid::parse_str(raw_event_id) else {
                return Ok(Some(StatusPageMaintenanceFeedData {
                    status_page_id,
                    page_title: page.title,
                    is_open_to_everyone: page.is_open_to_everyone,
                    has_read_access: Some(true),
                    shows_maintenance: true,
                    events: Vec::new(),
                    empty_reason: None,
                    is_truncated: false,
                    last_modified: Some(page.updated_at),
                }));
            };
            sqlx::query(SHOWN_MAINTENANCE_ONE_SQL)
                .bind(page.project_id)
                .bind(page.id)
                .bind(event_uuid)
                .bind(now)
                .fetch_all(&self.pool)
                .await?
        } else {
            let active_or_waiting: Vec<Uuid> = states
                .iter()
                .filter(|s| {
                    is_maintenance_state_waiting_to_start(&states, s)
                        || is_maintenance_state_in_progress(&states, s)
                })
                .filter_map(|s| Uuid::parse_str(&s.id).ok())
                .collect();
            let since = now - Duration::days(page.scheduled_event_history_days);
            sqlx::query(SHOWN_MAINTENANCE_LIST_SQL)
                .bind(page.project_id)
                .bind(page.id)
                .bind(since)
                .bind(now)
                .bind(&active_or_waiting)
                .fetch_all(&self.pool)
                .await?
        };

        let is_truncated = event_id.is_none() && event_rows.len() > MAINTENANCE_CALENDAR_MAX_EVENTS;
        let kept_rows: Vec<PgRow> = event_rows
            .into_iter()
            .take(MAINTENANCE_CALENDAR_MAX_EVENTS)
            .collect();

        if kept_rows.is_empty() {
            return Ok(Some(StatusPageMaintenanceFeedData {
                status_page_id,
                page_title: page.title,
                is_open_to_everyone: page.is_open_to_everyone,
                has_read_access: Some(true),
                shows_maintenance: true,
                events: Vec::new(),
                empty_reason: None,
                is_truncated: false,
                last_modified: Some(page.updated_at),
            }));
        }

        let event_uuids: Vec<Uuid> = kept_rows
            .iter()
            .filter_map(|r| r.try_get::<Uuid, _>("_id").ok())
            .collect();

        let page_monitors = self.load_status_page_resources(page.id).await?;

        let mut monitors_by_event: HashMap<String, Vec<String>> = HashMap::new();
        for row in sqlx::query(MAINTENANCE_MONITORS_SQL)
            .bind(&event_uuids)
            .fetch_all(&self.pool)
            .await?
        {
            let eid: String = row.try_get("eventId")?;
            let mid: String = row.try_get("monitorId")?;
            monitors_by_event
                .entry(eid.to_ascii_lowercase())
                .or_default()
                .push(mid);
        }

        let mut timeline_states_by_event: HashMap<String, Vec<String>> = HashMap::new();
        for row in sqlx::query(MAINTENANCE_TIMELINES_SQL)
            .bind(&event_uuids)
            .fetch_all(&self.pool)
            .await?
        {
            let eid: String = row.try_get("eventId")?;
            let sid: String = row.try_get("stateId")?;
            timeline_states_by_event
                .entry(eid.to_ascii_lowercase())
                .or_default()
                .push(sid);
        }

        let mut labels_by_event: HashMap<String, Vec<String>> = HashMap::new();
        if page.show_scheduled_event_labels {
            for row in sqlx::query(MAINTENANCE_LABELS_SQL)
                .bind(&event_uuids)
                .fetch_all(&self.pool)
                .await?
            {
                let eid: String = row.try_get("eventId")?;
                let label_name: String = row.try_get("name")?;
                labels_by_event
                    .entry(eid.to_ascii_lowercase())
                    .or_default()
                    .push(label_name);
            }
        }

        let mut events = Vec::with_capacity(kept_rows.len());
        for row in kept_rows {
            let uuid: Uuid = row.try_get("_id")?;
            let id = uuid.to_string();
            let id_key = id.to_ascii_lowercase();
            let current_state_id: String = row.try_get("currentStateId")?;
            let state_name = state_names
                .get(&current_state_id.to_ascii_lowercase())
                .cloned();
            let timeline = timeline_states_by_event
                .get(&id_key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let is_called_off = is_maintenance_called_off(&states, &current_state_id, timeline);
            let event_monitor_ids = monitors_by_event
                .get(&id_key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let affects = affected_resource_labels(
                event_monitor_ids,
                &page_monitors.resources,
                &page_monitors.monitors_in_group,
            );
            let labels = labels_by_event.remove(&id_key).unwrap_or_default();
            let version: i32 = row.try_get("version")?;

            events.push(MaintenanceCalendarEvent {
                id,
                title: row.try_get("title")?,
                description: row.try_get("description")?,
                starts_at: row.try_get("startsAt")?,
                ends_at: row.try_get("endsAt")?,
                state_name,
                is_called_off,
                created_at: row.try_get("createdAt")?,
                updated_at: row.try_get("updatedAt")?,
                version: Some(i64::from(version)),
                affects,
                labels,
            });
        }

        Ok(Some(StatusPageMaintenanceFeedData {
            status_page_id,
            page_title: page.title,
            is_open_to_everyone: page.is_open_to_everyone,
            has_read_access: Some(true),
            shows_maintenance: true,
            events,
            empty_reason: None,
            is_truncated,
            last_modified: Some(page.updated_at),
        }))
    }
}

struct StatusPageFeedRow {
    id: Uuid,
    project_id: Uuid,
    title: String,
    description: String,
    updated_at: DateTime<Utc>,
    indexing_flag: Option<bool>,
    is_public_status_page: bool,
    ip_whitelist: Option<String>,
    enable_master_password: bool,
    has_master_password: bool,
    require_sso_for_login: bool,
    private_user_session_length_in_hours: Option<i32>,
    is_open_to_everyone: bool,
    show_incidents: bool,
    show_episodes: bool,
    group_incidents_by_episode: bool,
    show_related_incidents_on_episodes: bool,
    only_show_scoped_incidents: bool,
    incident_history_days: i64,
    episode_history_days: i64,
    show_announcements: bool,
    announcement_history_days: i64,
    show_scheduled_maintenance: bool,
    scheduled_event_history_days: i64,
    show_scheduled_event_labels: bool,
}

struct StatusPageMonitors {
    resources: Vec<StatusPageResourceMeta>,
    monitor_uuids: Vec<Uuid>,
    monitors_in_group: HashMap<String, Vec<String>>,
}

#[async_trait]
impl FrontendDomainResolver for PgFrontendResolver {
    async fn resolve_custom_domain(&self, raw_host: &str) -> Option<CustomDomainKind> {
        let name = custom_domain_name(raw_host);
        if name.is_empty() {
            return None;
        }
        // A dashboard's domain opens its dashboard whether or not it is verified.
        match self.domains.rows(DomainKind::Dashboard, &name).await {
            Ok(rows) => {
                if let Some(row) = rows.first() {
                    let dashboard_id = row.page_id.to_string();
                    return Some(CustomDomainKind::DashboardDomain { dashboard_id });
                }
            }
            Err(error) => {
                tracing::error!(%error, "Error checking if domain is a dashboard domain.");
                return None;
            }
        }
        // `isFormDomain` never fails: a read that fails says no.
        if is_valid_domain(&name)
            && self
                .domains
                .rows(DomainKind::Form, &name)
                .await
                .is_ok_and(|rows| !rows.is_empty())
        {
            return Some(CustomDomainKind::FormDomain);
        }
        match self.domains.rows(DomainKind::StatusPage, &name).await {
            Ok(rows) => on_verified_domain(&rows)
                .map(|status_page_id| CustomDomainKind::StatusPage { status_page_id }),
            Err(error) => {
                tracing::debug!(%error, "The status page domain lookup failed.");
                None
            }
        }
    }

    async fn resolve_status_page(
        &self,
        id_or_host: &str,
        is_preview_path: bool,
    ) -> Option<StatusPageDocumentMeta> {
        let asked = id_or_host;
        if asked.is_empty() {
            return None;
        }
        let seo = match self.status_page_seo(asked).await {
            Ok(Some(seo)) => seo,
            Ok(None) => return Some(StatusPageDocumentMeta::not_found()),
            Err(error) => {
                tracing::error!(%error, "Error getting status page data.");
                return None;
            }
        };
        let id = if is_preview_path {
            asked.to_string()
        } else {
            seo.id
        };
        let host = (!is_preview_path).then(|| asked.to_string());
        let (lang, dir) = status_page_language_head(seo.default_language.as_deref());
        Some(StatusPageDocumentMeta {
            bootstrap: host
                .as_deref()
                .and_then(|host| StatusPageBootstrap::for_page(&id, host, seo.is_open_to_everyone)),
            id,
            title: non_empty(Some(seo.title))
                .unwrap_or_else(|| DEFAULT_STATUS_PAGE_TITLE.to_string()),
            description: non_empty(seo.description)
                .unwrap_or_else(|| DEFAULT_STATUS_PAGE_DESCRIPTION.to_string()),
            favicon_url: status_page_favicon_url(asked),
            allow_search_engine_indexing: is_search_engine_indexing_allowed(
                is_preview_path,
                seo.indexing_flag,
            ),
            theme: public_page_theme_setting(seo.theme.as_deref()).to_string(),
            visual_theme: status_page_style_setting(seo.visual_theme.as_deref()).to_string(),
            lang,
            dir: dir.to_string(),
            has_custom_code: seo.has_custom_code,
            custom_code_classes: seo.custom_code_classes,
            host,
            is_open_to_everyone: seo.is_open_to_everyone,
            is_archived_or_missing: false,
        })
    }

    async fn resolve_public_dashboard(
        &self,
        id_or_host: &str,
        is_preview_path: bool,
    ) -> Option<PublicDashboardDocumentMeta> {
        let asked = id_or_host;
        if asked.is_empty() {
            return None;
        }
        let seo = match self.dashboard_seo(asked).await {
            Ok(Some(seo)) => seo,
            Ok(None) => return Some(PublicDashboardDocumentMeta::not_found()),
            Err(error) => {
                tracing::error!(%error, "Error getting public dashboard data.");
                return None;
            }
        };
        Some(PublicDashboardDocumentMeta {
            id: if is_preview_path {
                asked.to_string()
            } else {
                seo.id
            },
            title: seo.title,
            description: seo.description,
            // `getDashboardThemeHead(null)` follows the device.
            theme: seo.theme.unwrap_or("system").to_string(),
            is_private_or_missing: false,
        })
    }

    async fn form_name_on_custom_domain(
        &self,
        hostname: &str,
        client_ip: Option<&str>,
    ) -> Option<String> {
        self.form_name(hostname, client_ip)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "Could not read the form of a custom domain.");
                None
            })
    }

    async fn can_serve_status_page_customizations(
        &self,
        raw_host: &str,
        status_page_id: &str,
    ) -> bool {
        let Some(host) = normalize_request_host(raw_host) else {
            return false;
        };
        if is_primary_status_page_host(&host, &self.settings.host) || !is_uuid(status_page_id) {
            return false;
        }
        // The page's own domain, its CNAME and its domain verified; a read that fails says no.
        let asked = status_page_id.to_ascii_lowercase();
        let rows = self.domains.rows(DomainKind::StatusPage, &host).await;
        rows.unwrap_or_default().iter().any(|row| {
            row.is_cname_verified && row.is_domain_verified && row.page_id.to_string() == asked
        })
    }

    async fn needs_first_account_setup(&self) -> bool {
        if self.settings.billing_enabled || self.has_had_an_account.load(Ordering::Relaxed) {
            return false;
        }
        match sqlx::query_scalar::<_, bool>(AWAITING_FIRST_ACCOUNT)
            .fetch_one(&self.pool)
            .await
        {
            Ok(true) => true,
            Ok(false) => {
                self.has_had_an_account.store(true, Ordering::Relaxed);
                false
            }
            Err(error) => {
                tracing::warn!(%error, "Could not tell whether this server has an account yet; showing the usual sign-in page.");
                false
            }
        }
    }

    async fn read_session(&self, headers: &HeaderMap) -> Result<RequestSession, SessionReadError> {
        let Some(token) = request_access_token(headers) else {
            return Ok(RequestSession::None);
        };
        let claims = match self.auth.resolve_user_session(token).await {
            Ok(claims) => claims,
            Err(DbError::NotAuthenticated(message)) if message == INVALID_TOKEN_MESSAGE => {
                return Ok(RequestSession::Invalid);
            }
            Err(error) => return Err(session_read_error(&error)),
        };
        // A blocked person's session is what their token says (`{ kind: "blocked" }`): the
        // server is not asked whether they are a master admin still. Whether they are blocked
        // was read with the session, and is kept with it.
        let is_blocked = self.auth.is_user_blocked(&claims.user_id).await;
        let is_master_admin = if matches!(is_blocked, Ok(true)) {
            let now_ms = chrono::Utc::now().timestamp_millis();
            decode_session_token(token, self.auth.signing_key(), now_ms)
                .map_or(claims.is_master_admin, |token| token.is_master_admin)
        } else {
            claims.is_master_admin
        };
        Ok(RequestSession::Signed { is_master_admin })
    }

    async fn load_status_page_rss_data(
        &self,
        id_or_host: &str,
        is_preview: bool,
        headers: &HeaderMap,
        client_ip: Option<IpAddr>,
    ) -> Option<StatusPageRssFeedData> {
        if id_or_host.is_empty() {
            return None;
        }
        match self
            .rss_data_inner(id_or_host, is_preview, headers, client_ip)
            .await
        {
            Ok(data) => data,
            Err(error) => {
                tracing::error!(%error, "Error loading status page RSS feed data.");
                None
            }
        }
    }

    async fn load_status_page_maintenance_calendar_data(
        &self,
        id_or_host: &str,
        is_preview: bool,
        event_id: Option<&str>,
        headers: &HeaderMap,
        client_ip: Option<IpAddr>,
    ) -> Option<StatusPageMaintenanceFeedData> {
        if id_or_host.is_empty() {
            return None;
        }
        match self
            .maintenance_calendar_data_inner(id_or_host, is_preview, event_id, headers, client_ip)
            .await
        {
            Ok(data) => data,
            Err(error) => {
                tracing::error!(%error, "Error loading status page maintenance calendar data.");
                None
            }
        }
    }
}

/// Extracts and percent-decodes the named cookie value from `Cookie` headers.
fn extract_cookie_value(headers: &HeaderMap, cookie_name: &str) -> Option<String> {
    let raw = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|cookies| cookies.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find(|(name, value)| *name == cookie_name && !value.is_empty())
        .map(|(_, value)| value)?;
    let decoded = percent_decode_str(raw).decode_utf8_lossy().into_owned();
    (!decoded.is_empty()).then_some(decoded)
}

/// Verifies a status page private user / SSO session cookie (`user-token-{statusPageId}`),
/// mirroring `StatusPageService.findSignedInSession` + `JSONWebToken.isFor(StatusPageSession)`.
fn verify_status_page_session_cookie(
    headers: &HeaderMap,
    status_page_id: Uuid,
    signing_key: &str,
    now_ms: i64,
) -> Option<(Uuid, Uuid)> {
    let cookie_name = format!("user-token-{status_page_id}");
    let token = extract_cookie_value(headers, &cookie_name)?;
    let claims = verify_claims(&token, signing_key, now_ms).ok()?;

    let claimed_page = object_id_text(claims.get("statusPageId"));
    let claimed_session = object_id_text(claims.get("sessionId"));
    let claimed_user = object_id_text(claims.get("userId"));
    if claimed_page.is_empty() {
        return None;
    }

    match claims.get("purpose") {
        Some(Value::String(p)) if p == STATUS_PAGE_SESSION_PURPOSE => {}
        None if !claimed_session.is_empty() => {}
        _ => return None,
    }

    let token_page_id = Uuid::parse_str(&claimed_page).ok()?;
    if token_page_id != status_page_id {
        return None;
    }
    let session_id = Uuid::parse_str(&claimed_session).ok()?;
    let user_id = Uuid::parse_str(&claimed_user).ok()?;
    Some((session_id, user_id))
}

/// Verifies a status page master-password cookie (`status-page-master-password-{statusPageId}`),
/// mirroring `StatusPageService.hasValidMasterPasswordCookie`.
fn verify_master_password_cookie(
    headers: &HeaderMap,
    status_page_id: Uuid,
    signing_key: &str,
    now_ms: i64,
) -> bool {
    let cookie_name = format!("{STATUS_PAGE_MASTER_PASSWORD_COOKIE_PREFIX}{status_page_id}");
    let Some(token) = extract_cookie_value(headers, &cookie_name) else {
        return false;
    };
    let Ok(claims) = verify_claims(&token, signing_key, now_ms) else {
        return false;
    };
    let claimed_page = object_id_text(claims.get("statusPageId"));
    let Ok(token_page_id) = Uuid::parse_str(&claimed_page) else {
        return false;
    };
    let claimed_type = claims.get("type").and_then(Value::as_str);
    token_page_id == status_page_id && claimed_type == Some(STATUS_PAGE_MASTER_PASSWORD_TYPE)
}

/// Normalizes an IPv4-mapped IPv6 address (`::ffff:1.2.3.4`) into its IPv4 form.
fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        IpAddr::V4(v4) => IpAddr::V4(v4),
    }
}

/// Checks whether `client_ip` matches any line in a newline-separated status page `ipWhitelist`
/// (exact IPv4/IPv6 match or IPv4/IPv6 CIDR match; preserves Node's non-widening `/0` behavior).
pub fn is_ip_in_whitelist(client_ip: IpAddr, whitelist_raw: &str) -> bool {
    let normalized_client = normalize_ip(client_ip);
    for raw_line in whitelist_raw.lines() {
        let entry = raw_line.trim();
        if entry.is_empty() {
            continue;
        }
        if let Some((net_str, prefix_str)) = entry.split_once('/') {
            let Ok(prefix) = prefix_str.trim().parse::<u32>() else {
                continue;
            };
            match (normalized_client, net_str.trim().parse::<IpAddr>()) {
                (IpAddr::V4(ip_v4), Ok(IpAddr::V4(net_v4)))
                    if prefix <= 32 && ipv4_cidr_matches(ip_v4, net_v4, prefix) =>
                {
                    return true;
                }
                (IpAddr::V6(ip_v6), Ok(IpAddr::V6(net_v6)))
                    if prefix <= 128 && ipv6_cidr_matches(ip_v6, net_v6, prefix) =>
                {
                    return true;
                }
                _ => {}
            }
            continue;
        }
        if let Ok(entry_ip) = entry.parse::<IpAddr>() {
            if normalize_ip(entry_ip) == normalized_client {
                return true;
            }
        }
    }
    false
}

fn ipv4_cidr_matches(ip: Ipv4Addr, network: Ipv4Addr, prefix: u32) -> bool {
    let ip_u32 = u32::from(ip);
    let net_u32 = u32::from(network);
    // Match Node's IP.isInWhitelist: `/0` degenerates to exact match rather than widening to 0.0.0.0/0.
    if prefix == 0 {
        return ip_u32 == net_u32;
    }
    let mask = !0u32 << (32 - prefix);
    (ip_u32 & mask) == (net_u32 & mask)
}

fn ipv6_cidr_matches(ip: Ipv6Addr, network: Ipv6Addr, prefix: u32) -> bool {
    let ip_u128 = u128::from(ip);
    let net_u128 = u128::from(network);
    if prefix == 0 {
        return ip_u128 == net_u128;
    }
    let mask = !0u128 << (128 - prefix);
    (ip_u128 & mask) == (net_u128 & mask)
}

#[cfg(test)]
mod access_tests {
    use super::*;

    #[test]
    fn ip_whitelist_handles_exact_cidr_mapped_ipv6_and_zero_prefix() {
        let v4: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 10, 42));
        assert!(is_ip_in_whitelist(v4, "10.0.0.1\n192.168.10.42\n"));
        assert!(is_ip_in_whitelist(v4, "192.168.10.0/24"));
        assert!(!is_ip_in_whitelist(v4, "192.168.11.0/24"));
        // `/0` does not widen to all addresses (Node parity).
        assert!(!is_ip_in_whitelist(v4, "0.0.0.0/0"));
        // IPv4-mapped IPv6 normalizes cleanly to IPv4.
        let mapped_v6: IpAddr = IpAddr::V6(Ipv4Addr::new(192, 168, 10, 42).to_ipv6_mapped());
        assert!(is_ip_in_whitelist(mapped_v6, "192.168.10.0/24"));
        // Pure IPv6 exact + CIDR
        let v6: IpAddr = IpAddr::V6(Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 0x42));
        assert!(is_ip_in_whitelist(v6, "2001:db8::/32"));
        assert!(!is_ip_in_whitelist(v6, "2001:db9::/32"));
        assert!(!is_ip_in_whitelist(v4, "   \n\n  "));
    }
}
