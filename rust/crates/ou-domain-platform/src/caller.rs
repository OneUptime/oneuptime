//! Who is calling a platform route, derived as Node derives it.
//!
//! Node gives these routes their caller through `UserMiddleware` and
//! `ProjectMiddleware`: the session, project API key, master API key or MCP
//! delegation behind the request, and the project its `tenantid` names. The
//! platform does the same through ou-base-api's [`resolve_caller`] over an
//! [`AuthResolver`], never from headers a client writes, and refuses a
//! credential as Node does: in `message` where the middleware answers the
//! refusal itself, in `error` where it hands it to Express's error handler.
//!
//! [`crate::build_api_router`] installs the caller layer on every route. The layer
//! removes the identity headers this crate once trusted and attaches what the
//! request's credentials prove, which only it can make. Handlers read it
//! through [`RequestHeaders`]; a route served without the layer finds nothing
//! attached, and the request is refused (500) before its handler runs.

use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::ops::Deref;
use std::sync::Arc;

use axum::extract::{ConnectInfo, FromRequestParts, Path, Query, Request, State};
use axum::http::request::Parts;
use axum::http::HeaderMap;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::Router;
use ou_base_api::{
    resolve_caller, AuthRequestInput, AuthResolver, RefusedBy, MASTER_API_KEY_AUDIT_NAME,
};
use ou_db_pg::{DbError, InteractionProps, RbacEngine, UserType};

pub use crate::caller_guard::{CallerGuard, AI_UNAVAILABLE, STORE_UNAVAILABLE};
use crate::state::{CallerPrincipal, CredentialKind, PlatformDomainState};
use crate::PlatformError;

/// The headers this crate once read as its caller. Client-sent copies never
/// reach a handler.
const RETIRED_IDENTITY_HEADERS: [&str; 9] = [
    "x-user-id",
    "x-user-name",
    "masterapikey",
    "x-master-api-key",
    "x-permissions",
    "x-reads-every-record",
    "x-project-member",
    "x-creatable-kinds",
    "x-read-only",
];

/// A request that carries no credential, to a route that needs one.
const AUTHENTICATION_REQUIRED: &str = "Authentication is required.";

/// What the platform needs to tell who is calling: the resolver behind Node's
/// session, API-key and project checks.
#[derive(Clone)]
pub struct PlatformAuth {
    resolver: Arc<dyn AuthResolver>,
}

impl PlatformAuth {
    /// Tells callers apart with `resolver`.
    pub fn new(resolver: Arc<dyn AuthResolver>) -> Self {
        Self { resolver }
    }
}

/// The resolver holds the secrets sessions are signed with: nothing of it is printed.
impl fmt::Debug for PlatformAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlatformAuth").finish_non_exhaustive()
    }
}

/// Installs the caller layer on every route of `router`.
pub(crate) fn with_callers(
    router: Router<Arc<PlatformDomainState>>,
    auth: PlatformAuth,
) -> Router<Arc<PlatformDomainState>> {
    router.layer(middleware::from_fn_with_state(auth, attach_caller))
}

async fn attach_caller(State(auth): State<PlatformAuth>, request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    for name in RETIRED_IDENTITY_HEADERS {
        parts.headers.remove(name);
    }
    let Path(path_params) = Path::<HashMap<String, String>>::from_request_parts(&mut parts, &())
        .await
        .unwrap_or(Path(HashMap::new()));
    let Query(query_params) =
        Query::<HashMap<String, String>>::try_from_uri(&parts.uri).unwrap_or(Query(HashMap::new()));
    let input = AuthRequestInput {
        path_params,
        query_params,
        headers: parts.headers.clone(),
        body: None,
    };
    let verified = match resolve_caller(auth.resolver.as_ref(), &input).await {
        Ok(props) => Ok(Verified {
            principal: principal_of(&props),
            props: Arc::new(props),
        }),
        Err(refusal) => Err(Refusal {
            error: Arc::new(refusal.error),
            refused_by: refusal.refused_by,
        }),
    };
    parts.extensions.insert(VerifiedCaller(verified));
    next.run(Request::from_parts(parts, body)).await
}

/// Why the request's credential was refused, as Node refuses it, and who
/// answers the refusal.
#[derive(Debug, Clone)]
struct Refusal {
    error: Arc<DbError>,
    refused_by: RefusedBy,
}

impl Refusal {
    /// The refusal, in the field Node answers it in. A caller the database could not be asked
    /// about is a failure of the server's own.
    fn answer(&self) -> PlatformError {
        let code = self.error.exception_code();
        let message = self.error.to_string();
        let is_failure = matches!(*self.error, DbError::Database(_));
        match self.refused_by {
            RefusedBy::Middleware if is_failure => PlatformError::Internal(message),
            RefusedBy::Middleware => PlatformError::Refused { code, message },
            RefusedBy::ErrorHandler if is_failure => PlatformError::ThrownInternal(message),
            RefusedBy::ErrorHandler => PlatformError::Thrown { code, message },
        }
    }
}

/// What the caller layer proved of a request, or why its credential was
/// refused.
#[derive(Clone)]
struct VerifiedCaller(Result<Verified, Refusal>);

/// A request's caller, as the caller layer proved it.
#[derive(Clone)]
struct Verified {
    /// Who is calling: none without a credential.
    principal: Option<CallerPrincipal>,
    /// The props Node's middleware hands the route's handler
    /// (`CommonAPI.getDatabaseCommonInteractionProps`), an anonymous
    /// request's included.
    props: Arc<InteractionProps>,
}

/// The caller `props` describe; `None` for an anonymous request.
pub(crate) fn principal_of(props: &InteractionProps) -> Option<CallerPrincipal> {
    let kind = match props.user_type {
        UserType::Public | UserType::Workflow => return None,
        UserType::Api => CredentialKind::ApiKey,
        UserType::MasterAdmin
            if props.api_key_name.as_deref() == Some(MASTER_API_KEY_AUDIT_NAME) =>
        {
            CredentialKind::MasterApiKey
        }
        UserType::User | UserType::MasterAdmin => CredentialKind::HumanSession,
    };
    let access = props
        .tenant_id
        .as_deref()
        .and_then(|tenant| props.tenant_access(tenant));
    // What the caller holds in the project, the global permissions (and the
    // `Public` everyone holds) included, as Node's `HeldPermissions` reads it.
    let held = RbacEngine::held_permissions_for(props, props.tenant_id.as_deref());
    Some(CallerPrincipal {
        kind,
        user_id: (kind == CredentialKind::HumanSession)
            .then(|| props.user_id.clone())
            .flatten(),
        user_name: None,
        project_id: props.tenant_id.clone(),
        permissions: held.allowed,
        project_wide_permissions: held.allowed_project_wide,
        blocked_permissions: held.blocked,
        label_blocked_permissions: held.blocked_for_some_labels,
        is_master_admin: props.is_master_admin,
        // A project API key belongs to the project it names; a person is a
        // member of the projects they hold permissions in.
        is_project_member: props.is_master_admin
            || kind == CredentialKind::ApiKey
            || access.is_some_and(|access| !access.is_sso_sign_in_awaited),
        is_read_only: props.is_read_only_credential,
    })
}

/// The request's headers, with its caller as the caller layer verified it
/// and the address it came from. Only the layer attaches what this reads.
pub struct RequestHeaders {
    headers: HeaderMap,
    caller: Result<Verified, Refusal>,
    client_ip: Option<String>,
}

impl RequestHeaders {
    /// The address the request came from (`resolveClientIp`): read from the
    /// trusted, right-hand end of `X-Forwarded-For` (the transport peer's
    /// without proxies), never an entry the caller wrote; `None` when it
    /// cannot be told.
    pub fn client_ip(&self) -> Option<&str> {
        self.client_ip.as_deref()
    }

    /// Who is calling: `None` for a request with no credential, and for one
    /// whose credential was refused.
    pub fn principal(&self) -> Option<CallerPrincipal> {
        self.caller
            .as_ref()
            .ok()
            .and_then(|verified| verified.principal.clone())
    }

    /// Who is calling (`None` without a credential), or the refusal of the
    /// credential the request carried, as `UserMiddleware.getUserMiddleware`
    /// refuses it before a route's handler runs.
    pub fn caller(&self) -> Result<Option<CallerPrincipal>, PlatformError> {
        Ok(self.verified()?.principal.clone())
    }

    /// What `UserMiddleware.getUserMiddleware` hands a route's handler as its
    /// props, an anonymous request's included, or the refusal of the
    /// credential the request carried.
    pub(crate) fn props(&self) -> Result<&InteractionProps, PlatformError> {
        Ok(&self.verified()?.props)
    }

    /// What the caller layer proved of the request, or the refusal of the
    /// credential it carried, as the middleware refuses it.
    fn verified(&self) -> Result<&Verified, PlatformError> {
        self.caller.as_ref().map_err(Refusal::answer)
    }

    /// Who is calling, or why not: the refusal of the credential the request
    /// carried, else 401 for a request that carried none.
    pub fn require_principal(&self) -> Result<CallerPrincipal, PlatformError> {
        self.caller()?
            .ok_or_else(|| PlatformError::NotAuthenticated(AUTHENTICATION_REQUIRED.to_string()))
    }

    #[cfg(test)]
    pub(crate) fn anonymous(headers: HeaderMap) -> Self {
        let client_ip = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(',').next())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Self {
            headers,
            caller: Ok(Verified {
                principal: None,
                props: Arc::new(InteractionProps::public()),
            }),
            client_ip,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        headers: HeaderMap,
        principal: Option<CallerPrincipal>,
        props: InteractionProps,
    ) -> Self {
        let client_ip = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(',').next())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Self {
            headers,
            caller: Ok(Verified {
                principal,
                props: Arc::new(props),
            }),
            client_ip,
        }
    }
}

impl Deref for RequestHeaders {
    type Target = HeaderMap;

    fn deref(&self) -> &HeaderMap {
        &self.headers
    }
}

/// The request's headers carry its session token or API key: nothing of them is printed.
impl fmt::Debug for RequestHeaders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestHeaders").finish_non_exhaustive()
    }
}

impl FromRequestParts<Arc<PlatformDomainState>> for RequestHeaders {
    type Rejection = PlatformError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<PlatformDomainState>,
    ) -> Result<Self, Self::Rejection> {
        let VerifiedCaller(caller) = parts
            .extensions
            .get::<VerifiedCaller>()
            .cloned()
            .ok_or_else(|| {
                PlatformError::Internal(
                    "This route was served without its caller layer.".to_string(),
                )
            })?;
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(peer)| peer.ip());
        Ok(Self {
            client_ip: state.config.client_ip.resolve(&parts.headers, peer),
            headers: parts.headers.clone(),
            caller,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use ou_base_api::InMemoryAuthResolver;

    /// Neither the resolver's secrets nor a request's credentials are printed.
    #[test]
    fn nothing_a_caller_proves_themselves_with_is_printed() {
        let auth = PlatformAuth::new(Arc::new(InMemoryAuthResolver::default()));
        assert_eq!(format!("{auth:?}"), "PlatformAuth { .. }");
        let mut headers = HeaderMap::new();
        headers.insert("cookie", HeaderValue::from_static("user-token=placeholder"));
        let request = RequestHeaders {
            headers,
            caller: Ok(Verified {
                principal: None,
                props: Arc::new(InteractionProps::public()),
            }),
            client_ip: None,
        };
        assert_eq!(format!("{request:?}"), "RequestHeaders { .. }");
    }
}
