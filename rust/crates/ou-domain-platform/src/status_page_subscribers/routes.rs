//! Public sign-up, confirmation, management, and unsubscribe HTTP routes.

use super::added_by_team::{count_messages, give_back};
use super::first_messages;
use super::validation::*;
use super::*;
use crate::caller::RequestHeaders;
use crate::dashboards_integrations::map_db_error;
use crate::data_observability::js::js_trim;
use crate::state::{
    PlatformDomainState, StatusPageRecord, StatusPageSubscriberFull, StatusPageSubscriberPolicy,
    StatusPageSubscriberRecord, SubscriberNotificationKind, SubscriberNotificationMessage,
    TeamUnsubscribeNotice,
};
use crate::status_pages_forms::{
    is_uuid, resolve_visitor_readable_status_page, signed_in_status_page_reader,
};
use crate::PlatformError;
use async_trait::async_trait;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::hooks::create_limit::CreateLimit;
use ou_db_pg::job_with_record::{JobWithRecord, BEHIND_THE_OTHERS};
use ou_db_pg::DbError;
use ou_markdown::SafeHtml;
use ou_model_hooks::resource_defaults::{
    domain_not_allowed_message, free_plan_subscriber_limit, is_email_at_allowed_domain,
    subscriber_phone, SubscriberContactLimit,
};
use ou_model_hooks::{is_valid_teams_incoming_webhook_url, AddedSubscriber, CountedMessages};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// HTTP Handlers
// ============================================================================

/// A sign-up on a page that takes only its private users (`assertSignUpIsSignedInReader`): by
/// email, and with the address the reader is signed in to the page with, which comes from
/// their private user and not from anything the request says. Nobody else learns who the
/// page's private users are.
pub(super) async fn assert_sign_up_is_the_readers(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    status_page_id: &str,
    contact: &SubscriberContact,
) -> Result<(), PlatformError> {
    let refused = |message: &str| Err(PlatformError::BadData(message.to_string()));
    let SubscriberContact::Email(address) = contact else {
        return refused(EMAIL_ONLY_PRIVATE_USERS_MESSAGE);
    };
    match signed_in_status_page_reader(state, headers, status_page_id).await? {
        Some(reader) if reader.trim().is_empty() => refused(NOT_SIGNED_IN_READER_MESSAGE),
        Some(reader) if reader.trim().to_lowercase() == address.trim().to_lowercase() => Ok(()),
        Some(_) => refused(NOT_OWN_EMAIL_MESSAGE),
        None => refused(NOT_SIGNED_IN_READER_MESSAGE),
    }
}

/// `POST /status-page/subscribe/{statusPageId}`: full `StatusPageSubscriberService`
/// `onBeforeCreate` + `onCreateSuccess` parity.
pub(crate) async fn subscribe(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
    Json(raw_body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let body = unwrap_data_envelope(&raw_body);
    let page = resolve_visitor_readable_status_page(&state, &headers, &status_page_id).await?;
    let policy = state
        .store
        .get_status_page_subscriber_policy(&page.id)
        .await?
        .unwrap_or_else(|| StatusPageSubscriberPolicy {
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            page_title: page
                .page_title
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| page.name.clone()),
            domains: page.domains.clone(),
            is_archived: page.is_archived,
            is_project_blocked: page.is_project_blocked,
            is_public_status_page: page.is_public,
            ..StatusPageSubscriberPolicy::default()
        });

    if policy.is_project_blocked {
        return Err(PlatformError::BadData(
            BLOCKED_PROJECT_NO_SUBSCRIBERS_MESSAGE.to_string(),
        ));
    }
    if policy.is_archived {
        return Err(PlatformError::BadData(
            ARCHIVED_PAGE_NO_SUBSCRIBERS_MESSAGE.to_string(),
        ));
    }
    if !policy.show_subscriber_page_on_status_page {
        return Err(PlatformError::BadData(
            "Subscribes not enabled for this status page.".to_string(),
        ));
    }

    // The language the visitor reads the page in, which the status page sends as the request's
    // Accept-Language: kept when it is not the page's default, so the subscriber is written to
    // in it; none otherwise, and the subscriber follows the page
    // (`SubscriberLanguage.getLanguageToStore`).
    let language =
        language_of_request(&headers, body, policy.default_language.as_deref())?.flatten();

    // Extract contacts across all 5 channels; visitor sign-up takes exactly one contact.
    let email = read_opt_str(body, "subscriberEmail");
    let phone = read_opt_str(body, "subscriberPhone");
    let slack = read_opt_str(body, "slackIncomingWebhookUrl");
    let slack_ws = read_opt_str(body, "slackWorkspaceName");
    let teams = read_opt_str(body, "microsoftTeamsIncomingWebhookUrl");
    let teams_ws = read_opt_str(body, "microsoftTeamsWorkspaceName");
    let webhook = read_opt_str(body, "subscriberWebhook");

    let mut contacts: Vec<SubscriberContact> = Vec::new();
    if let Some(e) = email {
        contacts.push(SubscriberContact::Email(e));
    }
    if let Some(p) = phone {
        contacts.push(SubscriberContact::Phone(p));
    }
    if let Some(s) = slack {
        contacts.push(SubscriberContact::Slack {
            url: s,
            workspace: slack_ws,
        });
    }
    if let Some(t) = teams {
        contacts.push(SubscriberContact::Teams {
            url: t,
            workspace: teams_ws,
        });
    }
    if let Some(w) = webhook {
        contacts.push(SubscriberContact::Webhook(w));
    }

    if contacts.is_empty() {
        return Err(PlatformError::BadData(
            "Please provide an email address, phone number, Slack webhook, Microsoft Teams webhook, or webhook URL."
                .to_string(),
        ));
    }
    if contacts.len() > 1 {
        return Err(PlatformError::BadData(
            ONE_CONTACT_PER_SIGN_UP_MESSAGE.to_string(),
        ));
    }
    let contact = contacts
        .into_iter()
        .next()
        .ok_or_else(|| PlatformError::BadData("Subscriber contact is required.".to_string()))?;
    if policy.limit_subscribers_to_private_users {
        assert_sign_up_is_the_readers(&state, &headers, &page.id, &contact).await?;
    }

    // Channel enablement & contact format / SSRF checks.
    match &contact {
        SubscriberContact::Email(_) => {
            if !policy.enable_email_subscribers {
                return Err(PlatformError::BadData(
                    "Email subscribers are not enabled for this status page.".to_string(),
                ));
            }
        }
        SubscriberContact::Phone(_) => {
            // A4-T3-09 (`StatusPageSubscriberService.ts:865-895`): enforce both page
            // `enableSmsSubscribers` and project `enableSmsNotifications` with a visitor-safe refusal.
            if !policy.enable_sms_subscribers || !policy.enable_project_sms_notifications {
                return Err(PlatformError::BadData(
                    "SMS subscribers not enabled for this status page.".to_string(),
                ));
            }
        }
        SubscriberContact::Slack { url, .. } => {
            if !policy.enable_slack_subscribers {
                return Err(PlatformError::BadData(
                    "Slack subscribers are not enabled for this status page.".to_string(),
                ));
            }
            if !is_valid_slack_webhook(url) {
                return Err(PlatformError::BadData(
                    "Invalid Slack Incoming Webhook URL.".to_string(),
                ));
            }
        }
        SubscriberContact::Teams { url, .. } => {
            if !policy.enable_microsoft_teams_subscribers {
                return Err(PlatformError::BadData(
                    "Microsoft Teams subscribers are not enabled for this status page.".to_string(),
                ));
            }
            if !is_valid_teams_incoming_webhook_url(url) {
                return Err(PlatformError::BadData(
                    "Invalid Microsoft Teams Incoming Webhook URL.".to_string(),
                ));
            }
        }
        SubscriberContact::Webhook(_) => {
            if !policy.enable_webhook_subscribers {
                return Err(PlatformError::BadData(
                    "Webhook subscribers are not enabled for this status page.".to_string(),
                ));
            }
        }
    }

    let contact = contact.into_kept()?;
    create_from_sign_up(&state, &headers, page, policy, contact, language, body).await
}

/// Reads `allowSubscribersToChooseResources` and `allowSubscribersToChooseEventTypes` for a
/// status page from PostgreSQL when backed by PG, or from `StatusPageMasterPageRecord` in memory.
async fn read_subscriber_choice_flags(
    state: &PlatformDomainState,
    status_page_id: &str,
) -> Result<(bool, bool), PlatformError> {
    if let (Some(pool), Ok(page_uuid)) = (state.store.pg_pool(), Uuid::parse_str(status_page_id)) {
        let row: Option<(bool, bool)> = sqlx::query_as(
            r#"SELECT COALESCE("allowSubscribersToChooseResources", false),
                      COALESCE("allowSubscribersToChooseEventTypes", false)
               FROM "StatusPage"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(page_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|err| {
            PlatformError::Internal(format!(
                "Failed reading status page subscriber choice settings: {err}"
            ))
        })?;
        return Ok(row.unwrap_or((false, false)));
    }
    if let Some(mp) = state
        .store
        .get_status_page_master_page(status_page_id, false)
        .await?
    {
        return Ok((
            mp.allow_subscribers_to_choose_resources,
            mp.allow_subscribers_to_choose_event_types,
        ));
    }
    Ok((false, false))
}

/// Checks whether a status page still answers those who are subscribed to it
/// (`get-subscription`, `update-subscription`). One that hides its Subscribe page does: its team
/// adds its subscribers, and each of them can still change or stop what they get.
fn assert_status_page_answers_subscribers(
    policy: &StatusPageSubscriberPolicy,
) -> Result<(), PlatformError> {
    if policy.is_project_blocked {
        return Err(PlatformError::BadData(
            BLOCKED_PROJECT_NO_SUBSCRIBERS_MESSAGE.to_string(),
        ));
    }
    if policy.is_archived {
        return Err(PlatformError::BadData(
            ARCHIVED_PAGE_NO_SUBSCRIBERS_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Checks whether a status page takes sign-ups (`subscribe`, `manage-subscription`, and a
/// cancelled subscription that is turned on again).
fn assert_status_page_subscriber_page_open(
    policy: &StatusPageSubscriberPolicy,
) -> Result<(), PlatformError> {
    assert_status_page_answers_subscribers(policy)?;
    if !policy.show_subscriber_page_on_status_page {
        return Err(PlatformError::BadData(
            "Subscribes not enabled for this status page.".to_string(),
        ));
    }
    Ok(())
}

/// A visitor's sign-up, counted before anything is looked up for it: against the network it comes
/// from, and against the contact it names (`PublicMessageRateLimit`). One that is refused has sent
/// nothing, so its contact gets its count back; the network's stays spent, as a refusal tells who
/// is subscribed.
async fn create_from_sign_up(
    state: &Arc<PlatformDomainState>,
    headers: &RequestHeaders,
    page: StatusPageRecord,
    policy: StatusPageSubscriberPolicy,
    contact: SubscriberContact,
    language: Option<String>,
    body: &Value,
) -> Result<Json<Value>, PlatformError> {
    let permit = enforce_subscriber_rate_limit(
        state,
        SubscriberMessageKind::SignUp,
        headers.client_ip(),
        &contact.counted_as()?,
    )
    .await?;
    let made = make_subscription(state, page, policy, contact, language, body).await;
    if made.is_err() {
        permit.give_back(&*state.rate_limit_store).await;
    }
    made
}

/// The subscription a visitor's sign-up makes (`createFromStatusPageSignUp`), and what it is
/// sent. An error means that nothing was sent.
async fn make_subscription(
    state: &Arc<PlatformDomainState>,
    page: StatusPageRecord,
    policy: StatusPageSubscriberPolicy,
    contact: SubscriberContact,
    language: Option<String>,
    body: &Value,
) -> Result<Json<Value>, PlatformError> {
    if let SubscriberContact::Webhook(url) = &contact {
        validate_public_subscriber_webhook(url).await?;
    }
    if let SubscriberContact::Email(ref addr) = contact {
        let domains = &policy.allowed_subscriber_email_domains;
        if !is_email_at_allowed_domain(addr, domains) {
            return Err(PlatformError::BadData(domain_not_allowed_message(domains)));
        }
    }

    // Enforce `allowSubscribersToChooseResources` & `allowSubscribersToChooseEventTypes`
    // matching Node `StatusPageAPI.ts:5426-5451`.
    let has_explicit_resources = body
        .get("statusPageResources")
        .is_some_and(|v| !v.is_null() && v != &Value::Bool(false) && v != &json!(""));
    let has_explicit_event_types = body
        .get("statusPageEventTypes")
        .is_some_and(|v| !v.is_null() && v != &Value::Bool(false) && v != &json!(""));
    if has_explicit_resources || has_explicit_event_types {
        let (allow_resources, allow_event_types) =
            read_subscriber_choice_flags(state, &page.id).await?;
        if has_explicit_resources && !allow_resources {
            return Err(PlatformError::BadData(
                "Subscribers are not allowed to choose resources for this status page.".to_string(),
            ));
        }
        if has_explicit_event_types && !allow_event_types {
            return Err(PlatformError::BadData(
                "Subscribers are not allowed to choose event types for this status page."
                    .to_string(),
            ));
        }
    }

    let event_types = if has_explicit_event_types {
        read_event_types(body, &[])?
    } else {
        Vec::new()
    };
    let resource_ids = read_resource_ids(body, "statusPageResources");
    check_resources_picked(state, &page.id, &resource_ids, &[]).await?;

    // Billing checks when enabled: unpaid subscription & Free plan subscriber limit.
    let project_id = Uuid::parse_str(&page.project_id).ok();
    let mut limits: Vec<Arc<dyn CreateLimit>> = Vec::new();
    if state.config.is_billing_enabled {
        if policy.is_subscription_unpaid {
            return Err(PlatformError::BadData(
                UNPAID_SUBSCRIPTION_MESSAGE.to_string(),
            ));
        }
        if policy.is_free_plan {
            if policy.project_subscriber_count >= ALLOWED_SUBSCRIBERS_IN_FREE_PLAN {
                return Err(PlatformError::BadData(
                    FREE_PLAN_SUBSCRIBER_LIMIT_MESSAGE.to_string(),
                ));
            }
            // Asked again as it is saved: of visitors who sign up together, each is counted here
            // before any of the others is there.
            if let Some(project_id) = project_id {
                let limit =
                    free_plan_subscriber_limit(project_id, ALLOWED_SUBSCRIBERS_IN_FREE_PLAN)
                        .map_err(map_db_error)?;
                limits.push(Arc::new(limit));
            }
        }
    }

    // The contact is subscribed to the page once: a subscription of it that was cancelled, or
    // whose link to confirm has run out, is replaced, and any other refuses this one.
    let now = state.config.now();
    let subscribers = state
        .store
        .list_subscribers_with(&page.id, contact.column(), contact.text())
        .await?;
    let of_contact: Vec<&StatusPageSubscriberFull> = subscribers
        .iter()
        .filter(|sub| contact.matches_existing(sub))
        .collect();
    contact.assert_free(&of_contact, now)?;
    let replaced_ids: Vec<String> = of_contact.iter().map(|sub| sub.record.id.clone()).collect();
    // Asked again as it is saved: of sign-ups sent together, each finds the contact free here
    // before any of the others is there.
    if let (Some(project_id), Ok(page_id)) = (project_id, Uuid::parse_str(&page.id)) {
        let secrets = (
            state.config.encryption_secret.as_str(),
            state.config.previous_encryption_secret.as_deref(),
        );
        let contacts = vec![(contact.column(), contact.text().to_string())];
        let limit = SubscriberContactLimit::new(project_id, page_id, contacts, now, secrets);
        limits.push(Arc::new(limit.of_a_sign_up()));
    }

    // Confirmation rule: Email and visitor SMS sign-ups require confirmation;
    // Slack / Teams / generic webhook sign-ups are immediately confirmed.
    let requires_confirmation = matches!(
        contact,
        SubscriberContact::Email(_) | SubscriberContact::Phone(_)
    );
    let is_confirmed = !requires_confirmation;
    let send_welcome = body
        .get("sendYouHaveSubscribedMessage")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let is_subscribed_to_all_resources = body
        .get("isSubscribedToAllResources")
        .and_then(Value::as_bool)
        .unwrap_or(resource_ids.is_empty());
    let is_subscribed_to_all_event_types = body
        .get("isSubscribedToAllEventTypes")
        .and_then(Value::as_bool)
        .unwrap_or(event_types.is_empty());
    let is_subscribed_to_reports = body
        .get("isSubscribedToReports")
        .and_then(Value::as_bool)
        .unwrap_or(policy.send_reports_to_new_subscribers);

    let subscriber_id = Uuid::new_v4().to_string();
    let unsubscribe_token = ou_crypto::generate_password_salt();
    let confirmation_token = ou_crypto::generate_password_salt();

    let (sub_email, sub_phone, slack_url, slack_ws, teams_url, teams_ws, webhook_url) =
        match &contact {
            SubscriberContact::Email(e) => (Some(e.clone()), None, None, None, None, None, None),
            SubscriberContact::Phone(p) => (None, Some(p.clone()), None, None, None, None, None),
            SubscriberContact::Slack { url, workspace } => (
                None,
                None,
                Some(url.clone()),
                workspace.clone(),
                None,
                None,
                None,
            ),
            SubscriberContact::Teams { url, workspace } => (
                None,
                None,
                None,
                None,
                Some(url.clone()),
                workspace.clone(),
                None,
            ),
            SubscriberContact::Webhook(w) => (None, None, None, None, None, None, Some(w.clone())),
        };

    let full = StatusPageSubscriberFull {
        record: StatusPageSubscriberRecord {
            id: subscriber_id.clone(),
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            subscriber_email: sub_email,
            unsubscribe_token,
            is_confirmed,
            is_unsubscribed: false,
            subscribed_resource_ids: resource_ids,
        },
        subscriber_phone: sub_phone,
        slack_incoming_webhook_url: slack_url,
        slack_workspace_name: slack_ws,
        microsoft_teams_incoming_webhook_url: teams_url,
        microsoft_teams_workspace_name: teams_ws,
        subscriber_webhook: webhook_url,
        subscription_confirmation_token: Some(confirmation_token),
        is_added_by_team: false,
        send_you_have_subscribed_message: send_welcome,
        language,
        created_at: Some(now),
        unsubscribed_at: None,
        created_by_user_id: None,
        is_subscribed_to_all_resources,
        is_subscribed_to_all_event_types,
        status_page_event_types: event_types,
        is_subscribed_to_reports,
    };

    let contacts = SubscriberContact::all_of(&full);
    let jobs = first_messages::jobs_of(
        state,
        &subscriber_id,
        &contacts,
        (is_confirmed, send_welcome),
    );
    let has_jobs = !jobs.is_empty();
    state
        .store
        .add_subscriber(full.clone(), limits, jobs)
        .await?;

    // `onCreateSuccess`: replace stale rows, dispatch confirmation or welcome message,
    // and emit audit, workflow (`on-create`), and realtime (`create`) hooks.
    for old_id in replaced_ids {
        if let Err(err) = state.store.soft_delete_subscriber(&old_id).await {
            tracing::warn!(
                subscriber_id = %old_id,
                status_page_id = %page.id,
                error = %err,
                "Failed to soft-delete replaced unconfirmed status page subscriber."
            );
            continue;
        }
        if let (Ok(old), Ok(project)) =
            (Uuid::parse_str(&old_id), Uuid::parse_str(&page.project_id))
        {
            ou_db_pg::announce_delete("StatusPageSubscriber", &[old], project).await;
        }
    }

    if !has_jobs {
        send_new_subscriber_messages(state, &full, &policy).await;
    }

    let mut fields = Map::new();
    fields.insert("isSubscriptionConfirmed".to_string(), json!(is_confirmed));
    fields.insert("isUnsubscribed".to_string(), json!(false));
    fields.insert("channel".to_string(), json!(contact.channel()));
    emit_subscriber_hooks(
        state,
        SubscriberHookEvent {
            workflow_trigger: "on-create",
            realtime_event_type: "create",
            subscriber_id: &subscriber_id,
            project_id: &page.project_id,
            status_page_id: &page.id,
            fields,
            before: None,
            after: &full,
        },
    )
    .await;

    Ok(Json(json!({
        "subscribed": true,
        "subscriberId": subscriber_id,
        "statusPageId": page.id,
        "isSubscriptionConfirmed": is_confirmed,
    })))
}

/// What a new subscriber is sent on each of its contacts
/// (`StatusPageSubscriberService.onCreateSuccess`, [`SubscriberContact::first_message`]), where no
/// job sends it.
async fn send_new_subscriber_messages(
    state: &PlatformDomainState,
    sub: &StatusPageSubscriberFull,
    policy: &StatusPageSubscriberPolicy,
) {
    let (is_confirmed, is_told) = (
        sub.record.is_confirmed,
        sub.send_you_have_subscribed_message,
    );
    for contact in SubscriberContact::all_of(sub) {
        let Some(kind) = contact.first_message(is_confirmed, is_told) else {
            continue;
        };
        if let Some(message) = first_message_of(state, sub, policy, &contact, kind).await {
            let notifier = &state.subscriber_notifier;
            notifier.send_subscriber_message(message).await;
        }
    }
}

/// The message of `kind` that `contact` of the new subscriber `sub` is sent: in its language, else
/// its page's, with the page's own templates where Node used them. None for a link to confirm
/// that has no code. The webhook of a visitor who signed up is never held to the rule for the
/// team's own.
pub(super) async fn first_message_of(
    state: &PlatformDomainState,
    sub: &StatusPageSubscriberFull,
    policy: &StatusPageSubscriberPolicy,
    contact: &SubscriberContact,
    kind: SubscriberNotificationKind,
) -> Option<SubscriberNotificationMessage> {
    let channel = contact.channel();
    let destination = contact.text().trim().to_string();
    let id = &sub.record.id;
    let token = &sub.record.unsubscribe_token;
    let base_url = resolve_status_page_base_url(state, policy, &sub.record.status_page_id);
    let action_url = if kind == SubscriberNotificationKind::Confirmation {
        // A link without its code confirms nothing: none is sent.
        let code = sub
            .subscription_confirmation_token
            .as_deref()
            .filter(|code| !code.trim().is_empty())?;
        build_confirm_url(&base_url, id, code)
    } else {
        build_manage_url(&base_url, id, token)
    };
    let template = page_message_template(state, policy, kind, channel).await;
    Some(SubscriberNotificationMessage {
        kind,
        project_id: sub.record.project_id.clone(),
        status_page_id: sub.record.status_page_id.clone(),
        subscriber_id: id.clone(),
        page_title: policy.page_title.clone(),
        channel: channel.to_string(),
        destination,
        action_url,
        unsubscribe_url: build_unsubscribe_url(&base_url, id, token),
        // Written in the subscriber's language, else the page's (`getLanguage`).
        language: Some(
            subscriber_language(sub.language.as_deref(), policy.default_language.as_deref())
                .to_string(),
        ),
        logo_url: resolve_status_page_logo_url(state, policy),
        status_page_url: base_url,
        is_public_status_page: policy.is_public_status_page,
        smtp_config_id: policy.smtp_config_id.clone(),
        call_sms_config_id: policy.call_sms_config_id.clone(),
        footer_text: policy.custom_footer_text.clone(),
        template,
        is_added_by_team: sub.is_added_by_team,
    })
}

/// What a status page subscriber created through the model API - by the team on the Dashboard,
/// through the API or by a workflow - is sent, as Node's `onCreateSuccess` sent every new
/// subscriber (#15673): what [`send_new_subscriber_messages`] sends a sign-up. A page that is
/// archived, or of a blocked project, sends nothing (`getStatusPagesToSendNotification`).
pub struct NewSubscriberMessages {
    state: Arc<PlatformDomainState>,
}

impl std::fmt::Debug for NewSubscriberMessages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewSubscriberMessages")
            .finish_non_exhaustive()
    }
}

impl NewSubscriberMessages {
    /// What sends a new subscriber its messages through `state`'s store and notifier.
    pub fn new(state: Arc<PlatformDomainState>) -> Self {
        Self { state }
    }
}

#[async_trait]
impl ou_model_hooks::StatusPageSubscriberMessages for NewSubscriberMessages {
    async fn count_messages(
        &self,
        subscriber: AddedSubscriber<'_>,
    ) -> Result<CountedMessages, DbError> {
        count_messages(&self.state, subscriber).await
    }

    async fn give_back(&self, counted: CountedMessages) {
        give_back(&self.state, counted).await;
    }

    fn jobs_of(&self, subscriber_id: &str, subscriber: AddedSubscriber<'_>) -> Vec<JobWithRecord> {
        let written = subscriber.contacts.iter();
        let contacts: Vec<_> = written
            .filter_map(|(column, text)| SubscriberContact::of_column(column, text))
            .collect();
        let says = (subscriber.is_confirmed, subscriber.is_told);
        let mut jobs = first_messages::jobs_of(&self.state, subscriber_id, &contacts, says);
        // The team can add thousands at once.
        for job in &mut jobs {
            job.payload[BEHIND_THE_OTHERS] = json!(true);
        }
        jobs
    }

    async fn subscriber_created(&self, subscriber_id: &str) {
        let sub = match self.state.store.get_subscriber_full(subscriber_id).await {
            Ok(Some(sub)) => sub,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    subscriber_id = %subscriber_id,
                    "A new status page subscriber could not be read to send its messages"
                );
                return;
            }
        };
        let policy = match self
            .state
            .store
            .get_status_page_subscriber_policy(&sub.record.status_page_id)
            .await
        {
            Ok(Some(policy)) => policy,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    subscriber_id = %subscriber_id,
                    "A new status page subscriber's page could not be read to send its messages"
                );
                return;
            }
        };
        if policy.is_archived || policy.is_project_blocked {
            return;
        }
        send_new_subscriber_messages(&self.state, &sub, &policy).await;
    }
}

/// `POST /status-page/manage-subscription/{statusPageId}`: finds matching
/// subscribers (1 for email/phone/webhook, up to 20 for Slack/Teams workspace name,
/// oldest-first, including unsubscribed rows so visitors can re-subscribe) and sends
/// their manage-subscription link while returning a constant generic response to
/// prevent contact enumeration (`StatusPageAPI.ts:4525-4725`, `A4-T3-20`).
pub(crate) async fn manage_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
    Json(raw_body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let body = unwrap_data_envelope(&raw_body);
    let page = resolve_visitor_readable_status_page(&state, &headers, &status_page_id).await?;

    let policy = state
        .store
        .get_status_page_subscriber_policy(&page.id)
        .await?
        .unwrap_or_else(|| StatusPageSubscriberPolicy {
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            page_title: page
                .page_title
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| page.name.clone()),
            domains: page.domains.clone(),
            is_archived: page.is_archived,
            is_project_blocked: page.is_project_blocked,
            is_public_status_page: page.is_public,
            ..StatusPageSubscriberPolicy::default()
        });

    assert_status_page_subscriber_page_open(&policy)?;

    // Inspect raw values of the 5 identifier fields matching JS `.filter(Boolean)` (`StatusPageAPI.ts:4512-4545`).
    let is_js_truthy = |v: &Value| -> bool {
        match v {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0 && !x.is_nan()),
            Value::String(s) => !s.is_empty(),
            Value::Array(_) | Value::Object(_) => true,
        }
    };
    let raw_fields: [(&str, Option<&Value>); 5] = [
        ("subscriberEmail", body.get("subscriberEmail")),
        ("subscriberPhone", body.get("subscriberPhone")),
        ("slackWorkspaceName", body.get("slackWorkspaceName")),
        (
            "microsoftTeamsWorkspaceName",
            body.get("microsoftTeamsWorkspaceName"),
        ),
        ("subscriberWebhook", body.get("subscriberWebhook")),
    ];

    // Enforce per-channel enablement flags before lookup (`StatusPageAPI.ts:4440-4510`).
    if raw_fields[0].1.is_some_and(is_js_truthy) && !policy.enable_email_subscribers {
        return Err(PlatformError::BadData(
            "Email subscribers not enabled for this status page.".to_string(),
        ));
    }
    if raw_fields[1].1.is_some_and(is_js_truthy) && !policy.enable_sms_subscribers {
        return Err(PlatformError::BadData(
            "SMS subscribers are not enabled for this status page.".to_string(),
        ));
    }
    if (raw_fields[2].1.is_some_and(is_js_truthy)
        || body
            .get("slackIncomingWebhookUrl")
            .is_some_and(is_js_truthy))
        && !policy.enable_slack_subscribers
    {
        return Err(PlatformError::BadData(
            "Slack subscribers not enabled for this status page.".to_string(),
        ));
    }
    if (raw_fields[3].1.is_some_and(is_js_truthy)
        || body
            .get("microsoftTeamsIncomingWebhookUrl")
            .is_some_and(is_js_truthy))
        && !policy.enable_microsoft_teams_subscribers
    {
        return Err(PlatformError::BadData(
            "Microsoft Teams subscribers not enabled for this status page.".to_string(),
        ));
    }
    if raw_fields[4].1.is_some_and(is_js_truthy) && !policy.enable_webhook_subscribers {
        return Err(PlatformError::BadData(
            "Webhook subscribers not enabled for this status page.".to_string(),
        ));
    }

    let present_identifiers: Vec<(&str, &Value)> = raw_fields
        .into_iter()
        .filter_map(|(k, v)| v.filter(|val| is_js_truthy(val)).map(|val| (k, val)))
        .collect();
    if present_identifiers.is_empty() {
        return Err(PlatformError::BadData(
            "Email, phone, Slack workspace name, Microsoft Teams workspace name or webhook URL is required to manage your subscription."
                .to_string(),
        ));
    }
    if present_identifiers.len() > 1 {
        return Err(PlatformError::BadData(
            "Please provide only one of email, phone, Slack workspace name, Microsoft Teams workspace name or webhook URL."
                .to_string(),
        ));
    }
    let (ident_key, ident_val) = present_identifiers[0];
    let Some(raw_ident_str) = ident_val.as_str() else {
        return Err(PlatformError::BadData(
            "Email, phone, Slack workspace name, Microsoft Teams workspace name or webhook URL must be text."
                .to_string(),
        ));
    };
    let trimmed_ident = raw_ident_str.trim().to_string();
    if trimmed_ident.is_empty() {
        return Err(PlatformError::BadData(
            "Email, phone, Slack workspace name, Microsoft Teams workspace name or webhook URL is required to manage your subscription."
                .to_string(),
        ));
    }

    let mut email: Option<String> = None;
    let mut phone: Option<String> = None;
    let mut slack_ws: Option<String> = None;
    let mut teams_ws: Option<String> = None;
    let mut webhook: Option<String> = None;
    match ident_key {
        "subscriberEmail" => {
            if !is_valid_email(&trimmed_ident) {
                return Err(PlatformError::BadData("Invalid email address.".to_string()));
            }
            email = Some(trimmed_ident);
        }
        "subscriberPhone" => {
            if subscriber_phone(&trimmed_ident).is_none() {
                return Err(PlatformError::BadData("Invalid phone number.".to_string()));
            }
            phone = Some(trimmed_ident);
        }
        "slackWorkspaceName" => {
            slack_ws = Some(trimmed_ident);
        }
        "microsoftTeamsWorkspaceName" => {
            teams_ws = Some(trimmed_ident);
        }
        "subscriberWebhook" => {
            let parsed_url = reqwest::Url::parse(&trimmed_ident)
                .map_err(|_| PlatformError::BadData("Invalid webhook URL.".to_string()))?;
            if !matches!(parsed_url.scheme(), "http" | "https") {
                return Err(PlatformError::BadData("Invalid webhook URL.".to_string()));
            }
            webhook = Some(trimmed_ident);
        }
        _ => {}
    }

    // Rate-limit BEFORE looking up subscriptions so rate limits never reveal
    // whether an address/contact is subscribed (`PublicMessageRateLimit`).
    let rate_limit_contact = if let Some(addr) = email.as_deref() {
        SubscriberRateLimitContact::for_email(addr)?
    } else if let Some(num) = phone.as_deref() {
        SubscriberRateLimitContact::for_phone(num)
    } else if let Some(ws) = slack_ws.as_deref() {
        SubscriberRateLimitContact::for_workspace(SubscriberRateLimitChannel::Slack, &page.id, ws)
    } else if let Some(ws) = teams_ws.as_deref() {
        SubscriberRateLimitContact::for_workspace(
            SubscriberRateLimitChannel::MicrosoftTeams,
            &page.id,
            ws,
        )
    } else {
        SubscriberRateLimitContact::for_webhook(
            SubscriberRateLimitChannel::Webhook,
            webhook.as_deref().unwrap_or_default(),
        )
    };
    let _ = enforce_subscriber_rate_limit(
        &state,
        SubscriberMessageKind::ManageLink,
        headers.client_ip(),
        &rate_limit_contact,
    )
    .await?;

    // Include unsubscribed rows (so visitors can manage/resubscribe), sort oldest-first,
    // and cap to 1 for single-contact channels (email/phone/webhook) or 20 for Slack/Teams
    // workspace names (`StatusPageAPI.ts:4706-4725`, `A4-T3-20`).
    let mut subscribers = state
        .store
        .list_subscribers_with(&page.id, ident_key, raw_ident_str)
        .await?;
    subscribers.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.record.id.cmp(&b.record.id))
    });
    let max_matches = if email.is_some() || phone.is_some() || webhook.is_some() {
        1
    } else {
        MAX_SUBSCRIBERS_PER_MANAGE_REQUEST
    };
    let matched: Vec<StatusPageSubscriberFull> = subscribers
        .into_iter()
        .filter(|sub| {
            if let Some(ref e) = email {
                sub.record
                    .subscriber_email
                    .as_deref()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case(e))
            } else if let Some(ref p) = phone {
                is_same_phone(sub.subscriber_phone.as_deref(), p)
            } else if let Some(ref s) = slack_ws {
                sub.slack_workspace_name
                    .as_deref()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case(s))
            } else if let Some(ref t) = teams_ws {
                sub.microsoft_teams_workspace_name
                    .as_deref()
                    .is_some_and(|v| v.trim().eq_ignore_ascii_case(t))
            } else if let Some(ref w) = webhook {
                sub.subscriber_webhook
                    .as_deref()
                    .is_some_and(|v| v.trim() == w)
            } else {
                false
            }
        })
        .take(max_matches)
        .collect();

    let base_url = resolve_status_page_base_url(&state, &policy, &page.id);
    let logo_url = resolve_status_page_logo_url(&state, &policy);
    // The messages answer the visitor's request: in the language they read the page in (its
    // Accept-Language), else in each subscriber's own, else the page's.
    let request_language = reader_language_of(&headers);
    for sub in matched {
        if let Some((channel, dest)) = destination_of_subscriber(&sub) {
            let manage_url =
                build_manage_url(&base_url, &sub.record.id, &sub.record.unsubscribe_token);
            let unsub_url =
                build_unsubscribe_url(&base_url, &sub.record.id, &sub.record.unsubscribe_token);
            state
                .subscriber_notifier
                .send_subscriber_message(SubscriberNotificationMessage {
                    kind: SubscriberNotificationKind::ManageSubscriptionLink,
                    project_id: sub.record.project_id.clone(),
                    status_page_id: sub.record.status_page_id.clone(),
                    subscriber_id: sub.record.id.clone(),
                    page_title: policy.page_title.clone(),
                    channel: channel.to_string(),
                    destination: dest,
                    action_url: manage_url,
                    unsubscribe_url: unsub_url,
                    language: Some(
                        request_language
                            .unwrap_or_else(|| {
                                subscriber_language(
                                    sub.language.as_deref(),
                                    policy.default_language.as_deref(),
                                )
                            })
                            .to_string(),
                    ),
                    status_page_url: base_url.clone(),
                    logo_url: logo_url.clone(),
                    is_public_status_page: policy.is_public_status_page,
                    smtp_config_id: policy.smtp_config_id.clone(),
                    call_sms_config_id: policy.call_sms_config_id.clone(),
                    footer_text: policy.custom_footer_text.clone(),
                    template: page_message_template(
                        &state,
                        &policy,
                        SubscriberNotificationKind::ManageSubscriptionLink,
                        channel,
                    )
                    .await,
                    is_added_by_team: sub.is_added_by_team,
                })
                .await;
        }
    }

    let label = email
        .or(phone)
        .or(slack_ws)
        .or(teams_ws)
        .or(webhook)
        .unwrap_or_default();
    Ok(Json(json!({
        "status": "ok",
        "message": format!("If {label} is subscribed, a management link has been emailed.")
    })))
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct ConfirmSubscriptionQuery {
    #[serde(rename = "verification-token")]
    pub verification_token: Option<String>,
}

/// `GET /status-page/confirm-subscription/{statusPageSubscriberId}`: verifies
/// confirmation token (constant-time) and 24h expiry, marks confirmed, sends
/// welcome message once, and emits hooks. A subscription that was cancelled stays cancelled,
/// and the answer says so.
pub(crate) async fn confirm_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    Path(subscriber_id): Path<String>,
    Query(query): Query<ConfirmSubscriptionQuery>,
) -> Result<Json<Value>, PlatformError> {
    let mut sub = state
        .store
        .get_subscriber_full(&subscriber_id)
        .await?
        .ok_or_else(|| PlatformError::NotFound(CONFIRMATION_NOT_FOUND_MESSAGE.to_string()))?;

    // Only with the code its email carries: a subscription that keeps none is confirmed by
    // nobody who knows its ID.
    let presented = query.verification_token.as_deref().unwrap_or_default();
    let code = sub
        .subscription_confirmation_token
        .clone()
        .unwrap_or_default();
    let not_found = || PlatformError::NotFound(CONFIRMATION_NOT_FOUND_MESSAGE.to_string());
    if !confirmation_code_matches(&code, presented) {
        // Nobody who has the link sends a wrong code, so the first wrong one ends a code that
        // could be guessed.
        if !sub.record.is_confirmed && !presented.is_empty() && is_short_confirmation_code(&code) {
            state
                .store
                .give_up_confirmation_code(&sub.record.id, &code)
                .await?;
        }
        return Err(not_found());
    }
    let cancelled = || PlatformError::Conflict(SUBSCRIPTION_CANCELLED_MESSAGE.to_string());
    if sub.record.is_unsubscribed {
        return Err(cancelled());
    }
    if !sub.record.is_confirmed {
        if let Some(created_at) = sub.created_at {
            if created_at + Duration::hours(CONFIRMATION_LINK_TTL_HOURS) <= state.config.now() {
                return Err(PlatformError::BadData(
                    CONFIRMATION_LINK_EXPIRED_MESSAGE.to_string(),
                ));
            }
        }
    }

    let was_confirmed = sub.record.is_confirmed;
    let unconfirmed = sub.clone();
    if !was_confirmed
        && !state
            .store
            .confirm_subscriber(&sub.record.id, &code)
            .await?
    {
        // Another opening of the link was first; or it was cancelled, or a wrong code tried, and
        // then it confirms nothing.
        let now = state.store.get_subscriber_full(&subscriber_id).await?;
        let now = now.ok_or_else(not_found)?.record;
        if now.is_unsubscribed {
            return Err(cancelled());
        }
        if !now.is_confirmed {
            return Err(not_found());
        }
    } else if !was_confirmed {
        sub.record.is_confirmed = true;
        if sub.send_you_have_subscribed_message {
            let policy = state
                .store
                .get_status_page_subscriber_policy(&sub.record.status_page_id)
                .await?
                .unwrap_or_default();
            if let Some((channel, dest)) = destination_of_subscriber(&sub) {
                let base_url =
                    resolve_status_page_base_url(&state, &policy, &sub.record.status_page_id);
                let logo_url = resolve_status_page_logo_url(&state, &policy);
                let manage_url =
                    build_manage_url(&base_url, &sub.record.id, &sub.record.unsubscribe_token);
                let unsub_url =
                    build_unsubscribe_url(&base_url, &sub.record.id, &sub.record.unsubscribe_token);
                state
                    .subscriber_notifier
                    .send_subscriber_message(SubscriberNotificationMessage {
                        kind: SubscriberNotificationKind::Subscribed,
                        project_id: sub.record.project_id.clone(),
                        status_page_id: sub.record.status_page_id.clone(),
                        subscriber_id: sub.record.id.clone(),
                        page_title: policy.page_title.clone(),
                        channel: channel.to_string(),
                        destination: dest,
                        action_url: manage_url,
                        unsubscribe_url: unsub_url,
                        language: Some(
                            subscriber_language(
                                sub.language.as_deref(),
                                policy.default_language.as_deref(),
                            )
                            .to_string(),
                        ),
                        status_page_url: base_url,
                        logo_url,
                        is_public_status_page: policy.is_public_status_page,
                        smtp_config_id: policy.smtp_config_id.clone(),
                        call_sms_config_id: policy.call_sms_config_id.clone(),
                        footer_text: policy.custom_footer_text.clone(),
                        template: page_message_template(
                            &state,
                            &policy,
                            SubscriberNotificationKind::Subscribed,
                            channel,
                        )
                        .await,
                        is_added_by_team: sub.is_added_by_team,
                    })
                    .await;
            }
        }

        let mut fields = Map::new();
        fields.insert("isSubscriptionConfirmed".to_string(), json!(true));
        emit_subscriber_hooks(
            &state,
            SubscriberHookEvent {
                workflow_trigger: "on-update",
                realtime_event_type: "update",
                subscriber_id: &sub.record.id,
                project_id: &sub.record.project_id,
                status_page_id: &sub.record.status_page_id,
                fields,
                before: Some(&unconfirmed),
                after: &sub,
            },
        )
        .await;
    }

    Ok(Json(json!({
        "confirmed": true,
        "subscriberId": sub.record.id,
    })))
}

/// Looks up a subscriber by `(status_page_id, subscriber_id)` and checks `token`
/// in constant time (lowercased `/^[0-9a-f]{64}$/`), always taking the same
/// comparison path even for malformed or missing records (`findSubscriberByLink`).
pub(super) async fn find_subscriber_by_link(
    state: &PlatformDomainState,
    status_page_id: &str,
    subscriber_id: &str,
    token: &str,
) -> Result<Option<StatusPageSubscriberFull>, PlatformError> {
    let sub = state.store.get_subscriber_full(subscriber_id).await?;
    let on_page = sub
        .as_ref()
        .filter(|s| s.record.status_page_id.eq_ignore_ascii_case(status_page_id));
    let stored = on_page.map(|s| s.record.unsubscribe_token.as_str());
    let matches = unsubscribe_token_matches(stored, token);
    if matches {
        Ok(on_page.cloned())
    } else {
        Ok(None)
    }
}

/// Verifies subscriber link token (`verify_subscriber_token`) enforcing lowercase
/// `/^[0-9a-f]{64}$/` constant-time matching.
pub(crate) async fn verify_subscriber_token(
    state: &PlatformDomainState,
    status_page_id: &str,
    subscriber_id: &str,
    token: &str,
) -> Result<StatusPageSubscriberRecord, PlatformError> {
    let sub = find_subscriber_by_link(state, status_page_id, subscriber_id, token)
        .await?
        .ok_or_else(|| PlatformError::BadData(LINK_NOT_VALID.to_string()))?;
    Ok(sub.record)
}

/// `GET /status-page/unsubscribe/{statusPageId}/{subscriberId}/{token}`:
/// READ-ONLY (`getUnsubscribeLinkDetails`). Mail scanners and link previewers
/// fetch links; GET NEVER mutates subscriber state!
pub(crate) async fn get_unsubscribe_link_details(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    // Run constant-time lookup even for non-UUID inputs when store supports it.
    let sub = if is_uuid(&status_page_id) && is_uuid(&subscriber_id) {
        find_subscriber_by_link(&state, &status_page_id, &subscriber_id, &token).await?
    } else {
        let _ = unsubscribe_token_matches(None, &token);
        None
    };

    let Some(sub) = sub else {
        return Ok(no_store_json(
            StatusCode::OK,
            &json!({ "state": "Invalid" }),
        ));
    };

    let state_label = if sub.record.is_unsubscribed {
        "Unsubscribed"
    } else {
        "Subscribed"
    };
    let mut payload = Map::new();
    payload.insert("state".to_string(), json!(state_label));
    if let Some((channel, contact)) = describe_subscriber_contact(&sub, true) {
        payload.insert("channel".to_string(), json!(channel));
        payload.insert("contact".to_string(), json!(contact));
    }
    payload.insert(
        "wasAddedByTeam".to_string(),
        json!(sub.is_added_by_team || sub.created_by_user_id.is_some()),
    );
    Ok(no_store_json(StatusCode::OK, &Value::Object(payload)))
}

/// Executes atomic single-statement idempotent unsubscribe and fires audit,
/// workflow (`on-update`), realtime (`update`), and team notice ONLY when the
/// row actually transitioned from subscribed to unsubscribed.
pub(super) async fn perform_atomic_unsubscribe(
    state: &PlatformDomainState,
    sub: &StatusPageSubscriberFull,
    source: &str,
) -> Result<Option<DateTime<Utc>>, PlatformError> {
    let now = state.config.now();
    let Some(outcome) = state
        .store
        .atomic_unsubscribe_subscriber(&sub.record.status_page_id, &sub.record.id, now)
        .await?
    else {
        return Ok(None);
    };

    let mut fields = Map::new();
    fields.insert("isUnsubscribed".to_string(), json!(true));
    fields.insert("unsubscribedAt".to_string(), json!(now.to_rfc3339()));
    let mut unsubscribed = sub.clone();
    unsubscribed.record.is_unsubscribed = true;
    emit_subscriber_hooks(
        state,
        SubscriberHookEvent {
            workflow_trigger: "on-update",
            realtime_event_type: "update",
            subscriber_id: &outcome.subscriber_id,
            project_id: &outcome.project_id,
            status_page_id: &outcome.status_page_id,
            fields,
            before: Some(sub),
            after: &unsubscribed,
        },
    )
    .await;

    // Tell the team, when it added this subscriber (`notifyTeamOfUnsubscribe`).
    if sub.is_added_by_team || sub.created_by_user_id.is_some() {
        notify_team_of_unsubscribe(state, sub, source, now).await;
    }

    Ok(Some(now))
}

/// What a link to manage a subscription answers when it is not, or no longer, valid
/// (`MANAGE_SUBSCRIPTION_LINK_NOT_VALID_MESSAGE`).
const LINK_NOT_VALID: &str = "This link to manage the subscription has expired or is not valid. To get a new one, use Manage Existing Subscription on the status page's Subscribe page.";

/// How long the team is told only once about one subscriber unsubscribing
/// (`StatusPageSubscriberUnsubscribeNotice.noticeWindowInHours`).
pub(super) const UNSUBSCRIBE_NOTICE_WINDOW: std::time::Duration =
    std::time::Duration::from_secs(24 * 60 * 60);

/// Where the time of each subscriber's last notice is kept, under Node's `GlobalCache` key
/// `{namespace}-{subscriber id}` (`StatusPageSubscriberUnsubscribeNotice.noticeCacheNamespace`).
pub(super) const UNSUBSCRIBE_NOTICE_CACHE_NAMESPACE: &str =
    "status-page-subscriber-unsubscribe-notice";

/// Tells the page's owners and the subscriber's creator, who are members of the project, that a
/// subscriber the team added unsubscribed itself, as Node's `notifyTeamOfUnsubscribe` did: once
/// in 24 hours for one subscriber, saying who it was, how and when it unsubscribed, who added it
/// and when, with a link to the page's subscribers on its channel.
pub(super) async fn notify_team_of_unsubscribe(
    state: &PlatformDomainState,
    sub: &StatusPageSubscriberFull,
    source: &str,
    unsubscribed_at: DateTime<Utc>,
) {
    let Some((channel, contact)) = describe_subscriber_contact(sub, false) else {
        return;
    };
    let page_id = &sub.record.status_page_id;
    let Ok(Some(status_page_name)) = state.store.find_status_page_name(page_id).await else {
        return;
    };
    // Only a teammate's create has a creator; an API key's or a workflow's does not.
    let added_by_name = match sub.created_by_user_id.as_deref() {
        Some(user_id) => state
            .store
            .find_user_name_or_email(user_id)
            .await
            .ok()
            .flatten(),
        None => None,
    };
    let recipients = match state
        .store
        .find_status_page_notice_recipients(page_id, sub.created_by_user_id.as_deref())
        .await
    {
        Ok(recipients) => recipients,
        Err(err) => {
            tracing::error!(
                error = %err,
                status_page_id = %page_id,
                "The team could not be told about a subscriber unsubscribing"
            );
            return;
        }
    };
    if recipients.is_empty() {
        return;
    }
    if !is_first_unsubscribe_notice_in_window(state, &sub.record.id).await {
        tracing::debug!(
            project_id = %sub.record.project_id,
            status_page_id = %page_id,
            "The team was told about subscriber {} unsubscribing within the last 24 hours; not telling it again.",
            sub.record.id
        );
        return;
    }
    let subscriber_list_url = subscriber_list_url(state, &sub.record.project_id, page_id, channel);
    state
        .subscriber_notifier
        .send_team_unsubscribe_notice(TeamUnsubscribeNotice {
            project_id: sub.record.project_id.clone(),
            status_page_id: page_id.clone(),
            subscriber_id: sub.record.id.clone(),
            status_page_name,
            channel: channel.to_string(),
            contact,
            source: source.to_string(),
            recipients,
            unsubscribed_at,
            added_by_name,
            added_at: sub.created_at,
            subscriber_list_url,
        })
        .await;
}

/// Whether this is the first notice about `subscriber_id` unsubscribing in 24 hours: marks it
/// told in the cache every replica shares (`GlobalCache.setStringIfNotExists`). A cache that
/// cannot be read tells the team, as Node did.
pub(super) async fn is_first_unsubscribe_notice_in_window(
    state: &PlatformDomainState,
    subscriber_id: &str,
) -> bool {
    let key = format!(
        "{UNSUBSCRIBE_NOTICE_CACHE_NAMESPACE}-{}",
        subscriber_id.to_lowercase()
    );
    let told_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    match state
        .workspace_lock_cache
        .set_if_absent(&key, told_at, UNSUBSCRIBE_NOTICE_WINDOW)
        .await
    {
        Ok(is_first) => is_first,
        Err(err) => {
            tracing::warn!(
                "Could not check when the team was last told about subscriber {subscriber_id} unsubscribing; telling it: {err}"
            );
            true
        }
    }
}

/// The status page's subscribers on `channel`, in the Dashboard
/// (`getStatusPageLinkInDashboard`, `getSubscriberListRoute`, `getSubscriberListQuery`): the
/// email tab, the one a bare address opens, has no `channel`.
pub(super) fn subscriber_list_url(
    state: &PlatformDomainState,
    project_id: &str,
    status_page_id: &str,
    channel: &str,
) -> String {
    let dashboard = ou_model_hooks::DashboardUrl::new(
        state.config.http_protocol.eq_ignore_ascii_case("https"),
        &state.config.host,
    );
    let list = dashboard.add_route(&format!(
        "/{project_id}/status-pages/{status_page_id}/subscribers"
    ));
    match subscriber_list_tab(channel) {
        Some(tab) => format!("{list}?channel={tab}"),
        None => list,
    }
}

/// What a channel's subscriber is called in the team's notice (`CHANNEL_NAMES`), by the channel
/// [`describe_subscriber_contact`] names.
pub(super) fn notice_channel_name(channel: &str) -> &'static str {
    match channel {
        "SMS" => "SMS subscriber",
        "Slack" => "Slack subscriber",
        "MicrosoftTeams" => "Microsoft Teams subscriber",
        "Webhook" => "webhook subscriber",
        _ => "email subscriber",
    }
}

/// The Dashboard's subscriber list tab a channel's subscribers are on, as its `channel` query
/// names it (`getStatusPageSubscriberChannelQuery`): none for email, the tab a bare address opens.
pub(super) fn subscriber_list_tab(channel: &str) -> Option<&'static str> {
    match channel {
        "SMS" => Some("sms"),
        "Slack" => Some("slack"),
        "MicrosoftTeams" => Some("microsoft-teams"),
        "Webhook" => Some("webhook"),
        _ => None,
    }
}

/// A time in the team's notice: in UTC, on a 24-hour clock (`formatDate`).
pub(super) fn notice_date(at: DateTime<Utc>) -> String {
    ou_workers::node_dates::server_date(at)
}

/// The team's email about a subscriber it added unsubscribing, as Node's
/// `StatusPageSubscriberUnsubscribeNotice.build` wrote it: its subject, and the HTML message of
/// the `SimpleMessage` email, every value in it escaped.
pub(super) fn team_unsubscribe_notice_email(notice: &TeamUnsubscribeNotice) -> (String, SafeHtml) {
    let channel_name = notice_channel_name(&notice.channel);
    let contact = js_trim(&notice.contact);
    let who = if contact.is_empty() {
        SafeHtml::new().text(&format!("A {channel_name}"))
    } else {
        SafeHtml::new()
            .text(&format!("The {channel_name} "))
            .lit("<strong>")
            .text(contact)
            .lit("</strong>")
    };
    let how = if notice.source == "unsubscribe-link" {
        "using the unsubscribe link in a notification"
    } else {
        "on the status page's Update Subscription page"
    };
    let added_by = notice
        .added_by_name
        .as_deref()
        .map(js_trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Someone on your team");
    let added_on = notice
        .added_at
        .map(|at| format!(" on {}", notice_date(at)))
        .unwrap_or_default();
    let at = notice_date(notice.unsubscribed_at);
    let message = SafeHtml::new()
        .lit("<p>")
        .push(&who)
        .lit(" unsubscribed from the status page <strong>")
        .text(&notice.status_page_name)
        .lit("</strong> ")
        .lit(how)
        .lit(", at ")
        .text(&at)
        .lit(". It will not receive this page's notifications any more.</p><p>")
        .text(added_by)
        .lit(" added this subscriber")
        .text(&added_on)
        .lit(". Anyone who reads a shared address, such as a mailing list, can unsubscribe it for everyone who reads it. If that is what happened, add it back or add the people who still need these notifications.</p><p>You are receiving this because you own this status page or added this subscriber. <a href=\"")
        .text(&notice.subscriber_list_url)
        .lit("\">View the status page's subscribers</a>.</p>");
    let subject = format!(
        "A subscriber your team added unsubscribed from {}",
        notice.status_page_name
    );
    (subject, message)
}

/// `POST /status-page/unsubscribe/{statusPageId}/{subscriberId}/{token}`:
/// atomic single-statement idempotent unsubscribe (`unsubscribeWithLink`).
pub(crate) async fn unsubscribe_with_link(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    let sub = find_subscriber_by_link(&state, &status_page_id, &subscriber_id, &token).await?;
    let Some(sub) = sub else {
        return Ok(no_store_json(
            StatusCode::OK,
            &json!({ "state": "Invalid", "unsubscribed": false }),
        ));
    };

    if !sub.record.is_unsubscribed {
        perform_atomic_unsubscribe(&state, &sub, "unsubscribe-link").await?;
    }

    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "state": "Unsubscribed",
            "unsubscribed": true,
            "subscriberId": sub.record.id,
        }),
    ))
}

/// `POST /status-page/get-subscription/{statusPageId}/{subscriberId}/{token}`.
pub(crate) async fn get_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    let sub = find_subscriber_by_link(&state, &status_page_id, &subscriber_id, &token)
        .await?
        .ok_or_else(|| PlatformError::BadData(LINK_NOT_VALID.to_string()))?;
    if let Some(policy) = state
        .store
        .get_status_page_subscriber_policy(&sub.record.status_page_id)
        .await?
    {
        assert_status_page_answers_subscribers(&policy)?;
    }
    let status_page_resources: Vec<Value> = sub
        .record
        .subscribed_resource_ids
        .iter()
        .map(|id| json!({ "_id": id }))
        .collect();
    Ok(no_store_json(
        StatusCode::OK,
        &json!({
            "_id": sub.record.id,
            "subscriberId": sub.record.id,
            "statusPageId": sub.record.status_page_id,
            "subscriberEmail": sub.record.subscriber_email,
            "subscriberPhone": sub.subscriber_phone,
            "slackWorkspaceName": sub.slack_workspace_name,
            "microsoftTeamsWorkspaceName": sub.microsoft_teams_workspace_name,
            "subscriberWebhook": sub.subscriber_webhook,
            "isConfirmed": sub.record.is_confirmed,
            "isSubscriptionConfirmed": sub.record.is_confirmed,
            "isUnsubscribed": sub.record.is_unsubscribed,
            "subscribedResourceIds": sub.record.subscribed_resource_ids,
            "statusPageResources": status_page_resources,
            "isSubscribedToAllResources": sub.is_subscribed_to_all_resources,
            "isSubscribedToAllEventTypes": sub.is_subscribed_to_all_event_types,
            "statusPageEventTypes": sub.status_page_event_types,
            "isSubscribedToReports": sub.is_subscribed_to_reports,
            "language": sub.language,
        }),
    ))
}

/// A cancelled subscription is turned on again only while no other subscription of its page holds
/// its contact (`checkContactsNotTakenWhenSubscribedAgain`).
async fn assert_may_subscribe_again(
    state: &PlatformDomainState,
    cancelled: &StatusPageSubscriberFull,
) -> Result<(), PlatformError> {
    let page_id = &cancelled.record.status_page_id;
    for contact in SubscriberContact::all_of(cancelled) {
        let subscribers = state
            .store
            .list_subscribers_with(page_id, contact.column(), contact.text())
            .await?;
        let others: Vec<&StatusPageSubscriberFull> = subscribers
            .iter()
            .filter(|sub| sub.record.id != cancelled.record.id && contact.matches_existing(sub))
            .collect();
        contact.assert_free(&others, state.config.now())?;
    }
    Ok(())
}

/// `PUT /status-page/update-subscription/{statusPageId}/{subscriberId}/{token}`.
pub(crate) async fn update_subscription(
    State(state): State<Arc<PlatformDomainState>>,
    headers: HeaderMap,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
    Json(raw_body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let body = unwrap_data_envelope(&raw_body);
    let mut sub = find_subscriber_by_link(&state, &status_page_id, &subscriber_id, &token)
        .await?
        .ok_or_else(|| PlatformError::BadData(LINK_NOT_VALID.to_string()))?;
    let policy = state
        .store
        .get_status_page_subscriber_policy(&sub.record.status_page_id)
        .await?;
    if let Some(ref policy) = policy {
        assert_status_page_answers_subscribers(policy)?;
    }

    let mut before = sub.clone();
    let mut updated_fields = Map::new();
    let mut recognized_field = false;
    let new_res_ids = if body.get("subscribedResourceIds").is_some() {
        recognized_field = true;
        Some(read_resource_ids(body, "subscribedResourceIds"))
    } else if body.get("statusPageResources").is_some() {
        recognized_field = true;
        Some(read_resource_ids(body, "statusPageResources"))
    } else {
        None
    };
    let wants_resource_change =
        new_res_ids.is_some() || body.get("isSubscribedToAllResources").is_some();
    let wants_event_type_change = body.get("statusPageEventTypes").is_some()
        || body.get("isSubscribedToAllEventTypes").is_some();
    let (allow_resources, allow_event_types) = if wants_resource_change || wants_event_type_change {
        read_subscriber_choice_flags(&state, &sub.record.status_page_id).await?
    } else {
        (true, true)
    };

    if let Some(ids) = new_res_ids {
        if allow_resources {
            let held = &sub.record.subscribed_resource_ids;
            check_resources_picked(&state, &sub.record.status_page_id, &ids, held).await?;
            // Told as an update of the record tells a list: by its relation's name, each of its
            // records once.
            let picked: BTreeSet<&String> = ids.iter().collect();
            let picked = picked.into_iter().map(|id| json!({ "_id": id }));
            updated_fields.insert("statusPageResources".to_string(), picked.collect());
            sub.record.subscribed_resource_ids = ids;
        }
    }
    if let Some(all_res) = body
        .get("isSubscribedToAllResources")
        .and_then(Value::as_bool)
    {
        recognized_field = true;
        if allow_resources {
            sub.is_subscribed_to_all_resources = all_res;
            updated_fields.insert("isSubscribedToAllResources".to_string(), json!(all_res));
        }
    }
    if let Some(all_ev) = body
        .get("isSubscribedToAllEventTypes")
        .and_then(Value::as_bool)
    {
        recognized_field = true;
        if allow_event_types {
            sub.is_subscribed_to_all_event_types = all_ev;
            updated_fields.insert("isSubscribedToAllEventTypes".to_string(), json!(all_ev));
        }
    }
    if body.get("statusPageEventTypes").is_some() {
        recognized_field = true;
        if allow_event_types {
            let evs = read_event_types(body, &sub.status_page_event_types)?;
            sub.status_page_event_types = evs.clone();
            updated_fields.insert("statusPageEventTypes".to_string(), json!(evs));
        }
    }
    // Everyone may stop the reports, and get them again, on every page: it is a choice of its own,
    // and not one of the event types a page may leave to its subscribers.
    if let Some(reports) = body.get("isSubscribedToReports").and_then(Value::as_bool) {
        recognized_field = true;
        sub.is_subscribed_to_reports = reports;
        updated_fields.insert("isSubscribedToReports".to_string(), json!(reports));
    }
    // The language the visitor reads the page in now, when the request names one OneUptime
    // writes in: what they read their notifications in from now on (`getLanguageToStore`).
    if body.get("language").is_some() {
        recognized_field = true;
    }
    let page_default = if reader_language_of(&headers).is_some() {
        policy.as_ref().and_then(|p| p.default_language.as_deref())
    } else {
        None
    };
    if let Some(lang) = language_of_request(&headers, body, page_default)? {
        sub.language = lang.clone();
        updated_fields.insert("language".to_string(), json!(lang));
    }

    let wants_unsub = body.get("isUnsubscribed").and_then(Value::as_bool);
    if wants_unsub.is_some() {
        recognized_field = true;
    }

    if !recognized_field {
        return Err(PlatformError::BadData(
            "No valid subscription fields were provided to update.".to_string(),
        ));
    }

    if wants_unsub == Some(true) && !sub.record.is_unsubscribed {
        let unsubscribed_at =
            perform_atomic_unsubscribe(&state, &sub, "manage-subscription").await?;
        sub.record.is_unsubscribed = true;
        // Told already, by itself.
        before.record.is_unsubscribed = true;
        if let Some(at) = unsubscribed_at {
            sub.unsubscribed_at = Some(at);
        }
    } else if let Some(unsub) = wants_unsub {
        if sub.record.is_unsubscribed && !unsub {
            if let Some(ref policy) = policy {
                assert_status_page_subscriber_page_open(policy)?;
            }
            assert_may_subscribe_again(&state, &sub).await?;
        }
        sub.record.is_unsubscribed = unsub;
        if !unsub {
            sub.unsubscribed_at = None;
        }
        updated_fields.insert("isUnsubscribed".to_string(), json!(unsub));
    }

    keep_changed_fields(&mut updated_fields, &before);
    if !updated_fields.is_empty() {
        let saved = sub.clone();
        state
            .store
            .update_subscriber(saved, &updated_fields)
            .await?;
        emit_subscriber_hooks(
            &state,
            SubscriberHookEvent {
                workflow_trigger: "on-update",
                realtime_event_type: "update",
                subscriber_id: &sub.record.id,
                project_id: &sub.record.project_id,
                status_page_id: &sub.record.status_page_id,
                fields: updated_fields,
                before: Some(&before),
                after: &sub,
            },
        )
        .await;
    }

    Ok(Json(json!({
        "updated": true,
        "subscriberId": sub.record.id,
        "subscribedResourceIds": sub.record.subscribed_resource_ids,
        "isUnsubscribed": sub.record.is_unsubscribed,
    })))
}
