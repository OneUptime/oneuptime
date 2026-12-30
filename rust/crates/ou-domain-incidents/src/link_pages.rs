//! Branded HTML link pages for on-call notifications (`UserOnCallLogTimelineAPI.ts`, `#13876`):
//!
//! - `GET /user-notification-log-timeline/acknowledge-page/:itemId` and `GET .../acknowledge/:itemId`
//! - `POST /user-notification-log-timeline/acknowledge/:itemId`
//! - `GET /user-notification-log-timeline/pass-on-page/:itemId`
//! - `POST /user-notification-log-timeline/pass-on/:itemId`
//!
//! Matches Node's `AcknowledgeUserOnCallNotification.ejs`, `PassOnUserOnCallNotification.ejs`,
//! and `ViewMessage.ejs` pages:
//! - Record title, number badge, description, details (`record`), and Dashboard record link;
//! - `/api/user-notification-log-timeline/...` POST form actions carrying the verified `pageToken`
//!   in a hidden input (never acting on GET so mail scanners cannot acknowledge or escalate);
//! - Already-acknowledged and already-resolved pages showing who answered and when (`answer`);
//! - Observer pages ("Mark as seen") that explicitly never acknowledge the record;
//! - Without the message's own token, or once that is over, each of them says so, names the kind
//!   of record and opens it in the Dashboard, which shows it to whoever may read it (#18872);
//! - Pass-on pages with escalation level radio choices (`escalationRuleId`), warnings when
//!   nobody else is left to page, and an "Acknowledge instead" form;
//! - Branded HTML confirmation pages on browser form POST (while preserving JSON responses for
//!   JSON API clients);
//! - `Referrer-Policy: no-referrer` and `Cache-Control: no-store` on every link page response.

mod answer;
mod record;

use crate::call_keypad::record_acknowledgement;
use crate::custom_channel_actions::NOTIFICATION_NOT_ACKNOWLEDGED_MESSAGE;
use crate::escalation::{
    ExecutionLogRecord, OnCallDutyPolicyStatus, PassOnOutcome, PassOnOutcomeKind, PassOnReader,
    PassOnRefusal, PassOnResult, PassOnRuleInfo, PassOnWords, TriggeredRecordKind,
    UserOnCallLogTimelineRecord,
};
use crate::page_links::{is_valid_page_link_token, PAGE_LINK_TOKEN_PARAM};
use crate::policy_runs::execute_pending::PendingRecordKind;
use crate::state::{
    is_acknowledged_among, is_resolved_among, DomainError, EpisodeKind, IncidentsDomainState,
    PersonInWords, StateTimelineRecordKind,
};
use answer::{read_ending, read_taken_before, Ended, RecordLabels, Standing};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use ou_notifications::{installation_brand, InstallationBrand};
use record::{read_details, shortened, Detail};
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

/// Whether a browser asks, which shows its person whatever it is answered with.
fn is_browser(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().contains("text/html"))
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

/// What a message tells of its record without the record being read: which kind it is, and where
/// it opens in the Dashboard.
struct RecordLink {
    notification_type: &'static str,
    /// Empty where there is no record to open, as for a test page.
    view_details_url: String,
    view_details_text: String,
    is_observer: bool,
    is_test_page: bool,
}

impl RecordLink {
    fn of(
        state: &IncidentsDomainState,
        item: &UserOnCallLogTimelineRecord,
        run: Option<&ExecutionLogRecord>,
    ) -> Self {
        let record_kind = run.map_or(TriggeredRecordKind::Incident, |r| r.record_kind);
        let record_id = run.map(|r| r.record_id.as_str()).unwrap_or("");
        let is_test_page =
            run.is_some_and(|r| r.is_test_page) || record_kind == TriggeredRecordKind::TestPage;
        let (dashboard_path, notification_type) = match dashboard_path_and_type(record_kind) {
            Some((path, name)) if !is_test_page => (Some(path), name),
            _ => (None, "Test Page"),
        };
        let view_details_url = match dashboard_path {
            Some(path) if !record_id.is_empty() => {
                let base = public_base_url(state);
                format!("{base}/dashboard/{}/{path}/{record_id}", item.project_id)
            }
            _ => String::new(),
        };
        Self {
            notification_type,
            view_details_url,
            view_details_text: format!("View {notification_type}"),
            is_observer: item.is_observer || run.is_some_and(|r| r.is_observer_page),
            is_test_page,
        }
    }

    /// Which kind of record the link was for, to follow the sentence that refuses it.
    fn was_for(&self) -> String {
        let kind = self.notification_type.to_lowercase();
        if self.is_test_page {
            format!(" This link was for a {kind}.")
        } else if self.view_details_url.is_empty() {
            String::new()
        } else {
            let sentence = format!(
                " This link was for an {kind}. You can open the {kind} in OneUptime when you are signed in."
            );
            installation_brand().text(&sentence).into_owned()
        }
    }
}

struct RecordContext {
    notification_type: String,
    title: String,
    resource_number: String,
    description: String,
    details: Vec<Detail>,
    view_details_url: String,
    view_details_text: String,
    is_observer: bool,
    is_test_page: bool,
    /// How the page ended. None while it waits for an answer.
    ended: Option<Ended>,
    /// The person the page went to, who reads it.
    reader: PersonInWords,
}

impl RecordContext {
    /// The words about escalating the page, for the person it went to.
    fn pass_on_words(&self, now: DateTime<Utc>) -> PassOnWords<'_> {
        PassOnWords::on_screen(PassOnReader::new(&self.reader, now))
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

    /// `heading`, with what the page is about: "Already resolved - Checkout is down".
    fn titled(&self, heading: &str) -> String {
        if self.title.is_empty() {
            heading.to_string()
        } else {
            format!("{heading} - {}", self.title)
        }
    }

    /// Who ended the page, and when, for the start of a sentence.
    fn told(&self, ended: &Ended, now: DateTime<Utc>) -> String {
        let (at_start, inside) = (self.label(), self.label_in_sentence());
        let record = RecordLabels {
            at_start: &at_start,
            inside: &inside,
        };
        ended.words(record, self.is_observer, &self.pass_on_words(now))
    }
}

/// What a record is called, and where it stands.
#[derive(Default)]
struct KnownRecord {
    title: String,
    number: String,
    description: String,
    standing: Standing,
}

/// The record a page is about. None for one that is gone.
async fn read_known_record(
    state: &IncidentsDomainState,
    kind: TriggeredRecordKind,
    record_id: &str,
) -> Result<Option<KnownRecord>, DomainError> {
    let store = &state.incidents_store;
    let numbered = |with_prefix: String, number: i64| {
        if !with_prefix.trim().is_empty() {
            with_prefix
        } else if number > 0 {
            format!("#{number}")
        } else {
            String::new()
        }
    };
    let (mut known, states_of, project_id, state_id) = match kind {
        TriggeredRecordKind::Incident => {
            let Some(found) = store.get_incident(record_id).await? else {
                return Ok(None);
            };
            let known = KnownRecord {
                title: found.title,
                number: numbered(found.incident_number_with_prefix, found.incident_number),
                description: found.description,
                standing: Standing::default(),
            };
            let states_of = StateTimelineRecordKind::Incident;
            let state_id = found.current_incident_state_id;
            (known, states_of, found.project_id, state_id)
        }
        TriggeredRecordKind::Alert => {
            let Some(found) = store.get_alert(record_id).await? else {
                return Ok(None);
            };
            let known = KnownRecord {
                title: found.title,
                number: numbered(found.alert_number_with_prefix, found.alert_number),
                description: found.description,
                standing: Standing::default(),
            };
            let states_of = StateTimelineRecordKind::Alert;
            (
                known,
                states_of,
                found.project_id,
                found.current_alert_state_id,
            )
        }
        TriggeredRecordKind::IncidentEpisode | TriggeredRecordKind::AlertEpisode => {
            let (episodes, states_of) = if kind == TriggeredRecordKind::IncidentEpisode {
                (EpisodeKind::Incident, StateTimelineRecordKind::Incident)
            } else {
                (EpisodeKind::Alert, StateTimelineRecordKind::Alert)
            };
            let Some(found) = store.get_episode(episodes, record_id).await? else {
                return Ok(None);
            };
            let known = KnownRecord {
                title: found.title,
                number: numbered(found.episode_number_with_prefix, found.episode_number),
                description: found.description.unwrap_or_default(),
                standing: Standing {
                    is_acknowledged: false,
                    is_resolved: found.resolved_at.is_some(),
                },
            };
            (known, states_of, found.project_id, found.current_state_id)
        }
        TriggeredRecordKind::TestPage => return Ok(None),
    };
    let states = store.list_states(&project_id, states_of).await?;
    known.standing.is_acknowledged = is_acknowledged_among(&states, &state_id);
    known.standing.is_resolved |= is_resolved_among(&states, &state_id);
    Ok(Some(known))
}

/// What the page tells of its record besides its name. Nothing when that cannot be read: nobody
/// is kept from answering their page by it.
async fn details_of(
    state: &IncidentsDomainState,
    run: &ExecutionLogRecord,
    reader: &PersonInWords,
) -> Vec<Detail> {
    let (Some(pool), Some(kind), Ok(project_id), Ok(record_id)) = (
        state.incidents_store.pg_pool(),
        PendingRecordKind::of(run.record_kind),
        Uuid::parse_str(&run.project_id),
        Uuid::parse_str(&run.record_id),
    ) else {
        return Vec::new();
    };
    read_details(pool, project_id, (kind, record_id), reader)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%record_id, %error, "Could not read the details of the record of a page: its page shows none.");
            Vec::new()
        })
}

async fn read_record_context(
    state: &IncidentsDomainState,
    item: &UserOnCallLogTimelineRecord,
    run: Option<&ExecutionLogRecord>,
) -> Result<RecordContext, DomainError> {
    let RecordLink {
        notification_type,
        view_details_url,
        view_details_text,
        is_observer,
        is_test_page,
    } = RecordLink::of(state, item, run);
    let reader = state.oncall_store.reader_of(&item.user_id).await?;

    let paged_as = run.map(|r| r.trigger_title.clone()).unwrap_or_default();
    let (known, details) = match run.filter(|r| !is_test_page && !r.record_id.is_empty()) {
        Some(run) => (
            read_known_record(state, run.record_kind, &run.record_id).await?,
            details_of(state, run, &reader).await,
        ),
        None => (None, Vec::new()),
    };
    let known = known.unwrap_or_default();
    let ended = read_ending(state, item, run, known.standing).await?;

    Ok(RecordContext {
        notification_type: notification_type.to_string(),
        // One that is gone is called what it was called as it paged.
        title: Some(known.title)
            .filter(|title| !title.trim().is_empty())
            .unwrap_or(paged_as),
        resource_number: known.number,
        description: shortened(&known.description),
        details,
        view_details_url,
        view_details_text,
        is_observer,
        is_test_page,
        ended,
        reader,
    })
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
<meta name="referrer" content="no-referrer">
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
.description {{ white-space: pre-line; }}
.swatch {{ display: inline-block; width: 0.625rem; height: 0.625rem; margin-right: 0.5rem; border-radius: 9999px; }}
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
            r#"<p class="subtitle description">{}</p>"#,
            escape_html(&ctx.description)
        ));
    }
    if !ctx.details.is_empty() {
        inner.push_str(r#"<dl class="details">"#);
        for detail in &ctx.details {
            let swatch = detail.color.as_deref().map(|color| {
                let color = escape_html(color);
                format!(r#"<span class="swatch" style="background-color: {color}"></span>"#)
            });
            inner.push_str(&format!(
                "<div><dt>{}</dt><dd>{}{}</dd></div>",
                escape_html(&detail.label),
                swatch.unwrap_or_default(),
                escape_html(&detail.value)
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

/// Why a link leads to no message.
#[derive(Debug, Clone, Copy)]
enum LinkFault {
    Incomplete,
    NotAvailable,
}

impl LinkFault {
    /// The page a person reads, with the way to OneUptime itself.
    fn page(self, state: &IncidentsDomainState) -> Response {
        let (status, title, message) = match self {
            Self::Incomplete => (
                StatusCode::BAD_REQUEST,
                LINK_INCOMPLETE_TITLE,
                LINK_INCOMPLETE_MESSAGE,
            ),
            Self::NotAvailable => (
                StatusCode::NOT_FOUND,
                LINK_NOT_AVAILABLE_TITLE,
                LINK_NOT_AVAILABLE_MESSAGE,
            ),
        };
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

    /// What a press of its button is answered with: the page in a browser, else the error.
    fn of_press(
        self,
        state: &IncidentsDomainState,
        headers: &HeaderMap,
    ) -> Result<Response, DomainError> {
        if is_browser(headers) {
            return Ok(self.page(state));
        }
        Err(match self {
            Self::Incomplete => {
                DomainError::BadData("Invalid notification timeline item ID.".to_string())
            }
            Self::NotAvailable => {
                DomainError::NotFound("Notification timeline item not found.".to_string())
            }
        })
    }
}

/// The message a link leads to, or why it leads to none.
async fn read_linked(
    state: &IncidentsDomainState,
    raw_item_id: &str,
) -> Result<Result<UserOnCallLogTimelineRecord, LinkFault>, DomainError> {
    let Some(item_id) = parse_item_uuid(raw_item_id) else {
        return Ok(Err(LinkFault::Incomplete));
    };
    let store = &state.oncall_store;
    let item = store.get_user_on_call_log_timeline(&item_id).await?;
    Ok(item.ok_or(LinkFault::NotAvailable))
}

/// The page of a message whose page is over: who ended it, and when.
fn render_ended(ctx: &RecordContext, ended: &Ended, now: DateTime<Utc>) -> Response {
    render_view_message(
        StatusCode::OK,
        &ctx.titled(ended.heading(ctx.is_observer)),
        &format!("{}.", ctx.told(ended, now)),
        true,
        None,
        Some(ctx),
        None,
    )
}

fn refusal_heading(refusal: Option<PassOnRefusal>) -> &'static str {
    match refusal {
        Some(PassOnRefusal::RecordAcknowledged) => "Already acknowledged",
        Some(PassOnRefusal::AlreadyPassedOn) => "Already escalated",
        Some(PassOnRefusal::LevelNotAvailable) => "Not escalated",
        Some(PassOnRefusal::PageOver | PassOnRefusal::NotPaged | PassOnRefusal::ObserverPage)
        | None => "Nothing to escalate",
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
    let not_paged_again = format!(
        "This policy will not page you again for this {}.",
        ctx.noun_lower()
    );
    if result.outcome == PassOnOutcomeKind::PagingStopped {
        return (not_paged_again, Some(sentence));
    }
    if result.level_choices.len() > 1 {
        return (format!("{PICK_LEVEL_SENTENCE} {not_paged_again}"), None);
    }
    (format!("{sentence} {not_paged_again}"), None)
}

/// Why the link of a message cannot acknowledge its page.
const fn acknowledge_refusal(is_observer: bool) -> &'static str {
    if is_observer {
        OBSERVER_LINK_REFUSED
    } else {
        ACKNOWLEDGE_LINK_REFUSED
    }
}

/// The page of a link without its message's token, or with one that is over: why it opens
/// nothing (`refusal`, for an observer or not), which kind of record it was for, and the button
/// that opens that in the Dashboard. The record itself is not read for it.
async fn render_expired(
    state: &IncidentsDomainState,
    item: &UserOnCallLogTimelineRecord,
    status: StatusCode,
    refusal: fn(bool) -> &'static str,
) -> Result<Response, DomainError> {
    let store = &state.oncall_store;
    let run = store.get_execution_log(&item.execution_log_id).await?;
    let link = RecordLink::of(state, item, run.as_ref());
    let message = format!("{}{}", refusal(link.is_observer), link.was_for());
    let button = (
        link.view_details_url.as_str(),
        link.view_details_text.as_str(),
    );
    Ok(render_view_message(
        status,
        LINK_EXPIRED_TITLE,
        &message,
        false,
        None,
        None,
        Some(button),
    ))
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
    let item = match read_linked(state, raw_item_id).await? {
        Ok(item) => item,
        Err(fault) => return Ok(fault.page(state)),
    };
    let valid_token = page_token.filter(|t| is_valid_token(state, &item, Some(t)));
    let Some(token) = valid_token else {
        return render_expired(state, &item, StatusCode::OK, acknowledge_refusal).await;
    };
    let run = state
        .oncall_store
        .get_execution_log(&item.execution_log_id)
        .await?;
    let ctx = read_record_context(state, &item, run.as_ref()).await?;

    // Test page already answered.
    if ctx.is_test_page && ctx.ended.is_some() {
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
    if let Some(ended) = &ctx.ended {
        return Ok(render_ended(&ctx, ended, state.clock.now()));
    }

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
        let t = ctx.titled(OBSERVER_ACKNOWLEDGE_LABEL);
        let noun = ctx.noun_lower();
        let m = format!(
            "You're paged as an observer: the people responding stay on this {noun}. Saying you've seen it does not acknowledge the {noun}."
        );
        (t, m, OBSERVER_ACKNOWLEDGE_LABEL.to_string())
    } else {
        let b = format!("Acknowledge {}", ctx.notification_type);
        let t = ctx.titled(&b);
        let m = format!("Do you want to acknowledge this {}?", ctx.notification_type);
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

/// The message, its run and what its page shows, as they are now.
async fn read_now(
    state: &IncidentsDomainState,
    item: &UserOnCallLogTimelineRecord,
) -> Result<
    (
        UserOnCallLogTimelineRecord,
        Option<ExecutionLogRecord>,
        RecordContext,
    ),
    DomainError,
> {
    let store = &state.oncall_store;
    let item = store
        .get_user_on_call_log_timeline(&item.id)
        .await?
        .unwrap_or_else(|| item.clone());
    let run = store.get_execution_log(&item.execution_log_id).await?;
    let ctx = read_record_context(state, &item, run.as_ref()).await?;
    Ok((item, run, ctx))
}

/// What the page shows once its button was pressed: the record as it is now. As it was `before`
/// when that cannot be read, for what the button did stands.
async fn context_after(
    state: &IncidentsDomainState,
    item: &UserOnCallLogTimelineRecord,
    before: RecordContext,
) -> RecordContext {
    match read_now(state, item).await {
        Ok((_, _, now)) => now,
        Err(error) => {
            tracing::warn!(notification_id = %item.id, %error, "Could not read a page again after its button was pressed: it shows its record as it was.");
            before
        }
    }
}

/// What a press answers when the page or its record was acknowledged, or the record resolved,
/// already: who did, and when.
fn already_acknowledged(
    ctx: &RecordContext,
    ended: &Ended,
    item: &UserOnCallLogTimelineRecord,
    run: Option<&ExecutionLogRecord>,
    now: DateTime<Utc>,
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
    render_ended(ctx, ended, now)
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
    let item = match read_linked(state, raw_item_id).await? {
        Ok(item) => item,
        Err(fault) => return fault.of_press(state, headers),
    };
    let token = fields.get(PAGE_LINK_TOKEN_PARAM).map(String::as_str);
    if !is_valid_token(state, &item, token) {
        if !is_browser(headers) {
            return Err(DomainError::Forbidden(ACKNOWLEDGE_LINK_REFUSED.to_string()));
        }
        return render_expired(state, &item, StatusCode::FORBIDDEN, acknowledge_refusal).await;
    }

    let run = state
        .oncall_store
        .get_execution_log(&item.execution_log_id)
        .await?;
    let ctx = read_record_context(state, &item, run.as_ref()).await?;
    let wants_json = is_json_request(headers);

    // Observer pages mark seen and NEVER acknowledge the execution or the underlying record.
    if ctx.is_observer {
        let is_new = record_acknowledgement(state, &item).await?.is_some();
        if wants_json {
            return Ok(json_link_response(&json!({
                "seen": true,
                "acknowledged": false,
                "isObserver": true,
                "executionLogId": item.execution_log_id,
            })));
        }
        if let Some(ended) = ctx.ended.as_ref().filter(|_| !is_new) {
            return Ok(render_ended(&ctx, ended, state.clock.now()));
        }
        let ctx = context_after(state, &item, ctx).await;
        let message = format!(
            "You marked {} as seen. The {} is not acknowledged by this.",
            ctx.label_in_sentence(),
            ctx.noun_lower()
        );
        return Ok(render_view_message(
            StatusCode::OK,
            &ctx.titled("Marked as seen"),
            &message,
            true,
            None,
            Some(&ctx),
            None,
        ));
    }

    // Already answered or resolved: do not acknowledge a second time.
    if let Some(ended) = ctx.ended.as_ref().filter(|_| !ctx.is_test_page) {
        let now = state.clock.now();
        return Ok(already_acknowledged(
            &ctx,
            ended,
            &item,
            run.as_ref(),
            now,
            wants_json,
        ));
    }

    let mut taken_before = None;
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
            taken_before = answered.taken_before;
            Some(answered.run)
        }
        None if ctx.is_test_page => run,
        // Not by this press: another one landing meanwhile answered it, and the page says what is
        // so now, or it was passed on, and nothing was acknowledged.
        None => {
            let (item, run, ctx) = read_now(state, &item).await?;
            let Some(ended) = &ctx.ended else {
                if !is_browser(headers) {
                    return Err(DomainError::BadData(
                        NOTIFICATION_NOT_ACKNOWLEDGED_MESSAGE.to_string(),
                    ));
                }
                return Ok(render_view_message(
                    StatusCode::BAD_REQUEST,
                    &ctx.titled("Not acknowledged"),
                    NOTIFICATION_NOT_ACKNOWLEDGED_MESSAGE,
                    false,
                    None,
                    Some(&ctx),
                    None,
                ));
            };
            let now = state.clock.now();
            return Ok(already_acknowledged(
                &ctx,
                ended,
                &item,
                run.as_ref(),
                now,
                wants_json,
            ));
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

    let ctx = context_after(state, &item, ctx).await;
    let (heading, message) = match run_now.as_ref().zip(taken_before.as_ref()) {
        Some((run, taken)) => {
            let ended = read_taken_before(state, &item.user_id, run, taken).await;
            let told = ended.map(|ended| ctx.told(&ended, state.clock.now()));
            let was_taken = told.unwrap_or_else(|| format!("{} was deleted", ctx.label()));
            let message = format!("Your page is answered. {was_taken}.");
            ("Page answered", message)
        }
        None => {
            let message = format!("You acknowledged {}.", ctx.label_in_sentence());
            ("Acknowledged", message)
        }
    };
    Ok(render_view_message(
        StatusCode::OK,
        &ctx.titled(heading),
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
    let item = match read_linked(state, raw_item_id).await? {
        Ok(item) => item,
        Err(fault) => return Ok(fault.page(state)),
    };
    let valid_token = page_token.filter(|t| is_valid_token(state, &item, Some(t)));
    let Some(token) = valid_token else {
        return render_expired(state, &item, StatusCode::OK, |_| PASS_ON_LINK_REFUSED).await;
    };
    let run = state
        .oncall_store
        .get_execution_log(&item.execution_log_id)
        .await?;
    let ctx = read_record_context(state, &item, run.as_ref()).await?;

    let run_id = &item.execution_log_id;
    let preview = if ctx.is_observer {
        PassOnOutcome::refused(Some(run_id), PassOnRefusal::ObserverPage)
    } else {
        let engine = &state.escalation_engine;
        engine
            .pass_on_preview_outcome(run_id, &item.user_id)
            .await?
    };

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
    let is_taken = outcome.refusal == Some(PassOnRefusal::RecordAcknowledged);
    let (heading, message, warning, is_checked) =
        match outcome.result.as_ref().filter(|_| outcome.passed_on) {
            Some(result) => {
                let (message, warning) = pass_on_wording(result, ctx, &words);
                let is_checked = warning.is_none();
                let heading = format!("{} escalated", ctx.notification_type);
                (heading, message, warning, is_checked)
            }
            None => match ctx.ended.as_ref().filter(|_| is_taken) {
                Some(ended) => (
                    ended.heading(false).to_string(),
                    format!("{}, so there is nothing to escalate.", ctx.told(ended, now)),
                    None,
                    true,
                ),
                None => (
                    refusal_heading(outcome.refusal).to_string(),
                    words.answer(outcome, Some(&ctx.label())),
                    None,
                    is_taken,
                ),
            },
        };
    render_view_message(
        StatusCode::OK,
        &ctx.titled(&heading),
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
    let item = match read_linked(state, raw_item_id).await? {
        Ok(item) => item,
        Err(fault) => return fault.of_press(state, headers),
    };
    let token = fields.get(PAGE_LINK_TOKEN_PARAM).map(String::as_str);
    if !is_valid_token(state, &item, token) {
        if !is_browser(headers) {
            return Err(DomainError::Forbidden(PASS_ON_LINK_REFUSED.to_string()));
        }
        return render_expired(state, &item, StatusCode::FORBIDDEN, |_| {
            PASS_ON_LINK_REFUSED
        })
        .await;
    }

    let run = state
        .oncall_store
        .get_execution_log(&item.execution_log_id)
        .await?;
    let ctx = read_record_context(state, &item, run.as_ref()).await?;
    let wants_json = is_json_request(headers);

    let picked = fields
        .get(PASS_ON_LEVEL_FIELD)
        .or_else(|| fields.get(EARLIER_PASS_ON_LEVEL_FIELD))
        .map(|level| level.trim())
        .filter(|level| !level.is_empty());

    let engine = &state.escalation_engine;
    let (run_id, user_id) = (&item.execution_log_id, &item.user_id);
    let mut outcome = if ctx.is_observer {
        PassOnOutcome::refused(Some(run_id), PassOnRefusal::ObserverPage)
    } else {
        engine
            .pass_on_page(run_id, user_id, picked, Some(&item.id))
            .await?
    };
    let now = state.clock.now();

    if wants_json {
        let words = ctx.pass_on_words(now);
        outcome.sentence = Some(words.answer(&outcome, Some(&ctx.label())));
        return Ok(json_link_response(
            &serde_json::to_value(&outcome).map_err(|e| DomainError::Internal(e.to_string()))?,
        ));
    }
    let ctx = context_after(state, &item, ctx).await;
    // The level picked was not there to page: the person is still being paged, and picks again.
    if let (Some(PassOnRefusal::LevelNotAvailable), Some(token)) = (outcome.refusal, token) {
        let preview = engine.pass_on_preview_outcome(run_id, user_id).await?;
        return Ok(render_pass_on_question(
            &item, &ctx, token, &preview, true, now,
        ));
    }

    Ok(render_pass_on_outcome_html(&ctx, &outcome, now))
}

#[cfg(test)]
mod tests {
    use super::render_page_shell;

    /// On-call link pages carry a signed `pageToken` in their URL query string (#13780, #21225):
    /// `<meta name="referrer" content="no-referrer">` must come right after `<meta charset="utf-8">`
    /// and ahead of every `<link>`, `<img>`, `<a>`, `<form>`, and `<script>` so browsers never
    /// send the token in a `Referer` header even if an intermediary strips HTTP headers.
    #[test]
    fn page_shell_places_no_referrer_meta_first_in_head() -> Result<(), Box<dyn std::error::Error>>
    {
        let html = render_page_shell(
            "Acknowledge Incident",
            r#"<a href="https://example.com/dashboard">Open</a><form method="POST" action="/api/ack"></form>"#,
        );
        let charset = html
            .find(r#"<meta charset="utf-8">"#)
            .ok_or("missing charset meta")?;
        let referrer = html
            .find(r#"<meta name="referrer" content="no-referrer">"#)
            .ok_or("missing no-referrer meta")?;
        let head_end = html.find("</head>").ok_or("missing </head>")?;
        assert!(charset < referrer && referrer < head_end);
        for subresource in ["<link ", "<img ", "<a ", "<form ", "<script "] {
            if let Some(pos) = html.find(subresource) {
                assert!(
                    referrer < pos,
                    "no-referrer meta must precede {subresource} in rendered link page"
                );
            }
        }
        Ok(())
    }
}
