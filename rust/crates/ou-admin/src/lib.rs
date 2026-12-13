//! The app-level routes the ingress and the Admin Dashboard ask OneUptime
//! (#14023), as the Node app answers them:
//!
//! - `POST /api/ingress/certificates`: the TLS certificates nginx serves, for
//!   the ingress's certificate fetch, behind the cluster key
//!   (`App/API/IngressCertificates.ts`);
//! - `GET /api/status-page/custom-domain-allowed`: whether a name is a
//!   verified custom domain, for an ingress that issues certificates on
//!   demand (`App/API/CustomDomainAllowed.ts`);
//! - `GET /status/health`: OneUptime Health in a word, for monitors outside
//!   the installation (`App/API/StatusHealth.ts`).
//!
//! [`build_admin_router`] gives them to the app's router.

pub mod answers;
pub mod certificates;
pub mod clock;
pub mod custom_domain_allowed;
pub mod ingress_certificates;
pub mod status_health;
pub mod text;

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use ou_security::{ClientIpResolver, ClusterKeyAuthorization, RateLimitStore};
use sqlx::PgPool;

use crate::certificates::{CertificateRows, EncryptionSecrets, PgCertificateRows};
use crate::clock::{system_clock, Clock};
use crate::custom_domain_allowed::{
    CustomDomainAllowedRateLimit, CustomDomainAllowedReader, CustomDomainAllowedState,
    CustomDomainLookup, PgCustomDomainLookup, CUSTOM_DOMAIN_ALLOWED_CACHE_ENTRIES,
};
use crate::ingress_certificates::IngressCertificatesState;
use crate::status_health::{
    InstallationHealthFindings, StatusHealthReader, STATUS_HEALTH_TIMEOUT_MS,
};

/// What the routes read, kept for the life of the app.
#[derive(Debug, Clone)]
pub struct AdminState {
    /// The ingress's certificates.
    pub ingress: IngressCertificatesState,
    /// The custom domains' answers.
    pub custom_domain_allowed: CustomDomainAllowedState,
    /// OneUptime Health's answer.
    pub status_health: Arc<StatusHealthReader>,
    /// The cluster key the ingress's route takes.
    pub cluster_key: Arc<ClusterKeyAuthorization>,
}

/// What the app hands the routes.
#[derive(Debug, Clone)]
pub struct AdminSettings {
    /// `HOST`, as it is set: the primary host's certificate is its.
    pub host: String,
    /// `ENCRYPTION_SECRET`, and `ENCRYPTION_SECRET_PREVIOUS`: the keys the
    /// certificates' private keys are kept under.
    pub encryption: EncryptionSecrets,
}

/// The parts of [`AdminState`] that are not read from PostgreSQL.
#[derive(Debug, Clone)]
pub struct AdminServices {
    /// The cluster key the ingress's route takes: the app's own.
    pub cluster_key: Arc<ClusterKeyAuthorization>,
    /// The counter OneUptime's rate limits keep in Valkey, or `None` without
    /// one: then nothing is refused.
    pub rate_limit_store: Option<Arc<dyn RateLimitStore>>,
    /// The addresses requests come from, as the app's proxies tell them.
    pub client_ip: ClientIpResolver,
    /// OneUptime Health's findings, or `None` while this release does not
    /// work them out: then `/status/health` answers unknown.
    pub installation_health: Option<Arc<dyn InstallationHealthFindings>>,
}

impl AdminState {
    /// The routes' state over the database `pool` connects to.
    pub fn new(pool: PgPool, settings: AdminSettings, services: AdminServices) -> Self {
        let rows: Arc<dyn CertificateRows> =
            Arc::new(PgCertificateRows::new(pool.clone(), settings.encryption));
        let lookup: Arc<dyn CustomDomainLookup> = Arc::new(PgCustomDomainLookup::new(pool));
        Self::from_parts(rows, lookup, &settings.host, services, system_clock())
    }

    /// The routes' state over `rows` and `lookup`, on `clock`.
    pub fn from_parts(
        rows: Arc<dyn CertificateRows>,
        lookup: Arc<dyn CustomDomainLookup>,
        host: &str,
        services: AdminServices,
        clock: Clock,
    ) -> Self {
        Self {
            ingress: IngressCertificatesState {
                rows,
                host: Arc::from(host),
            },
            custom_domain_allowed: CustomDomainAllowedState {
                reader: Arc::new(CustomDomainAllowedReader::new(
                    lookup,
                    Arc::clone(&clock),
                    CUSTOM_DOMAIN_ALLOWED_CACHE_ENTRIES,
                )),
                rate_limit: Arc::new(CustomDomainAllowedRateLimit::new(
                    services.rate_limit_store,
                    Arc::clone(&clock),
                )),
                client_ip: services.client_ip,
            },
            status_health: Arc::new(StatusHealthReader::new(
                services.installation_health,
                Duration::from_millis(STATUS_HEALTH_TIMEOUT_MS),
                clock,
            )),
            cluster_key: services.cluster_key,
        }
    }
}

/// Node's `ClusterKeyAuthorization.isAuthorizedServiceMiddleware`: the request
/// names this installation's cluster key in its header, or is refused before
/// its route reads it.
async fn require_cluster_key(
    State(state): State<AdminState>,
    request: Request,
    next: Next,
) -> Response {
    Arc::clone(&state.cluster_key)
        .authorize_request(request, next)
        .await
}

/// The routes, at the paths the Node app serves them.
pub fn build_admin_router(state: AdminState) -> Router {
    let ingress = Router::new()
        .route(
            "/api/ingress/certificates",
            post(ingress_certificates::handle),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_cluster_key,
        ));
    Router::new()
        .route(
            "/api/status-page/custom-domain-allowed",
            get(custom_domain_allowed::handle),
        )
        .route("/status/health", get(status_health::handle))
        .merge(ingress)
        .with_state(state)
}
