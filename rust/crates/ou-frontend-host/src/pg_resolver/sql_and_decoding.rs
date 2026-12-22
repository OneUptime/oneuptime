//! SQL queries and PostgreSQL row decoders for [`super::PgFrontendResolver`].

use super::*;

/// What `PgAuthResolver` answers a token that does not verify, has expired, or whose session
/// has ended (Node's `{ kind: "invalid" }`).
pub(super) const INVALID_TOKEN_MESSAGE: &str =
    "AccessToken is invalid or expired. Please refresh your token.";

/// `UserService.isAwaitingFirstAccount`: no user and no project.
pub(super) const AWAITING_FIRST_ACCOUNT: &str = r#"
SELECT NOT EXISTS (SELECT 1 FROM "User" WHERE "deletedAt" IS NULL)
   AND NOT EXISTS (SELECT 1 FROM "Project" WHERE "deletedAt" IS NULL)"#;

/// What `StatusPageAPI.readSeoEntry` reads of a page, and whether a master admin blocked its
/// project (`BlockedProjectStatusPages.isStatusPageOfBlockedProject`). Whether a master
/// password is set is read, never the password.
pub(super) const STATUS_PAGE_SEO: &str = r#"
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
pub(super) const DASHBOARD_SEO: &str = r#"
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
pub(super) const FORM_OF_DOMAIN: &str = r#"
SELECT f."projectId"::text AS "projectId", f."name", f."isEnabled", f."ipWhitelist"
FROM "Form" f
WHERE f."deletedAt" IS NULL AND f."shareKey" = (
  SELECT linked."shareKey" FROM "Form" linked
  WHERE linked."_id" = $1::uuid AND linked."deletedAt" IS NULL
)
LIMIT 1"#;

/// StatusPage row for RSS and scheduled maintenance calendar feeds, including project block check.
pub(super) const STATUS_PAGE_FEED_ROW: &str = r#"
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
pub(super) const STATUS_PAGE_RESOURCES_SQL: &str = r#"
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
pub(super) const MONITOR_GROUP_RESOURCES_SQL: &str = r#"
SELECT
  mgr."monitorGroupId"::text AS "monitorGroupId",
  mgr."monitorId"::text AS "monitorId"
FROM "MonitorGroupResource" mgr
INNER JOIN "Monitor" m
  ON m."_id" = mgr."monitorId" AND m."deletedAt" IS NULL AND m."isArchived" = false
WHERE mgr."monitorGroupId" = ANY($1)
  AND mgr."deletedAt" IS NULL"#;

/// Project incident states (to identify unresolved states).
pub(super) const INCIDENT_STATES_SQL: &str = r#"
SELECT "_id", "order", "isResolvedState"
FROM "IncidentState"
WHERE "projectId" = $1 AND "deletedAt" IS NULL"#;

/// Incidents shown on a status page (visibility, privacy, monitors, scope, history or unresolved).
pub(super) const SHOWN_INCIDENTS_SQL: &str = r#"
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
pub(super) const SHOWN_EPISODES_SQL: &str = r#"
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
pub(super) const EPISODE_MEMBER_INCIDENTS_SQL: &str = r#"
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
pub(super) const SHOWN_ANNOUNCEMENTS_SQL: &str = r#"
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
pub(super) const SCHEDULED_MAINTENANCE_STATES_SQL: &str = r#"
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
pub(super) const SHOWN_MAINTENANCE_LIST_SQL: &str = r#"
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
pub(super) const SHOWN_MAINTENANCE_ONE_SQL: &str = r#"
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
pub(super) const MAINTENANCE_MONITORS_SQL: &str = r#"
SELECT
  "scheduledMaintenanceId"::text AS "eventId",
  "monitorId"::text AS "monitorId"
FROM "ScheduledMaintenanceMonitor"
WHERE "scheduledMaintenanceId" = ANY($1)"#;

/// State timeline entries for a batch of scheduled maintenance events (used to detect called-off events).
pub(super) const MAINTENANCE_TIMELINES_SQL: &str = r#"
SELECT
  "scheduledMaintenanceId"::text AS "eventId",
  "scheduledMaintenanceStateId"::text AS "stateId"
FROM "ScheduledMaintenanceStateTimeline"
WHERE "scheduledMaintenanceId" = ANY($1)
  AND "deletedAt" IS NULL
  AND COALESCE("startsAt", "createdAt") IS NOT NULL"#;

/// Labels linked to a batch of scheduled maintenance events.
pub(super) const MAINTENANCE_LABELS_SQL: &str = r#"
SELECT
  sml."scheduledMaintenanceId"::text AS "eventId",
  l."name"
FROM "ScheduledMaintenanceLabel" sml
INNER JOIN "Label" l ON l."_id" = sml."labelId" AND l."deletedAt" IS NULL
WHERE sml."scheduledMaintenanceId" = ANY($1)"#;

/// Active signed-in status page private user session (matches `StatusPageService.findSignedInSession`
/// + `StatusPagePrivateUserSessionService.addSignInRule`).
pub(super) const STATUS_PAGE_PRIVATE_SESSION_SQL: &str = r#"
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

pub(super) const STATUS_PAGE_SESSION_PURPOSE: &str = "status-page-session";
pub(super) const STATUS_PAGE_MASTER_PASSWORD_COOKIE_PREFIX: &str = "status-page-master-password-";
pub(super) const STATUS_PAGE_MASTER_PASSWORD_TYPE: &str = "status-page-master-password";
pub(super) const STATUS_PAGE_LOGIN_CODE_PURPOSE_KEY: &str = "oneuptimeStatusPageSessionPurpose";
pub(super) const STATUS_PAGE_LOGIN_CODE_PURPOSE_VALUE: &str = "login-code";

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
    pub(super) pool: PgPool,
    /// The custom domains' rows, read as the certificate route reads them.
    pub(super) domains: PgCustomDomainLookup,
    pub(super) auth: Arc<PgAuthResolver>,
    pub(super) settings: PgFrontendSettings,
    /// Whether this server has had an account: it then never waits for one again.
    pub(super) has_had_an_account: AtomicBool,
}

/// What `StatusPageAPI.getSeoByIdOrDomain` answers of a page that answers.
pub(super) struct StatusPageSeo {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) description: Option<String>,
    pub(super) default_language: Option<String>,
    pub(super) indexing_flag: Option<bool>,
    pub(super) theme: Option<String>,
    pub(super) visual_theme: Option<String>,
    pub(super) has_custom_code: bool,
    pub(super) custom_code_classes: Option<Vec<String>>,
    pub(super) is_open_to_everyone: bool,
}

/// What `DashboardAPI.getSeoByIdOrDomain` answers of a dashboard that answers.
pub(super) struct DashboardSeo {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) description: String,
    /// The theme's head setting; `None` where the answer names none (an address the
    /// dashboard's IP allowlist refuses).
    pub(super) theme: Option<&'static str>,
}

/// A text that is not empty, as JavaScript's `||` takes it.
pub(super) fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

/// `getStatusPagePublicName`: the page's title, trimmed, else its name, trimmed.
pub(super) fn status_page_public_name(page_title: Option<&str>, name: Option<&str>) -> String {
    let title = js_trim(page_title.unwrap_or_default());
    if title.is_empty() {
        js_trim(name.unwrap_or_default()).to_string()
    } else {
        title.to_string()
    }
}

/// The page the first of a name's rows on a verified domain opens: what
/// `findOneBy({ fullDomain, domain: { isVerified: true } })` finds.
pub(super) fn on_verified_domain(rows: &[CustomDomainRow]) -> Option<String> {
    rows.iter()
        .find(|row| row.is_domain_verified)
        .map(|row| row.page_id.to_string())
}

/// `readSeoEntry` of the row read, or `None` for an archived page or a blocked project's.
pub(super) fn status_page_seo_of(row: &PgRow) -> Result<Option<StatusPageSeo>, sqlx::Error> {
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
pub(super) fn dashboard_seo_of(row: &PgRow) -> Result<Option<DashboardSeo>, sqlx::Error> {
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
pub(super) fn session_read_error(error: &DbError) -> SessionReadError {
    SessionReadError {
        status: StatusCode::from_u16(error.http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        message: error.to_string(),
    }
}
