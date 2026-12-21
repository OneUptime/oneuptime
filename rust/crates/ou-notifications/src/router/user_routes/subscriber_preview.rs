//! Status page subscriber notification preview and test-send routes.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::InteractionProps;
use ou_security::{
    SubscriberNotificationPreviewRateLimit, SubscriberNotificationTestSendRateLimit,
};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

use crate::email_service::{EmailSendOptions, OutgoingEmail};
use crate::email_templates::EmailEnvelope;
use crate::router::answers;
use crate::router::auth::{
    refuse_while_product_off, require_authenticated_project_member, ProjectRouteAccess,
    SUBSCRIBER_PREVIEW_PERMISSIONS, TEST_NOTIFICATION_PERMISSION_MESSAGE,
};
use crate::router::stores::PreviewStatusPageRecord;
use crate::router::NotificationRouterState;

use super::*;

const EVENT_TYPE_INCIDENT_CREATED: &str = "Subscriber Incident Created";
const EVENT_TYPE_INCIDENT_NOTE_CREATED: &str = "Subscriber Incident Note Created";

struct TemplateChoice {
    uses_custom_template: bool,
    reason: &'static str,
    custom_template_name: Option<String>,
}

/// Evaluates which template a status page uses and why (`SubscriberIncidentEmailBuilder.chooseTemplate`).
fn choose_template(page: &PreviewStatusPageRecord) -> TemplateChoice {
    let has_template = page.custom_template_name.is_some()
        || page.custom_template_body.is_some()
        || page.custom_template_subject.is_some();
    if !has_template {
        return TemplateChoice {
            uses_custom_template: false,
            reason: "NoCustomTemplate",
            custom_template_name: None,
        };
    }
    let body_empty = page
        .custom_template_body
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty();
    if body_empty {
        return TemplateChoice {
            uses_custom_template: false,
            reason: "CustomTemplateIsEmpty",
            custom_template_name: page.custom_template_name.clone(),
        };
    }
    if page.smtp_config_id.is_none() {
        return TemplateChoice {
            uses_custom_template: false,
            reason: "CustomTemplateNeedsCustomSmtp",
            custom_template_name: page.custom_template_name.clone(),
        };
    }
    TemplateChoice {
        uses_custom_template: true,
        reason: "CustomTemplate",
        custom_template_name: page.custom_template_name.clone(),
    }
}

/// Substitutes common incident/status-page placeholders in a custom template string.
fn render_custom_template_text(
    template: &str,
    status_page_name: &str,
    title: &str,
    body_text: &str,
    escape_html: bool,
) -> String {
    let val = |s: &str| {
        if escape_html {
            ou_markdown::escape::safe_html_escape(s)
        } else {
            s.to_owned()
        }
    };
    template
        .replace("{{statusPageName}}", &val(status_page_name))
        .replace("{{incidentTitle}}", &val(title))
        .replace("{{incidentDescription}}", &val(body_text))
        .replace("{{note}}", &val(body_text))
}

// ============================================================================
// Subscriber Notification Preview Routes (`/subscriber-notification-preview/*`)
// ============================================================================

#[derive(Debug, Clone)]
enum ParsedPreviewRequest {
    IncidentCreated {
        title: String,
        description: String,
        monitor_ids: Vec<String>,
        status_page_ids: Vec<String>,
        is_private: bool,
        notify_subscribers: bool,
    },
    IncidentPublicNoteCreated {
        incident_id: String,
        note: String,
    },
}

fn read_string_array(obj: &Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn parse_preview_request(body: &Value) -> Result<ParsedPreviewRequest, String> {
    let obj = body
        .as_object()
        .ok_or_else(|| "Request body must be a JSON object.".to_owned())?;
    let event = obj.get("event").and_then(Value::as_str).unwrap_or("");
    match event {
        "IncidentCreated" => {
            let inc = obj
                .get("incident")
                .and_then(Value::as_object)
                .ok_or_else(|| "incident is required for IncidentCreated preview.".to_owned())?;
            let title = inc
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if title.len() > PREVIEW_MAX_TITLE_LENGTH {
                return Err(format!(
                    "Incident title must be at most {PREVIEW_MAX_TITLE_LENGTH} characters."
                ));
            }
            let description = inc
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if description.len() > PREVIEW_MAX_TEXT_LENGTH {
                return Err(format!(
                    "Incident description must be at most {PREVIEW_MAX_TEXT_LENGTH} characters."
                ));
            }
            if let Some(cf) = inc.get("customFields").and_then(Value::as_object) {
                if cf.len() > PREVIEW_MAX_CUSTOM_FIELD_COUNT {
                    return Err(format!(
                        "At most {PREVIEW_MAX_CUSTOM_FIELD_COUNT} custom fields are supported."
                    ));
                }
            }
            Ok(ParsedPreviewRequest::IncidentCreated {
                title,
                description,
                monitor_ids: read_string_array(inc, "monitorIds"),
                status_page_ids: read_string_array(inc, "statusPageIds"),
                is_private: inc
                    .get("isPrivate")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                notify_subscribers: inc
                    .get("shouldStatusPageSubscribersBeNotifiedOnIncidentCreated")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            })
        }
        "IncidentPublicNoteCreated" => {
            let incident_id = obj
                .get("incidentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "incidentId is required.".to_owned())?
                .to_owned();
            if Uuid::try_parse(&incident_id).is_err() {
                return Err("incidentId is not a valid UUID.".to_owned());
            }
            let note = obj
                .get("note")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if note.len() > PREVIEW_MAX_TEXT_LENGTH {
                return Err(format!(
                    "Note must be at most {PREVIEW_MAX_TEXT_LENGTH} characters."
                ));
            }
            Ok(ParsedPreviewRequest::IncidentPublicNoteCreated { incident_id, note })
        }
        _ => Err("event must be IncidentCreated or IncidentPublicNoteCreated.".to_owned()),
    }
}

struct RenderedPreviewPage {
    status_page_id: String,
    name: String,
    smtp_config_id: Option<String>,
    subject: String,
    html: String,
    template_choice: TemplateChoice,
    email_subscribers: u64,
    sms_subscribers: u64,
    webhook_subscribers: u64,
    slack_subscribers: u64,
    microsoft_teams_subscribers: u64,
}

struct PreviewBuildOutcome {
    event: &'static str,
    nothing_sent_reason: Option<&'static str>,
    pages: Vec<RenderedPreviewPage>,
    hidden_status_page_count: u64,
}

async fn build_subscriber_preview(
    state: &NotificationRouterState,
    project_id: &str,
    caller_props: &InteractionProps,
    parsed: &ParsedPreviewRequest,
    only_status_page_id: Option<&str>,
) -> Result<PreviewBuildOutcome, (ExceptionCode, String)> {
    let (
        event_name,
        template_event_type,
        title,
        body_md,
        monitor_ids,
        status_page_ids,
        draft_reason,
    ) = match parsed {
        ParsedPreviewRequest::IncidentCreated {
            title,
            description,
            monitor_ids,
            status_page_ids,
            is_private,
            notify_subscribers,
        } => {
            let reason = if *is_private {
                Some("PrivateIncident")
            } else if !*notify_subscribers {
                Some("NotifyOff")
            } else if monitor_ids.is_empty() && status_page_ids.is_empty() {
                Some("NoMonitors")
            } else {
                None
            };
            (
                "IncidentCreated",
                EVENT_TYPE_INCIDENT_CREATED,
                if title.is_empty() {
                    "New Incident".to_owned()
                } else {
                    title.clone()
                },
                description.clone(),
                monitor_ids.clone(),
                status_page_ids.clone(),
                reason,
            )
        }
        ParsedPreviewRequest::IncidentPublicNoteCreated { incident_id, note } => {
            let Some(store) = &state.data_store else {
                return Err((
                    ExceptionCode::NotFoundException,
                    "Incident not found.".to_owned(),
                ));
            };
            let inc = store
                .find_preview_incident(project_id, incident_id, caller_props)
                .await
                .map_err(|e| (ExceptionCode::ServerException, e.to_string()))?
                .ok_or_else(|| {
                    (
                        ExceptionCode::NotFoundException,
                        "Incident not found.".to_owned(),
                    )
                })?;
            let reason = if inc.is_private {
                Some("PrivateIncident")
            } else if !inc.is_visible_on_status_page {
                Some("HiddenFromStatusPages")
            } else if inc.monitor_ids.is_empty() && inc.status_page_ids.is_empty() {
                Some("NoMonitors")
            } else {
                None
            };
            (
                "IncidentPublicNoteCreated",
                EVENT_TYPE_INCIDENT_NOTE_CREATED,
                inc.title,
                note.clone(),
                inc.monitor_ids,
                inc.status_page_ids,
                reason,
            )
        }
    };

    if let Some(reason) = draft_reason {
        return Ok(PreviewBuildOutcome {
            event: event_name,
            nothing_sent_reason: Some(reason),
            pages: Vec::new(),
            hidden_status_page_count: 0,
        });
    }

    let pages_result = match &state.data_store {
        Some(store) => store
            .list_preview_status_pages(
                project_id,
                &monitor_ids,
                &status_page_ids,
                template_event_type,
                caller_props,
            )
            .await
            .map_err(|e| (ExceptionCode::ServerException, e.to_string()))?,
        None => Default::default(),
    };

    let notifying_pages: Vec<_> = pages_result
        .readable_pages
        .into_iter()
        .filter(|p| p.show_incidents_on_status_page && p.send_subscriber_notifications)
        .collect();

    if notifying_pages.is_empty() && pages_result.hidden_notifying_page_count == 0 {
        let reason = if pages_result.any_page_shows_incidents {
            "NotificationsOff"
        } else {
            "NoStatusPages"
        };
        return Ok(PreviewBuildOutcome {
            event: event_name,
            nothing_sent_reason: Some(reason),
            pages: Vec::new(),
            hidden_status_page_count: 0,
        });
    }

    let mut rendered_pages = Vec::new();
    let rendered_md = ou_markdown::render_email_markdown(&body_md);
    for page in notifying_pages {
        if let Some(only) = only_status_page_id {
            if !page.status_page_id.eq_ignore_ascii_case(only) {
                continue;
            }
        }
        let template_choice = choose_template(&page);
        let default_subject = if event_name == "IncidentCreated" {
            format!("[{}] New Incident: {}", page.name, title)
        } else {
            format!("[{}] Update on Incident: {}", page.name, title)
        };
        let (subject, html) = if template_choice.uses_custom_template {
            let subject = page
                .custom_template_subject
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|tpl| render_custom_template_text(tpl, &page.name, &title, &body_md, false))
                .unwrap_or(default_subject);
            let body_tpl = page.custom_template_body.as_deref().unwrap_or_default();
            let html = render_custom_template_text(body_tpl, &page.name, &title, &body_md, true);
            (subject, html)
        } else {
            let html = format!(
                "<h2>{}</h2><h3>{}</h3><div>{}</div>",
                ou_markdown::escape::safe_html_escape(&page.name),
                ou_markdown::escape::safe_html_escape(&title),
                rendered_md
            );
            (default_subject, html)
        };
        rendered_pages.push(RenderedPreviewPage {
            status_page_id: page.status_page_id,
            name: page.name,
            smtp_config_id: page.smtp_config_id,
            subject,
            html,
            template_choice,
            email_subscribers: page.email_subscribers,
            sms_subscribers: page.sms_subscribers,
            webhook_subscribers: page.webhook_subscribers,
            slack_subscribers: page.slack_subscribers,
            microsoft_teams_subscribers: page.microsoft_teams_subscribers,
        });
    }

    Ok(PreviewBuildOutcome {
        event: event_name,
        nothing_sent_reason: None,
        pages: rendered_pages,
        hidden_status_page_count: pages_result.hidden_notifying_page_count,
    })
}

/// `POST /subscriber-notification-preview/preview` (`SubscriberNotificationPreview.ts`).
pub(crate) async fn handle_subscriber_preview(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let access = ProjectRouteAccess {
        required_permission_groups: &[],
        record_scoped_permission_groups: &[SUBSCRIBER_PREVIEW_PERMISSIONS],
        require_write: false,
        require_human_user: false,
        permission_refusal: "You do not have permission to preview subscriber notifications.",
    };
    let caller = match require_authenticated_project_member(
        &state,
        &headers,
        body.as_object(),
        &access,
        &request_id,
    )
    .await
    {
        Ok(c) => c,
        Err(refusal) => return refusal,
    };
    // A preview renders an email per page: bounded per person
    // (`SubscriberNotificationPreviewRateLimit`).
    let limit = SubscriberNotificationPreviewRateLimit::new(Arc::clone(
        &state.verification_rate_limit_store,
    ));
    if let Some(refusal) = limit.enforce(Some(&caller.user_id)).await {
        return refusal;
    }

    let parsed = match parse_preview_request(&body) {
        Ok(p) => p,
        Err(msg) => {
            return answers::exception_answer(ExceptionCode::BadDataException, &msg, &request_id);
        }
    };

    let outcome =
        match build_subscriber_preview(&state, &caller.project_id, &caller.props, &parsed, None)
            .await
        {
            Ok(o) => o,
            Err((code, msg)) => return answers::exception_answer(code, &msg, &request_id),
        };

    let mut total_email = 0u64;
    let mut total_sms = 0u64;
    let mut total_webhook = 0u64;
    let mut total_slack = 0u64;
    let mut total_teams = 0u64;

    let pages_json: Vec<Value> = outcome
        .pages
        .iter()
        .map(|p| {
            total_email += p.email_subscribers;
            total_sms += p.sms_subscribers;
            total_webhook += p.webhook_subscribers;
            total_slack += p.slack_subscribers;
            total_teams += p.microsoft_teams_subscribers;
            json!({
                "statusPageId": p.status_page_id,
                "name": p.name,
                "subscriberCounts": {
                    "email": p.email_subscribers,
                    "sms": p.sms_subscribers,
                    "webhook": p.webhook_subscribers,
                    "slack": p.slack_subscribers,
                    "microsoftTeams": p.microsoft_teams_subscribers,
                },
                "subject": p.subject,
                "html": p.html,
                "templateChoice": {
                    "usesCustomTemplate": p.template_choice.uses_custom_template,
                    "reason": p.template_choice.reason,
                    "customTemplateName": p.template_choice.custom_template_name,
                },
            })
        })
        .collect();

    let payload = json!({
        "event": outcome.event,
        "nothingSentReason": outcome.nothing_sent_reason,
        "statusPages": pages_json,
        "audience": {
            "totalCounts": {
                "email": total_email,
                "sms": total_sms,
                "webhook": total_webhook,
                "slack": total_slack,
                "microsoftTeams": total_teams,
            },
            "hiddenStatusPageCount": outcome.hidden_status_page_count,
        },
    });

    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store, no-cache, must-revalidate")],
        Json(payload),
    )
        .into_response()
}

/// `POST /subscriber-notification-preview/send-test` (`SubscriberNotificationPreview.ts`).
/// Sends one status page's preview email strictly to the signed-in caller's own verified
/// account email address (never to a caller-supplied destination).
pub(crate) async fn handle_subscriber_preview_send_test(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let access = ProjectRouteAccess {
        required_permission_groups: &[],
        record_scoped_permission_groups: &[SUBSCRIBER_PREVIEW_PERMISSIONS],
        require_write: true,
        require_human_user: true,
        permission_refusal: TEST_NOTIFICATION_PERMISSION_MESSAGE,
    };
    let caller = match require_authenticated_project_member(
        &state,
        &headers,
        body.as_object(),
        &access,
        &request_id,
    )
    .await
    {
        Ok(c) => c,
        Err(refusal) => return refusal,
    };
    if let Err(refusal) =
        refuse_while_product_off(&state, ProductKey::StatusPages, &request_id).await
    {
        return refusal;
    }
    // Test emails a person sends themselves, bounded per person
    // (`SubscriberNotificationTestSendRateLimit`).
    let limit = SubscriberNotificationTestSendRateLimit::new(Arc::clone(
        &state.verification_rate_limit_store,
    ));
    if let Some(refusal) = limit.enforce(Some(&caller.user_id)).await {
        return refusal;
    }

    let Some(status_page_id) = read_str_field(&body, &["statusPageId", "status_page_id"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "statusPageId is required.",
            &request_id,
        );
    };
    if Uuid::try_parse(status_page_id).is_err() {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "statusPageId is not a valid UUID.",
            &request_id,
        );
    }

    let parsed = match parse_preview_request(&body) {
        Ok(p) => p,
        Err(msg) => {
            return answers::exception_answer(ExceptionCode::BadDataException, &msg, &request_id);
        }
    };

    let Some(store) = &state.data_store else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Your account has no email address to send a test email to.",
            &request_id,
        );
    };
    let user = match store.find_user_contact(&caller.user_id).await {
        Ok(Some(u)) => u,
        Ok(None) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "Your account has no email address to send a test email to.",
                &request_id,
            );
        }
        Err(err) => {
            tracing::error!(
                "Failed to load user {} for subscriber preview test: {err}",
                caller.user_id
            );
            return answers::unexplained_answer(&request_id);
        }
    };
    let Some(caller_email) = user.email.filter(|e| !e.trim().is_empty()) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Your account has no email address to send a test email to.",
            &request_id,
        );
    };
    if !user.is_email_verified {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Verify your account email address before sending a test email.",
            &request_id,
        );
    }

    let outcome = match build_subscriber_preview(
        &state,
        &caller.project_id,
        &caller.props,
        &parsed,
        Some(status_page_id),
    )
    .await
    {
        Ok(o) => o,
        Err((code, msg)) => return answers::exception_answer(code, &msg, &request_id),
    };

    let Some(page) = outcome.pages.into_iter().next() else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Nothing would be sent to that status page.",
            &request_id,
        );
    };

    let Some(mail_service) = &state.mail_service else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "The mail service is not set up.",
            &request_id,
        );
    };

    let email_server = match page.smtp_config_id.as_deref() {
        Some(id) => mail_service
            .project_smtp_config_server(id)
            .await
            .ok()
            .flatten(),
        None => None,
    };

    let outgoing = OutgoingEmail {
        to_email: caller_email.clone(),
        envelope: EmailEnvelope {
            subject: format!("{PREVIEW_TEST_SUBJECT_PREFIX}{}", page.subject),
            is_subject_literal: true,
            template_type: None,
            vars: Map::new(),
            body: Some(page.html),
            language: None,
        },
        ..OutgoingEmail::default()
    };

    match mail_service
        .send(
            &outgoing,
            &EmailSendOptions {
                email_server,
                project_id: Some(caller.project_id),
                timeout: Some(std::time::Duration::from_secs(10)),
                ..EmailSendOptions::default()
            },
        )
        .await
    {
        Ok(()) => (StatusCode::OK, Json(json!({ "sentTo": caller_email }))).into_response(),
        Err(err) => {
            if let Some(code) = err.exception_code() {
                answers::exception_answer(code, &err.to_string(), &request_id)
            } else {
                tracing::error!("Failed to send subscriber preview test email: {err}");
                answers::unexplained_answer(&request_id)
            }
        }
    }
}
