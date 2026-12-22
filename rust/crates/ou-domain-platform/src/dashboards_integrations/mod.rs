//! Wave 6 & 5.9: `DashboardAPI`, `DashboardHeaderCountsAPI`, `DashboardHomeOverviewAPI`,
//! `PublicDashboard` (`/llms.txt` + 404/`noindex` for missing/archived/private),
//! `MattermostAPI`, `VideoCallConnectionAPI`, `VideoCallOAuthAPI` (Zoom, Google Meet,
//! Microsoft Teams), and `TopologyAPI` & the rule-run route. The Service Map's details
//! ([`crate::service_map_details`]) and receiving gaps ([`crate::receiving_gaps`]) are mounted
//! here beside them.

mod header_counts;
mod home_overview;
mod public_dashboard;
mod video_and_ai_query;
mod workspaces;
mod workspaces_sign_in;

pub(crate) use header_counts::*;
use home_overview::*;
use public_dashboard::*;
pub(crate) use video_and_ai_query::*;
pub use workspaces::*;
use workspaces_sign_in::*;

use crate::state::{DashboardRecord, PlatformDomainState};
use crate::status_pages_forms::{
    is_status_page_llms_txt_served, llms_txt_ok_response, status_page_llms_not_found_response,
    status_page_llms_txt_response,
};
use crate::{limit_public_dashboard, PlatformError, RequestHeaders};
use axum::extract::{Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::Router;
use ou_security::{PublicDashboardRateLimit, PublicDashboardRateLimitBucket};
use std::sync::Arc;

// ============================================================================
// PublicDashboard / StatusPage Unified Root /llms.txt
// ============================================================================

/// Renders the `/llms.txt` markdown entry point for a public Dashboard.
pub fn render_public_dashboard_llms_txt(dashboard: &DashboardRecord) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {}\n\n", dashboard.name));
    if !dashboard.description.trim().is_empty() {
        out.push_str(&format!("> {}\n\n", dashboard.description.trim()));
    }
    out.push_str(&format!("Dashboard ID: {}\n", dashboard.id));
    out.push_str(&format!(
        "Stored PromQL Widgets: {}\n",
        dashboard.stored_promql_queries.len()
    ));
    out
}

pub(super) fn public_not_found_noindex() -> Response {
    (
        StatusCode::NOT_FOUND,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            ),
            (
                header::HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex"),
            ),
        ],
        "Not found.",
    )
        .into_response()
}

/// Builds root-level `/llms.txt` (shared StatusPage + PublicDashboard custom domain dispatch)
/// and `/public-dashboard/{dashboardId}/llms.txt`.
pub fn root_public_dashboard_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new().route("/llms.txt", get(root_llms_txt)).route(
        "/public-dashboard/{dashboardId}/llms.txt",
        get(public_dashboard_llms_by_id),
    )
}

pub(super) async fn root_llms_txt(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Result<Response, PlatformError> {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|h| h.split(':').next().unwrap_or(h).trim())
        .unwrap_or("");
    if !host.is_empty() {
        if let Some(page) = state.store.find_status_page(host).await? {
            if is_status_page_llms_txt_served(&page) {
                return Ok(status_page_llms_txt_response(&page, &headers, false));
            }
            return Ok(status_page_llms_not_found_response());
        }
        if let Some(dash) = state.store.find_dashboard(host).await? {
            if is_dashboard_open_to_everyone(&dash) {
                return Ok(llms_txt_ok_response(
                    render_public_dashboard_llms_txt(&dash),
                    true,
                ));
            }
            return Ok(public_not_found_noindex());
        }
    }
    Ok(public_not_found_noindex())
}

pub(super) async fn public_dashboard_llms_by_id(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(dashboard_id): Path<String>,
) -> Result<Response, PlatformError> {
    limit_public_dashboard(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::Read,
        &PublicDashboardRateLimit::resolve_dashboard_key(Some(&dashboard_id)),
    )
    .await?;
    Ok(match state.store.find_dashboard(&dashboard_id).await? {
        Some(dash) if is_dashboard_open_to_everyone(&dash) => {
            llms_txt_ok_response(render_public_dashboard_llms_txt(&dash), true)
        }
        _ => public_not_found_noindex(),
    })
}

// ============================================================================
// API Router Mounting (relative to `/api`)
// ============================================================================

/// Builds all Dashboard, Mattermost, VideoCall, and Topology routes (relative to `/api`).
pub fn api_routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        // -- DashboardAPI --
        .route(
            "/dashboard/import/convert-query-with-ai",
            post(convert_query_with_ai),
        )
        .route("/dashboard/seo/{dashboardIdOrDomain}", get(dashboard_seo))
        .route(
            "/dashboard/favicon/{dashboardIdOrDomain}",
            get(dashboard_favicon),
        )
        .route("/dashboard/logo/{dashboardIdOrDomain}", get(dashboard_logo))
        .route(
            "/dashboard/dark-theme-logo/{dashboardIdOrDomain}",
            get(dashboard_dark_logo),
        )
        .route(
            "/dashboard/overview/{dashboardIdOrDomain}",
            get(dashboard_overview).post(dashboard_overview),
        )
        .route("/dashboard/domain", post(dashboard_domain_lookup))
        .route(
            "/dashboard/metadata/{dashboardId}",
            post(dashboard_metadata),
        )
        .route(
            "/dashboard/view-config/{dashboardId}",
            get(dashboard_view_config).post(dashboard_view_config),
        )
        .route(
            "/dashboard/attribute-values/{dashboardId}",
            post(dashboard_attribute_values),
        )
        .route(
            "/dashboard/metric-types/{dashboardId}",
            post(dashboard_metric_types),
        )
        .route(
            "/dashboard/metrics-aggregate/{dashboardId}",
            post(dashboard_metrics_aggregate),
        )
        .route(
            "/dashboard/slo-history-aggregate/{dashboardId}",
            post(dashboard_slo_history_aggregate),
        )
        .route(
            "/dashboard/promql-query/{dashboardId}",
            post(dashboard_promql_query),
        )
        .route(
            "/dashboard/master-password/{dashboardId}",
            post(dashboard_master_password),
        )
        .route(
            "/dashboard/resource-list/{dashboardId}/{resourceType}",
            post(dashboard_resource_list),
        )
        .route("/dashboard/header-counts", post(dashboard_header_counts))
        .route("/dashboard/home-overview", post(dashboard_home_overview))
        // -- SlackAPI (connect, install, sign-in, workspaces, channels, #14449 F1) --
        .route("/slack/app-manifest", get(slack_app_manifest))
        .route("/slack/install-url", get(slack_install_url))
        .route("/slack/sign-in-url", get(slack_sign_in_url))
        .route("/slack/auth/{projectId}/{userId}", get(slack_auth_callback))
        .route(
            "/slack/auth/{projectId}/{userId}/user",
            get(slack_user_auth_callback),
        )
        .route("/slack/workspaces", get(slack_list_workspaces))
        .route("/slack/default-workspace", put(slack_set_default_workspace))
        .route("/slack/channels", get(slack_list_channels))
        .route("/slack/get-all-channels", get(slack_channel_cache))
        .route("/slack/channel-cache", put(slack_replace_channel_cache))
        .route("/slack/channels/test", post(slack_test_channel))
        // -- MicrosoftTeamsAPI (admin consent, sign-in, teams, channels, chats, #14449 F1) --
        .route("/microsoft-teams/app-manifest-zip", get(teams_app_manifest))
        .route(
            "/microsoft-teams/admin-consent",
            get(teams_admin_consent_url),
        )
        .route(
            "/microsoft-teams/admin-consent/callback",
            get(teams_admin_consent_callback),
        )
        .route("/microsoft-teams/sign-in-url", get(teams_sign_in_url))
        .route("/microsoft-teams/auth", get(teams_user_auth_callback))
        .route(
            "/microsoft-teams/connector-config",
            get(teams_connector_config),
        )
        .route("/microsoft-teams/teams", get(teams_list_teams))
        .route("/microsoft-teams/refresh-teams", post(teams_refresh_teams))
        .route("/microsoft-teams/channels", get(teams_list_channels))
        .route("/microsoft-teams/channels/test", post(teams_test_channel))
        .route("/microsoft-teams/chats", get(teams_list_chats))
        .route("/microsoft-teams/chats/refresh", post(teams_refresh_chats))
        .route("/microsoft-teams/chats/test", post(teams_test_chat))
        // -- MatrixAPI (test, connect, sign-in, appservice, #14449 F1) --
        .route("/matrix/test", post(matrix_test_connection))
        .route("/matrix/connect", post(matrix_connect))
        .route("/matrix/sign-in-link", post(matrix_sign_in_link))
        .route("/matrix/auth/user", get(matrix_auth_user))
        .route(
            "/matrix/appservice/{projectId}/_matrix/app/v1/transactions/{txnId}",
            put(matrix_appservice_transaction),
        )
        .route(
            "/matrix/appservice/{projectId}/transactions/{txnId}",
            put(matrix_appservice_transaction),
        )
        // -- MattermostAPI (live Postgres connect/teams/channels/interactive, #14449 F1 & #14450 F2) --
        .route("/mattermost/teams", post(mattermost_list_teams))
        .route("/mattermost/connect", post(mattermost_connect))
        .route("/mattermost/channels/test", post(mattermost_test_channel))
        .route("/mattermost/sign-in-link", post(mattermost_sign_in_link))
        .route("/mattermost/interactive", post(mattermost_interactive))
        .route("/mattermost/dialog", post(mattermost_dialog))
        .route(
            "/mattermost/connected-teams",
            get(mattermost_connected_teams),
        )
        .route("/mattermost/channels", get(mattermost_list_channels))
        .route(
            "/mattermost/account-suggestion",
            get(mattermost_account_suggestion),
        )
        .route("/mattermost/auth/user", get(mattermost_auth_user))
        .route("/mattermost/default-team", put(mattermost_set_default_team))
        // -- VideoCallConnectionAPI & VideoCallOAuthAPI (#14449 F3/F5) --
        .route(
            "/video-call-connection/test",
            post(video_call_connection_test),
        )
        .route(
            "/video-call-connection/zoom-transcript-reconnect",
            get(video_call_zoom_transcript_reconnect),
        )
        .route(
            "/video-call-oauth/{provider}/authorize-url",
            get(video_call_oauth_authorize_url),
        )
        .route(
            "/video-call-oauth/{provider}/callback",
            get(video_call_oauth_callback),
        )
        .route(
            "/video-call-oauth/zoom/events",
            post(video_call_zoom_events),
        )
        // -- TopologyAPI & Telemetry Dependency/Status/Gaps/RuleRun --
        .route(
            "/telemetry/topology/service-map",
            post(crate::topology::post_service_map),
        )
        .route(
            "/telemetry/topology/infrastructure",
            post(crate::topology::post_infrastructure),
        )
        .route(
            "/telemetry/topology/infrastructure/collection",
            post(crate::topology::post_infrastructure_collection),
        )
        .route(
            "/telemetry/topology/infrastructure/collection-search",
            post(crate::topology::post_infrastructure_collection_search),
        )
        .route(
            "/telemetry/topology/entity",
            post(crate::topology::post_entity),
        )
        .route(
            "/telemetry/topology/entity/connections",
            post(crate::topology::post_entity_connections),
        )
        .route(
            "/telemetry/topology/entity/all-time",
            post(crate::topology::post_entity_all_time),
        )
        .route(
            "/telemetry/topology/entity/all-time/connections",
            post(crate::topology::post_entity_all_time_connections),
        )
        .route(
            "/telemetry/message-queues/topology",
            post(crate::message_queue_topology::post_message_queue_topology),
        )
        .route(
            "/telemetry/service-dependency-timeseries",
            post(crate::service_map_details::post_service_dependency_timeseries),
        )
        .route(
            "/telemetry/service-operational-status",
            post(crate::service_map_details::post_service_operational_status),
        )
        .route(
            "/telemetry/scrub-rule-value-counts",
            post(crate::scrub_rule_helpers::post_scrub_rule_value_counts),
        )
        .route(
            "/telemetry/scrub-rules-hiding-addresses",
            post(crate::scrub_rule_helpers::post_scrub_rules_hiding_addresses),
        )
        .route(
            "/telemetry/scrub-rule-hash-instead",
            post(crate::scrub_rule_helpers::post_scrub_rule_hash_instead),
        )
        .route(
            "/telemetry/scrub-rule-readers",
            post(crate::scrub_rule_readers::post_scrub_rule_readers),
        )
        .route(
            "/telemetry/logs/drop-filter-impact",
            post(crate::drop_filter_impact::post_log_drop_filter_impact),
        )
        .route(
            "/telemetry/traces/drop-filter-impact",
            post(crate::drop_filter_impact::post_trace_drop_filter_impact),
        )
        .route(
            "/receiving-gaps",
            post(crate::receiving_gaps::post_receiving_gaps),
        )
        .route(
            "/rule-run/{ruleType}/{ruleId}/run",
            post(crate::rule_run::post_rule_run),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{InMemoryPlatformStore, PlatformStore, StatusPageRecord};
    use axum::http::HeaderMap;
    use http_body_util::BodyExt as _;
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn root_and_id_llms_txt_routes_cover_status_pages_and_dashboards(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mem = Arc::new(InMemoryPlatformStore::new());
        mem.seed_status_page(StatusPageRecord {
            id: "sp-pub".into(),
            project_id: "p1".into(),
            name: "Public Status".into(),
            is_public: true,
            domains: vec![crate::state::StatusPageDomainRecord {
                full_domain: "status.public.test".into(),
                cname_verification_token: "t1".into(),
                is_cname_verified: true,
                is_ssl_provisioned: true,
                is_custom_certificate: false,
            }],
            ..StatusPageRecord::default()
        });
        mem.seed_status_page(StatusPageRecord {
            id: "sp-priv".into(),
            project_id: "p1".into(),
            name: "Private Status".into(),
            is_public: false,
            domains: vec![crate::state::StatusPageDomainRecord {
                full_domain: "status.private.test".into(),
                cname_verification_token: "t2".into(),
                is_cname_verified: true,
                is_ssl_provisioned: true,
                is_custom_certificate: false,
            }],
            ..StatusPageRecord::default()
        });
        let mut queries = BTreeMap::new();
        queries.insert("w1".into(), "up".into());
        mem.seed_dashboard(DashboardRecord {
            id: "dash-pub".into(),
            project_id: "p1".into(),
            name: "Public Metrics".into(),
            description: "Live KPIs".into(),
            is_public: true,
            custom_domain: Some("metrics.public.test".into()),
            stored_promql_queries: queries,
            ..DashboardRecord::default()
        });
        mem.seed_dashboard(DashboardRecord {
            id: "dash-priv".into(),
            project_id: "p1".into(),
            name: "Secret Metrics".into(),
            is_public: false,
            custom_domain: Some("metrics.private.test".into()),
            ..DashboardRecord::default()
        });

        let base = PlatformDomainState::in_memory();
        let state = Arc::new(PlatformDomainState {
            store: Arc::clone(&mem) as Arc<dyn PlatformStore>,
            ..base
        });

        let mk_host = |host: &str| {
            let mut h = HeaderMap::new();
            if let Ok(v) = HeaderValue::from_str(host) {
                h.insert(header::HOST, v);
            }
            RequestHeaders::anonymous(h)
        };

        // 1. Public StatusPage custom domain -> 200
        let r1 =
            root_llms_txt(State(Arc::clone(&state)), mk_host("status.public.test:443")).await?;
        assert_eq!(r1.status(), StatusCode::OK);
        // 2. Private StatusPage custom domain -> 404
        let r2 = root_llms_txt(State(Arc::clone(&state)), mk_host("status.private.test")).await?;
        assert_eq!(r2.status(), StatusCode::NOT_FOUND);
        // 3. Public Dashboard custom domain -> 200 with markdown content
        let r3 = root_llms_txt(State(Arc::clone(&state)), mk_host("metrics.public.test")).await?;
        assert_eq!(r3.status(), StatusCode::OK);
        let b3 = String::from_utf8_lossy(&r3.into_body().collect().await?.to_bytes()).to_string();
        assert!(b3.contains("# Public Metrics"));
        assert!(b3.contains("> Live KPIs"));
        assert!(b3.contains("Stored PromQL Widgets: 1"));
        // 4. Private Dashboard custom domain -> 404 noindex
        let r4 = root_llms_txt(State(Arc::clone(&state)), mk_host("metrics.private.test")).await?;
        assert_eq!(r4.status(), StatusCode::NOT_FOUND);
        // 5. Unknown host -> 404
        let r5 = root_llms_txt(State(Arc::clone(&state)), mk_host("unknown.test")).await?;
        assert_eq!(r5.status(), StatusCode::NOT_FOUND);
        // 6. public_dashboard_llms_by_id: public -> 200, private/missing -> 404
        let r6 = public_dashboard_llms_by_id(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(HeaderMap::new()),
            Path("dash-pub".into()),
        )
        .await?;
        assert_eq!(r6.status(), StatusCode::OK);
        let r7 = public_dashboard_llms_by_id(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(HeaderMap::new()),
            Path("dash-priv".into()),
        )
        .await?;
        assert_eq!(r7.status(), StatusCode::NOT_FOUND);
        let _ = root_public_dashboard_routes();
        Ok(())
    }
}
