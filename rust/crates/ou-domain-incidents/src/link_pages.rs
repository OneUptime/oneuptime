//! Branded HTML link pages for on-call notifications (`UserOnCallLogTimelineAPI.ts`, `#13876`):
//!
//! - `GET /user-notification-log-timeline/acknowledge-page/:itemId` and `GET .../acknowledge/:itemId`
//! - `POST /user-notification-log-timeline/acknowledge/:itemId`
//! - `GET /user-notification-log-timeline/pass-on-page/:itemId`
//! - `POST /user-notification-log-timeline/pass-on/:itemId`
//!
//! Matches Node's `AcknowledgeUserOnCallNotification.ejs`, `PassOnUserOnCallNotification.ejs`,
//! and `ViewMessage.ejs` pages:
//! - Record title, number badge, description, metadata details, and Dashboard record link;
//! - `/api/user-notification-log-timeline/...` POST form actions carrying the verified `pageToken`
//!   in a hidden input (never acting on GET so mail scanners cannot acknowledge or escalate);
//! - Already-acknowledged and already-resolved pages showing who answered and when;
//! - Observer pages ("Mark as seen") that explicitly never acknowledge the record;
//! - Pass-on pages with escalation level radio choices (`escalationRuleId`), warnings when
//!   nobody else is left to page, and an "Acknowledge instead" form;
//! - Branded HTML confirmation pages on browser form POST (while preserving JSON responses for
//!   JSON API clients);
//! - `Referrer-Policy: no-referrer` and `Cache-Control: no-store` on every link page response.

use crate::call_keypad::{is_half_answered, record_acknowledgement};
use crate::custom_channel_actions::NOTIFICATION_NOT_ACKNOWLEDGED_MESSAGE;
use crate::escalation::{
    ExecutionLogRecord, OnCallDutyPolicyStatus, PassOnOutcome, PassOnOutcomeKind, PassOnReader,
    PassOnRefusal, PassOnResult, PassOnRuleInfo, PassOnWords, TriggeredRecordKind,
    UserOnCallLogTimelineRecord,
};
use crate::page_links::{is_valid_page_link_token, PAGE_LINK_TOKEN_PARAM};
use crate::state::{
    is_acknowledged_among, is_resolved_among, DomainError, EpisodeKind, IncidentsDomainState,
    StateTimelineRecordKind,
};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use ou_notifications::{installation_brand, InstallationBrand};
use serde_json::{json, Value};
use std::collections::HashMap;
use uuid::Uuid;

/// `getOnCallAcknowledgeLinkRefusedSentence`: a link without the page's own token.
pub const ACKNOWLEDGE_LINK_REFUSED: &str = "This link cannot acknowledge the page: it is not valid, or it has expired. Use the link in the newest message you were paged with.";

/// Observer variant of `getOnCallAcknowledgeLinkRefusedSentence`.
pub const OBSERVER_LINK_REFUSED: &str = "This link cannot mark the page as seen: it is not valid, or it has expired. Use the link in the newest message you were paged with.";

/// `getOnCallPassOnRefusalSentence(InvalidLink)`: a link without the page's own token.
pub const PASS_ON_LINK_REFUSED: &str = "This link cannot escalate the page: it is not valid, or it has expired. Use the link in the newest message you were paged with.";

const LINK_INCOMPLETE_TITLE: &str = "This link is not complete";
const LINK_INCOMPLETE_MESSAGE: &str = "This link is not complete: part of it is missing. Use the link in the newest message you were paged with.";
const LINK_NOT_AVAILABLE_TITLE: &str = "This page is not available";
const LINK_NOT_AVAILABLE_MESSAGE: &str = "This page is not available: it was removed, or the link is not right. Use the link in the newest message you were paged with, or open OneUptime to see what is paging you.";
const LINK_EXPIRED_TITLE: &str = "This link has expired";
const OPEN_ONEUPTIME_LABEL: &str = "Open OneUptime";
const OBSERVER_ACKNOWLEDGE_LABEL: &str = "Mark as seen";
const TEST_PAGE_ACKNOWLEDGE_TITLE: &str = "Acknowledge test page";
const TEST_PAGE_ACKNOWLEDGE_MESSAGE: &str =
    "Press the button below to confirm you received this OneUptime test page.";
const TEST_PAGE_ANSWERED_TITLE: &str = "Test page acknowledged";
const TEST_PAGE_ANSWERED_MESSAGE: &str = "This test page worked: you acknowledged it.";
const CANT_TAKE_IT: &str = "Can't take it?";
const ESCALATE: &str = "Escalate";
const ESCALATE_TO_LABEL: &str = "Escalate to";
const PICK_LEVEL_SENTENCE: &str = "This will immediately page the level you pick, without waiting.";
/// Why the page asks again: the level picked was not there to page
/// (`ON_CALL_PAGE_LEVELS_CHANGED_NOTICE`).
const LEVELS_CHANGED_NOTICE: &str = "The policy's levels have changed, so nothing was escalated.";
/// The field the form sends the level picked in (`ON_CALL_PAGE_PASS_ON_LEVEL_PARAM`).
const PASS_ON_LEVEL_FIELD: &str = "escalationRuleId";
/// Its name in a page that an earlier version drew and that is still open.
const EARLIER_PASS_ON_LEVEL_FIELD: &str = "targetEscalationRuleId";

/// Escapes HTML special characters so untrusted dynamic strings can never inject markup.
pub use ou_config::escape::escape_html;

/// Returns true when the caller explicitly sent or asked for JSON rather than a browser HTML page.
pub fn is_json_request(headers: &HeaderMap) -> bool {
    let content_is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("application/json"));
    if content_is_json {
        return true;
    }
    let accept = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let lower = accept.to_ascii_lowercase();
    lower.contains("application/json") && !lower.contains("text/html")
}

fn parse_item_uuid(raw: &str) -> Option<String> {
    Uuid::parse_str(raw.trim()).ok().map(|u| u.to_string())
}

fn html_link_response(status: StatusCode, html: String) -> Response {
    let mut response = (status, html).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, max-age=0"),
    );
    response
}

fn json_link_response(val: &Value) -> Response {
    let mut response = (StatusCode::OK, axum::Json(val.clone())).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, max-age=0"),
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

fn public_base_url(state: &IncidentsDomainState) -> String {
    state
        .public_base_url()
        .map(|s| s.trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "http://localhost".to_string())
}

fn dashboard_path_and_type(kind: TriggeredRecordKind) -> Option<(&'static str, &'static str)> {
    match kind {
        TriggeredRecordKind::Incident => Some(("incidents", "Incident")),
        TriggeredRecordKind::Alert => Some(("alerts", "Alert")),
        TriggeredRecordKind::IncidentEpisode => Some(("incidents/episodes", "Incident Episode")),
        TriggeredRecordKind::AlertEpisode => Some(("alerts/episodes", "Alert Episode")),
        TriggeredRecordKind::TestPage => None,
    }
}

struct DetailRow {
    label: String,
    value: String,
}

struct RecordContext {
    notification_type: String,
    title: String,
    resource_number: String,
    description: String,
    details: Vec<DetailRow>,
    view_details_url: String,
    view_details_text: String,
    is_observer: bool,
    is_test_page: bool,
    is_resolved: bool,
    is_acknowledged: bool,
    answered_by_user_id: Option<String>,
    answered_by_name: Option<String>,
    answered_at: Option<DateTime<Utc>>,
    /// The time zone of the person the page went to, when they chose one.
    timezone: Option<String>,
}

impl RecordContext {
    /// The words about escalating the page, for the person it went to.
    fn pass_on_words(&self, now: DateTime<Utc>) -> PassOnWords<'_> {
        PassOnWords::on_screen(PassOnReader {
            timezone: self.timezone.as_deref(),
            now,
        })
    }

    fn label(&self) -> String {
        if !self.resource_number.is_empty() {
            format!("{} {}", self.notification_type, self.resource_number)
        } else {
            format!("This {}", self.notification_type.to_lowercase())
        }
    }

    fn label_in_sentence(&self) -> String {
        if !self.resource_number.is_empty() {
            format!("{} {}", self.notification_type, self.resource_number)
        } else {
            format!("this {}", self.notification_type.to_lowercase())
        }
    }

    fn noun_lower(&self) -> String {
        self.notification_type.to_lowercase()
    }
}

async fn read_record_context(
    state: &IncidentsDomainState,
    item: &UserOnCallLogTimelineRecord,
    run: Option<&ExecutionLogRecord>,
) -> Result<RecordContext, DomainError> {
    let base = public_base_url(state);
    let record_kind = run.map_or(TriggeredRecordKind::Incident, |r| r.record_kind);
    let record_id = run.map(|r| r.record_id.as_str()).unwrap_or("");
    let is_test_page =
        run.is_some_and(|r| r.is_test_page) || record_kind == TriggeredRecordKind::TestPage;
    let is_observer = item.is_observer || run.is_some_and(|r| r.is_observer_page);

    let (dashboard_path, notification_type) = match dashboard_path_and_type(record_kind) {
        Some((p, t)) if !is_test_page => (Some(p), t.to_string()),
        _ => (None, "Test Page".to_string()),
    };

    let mut title = run.map(|r| r.trigger_title.clone()).unwrap_or_default();
    let mut resource_number = String::new();
    let mut description = String::new();
    let mut details = Vec::new();
    let mut is_resolved = false;
    let mut record_acknowledged = false;

    if !is_test_page && !record_id.is_empty() {
        match record_kind {
            TriggeredRecordKind::Incident => {
                if let Some(inc) = state.incidents_store.get_incident(record_id).await? {
                    if !inc.title.trim().is_empty() {
                        title = inc.title.clone();
                    }
                    if !inc.incident_number_with_prefix.trim().is_empty() {
                        resource_number = inc.incident_number_with_prefix.clone();
                    } else if inc.incident_number > 0 {
                        resource_number = format!("#{}", inc.incident_number);
                    }
                    description = inc.description.clone();
                    let states = state
                        .incidents_store
                        .list_states(&inc.project_id, StateTimelineRecordKind::Incident)
                        .await?;
                    if let Some(st) = states
                        .iter()
                        .find(|s| s.id.eq_ignore_ascii_case(&inc.current_incident_state_id))
                    {
                        details.push(DetailRow {
                            label: "State".to_string(),
                            value: st.name.clone(),
                        });
                    }
                    is_resolved = is_resolved_among(&states, &inc.current_incident_state_id);
                    record_acknowledged =
                        is_acknowledged_among(&states, &inc.current_incident_state_id);
                    details.push(DetailRow {
                        label: "Created".to_string(),
                        value: format_utc_timestamp(inc.created_at),
                    });
                }
            }
            TriggeredRecordKind::Alert => {
                if let Some(alert) = state.incidents_store.get_alert(record_id).await? {
                    if !alert.title.trim().is_empty() {
                        title = alert.title.clone();
                    }
                    if !alert.alert_number_with_prefix.trim().is_empty() {
                        resource_number = alert.alert_number_with_prefix.clone();
                    } else if alert.alert_number > 0 {
                        resource_number = format!("#{}", alert.alert_number);
                    }
                    description = alert.description.clone();
                    let states = state
                        .incidents_store
                        .list_states(&alert.project_id, StateTimelineRecordKind::Alert)
                        .await?;
                    if let Some(st) = states
                        .iter()
                        .find(|s| s.id.eq_ignore_ascii_case(&alert.current_alert_state_id))
                    {
                        details.push(DetailRow {
                            label: "State".to_string(),
                            value: st.name.clone(),
                        });
                    }
                    is_resolved = is_resolved_among(&states, &alert.current_alert_state_id);
                    record_acknowledged =
                        is_acknowledged_among(&states, &alert.current_alert_state_id);
                    details.push(DetailRow {
                        label: "Created".to_string(),
                        value: format_utc_timestamp(alert.created_at),
                    });
                }
            }
            TriggeredRecordKind::IncidentEpisode | TriggeredRecordKind::AlertEpisode => {
                let ep_kind = if record_kind == TriggeredRecordKind::IncidentEpisode {
                    EpisodeKind::Incident
                } else {
                    EpisodeKind::Alert
                };
                if let Some(ep) = state
                    .incidents_store
                    .get_episode(ep_kind, record_id)
                    .await?
                {
                    if !ep.title.trim().is_empty() {
                        title = ep.title.clone();
                    }
                    if !ep.episode_number_with_prefix.trim().is_empty() {
                        resource_number = ep.episode_number_with_prefix.clone();
                    } else if ep.episode_number > 0 {
                        resource_number = format!("#{}", ep.episode_number);
                    }
                    let st_kind = if ep_kind == EpisodeKind::Incident {
                        StateTimelineRecordKind::Incident
                    } else {
                        StateTimelineRecordKind::Alert
                    };
                    let states = state
                        .incidents_store
                        .list_states(&ep.project_id, st_kind)
                        .await?;
                    if let Some(st) = states
                        .iter()
                        .find(|s| s.id.eq_ignore_ascii_case(&ep.current_state_id))
                    {
                        details.push(DetailRow {
                            label: "State".to_string(),
                            value: st.name.clone(),
                        });
                    }
                    is_resolved = ep.resolved_at.is_some()
                        || is_resolved_among(&states, &ep.current_state_id);
                    record_acknowledged = is_acknowledged_among(&states, &ep.current_state_id);
                    details.push(DetailRow {
                        label: "Created".to_string(),
                        value: format_utc_timestamp(ep.created_at),
                    });
                }
            }
            TriggeredRecordKind::TestPage => {}
        }
    }

    let user_log = state
        .oncall_store
        .get_user_on_call_log(&item.user_on_call_log_id)
        .await?;

    let (is_acknowledged, answered_by_user_id, answered_at) = if is_observer {
        let seen_at = user_log
            .as_ref()
            .and_then(|u| u.seen_at)
            .or(item.acknowledged_at);
        let seen_by = seen_at.map(|_| item.user_id.clone());
        (seen_at.is_some(), seen_by, seen_at)
    } else if is_test_page {
        let ack_at = item
            .acknowledged_at
            .or_else(|| run.and_then(|r| r.acknowledged_at))
            .or_else(|| user_log.as_ref().and_then(|u| u.acknowledged_at));
        let ack_by = run
            .and_then(|r| r.acknowledged_by_user_id.clone())
            .or_else(|| ack_at.map(|_| item.user_id.clone()));
        (ack_at.is_some(), ack_by, ack_at)
    } else {
        let run_ack_at = run.and_then(|r| r.acknowledged_at);
        let run_ack_by = run.and_then(|r| r.acknowledged_by_user_id.clone());
        let item_ack_at = item.acknowledged_at;
        let ack_at = run_ack_at.or(item_ack_at);
        let ack_by = run_ack_by.or_else(|| item_ack_at.map(|_| item.user_id.clone()));
        // Somebody acknowledging the record ends no page that goes on until it is answered.
        let is_over_with_record =
            record_acknowledged && !run.is_some_and(ExecutionLogRecord::ends_only_by_answer);
        let is_answered = run_ack_at.is_some() || item_ack_at.is_some();
        // One whose answer got no further than the page is not over: it can be answered again.
        let is_half_way = match run {
            Some(run) if !is_over_with_record => is_half_answered(state, item, run).await?,
            _ => false,
        };
        let acked = is_over_with_record || (is_answered && !is_half_way);
        (acked, ack_by, ack_at)
    };

    let answered_by_name = if let Some(ref uid) = answered_by_user_id {
        if uid.eq_ignore_ascii_case(&item.user_id) {
            Some("you".to_string())
        } else {
            let names = state
                .oncall_store
                .resolve_user_display_names(&item.project_id, std::slice::from_ref(uid))
                .await
                .unwrap_or_default();
            names.get(&uid.to_lowercase()).cloned()
        }
    } else {
        None
    };

    let view_details_url = match dashboard_path {
        Some(path) if !record_id.is_empty() => {
            format!("{base}/dashboard/{}/{path}/{record_id}", item.project_id)
        }
        _ => String::new(),
    };
    let view_details_text = format!("View {notification_type}");

    Ok(RecordContext {
        notification_type,
        title,
        resource_number,
        description,
        details,
        view_details_url,
        view_details_text,
        is_observer,
        is_test_page,
        is_resolved,
        is_acknowledged,
        answered_by_user_id,
        answered_by_name,
        answered_at,
        timezone: state.oncall_store.timezone_of(&item.user_id).await?,
    })
}

fn format_utc_timestamp(dt: DateTime<Utc>) -> String {
    dt.format("%-I:%M %p UTC").to_string()
}

/// The installation's own logo, its name where it has none, else OneUptime's name.
fn render_product_logo(brand: &InstallationBrand) -> String {
    let name = escape_html(brand.name());
    let shown = match &brand.logo_url {
        Some(logo) => format!(r#"<img src="{}" alt="{name}">"#, escape_html(logo)),
        None => name,
    };
    format!(r#"<div class="brand" data-testid="product-logo">{shown}</div>"#)
}

fn render_page_shell(page_title: &str, body_inner: &str) -> String {
    let safe_title = escape_html(page_title);
    let brand = installation_brand();
    let logo = render_product_logo(&brand);
    let icon = brand.icon_url.as_deref().map(|icon| {
        let icon = escape_html(icon);
        format!("<link rel=\"icon\" href=\"{icon}\">\n")
    });
    let icon = icon.unwrap_or_default();
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{safe_title}</title>
{icon}<style>
body {{ margin: 0; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif; background: #f3f4f6; color: #111827; }}
main {{ max-width: 44rem; margin: 0 auto; padding: 2.5rem 1rem 3rem; }}
.brand {{ text-align: center; margin-bottom: 2rem; font-size: 1.25rem; font-weight: 700; letter-spacing: -0.02em; color: #111827; }}
.brand img {{ height: 3rem; max-width: 100%; object-fit: contain; }}
.card {{ background: #ffffff; border-radius: 0.5rem; box-shadow: 0 1px 3px rgba(0,0,0,0.1); padding: 1.5rem; }}
.heading-row {{ display: flex; align-items: flex-start; gap: 0.75rem; }}
.status-check {{ display: inline-flex; align-items: center; justify-content: center; width: 2rem; height: 2rem; border-radius: 9999px; background: #dcfce7; color: #15803d; font-weight: 700; flex: none; }}
h2 {{ margin: 0; font-size: 1.125rem; font-weight: 600; line-height: 1.5; }}
h3 {{ margin: 0; font-size: 1rem; font-weight: 600; }}
.subtitle {{ margin: 0.25rem 0 0; font-size: 0.875rem; color: #6b7280; }}
.section {{ margin-top: 1.5rem; padding-top: 1.5rem; border-top: 1px solid #e5e7eb; }}
.badge {{ display: inline-block; margin-right: 0.5rem; padding: 0.15rem 0.5rem; border-radius: 0.375rem; background: #f3f4f6; color: #4b5563; font-size: 0.75rem; font-weight: 600; }}
.details {{ margin: 1rem 0 0; display: grid; grid-template-columns: repeat(auto-fit, minmax(12rem, 1fr)); gap: 0.75rem 1.5rem; }}
.details dt {{ font-size: 0.75rem; font-weight: 500; color: #6b7280; }}
.details dd {{ margin: 0.2rem 0 0; font-size: 0.875rem; color: #111827; }}
.btn {{ display: flex; width: 100%; box-sizing: border-box; justify-content: center; padding: 0.55rem 1rem; border-radius: 0.375rem; font-size: 0.875rem; font-weight: 500; text-decoration: none; cursor: pointer; border: 1px solid transparent; }}
.btn-ack {{ background: #ca8a04; color: #ffffff; }}
.btn-primary {{ background: #111827; color: #ffffff; }}
.btn-secondary {{ background: #ffffff; color: #374151; border-color: #d1d5db; }}
.btn-quiet {{ background: transparent; border: none; color: #374151; text-decoration: underline; font-size: 0.875rem; cursor: pointer; }}
.mt-3 {{ margin-top: 0.75rem; }}
.mt-4 {{ margin-top: 1rem; }}
.mt-6 {{ margin-top: 1.5rem; }}
.warning {{ margin-top: 1rem; padding: 0.75rem; border-radius: 0.375rem; border: 1px solid #fde68a; background: #fffbeb; color: #78350f; font-size: 0.875rem; }}
fieldset {{ border: none; margin: 0 0 1rem; padding: 0; }}
legend {{ font-size: 0.875rem; font-weight: 600; margin-bottom: 0.5rem; }}
.radio-opt {{ display: flex; align-items: flex-start; gap: 0.5rem; margin-bottom: 0.45rem; font-size: 0.875rem; color: #374151; }}
.center {{ text-align: center; }}
</style>
</head>
<body>
<main>
{logo}
<div class="card">{body_inner}</div>
</main>
</body>
</html>"#
    )
}

fn render_record_details(ctx: &RecordContext) -> String {
    if ctx.title.is_empty() && ctx.description.is_empty() && ctx.details.is_empty() {
        return String::new();
    }
    let mut inner = String::from(r#"<div class="section" data-testid="notification-details">"#);
    if !ctx.title.is_empty() {
        inner.push_str("<div>");
        if !ctx.resource_number.is_empty() {
            inner.push_str(&format!(
                r#"<span class="badge">{}</span>"#,
                escape_html(&ctx.resource_number)
            ));
        }
        inner.push_str(&format!("<h3>{}</h3>", escape_html(&ctx.title)));
        inner.push_str("</div>");
    }
    if !ctx.description.is_empty() {
        inner.push_str(&format!(
            r#"<p class="subtitle">{}</p>"#,
            escape_html(&ctx.description)
        ));
    }
    if !ctx.details.is_empty() {
        inner.push_str(r#"<dl class="details">"#);
        for d in &ctx.details {
            inner.push_str(&format!(
                "<div><dt>{}</dt><dd>{}</dd></div>",
                escape_html(&d.label),
                escape_html(&d.value)
            ));
        }
        inner.push_str("</dl>");
    }
    inner.push_str("</div>");
    inner
}

fn render_view_details_button(url: &str, text: &str) -> String {
    if url.is_empty() {
        return String::new();
    }
    format!(
        r#"<div class="mt-3"><a href="{}" data-testid="view-details" class="btn btn-secondary">{}</a></div>"#,
        escape_html(url),
        escape_html(text)
    )
}

fn render_warning_box(warning: &str, test_id: &str) -> String {
    format!(
        r#"<div class="warning" role="alert" data-testid="{}"><p>{}</p></div>"#,
        escape_html(test_id),
        escape_html(warning)
    )
}

fn render_acknowledge_form(
    item_id: &str,
    token: &str,
    button_text: &str,
    is_quiet: bool,
    test_id: &str,
) -> String {
    let btn_class = if is_quiet { "btn-quiet" } else { "btn btn-ack" };
    format!(
        r#"<form method="POST" action="/api/user-notification-log-timeline/acknowledge/{}"><input type="hidden" name="{PAGE_LINK_TOKEN_PARAM}" value="{}"><button type="submit" data-testid="{}" class="{btn_class}">{}</button></form>"#,
        escape_html(item_id),
        escape_html(token),
        escape_html(test_id),
        escape_html(button_text)
    )
}

/// The levels escalating may page, the next one picked. That one sends no level, as a form without
/// levels does, so the next level is paged whatever the levels have become since the page was
/// drawn (`getPassOnFormLevels`).
fn render_pass_on_level_choices(result: &PassOnResult, words: &PassOnWords<'_>) -> String {
    if result.level_choices.len() <= 1 {
        return String::new();
    }
    let mut out =
        format!(r#"<fieldset data-testid="pass-on-levels"><legend>{ESCALATE_TO_LABEL}</legend>"#);
    for (idx, choice) in result.level_choices.iter().enumerate() {
        let level = PassOnRuleInfo {
            order: choice.order,
            name: choice.name.clone(),
        };
        let label = words
            .level(Some(&level), result.rule_count)
            .unwrap_or(level.name);
        let (value, checked, suffix) = if idx == 0 {
            ("", " checked", ", next")
        } else {
            (choice.escalation_rule_id.as_str(), "", "")
        };
        out.push_str(&format!(
            r#"<label class="radio-opt" data-testid="pass-on-level"><input type="radio" name="{PASS_ON_LEVEL_FIELD}" value="{}"{checked}><span>{}{suffix}</span></label>"#,
            escape_html(value),
            escape_html(&label),
        ));
    }
    out.push_str("</fieldset>");
    out
}

fn render_pass_on_form(
    item_id: &str,
    token: &str,
    result: &PassOnResult,
    words: &PassOnWords<'_>,
    is_primary: bool,
) -> String {
    let levels_html = render_pass_on_level_choices(result, words);
    let btn_class = if is_primary {
        "btn btn-primary"
    } else {
        "btn btn-secondary"
    };
    format!(
        r#"<form method="POST" action="/api/user-notification-log-timeline/pass-on/{}" class="mt-4"><input type="hidden" name="{PAGE_LINK_TOKEN_PARAM}" value="{}">{levels_html}<button type="submit" data-testid="pass-on-button" class="{btn_class}">{ESCALATE}</button></form>"#,
        escape_html(item_id),
        escape_html(token),
    )
}

fn render_view_message(
    status: StatusCode,
    heading: &str,
    message: &str,
    status_check: bool,
    warning: Option<&str>,
    ctx: Option<&RecordContext>,
    fallback_button: Option<(&str, &str)>,
) -> Response {
    let check_html = if status_check {
        r#"<span class="status-check" data-testid="status-check">&#10003;</span>"#
    } else {
        ""
    };
    let warning_html = warning
        .map(|w| render_warning_box(w, "pass-on-warning"))
        .unwrap_or_default();
    let details_html = ctx.map(render_record_details).unwrap_or_default();
    let button_html = match (ctx, fallback_button) {
        (Some(c), _) if !c.view_details_url.is_empty() => {
            render_view_details_button(&c.view_details_url, &c.view_details_text)
        }
        (_, Some((url, text))) => render_view_details_button(url, text),
        _ => String::new(),
    };
    let inner = format!(
        r#"<section aria-labelledby="message-heading"><div class="heading-row">{check_html}<div><h2 id="message-heading">{}</h2><p class="subtitle">{}</p>{warning_html}</div></div>{details_html}<div class="mt-6">{button_html}</div></section>"#,
        escape_html(heading),
        escape_html(message),
    );
    html_link_response(status, render_page_shell(heading, &inner))
}

fn render_link_refusal(
    state: &IncidentsDomainState,
    status: StatusCode,
    title: &str,
    message: &str,
) -> Response {
    let dashboard_url = format!("{}/dashboard", public_base_url(state));
    let brand = installation_brand();
    render_view_message(
        status,
        title,
        &brand.text(message),
        false,
        None,
        None,
        Some((&dashboard_url, &brand.text(OPEN_ONEUPTIME_LABEL))),
    )
}

fn answered_heading_and_sentence(ctx: &RecordContext, item_user_id: &str) -> (String, String) {
    let label = ctx.label();
    if ctx.is_resolved {
        let heading = if ctx.title.is_empty() {
            "Already resolved".to_string()
        } else {
            format!("Already resolved - {}", ctx.title)
        };
        let message = format!("{label} is already resolved.");
        return (heading, message);
    }

    let time_part = ctx
        .answered_at
        .map(|at| format!(" at {}", format_utc_timestamp(at)))
        .unwrap_or_default();

    let by_you = ctx
        .answered_by_user_id
        .as_deref()
        .is_some_and(|u| u.eq_ignore_ascii_case(item_user_id));

    if ctx.is_observer {
        let heading = if ctx.title.is_empty() {
            "Already marked as seen".to_string()
        } else {
            format!("Already marked as seen - {}", ctx.title)
        };
        let message = if by_you {
            format!(
                "You already marked {} as seen{time_part}.",
                ctx.label_in_sentence()
            )
        } else if let Some(ref who) = ctx.answered_by_name {
            format!("{label} was already marked as seen by {who}{time_part}.")
        } else {
            format!("{label} was already marked as seen{time_part}.")
        };
        return (heading, message);
    }

    let heading = if ctx.title.is_empty() {
        "Already acknowledged".to_string()
    } else {
        format!("Already acknowledged - {}", ctx.title)
    };
    let message = if by_you {
        format!("{label} was already acknowledged by you{time_part}.")
    } else if let Some(ref who) = ctx.answered_by_name {
        format!("{label} was already acknowledged by {who}{time_part}.")
    } else {
        format!("{label} was already acknowledged{time_part}.")
    };
    (heading, message)
}

fn refusal_heading(refusal: Option<PassOnRefusal>) -> &'static str {
    match refusal {
        Some(PassOnRefusal::RecordAcknowledged) => "Already acknowledged",
        Some(PassOnRefusal::AlreadyPassedOn) => "Already escalated",
        Some(PassOnRefusal::LevelNotAvailable) => "Not escalated",
        Some(PassOnRefusal::PageOver) | Some(PassOnRefusal::NotPaged) | None => {
            "Nothing to escalate"
        }
    }
}

/// What the pages say of escalating, before the button is pressed or after: what it does, then
/// that the person is not paged again. That it leaves nobody being paged is a warning of its own
/// (`getPassOnWording`).
fn pass_on_wording(
    result: &PassOnResult,
    ctx: &RecordContext,
    words: &PassOnWords<'_>,
) -> (String, Option<String>) {
    let sentence = words.sentence(result);
    let not_paged_again = format!("You will not be paged again for this {}.", ctx.noun_lower());
    if result.outcome == PassOnOutcomeKind::PagingStopped {
        return (not_paged_again, Some(sentence));
    }
    if result.level_choices.len() > 1 {
        return (format!("{PICK_LEVEL_SENTENCE} {not_paged_again}"), None);
    }
    (format!("{sentence} {not_paged_again}"), None)
}

fn is_valid_token(
    state: &IncidentsDomainState,
    item: &UserOnCallLogTimelineRecord,
    token: Option<&str>,
) -> bool {
    is_valid_page_link_token(
        token,
        &item.id,
        state.token_signing_key(),
        state.clock.now(),
    )
}

/// `GET /user-notification-log-timeline/acknowledge-page/:itemId` and
/// `GET /user-notification-log-timeline/acknowledge/:itemId`.
pub async fn render_acknowledge_page(
    state: &IncidentsDomainState,
    raw_item_id: &str,
    page_token: Option<&str>,
) -> Result<Response, DomainError> {
    let Some(item_id) = parse_item_uuid(raw_item_id) else {
        return Ok(render_link_refusal(
            state,
            StatusCode::BAD_REQUEST,
            LINK_INCOMPLETE_TITLE,
            LINK_INCOMPLETE_MESSAGE,
        ));
    };
    let Some(item) = state
        .oncall_store
        .get_user_on_call_log_timeline(&item_id)
        .await?
    else {
        return Ok(render_link_refusal(
            state,
            StatusCode::NOT_FOUND,
            LINK_NOT_AVAILABLE_TITLE,
            LINK_NOT_AVAILABLE_MESSAGE,
        ));
    };
    let run = state
        .oncall_store
        .get_execution_log(&item.execution_log_id)
        .await?;
    let ctx = read_record_context(state, &item, run.as_ref()).await?;

    // Test page already answered.
    if ctx.is_test_page && ctx.is_acknowledged {
        return Ok(render_view_message(
            StatusCode::OK,
            TEST_PAGE_ANSWERED_TITLE,
            TEST_PAGE_ANSWERED_MESSAGE,
            true,
            None,
            None,
            None,
        ));
    }

    // Non-test record already resolved, acknowledged, or seen (observer).
    if !ctx.is_test_page && (ctx.is_resolved || ctx.is_acknowledged) {
        let (heading, message) = answered_heading_and_sentence(&ctx, &item.user_id);
        return Ok(render_view_message(
            StatusCode::OK,
            &heading,
            &message,
            true,
            None,
            Some(&ctx),
            None,
        ));
    }

    // Verify page link token before rendering any action form.
    let valid_token = page_token.filter(|t| is_valid_token(state, &item, Some(t)));
    let Some(token) = valid_token else {
        let heading = if ctx.title.is_empty() {
            LINK_EXPIRED_TITLE.to_string()
        } else {
            format!("{LINK_EXPIRED_TITLE} - {}", ctx.title)
        };
        let refusal = if ctx.is_observer {
            OBSERVER_LINK_REFUSED
        } else {
            ACKNOWLEDGE_LINK_REFUSED
        };
        return Ok(render_view_message(
            StatusCode::OK,
            &heading,
            refusal,
            false,
            None,
            (!ctx.is_test_page).then_some(&ctx),
            None,
        ));
    };

    if ctx.is_test_page {
        let ack_form = render_acknowledge_form(
            &item.id,
            token,
            TEST_PAGE_ACKNOWLEDGE_TITLE,
            false,
            "acknowledge",
        );
        let brand = installation_brand();
        let message = escape_html(&brand.text(TEST_PAGE_ACKNOWLEDGE_MESSAGE));
        let inner = format!(
            r#"<section aria-labelledby="acknowledge-heading"><h2 id="acknowledge-heading">{TEST_PAGE_ACKNOWLEDGE_TITLE}</h2><p class="subtitle">{message}</p><div class="mt-6">{ack_form}</div></section>"#
        );
        return Ok(html_link_response(
            StatusCode::OK,
            render_page_shell(TEST_PAGE_ACKNOWLEDGE_TITLE, &inner),
        ));
    }

    let (title, message, button_text) = if ctx.is_observer {
        let t = if ctx.title.is_empty() {
            OBSERVER_ACKNOWLEDGE_LABEL.to_string()
        } else {
            format!("{OBSERVER_ACKNOWLEDGE_LABEL} - {}", ctx.title)
        };
        let noun = ctx.noun_lower();
        let m = format!(
            "You're paged as an observer: the people responding stay on this {noun}. Saying you've seen it does not acknowledge the {noun}."
        );
        (t, m, OBSERVER_ACKNOWLEDGE_LABEL.to_string())
    } else {
        let t = if ctx.title.is_empty() {
            format!("Acknowledge {}", ctx.notification_type)
        } else {
            format!("Acknowledge {} - {}", ctx.notification_type, ctx.title)
        };
        let m = format!("Do you want to acknowledge this {}?", ctx.notification_type);
        let b = format!("Acknowledge {}", ctx.notification_type);
        (t, m, b)
    };

    let details_html = render_record_details(&ctx);
    let ack_form = render_acknowledge_form(&item.id, token, &button_text, false, "acknowledge");
    let view_btn = render_view_details_button(&ctx.view_details_url, &ctx.view_details_text);

    // Embedded "Can't take it? Escalate" block for non-observer responders while the page is still open.
    let pass_on_html = if !ctx.is_observer {
        let preview = state
            .escalation_engine
            .pass_on_preview(&item.execution_log_id, &item.user_id)
            .await?;
        if let Some(ref res) = preview {
            let words = ctx.pass_on_words(state.clock.now());
            let (explanation, warning) = pass_on_wording(res, &ctx, &words);
            let warn_html = warning
                .as_deref()
                .map(|w| render_warning_box(w, "pass-on-warning"))
                .unwrap_or_default();
            let form_html = render_pass_on_form(&item.id, token, res, &words, false);
            format!(
                r#"<div class="section" data-testid="pass-on"><h3>{CANT_TAKE_IT}</h3><p class="subtitle">{}</p>{warn_html}{form_html}</div>"#,
                escape_html(&explanation),
            )
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let inner = format!(
        r#"<section aria-labelledby="acknowledge-heading"><h2 id="acknowledge-heading">{}</h2><p class="subtitle">{}</p>{details_html}<div class="mt-6">{ack_form}{view_btn}</div>{pass_on_html}</section>"#,
        escape_html(&title),
        escape_html(&message),
    );
    Ok(html_link_response(
        StatusCode::OK,
        render_page_shell(&title, &inner),
    ))
}

fn status_of(run: Option<&ExecutionLogRecord>) -> OnCallDutyPolicyStatus {
    run.map_or(OnCallDutyPolicyStatus::ExecutionCompleted, |run| run.status)
}

/// What a press answers when the page or its record was acknowledged, or the record resolved,
/// already: who did, and when.
fn already_acknowledged(
    ctx: &RecordContext,
    item: &UserOnCallLogTimelineRecord,
    run: Option<&ExecutionLogRecord>,
    wants_json: bool,
) -> Response {
    if wants_json {
        return json_link_response(&json!({
            "acknowledged": true,
            "alreadyAcknowledged": true,
            "executionLogId": item.execution_log_id,
            "status": status_of(run),
        }));
    }
    let (heading, message) = answered_heading_and_sentence(ctx, &item.user_id);
    render_view_message(
        StatusCode::OK,
        &heading,
        &message,
        true,
        None,
        Some(ctx),
        None,
    )
}

/// What a press answers that ended the page, but could not acknowledge its record: that it is
/// still open, with the button to press again and the link to it.
fn record_left_open(
    ctx: &RecordContext,
    item: &UserOnCallLogTimelineRecord,
    token: Option<&str>,
    wants_json: bool,
) -> Response {
    let status = StatusCode::SERVICE_UNAVAILABLE;
    let message = format!(
        "Your page has ended, but {} could not be acknowledged and is still open. Please acknowledge it again.",
        ctx.label_in_sentence()
    );
    if wants_json {
        return (
            status,
            json_link_response(&json!({ "acknowledged": false, "message": message })),
        )
            .into_response();
    }
    let heading = format!("{} still open", ctx.notification_type);
    let button_text = format!("Acknowledge {}", ctx.notification_type);
    let inner = format!(
        r#"<section aria-labelledby="message-heading"><h2 id="message-heading">{}</h2><p class="subtitle" data-testid="still-open">{}</p>{}<div class="mt-6">{}{}</div></section>"#,
        escape_html(&heading),
        escape_html(&message),
        render_record_details(ctx),
        render_acknowledge_form(
            &item.id,
            token.unwrap_or_default(),
            &button_text,
            false,
            "acknowledge"
        ),
        render_view_details_button(&ctx.view_details_url, &ctx.view_details_text),
    );
    html_link_response(status, render_page_shell(&heading, &inner))
}

/// `POST /user-notification-log-timeline/acknowledge/:itemId`.
pub async fn handle_acknowledge_post(
    state: &IncidentsDomainState,
    raw_item_id: &str,
    headers: &HeaderMap,
    fields: &HashMap<String, String>,
) -> Result<Response, DomainError> {
    let tid = parse_item_uuid(raw_item_id).ok_or_else(|| {
        DomainError::BadData("Invalid notification timeline item ID.".to_string())
    })?;
    let item = state
        .oncall_store
        .get_user_on_call_log_timeline(&tid)
        .await?
        .ok_or_else(|| {
            DomainError::NotFound("Notification timeline item not found.".to_string())
        })?;
    let token = fields.get(PAGE_LINK_TOKEN_PARAM).map(String::as_str);
    if !is_valid_token(state, &item, token) {
        return Err(DomainError::Forbidden(ACKNOWLEDGE_LINK_REFUSED.to_string()));
    }

    let run = state
        .oncall_store
        .get_execution_log(&item.execution_log_id)
        .await?;
    let ctx = read_record_context(state, &item, run.as_ref()).await?;
    let wants_json = is_json_request(headers);

    // Observer pages mark seen and NEVER acknowledge the execution or the underlying record.
    if ctx.is_observer {
        record_acknowledgement(state, &item).await?;
        if wants_json {
            return Ok(json_link_response(&json!({
                "seen": true,
                "acknowledged": false,
                "isObserver": true,
                "executionLogId": item.execution_log_id,
            })));
        }
        let heading = if ctx.title.is_empty() {
            "Marked as seen".to_string()
        } else {
            format!("Marked as seen - {}", ctx.title)
        };
        let message = format!(
            "You marked {} as seen. The {} is not acknowledged by this.",
            ctx.label_in_sentence(),
            ctx.noun_lower()
        );
        return Ok(render_view_message(
            StatusCode::OK,
            &heading,
            &message,
            true,
            None,
            Some(&ctx),
            None,
        ));
    }

    // Already answered or resolved: do not acknowledge a second time.
    if !ctx.is_test_page && (ctx.is_resolved || ctx.is_acknowledged) {
        return Ok(already_acknowledged(&ctx, &item, run.as_ref(), wants_json));
    }

    let run_now = match record_acknowledgement(state, &item).await? {
        Some(answered) if answered.is_record_left_open => {
            return Ok(record_left_open(&ctx, &item, token, wants_json));
        }
        Some(answered) => {
            if ctx.is_test_page {
                state.notify_test_page_acknowledged(
                    &item.project_id,
                    &item.execution_log_id,
                    &item.user_id,
                    &item.channel,
                );
            }
            Some(answered.run)
        }
        None if ctx.is_test_page => run,
        // Not by this press: another one landing meanwhile answered it, and the page says what is
        // so now, or it was passed on, and nothing was acknowledged.
        None => {
            let store = &state.oncall_store;
            let item = store
                .get_user_on_call_log_timeline(&item.id)
                .await?
                .unwrap_or(item);
            let run = store.get_execution_log(&item.execution_log_id).await?;
            let ctx = read_record_context(state, &item, run.as_ref()).await?;
            if !(ctx.is_resolved || ctx.is_acknowledged) {
                return Err(DomainError::BadData(
                    NOTIFICATION_NOT_ACKNOWLEDGED_MESSAGE.to_string(),
                ));
            }
            return Ok(already_acknowledged(&ctx, &item, run.as_ref(), wants_json));
        }
    };

    if wants_json {
        return Ok(json_link_response(&json!({
            "acknowledged": true,
            "executionLogId": item.execution_log_id,
            "status": status_of(run_now.as_ref()),
        })));
    }

    if ctx.is_test_page {
        return Ok(render_view_message(
            StatusCode::OK,
            TEST_PAGE_ANSWERED_TITLE,
            TEST_PAGE_ANSWERED_MESSAGE,
            true,
            None,
            None,
            None,
        ));
    }

    let heading = if ctx.title.is_empty() {
        "Acknowledged".to_string()
    } else {
        format!("Acknowledged - {}", ctx.title)
    };
    let message = format!("You acknowledged {}.", ctx.label_in_sentence());
    Ok(render_view_message(
        StatusCode::OK,
        &heading,
        &message,
        true,
        None,
        Some(&ctx),
        None,
    ))
}

/// `GET /user-notification-log-timeline/pass-on-page/:itemId`.
pub async fn render_pass_on_page(
    state: &IncidentsDomainState,
    raw_item_id: &str,
    page_token: Option<&str>,
) -> Result<Response, DomainError> {
    let Some(item_id) = parse_item_uuid(raw_item_id) else {
        return Ok(render_link_refusal(
            state,
            StatusCode::BAD_REQUEST,
            LINK_INCOMPLETE_TITLE,
            LINK_INCOMPLETE_MESSAGE,
        ));
    };
    let Some(item) = state
        .oncall_store
        .get_user_on_call_log_timeline(&item_id)
        .await?
    else {
        return Ok(render_link_refusal(
            state,
            StatusCode::NOT_FOUND,
            LINK_NOT_AVAILABLE_TITLE,
            LINK_NOT_AVAILABLE_MESSAGE,
        ));
    };
    let run = state
        .oncall_store
        .get_execution_log(&item.execution_log_id)
        .await?;
    let ctx = read_record_context(state, &item, run.as_ref()).await?;

    let valid_token = page_token.filter(|t| is_valid_token(state, &item, Some(t)));
    let Some(token) = valid_token else {
        let heading = if ctx.title.is_empty() {
            LINK_EXPIRED_TITLE.to_string()
        } else {
            format!("{LINK_EXPIRED_TITLE} - {}", ctx.title)
        };
        return Ok(render_view_message(
            StatusCode::OK,
            &heading,
            PASS_ON_LINK_REFUSED,
            false,
            None,
            (!ctx.is_test_page).then_some(&ctx),
            None,
        ));
    };

    if ctx.is_observer {
        return Ok(render_view_message(
            StatusCode::OK,
            "Nothing to escalate",
            "You're paged as an observer, so there is nothing to escalate.",
            false,
            None,
            Some(&ctx),
            None,
        ));
    }

    let preview = state
        .escalation_engine
        .pass_on_preview_outcome(&item.execution_log_id, &item.user_id)
        .await?;

    Ok(render_pass_on_question(
        &item,
        &ctx,
        token,
        &preview,
        false,
        state.clock.now(),
    ))
}

/// The page that asks before it escalates - or, with nothing to escalate, says why.
/// `is_asking_again`: the level picked was not there to page, which the page says above the levels
/// as they are now (`renderPassOnQuestion`).
fn render_pass_on_question(
    item: &UserOnCallLogTimelineRecord,
    ctx: &RecordContext,
    token: &str,
    preview: &PassOnOutcome,
    is_asking_again: bool,
    now: DateTime<Utc>,
) -> Response {
    let Some(res) = &preview.result else {
        return render_pass_on_outcome_html(ctx, preview, now);
    };
    let words = ctx.pass_on_words(now);
    let (explanation, warning) = pass_on_wording(res, ctx, &words);
    let title = format!("{ESCALATE} {}?", ctx.label_in_sentence());
    let notice = if res.level_choices.len() > 1 {
        format!("{LEVELS_CHANGED_NOTICE} Pick a level and escalate again.")
    } else {
        LEVELS_CHANGED_NOTICE.to_string()
    };
    let notice_html = if is_asking_again {
        render_warning_box(&notice, "pass-on-notice")
    } else {
        String::new()
    };
    let warn_html = warning
        .as_deref()
        .map(|w| render_warning_box(w, "pass-on-warning"))
        .unwrap_or_default();
    let details_html = render_record_details(ctx);
    let pass_on_form = render_pass_on_form(&item.id, token, res, &words, true);
    let ack_instead_text = format!("Acknowledge {} instead", ctx.notification_type);
    let ack_instead_form = render_acknowledge_form(
        &item.id,
        token,
        &ack_instead_text,
        true,
        "acknowledge-instead",
    );

    let inner = format!(
        r#"<section aria-labelledby="pass-on-heading"><h2 id="pass-on-heading">{}</h2><p class="subtitle">{}</p>{notice_html}{warn_html}{details_html}<div class="mt-6">{pass_on_form}</div><div class="mt-4 center">{ack_instead_form}</div></section>"#,
        escape_html(&title),
        escape_html(&explanation),
    );
    html_link_response(StatusCode::OK, render_page_shell(&title, &inner))
}

/// What escalating came to, or why it could not (`renderPassOnAnswer`).
fn render_pass_on_outcome_html(
    ctx: &RecordContext,
    outcome: &PassOnOutcome,
    now: DateTime<Utc>,
) -> Response {
    let words = ctx.pass_on_words(now);
    let (heading, message, warning, is_checked) =
        match outcome.result.as_ref().filter(|_| outcome.passed_on) {
            Some(result) => {
                let (message, warning) = pass_on_wording(result, ctx, &words);
                let is_checked = warning.is_none();
                let heading = format!("{} escalated", ctx.notification_type);
                (heading, message, warning, is_checked)
            }
            None => (
                refusal_heading(outcome.refusal).to_string(),
                words.answer(outcome, Some(&ctx.label())),
                None,
                outcome.refusal == Some(PassOnRefusal::RecordAcknowledged),
            ),
        };
    let heading = if ctx.title.is_empty() {
        heading
    } else {
        format!("{heading} - {}", ctx.title)
    };
    render_view_message(
        StatusCode::OK,
        &heading,
        &message,
        is_checked,
        warning.as_deref(),
        Some(ctx),
        None,
    )
}

/// `POST /user-notification-log-timeline/pass-on/:itemId`.
pub async fn handle_pass_on_post(
    state: &IncidentsDomainState,
    raw_item_id: &str,
    headers: &HeaderMap,
    fields: &HashMap<String, String>,
) -> Result<Response, DomainError> {
    let tid = parse_item_uuid(raw_item_id).ok_or_else(|| {
        DomainError::BadData("Invalid notification timeline item ID.".to_string())
    })?;
    let item = state
        .oncall_store
        .get_user_on_call_log_timeline(&tid)
        .await?
        .ok_or_else(|| {
            DomainError::NotFound("Notification timeline item not found.".to_string())
        })?;
    let token = fields.get(PAGE_LINK_TOKEN_PARAM).map(String::as_str);
    if !is_valid_token(state, &item, token) {
        return Err(DomainError::Forbidden(PASS_ON_LINK_REFUSED.to_string()));
    }

    let run = state
        .oncall_store
        .get_execution_log(&item.execution_log_id)
        .await?;
    let ctx = read_record_context(state, &item, run.as_ref()).await?;
    let wants_json = is_json_request(headers);

    if ctx.is_observer {
        let refused = PassOnOutcome::refused(Some(&item.execution_log_id), PassOnRefusal::PageOver);
        if wants_json {
            return Ok(json_link_response(
                &serde_json::to_value(&refused)
                    .map_err(|e| DomainError::Internal(e.to_string()))?,
            ));
        }
        return Ok(render_view_message(
            StatusCode::OK,
            "Nothing to escalate",
            "You're paged as an observer, so there is nothing to escalate.",
            false,
            None,
            Some(&ctx),
            None,
        ));
    }

    let picked = fields
        .get(PASS_ON_LEVEL_FIELD)
        .or_else(|| fields.get(EARLIER_PASS_ON_LEVEL_FIELD))
        .map(|level| level.trim())
        .filter(|level| !level.is_empty());

    let engine = &state.escalation_engine;
    let (run_id, user_id) = (&item.execution_log_id, &item.user_id);
    let mut outcome = engine
        .pass_on_page(run_id, user_id, picked, Some(&item.id))
        .await?;
    let now = state.clock.now();

    if wants_json {
        let words = ctx.pass_on_words(now);
        outcome.sentence = Some(words.answer(&outcome, Some(&ctx.label())));
        return Ok(json_link_response(
            &serde_json::to_value(&outcome).map_err(|e| DomainError::Internal(e.to_string()))?,
        ));
    }
    // The level picked was not there to page: the person is still being paged, and picks again.
    if let (Some(PassOnRefusal::LevelNotAvailable), Some(token)) = (outcome.refusal, token) {
        let preview = engine.pass_on_preview_outcome(run_id, user_id).await?;
        return Ok(render_pass_on_question(
            &item, &ctx, token, &preview, true, now,
        ));
    }

    Ok(render_pass_on_outcome_html(&ctx, &outcome, now))
}
