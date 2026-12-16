//! `POST /api/status-page/test-email-report` (Node's `StatusPageAPI` route): a status page's
//! report, sent now to one address as a test - the Dashboard's "Send Test Report" on a page's
//! Reports tab. It goes to that address only, never to the page's subscribers, and only for
//! someone who could switch the page's reports on themselves
//! (`TestSendAccess.assertMaySendTestOfSetting`), in Node's order:
//!
//! - signed in, while Status Pages is on;
//! - naming a page and an address;
//! - a person of the project named (not one of its API keys), on a credential that may make
//!   changes, on the plan reports are sold on (`StatusPage.isReportEnabled`'s, Growth), who may
//!   edit status pages;
//! - and who may switch this page's reports on: a page of another project and one that is not
//!   there are answered alike, and team blocks, labels and owned scope count as they count for
//!   an update of the page.
//!
//! The report is the one the page's subscribers get next (`StatusPageService.sendEmailReport`),
//! in the page's default language, with no unsubscribe link, whether or not the page sends its
//! subscribers anything. A page that sends nothing at all - archived, or of a blocked project -
//! is refused, saying why. As in Node, the email is sent after the answer: a refusal by the mail
//! server is in the server's log and the project's email log, not in the answer.

use crate::data_observability::js::{is_falsy, js_string};
use crate::state::PlatformDomainState;
use crate::unserved::{
    Check, Model, Permissions, Unserved, NOT_AUTHORIZED_FOR_PROJECT, PROJECT_ID_REQUIRED,
};
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_base_api::router::route_error_answer;
use ou_base_api::session_token::{is_uuid_text, is_valid_email};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, InteractionProps, PgService, PlanType, UpdateBy,
};
use ou_wire::{build_error_response, ErrorField, ExceptionCode, WireErrorResponse};
use ou_workers::executors::status_page_subscribers::build_test_status_page_report;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// What a caller who may not switch the page's reports on is told, whichever check refused
/// them.
pub const NOT_PERMITTED_MESSAGE: &str =
    "You do not have permission to send this status page's report.";

/// What a request that names no status page is told.
pub const STATUS_PAGE_ID_MESSAGE: &str = "A valid statusPageId is required.";

/// As much of a refused value as a refusal repeats (`MAX_REFUSED_VALUE_LENGTH`).
const MAX_REFUSED_VALUE_LENGTH: usize = 80;

/// What a server without its PostgreSQL database answers.
const NO_POSTGRES: &str =
    "This server is not connected to a PostgreSQL database, so it cannot send a status page's report.";

/// What a server that cannot send email answers.
const NO_MAIL_SERVICE: &str =
    "This server has no mail service, so it cannot send a status page's report.";

/// Node's middlewares, ahead of the handler: someone signed in
/// (`requireUserAuthentication`), while Status Pages is on
/// (`ServerProductRoutes.refuseWhileOff`).
static ROUTE: Unserved = Unserved::thrown(
    &[Check::SignedIn, Check::ProductOn(ProductKey::StatusPages)],
    "",
);

/// `TestSendAccess.assertMaySendTestOfSetting` before it reads the page: a person of the project
/// on a credential that may make changes (`getCaller`), on the plan of the column the test is of
/// (`assertSwitchOnIsOnPlan`), who may edit status pages (`assertPermittedInProject`).
static CALLER: Unserved = Unserved::thrown(
    &[
        Check::Member,
        Check::CanWrite,
        Check::OnPlan(PlanType::Growth),
        Check::Permitted(
            Permissions::Of(Model::Table("StatusPage"), DatabaseRequestType::Update),
            NOT_PERMITTED_MESSAGE,
        ),
    ],
    "",
);

/// The page a request names (`!body.statusPageId ||
/// !ObjectID.isValidUUID(body.statusPageId.toString())`): none for a value JavaScript takes as
/// false, or one that does not write a UUID.
pub fn read_status_page_id(body: &Value) -> Option<Uuid> {
    let value = body.get("statusPageId")?;
    if is_falsy(value) {
        return None;
    }
    let text = js_string(value);
    if !is_uuid_text(&text) {
        return None;
    }
    Uuid::try_parse(&text).ok()
}

/// The address a request names (`new Email(body.email)`), trimmed and lower-cased; or what Node
/// refuses it with, repeating what was sent.
pub fn read_email(body: &Value) -> Result<String, String> {
    let address = match body.get("email") {
        // `String(undefined)`.
        None => return Err(email_refusal("undefined")),
        // The address's setter trims and lower-cases text that is not empty.
        Some(Value::String(text)) if text.is_empty() => String::new(),
        Some(Value::String(text)) => ou_config::js::trim(text).to_lowercase(),
        // Only text is an address.
        Some(other) => return Err(email_refusal(&js_string(other))),
    };
    if is_valid_email(&address) {
        Ok(address)
    } else {
        Err(email_refusal(&address))
    }
}

/// `Email ${refusedValue(value)} is not in valid format.`
fn email_refusal(value: &str) -> String {
    format!("Email {} is not in valid format.", refused_value(value))
}

/// As much of a refused value as a refusal repeats (`refusedValue`): its first 80 UTF-16 units,
/// never half of a character, then "…".
fn refused_value(text: &str) -> String {
    if text.encode_utf16().count() <= MAX_REFUSED_VALUE_LENGTH {
        return text.to_string();
    }
    let mut units = 0;
    let mut cut: String = text
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= MAX_REFUSED_VALUE_LENGTH
        })
        .collect();
    cut.push('\u{2026}');
    cut
}

/// Whether `props`, in `project_id`, may switch the reports of `page_id` on: the rest of
/// `TestSendAccess.assertMaySendTestOfSetting`. The page is read as OneUptime first, and one that
/// is not the project's - or not there - is refused as not the caller's
/// (`CommonAPI.assertResourceBelongsToProject`). Then the update that switches its reports on is
/// checked as the update itself is (`checkUpdatePermissionByModel`,
/// `checkUpdateQueryPermissions`): the column's own permission, and the page among the rows the
/// caller may write it to, its labels' team blocks and grants and its owners counted. Whichever
/// of these refuses is answered in the route's one sentence.
async fn may_switch_reports_on(
    service: &PgService,
    pool: &PgPool,
    props: &InteractionProps,
    project_id: &str,
    page_id: Uuid,
) -> Result<Result<(), Response>, DbError> {
    let page_project: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "projectId" FROM "StatusPage" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(page_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?
    .flatten();
    let is_the_projects = page_project
        .is_some_and(|page_project| page_project.to_string().eq_ignore_ascii_case(project_id));
    if !is_the_projects {
        return Ok(Err(thrown(
            ExceptionCode::NotAuthorizedException,
            NOT_AUTHORIZED_FOR_PROJECT,
        )));
    }

    let table = find_table("StatusPage")
        .ok_or_else(|| DbError::Database("Unknown table: StatusPage".to_string()))?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(page_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id));
    let mut switch_on = Map::new();
    switch_on.insert("isReportEnabled".to_string(), json!(true));
    let refused = || {
        Ok(Err(thrown(
            ExceptionCode::NotAuthorizedException,
            NOT_PERMITTED_MESSAGE,
        )))
    };
    match service
        .rbac()
        .check_update_permission(table, &query, &switch_on, props)
    {
        Ok(_) => {}
        Err(DbError::NotAuthorized(_) | DbError::BadData(_) | DbError::NotFound(_)) => {
            return refused();
        }
        Err(other) => return Err(other),
    }
    let mut update_by = UpdateBy::new(query, switch_on, props.clone());
    update_by.limit = 1;
    match service
        .find_rows_and_hold_update_to_them(table, &mut update_by, &Map::new())
        .await
    {
        Ok(rows) if !rows.is_empty() => Ok(Ok(())),
        Ok(_) | Err(DbError::NotAuthorized(_) | DbError::BadData(_) | DbError::NotFound(_)) => {
            refused()
        }
        Err(other) => Err(other),
    }
}

/// This server's address, as the subscriber jobs write it (`HTTP_PROTOCOL`, `HOST`).
fn base_url(state: &PlatformDomainState) -> String {
    let scheme = state.config.http_protocol.trim().trim_end_matches("://");
    let scheme = if scheme.is_empty() { "http" } else { scheme };
    let host = state.config.host.trim().trim_end_matches('/');
    let host = if host.is_empty() { "localhost" } else { host };
    format!("{scheme}://{host}")
}

fn failed(err: sqlx::Error) -> DbError {
    DbError::Database(err.to_string())
}

fn thrown(code: ExceptionCode, message: &str) -> Response {
    PlatformError::Thrown {
        code,
        message: message.to_string(),
    }
    .into_response()
}

fn request_id_of(headers: &RequestHeaders) -> Option<&str> {
    headers
        .get(ou_wire::HEADER_REQUEST_ID)
        .and_then(|value| value.to_str().ok())
}

fn wire_answer(wire: WireErrorResponse) -> Response {
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(Value::Object(wire.body))).into_response()
}

fn server_error(headers: &RequestHeaders, message: &str) -> Response {
    wire_answer(build_error_response(
        ExceptionCode::ServerException,
        message,
        ErrorField::Error,
        None,
        request_id_of(headers),
        None,
    ))
}

/// `POST /status-page/test-email-report`: the page's report to the address named, `{}` once it
/// is on its way.
pub async fn post_status_page_test_email_report(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    // Express's JSON parser hands an empty body on as `{}`.
    let body: Value = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&body) {
            Ok(body) => body,
            Err(_) => return thrown(ExceptionCode::BadDataException, "Invalid JSON body."),
        }
    };
    let no_params = HashMap::new();
    if let Some(refused) = ROUTE
        .refuse_caller_with_state(&state, &headers, &no_params, &body)
        .await
    {
        return refused;
    }
    let Some(page_id) = read_status_page_id(&body) else {
        return thrown(ExceptionCode::BadDataException, STATUS_PAGE_ID_MESSAGE);
    };
    let email = match read_email(&body) {
        Ok(email) => email,
        Err(refusal) => return thrown(ExceptionCode::BadDataException, &refusal),
    };
    if let Some(refused) = CALLER
        .refuse_caller_with_state(&state, &headers, &no_params, &body)
        .await
    {
        return refused;
    }
    let mut props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    // A test is of one project's page, whatever the request asked.
    props.is_multi_tenant_request = false;
    let Some(project_id) = props.normalized_tenant_id() else {
        return thrown(ExceptionCode::BadDataException, PROJECT_ID_REQUIRED);
    };
    let Ok(project_uuid) = Uuid::try_parse(&project_id) else {
        return thrown(ExceptionCode::BadDataException, PROJECT_ID_REQUIRED);
    };
    let Some(pool) = state.store.pg_pool() else {
        return server_error(&headers, NO_POSTGRES);
    };
    let Some(mail) = state.mail_service.clone() else {
        return server_error(&headers, NO_MAIL_SERVICE);
    };
    let service = crate::dashboards_integrations::dashboard_pg_service(pool, &state);
    match may_switch_reports_on(&service, pool, &props, &project_id, page_id).await {
        Ok(Ok(())) => {}
        Ok(Err(refused)) => return refused,
        Err(err) => return wire_answer(route_error_answer(&err, request_id_of(&headers))),
    }
    let report = match build_test_status_page_report(
        pool,
        &mail,
        &base_url(&state),
        project_uuid,
        page_id,
        &email,
        Utc::now(),
    )
    .await
    {
        Ok(Ok(report)) => report,
        Ok(Err(refusal)) => return thrown(ExceptionCode::BadDataException, refusal.message()),
        Err(err) => {
            return wire_answer(route_error_answer(&failed(err), request_id_of(&headers)));
        }
    };
    // Node sends the report without waiting for the mail server, as each subscriber's.
    tokio::spawn(async move {
        if let Err(err) = mail.send(&report.email, &report.options).await {
            tracing::error!(
                error = %err,
                status_page_id = %page_id,
                "A status page's test report could not be sent"
            );
        }
    });
    (StatusCode::OK, Json(json!({}))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "c0000000-0000-4000-8000-000000000001";

    #[test]
    fn a_page_is_named_as_javascript_writes_its_id() {
        let named = |body: Value| read_status_page_id(&body).map(|id| id.to_string());
        assert_eq!(
            named(json!({ "statusPageId": PAGE })),
            Some(PAGE.to_string())
        );
        assert_eq!(
            named(json!({ "statusPageId": PAGE.to_uppercase() })),
            Some(PAGE.to_string())
        );
        // A list writes its one item.
        assert_eq!(
            named(json!({ "statusPageId": [PAGE] })),
            Some(PAGE.to_string())
        );
        for refused in [
            json!({}),
            json!({ "statusPageId": null }),
            json!({ "statusPageId": "" }),
            json!({ "statusPageId": 0 }),
            json!({ "statusPageId": false }),
            json!({ "statusPageId": format!(" {PAGE}") }),
            json!({ "statusPageId": [PAGE, PAGE] }),
            json!({ "statusPageId": { "_type": "ObjectID", "value": PAGE } }),
            json!({ "statusPageId": "not-a-uuid" }),
            json!([PAGE]),
        ] {
            assert_eq!(named(refused.clone()), None, "{refused}");
        }
    }

    #[test]
    fn an_address_is_trimmed_and_lower_cased_or_refused_as_node_repeats_it() {
        assert_eq!(
            read_email(&json!({ "email": "  Someone@Example.COM " })),
            Ok("someone@example.com".to_string())
        );
        let refused = |body: Value| read_email(&body).err();
        assert_eq!(
            refused(json!({})),
            Some("Email undefined is not in valid format.".to_string())
        );
        assert_eq!(
            refused(json!({ "email": null })),
            Some("Email null is not in valid format.".to_string())
        );
        assert_eq!(
            refused(json!({ "email": "" })),
            Some("Email  is not in valid format.".to_string())
        );
        assert_eq!(
            refused(json!({ "email": "   " })),
            Some("Email  is not in valid format.".to_string())
        );
        assert_eq!(
            refused(json!({ "email": " Not An Address " })),
            Some("Email not an address is not in valid format.".to_string())
        );
        assert_eq!(
            refused(json!({ "email": 5 })),
            Some("Email 5 is not in valid format.".to_string())
        );
        assert_eq!(
            refused(json!({ "email": ["a@example.com"] })),
            Some("Email a@example.com is not in valid format.".to_string())
        );
        assert_eq!(
            refused(json!({ "email": { "email": "a@example.com" } })),
            Some("Email [object Object] is not in valid format.".to_string())
        );
        let long = "x".repeat(100);
        assert_eq!(
            refused(json!({ "email": long })),
            Some(format!(
                "Email {}\u{2026} is not in valid format.",
                "x".repeat(80)
            ))
        );
    }
}
