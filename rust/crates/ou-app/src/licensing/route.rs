//! `GET /api/global-config/license` (Node's `GlobalConfigAPI`, behind
//! `UserMiddleware.getUserMiddleware` alone, never `CommonAPI`, so no project
//! or plan holds the caller): the license on either edition, whole to a
//! master admin and what the edition pill shows to anyone else. The
//! sign-in page reads it too, so it asks no one to sign in, unless the caller
//! says it is signed in (`?signedIn=true`, as the dashboards do): then no
//! session means an expired one, answered 401 so the client renews it rather
//! than read the anonymous answer as "unlicensed".

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use ou_base_api::router::{middleware_error_answer, route_error_answer};
use ou_base_api::{
    resolve_user_middleware, AuthRefusal, AuthRequestInput, AuthResolver, RefusedBy,
};
use ou_db_pg::{DbError, PgService, UserType};
use ou_wire::{is_valid_request_id, WireErrorResponse, HEADER_REQUEST_ID};
use serde_json::Value;

use super::{
    build_license_response, license_snapshot, read_license_response_config, seat_usage,
    EnterpriseLicensing, LicenseResponseAudience, LicenseResponseData, LicenseResponseSettings,
};

/// Where Node serves it: the model's CRUD path and `/license`, under `/api`.
pub const LICENSE_PATH: &str = "/api/global-config/license";

/// `UserMiddleware.AUTHENTICATION_REQUIRED_MESSAGE`.
const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

/// What the route answers from.
#[derive(Clone)]
pub struct LicenseRoute {
    /// Who is asking, read as every route reads it.
    pub resolver: Arc<dyn AuthResolver>,
    /// The shared service the row is read with.
    pub service: Arc<PgService>,
    /// Whether the Enterprise Edition runs (`EnterpriseEdition.isLoaded`).
    pub is_enterprise: bool,
    /// The Enterprise module's license, where it gives one.
    pub licensing: Option<Arc<dyn EnterpriseLicensing>>,
    /// What the answer reads from the environment.
    pub settings: LicenseResponseSettings,
}

impl fmt::Debug for LicenseRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LicenseRoute")
            .field("is_enterprise", &self.is_enterprise)
            .field("licensing", &self.licensing)
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

/// The route, answering from `route`.
pub fn router(route: LicenseRoute) -> Router {
    Router::new()
        .route(LICENSE_PATH, get(answer))
        .with_state(Arc::new(route))
}

/// An error answer, at its status, with its `Retry-After`.
fn wire(answer: WireErrorResponse) -> Response {
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let retry_after = answer.retry_after.as_deref().map(HeaderValue::from_str);
    let mut response = (status, Json(Value::Object(answer.body))).into_response();
    let headers = retry_after.into_iter().flatten();
    response
        .headers_mut()
        .extend(headers.map(|value| (axum::http::header::RETRY_AFTER, value)));
    response
}

async fn answer(
    State(route): State<Arc<LicenseRoute>>,
    headers: HeaderMap,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let request_id = headers
        .get(HEADER_REQUEST_ID)
        .and_then(|value| value.to_str().ok())
        .filter(|id| is_valid_request_id(id))
        .map(str::to_string);
    // `req.query["signedIn"] === "true"`: once, and exactly so.
    let signed_in = matches!(
        pairs
            .iter()
            .filter(|(name, _)| name == "signedIn")
            .map(|(_, value)| value.as_str())
            .collect::<Vec<_>>()
            .as_slice(),
        ["true"]
    );
    let input = AuthRequestInput {
        path_params: HashMap::new(),
        query_params: pairs.into_iter().collect(),
        headers,
        body: None,
    };
    let props = match resolve_user_middleware(route.resolver.as_ref(), &input).await {
        Ok(props) => props,
        Err(AuthRefusal { error, refused_by }) => {
            return wire(match refused_by {
                RefusedBy::Middleware => middleware_error_answer(&error, request_id.as_deref()),
                RefusedBy::ErrorHandler => route_error_answer(&error, request_id.as_deref()),
            })
        }
    };
    // `UserMiddleware.isAnonymousRequest`.
    if signed_in && props.user_type == UserType::Public {
        let error = DbError::NotAuthenticated(AUTHENTICATION_REQUIRED_MESSAGE.to_string());
        return wire(route_error_answer(&error, request_id.as_deref()));
    }
    // `getLicenseResponseAudience`: a master admin's session, or the master
    // API key, which acts as the master admin.
    let audience = if props.is_master_admin {
        LicenseResponseAudience::MasterAdmin
    } else {
        LicenseResponseAudience::Public
    };
    let licensing = route.licensing.as_ref().filter(|_| route.is_enterprise);
    let snapshot = license_snapshot(licensing).await;
    // Only a master admin's answer carries anything read from the row or
    // counted from the users, so nobody else costs a read.
    let master_admin = audience == LicenseResponseAudience::MasterAdmin;
    let config = if master_admin {
        match read_license_response_config(&route.service).await {
            Ok(config) => config,
            Err(error) => return wire(route_error_answer(&error, request_id.as_deref())),
        }
    } else {
        None
    };
    let seats = if master_admin {
        seat_usage(licensing).await
    } else {
        None
    };
    let body = build_license_response(&LicenseResponseData {
        audience,
        is_enterprise: route.is_enterprise,
        snapshot: snapshot.as_ref(),
        config: config.as_ref(),
        seat_usage: seats.as_ref(),
        settings: &route.settings,
    });
    Json(Value::Object(body)).into_response()
}
