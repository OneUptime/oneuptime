//! The routes a Custom Domains page calls that the three kinds of custom domain share word for
//! word (Node's `CustomDomainRoutes`): Check now (`check-dns`, and `verify-cname` for API
//! callers), Order SSL, Reissue SSL, the Status column's certificates, and whether this server
//! can serve a custom domain at all.
//!
//! Check now, Order SSL and Reissue SSL change a domain: they verify its record, order or
//! replace its certificate, and write down what came of it. So they take what editing the domain
//! takes, asked the way an update of it asks it ([`PgService::find_one_updatable_by_id`]): one of
//! the domain table's update permissions in the caller's project, no team block on them, and the
//! domain inside the caller's update scope. Whoever may only read it sees its status and the
//! record to add, and the sweeps verify it and order its certificate on their own.

use crate::custom_domain_certificates::domains::{
    table_name, CnameCheckOptions, DomainRow, UPLOADED_CERTIFICATE_MESSAGE,
};
use crate::custom_domain_certificates::on_demand::{self, OnDemandRefusal, ORDER_WAIT};
use crate::custom_domain_certificates::readiness::ServerReadiness;
use crate::custom_domain_certificates::CustomDomainServices;
use crate::custom_domains::{
    not_verified_cname_message, CustomDomainDnsCheckResult, CustomDomainVerificationResult,
    DnsRecordCheck,
};
use crate::files_settings::{CUSTOM_DOMAINS_NOT_ENABLED_MESSAGE, DOMAIN_NOT_CHANGEABLE_MESSAGE};
use crate::pg_store::STORE_UNAVAILABLE_MESSAGE;
use crate::shown_image_access::{enrich_props_for_project, extract_row_uuid};
use crate::state::{CoreDomainState, CustomDomainKind};
use crate::{assert_credentials_present, authenticate, parse_uuid, DomainError};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_schema_ir::PgTableDescriptor;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The most domains a page's certificates are read for (`LIMIT_MAX`).
const LIMIT_MAX: u32 = 10_000;

/// What a request says of who makes it.
struct Asked {
    headers: HeaderMap,
    query: HashMap<String, String>,
}

/// The routes, for each kind of custom domain.
pub(crate) fn routes() -> Router<Arc<CoreDomainState>> {
    let mut router = Router::new();
    for kind in [
        CustomDomainKind::StatusPage,
        CustomDomainKind::Dashboard,
        CustomDomainKind::Form,
    ] {
        router = router.merge(routes_of(kind));
    }
    router
}

fn routes_of(kind: CustomDomainKind) -> Router<Arc<CoreDomainState>> {
    type App = State<Arc<CoreDomainState>>;
    type Asks = Query<HashMap<String, String>>;
    let base = kind.crud_path();
    Router::new()
        .route(
            &format!("{base}/verify-cname/{{id}}"),
            get(
                move |State(state): App,
                      Path(id): Path<String>,
                      headers: HeaderMap,
                      Query(query): Asks| async move {
                    verify_cname(&state, kind, &id, Asked { headers, query }).await
                },
            ),
        )
        .route(
            &format!("{base}/check-dns/{{id}}"),
            get(
                move |State(state): App,
                      Path(id): Path<String>,
                      headers: HeaderMap,
                      Query(query): Asks| async move {
                    check_dns(&state, kind, &id, Asked { headers, query }).await
                },
            ),
        )
        .route(
            &format!("{base}/order-ssl/{{id}}"),
            get(
                move |State(state): App,
                      Path(id): Path<String>,
                      headers: HeaderMap,
                      Query(query): Asks| async move {
                    order_ssl(&state, kind, &id, Asked { headers, query }).await
                },
            ),
        )
        .route(
            &format!("{base}/reissue-ssl/{{id}}"),
            get(
                move |State(state): App,
                      Path(id): Path<String>,
                      headers: HeaderMap,
                      Query(query): Asks| async move {
                    reissue_ssl(&state, kind, &id, Asked { headers, query }).await
                },
            ),
        )
        .route(
            &format!("{base}/server-readiness"),
            get(
                move |State(state): App, headers: HeaderMap, Query(query): Asks| async move {
                    server_readiness(&state, kind, Asked { headers, query }).await
                },
            ),
        )
        .route(
            &format!("{base}/certificates/{{parentId}}"),
            get(
                move |State(state): App,
                      Path(parent_id): Path<String>,
                      headers: HeaderMap,
                      Query(query): Asks| async move {
                    certificates(&state, kind, &parent_id, Asked { headers, query }).await
                },
            ),
        )
}

fn services(state: &CoreDomainState) -> Result<&CustomDomainServices, DomainError> {
    state.custom_domains.as_ref().ok_or_else(|| {
        DomainError::Internal(
            "This server was started without what custom domains need: its database.".to_string(),
        )
    })
}

fn table_of(kind: CustomDomainKind) -> Result<&'static PgTableDescriptor, DomainError> {
    find_table(table_name(kind)).ok_or_else(|| {
        DomainError::Internal(format!("The table {} is not known.", table_name(kind)))
    })
}

/// The database did not answer: logged, and said in the store's words.
fn unavailable(err: String) -> DomainError {
    tracing::error!("Could not read the custom domains: {err}");
    DomainError::ServiceUnavailable(STORE_UNAVAILABLE_MESSAGE.to_string())
}

fn id_only() -> Map<String, Value> {
    Map::from_iter([("_id".to_string(), Value::Bool(true))])
}

fn body<T: Serialize>(answer: &T) -> Result<Json<Value>, DomainError> {
    serde_json::to_value(answer)
        .map(Json)
        .map_err(|err| DomainError::Internal(format!("writing the answer: {err}")))
}

/// Who asks, with the teams they are on: an update scoped to what a team owns reads them.
async fn caller(
    state: &CoreDomainState,
    services: &CustomDomainServices,
    asked: Asked,
) -> Result<InteractionProps, DomainError> {
    let props = authenticate(state, &asked.headers, HashMap::new(), asked.query, None).await?;
    assert_credentials_present(&props)?;
    match props.tenant_id.clone() {
        Some(project) => {
            enrich_props_for_project(services.certificates.orders().pool(), &props, &project).await
        }
        None => Ok(props),
    }
}

/// What every route that changes a domain asks first, in this order: custom domains of the kind
/// are on, the id is one, and the caller may change the domain. A domain the caller may not
/// change (one that does not exist, one in another project, one outside their update scope)
/// gets one answer, so the routes never say which of those it is.
async fn find_domain_caller_may_change(
    state: &CoreDomainState,
    kind: CustomDomainKind,
    id: &str,
    asked: Asked,
) -> Result<(CustomDomainServices, DomainRow), DomainError> {
    let services = services(state)?;
    let domains = services.certificates.of(kind);
    if domains.expected_target().trim().is_empty() {
        return Err(DomainError::BadData(
            CUSTOM_DOMAINS_NOT_ENABLED_MESSAGE.to_string(),
        ));
    }
    let id = parse_uuid(id, "The domain ID is not valid.")?;
    let not_changeable = || DomainError::BadData(DOMAIN_NOT_CHANGEABLE_MESSAGE.to_string());
    let id = Uuid::parse_str(&id).map_err(|_| not_changeable())?;
    crate::assert_safe_cookie_get_mutation(&asked.headers, &asked.query)?;
    let props = caller(state, services, asked).await?;
    let service: &PgService = services.certificates.service();
    service
        .find_one_updatable_by_id(table_of(kind)?, id, &id_only(), &props)
        .await?
        .ok_or_else(not_changeable)?;
    let domain = domains
        .find(id)
        .await
        .map_err(unavailable)?
        .ok_or_else(not_changeable)?;
    if domain.full_domain.is_empty() {
        return Err(DomainError::BadData("Invalid domain.".to_string()));
    }
    Ok((services.clone(), domain))
}

/// Looks the domain's record up, writes down whether it is found, and once it is, orders the
/// domain's free certificate straight away.
async fn check_now(
    services: &CustomDomainServices,
    kind: CustomDomainKind,
    domain: &DomainRow,
) -> (DnsRecordCheck, Option<CustomDomainVerificationResult>) {
    let check = services
        .certificates
        .of(kind)
        .check_cname(
            &domain.full_domain,
            CnameCheckOptions {
                record_result: true,
                // Looked up even when the domain answers, so the person sees what the record is.
                look_up_dns_even_when_reached: true,
                cname_verification_token: Some(&domain.cname_verification_token),
            },
        )
        .await;
    if !check.is_found() {
        return (check, None);
    }
    let certificate =
        on_demand::order_once_cname_is_verified(&services.certificates, kind, domain, ORDER_WAIT)
            .await;
    (check, Some(certificate))
}

/// `verify-cname`: the check API callers rely on, which refuses a record that is not found, with
/// what was looked up and what came back.
async fn verify_cname(
    state: &CoreDomainState,
    kind: CustomDomainKind,
    id: &str,
    asked: Asked,
) -> Result<Json<Value>, DomainError> {
    let (services, domain) = find_domain_caller_may_change(state, kind, id, asked).await?;
    let (check, certificate) = check_now(&services, kind, &domain).await;
    match certificate {
        Some(certificate) => body(&certificate),
        None => Err(DomainError::BadData(not_verified_cname_message(&check))),
    }
}

/// `check-dns`: DNS Setup's Check now, the same check and the same order answered either way,
/// with every record it looked up.
async fn check_dns(
    state: &CoreDomainState,
    kind: CustomDomainKind,
    id: &str,
    asked: Asked,
) -> Result<Json<Value>, DomainError> {
    let (services, domain) = find_domain_caller_may_change(state, kind, id, asked).await?;
    let (check, certificate) = check_now(&services, kind, &domain).await;
    body(&CustomDomainDnsCheckResult {
        is_verified: certificate.is_some(),
        records: vec![check],
        certificate,
    })
}

fn refusal(refusal: OnDemandRefusal) -> DomainError {
    match refusal {
        OnDemandRefusal::TooManyRequests(message) => DomainError::TooManyRequests(message),
        OnDemandRefusal::BadData(message) => DomainError::BadData(message),
        OnDemandRefusal::Failed(message) => DomainError::Failed(message),
    }
}

/// `order-ssl`, for API callers: a domain's certificate is ordered as soon as its CNAME is
/// verified, by Check now or by the sweeps.
async fn order_ssl(
    state: &CoreDomainState,
    kind: CustomDomainKind,
    id: &str,
    asked: Asked,
) -> Result<Json<Value>, DomainError> {
    let (services, domain) = find_domain_caller_may_change(state, kind, id, asked).await?;
    let refuse = |why: &str| Err(DomainError::BadData(why.to_string()));
    if domain.cname_verification_token.is_empty() {
        return refuse("Invalid token.");
    }
    if !domain.is_cname_verified {
        return refuse(
            "CNAME is not verified. Please verify CNAME first before you provision SSL.",
        );
    }
    if domain.is_ssl_provisioned {
        return refuse("SSL is already provisioned.");
    }
    // A domain on an uploaded certificate is refused before its window is claimed.
    if domain.is_custom_certificate {
        return refuse(UPLOADED_CERTIFICATE_MESSAGE);
    }
    on_demand::order_on_demand(&services.certificates, kind, &domain)
        .await
        .map_err(refusal)?;
    Ok(Json(json!({})))
}

/// `reissue-ssl`: the Reissue SSL Certificate button, for a customer who wants a fresh
/// certificate now rather than whenever the renewal run next gets to this domain.
async fn reissue_ssl(
    state: &CoreDomainState,
    kind: CustomDomainKind,
    id: &str,
    asked: Asked,
) -> Result<Json<Value>, DomainError> {
    let (services, domain) = find_domain_caller_may_change(state, kind, id, asked).await?;
    on_demand::reissue(&services.certificates, kind, domain.id)
        .await
        .map_err(refusal)?;
    Ok(Json(json!({})))
}

/// `server-readiness`: what this self-hosted server still needs before any custom domain of the
/// kind can work. For whoever may read this kind's domains: it reads nothing of theirs.
async fn server_readiness(
    state: &CoreDomainState,
    kind: CustomDomainKind,
    asked: Asked,
) -> Result<Json<Value>, DomainError> {
    let services = services(state)?;
    let props = caller(state, services, asked).await?;
    // Refuses a caller who may not read this kind's domains.
    services
        .certificates
        .service()
        .find_by(
            table_of(kind)?,
            Map::new(),
            Some(&id_only()),
            None,
            0,
            1,
            &props,
            false,
        )
        .await?;
    let target = services.certificates.of(kind).expected_target();
    // On OneUptime Cloud there is nothing for a customer to set.
    let readiness = if state.config.billing_enabled {
        ServerReadiness::unchecked(target)
    } else {
        services.readiness.check(kind, target).await
    };
    body(&readiness)
}

/// `certificates/{parentId}`: where the certificates of a page's domains stand, for the Status
/// column: each one's expiry, and why its last order failed while no order since has succeeded.
/// The domains are looked up as the caller, so nobody sees one they may not read.
async fn certificates(
    state: &CoreDomainState,
    kind: CustomDomainKind,
    parent_id: &str,
    asked: Asked,
) -> Result<Json<Value>, DomainError> {
    let parent = parse_uuid(parent_id, "The ID is not valid.")?;
    let services = services(state)?;
    let props = caller(state, services, asked).await?;
    let found = services
        .certificates
        .service()
        .find_by(
            table_of(kind)?,
            Map::from_iter([(kind.parent_column().to_string(), Value::String(parent))]),
            Some(&id_only()),
            None,
            0,
            LIMIT_MAX,
            &props,
            false,
        )
        .await?;
    let ids: Vec<Uuid> = found
        .rows
        .iter()
        .filter_map(|row| extract_row_uuid(row.get("_id")))
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect();
    let domains = services.certificates.of(kind);
    let rows = domains.find_all(&ids).await.map_err(unavailable)?;
    let states = domains
        .certificate_states(&rows)
        .await
        .map_err(unavailable)?;
    Ok(Json(json!({ "domains": states })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_maps_store_error_to_service_unavailable() {
        let err = unavailable("database unreachable".to_string());
        assert!(matches!(
            err,
            DomainError::ServiceUnavailable(ref msg) if msg == STORE_UNAVAILABLE_MESSAGE
        ));
    }
}
