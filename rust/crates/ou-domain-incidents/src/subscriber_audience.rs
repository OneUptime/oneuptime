//! Who an incident's status page notifications would reach (`POST /incident/subscriber-audience`),
//! matching Node's `IncidentSubscriberAudienceBuilder` (`Common/Server/Utils/StatusPage/IncidentSubscriberAudienceBuilder.ts`),
//! `IncidentStatusPageScope`, `StatusPageSubscriberService.countActiveSubscribersByChannel`, and
//! `SubscriberRestrictionSql`.
//!
//! Answers Node's exact `IncidentSubscriberAudienceResult` JSON shape:
//! - `hasMonitors`, `isScoped`, `isHiddenFromStatusPages`
//! - `statusPages`: notified pages the caller may read, each with `subscriberCounts`
//!   (`email`, `sms`, `slack`, `microsoftTeams`, `webhook`)
//! - `hiddenStatusPageCount`: notified pages the caller may not read (label-scoped status pages)
//! - `excludedStatusPages`: pages listing the incident's monitors that will not be notified, with
//!   `reason` (`OutsideIncidentScope`, `OnlyShowsScopedIncidents`, `HidesIncidents`,
//!   `NotificationsOff`, `AlreadyNotified`)
//! - `selectedStatusPagesNotListingMonitors`: pages the incident is limited to that list none of
//!   its monitors (all of them when the incident has no monitors)
//!
//! An incident that is not saved yet is asked about with the monitors that the caller may create
//! it with.

use crate::incidents_api::{id_text, parse_uuid_list};
use crate::owner_rule_preview::assert_may_be_named;
use crate::state::{holds_any_permission, parse_uuid, DomainError, IncidentsDomainState};
use crate::state_timeline::can_access_related_record;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_wire::LIMIT_PER_PROJECT;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Maximum monitor or status page IDs accepted per request (`IncidentSubscriberAudience.maxIdsPerRequest`).
pub const MAX_SUBSCRIBER_AUDIENCE_IDS: usize = 1000;

/// The answer to a monitor that is not the project's, or that the caller may not name.
const MONITORS_NOT_FOUND: &str = "One or more of these monitors were not found in this project.";

/// Who may see an incident's subscriber audience (`IncidentSubscriberAudienceBuilder.PERMISSIONS`).
pub const SUBSCRIBER_AUDIENCE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "IncidentAdmin",
    "IncidentMember",
    "CreateProjectIncident",
    "EditProjectIncident",
    "CreateIncidentPublicNote",
];

/// Refusal when the caller holds none of [`SUBSCRIBER_AUDIENCE_PERMISSIONS`].
pub const SUBSCRIBER_AUDIENCE_REFUSAL: &str = "You do not have permission to see who this incident's status page notifications would reach. You need one of these permissions: Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Create Incident, Edit Incident, Create Incident Public Note.";

/// Permissions that grant read access to `Incident` (used only by the in-memory fallback when
/// PostgreSQL / `PgService` is absent).
const INCIDENT_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "IncidentAdmin",
    "IncidentMember",
    "IncidentViewer",
    "ReadProjectIncident",
    "ReadAllOperationalResources",
];

/// Permissions that grant read access to `StatusPage` (used only by the in-memory fallback when
/// PostgreSQL / `PgService` is absent).
const STATUS_PAGE_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "StatusPageAdmin",
    "StatusPageMember",
    "StatusPageViewer",
    "ReadProjectStatusPage",
    "ReadAllOperationalResources",
];

/// Active subscriber counts per channel (`IncidentSubscriberAudienceCounts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriberAudienceCounts {
    pub email: usize,
    pub sms: usize,
    pub slack: usize,
    pub microsoft_teams: usize,
    pub webhook: usize,
}

/// A named status page entry (`IncidentSubscriberAudienceNamedStatusPage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriberAudienceNamedStatusPage {
    pub status_page_id: String,
    pub name: String,
}

/// A status page that will be notified (`IncidentSubscriberAudienceStatusPage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriberAudienceStatusPage {
    pub status_page_id: String,
    pub name: String,
    pub subscriber_counts: SubscriberAudienceCounts,
}

/// Why a status page listing the incident's monitors will not be notified
/// (`IncidentSubscriberAudienceExclusionReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubscriberAudienceExclusionReason {
    OutsideIncidentScope,
    OnlyShowsScopedIncidents,
    HidesIncidents,
    NotificationsOff,
    AlreadyNotified,
}

/// A status page listing the incident's monitors that will not be notified
/// (`IncidentSubscriberAudienceExcludedStatusPage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriberAudienceExcludedStatusPage {
    pub status_page_id: String,
    pub name: String,
    pub reason: SubscriberAudienceExclusionReason,
}

/// Full response returned by `POST /incident/subscriber-audience`
/// (`IncidentSubscriberAudienceResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncidentSubscriberAudienceResult {
    pub has_monitors: bool,
    pub is_scoped: bool,
    pub is_hidden_from_status_pages: bool,
    pub status_pages: Vec<SubscriberAudienceStatusPage>,
    pub hidden_status_page_count: usize,
    pub excluded_status_pages: Vec<SubscriberAudienceExcludedStatusPage>,
    pub selected_status_pages_not_listing_monitors: Vec<SubscriberAudienceNamedStatusPage>,
}

/// Parsed request payload for `POST /incident/subscriber-audience`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubscriberAudienceRequest {
    Incident {
        incident_id: String,
        exclude_status_pages_notified_on_creation: bool,
    },
    Draft {
        monitor_ids: Vec<String>,
        status_page_ids: Vec<String>,
    },
}

/// Parses and validates the body of `POST /incident/subscriber-audience`
/// (`IncidentAPI.parseSubscriberAudienceRequest`).
pub fn parse_subscriber_audience_request(
    body_map: &Map<String, Value>,
) -> Result<SubscriberAudienceRequest, DomainError> {
    let has_incident_id = body_map.get("incidentId").is_some_and(|v| !v.is_null());
    let has_draft = body_map.get("monitorIds").is_some_and(|v| !v.is_null())
        || body_map.get("statusPageIds").is_some_and(|v| !v.is_null());

    if has_incident_id && has_draft {
        return Err(DomainError::BadData(
            "Send either incidentId, or monitorIds and statusPageIds - not both.".to_string(),
        ));
    }
    if !has_incident_id && !has_draft {
        return Err(DomainError::BadData(
            "Send incidentId, or monitorIds and statusPageIds.".to_string(),
        ));
    }

    if has_incident_id {
        let raw_id = body_map
            .get("incidentId")
            .and_then(id_text)
            .ok_or_else(|| DomainError::BadData("incidentId must be a valid ID.".to_string()))?;
        let incident_id = parse_uuid(raw_id, "incidentId must be a valid ID.")?;
        let exclude_status_pages_notified_on_creation = body_map
            .get("excludeStatusPagesNotifiedOnCreation")
            .and_then(Value::as_bool)
            == Some(true);
        return Ok(SubscriberAudienceRequest::Incident {
            incident_id,
            exclude_status_pages_notified_on_creation,
        });
    }

    let monitor_ids = dedupe_lower(parse_uuid_list(
        body_map.get("monitorIds"),
        "monitorIds",
        MAX_SUBSCRIBER_AUDIENCE_IDS,
    )?);
    let status_page_ids = dedupe_lower(parse_uuid_list(
        body_map.get("statusPageIds"),
        "statusPageIds",
        MAX_SUBSCRIBER_AUDIENCE_IDS,
    )?);
    Ok(SubscriberAudienceRequest::Draft {
        monitor_ids,
        status_page_ids,
    })
}

/// Computes `IncidentSubscriberAudienceResult` for `project_id`, using PostgreSQL + `PgService`
/// when connected or the in-memory reference store in unit tests.
pub async fn build_subscriber_audience(
    state: &IncidentsDomainState,
    project_id: &str,
    props: &InteractionProps,
    request: SubscriberAudienceRequest,
) -> Result<IncidentSubscriberAudienceResult, DomainError> {
    if let Some(pool) = state.incidents_store.pg_pool() {
        build_subscriber_audience_pg(state, pool, project_id, props, request).await
    } else {
        build_subscriber_audience_in_memory(state, project_id, props, request).await
    }
}

#[derive(Debug, Clone)]
struct LoadedStatusPage {
    id: String,
    name: String,
    page_title: String,
    send_subscriber_notifications: bool,
    show_incidents_on_status_page: bool,
    only_show_scoped_incidents: bool,
}

impl LoadedStatusPage {
    fn sort_name(&self) -> &str {
        let name = self.name.trim();
        if !name.is_empty() {
            name
        } else {
            self.page_title.trim()
        }
    }
}

struct AudienceInputs {
    has_monitors: bool,
    is_scoped: bool,
    monitor_ids: Vec<Uuid>,
    scoped_status_page_ids: Vec<String>,
    is_hidden_from_status_pages: bool,
    already_notified_status_page_ids: Vec<String>,
}

fn pg_err(context: &'static str, err: sqlx::Error) -> DomainError {
    DomainError::Internal(format!("subscriber audience ({context}): {err}"))
}

fn dedupe_lower(ids: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let lower = id.trim().to_lowercase();
        if !lower.is_empty() && seen.insert(lower.clone()) {
            out.push(lower);
        }
    }
    out
}

fn normalize_json_status_page_ids(value: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        let candidate = item
            .as_str()
            .or_else(|| {
                item.as_object().and_then(|o| {
                    o.get("_id")
                        .or_else(|| o.get("value"))
                        .and_then(Value::as_str)
                })
            })
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(raw) = candidate {
            let lower = raw.to_lowercase();
            if seen.insert(lower.clone()) {
                out.push(lower);
            }
        }
    }
    out
}

/// Natural, case-insensitive comparison matching JS
/// `a.localeCompare(b, "en", { sensitivity: "base", numeric: true })`.
pub(crate) fn compare_names_natural(a: &str, b: &str) -> Ordering {
    let mut a_chars = a.chars().peekable();
    let mut b_chars = b.chars().peekable();
    loop {
        match (a_chars.peek().copied(), b_chars.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ac), Some(bc)) if ac.is_ascii_digit() && bc.is_ascii_digit() => {
                let mut a_digits = String::new();
                while let Some(&c) = a_chars.peek() {
                    if c.is_ascii_digit() {
                        a_digits.push(c);
                        a_chars.next();
                    } else {
                        break;
                    }
                }
                let mut b_digits = String::new();
                while let Some(&c) = b_chars.peek() {
                    if c.is_ascii_digit() {
                        b_digits.push(c);
                        b_chars.next();
                    } else {
                        break;
                    }
                }
                let a_trimmed = a_digits.trim_start_matches('0');
                let b_trimmed = b_digits.trim_start_matches('0');
                let cmp = a_trimmed
                    .len()
                    .cmp(&b_trimmed.len())
                    .then_with(|| a_trimmed.cmp(b_trimmed));
                if cmp != Ordering::Equal {
                    return cmp;
                }
            }
            (Some(ac), Some(bc)) => {
                a_chars.next();
                b_chars.next();
                let cmp = ac.to_lowercase().cmp(bc.to_lowercase());
                if cmp != Ordering::Equal {
                    return cmp;
                }
            }
        }
    }
}

fn compare_status_pages_by_name(a: &LoadedStatusPage, b: &LoadedStatusPage) -> Ordering {
    compare_names_natural(a.sort_name(), b.sort_name()).then_with(|| a.id.cmp(&b.id))
}

fn reader_pg_service(state: &IncidentsDomainState, pool: &PgPool) -> Arc<PgService> {
    if let Some(service) = state.record_service() {
        return service;
    }
    let config = PgServiceConfig {
        encryption_secret: state.encryption_secret.clone(),
        ..PgServiceConfig::without_key()
    };
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        config,
    ))
}

async fn caller_team_ids_pg(
    pool: &PgPool,
    project_uuid: Uuid,
    props: &InteractionProps,
) -> Vec<String> {
    let Some(user_id) = props
        .user_id
        .as_deref()
        .and_then(|u| Uuid::parse_str(u.trim()).ok())
    else {
        return Vec::new();
    };
    sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "teamId"
           FROM "TeamMember"
           WHERE "projectId" = $1
             AND "userId" = $2
             AND "hasAcceptedInvitation" = TRUE
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_uuid)
    .bind(user_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|id| id.to_string())
    .collect()
}

async fn load_incident_inputs_pg(
    state: &IncidentsDomainState,
    pool: &PgPool,
    service: &PgService,
    project_uuid: Uuid,
    props: &InteractionProps,
    incident_id: &str,
    exclude_notified_on_creation: bool,
) -> Result<AudienceInputs, DomainError> {
    let project_id = project_uuid.to_string();
    let inc_uuid = Uuid::parse_str(incident_id)
        .map_err(|_| DomainError::BadData("incidentId must be a valid ID.".to_string()))?;
    let incident_table = find_table("Incident")
        .ok_or_else(|| DomainError::Internal("Incident table metadata missing".to_string()))?;

    // Check caller may read this incident (table RBAC, label-scoped permissions, and privacy hooks
    // when wired via `state.record_service()`).
    let query = Map::from_iter([
        ("_id".to_string(), json!(inc_uuid.to_string())),
        ("projectId".to_string(), json!(project_uuid.to_string())),
    ]);
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let visible_rows = service
        .find_by(
            incident_table,
            query,
            Some(&select),
            None,
            0,
            1,
            props,
            false,
        )
        .await
        .map_err(|err| match err {
            DbError::NotAuthorized(msg) => DomainError::NotAuthorized(msg),
            other => DomainError::Internal(format!("subscriber audience incident read: {other}")),
        })?;
    if visible_rows.rows.is_empty() {
        return Err(DomainError::NotFound("Incident not found".to_string()));
    }

    // When `state.record_service()` is not wired (lightweight store tests without model hooks),
    // also enforce private-incident visibility against the caller's teams & ownership.
    if state.record_service().is_none() {
        if let Some(inc) = state.incidents_store.get_incident(incident_id).await? {
            let teams = caller_team_ids_pg(pool, project_uuid, props).await;
            if !can_access_related_record(&inc.privacy, &project_id, props, &teams) {
                return Err(DomainError::NotFound("Incident not found".to_string()));
            }
        }
    }

    // Read scope, visibility, monitors, and already-notified pages as root once the caller has been
    // proven able to read the incident (`IncidentSubscriberAudienceBuilder.getInputsForIncident`).
    let row = sqlx::query(
        r#"SELECT "isVisibleOnStatusPage", "isPrivate", "isScopedToStatusPages",
                  "statusPagesNotifiedOnCreation"
           FROM "Incident"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_uuid)
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_err("load_incident", e))?
    .ok_or_else(|| DomainError::NotFound("Incident not found".to_string()))?;

    let is_visible_on_status_page: bool = row
        .try_get::<Option<bool>, _>("isVisibleOnStatusPage")
        .ok()
        .flatten()
        .unwrap_or(true);
    let is_private: bool = row
        .try_get::<Option<bool>, _>("isPrivate")
        .ok()
        .flatten()
        .unwrap_or(false);
    let is_scoped_to_status_pages: bool = row
        .try_get::<Option<bool>, _>("isScopedToStatusPages")
        .ok()
        .flatten()
        .unwrap_or(false);
    let notified_raw: Option<Value> = row.try_get("statusPagesNotifiedOnCreation").ok().flatten();

    let monitor_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "monitorId"
           FROM "IncidentMonitor"
           WHERE "incidentId" = $1"#,
    )
    .bind(inc_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_err("incident_monitors", e))?;

    let scoped_status_page_ids: Vec<String> = if is_scoped_to_status_pages {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT DISTINCT "statusPageId"
               FROM "IncidentStatusPage"
               WHERE "incidentId" = $1"#,
        )
        .bind(inc_uuid)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_err("incident_status_pages", e))?;
        dedupe_lower(ids.into_iter().map(|id| id.to_string()).collect())
    } else {
        Vec::new()
    };

    let already_notified_status_page_ids = if exclude_notified_on_creation {
        normalize_json_status_page_ids(notified_raw.as_ref())
    } else {
        Vec::new()
    };

    Ok(AudienceInputs {
        has_monitors: !monitor_ids.is_empty(),
        is_scoped: is_scoped_to_status_pages,
        monitor_ids,
        scoped_status_page_ids,
        is_hidden_from_status_pages: !is_visible_on_status_page || is_private,
        already_notified_status_page_ids,
    })
}

async fn load_draft_inputs_pg(
    pool: &PgPool,
    service: &PgService,
    project_uuid: Uuid,
    props: &InteractionProps,
    monitor_ids: Vec<String>,
    status_page_ids: Vec<String>,
) -> Result<AudienceInputs, DomainError> {
    let monitor_uuids: Vec<Uuid> = monitor_ids
        .iter()
        .map(|id| {
            Uuid::parse_str(id)
                .map_err(|_| DomainError::BadData("monitorIds must be a valid ID.".to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let status_page_uuids: Vec<Uuid> = status_page_ids
        .iter()
        .map(|id| {
            Uuid::parse_str(id)
                .map_err(|_| DomainError::BadData("statusPageIds must be a valid ID.".to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;

    if !monitor_uuids.is_empty() {
        let found: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Monitor"
               WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(&monitor_uuids)
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_err("verify_monitors", e))?;
        let found_set: HashSet<Uuid> = found.into_iter().collect();
        if !monitor_uuids.iter().all(|id| found_set.contains(id)) {
            return Err(DomainError::BadData(MONITORS_NOT_FOUND.to_string()));
        }
        let named = ("monitors", json!(monitor_ids));
        assert_may_be_named(service, "Incident", named, props, MONITORS_NOT_FOUND).await?;
    }

    if !status_page_uuids.is_empty() {
        let found: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "StatusPage"
               WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(&status_page_uuids)
        .bind(project_uuid)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_err("verify_status_pages", e))?;
        let found_set: HashSet<Uuid> = found.into_iter().collect();
        if !status_page_uuids.iter().all(|id| found_set.contains(id)) {
            return Err(DomainError::BadData(
                "One or more of these status pages were not found in this project.".to_string(),
            ));
        }
    }

    Ok(AudienceInputs {
        has_monitors: !monitor_uuids.is_empty(),
        is_scoped: !status_page_ids.is_empty(),
        monitor_ids: monitor_uuids,
        scoped_status_page_ids: status_page_ids,
        is_hidden_from_status_pages: false,
        already_notified_status_page_ids: Vec::new(),
    })
}

async fn load_candidate_status_pages_pg(
    pool: &PgPool,
    project_uuid: Uuid,
    monitor_ids: &[Uuid],
) -> Result<Vec<LoadedStatusPage>, DomainError> {
    if monitor_ids.is_empty() {
        return Ok(Vec::new());
    }
    // `StatusPageResourceService.findByMonitors`: direct monitor links and monitor-group links.
    let candidate_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT r."statusPageId"
           FROM "StatusPageResource" r
           WHERE r."deletedAt" IS NULL
             AND (
               r."monitorId" = ANY($1::uuid[])
               OR r."monitorGroupId" IN (
                 SELECT g."monitorGroupId"
                 FROM "MonitorGroupResource" g
                 WHERE g."monitorId" = ANY($1::uuid[])
                   AND g."deletedAt" IS NULL
               )
             )"#,
    )
    .bind(monitor_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_err("find_resources_by_monitors", e))?;

    if candidate_ids.is_empty() {
        return Ok(Vec::new());
    }

    // `StatusPageSubscriberService.getStatusPagesToSendNotification`: non-archived pages of a
    // non-blocked project in this project.
    let rows = sqlx::query(
        r#"SELECT sp."_id", sp."name", sp."pageTitle",
                  sp."sendSubscriberNotifications",
                  sp."showIncidentsOnStatusPage",
                  sp."onlyShowScopedIncidents"
           FROM "StatusPage" sp
           JOIN "Project" proj
             ON proj."_id" = sp."projectId"
            AND proj."deletedAt" IS NULL
            AND COALESCE(proj."isBlocked", FALSE) = FALSE
           WHERE sp."_id" = ANY($1::uuid[])
             AND sp."projectId" = $2
             AND sp."deletedAt" IS NULL
             AND sp."isArchived" = FALSE"#,
    )
    .bind(&candidate_ids)
    .bind(project_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_err("load_status_pages", e))?;

    let mut pages = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_err("status_page._id", e))?;
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let page_title: String = row
            .try_get::<Option<String>, _>("pageTitle")
            .ok()
            .flatten()
            .unwrap_or_default();
        // `isSendingSubscriberNotifications`: true unless explicitly false.
        let send_subscriber_notifications: bool = row
            .try_get::<Option<bool>, _>("sendSubscriberNotifications")
            .ok()
            .flatten()
            .unwrap_or(true);
        // `showIncidentsOnStatusPage === false` excludes; default true.
        let show_incidents_on_status_page: bool = row
            .try_get::<Option<bool>, _>("showIncidentsOnStatusPage")
            .ok()
            .flatten()
            .unwrap_or(true);
        // `showsOnlyScopedIncidents`: fail-closed (anything other than explicit `false` counts as true).
        let only_show_scoped_incidents: bool = row
            .try_get::<Option<bool>, _>("onlyShowScopedIncidents")
            .ok()
            .flatten()
            != Some(false);
        pages.push(LoadedStatusPage {
            id: id.to_string(),
            name,
            page_title,
            send_subscriber_notifications,
            show_incidents_on_status_page,
            only_show_scoped_incidents,
        });
    }
    Ok(pages)
}

/// Reads the names of status pages the caller may read through `PgService` (enforcing label-scoped
/// status page permissions). A caller without status page read access gets an empty map rather
/// than an error (`IncidentSubscriberAudienceBuilder.getReadableNames`).
async fn read_readable_status_page_names_pg(
    service: &PgService,
    project_uuid: Uuid,
    props: &InteractionProps,
    status_page_ids: &[String],
) -> Result<HashMap<String, String>, DomainError> {
    let mut names = HashMap::new();
    let unique_ids = dedupe_lower(status_page_ids.to_vec());
    if unique_ids.is_empty() {
        return Ok(names);
    }
    let table = find_table("StatusPage")
        .ok_or_else(|| DomainError::Internal("StatusPage table metadata missing".to_string()))?;
    let limit = u32::try_from(unique_ids.len())
        .unwrap_or(LIMIT_PER_PROJECT)
        .min(LIMIT_PER_PROJECT);
    let query = Map::from_iter([
        (
            "_id".to_string(),
            json!({ "_type": "Includes", "value": unique_ids }),
        ),
        ("projectId".to_string(), json!(project_uuid.to_string())),
    ]);
    let select = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("name".to_string(), Value::Bool(true)),
    ]);
    let found = match service
        .find_by(table, query, Some(&select), None, 0, limit, props, false)
        .await
    {
        Ok(found) => found,
        Err(DbError::NotAuthorized(_)) => return Ok(names),
        Err(other) => {
            return Err(DomainError::Internal(format!(
                "subscriber audience readable status pages: {other}"
            )));
        }
    };
    let wanted: HashSet<String> = unique_ids.into_iter().collect();
    for row in found.rows {
        let Some(id) = row
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .map(|s| s.to_lowercase())
        else {
            continue;
        };
        if !wanted.contains(&id) {
            continue;
        }
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled status page")
            .to_string();
        names.insert(id, name);
    }
    Ok(names)
}

/// Counts active, confirmed, non-unsubscribed subscribers per channel for `status_page_ids`,
/// applying Node's exact `SubscriberRestrictionSql` (`limitSubscribersToPrivateUsers` and
/// `allowedSubscriberEmailDomains`) — matching
/// `StatusPageSubscriberService.countActiveSubscribersByChannel`.
async fn count_active_subscribers_by_channel_pg(
    pool: &PgPool,
    project_uuid: Uuid,
    status_page_ids: &[Uuid],
) -> Result<HashMap<String, SubscriberAudienceCounts>, DomainError> {
    let mut counts = HashMap::new();
    if status_page_ids.is_empty() {
        return Ok(counts);
    }
    const SQL: &str = r#"
        SELECT
            "subscriber"."statusPageId"::text AS "statusPageId",
            COUNT(*) FILTER (WHERE NULLIF(TRIM("subscriber"."subscriberEmail"), '') IS NOT NULL)::bigint AS "email",
            COUNT(*) FILTER (WHERE NULLIF(TRIM("subscriber"."subscriberPhone"), '') IS NOT NULL)::bigint AS "sms",
            COUNT(*) FILTER (WHERE NULLIF(TRIM("subscriber"."slackIncomingWebhookUrl"), '') IS NOT NULL)::bigint AS "slack",
            COUNT(*) FILTER (WHERE NULLIF(TRIM("subscriber"."microsoftTeamsIncomingWebhookUrl"), '') IS NOT NULL)::bigint AS "microsoftTeams",
            COUNT(*) FILTER (WHERE NULLIF(TRIM("subscriber"."subscriberWebhook"), '') IS NOT NULL)::bigint AS "webhook"
        FROM "StatusPageSubscriber" "subscriber"
        LEFT JOIN "StatusPage" "statusPage"
            ON "statusPage"."_id" = "subscriber"."statusPageId"
        WHERE "subscriber"."projectId" = $1
          AND "subscriber"."statusPageId" = ANY($2::uuid[])
          AND "subscriber"."isUnsubscribed" = FALSE
          AND "subscriber"."isSubscriptionConfirmed" = TRUE
          AND "subscriber"."deletedAt" IS NULL
          AND (
              (
                  NOT (("statusPage"."limitSubscribersToPrivateUsers") IS TRUE)
                  OR (
                      NOT (NULLIF(TRIM("subscriber"."subscriberEmail"), '') IS NULL)
                      AND ("subscriber"."statusPageId", LOWER(TRIM("subscriber"."subscriberEmail"))) IN (
                          SELECT "privateUser"."statusPageId", LOWER(TRIM("privateUser"."email"))
                          FROM "StatusPagePrivateUser" "privateUser"
                          WHERE "privateUser"."statusPageId" = ANY($2::uuid[])
                            AND "privateUser"."deletedAt" IS NULL
                            AND "privateUser"."email" IS NOT NULL
                      )
                  )
              )
              AND (
                  (NULLIF(TRIM("subscriber"."subscriberEmail"), '') IS NULL)
                  OR NOT EXISTS (
                      SELECT 1
                      FROM UNNEST(regexp_split_to_array(LOWER(COALESCE("statusPage"."allowedSubscriberEmailDomains", '')), '[[:space:],;]+')) AS "listedDomain"("entry")
                      WHERE LTRIM("listedDomain"."entry", '@') <> ''
                  )
                  OR EXISTS (
                      SELECT 1
                      FROM UNNEST(regexp_split_to_array(LOWER(COALESCE("statusPage"."allowedSubscriberEmailDomains", '')), '[[:space:],;]+')) AS "allowedDomain"("entry")
                      WHERE LTRIM("allowedDomain"."entry", '@') <> ''
                        AND (
                            SUBSTRING(LOWER(TRIM("subscriber"."subscriberEmail")) FROM '^[^@[:space:],;]+@([^@[:space:],;]+)$') = LTRIM("allowedDomain"."entry", '@')
                            OR RIGHT(
                                SUBSTRING(LOWER(TRIM("subscriber"."subscriberEmail")) FROM '^[^@[:space:],;]+@([^@[:space:],;]+)$'),
                                LENGTH(LTRIM("allowedDomain"."entry", '@')) + 1
                            ) = '.' || LTRIM("allowedDomain"."entry", '@')
                        )
                  )
              )
          )
          AND (NOT (("statusPage"."limitSubscribersToPrivateUsers") IS TRUE) OR (NULLIF(TRIM("subscriber"."subscriberPhone"), '') IS NULL))
          AND (NOT (("statusPage"."limitSubscribersToPrivateUsers") IS TRUE) OR (NULLIF(TRIM("subscriber"."slackIncomingWebhookUrl"), '') IS NULL))
          AND (NOT (("statusPage"."limitSubscribersToPrivateUsers") IS TRUE) OR (NULLIF(TRIM("subscriber"."microsoftTeamsIncomingWebhookUrl"), '') IS NULL))
          AND (NOT (("statusPage"."limitSubscribersToPrivateUsers") IS TRUE) OR (NULLIF(TRIM("subscriber"."subscriberWebhook"), '') IS NULL))
        GROUP BY "subscriber"."statusPageId"
    "#;

    let rows = sqlx::query(SQL)
        .bind(project_uuid)
        .bind(status_page_ids)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_err("count_active_subscribers_by_channel", e))?;

    let to_count = |v: i64| usize::try_from(v.max(0)).unwrap_or(0);
    for row in rows {
        let sp_id: String = row
            .try_get("statusPageId")
            .map_err(|e| pg_err("counts.statusPageId", e))?;
        counts.insert(
            sp_id.to_lowercase(),
            SubscriberAudienceCounts {
                email: to_count(row.try_get("email").unwrap_or(0)),
                sms: to_count(row.try_get("sms").unwrap_or(0)),
                slack: to_count(row.try_get("slack").unwrap_or(0)),
                microsoft_teams: to_count(row.try_get("microsoftTeams").unwrap_or(0)),
                webhook: to_count(row.try_get("webhook").unwrap_or(0)),
            },
        );
    }
    Ok(counts)
}

async fn build_subscriber_audience_pg(
    state: &IncidentsDomainState,
    pool: &PgPool,
    project_id: &str,
    props: &InteractionProps,
    request: SubscriberAudienceRequest,
) -> Result<IncidentSubscriberAudienceResult, DomainError> {
    let project_uuid = Uuid::parse_str(project_id.trim())
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
    let service = reader_pg_service(state, pool);

    let inputs = match request {
        SubscriberAudienceRequest::Incident {
            incident_id,
            exclude_status_pages_notified_on_creation,
        } => {
            load_incident_inputs_pg(
                state,
                pool,
                &service,
                project_uuid,
                props,
                &incident_id,
                exclude_status_pages_notified_on_creation,
            )
            .await?
        }
        SubscriberAudienceRequest::Draft {
            monitor_ids,
            status_page_ids,
        } => {
            load_draft_inputs_pg(
                pool,
                &service,
                project_uuid,
                props,
                monitor_ids,
                status_page_ids,
            )
            .await?
        }
    };

    // Scoped to nothing or on no monitor: no candidate status pages are reached via monitors.
    let candidate_pages = if inputs.monitor_ids.is_empty()
        || (inputs.is_scoped && inputs.scoped_status_page_ids.is_empty())
    {
        Vec::new()
    } else {
        load_candidate_status_pages_pg(pool, project_uuid, &inputs.monitor_ids).await?
    };

    let (notified_pages, excluded_pages) = classify_candidate_pages(&inputs, candidate_pages);

    let reached_ids: HashSet<String> = notified_pages
        .iter()
        .map(|p| p.id.clone())
        .chain(excluded_pages.iter().map(|(p, _)| p.id.clone()))
        .collect();

    // Pages the incident is limited to that its monitors do not reach. With no monitors at all,
    // that is every picked page: a status page shows an incident only through its monitors.
    let selected_not_listing_monitor_ids: Vec<String> = inputs
        .scoped_status_page_ids
        .iter()
        .filter(|id| !reached_ids.contains(*id))
        .cloned()
        .collect();

    let all_ids: Vec<String> = reached_ids
        .iter()
        .cloned()
        .chain(selected_not_listing_monitor_ids.iter().cloned())
        .collect();
    let readable_names =
        read_readable_status_page_names_pg(&service, project_uuid, props, &all_ids).await?;

    let readable_notified_pages: Vec<&LoadedStatusPage> = notified_pages
        .iter()
        .filter(|p| readable_names.contains_key(&p.id))
        .collect();
    let readable_notified_uuids: Vec<Uuid> = readable_notified_pages
        .iter()
        .filter_map(|p| Uuid::parse_str(&p.id).ok())
        .collect();
    let counts =
        count_active_subscribers_by_channel_pg(pool, project_uuid, &readable_notified_uuids)
            .await?;

    Ok(assemble_audience_result(
        &inputs,
        &notified_pages,
        &excluded_pages,
        &selected_not_listing_monitor_ids,
        &readable_names,
        &counts,
    ))
}

fn classify_candidate_pages(
    inputs: &AudienceInputs,
    candidate_pages: Vec<LoadedStatusPage>,
) -> (
    Vec<LoadedStatusPage>,
    Vec<(LoadedStatusPage, SubscriberAudienceExclusionReason)>,
) {
    let scoped_set: HashSet<&str> = inputs
        .scoped_status_page_ids
        .iter()
        .map(String::as_str)
        .collect();
    let already_notified: HashSet<&str> = inputs
        .already_notified_status_page_ids
        .iter()
        .map(String::as_str)
        .collect();

    let mut in_scope: Vec<LoadedStatusPage> = Vec::new();
    let mut excluded_pages: Vec<(LoadedStatusPage, SubscriberAudienceExclusionReason)> = Vec::new();

    for page in candidate_pages {
        if inputs.is_scoped {
            if scoped_set.contains(page.id.as_str()) {
                in_scope.push(page);
            } else {
                excluded_pages.push((
                    page,
                    SubscriberAudienceExclusionReason::OutsideIncidentScope,
                ));
            }
        } else if !page.only_show_scoped_incidents {
            in_scope.push(page);
        } else {
            excluded_pages.push((
                page,
                SubscriberAudienceExclusionReason::OnlyShowsScopedIncidents,
            ));
        }
    }

    in_scope.sort_by(compare_status_pages_by_name);

    let mut notified_pages = Vec::new();
    for page in in_scope {
        if !page.send_subscriber_notifications {
            excluded_pages.push((page, SubscriberAudienceExclusionReason::NotificationsOff));
            continue;
        }
        if !page.show_incidents_on_status_page {
            excluded_pages.push((page, SubscriberAudienceExclusionReason::HidesIncidents));
            continue;
        }
        if already_notified.contains(page.id.as_str()) {
            excluded_pages.push((page, SubscriberAudienceExclusionReason::AlreadyNotified));
            continue;
        }
        notified_pages.push(page);
    }

    excluded_pages.sort_by(|(a, _), (b, _)| compare_status_pages_by_name(a, b));
    (notified_pages, excluded_pages)
}

fn assemble_audience_result(
    inputs: &AudienceInputs,
    notified_pages: &[LoadedStatusPage],
    excluded_pages: &[(LoadedStatusPage, SubscriberAudienceExclusionReason)],
    selected_not_listing_monitor_ids: &[String],
    readable_names: &HashMap<String, String>,
    counts: &HashMap<String, SubscriberAudienceCounts>,
) -> IncidentSubscriberAudienceResult {
    let status_pages: Vec<SubscriberAudienceStatusPage> = notified_pages
        .iter()
        .filter_map(|page| {
            let name = readable_names.get(&page.id)?;
            Some(SubscriberAudienceStatusPage {
                status_page_id: page.id.clone(),
                name: name.clone(),
                subscriber_counts: counts.get(&page.id).cloned().unwrap_or_default(),
            })
        })
        .collect();

    let hidden_status_page_count = notified_pages.len().saturating_sub(status_pages.len());

    let excluded_status_pages: Vec<SubscriberAudienceExcludedStatusPage> = excluded_pages
        .iter()
        .filter_map(|(page, reason)| {
            let name = readable_names.get(&page.id)?;
            Some(SubscriberAudienceExcludedStatusPage {
                status_page_id: page.id.clone(),
                name: name.clone(),
                reason: *reason,
            })
        })
        .collect();

    let mut selected_status_pages_not_listing_monitors: Vec<SubscriberAudienceNamedStatusPage> =
        selected_not_listing_monitor_ids
            .iter()
            .filter_map(|id| {
                let name = readable_names.get(id)?;
                Some(SubscriberAudienceNamedStatusPage {
                    status_page_id: id.clone(),
                    name: name.clone(),
                })
            })
            .collect();
    selected_status_pages_not_listing_monitors.sort_by(|a, b| {
        compare_names_natural(&a.name, &b.name)
            .then_with(|| a.status_page_id.cmp(&b.status_page_id))
    });

    IncidentSubscriberAudienceResult {
        has_monitors: inputs.has_monitors,
        is_scoped: inputs.is_scoped,
        is_hidden_from_status_pages: inputs.is_hidden_from_status_pages,
        status_pages,
        hidden_status_page_count,
        excluded_status_pages,
        selected_status_pages_not_listing_monitors,
    }
}

/// In-memory reference implementation used when `IncidentsDomainState` runs over
/// `InMemoryIncidentsStore` (without PostgreSQL).
async fn build_subscriber_audience_in_memory(
    state: &IncidentsDomainState,
    project_id: &str,
    props: &InteractionProps,
    request: SubscriberAudienceRequest,
) -> Result<IncidentSubscriberAudienceResult, DomainError> {
    let pages = state.incidents_store.list_status_pages(project_id).await?;
    let page_by_id: HashMap<String, crate::state::StatusPageSummary> = pages
        .into_iter()
        .map(|p| (p.id.to_lowercase(), p))
        .collect();

    let (inputs, monitor_id_strings): (AudienceInputs, Vec<String>) = match request {
        SubscriberAudienceRequest::Incident {
            incident_id,
            exclude_status_pages_notified_on_creation,
        } => {
            if !holds_any_permission(props, project_id, INCIDENT_READ_PERMISSIONS) {
                return Err(DomainError::NotAuthorized(
                    "You do not have permission to read Incident.".to_string(),
                ));
            }
            let incident = state
                .incidents_store
                .get_incident(&incident_id)
                .await?
                .filter(|i| i.project_id.eq_ignore_ascii_case(project_id))
                .ok_or_else(|| DomainError::NotFound("Incident not found".to_string()))?;
            let teams: Vec<String> = match props.user_id.as_deref() {
                Some(uid) => state
                    .auth_resolver
                    .get_user_team_ids(uid, project_id)
                    .await
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            if !can_access_related_record(&incident.privacy, project_id, props, &teams) {
                return Err(DomainError::NotFound("Incident not found".to_string()));
            }
            let scoped_ids = dedupe_lower(incident.status_page_ids.clone());
            let already_notified = if exclude_status_pages_notified_on_creation {
                dedupe_lower(incident.status_pages_notified_on_creation.clone())
            } else {
                Vec::new()
            };
            let mon_ids = dedupe_lower(incident.monitor_ids.clone());
            let inputs = AudienceInputs {
                has_monitors: !mon_ids.is_empty(),
                is_scoped: !scoped_ids.is_empty(),
                monitor_ids: Vec::new(),
                scoped_status_page_ids: scoped_ids,
                is_hidden_from_status_pages: !incident.is_visible_on_status_page
                    || incident.privacy.is_private,
                already_notified_status_page_ids: already_notified,
            };
            (inputs, mon_ids)
        }
        SubscriberAudienceRequest::Draft {
            monitor_ids,
            status_page_ids,
        } => {
            for mon_id in &monitor_ids {
                let exists = state
                    .incidents_store
                    .get_monitor(mon_id)
                    .await?
                    .is_some_and(|m| m.project_id.eq_ignore_ascii_case(project_id));
                if !exists {
                    return Err(DomainError::BadData(MONITORS_NOT_FOUND.to_string()));
                }
            }
            if !status_page_ids.iter().all(|id| page_by_id.contains_key(id)) {
                return Err(DomainError::BadData(
                    "One or more of these status pages were not found in this project.".to_string(),
                ));
            }
            let inputs = AudienceInputs {
                has_monitors: !monitor_ids.is_empty(),
                is_scoped: !status_page_ids.is_empty(),
                monitor_ids: Vec::new(),
                scoped_status_page_ids: status_page_ids,
                is_hidden_from_status_pages: false,
                already_notified_status_page_ids: Vec::new(),
            };
            (inputs, monitor_ids)
        }
    };

    let mut candidate_ids = HashSet::new();
    if !(inputs.is_scoped && inputs.scoped_status_page_ids.is_empty()) {
        for mon_id in &monitor_id_strings {
            if let Some(mon) = state.incidents_store.get_monitor(mon_id).await? {
                for sp_id in mon.status_page_ids {
                    candidate_ids.insert(sp_id.to_lowercase());
                }
            }
        }
    }

    let candidate_pages: Vec<LoadedStatusPage> = candidate_ids
        .into_iter()
        .filter_map(|id| {
            let sp = page_by_id.get(&id)?;
            Some(LoadedStatusPage {
                id,
                name: sp.name.clone(),
                page_title: String::new(),
                send_subscriber_notifications: sp.enable_notifications,
                show_incidents_on_status_page: true,
                only_show_scoped_incidents: false,
            })
        })
        .collect();

    let (notified_pages, excluded_pages) = classify_candidate_pages(&inputs, candidate_pages);

    let reached_ids: HashSet<String> = notified_pages
        .iter()
        .map(|p| p.id.clone())
        .chain(excluded_pages.iter().map(|(p, _)| p.id.clone()))
        .collect();

    let selected_not_listing_monitor_ids: Vec<String> = inputs
        .scoped_status_page_ids
        .iter()
        .filter(|id| !reached_ids.contains(*id))
        .cloned()
        .collect();

    let can_read_status_pages =
        holds_any_permission(props, project_id, STATUS_PAGE_READ_PERMISSIONS);
    let mut readable_names = HashMap::new();
    let mut counts = HashMap::new();
    if can_read_status_pages {
        for id in reached_ids
            .iter()
            .chain(selected_not_listing_monitor_ids.iter())
        {
            if let Some(sp) = page_by_id.get(id) {
                let name = sp.name.trim();
                readable_names.insert(
                    id.clone(),
                    if name.is_empty() {
                        "Untitled status page".to_string()
                    } else {
                        name.to_string()
                    },
                );
                counts.insert(
                    id.clone(),
                    SubscriberAudienceCounts {
                        email: sp.email_subscriber_count,
                        sms: sp.sms_subscriber_count,
                        slack: 0,
                        microsoft_teams: 0,
                        webhook: sp.webhook_subscriber_count,
                    },
                );
            }
        }
    }

    Ok(assemble_audience_result(
        &inputs,
        &notified_pages,
        &excluded_pages,
        &selected_not_listing_monitor_ids,
        &readable_names,
        &counts,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_name_sort_orders_numeric_suffixes_case_insensitively() {
        let mut names = vec!["Site 10", "site 2", "Site 1", "alpha", "Beta"];
        names.sort_by(|a, b| compare_names_natural(a, b));
        assert_eq!(names, vec!["alpha", "Beta", "Site 1", "site 2", "Site 10"]);
    }
}
