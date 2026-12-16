//! The routes the clients in this repository call are served (#14411).
//!
//! `client_routes.json` holds every route the Dashboard, the Admin Dashboard,
//! the Accounts, Status Page and Public Dashboard apps, Common's UI, the
//! mobile app and the CLI call, read from their sources by
//! `packages/Common/Scripts/ClientRoutes/ClientRoutes.ts`: `npm run
//! generate-client-routes` writes it, and Common's `ClientRoutes.test.ts`
//! fails while it is not what the clients call. This test composes the
//! server with every feature set on the test datastores and sends each of
//! those requests as the ingress (`packages/Nginx/default.conf.template`)
//! hands it on: as no one, and, where that is refused, again as the owner of
//! a project. A route the server has no handler for answers "Page not
//! found"; one whose handler only says that this server does not serve it
//! yet answers so, or `ou_app::not_ported`'s register says it does. Either
//! fails the test unless `NOT_SERVED_YET` names the route with the issue
//! that tracks it (or `ENTERPRISE_EDITION`, for what only the Enterprise
//! Edition's module serves). An entry of a list that is served now, or that
//! no client calls any more, fails it too: the lists only shrink.
//!
//! What it cannot see: a handler the register does not name that refuses a
//! request's empty body before it says that it does not serve the route; and
//! a route whose method the client's sources do not show (`ANY`), when a
//! route of the same path's model takes one of the methods it is tried with
//! (`PUT /api/<model>/:id`).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use futures::stream::{self, StreamExt};
use http_body_util::BodyExt;
use ou_app::keys::token_signing_key;
use ou_app::not_ported::NOT_PORTED_ROUTES;
use ou_app::BootStep;
use ou_auth::crypto_tokens::{JsonWebToken, UserSessionClaims};
use ou_auth::store::{IdentityStore, UserRecord};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_testkit::{service_url, TestClickHouseDatabase};
use ou_wire::HEADER_TENANT_ID;
use serde::Deserialize;
use tower::ServiceExt;
use uuid::Uuid;

use crate::support::{compose, get, identity_store, image, mounted, Services, TestResult, LIMIT};

/// The routes the clients call, as `npm run generate-client-routes` wrote them.
const CLIENT_ROUTES: &str = include_str!("client_routes.json");

/// The ingress, whose rewrites hand a browser's request on to the server.
const INGRESS: &str = include_str!("../../../../../packages/Nginx/default.conf.template");

/// The routes the clients call that this server does not serve yet, as
/// `client_routes.json` writes them (`ANY`: the client's sources do not say
/// which method it sends), each with the issue that tracks it: for a route
/// that answers that it is not served, the issue `ou_app::not_ported`'s
/// register gives its refusal. A route that is served, or that no client
/// calls, leaves the list.
// One route a line: the list shrinks a line at a time.
#[rustfmt::skip]
const NOT_SERVED_YET: &[(&str, &str, &str)] = &[
    // #14411: routes no handler takes yet (sections 1 and 5 of the issue).
    ("POST", "/api/alert-episode/owner-rule-preview", "#14411"),
    ("GET", "/api/alert-episode/record-access/{}", "#14411"),
    ("POST", "/api/alert/owner-rule-preview", "#14411"),
    ("GET", "/api/alert/record-access/{}", "#14411"),
    ("GET", "/api/guided-setup-run/infrastructure", "#14411"),
    ("POST", "/api/guided-setup-run/infrastructure", "#14411"),
    ("POST", "/api/guided-setup-run/infrastructure/forget", "#14411"),
    ("GET", "/api/guided-setup-run/member_onboarding", "#14411"),
    ("POST", "/api/guided-setup-run/member_onboarding", "#14411"),
    ("POST", "/api/guided-setup-run/member_onboarding/forget", "#14411"),
    ("GET", "/api/guided-setup-run/on_call", "#14411"),
    ("POST", "/api/guided-setup-run/on_call", "#14411"),
    ("POST", "/api/guided-setup-run/on_call/forget", "#14411"),
    ("GET", "/api/guided-setup-run/status_page", "#14411"),
    ("POST", "/api/guided-setup-run/status_page", "#14411"),
    ("POST", "/api/guided-setup-run/status_page/forget", "#14411"),
    ("GET", "/api/guided-setup-run/telemetry", "#14411"),
    ("POST", "/api/guided-setup-run/telemetry", "#14411"),
    ("POST", "/api/guided-setup-run/telemetry/forget", "#14411"),
    ("GET", "/api/guided-setup-run/website_down", "#14411"),
    ("POST", "/api/guided-setup-run/website_down", "#14411"),
    ("POST", "/api/guided-setup-run/website_down/forget", "#14411"),
    ("POST", "/api/incident-episode/owner-rule-preview", "#14411"),
    ("GET", "/api/incident-episode/record-access/{}", "#14411"),
    ("POST", "/api/incident/owner-rule-preview", "#14411"),
    ("GET", "/api/incident/record-access/{}", "#14411"),
    ("POST", "/api/notification/whatsapp/connect", "#14411"),
    ("POST", "/api/notification/whatsapp/generate-webhook-token", "#14411"),
    ("POST", "/api/notification/whatsapp/templates-status", "#14411"),
    ("POST", "/api/notification/whatsapp/test", "#14411"),
    ("POST", "/api/notification/whatsapp/verify-connection", "#14411"),
    ("POST", "/api/product-feedback", "#14411"),
    ("DELETE", "/api/product-feedback/admin/answer/{}", "#14411"),
    ("ANY", "/api/product-feedback/admin/list", "#14411"),
    ("ANY", "/api/product-feedback/admin/summary", "#14411"),
    ("POST", "/api/product-feedback/ask", "#14411"),
    ("POST", "/api/product-feedback/details", "#14411"),
    ("GET", "/api/product-feedback/settings", "#14411"),
    ("GET", "/api/scheduled-maintenance/record-access/{}", "#14411"),
    ("ANY", "/api/setup-health", "#14411"),
    ("ANY", "/api/setup-health/record", "#14411"),
    ("ANY", "/api/setup-health/summary", "#14411"),
    ("GET", "/api/telemetry-ingestion-budget/admin/projects/{}", "#14411"),
    ("GET", "/api/telemetry-ingestion-budget/project", "#14411"),
    ("ANY", "/api/telemetry-usage/admin/projects", "#14411"),
    ("ANY", "/api/telemetry-usage/admin/projects/{}", "#14411"),
    ("GET", "/api/telemetry-usage/project", "#14411"),
    ("POST", "/api/telemetry/logs/drop-filter-impact", "#14411"),
    ("POST", "/api/telemetry/scrub-rule-hash-instead", "#14411"),
    ("POST", "/api/telemetry/scrub-rule-readers", "#14411"),
    ("POST", "/api/telemetry/scrub-rule-value-counts", "#14411"),
    ("POST", "/api/telemetry/scrub-rules-hiding-addresses", "#14411"),
    ("POST", "/api/telemetry/traces/drop-filter-impact", "#14411"),
    ("POST", "/api/workflow-variable/{}/refresh-oauth-token", "#14411"),
    ("GET", "/api/workspace-ask-to-connect/MicrosoftTeams", "#14411"),
    ("POST", "/api/workspace-ask-to-connect/MicrosoftTeams", "#14411"),
    ("GET", "/api/workspace-ask-to-connect/Slack", "#14411"),
    ("POST", "/api/workspace-ask-to-connect/Slack", "#14411"),
    ("GET", "/api/workspace-channel-link/alert-episode/{}", "#14411"),
    ("GET", "/api/workspace-channel-link/alert/{}", "#14411"),
    ("GET", "/api/workspace-channel-link/incident-episode/{}", "#14411"),
    ("GET", "/api/workspace-channel-link/incident/{}", "#14411"),
    ("GET", "/api/workspace-channel-link/scheduled-maintenance/{}", "#14411"),
    ("GET", "/api/workspace-channel-members/alert-episode/{}", "#14411"),
    ("POST", "/api/workspace-channel-members/alert-episode/{}/add", "#14411"),
    ("GET", "/api/workspace-channel-members/alert/{}", "#14411"),
    ("POST", "/api/workspace-channel-members/alert/{}/add", "#14411"),
    ("GET", "/api/workspace-channel-members/incident-episode/{}", "#14411"),
    ("POST", "/api/workspace-channel-members/incident-episode/{}/add", "#14411"),
    ("GET", "/api/workspace-channel-members/incident/{}", "#14411"),
    ("POST", "/api/workspace-channel-members/incident/{}/add", "#14411"),
    ("GET", "/api/workspace-channel-members/scheduled-maintenance/{}", "#14411"),
    ("POST", "/api/workspace-channel-members/scheduled-maintenance/{}/add", "#14411"),
    ("GET", "/api/workspace-notification-rule/number-prefixes", "#14411"),
    ("POST", "/api/workspace-notification-rule/test/{}", "#14411"),
    ("POST", "/api/workspace-notification-summary/test/{}", "#14411"),
    ("GET", "/api/workspace-user-group/available", "#14411"),
    ("POST", "/api/workspace-user-group/connect", "#14411"),
    ("POST", "/api/workspace-user-group/disconnect", "#14411"),
    ("GET", "/api/workspace-user-group/schedule/{}", "#14411"),
    ("POST", "/api/workspace-user-group/sync/{}", "#14411"),
    ("POST", "/notification/call/test", "#14411"),
    ("GET", "/notification/server-aws-identity", "#14411"),
    ("POST", "/notification/sms/test", "#14411"),
    // #14411, section 4: the AI pages' routes (track B).
    ("POST", "/api/closed-loop-overview/autonomy", "#14411"),
    ("POST", "/api/closed-loop-overview/summary", "#14411"),
    ("ANY", "/api/service-knowledge/{}", "#14411"),
    ("POST", "/api/telemetry-ai/fix", "#14411"),
    ("POST", "/api/telemetry-ai/fix-suggestion", "#14411"),
    ("POST", "/api/telemetry-ai/logs", "#14411"),
    ("POST", "/api/telemetry-ai/readiness", "#14411"),
    ("POST", "/api/unified-approval/decide", "#14411"),
    // #14462: OneUptime AI's answers and drafts.
    ("GET", "/api/ai-chat/ratings", "#14462"),
    ("POST", "/api/dashboard/import/convert-query-with-ai", "#14462"),
    ("POST", "/api/scheduled-maintenance/generate-note-from-ai/{}", "#14462"),
    // #14464: the Code product.
    ("POST", "/api/ai-agent-task-pull-request/retry-regressed-fix", "#14464"),
    ("POST", "/api/ai-agent-task-pull-request/revert-pull-request", "#14464"),
    ("POST", "/api/code-repository-connection/connect", "#14464"),
    ("POST", "/api/code-repository-connection/connect-git", "#14464"),
    ("POST", "/api/code-repository-connection/list", "#14464"),
    ("POST", "/api/code-repository-connection/repositories", "#14464"),
    ("POST", "/api/code-repository-connection/{}/token", "#14464"),
    ("POST", "/api/code-task/create", "#14464"),
    ("POST", "/api/code-task/reply/{}", "#14464"),
    ("POST", "/api/code-task/retry-many", "#14464"),
    ("POST", "/api/code-task/retry/{}", "#14464"),
    ("POST", "/api/code-task/review-again/{}", "#14464"),
    ("POST", "/api/code-task/review-pull-request/{}", "#14464"),
    ("POST", "/api/code-task/stop/{}", "#14464"),
    // #14466: the AI provider accounts and company AI tools, which no connector reads yet.
    ("POST", "/api/llm-observability-connection/test", "#14466"),
    ("POST", "/api/llm-observability-connection/{}/read-now", "#14466"),
    // #14468: cloud cost.
    ("POST", "/api/cloud-budget/forecast", "#14468"),
    ("POST", "/api/cloud-budget/{}/spend", "#14468"),
    ("POST", "/api/cloud-cost-group/{}/spend", "#14468"),
    ("POST", "/api/cloud-cost-report/{}/preview", "#14468"),
    ("POST", "/api/cloud-cost-report/{}/send-copy", "#14468"),
    ("POST", "/api/cloud-cost-view/{}/allocation", "#14468"),
    ("POST", "/api/cloud-cost-view/{}/make-groups", "#14468"),
    ("POST", "/api/cloud-required-tag/coverage", "#14468"),
    ("POST", "/api/cloud-savings/action/{}/approve", "#14468"),
    ("POST", "/api/cloud-savings/action/{}/dismiss", "#14468"),
    ("POST", "/api/cloud-savings/action/{}/undo", "#14468"),
    ("POST", "/api/cloud-savings/apply", "#14468"),
    ("POST", "/api/cloud-savings/fix-in-code", "#14468"),
    ("POST", "/api/cloud-savings/offer", "#14468"),
    ("POST", "/api/cloud-savings/schedule/{}/preview", "#14468"),
    ("POST", "/api/cloud-savings/summary", "#14468"),
    // #14511: the Security product's routes that refuse (ou_app::not_ported).
    ("POST", "/api/detection-rule/draft-with-ai", "#14511"),
    ("POST", "/api/detection-rule/late-arrivals", "#14511"),
    ("POST", "/api/detection-rule/retention", "#14511"),
    ("POST", "/api/detection-rule/retrohunt", "#14511"),
    ("POST", "/api/detection-rule/uncounted", "#14511"),
    ("POST", "/api/security-automatic-response-policy/overview", "#14511"),
    ("POST", "/api/security-block-cloud-waf/candidates", "#14511"),
    ("POST", "/api/security-block-cloud-waf/check-access", "#14511"),
    ("POST", "/api/security-block-cloud-waf/{}/check", "#14511"),
    ("POST", "/api/security-block-cloud-waf/{}/put-back", "#14511"),
    ("POST", "/api/security-block-cloud-waf/{}/remove", "#14511"),
    ("POST", "/api/security-block/check", "#14511"),
    ("POST", "/api/security-block/destinations", "#14511"),
    ("POST", "/api/security-block/for-values", "#14511"),
    ("POST", "/api/security-block/repeat-offenders", "#14511"),
    ("POST", "/api/security-case-context/impact", "#14511"),
    ("POST", "/api/security-case-context/matches", "#14511"),
    ("POST", "/api/security-case-context/story", "#14511"),
    ("POST", "/api/security-case/connections", "#14511"),
    ("POST", "/api/security-case/connections/telemetry", "#14511"),
    ("POST", "/api/security-case/entity-activity", "#14511"),
    ("POST", "/api/security-case/incident-security", "#14511"),
    ("POST", "/api/security-case/resource-security", "#14511"),
    ("POST", "/api/security-case/resource-security-scope", "#14511"),
    ("POST", "/api/security-case/{}/ai-response/actions/{}/approve", "#14511"),
    ("POST", "/api/security-case/{}/ai-response/actions/{}/decline", "#14511"),
    ("POST", "/api/security-case/{}/ai-response/start", "#14511"),
    ("POST", "/api/security-case/{}/ai-triage/start", "#14511"),
    ("POST", "/api/security-event-connection/field-choices", "#14511"),
    ("POST", "/api/security-event-connection/test", "#14511"),
    ("POST", "/api/security-event-connection/{}/blocking/check", "#14511"),
    ("POST", "/api/security-event-connection/{}/blocking/put-back", "#14511"),
    ("POST", "/api/security-event-connection/{}/blocking/turn-off", "#14511"),
    ("POST", "/api/security-event-connection/{}/blocking/turn-on", "#14511"),
    ("POST", "/api/security-event-connection/{}/crowdsec/lift-ban", "#14511"),
    ("POST", "/api/security-event-connection/{}/run", "#14511"),
    ("POST", "/api/security-event-destination/test", "#14511"),
    ("POST", "/api/security-event/attack-campaigns", "#14511"),
    ("POST", "/api/security-event/attack-campaigns/block", "#14511"),
    ("POST", "/api/security-event/attack-campaigns/block-check", "#14511"),
    ("POST", "/api/security-event/attack-campaigns/network-challenge", "#14511"),
    ("POST", "/api/security-event/attack-campaigns/network-check", "#14511"),
    ("POST", "/api/security-event/attack-campaigns/of-case-address", "#14511"),
    ("POST", "/api/security-log-lines/check", "#14511"),
    ("POST", "/api/security-protected-entity/automatic", "#14511"),
    ("POST", "/api/security-trusted-proxies/automatic", "#14511"),
    ("POST", "/api/security-user-erasure-request/progress", "#14511"),
    ("POST", "/api/security-watchlist/import", "#14511"),
    ("POST", "/api/security-watchlist/read-now", "#14511"),
    ("POST", "/api/security-watchlist/readers", "#14511"),
    // #14516: Data Observability and Data Security, which refuse (ou_app::not_ported).
    ("POST", "/api/data-observability/alerts/{}/explanation", "#14516"),
    ("POST", "/api/data-observability/alerts/{}/feedback", "#14516"),
    ("POST", "/api/data-observability/alerts/{}/lineage", "#14516"),
    ("POST", "/api/data-observability/attention/count", "#14516"),
    ("POST", "/api/data-observability/bi-connections", "#14516"),
    ("POST", "/api/data-observability/bi-connections/{}/refresh-alert", "#14516"),
    ("POST", "/api/data-observability/bi-connections/{}/sync", "#14516"),
    ("POST", "/api/data-observability/checks/apply", "#14516"),
    ("POST", "/api/data-observability/checks/health", "#14516"),
    ("POST", "/api/data-observability/checks/suggest", "#14516"),
    ("POST", "/api/data-observability/checks/{}/alert", "#14516"),
    ("POST", "/api/data-observability/checks/{}/run-now", "#14516"),
    ("POST", "/api/data-observability/circuit-breaker", "#14516"),
    ("ANY", "/api/data-observability/data-products/{}/badge", "#14516"),
    ("POST", "/api/data-observability/data-products/{}/badge/reset", "#14516"),
    ("POST", "/api/data-observability/data-products/{}/sync", "#14516"),
    ("POST", "/api/data-observability/database-agents", "#14516"),
    ("POST", "/api/data-observability/issues", "#14516"),
    ("POST", "/api/data-observability/lineage/expand", "#14516"),
    ("POST", "/api/data-observability/lineage/map", "#14516"),
    ("POST", "/api/data-observability/overview", "#14516"),
    ("POST", "/api/data-observability/pipelines/lineage", "#14516"),
    ("POST", "/api/data-observability/pipelines/{}/circuit-breaker", "#14516"),
    ("POST", "/api/data-observability/quality", "#14516"),
    ("POST", "/api/data-observability/reconciliations/{}/run-now", "#14516"),
    ("POST", "/api/data-observability/reconciliations/{}/sync", "#14516"),
    ("POST", "/api/data-observability/spend/summary", "#14516"),
    ("POST", "/api/data-observability/storage-paths", "#14516"),
    ("POST", "/api/data-observability/storage-paths/{}", "#14516"),
    ("POST", "/api/data-observability/stores", "#14516"),
    ("POST", "/api/data-observability/stores/connect", "#14516"),
    ("POST", "/api/data-observability/stores/of-database-server", "#14516"),
    ("POST", "/api/data-observability/stores/suggestions", "#14516"),
    ("POST", "/api/data-observability/stores/{}/collect-now", "#14516"),
    ("POST", "/api/data-observability/stores/{}/delete", "#14516"),
    ("POST", "/api/data-observability/stores/{}/remove", "#14516"),
    ("POST", "/api/data-observability/stores/{}/settings", "#14516"),
    ("POST", "/api/data-observability/stores/{}/update", "#14516"),
    ("POST", "/api/data-observability/stores/{}/watch", "#14516"),
    ("POST", "/api/data-observability/tables/ai-apps", "#14516"),
    ("POST", "/api/data-observability/tables/dashboards", "#14516"),
    ("POST", "/api/data-observability/tables/errors", "#14516"),
    ("POST", "/api/data-observability/tables/lineage", "#14516"),
    ("POST", "/api/data-observability/tables/sensitivity", "#14516"),
    ("POST", "/api/data-observability/watched-tables", "#14516"),
    ("POST", "/api/data-security-ai-proposal/{}/approve", "#14516"),
    ("POST", "/api/data-security-ai-proposal/{}/dismiss", "#14516"),
    ("POST", "/api/data-security-ai-proposal/{}/undo", "#14516"),
    ("POST", "/api/data-security-custom-data-type/draft-with-ai", "#14516"),
    ("POST", "/api/data-security-issue-group/{}/fix", "#14516"),
    ("POST", "/api/data-security-issue-group/{}/fix-plan", "#14516"),
    ("POST", "/api/data-security-issue/{}/analysis", "#14516"),
    ("POST", "/api/data-security-issue/{}/code-fix", "#14516"),
    ("POST", "/api/data-security-issue/{}/containment", "#14516"),
    ("POST", "/api/data-security-issue/{}/explain", "#14516"),
    ("POST", "/api/data-security-issue/{}/fix-plan", "#14516"),
    ("POST", "/api/data-security-issue/{}/fix-with-ai", "#14516"),
    ("POST", "/api/data-security/ai-input", "#14516"),
    ("POST", "/api/data-security/audit-evidence", "#14516"),
    ("POST", "/api/data-security/audit-evidence/draft", "#14516"),
    ("POST", "/api/data-security/audit-evidence/edit", "#14516"),
    ("POST", "/api/data-security/compliance", "#14516"),
    ("POST", "/api/data-security/issue-groups", "#14516"),
    ("POST", "/api/data-security/overview", "#14516"),
    ("POST", "/api/data-security/record-of-processing", "#14516"),
    ("POST", "/api/data-security/resource-compliance", "#14516"),
    ("POST", "/api/data-security/resource-scope", "#14516"),
    ("POST", "/api/data-store-finding/{}/apply-to-similar", "#14516"),
    ("POST", "/api/data-store-finding/{}/drop-metric", "#14516"),
    ("POST", "/api/data-store-finding/{}/drop-metric-impact", "#14516"),
    ("POST", "/api/data-store-finding/{}/occurrences", "#14516"),
    ("POST", "/api/data-store-finding/{}/scrub", "#14516"),
    ("POST", "/api/data-store-finding/{}/scrub-impact", "#14516"),
    ("POST", "/api/data-store-finding/{}/similar", "#14516"),
    ("POST", "/api/data-store/{}/check-now", "#14516"),
    ("POST", "/api/data-store/{}/declared", "#14516"),
    ("POST", "/api/data-store/{}/draft-record", "#14516"),
    ("POST", "/api/data-store/{}/impact-assessment", "#14516"),
    ("POST", "/api/data-store/{}/impact-assessment/draft", "#14516"),
    ("POST", "/api/data-store/{}/impact-assessment/edit", "#14516"),
    ("POST", "/api/data-store/{}/record-field", "#14516"),
    ("POST", "/api/data-store/{}/respond", "#14516"),
    ("POST", "/api/data-store/{}/response-actions", "#14516"),
    ("POST", "/api/data-store/{}/scan-now", "#14516"),
    ("POST", "/api/security-case/{}/exposure-assessment", "#14516"),
    ("POST", "/api/security-case/{}/exposure-assessment/assess", "#14516"),
    ("POST", "/api/security-case/{}/exposure-assessment/draft", "#14516"),
    ("POST", "/api/security-case/{}/exposure-assessment/edit", "#14516"),
    ("POST", "/api/security-case/{}/exposure-assessment/held-for", "#14516"),
    ("POST", "/api/security-case/{}/exposure-assessment/people", "#14516"),
    ("POST", "/api/security-case/{}/exposure-assessment/read-logs", "#14516"),
    // #14518: other routes that refuse (ou_app::not_ported).
    ("POST", "/api/receiving-gaps", "#14518"),
    ("POST", "/api/scheduled-maintenance-external-calendar/{}/read-now", "#14518"),
    ("POST", "/api/status-page/listing-monitors", "#14518"),
    ("POST", "/api/telemetry/service-dependency-timeseries", "#14518"),
    ("POST", "/api/telemetry/service-operational-status", "#14518"),
    ("POST", "/status-page-api/test-email-report", "#14518"),
    // #14399: OneUptime Health.
    ("GET", "/api/global-config/update-status", "#14399"),
    // #14503: Kubernetes clusters (ou_app::not_ported).
    ("POST", "/api/kubernetes-resource/compliance/{}", "#14503"),
    ("POST", "/api/kubernetes-resource/needs-attention/{}", "#14503"),
    ("POST", "/api/kubernetes-resource/part/{}", "#14503"),
];

/// The routes the clients call that the Enterprise Edition's module serves
/// (`ee/Rust/ou-ee`): this test composes the Community Edition's server.
const ENTERPRISE_EDITION: &[(&str, &str)] = &[
    ("POST", "/api/billing-invoices/pay"),
    ("POST", "/api/billing-payment-methods/set-default"),
    ("POST", "/api/billing-payment-methods/setup"),
    ("GET", "/api/billing/customer-balance"),
    ("GET", "/api/billing/pay-as-you-go-status"),
    ("ANY", "/api/enterprise-license-page/details"),
    ("ANY", "/api/enterprise-license-page/license-key"),
    ("ANY", "/api/enterprise-license-page/offline-token"),
    ("ANY", "/api/enterprise-license-page/request-link"),
    ("GET", "/api/global-config/help-and-support/links"),
    ("ANY", "/api/marketplace/purchase/complete"),
    ("ANY", "/api/marketplace/purchase/details"),
    ("ANY", "/api/marketplace/purchase/dismiss"),
    ("GET", "/api/marketplace/usage"),
];

/// A method and a path.
type Requested = (&'static str, &'static str);

/// Addresses a client builds to hand to another program, not to request
/// itself, and what that program requests under each: those are requested
/// in its place.
const GIVEN_TO_OTHERS: &[(&str, &str, &[Requested])] = &[
    // The address of a calendar feed, in which the mobile app finds where
    // the feed's own path starts; a calendar app reads the feed.
    (
        "ANY",
        "/api/on-call-calendar/",
        &[("GET", "/api/on-call-calendar/user/{}")],
    ),
    // The address the Dashboard shows for a Matrix homeserver's appservice
    // registration: the homeserver sends its transactions under it.
    (
        "ANY",
        "/api/matrix/appservice/{}",
        &[
            ("PUT", "/api/matrix/appservice/{}/transactions/{}"),
            (
                "PUT",
                "/api/matrix/appservice/{}/_matrix/app/v1/transactions/{}",
            ),
        ],
    ),
    // The Prometheus server's address the Dashboard shows, to add to
    // Grafana: Grafana checks it, then queries it.
    (
        "ANY",
        "/api/prometheus",
        &[
            ("GET", "/api/prometheus/api/v1/status/buildinfo"),
            ("GET", "/api/prometheus/api/v1/query"),
        ],
    ),
];

/// What fills a part of a path a client fills at run time: an id no record has.
const SAMPLE_ID: &str = "7b0e3a52-5c3f-4d6e-9f1a-2b3c4d5e6f70";

/// The methods tried for a route sent from a place the client's sources do
/// not show.
const ANY_METHOD: [Method; 4] = [Method::GET, Method::POST, Method::PUT, Method::DELETE];

/// The methods the server's "Page not found" answers with a body; any other
/// gets an empty 404 (`ou_app::http::not_found`).
const NODE_METHODS: [Method; 5] = [
    Method::GET,
    Method::HEAD,
    Method::POST,
    Method::PUT,
    Method::DELETE,
];

/// What the server answers a request no route of it takes.
const PAGE_NOT_FOUND: &str = "Page not found - ";

/// What a handler says of what this server does not serve yet.
const NOT_SERVED_WORDS: &str = "not served by this OneUptime server";

/// How long one request may take: a handler still at work has taken it.
const ANSWER_WITHIN: Duration = Duration::from_secs(20);

/// How many requests are in flight at once.
const AT_ONCE: usize = 16;

/// The server's host: the frontends take any other as a customer's domain.
const HOST: &str = "oneuptime.example.com";

/// `client_routes.json`.
#[derive(Debug, Deserialize)]
struct Manifest {
    routes: Vec<ClientRoute>,
}

/// A route the clients call.
#[derive(Debug, Clone, Deserialize)]
struct ClientRoute {
    method: String,
    path: String,
    callers: Vec<String>,
}

/// What the server does with a route.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    /// A handler answers it.
    Served,
    /// No handler takes it: "Page not found".
    Unrouted,
    /// Its handler says that this server does not serve it yet, in these words.
    NotServedYet(String),
}

/// An answer, as far as this test reads it: its body only when it refuses.
#[derive(Debug)]
struct Answer {
    status: StatusCode,
    body: String,
}

/// The ingress's rewrites of a path's beginning, longest first:
/// `rewrite ^/identity(.*)$ /api/identity$1 break;` is
/// `("/identity", "/api/identity")`.
fn ingress_rewrites(template: &str) -> Vec<(String, String)> {
    let mut rewrites: Vec<(String, String)> = template
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            if words.next() != Some("rewrite") {
                return None;
            }
            let from = words
                .next()?
                .strip_prefix('^')?
                .strip_suffix("(.*)$")?
                .replace("\\.", ".");
            let to = words.next()?.strip_suffix("$1")?;
            let plain = !from.contains(['\\', '(', ')', '[', '*', '+', '?', '$', '|']);
            (plain && words.next() == Some("break;")).then(|| (from, to.to_string()))
        })
        .collect();
    rewrites.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.cmp(b)));
    rewrites.dedup_by(|a, b| a.0 == b.0);
    rewrites
}

/// The path the server is asked for when a client calls `client_path`.
fn server_path(rewrites: &[(String, String)], client_path: &str) -> String {
    let path = client_path.replace("{}", SAMPLE_ID);
    rewrites
        .iter()
        .find_map(|(from, to)| {
            path.strip_prefix(from.as_str())
                .map(|rest| format!("{to}{rest}"))
        })
        .unwrap_or(path)
}

/// The methods tried for a route the manifest says is sent with `method`.
fn methods_of(method: &str) -> TestResult<Vec<Method>> {
    if method == "ANY" {
        return Ok(ANY_METHOD.to_vec());
    }
    Ok(vec![Method::from_bytes(method.as_bytes())?])
}

/// Sends `method uri` with `headers`, and a JSON object for a method that
/// carries one. `None`: still at work after [`ANSWER_WITHIN`].
async fn answer(
    router: &Router,
    method: &Method,
    uri: &str,
    headers: &[(&str, &str)],
) -> TestResult<Option<Answer>> {
    let mut builder = Request::builder().method(method.clone()).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let body = if [Method::POST, Method::PUT, Method::PATCH].contains(method) {
        builder = builder.header("content-type", "application/json");
        Body::from("{}")
    } else {
        Body::empty()
    };
    let request = builder.body(body)?;
    let Ok(response) = tokio::time::timeout(ANSWER_WITHIN, router.clone().oneshot(request)).await
    else {
        return Ok(None);
    };
    let response = response?;
    let status = response.status();
    if !status.is_client_error() && !status.is_server_error() {
        return Ok(Some(Answer {
            status,
            body: String::new(),
        }));
    }
    let body = match tokio::time::timeout(ANSWER_WITHIN, response.into_body().collect()).await {
        Ok(Ok(collected)) => String::from_utf8_lossy(&collected.to_bytes()).into_owned(),
        _ => String::new(),
    };
    Ok(Some(Answer { status, body }))
}

/// Whether `answer` is the server's own, to a request no route takes.
fn is_unrouted(method: &Method, answer: &Answer) -> bool {
    answer.status == StatusCode::NOT_FOUND
        && (answer.body.contains(PAGE_NOT_FOUND)
            || (answer.body.is_empty() && !NODE_METHODS.contains(method)))
}

/// What `answer` says, when it says that this server does not serve it yet.
fn not_served_yet(answer: &Answer) -> Option<String> {
    if !answer.body.contains(NOT_SERVED_WORDS) {
        return None;
    }
    let message = serde_json::from_str::<serde_json::Value>(&answer.body)
        .ok()
        .and_then(|body| {
            ["message", "error"].iter().find_map(|key| {
                body.get(key)
                    .and_then(|value| value.as_str())
                    .map(str::to_string)
            })
        })
        .unwrap_or_else(|| answer.body.clone());
    Some(message)
}

/// The refusal `ou_app::not_ported`'s register says `method uri` answers,
/// if it names the route: `:name` in its paths takes any one segment.
fn registered_refusal(method: &Method, uri: &str) -> Option<&'static str> {
    let path = uri.split(['?', '#']).next().unwrap_or(uri);
    let asked: Vec<&str> = path.split('/').collect();
    NOT_PORTED_ROUTES.iter().find_map(|entry| {
        entry
            .routes
            .iter()
            .any(|route| {
                let Some((verb, pattern)) = route.split_once(' ') else {
                    return false;
                };
                let segments: Vec<&str> = pattern.split('/').collect();
                verb == method.as_str()
                    && segments.len() == asked.len()
                    && segments
                        .iter()
                        .zip(&asked)
                        .all(|(want, got)| want.starts_with(':') || want == got)
            })
            .then_some(entry.answer)
    })
}

/// The requests that go with a route: as no one, and as the owner of a project.
struct Callers<'a> {
    anonymous: &'a [(&'a str, &'a str)],
    owner: &'a [(&'a str, &'a str)],
}

/// What the server does with `route`: served when any method it is tried
/// with is, as no one or as the owner of a project.
async fn verdict(
    router: &Router,
    rewrites: &[(String, String)],
    callers: &Callers<'_>,
    route: &ClientRoute,
) -> TestResult<Verdict> {
    let uri = server_path(rewrites, &route.path);
    // What ends a session is not asked again with the owner's: the rest
    // would be asked as no one.
    let ask_as_owner = !uri.starts_with("/api/identity/");
    let mut said: Option<String> = None;
    for method in methods_of(&route.method)? {
        // The register's word for it, which holds when the handler refuses
        // what it is sent here first (an empty body, an id no record has).
        if let Some(refusal) = registered_refusal(&method, &uri) {
            said = Some(refusal.to_string());
            continue;
        }
        let Some(first) = answer(router, &method, &uri, callers.anonymous).await? else {
            return Ok(Verdict::Served);
        };
        if is_unrouted(&method, &first) {
            continue;
        }
        if let Some(words) = not_served_yet(&first) {
            said = Some(words);
            continue;
        }
        if !first.status.is_client_error() || !ask_as_owner {
            return Ok(Verdict::Served);
        }
        let Some(second) = answer(router, &method, &uri, callers.owner).await? else {
            return Ok(Verdict::Served);
        };
        if let Some(words) = not_served_yet(&second) {
            said = Some(words);
            continue;
        }
        if is_unrouted(&method, &second) {
            continue;
        }
        return Ok(Verdict::Served);
    }
    Ok(said.map_or(Verdict::Unrouted, Verdict::NotServedYet))
}

/// The project owner's ids, the same in each run: what the server keeps of
/// them in the shared Valkey is kept under the same keys each time, and
/// `forget_owner` removes it.
const OWNER: Uuid = Uuid::from_u128(0xc1e4_7a05_0001_4000_8000_0000_0000_0001);
const PROJECT: Uuid = Uuid::from_u128(0xc1e4_7a05_0002_4000_8000_0000_0000_0002);

/// A person, signed in, who owns a project of their own: the cookie and the
/// project's id.
async fn project_owner(
    pool: &sqlx::PgPool,
    env: &ou_config::EnvSource,
) -> TestResult<(String, String)> {
    let user = OWNER;
    let project = PROJECT;
    let team = Uuid::from_u128(0xc1e4_7a05_0003_4000_8000_0000_0000_0003);
    let email = format!("client-routes-{}@example.com", user.simple());
    let store = identity_store(pool.clone());
    store
        .upsert_user(UserRecord {
            id: user.to_string(),
            email: email.clone(),
            name: "Client Routes".into(),
            timezone: None,
            clock_format: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
            is_password_generated: false,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $3)"#,
    )
    .bind(project)
    .bind("Client Routes")
    .bind(format!("client-routes-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Owners', $3)"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("owners-{}", team.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::from_u128(0xc1e4_7a05_0004_4000_8000_0000_0000_0004))
    .bind(project)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission") VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#,
    )
    .bind(Uuid::from_u128(0xc1e4_7a05_0005_4000_8000_0000_0000_0005))
    .bind(project)
    .bind(team)
    .execute(pool)
    .await?;
    let session = store
        .create_session(&user.to_string(), true, None, None)
        .await?
        .id;
    let claims = UserSessionClaims {
        user_id: user.to_string(),
        email,
        name: "Client Routes".into(),
        timezone: None,
        is_master_admin: false,
        is_global_login: true,
        session_id: session,
        signed_in_at: None,
        last_active_at: None,
    };
    let key = token_signing_key(pool, env).await?;
    let token = JsonWebToken::sign_user_login_token(&key, &claims, 3600, None)?;
    Ok((format!("user-token={token}"), project.to_string()))
}

/// Removes what the server kept of the project owner in Valkey, which the
/// tests share: the user and their permissions in the project, cached for a
/// day. (The rate limits' counts of their requests go in minutes.)
async fn forget_owner() -> TestResult {
    let Some(url) = service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = ValkeyCacheBackend::connect(&url).await?;
    for key in [
        format!("user-{OWNER}"),
        format!("project-permissions-{OWNER}:{PROJECT}"),
    ] {
        valkey.delete(&key).await?;
    }
    Ok(())
}

/// The line `NOT_SERVED_YET` would hold for `route`, and why.
fn entry(route: &ClientRoute, verdict: &Verdict) -> String {
    let why = match verdict {
        Verdict::Served => "served".to_string(),
        Verdict::Unrouted => "no route".to_string(),
        Verdict::NotServedYet(words) => format!("\"{words}\""),
    };
    format!(
        "    (\"{}\", \"{}\", \"#?\"), // {why}; called by {}",
        route.method,
        route.path,
        route.callers.join(", ")
    )
}

#[test]
fn the_ingress_hands_each_client_prefix_to_the_server() {
    let rewrites = ingress_rewrites(INGRESS);
    for (client, server) in [
        ("/identity/login", "/api/identity/login"),
        ("/notification/sms/test", "/api/notification/sms/test"),
        ("/file/image/{}", &format!("/api/file/image/{SAMPLE_ID}")),
        (
            "/status-page-api/overview/{}",
            &format!("/api/status-page/overview/{SAMPLE_ID}"),
        ),
        (
            "/status-page-identity-api/login/{}",
            &format!("/api/identity/status-page/login/{SAMPLE_ID}"),
        ),
        (
            "/status-page-sso-api/sso-url/{}",
            &format!("/api/identity/status-page-sso/sso-url/{SAMPLE_ID}"),
        ),
        (
            "/status-page-oidc-api/oidc-url/{}",
            &format!("/api/identity/status-page-oidc/oidc-url/{SAMPLE_ID}"),
        ),
        (
            "/public-dashboard-api/view/{}",
            &format!("/api/dashboard/view/{SAMPLE_ID}"),
        ),
        ("/api/monitor/{}", &format!("/api/monitor/{SAMPLE_ID}")),
        ("/workflow/model-schema", "/workflow/model-schema"),
        ("/runbook/run", "/runbook/run"),
    ] {
        assert_eq!(server_path(&rewrites, client), server, "{client}");
    }
}

#[test]
fn the_manifest_names_routes_and_the_lists_name_each_once() -> TestResult {
    let manifest: Manifest = serde_json::from_str(CLIENT_ROUTES)?;
    assert!(manifest.routes.len() > 500, "{}", manifest.routes.len());
    for route in &manifest.routes {
        methods_of(&route.method)?;
        assert!(route.path.starts_with('/'), "{route:?}");
        assert!(!route.callers.is_empty(), "{route:?}");
    }
    let mut named = BTreeSet::new();
    for (method, path, issue) in NOT_SERVED_YET {
        methods_of(method)?;
        assert!(
            named.insert((*method, *path)),
            "{method} {path} is listed twice"
        );
        assert!(
            issue.starts_with('#'),
            "{method} {path}: {issue} is not an issue"
        );
    }
    for (method, path) in ENTERPRISE_EDITION {
        methods_of(method)?;
        assert!(
            named.insert((*method, *path)),
            "{method} {path} is listed twice"
        );
    }
    for (method, path, asked) in GIVEN_TO_OTHERS {
        assert!(
            named.insert((*method, *path)),
            "{method} {path} is listed twice"
        );
        assert!(
            !asked.is_empty(),
            "{method} {path}: what is requested under it?"
        );
        for (method, _) in *asked {
            methods_of(method)?;
        }
    }
    Ok(())
}

/// The routes this test requests for the ones the clients call: each as the
/// client calls it, but an address a client hands to another program, for
/// which that program's requests.
fn requested(routes: &[ClientRoute]) -> Vec<ClientRoute> {
    let mut requested = Vec::new();
    for route in routes {
        let given = GIVEN_TO_OTHERS
            .iter()
            .find(|(method, path, _)| *method == route.method && *path == route.path);
        match given {
            Some((_, _, asked)) => {
                requested.extend(asked.iter().map(|(method, path)| ClientRoute {
                    method: (*method).to_string(),
                    path: (*path).to_string(),
                    callers: route.callers.clone(),
                }));
            }
            None => requested.push(route.clone()),
        }
    }
    requested
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_routes_the_clients_call_are_served() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let Some(clickhouse) = TestClickHouseDatabase::reserve()? else {
        return Ok(());
    };
    clickhouse
        .server()
        .execute(&format!(
            "CREATE DATABASE IF NOT EXISTS `{}`",
            clickhouse.database()
        ))
        .await?;
    let pool = services.db.connect().await?;
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let files = image()?;
    let env = services.env(&[
        ("HOST", HOST),
        ("ONEUPTIME_SECRET", concat!("client-routes-", "cluster-key")),
        ("APP_VERSION", "9.9.9"),
        ("CLICKHOUSE_DATABASE", clickhouse.database()),
    ]);
    let ran = BootStep::new("the database migrations", || async {
        Ok("nothing to do".to_string())
    });
    let server = compose(&env, files.path(), vec![ran]).await?;
    mounted(&server).await?;
    let router = &server.router;
    tokio::time::timeout(LIMIT, async {
        loop {
            if let Ok(ready) = get(router, "/status/ready", &[]).await {
                if ready.status == 200 {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;

    let (cookie, project) = project_owner(&pool, &env).await?;
    let anonymous = [("host", HOST)];
    let owner = [
        ("host", HOST),
        ("cookie", cookie.as_str()),
        (HEADER_TENANT_ID, project.as_str()),
    ];
    let callers = Callers {
        anonymous: &anonymous,
        owner: &owner,
    };

    // The server's "Page not found" is told apart from a handler's answer.
    let nowhere = answer(
        router,
        &Method::GET,
        "/api/client-routes-test-no-such-route",
        &anonymous,
    )
    .await?
    .ok_or("the server did not answer")?;
    assert!(is_unrouted(&Method::GET, &nowhere), "{nowhere:?}");

    let manifest: Manifest = serde_json::from_str(CLIENT_ROUTES)?;
    let rewrites = ingress_rewrites(INGRESS);
    let routes = requested(&manifest.routes);
    let verdicts: Vec<(ClientRoute, TestResult<Verdict>)> = stream::iter(routes.iter().cloned())
        .map(|route| {
            let rewrites = &rewrites;
            let callers = &callers;
            async move {
                let verdict = verdict(router, rewrites, callers, &route).await;
                (route, verdict)
            }
        })
        .buffer_unordered(AT_ONCE)
        .collect()
        .await;

    // The owner was signed in throughout: a route that ended their session
    // would have made every later answer one to no one.
    let still = answer(router, &Method::GET, "/api/identity/sessions", &owner)
        .await?
        .ok_or("the server did not answer")?;
    assert_eq!(still.status, StatusCode::OK, "{still:?}");
    forget_owner().await?;

    // Each list's entries, by method and path, with the list they are in.
    let mut listed: BTreeMap<(&str, &str), String> = BTreeMap::new();
    for (method, path, issue) in NOT_SERVED_YET {
        listed.insert((*method, *path), format!("NOT_SERVED_YET ({issue})"));
    }
    for (method, path) in ENTERPRISE_EDITION {
        listed.insert((*method, *path), "ENTERPRISE_EDITION".to_string());
    }
    let mut called: BTreeSet<(String, String)> = manifest
        .routes
        .iter()
        .map(|route| (route.method.clone(), route.path.clone()))
        .collect();
    called.extend(
        routes
            .iter()
            .map(|route| (route.method.clone(), route.path.clone())),
    );
    let mut missing = Vec::new();
    let mut served_now = Vec::new();
    for (route, verdict) in verdicts {
        let verdict = verdict?;
        let list = listed.get(&(route.method.as_str(), route.path.as_str()));
        match (&verdict, list) {
            (Verdict::Served, Some(list)) => {
                served_now.push(format!("{} {}: in {list}", route.method, route.path));
            }
            (Verdict::Unrouted | Verdict::NotServedYet(_), None) => {
                missing.push(entry(&route, &verdict));
            }
            _ => {}
        }
    }
    let mut uncalled: Vec<String> = listed
        .iter()
        .filter(|((method, path), _)| {
            !called.contains(&((*method).to_string(), (*path).to_string()))
        })
        .map(|((method, path), list)| format!("{method} {path}: in {list}"))
        .collect();
    uncalled.extend(
        GIVEN_TO_OTHERS
            .iter()
            .filter(|(method, path, _)| {
                !manifest
                    .routes
                    .iter()
                    .any(|route| route.method == *method && route.path == *path)
            })
            .map(|(method, path, _)| format!("{method} {path}: in GIVEN_TO_OTHERS")),
    );
    missing.sort();
    served_now.sort();

    let mut report = String::new();
    if !missing.is_empty() {
        report.push_str(&format!(
            "\nThe clients call these routes, which are not served and which NOT_SERVED_YET does not name ({}). Serve each, take it out of the client, or add it to NOT_SERVED_YET with the issue that tracks it:\n{}\n",
            missing.len(),
            missing.join("\n")
        ));
    }
    if !served_now.is_empty() {
        report.push_str(&format!(
            "\nThese listed routes are served now ({}): take them out of their list:\n{}\n",
            served_now.len(),
            served_now.join("\n")
        ));
    }
    if !uncalled.is_empty() {
        report.push_str(&format!(
            "\nNo client calls these listed routes any more ({}): take them out of their list:\n{}\n",
            uncalled.len(),
            uncalled.join("\n")
        ));
    }
    assert!(report.is_empty(), "{report}");
    Ok(())
}
