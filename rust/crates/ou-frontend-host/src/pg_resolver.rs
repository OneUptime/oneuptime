//! The PostgreSQL [`FrontendDomainResolver`]: custom domains, status pages'
//! and public dashboards' page data, and sessions, read from Node's rows as
//! Node's frontend serving reads them
//! (`packages/App/FeatureSet/Frontend`).
//!
//! Every read is Node's query: the same tables, columns and conditions, a
//! row soft-deleted (`deletedAt`) - or joined through one - as absent, as
//! TypeORM leaves it out. A custom domain's rows are read by
//! [`PgCustomDomainLookup`], the reader the certificate route
//! (`/api/status-page/custom-domain-allowed`) answers from, so the two never
//! read a name differently; each of Node's questions about a name - which page
//! it opens, which page's data it serves, whether a page's own code is served
//! there - is asked of those rows. Nothing is kept between requests: a page's data is
//! read fresh on each, so a change is served at once where Node's caches serve it
//! within a minute.

mod frontend_trait;
mod sql_and_decoding;

pub use frontend_trait::is_ip_in_whitelist;
use frontend_trait::{verify_master_password_cookie, verify_status_page_session_cookie};
use sql_and_decoding::*;
pub use sql_and_decoding::{PgFrontendResolver, PgFrontendSettings};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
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
use ou_security::ip_allowlist_allows;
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

impl PgFrontendResolver {
    /// A resolver reading `pool`, reading sessions through `auth` - the server's
    /// `PgAuthResolver`, whose caches every route shares.
    pub fn new(pool: PgPool, auth: Arc<PgAuthResolver>, settings: PgFrontendSettings) -> Self {
        Self {
            domains: PgCustomDomainLookup::new(pool.clone()),
            pool,
            auth,
            settings,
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
        if !ip_allowlist_allows(&entries, client_ip) {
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
        let master_password: Option<String> = row.try_get("masterPassword")?;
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
            master_password,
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
    /// session cookie, then master-password cookie. A OneUptime account is no reader of a
    /// private page: not a member of its project, nor a master admin.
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
        Ok(page.enable_master_password
            && page.has_master_password
            && page.master_password.as_deref().is_some_and(|stored_hash| {
                verify_master_password_cookie(headers, page.id, stored_hash, signing_key, now_ms)
            }))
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
    master_password: Option<String>,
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

#[cfg(test)]
mod access_tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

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
