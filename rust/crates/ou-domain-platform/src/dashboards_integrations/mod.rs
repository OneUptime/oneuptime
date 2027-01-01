//! Wave 6 & 5.9: `DashboardAPI`, `DashboardHeaderCountsAPI`, `DashboardHomeOverviewAPI`,
//! `MattermostAPI`, `VideoCallConnectionAPI`, `VideoCallOAuthAPI` (Zoom, Google Meet,
//! Microsoft Teams), and `TopologyAPI` & the rule-run route. The Service Map's details
//! ([`crate::service_map_details`]) and receiving gaps ([`crate::receiving_gaps`]) are mounted
//! here beside them.

mod header_counts;
mod home_overview;
mod public_dashboard;
#[cfg(test)]
mod testing;
mod video_and_ai_query;
mod workspaces;
mod workspaces_sign_in;

pub(crate) use header_counts::*;
use home_overview::*;
use public_dashboard::*;
pub(crate) use video_and_ai_query::*;
pub use workspaces::*;
use workspaces_sign_in::*;

use crate::state::PlatformDomainState;
use crate::topology::topology_routes;
use axum::routing::{get, post, put};
use axum::Router;
use std::sync::Arc;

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
        .route("/slack/channels/test", test_of(Destination::SlackChannel))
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
        .route(
            "/microsoft-teams/channels/test",
            test_of(Destination::TeamsChannel),
        )
        .route("/microsoft-teams/chats", get(teams_list_chats))
        .route("/microsoft-teams/chats/refresh", post(teams_refresh_chats))
        .route(
            "/microsoft-teams/chats/test",
            test_of(Destination::TeamsChat),
        )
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
        .route(
            "/mattermost/channels/test",
            test_of(Destination::MattermostChannel),
        )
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
        .merge(topology_routes())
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
            "/telemetry/rules-left-out",
            post(crate::rules_left_out::post_rules_left_out),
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
