//! Status page subscriber notification preview and test-send routes.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::InteractionProps;
use ou_security::{
    SubscriberNotificationPreviewRateLimit, SubscriberNotificationTestSendRateLimit,
};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

use crate::email_color;
use crate::email_preheader;
use crate::email_service::{EmailSendOptions, OutgoingEmail};
use crate::email_templates::{
    render_email, EmailEnvelope, EmailHelpers, EmailPartials, EmailRenderSettings,
};
use crate::handlebars::{
    render as render_handlebars, render_plain_text, HandlebarsError, HelperCall, Helpers, JsValue,
    Template,
};
use crate::router::answers;
use crate::router::auth::{
    refuse_while_product_off, require_authenticated_project_member, ProjectRouteAccess,
    SUBSCRIBER_PREVIEW_PERMISSIONS, TEST_NOTIFICATION_PERMISSION_MESSAGE,
};
use crate::router::stores::{PreviewCustomFieldDef, PreviewStatusPageRecord};
use crate::router::NotificationRouterState;

use super::*;

const EVENT_TYPE_INCIDENT_CREATED: &str = "Subscriber Incident Created";
const EVENT_TYPE_INCIDENT_NOTE_CREATED: &str = "Subscriber Incident Note Created";
const DEFAULT_TEMPLATE_INCIDENT_CREATED: &str = "SubscriberIncidentCreated.hbs";
const DEFAULT_TEMPLATE_INCIDENT_NOTE_CREATED: &str = "SubscriberIncidentNoteCreated.hbs";
const BLANK_TEMPLATE: &str = "BlankTemplate.hbs";
const DEFAULT_SUBSCRIBER_FOOTER_TEXT: &str =
    "You are receiving this email because you subscribed to status updates.";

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

/// Handlebars helper wrapper for custom email HTML bodies: returns trusted pre-rendered HTML
/// (`SafeString`) for Markdown/resource HTML variables while letting Handlebars HTML-escape
/// every plain-text variable (`{{incidentTitle}}`, `{{incidentSeverity}}`, `{{detailsUrl}}`,
/// `{{unsubscribeUrl}}`, `{{customFields.*}}`, `{{incident.customFields.*}}`).
struct CustomEmailBodyHelpers {
    safe_html: BTreeMap<&'static str, String>,
}

impl Helpers for CustomEmailBodyHelpers {
    fn has(&self, name: &str) -> bool {
        self.safe_html.contains_key(name) || EmailHelpers.has(name)
    }

    fn call<'a>(
        &self,
        name: &str,
        call: &HelperCall<'a, '_>,
    ) -> Result<JsValue<'a>, HandlebarsError> {
        if call.params().is_empty() {
            if let Some(html) = self.safe_html.get(name) {
                return Ok(JsValue::safe(html.clone()));
            }
        }
        EmailHelpers.call(name, call)
    }
}

fn format_custom_field_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "Yes" } else { "No" }.to_owned(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_owned(),
        Value::Array(arr) => arr
            .iter()
            .map(format_custom_field_value)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(map) => {
            if let Some(name) = map.get("name").and_then(Value::as_str) {
                name.trim().to_owned()
            } else {
                serde_json::to_string(value).unwrap_or_default()
            }
        }
    }
}

fn build_custom_field_maps(
    defs: &[PreviewCustomFieldDef],
    raw_values: Option<&Map<String, Value>>,
) -> (Map<String, Value>, Vec<Value>) {
    let mut by_key = Map::new();
    let mut default_rows = Vec::new();
    let mut matched_names = std::collections::HashSet::new();

    for def in defs {
        let raw_val = raw_values.and_then(|vals| {
            vals.get(&def.name)
                .or_else(|| def.variable_key.as_deref().and_then(|k| vals.get(k)))
        });
        let formatted = raw_val.map(format_custom_field_value).unwrap_or_default();
        if let Some(key) = def.variable_key.as_deref().filter(|k| !k.is_empty()) {
            by_key.insert(key.to_owned(), Value::String(formatted.clone()));
            matched_names.insert(key.to_owned());
        }
        matched_names.insert(def.name.clone());
        if def.include_in_subscriber_notifications && !formatted.is_empty() {
            default_rows.push(json!({
                "title": def.name,
                "plainText": formatted,
            }));
        }
    }

    // Preserve any ad-hoc / draft custom field keys passed directly in the request body so
    // `{{customFields.<key>}}` and `{{incident.customFields.<key>}}` resolve even before a
    // project custom field definition row exists.
    if let Some(vals) = raw_values {
        for (k, v) in vals {
            if !by_key.contains_key(k) {
                by_key.insert(k.clone(), Value::String(format_custom_field_value(v)));
            }
            if !matched_names.contains(k) {
                let formatted = format_custom_field_value(v);
                if !formatted.is_empty() && defs.is_empty() {
                    default_rows.push(json!({
                        "title": k,
                        "plainText": formatted,
                    }));
                }
            }
        }
    }

    (by_key, default_rows)
}

fn status_page_public_url(base_url: &str, page: &PreviewStatusPageRecord) -> String {
    if let Some(domain) = page
        .custom_domain
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
    {
        if domain.starts_with("http://") || domain.starts_with("https://") {
            return domain.trim_end_matches('/').to_owned();
        }
        let scheme = if base_url.starts_with("http://") {
            "http"
        } else {
            "https"
        };
        return format!("{scheme}://{}", domain.trim_end_matches('/'));
    }
    format!(
        "{}/status-page/{}",
        base_url.trim_end_matches('/'),
        page.status_page_id
    )
}

fn details_url_for_page(status_page_url: &str, incident_id: Option<&str>) -> String {
    match incident_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) if !status_page_url.is_empty() => {
            format!("{}/incidents/{id}", status_page_url.trim_end_matches('/'))
        }
        _ => status_page_url.to_owned(),
    }
}

fn unsubscribe_preview_url(status_page_url: &str) -> String {
    if status_page_url.is_empty() {
        String::new()
    } else {
        format!("{}/unsubscribe", status_page_url.trim_end_matches('/'))
    }
}

fn logo_url_for_page(base_url: &str, page: &PreviewStatusPageRecord) -> String {
    if page.logo_file_id.is_some() {
        format!(
            "{}/status-page-api/logo/{}",
            base_url.trim_end_matches('/'),
            page.status_page_id
        )
    } else {
        String::new()
    }
}

// ============================================================================
// Subscriber Notification Preview Routes (`/subscriber-notification-preview/*`)
// ============================================================================

#[derive(Debug, Clone)]
enum ParsedPreviewRequest {
    IncidentCreated {
        title: String,
        description: String,
        severity_id: Option<String>,
        monitor_ids: Vec<String>,
        status_page_ids: Vec<String>,
        label_ids: Vec<String>,
        custom_fields: Map<String, Value>,
        is_private: bool,
        notify_subscribers: bool,
    },
    IncidentPublicNoteCreated {
        incident_id: String,
        note: String,
        posted_at: Option<String>,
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
            let severity_id = match inc.get("incidentSeverityId") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.trim().is_empty() => None,
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if Uuid::try_parse(trimmed).is_err() {
                        return Err("incident.incidentSeverityId is not a valid UUID.".to_owned());
                    }
                    Some(trimmed.to_owned())
                }
                _ => return Err("incident.incidentSeverityId must be a UUID string.".to_owned()),
            };
            let custom_fields = match inc.get("customFields") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(cf)) => {
                    if cf.len() > PREVIEW_MAX_CUSTOM_FIELD_COUNT {
                        return Err(format!(
                            "At most {PREVIEW_MAX_CUSTOM_FIELD_COUNT} custom fields are supported."
                        ));
                    }
                    cf.clone()
                }
                _ => return Err("incident.customFields must be a JSON object.".to_owned()),
            };
            Ok(ParsedPreviewRequest::IncidentCreated {
                title,
                description,
                severity_id,
                monitor_ids: read_string_array(inc, "monitorIds"),
                status_page_ids: read_string_array(inc, "statusPageIds"),
                label_ids: read_string_array(inc, "labelIds"),
                custom_fields,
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
            let posted_at = obj
                .get("postedAt")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            Ok(ParsedPreviewRequest::IncidentPublicNoteCreated {
                incident_id,
                note,
                posted_at,
            })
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
    envelope: EmailEnvelope,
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

struct ResolvedPreviewIncident {
    event_name: &'static str,
    template_event_type: &'static str,
    default_hbs_template: &'static str,
    incident_id: Option<String>,
    title: String,
    body_md: String,
    monitor_ids: Vec<String>,
    status_page_ids: Vec<String>,
    severity_name: Option<String>,
    severity_color: Option<String>,
    state_name: Option<String>,
    state_color: Option<String>,
    label_names: Vec<String>,
    custom_field_defs: Vec<PreviewCustomFieldDef>,
    custom_field_values: Option<Map<String, Value>>,
    posted_at: Option<String>,
    draft_reason: Option<&'static str>,
}

async fn resolve_preview_incident(
    state: &NotificationRouterState,
    project_id: &str,
    caller_props: &InteractionProps,
    parsed: &ParsedPreviewRequest,
) -> Result<ResolvedPreviewIncident, (ExceptionCode, String)> {
    match parsed {
        ParsedPreviewRequest::IncidentCreated {
            title,
            description,
            severity_id,
            monitor_ids,
            status_page_ids,
            label_ids,
            custom_fields,
            is_private,
            notify_subscribers,
        } => {
            let draft_reason = if *is_private {
                Some("PrivateIncident")
            } else if !*notify_subscribers {
                Some("NotifyOff")
            } else if monitor_ids.is_empty() && status_page_ids.is_empty() {
                Some("NoMonitors")
            } else {
                None
            };
            let meta = match (&state.data_store, draft_reason) {
                (Some(store), None) => store
                    .load_preview_draft_metadata(project_id, severity_id.as_deref(), label_ids)
                    .await
                    .map_err(|e| (ExceptionCode::ServerException, e.to_string()))?,
                _ => Default::default(),
            };
            Ok(ResolvedPreviewIncident {
                event_name: "IncidentCreated",
                template_event_type: EVENT_TYPE_INCIDENT_CREATED,
                default_hbs_template: DEFAULT_TEMPLATE_INCIDENT_CREATED,
                incident_id: None,
                title: if title.is_empty() {
                    "New Incident".to_owned()
                } else {
                    title.clone()
                },
                body_md: description.clone(),
                monitor_ids: monitor_ids.clone(),
                status_page_ids: status_page_ids.clone(),
                severity_name: meta.severity_name,
                severity_color: meta.severity_color,
                state_name: None,
                state_color: None,
                label_names: meta.label_names,
                custom_field_defs: meta.custom_field_defs,
                custom_field_values: (!custom_fields.is_empty()).then(|| custom_fields.clone()),
                posted_at: None,
                draft_reason,
            })
        }
        ParsedPreviewRequest::IncidentPublicNoteCreated {
            incident_id,
            note,
            posted_at,
        } => {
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
            let draft_reason = if inc.is_private {
                Some("PrivateIncident")
            } else if !inc.is_visible_on_status_page {
                Some("HiddenFromStatusPages")
            } else if inc.monitor_ids.is_empty() && inc.status_page_ids.is_empty() {
                Some("NoMonitors")
            } else {
                None
            };
            let meta = if draft_reason.is_none() {
                store
                    .load_preview_draft_metadata(project_id, None, &[])
                    .await
                    .map_err(|e| (ExceptionCode::ServerException, e.to_string()))?
            } else {
                Default::default()
            };
            let custom_field_values = inc.custom_fields.and_then(|v| v.as_object().cloned());
            Ok(ResolvedPreviewIncident {
                event_name: "IncidentPublicNoteCreated",
                template_event_type: EVENT_TYPE_INCIDENT_NOTE_CREATED,
                default_hbs_template: DEFAULT_TEMPLATE_INCIDENT_NOTE_CREATED,
                incident_id: Some(inc.id),
                title: inc.title,
                body_md: note.clone(),
                monitor_ids: inc.monitor_ids,
                status_page_ids: inc.status_page_ids,
                severity_name: inc.severity_name,
                severity_color: inc.severity_color,
                state_name: inc.state_name,
                state_color: inc.state_color,
                label_names: inc.label_names,
                custom_field_defs: meta.custom_field_defs,
                custom_field_values,
                posted_at: posted_at.clone(),
                draft_reason,
            })
        }
    }
}

struct PageTemplateContext {
    plain_vars: Map<String, Value>,
    html_vars: Map<String, Value>,
    safe_html: BTreeMap<&'static str, String>,
    default_envelope: EmailEnvelope,
}

fn build_page_template_context(
    base_url: &str,
    resolved: &ResolvedPreviewIncident,
    page: &PreviewStatusPageRecord,
    affected_status_pages_csv: &str,
    rendered_md: &str,
    custom_fields_by_key: &Map<String, Value>,
    custom_field_rows: &[Value],
) -> PageTemplateContext {
    let display_name = page
        .page_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&page.name);
    let status_page_url = status_page_public_url(base_url, page);
    let details_url = details_url_for_page(&status_page_url, resolved.incident_id.as_deref());
    let unsubscribe_url = unsubscribe_preview_url(&status_page_url);
    let logo_url = logo_url_for_page(base_url, page);
    let resources_plain = page.affected_resources.join(", ");
    let resources_html = page
        .affected_resources
        .iter()
        .map(|r| ou_markdown::escape::safe_html_escape(r))
        .collect::<Vec<_>>()
        .join(", ");
    let severity_display = resolved
        .severity_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(" - ");
    let labels_csv = resolved.label_names.join(", ");
    let posted_at = resolved
        .posted_at
        .clone()
        .unwrap_or_else(|| Utc::now().to_rfc3339());
    let footer_text = page
        .footer_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SUBSCRIBER_FOOTER_TEXT);

    let mut plain_vars = Map::new();
    plain_vars.insert("statusPageName".to_owned(), json!(display_name));
    plain_vars.insert("statusPageUrl".to_owned(), json!(status_page_url));
    plain_vars.insert("detailsUrl".to_owned(), json!(details_url));
    plain_vars.insert("unsubscribeUrl".to_owned(), json!(unsubscribe_url));
    plain_vars.insert("incidentTitle".to_owned(), json!(resolved.title));
    plain_vars.insert("incidentSeverity".to_owned(), json!(severity_display));
    plain_vars.insert("incidentLabels".to_owned(), json!(labels_csv));
    plain_vars.insert(
        "affectedStatusPages".to_owned(),
        json!(affected_status_pages_csv),
    );
    plain_vars.insert("resourcesAffected".to_owned(), json!(resources_plain));
    plain_vars.insert("affectedResources".to_owned(), json!(resources_plain));
    if let Some(state_name) = resolved
        .state_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        plain_vars.insert("incidentState".to_owned(), json!(state_name));
    }
    if resolved.event_name == "IncidentCreated" {
        plain_vars.insert("incidentDescription".to_owned(), json!(resolved.body_md));
    } else {
        plain_vars.insert("note".to_owned(), json!(resolved.body_md));
        plain_vars.insert("postedAt".to_owned(), json!(posted_at));
    }
    let cf_obj = Value::Object(custom_fields_by_key.clone());
    plain_vars.insert("customFields".to_owned(), cf_obj.clone());
    plain_vars.insert("incident".to_owned(), json!({ "customFields": cf_obj }));

    // HTML context for custom templates (mirrors plain_vars, plus safe pre-rendered HTML slots).
    let mut html_vars = plain_vars.clone();
    let mut safe_html = BTreeMap::new();
    safe_html.insert("resourcesAffected", resources_html.clone());
    safe_html.insert("affectedResources", resources_html.clone());
    if resolved.event_name == "IncidentCreated" {
        html_vars.insert("incidentDescription".to_owned(), json!(rendered_md));
        safe_html.insert("incidentDescription", rendered_md.to_owned());
    } else {
        html_vars.insert("note".to_owned(), json!(rendered_md));
        safe_html.insert("note", rendered_md.to_owned());
    }

    // Default template envelope (`SubscriberIncidentCreated.hbs` / `SubscriberIncidentNoteCreated.hbs`).
    let default_subject = if resolved.event_name == "IncidentCreated" {
        format!("[Incident] {}", resolved.title)
    } else {
        format!("[Update Incident] {}", resolved.title)
    };
    let preheader = email_preheader::build([
        resolved.state_name.as_deref(),
        resolved.severity_name.as_deref(),
        (!resources_plain.is_empty()).then_some(resources_plain.as_str()),
        (!resolved.body_md.trim().is_empty()).then_some(resolved.body_md.as_str()),
        Some(display_name),
    ]);
    let mut default_vars = Map::new();
    default_vars.insert("statusPageName".to_owned(), json!(display_name));
    default_vars.insert("statusPageUrl".to_owned(), json!(status_page_url));
    default_vars.insert("detailsUrl".to_owned(), json!(details_url));
    default_vars.insert("unsubscribeUrl".to_owned(), json!(unsubscribe_url));
    default_vars.insert("logoUrl".to_owned(), json!(logo_url));
    default_vars.insert(
        "isPublicStatusPage".to_owned(),
        json!(if page.is_public_status_page {
            "true"
        } else {
            "false"
        }),
    );
    default_vars.insert("resourcesAffected".to_owned(), json!(resources_html));
    default_vars.insert("incidentTitle".to_owned(), json!(resolved.title));
    default_vars.insert("incidentSeverity".to_owned(), json!(severity_display));
    for (k, v) in
        email_color::template_variables("incidentSeverity", resolved.severity_color.as_deref())
    {
        default_vars.insert(k, Value::String(v));
    }
    if let Some(state_name) = resolved
        .state_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        default_vars.insert("incidentState".to_owned(), json!(state_name));
        for (k, v) in
            email_color::template_variables("incidentState", resolved.state_color.as_deref())
        {
            default_vars.insert(k, Value::String(v));
        }
    }
    if resolved.event_name == "IncidentCreated" {
        default_vars.insert("incidentDescription".to_owned(), json!(rendered_md));
    } else {
        default_vars.insert("note".to_owned(), json!(rendered_md));
    }
    default_vars.insert(
        "customFieldRows".to_owned(),
        Value::Array(custom_field_rows.to_vec()),
    );
    default_vars.insert(
        "subscriberEmailNotificationFooterText".to_owned(),
        json!(footer_text),
    );
    default_vars.insert("preheader".to_owned(), json!(preheader));

    let language = page
        .default_language
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("en"))
        .map(str::to_owned);

    let default_envelope = EmailEnvelope {
        subject: default_subject,
        is_subject_literal: true,
        template_type: Some(resolved.default_hbs_template.to_owned()),
        vars: default_vars,
        body: None,
        language,
    };

    PageTemplateContext {
        plain_vars,
        html_vars,
        safe_html,
        default_envelope,
    }
}

async fn render_preview_envelope(
    state: &NotificationRouterState,
    envelope: &EmailEnvelope,
) -> Result<(String, String), (ExceptionCode, String)> {
    let rendered = match &state.mail_service {
        Some(ms) => ms.render(envelope).await,
        None => render_email(envelope, &EmailRenderSettings::default(), true),
    }
    .map_err(|err| {
        (
            ExceptionCode::ServerException,
            format!("Failed to render subscriber notification email: {err}"),
        )
    })?;
    Ok((rendered.subject, rendered.body))
}

async fn build_subscriber_preview(
    state: &NotificationRouterState,
    project_id: &str,
    caller_props: &InteractionProps,
    parsed: &ParsedPreviewRequest,
    only_status_page_id: Option<&str>,
) -> Result<PreviewBuildOutcome, (ExceptionCode, String)> {
    let resolved = resolve_preview_incident(state, project_id, caller_props, parsed).await?;

    if let Some(reason) = resolved.draft_reason {
        return Ok(PreviewBuildOutcome {
            event: resolved.event_name,
            nothing_sent_reason: Some(reason),
            pages: Vec::new(),
            hidden_status_page_count: 0,
        });
    }

    let pages_result = match &state.data_store {
        Some(store) => store
            .list_preview_status_pages(
                project_id,
                &resolved.monitor_ids,
                &resolved.status_page_ids,
                resolved.template_event_type,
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
            event: resolved.event_name,
            nothing_sent_reason: Some(reason),
            pages: Vec::new(),
            hidden_status_page_count: 0,
        });
    }

    let affected_status_pages_csv = notifying_pages
        .iter()
        .map(|p| {
            p.page_title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&p.name)
        })
        .collect::<Vec<_>>()
        .join(", ");

    let (custom_fields_by_key, custom_field_rows) = build_custom_field_maps(
        &resolved.custom_field_defs,
        resolved.custom_field_values.as_ref(),
    );
    let rendered_md = ou_markdown::render_email_markdown(&resolved.body_md);
    let base_url = state.twilio_public_base_url.trim();

    let mut rendered_pages = Vec::new();
    for page in notifying_pages {
        if let Some(only) = only_status_page_id {
            if !page.status_page_id.eq_ignore_ascii_case(only) {
                continue;
            }
        }
        let template_choice = choose_template(&page);
        let ctx = build_page_template_context(
            base_url,
            &resolved,
            &page,
            &affected_status_pages_csv,
            &rendered_md,
            &custom_fields_by_key,
            &custom_field_rows,
        );

        let (subject, html, envelope) = if template_choice.uses_custom_template {
            let plain_ctx_val = Value::Object(ctx.plain_vars);
            let fallback_subject = if resolved.event_name == "IncidentCreated" {
                format!("[Incident] {}", resolved.title)
            } else {
                format!("[Incident Update] {}", resolved.title)
            };
            let subject = match page
                .custom_template_subject
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(subject_tpl) => {
                    render_plain_text(subject_tpl, &plain_ctx_val, &EmailPartials, &EmailHelpers)
                        .map_err(|err| {
                            (
                                ExceptionCode::BadDataException,
                                format!("Invalid custom email subject template: {err}"),
                            )
                        })?
                }
                None => fallback_subject,
            };
            let body_tpl = page.custom_template_body.as_deref().unwrap_or_default();
            let compiled_tpl = Template::compile(body_tpl).map_err(|err| {
                (
                    ExceptionCode::BadDataException,
                    format!("Invalid custom email body template: {err}"),
                )
            })?;
            let html_ctx_val = Value::Object(ctx.html_vars);
            let custom_helpers = CustomEmailBodyHelpers {
                safe_html: ctx.safe_html,
            };
            let compiled_body = render_handlebars(
                &compiled_tpl,
                &html_ctx_val,
                &EmailPartials,
                &custom_helpers,
            )
            .map_err(|err| {
                (
                    ExceptionCode::BadDataException,
                    format!("Failed to render custom email body template: {err}"),
                )
            })?;
            let mut blank_vars = Map::new();
            blank_vars.insert("body".to_owned(), Value::String(compiled_body));
            let custom_envelope = EmailEnvelope {
                subject,
                is_subject_literal: true,
                template_type: Some(BLANK_TEMPLATE.to_owned()),
                vars: blank_vars,
                body: None,
                language: None,
            };
            let (final_subject, final_html) =
                render_preview_envelope(state, &custom_envelope).await?;
            (final_subject, final_html, custom_envelope)
        } else {
            let (final_subject, final_html) =
                render_preview_envelope(state, &ctx.default_envelope).await?;
            (final_subject, final_html, ctx.default_envelope)
        };

        rendered_pages.push(RenderedPreviewPage {
            status_page_id: page.status_page_id,
            name: page.name,
            smtp_config_id: page.smtp_config_id,
            subject,
            html,
            envelope,
            template_choice,
            email_subscribers: page.email_subscribers,
            sms_subscribers: page.sms_subscribers,
            webhook_subscribers: page.webhook_subscribers,
            slack_subscribers: page.slack_subscribers,
            microsoft_teams_subscribers: page.microsoft_teams_subscribers,
        });
    }

    Ok(PreviewBuildOutcome {
        event: resolved.event_name,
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

    let mut test_envelope = page.envelope;
    test_envelope.subject = format!("{PREVIEW_TEST_SUBJECT_PREFIX}{}", page.subject);
    test_envelope.is_subject_literal = true;

    let outgoing = OutgoingEmail {
        to_email: caller_email.clone(),
        envelope: test_envelope,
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
