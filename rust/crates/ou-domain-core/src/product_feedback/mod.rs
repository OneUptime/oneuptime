//! Asking people, over HTTP (Node's `ProductFeedbackAPI` and
//! `ProductFeedbackService`, issue #6832): how a person tells OneUptime "this
//! was hard", and the master admins' Feedback page in the Admin Dashboard.
//! The rules are in [`rules`]; Give feedback's email in [`give_feedback`].
//!
//! A bare router, as the welcome checklist's is: `ProductFeedback` has no
//! CRUD API, and everything here reads and writes as the server itself, so
//! the checks here are the whole gate.
//!
//! For a signed-in person (no session is a 401, so an expired one refreshes
//! and sends again; an API key is no person and is refused):
//!
//! - `GET  /api/product-feedback/settings`: whether this server asks,
//!   whether it asks me, and where Give feedback goes;
//! - `POST /api/product-feedback/ask` `{ question }`: may I ask this now?
//!   `{ ask, reason }`. A yes is written down as asked. The project in
//!   `tenantid`, when the person is its member, is checked for an open
//!   incident or alert;
//! - `POST /api/product-feedback`: an answer, `{ kind, topic, score,
//!   isPositive, details, page, version }` - only these are read;
//!   `{ answerId }`. Give feedback is also emailed to the team that reads it,
//!   after the answer, with who sent it and the project in `tenantid` when
//!   they are its member; the answer says `{ isEmailed, copyTo }`;
//! - `POST /api/product-feedback/details` `{ answerId, details }`: the words
//!   written after a one-click answer; `{ added }`.
//!
//! The two that keep an answer refuse while a master admin has switched
//! feedback off for the server, and take at most
//! [`rate_limit::PRODUCT_FEEDBACK_ANSWERS_PER_HOUR`] answers an hour from one
//! person.
//!
//! For master admins only (Admin Dashboard > Feedback):
//!
//! - `GET    /api/product-feedback/admin/summary`: the last 90 days by
//!   question, the docs pages, and Ask AI's thumbs;
//! - `GET    /api/product-feedback/admin/list?kind=&skip=&limit=&topic=&withDetails=&needsAttention=&search=`:
//!   the answers, newest first;
//! - `DELETE /api/product-feedback/admin/answer/:answerId`: one answer, for
//!   good, at once (#7366); `{ deleted }`.
//!
//! An answer is kept a year ([`rules::PRODUCT_FEEDBACK_RETENTION_IN_DAYS`]),
//! then the workers' daily hard-delete job deletes it.

pub mod ask_ai;
pub mod give_feedback;
pub mod rate_limit;
pub mod rules;
pub mod store;

use crate::state::CoreDomainState;
use crate::{assert_authenticated_user_as, assert_master_admin, authenticate, DomainError};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use give_feedback::{
    delivery_address, Delivery, GiveFeedbackDestination, GiveFeedbackLimits, HelpChoice, Person,
    ServerFeedbackSettings, GIVE_FEEDBACK_NOT_TAKEN_MESSAGE,
};
use ou_base_api::session_token::is_uuid_text;
use ou_config::js;
use ou_db_pg::InteractionProps;
use ou_notifications::email_address::to_mailbox_address;
use ou_notifications::email_service::EmailSendOptions;
use rate_limit::RateLimit;
use rules::{
    read_feedback_question_key, read_product_feedback_submission, to_feedback_details,
    FeedbackQuestionDecision, GiveFeedbackCategory, ProductFeedbackKind, ProductFeedbackSubmission,
    PRODUCT_FEEDBACK_LIST_MAX_PAGE_SIZE, PRODUCT_FEEDBACK_LIST_PAGE_SIZE,
};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use store::ListFilters;
use uuid::Uuid;

/// What an answer is refused with while a master admin has switched feedback
/// off for the server (`PRODUCT_FEEDBACK_OFF_MESSAGE`).
pub const PRODUCT_FEEDBACK_OFF_MESSAGE: &str = "Feedback is turned off on this server. Ask your server's admin to turn it on in the Admin Dashboard, under Feedback.";

/// What a person past the hour's answers is told
/// (`PRODUCT_FEEDBACK_TOO_MANY_MESSAGE`).
pub const PRODUCT_FEEDBACK_TOO_MANY_MESSAGE: &str = "You have sent a lot of feedback in the last hour. Thank you - please wait a while, then send it again.";

/// What a delete of an answer that is not there is told
/// (`PRODUCT_FEEDBACK_ANSWER_NOT_FOUND_MESSAGE`).
pub const PRODUCT_FEEDBACK_ANSWER_NOT_FOUND_MESSAGE: &str = "This answer is not on this server any more: it was deleted already, or it was kept longer than answers are. Load the list again.";

/// What a caller that is not a person is told.
pub const SIGN_IN_AS_YOURSELF_MESSAGE: &str =
    "Sign in to OneUptime as yourself to give feedback: an API key cannot.";

/// What the routes count in this process: each person's answers an hour, and
/// how much Give feedback is emailed.
#[derive(Debug, Default)]
pub struct ProductFeedbackLimits {
    /// The answers one person gives (`ProductFeedbackRateLimit`).
    pub answers: RateLimit,
    /// The Give feedback emailed, per person and per server.
    pub emails: GiveFeedbackLimits,
}

/// The product feedback routes, mounted under `/api`.
pub fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        .route("/product-feedback", post(post_answer))
        .route("/product-feedback/settings", get(get_settings))
        .route("/product-feedback/ask", post(post_ask))
        .route("/product-feedback/details", post(post_details))
        .route("/product-feedback/admin/summary", get(get_admin_summary))
        .route("/product-feedback/admin/list", get(get_admin_list))
        .route(
            "/product-feedback/admin/answer/{answer_id}",
            delete(delete_admin_answer),
        )
}

/// The request's body as the routes read it (`readBody`): an object, or `{}`
/// for anything else. A body that is no JSON is refused, as Express's JSON
/// parser refuses it.
fn read_body(body: &Bytes) -> Result<Map<String, Value>, DomainError> {
    if body.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(object)) => Ok(object),
        Ok(Value::Array(_)) => Ok(Map::new()),
        _ => Err(DomainError::BadData(
            "Invalid JSON request body.".to_string(),
        )),
    }
}

/// The signed-in person asking (`readUserId`), and who they are to the server.
async fn read_user(
    state: &CoreDomainState,
    headers: &HeaderMap,
    query: HashMap<String, String>,
    body: Option<Map<String, Value>>,
) -> Result<(Uuid, InteractionProps), DomainError> {
    let props = authenticate(state, headers, HashMap::new(), query, body).await?;
    let user_id = assert_authenticated_user_as(&props, SIGN_IN_AS_YOURSELF_MESSAGE)?;
    let user_id = Uuid::parse_str(user_id.trim())
        .map_err(|_| DomainError::NotAuthorized(SIGN_IN_AS_YOURSELF_MESSAGE.to_string()))?;
    Ok((user_id, props))
}

/// The project in `tenantid` when the person is its member
/// (`readMemberProjectId`): its incidents and alerts are checked before a
/// question is asked, and Give feedback names it. Anything else is no project.
fn member_project_id(props: &InteractionProps) -> Option<Uuid> {
    let project_id = props.normalized_tenant_id()?;
    props.tenant_access(&project_id)?;
    Uuid::parse_str(&project_id).ok()
}

/// An answer is kept only while the server asks, and not too many from one
/// person (`assertMayAnswer`).
fn assert_may_answer(
    state: &CoreDomainState,
    server: &ServerFeedbackSettings,
    user_id: Uuid,
) -> Result<(), DomainError> {
    if !server.is_on {
        return Err(DomainError::NotAuthorized(
            PRODUCT_FEEDBACK_OFF_MESSAGE.to_string(),
        ));
    }
    if !state
        .product_feedback_limits
        .answers
        .take(&user_id.to_string(), state.now_ms())
    {
        return Err(DomainError::BadData(
            PRODUCT_FEEDBACK_TOO_MANY_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Whether Give feedback may be posted here (`isGiveFeedbackTaken`): offered,
/// and not sent to a page of the server's own, which Help opens instead.
fn is_give_feedback_taken(server: &ServerFeedbackSettings) -> bool {
    server.is_on
        && give_feedback::is_offered(&server.give_feedback, server.can_send_email)
        && server.give_feedback.choice != HelpChoice::Link
}

async fn get_settings(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (user_id, _) = read_user(&state, &headers, query, None).await?;
    let server = store::server_feedback_settings(&state).await?;
    let person = store::person(&state, user_id).await?;
    let goes_to = give_feedback::destination(
        state.config.billing_enabled,
        server.admin_notification_email.as_deref(),
        &server.give_feedback,
    );
    let is_asking_me =
        server.is_on && !person.is_some_and(|person| person.disable_feedback_questions);
    let mut settings = Map::new();
    settings.insert("isOn".into(), Value::Bool(server.is_on));
    settings.insert("isAskingMe".into(), Value::Bool(is_asking_me));
    settings.insert(
        "giveFeedbackGoesTo".into(),
        Value::String(goes_to.as_str().to_string()),
    );
    // Whether Give feedback is offered, and the address it goes to or the
    // page it opens where a master admin chose one (#10865).
    settings.insert(
        "isGiveFeedbackOffered".into(),
        Value::Bool(
            server.is_on && give_feedback::is_offered(&server.give_feedback, server.can_send_email),
        ),
    );
    let chosen = server
        .give_feedback
        .value
        .clone()
        .filter(|value| !value.is_empty());
    match (goes_to, chosen) {
        (GiveFeedbackDestination::SupportTeamByEmail, Some(address)) => {
            settings.insert("giveFeedbackTo".into(), Value::String(address));
        }
        (GiveFeedbackDestination::SupportPage, Some(page)) => {
            settings.insert("giveFeedbackUrl".into(), Value::String(page));
        }
        _ => {}
    }
    Ok(Json(Value::Object(settings)))
}

async fn post_ask(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let body = read_body(&body)?;
    let (user_id, props) = read_user(&state, &headers, query, Some(body.clone())).await?;
    let Some(key) = read_feedback_question_key(body.get("question")) else {
        return Err(DomainError::BadData(
            "Name the question as setup_flow:<setup> or check_in:<project>, then ask again."
                .to_string(),
        ));
    };
    let server = store::server_feedback_settings(&state).await?;
    let decision = store::ask(
        &state,
        user_id,
        member_project_id(&props),
        &key,
        server.is_on,
    )
    .await?;
    Ok(Json(json!({
        "ask": decision == FeedbackQuestionDecision::Ask,
        "reason": decision.as_str(),
    })))
}

async fn post_answer(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let body = read_body(&body)?;
    let (user_id, props) = read_user(&state, &headers, query, Some(body.clone())).await?;
    let submission = read_product_feedback_submission(&body).map_err(DomainError::BadData)?;
    let server = store::server_feedback_settings(&state).await?;
    assert_may_answer(&state, &server, user_id)?;
    // Give feedback where the server does not take it here - hidden, sent to
    // a page of the server's own, or to an address it cannot email - is
    // refused, never kept and called sent (#10865).
    if submission.kind == ProductFeedbackKind::General && !is_give_feedback_taken(&server) {
        return Err(DomainError::BadData(
            GIVE_FEEDBACK_NOT_TAKEN_MESSAGE.to_string(),
        ));
    }
    let answer_id = store::submit(&state, &submission).await?;
    if submission.kind != ProductFeedbackKind::General {
        return Ok(Json(json!({ "answerId": answer_id.to_string() })));
    }
    // Give feedback is a message, emailed to the team that reads it once it
    // is kept (#8893). What will be sent is decided first, so the dialog says
    // only what is true; it is sent after the answer, so a slow or failing
    // mail server never fails or slows giving feedback.
    let delivery = prepare(
        &state,
        &server,
        user_id,
        member_project_id(&props),
        &submission,
    )
    .await;
    let answer = json!({
        "answerId": answer_id.to_string(),
        "isEmailed": delivery.is_some(),
        "copyTo": delivery.as_ref().and_then(Delivery::copy_to),
    });
    if let Some(delivery) = delivery {
        ou_runtime::requests::spawn(send(Arc::clone(&state), delivery));
    }
    Ok(Json(answer))
}

/// What will be emailed for this Give feedback, or none when nothing is
/// (`GiveFeedbackEmail.prepare`): where the server emails it, while the person
/// and the server are under their hourly counts. Reads the person; never fails.
async fn prepare(
    state: &CoreDomainState,
    server: &ServerFeedbackSettings,
    user_id: Uuid,
    project_id: Option<Uuid>,
    submission: &ProductFeedbackSubmission,
) -> Option<Delivery> {
    let details = submission.details.clone()?;
    let (goes_to, to) = delivery_address(server, state.config.billing_enabled);
    if !goes_to.is_emailed() {
        return None;
    }
    let to = to?;
    if state.mail.is_none() {
        tracing::warn!(
            "Give feedback was kept but not emailed: this server sends no mail from its routes."
        );
        return None;
    }
    let person = match store::person(state, user_id).await {
        Ok(person) => person?,
        Err(error) => {
            tracing::error!("Give feedback was kept, but could not be emailed: {error}");
            return None;
        }
    };
    let email = person.email.as_deref().and_then(to_mailbox_address)?;
    if !state
        .product_feedback_limits
        .emails
        .take(&user_id.to_string(), state.now_ms())
    {
        return None;
    }
    Some(Delivery {
        to,
        category: GiveFeedbackCategory::of_topic(&submission.topic),
        details,
        page: submission.page.clone(),
        version: submission.version.clone(),
        person: Person {
            name: person.name.unwrap_or_default(),
            email,
            is_email_verified: person.is_email_verified,
        },
        project_id: project_id.map(|id| id.to_string()),
    })
}

/// Sends it, with the project's name read first when the person gave it from
/// a project of theirs (`GiveFeedbackEmail.send`): through the server's own
/// mail settings. Logs a failure; never fails.
async fn send(state: Arc<CoreDomainState>, delivery: Delivery) {
    let Some(mail) = state.mail.clone() else {
        return;
    };
    let mut project = None;
    if let Some(project_id) = delivery.project_id.as_deref() {
        let name = match Uuid::parse_str(project_id) {
            Ok(id) => store::project_name(&state, id).await,
            Err(_) => Ok(None),
        };
        match name {
            Ok(name) => project = Some((project_id.to_string(), name.unwrap_or_default())),
            Err(error) => {
                tracing::error!("Give feedback was kept, but its email was not sent: {error}");
                return;
            }
        }
    }
    let email = give_feedback::email(
        &delivery,
        project
            .as_ref()
            .map(|(id, name)| (id.as_str(), name.as_str())),
    );
    if let Err(error) = mail.send(&email, &EmailSendOptions::default()).await {
        tracing::error!("Give feedback was kept, but its email was not sent: {error}");
    }
}

async fn post_details(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let body = read_body(&body)?;
    let (user_id, _) = read_user(&state, &headers, query, Some(body.clone())).await?;
    let answer_id = body
        .get("answerId")
        .and_then(Value::as_str)
        .filter(|id| is_uuid_text(id))
        .and_then(|id| Uuid::parse_str(id).ok());
    let details = to_feedback_details(body.get("details"));
    let Some(answer_id) = answer_id else {
        return Err(DomainError::BadData(
            "Send the answerId the answer came back with, then send the words again.".to_string(),
        ));
    };
    let Some(details) = details else {
        return Err(DomainError::BadData(
            "Write what got in the way, then send it again.".to_string(),
        ));
    };
    let server = store::server_feedback_settings(&state).await?;
    assert_may_answer(&state, &server, user_id)?;
    let added = store::add_details(&state, answer_id, &details).await?;
    Ok(Json(json!({ "added": added })))
}

async fn get_admin_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), query, None).await?;
    assert_master_admin(&props)?;
    Ok(Json(store::admin_summary(&state).await?))
}

/// The query as Express hands a route a value (`readQueryString`): text where
/// the name is given once, and nothing where it is given more than once,
/// which Express reads as a list.
fn query_text<'a>(pairs: &'a [(String, String)], name: &str) -> &'a str {
    let mut given = pairs.iter().filter(|(key, _)| key == name);
    match (given.next(), given.next()) {
        (Some((_, value)), None) => value,
        _ => "",
    }
}

/// A whole number of 0 or more the list is asked with, or `fallback` where it
/// is not given (`readWholeNumber`).
fn read_whole_number(
    pairs: &[(String, String)],
    name: &str,
    fallback: i64,
) -> Result<i64, DomainError> {
    let raw = query_text(pairs, name);
    if raw.is_empty() {
        return Ok(fallback);
    }
    if !raw.chars().all(|c| c.is_ascii_digit()) {
        return Err(DomainError::BadData(format!(
            "Set {name} to a whole number of 0 or more, then load the list again."
        )));
    }
    Ok(raw.parse::<i64>().unwrap_or(i64::MAX))
}

/// A switch the list is asked with: true, false, or not given
/// (`readOptionalBoolean`).
fn read_optional_boolean(pairs: &[(String, String)], name: &str) -> Result<bool, DomainError> {
    match js::trim(query_text(pairs, name)).to_lowercase().as_str() {
        "" | "false" => Ok(false),
        "true" => Ok(true),
        _ => Err(DomainError::BadData(format!(
            "Set {name} to true or false, or leave it out, then load the list again."
        ))),
    }
}

/// The list's filters as the Admin Dashboard asks for them, in Node's order
/// of reading, so the first that is wrong is the one named.
fn read_list_filters(pairs: &[(String, String)]) -> Result<ListFilters, DomainError> {
    let kind = query_text(pairs, "kind");
    let kind = if kind.is_empty() {
        None
    } else {
        Some(ProductFeedbackKind::parse(kind).ok_or_else(|| {
            DomainError::BadData(
                "Set kind to setup_flow, general, explanation, check_in or docs_page, or leave it out for every kind, then load the list again."
                    .to_string(),
            )
        })?)
    };
    let limit = read_whole_number(pairs, "limit", PRODUCT_FEEDBACK_LIST_PAGE_SIZE)?
        .clamp(1, PRODUCT_FEEDBACK_LIST_MAX_PAGE_SIZE);
    let topic = js::substring(
        js::trim(query_text(pairs, "topic")),
        rules::PRODUCT_FEEDBACK_TOPIC_MAX_LENGTH,
    );
    let only_with_details = read_optional_boolean(pairs, "withDetails")?;
    let only_needs_attention = read_optional_boolean(pairs, "needsAttention")?;
    let search = js::substring(
        js::trim(query_text(pairs, "search")),
        rules::PRODUCT_FEEDBACK_SEARCH_MAX_LENGTH,
    );
    let skip = read_whole_number(pairs, "skip", 0)?;
    Ok(ListFilters {
        kind,
        skip,
        limit,
        topic,
        only_with_details,
        only_needs_attention,
        search,
    })
}

async fn get_admin_list(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, DomainError> {
    let query: HashMap<String, String> = pairs.iter().cloned().collect();
    let props = authenticate(&state, &headers, HashMap::new(), query, None).await?;
    assert_master_admin(&props)?;
    let filters = read_list_filters(&pairs)?;
    Ok(Json(store::admin_list(&state, &filters).await?))
}

/// A master admin deletes one answer, for good and at once (#7366): what a
/// person wrote may hold more than they meant to say. An answer that is not
/// there - deleted already, or never one - is a 404, so a second press says
/// so rather than pretending.
async fn delete_admin_answer(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Path(answer_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let path_params = HashMap::from([("answerId".to_string(), answer_id.clone())]);
    let props = authenticate(&state, &headers, path_params, query, None).await?;
    assert_master_admin(&props)?;
    let answer_id = Some(answer_id.as_str())
        .filter(|id| is_uuid_text(id))
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| {
            DomainError::BadData(
                "Name the answer by the id it is listed with, then delete it again.".to_string(),
            )
        })?;
    if !store::delete_answer(&state, answer_id).await? {
        return Err(DomainError::NotFound(
            PRODUCT_FEEDBACK_ANSWER_NOT_FOUND_MESSAGE.to_string(),
        ));
    }
    Ok(Json(json!({ "deleted": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(query: &[(&str, &str)]) -> Vec<(String, String)> {
        query
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect()
    }

    fn refusal(result: Result<ListFilters, DomainError>) -> String {
        match result {
            Err(DomainError::BadData(message)) => message,
            other => format!("not refused: {other:?}"),
        }
    }

    #[test]
    fn the_list_reads_its_filters_and_holds_the_limit_to_its_range() -> Result<(), DomainError> {
        assert_eq!(
            read_list_filters(&[])?,
            ListFilters {
                limit: 25,
                ..ListFilters::default()
            }
        );
        let filters = read_list_filters(&pairs(&[
            ("kind", "docs_page"),
            ("skip", "50"),
            ("limit", "1000"),
            ("topic", "  monitor/website-monitor "),
            ("withDetails", " TRUE "),
            ("needsAttention", "false"),
            ("search", " SLO "),
        ]))?;
        assert_eq!(
            filters,
            ListFilters {
                kind: Some(ProductFeedbackKind::DocsPage),
                skip: 50,
                limit: 100,
                topic: "monitor/website-monitor".into(),
                only_with_details: true,
                only_needs_attention: false,
                search: "SLO".into(),
            }
        );
        assert_eq!(read_list_filters(&pairs(&[("limit", "0")]))?.limit, 1);
        assert_eq!(read_list_filters(&pairs(&[("limit", "007")]))?.limit, 7);
        // A name given twice is a list to Express, which reads it as nothing.
        assert_eq!(
            read_list_filters(&pairs(&[("kind", "general"), ("kind", "nps")]))?.kind,
            None
        );
        Ok(())
    }

    #[test]
    fn a_filter_that_is_not_one_is_named_in_the_refusal() {
        assert_eq!(
            refusal(read_list_filters(&pairs(&[("kind", "nps")]))),
            "Set kind to setup_flow, general, explanation, check_in or docs_page, or leave it out for every kind, then load the list again."
        );
        for (name, value) in [("skip", "-1"), ("limit", "2.5"), ("skip", "ten")] {
            assert_eq!(
                refusal(read_list_filters(&pairs(&[(name, value)]))),
                format!("Set {name} to a whole number of 0 or more, then load the list again.")
            );
        }
        assert_eq!(
            refusal(read_list_filters(&pairs(&[("needsAttention", "yes")]))),
            "Set needsAttention to true or false, or leave it out, then load the list again."
        );
        // The limit is read before the switches, the skip after them.
        assert_eq!(
            refusal(read_list_filters(&pairs(&[
                ("skip", "x"),
                ("withDetails", "x")
            ]))),
            "Set withDetails to true or false, or leave it out, then load the list again."
        );
    }

    #[test]
    fn a_body_is_an_object_or_nothing() -> Result<(), DomainError> {
        assert!(read_body(&Bytes::new())?.is_empty());
        assert!(read_body(&Bytes::from_static(b"[1, 2]"))?.is_empty());
        assert_eq!(
            read_body(&Bytes::from_static(br#"{"kind":"general"}"#))?.get("kind"),
            Some(&json!("general"))
        );
        assert!(read_body(&Bytes::from_static(b"{nope")).is_err());
        assert!(read_body(&Bytes::from_static(b"42")).is_err());
        Ok(())
    }
}
