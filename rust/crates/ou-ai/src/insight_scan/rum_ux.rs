//! What AI Insights' three detectors of a web or mobile app's users share (Node's
//! `Detectors/RumUxHelpers`): [`super::rum_frustration`], [`super::rum_web_vitals`] and the
//! product funnel's.
//!
//! Every read is of one project, bounded, and finds nothing rather than failing: a project
//! without RUM, or a table a server does not have yet, never stops the scan.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement, TimeoutOverflowMode};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::clickhouse_time;
use super::exception_text::slice_utf16;
use crate::governance::untrusted_line;
use crate::recent_changes::{first_value, ChangeFields};
use crate::suspect_commits::short_commit_sha;

/// The most RUM applications one scan reads (`RUM_UX_MAX_APPLICATIONS_PER_SCAN`).
pub const RUM_UX_MAX_APPLICATIONS_PER_SCAN: i64 = 100;
/// The most change events read for a release (`RUM_UX_MAX_CHANGE_EVENTS_READ`).
pub const RUM_UX_MAX_CHANGE_EVENTS_READ: u32 = 50;
/// The longest text from telemetry an insight quotes (`RUM_UX_MAX_QUOTED_TEXT_LENGTH`).
pub const RUM_UX_MAX_QUOTED_TEXT_LENGTH: usize = 120;

/// How long a read may take, and that it fails rather than answer part
/// (`INTERACTIVE_READ_TIME_LIMIT`).
const READ_TIME_LIMIT_SECONDS: u32 = 45;

/// The changes OneUptime made itself (`ChangeEventSource.OneUptimeAi`,
/// `ChangeEventSource.Runbook`): never a release of the app.
const OWN_CHANGE_SOURCES: [&str; 2] = ["oneuptime-ai", "runbook"];

/// The resource a change event is of (`ChangeEventAttribute.ResourceId`).
const RESOURCE_ID_KEYS: &[&str] = &["oneuptime.resource.id"];

/// The settings of an interactive read (`getQuerySettings(INTERACTIVE_READ_TIME_LIMIT)`).
pub(crate) fn interactive_read_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(READ_TIME_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}

/// The app's version a session was recorded with (`PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL`):
/// the one a web page gave the browser recorder, else a mobile app's, which it reports as the
/// browser's version; none ('') otherwise.
pub const PRODUCT_ANALYTICS_SOURCE_APP_VERSION_SQL: &str = "multiIf(appVersion != '', toString(appVersion), recorderKind = 'rn-view-tree' AND browserVersion != 'unknown', toString(browserVersion), '')";

/// The page a stored URL is (`productAnalyticsPageOfUrlSql`): its path, and for a hash router
/// the route the scrubber keeps in the fragment ("#/orders", "#!/orders") after the page's own
/// path without its last "/". `url` is a column or a lambda argument, never a value.
pub fn product_analytics_page_of_url_sql(url: &str) -> String {
    let fragment = format!("fragment({url})");
    let route = format!(
        "splitByChar('?', multiIf(startsWith({fragment}, '/'), {fragment}, startsWith({fragment}, '!/'), substring({fragment}, 2), ''))[1]"
    );
    let path = format!("path({url})");
    format!(
        "if({route} = '', {path}, concat(if(endsWith({path}, '/'), substring({path}, 1, length({path}) - 1), {path}), {route}))"
    )
}

/// One RUM application a scan reads (`ActiveRumApplication`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveRumApplication {
    /// Its id, as text.
    pub id: String,
    /// Its id.
    pub object_id: Uuid,
    /// Its name; its identifier or id when it has none.
    pub name: String,
    /// Its identifier; its name when it has none.
    pub app_identifier: String,
}

/// JavaScript's `String.prototype.trim`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(crate::llm::is_js_white_space)
}

/// The adaptive tuning's multiplier, 1 when it would make a detector more sensitive than its
/// own thresholds (`normalizeSensitivityMultiplier`).
pub fn normalize_sensitivity_multiplier(multiplier: f64) -> f64 {
    if multiplier.is_finite() && multiplier > 1.0 {
        multiplier
    } else {
        1.0
    }
}

/// `^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$`, in either case.
fn is_uuid_segment(segment: &str) -> bool {
    let groups: Vec<&str> = segment.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(group, length)| {
            group.len() == length && group.chars().all(|c| c.is_ascii_hexdigit())
        })
}

/// `^[0-9a-f]{16,}$`, in either case.
fn is_long_hex_segment(segment: &str) -> bool {
    segment.len() >= 16 && segment.chars().all(|c| c.is_ascii_hexdigit())
}

/// `^\d+$`.
fn is_numeric_segment(segment: &str) -> bool {
    !segment.is_empty() && segment.chars().all(|c| c.is_ascii_digit())
}

/// `^https?:\/\/`, in any case.
fn is_http_url(text: &str) -> bool {
    let lower = text.get(..8).unwrap_or(text).to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// A RUM route as one key of a finding (`normalizeRumRouteForFingerprint`): its path without
/// the scheme, host, query and a fragment that is no route, without a trailing "/", each id in
/// it (a UUID, a long hex or a number) as ":id" so `/orders/123` and `/orders/456` are one
/// finding, in lower case and at most 160 characters long.
pub fn normalize_rum_route_for_fingerprint(raw_route: &str) -> String {
    let trimmed = js_trim(raw_route);
    if trimmed.is_empty() {
        return "/".to_string();
    }
    let mut path_part = trimmed.to_string();

    if is_http_url(&path_part) {
        if let Ok(parsed) = url::Url::parse(&path_part) {
            let hash = parsed.fragment().unwrap_or_default();
            let hash_route = if hash.starts_with('/') || hash.starts_with("!/") {
                hash.strip_prefix('!')
                    .unwrap_or(hash)
                    .split('?')
                    .next()
                    .unwrap_or_default()
                    .to_string()
            } else {
                String::new()
            };
            let base_path = match parsed.path() {
                "" => "/",
                path => path,
            };
            path_part = if hash_route.is_empty() {
                base_path.to_string()
            } else {
                format!("{}{hash_route}", base_path.trim_end_matches('/'))
            };
        }
    }

    // The query string, and a fragment that is no route.
    if let Some(query) = path_part.find('?') {
        path_part.truncate(query);
    }
    if let Some(hash) = path_part.find('#') {
        let after_hash = &path_part[hash + 1..];
        if after_hash.starts_with('/') || after_hash.starts_with("!/") {
            let base = path_part[..hash].trim_end_matches('/');
            path_part = format!(
                "{base}{}",
                after_hash.strip_prefix('!').unwrap_or(after_hash)
            );
        } else {
            path_part.truncate(hash);
        }
    }

    if !path_part.starts_with('/') {
        path_part = format!("/{path_part}");
    }

    // Repeated slashes as one, and no trailing slash but the root's.
    let mut collapsed = String::with_capacity(path_part.len());
    for character in path_part.chars() {
        if character == '/' && collapsed.ends_with('/') {
            continue;
        }
        collapsed.push(character);
    }
    if collapsed.len() > 1 && collapsed.ends_with('/') {
        collapsed.pop();
    }

    let segments: Vec<String> = collapsed
        .split('/')
        .enumerate()
        .map(|(index, segment)| {
            if index == 0 || segment.is_empty() {
                String::new()
            } else if is_uuid_segment(segment)
                || is_long_hex_segment(segment)
                || is_numeric_segment(segment)
            {
                ":id".to_string()
            } else {
                segment.to_lowercase()
            }
        })
        .collect();
    let joined = segments.join("/");
    let normalized = if joined.is_empty() { "/" } else { &joined };
    slice_utf16(normalized, 160).to_string()
}

/// Text from telemetry (a route, an app's name, a funnel's, a change's title) as an inline code
/// span (`formatCodeSpan`).
pub fn format_code_span(value: &str, max_length: usize) -> String {
    format!("`{}`", untrusted_line(value, max_length).replace('`', "'"))
}

/// `formatCodeSpan` at its default length.
pub fn code_span(value: &str) -> String {
    format_code_span(value, RUM_UX_MAX_QUOTED_TEXT_LENGTH)
}

/// JavaScript's `Number(value)` of a ClickHouse JSON value: none for null, an empty text, or
/// anything that is no finite number.
fn number_of(value: Option<&Value>) -> Option<f64> {
    let number = match value? {
        Value::Null => return None,
        Value::Number(number) => number.as_f64()?,
        Value::String(text) if text.is_empty() => return None,
        Value::String(text) => ou_telemetry::inventory::js::js_number(text),
        Value::Bool(flag) => {
            if *flag {
                1.0
            } else {
                0.0
            }
        }
        _ => return None,
    };
    number.is_finite().then_some(number)
}

/// A row's number, 0 when it holds none (`readFiniteNumber`).
pub fn read_finite_number(row: &Value, key: &str) -> f64 {
    number_of(row.get(key)).unwrap_or(0.0)
}

/// A row's number, or none (`readOptionalFiniteNumber`).
pub fn read_optional_finite_number(row: &Value, key: &str) -> Option<f64> {
    number_of(row.get(key))
}

/// A row's count: its number rounded down, 0 when it is none or not above 0
/// (`readNonNegativeInt`).
pub fn read_non_negative_int(row: &Value, key: &str) -> u64 {
    let number = read_finite_number(row, key);
    if number > 0.0 {
        number.floor() as u64
    } else {
        0
    }
}

/// A row's text, trimmed (`readTrimmedString`).
pub fn read_trimmed_string(row: &Value, key: &str) -> String {
    match row.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => js_trim(text).to_string(),
        Some(other) => js_trim(&other.to_string()).to_string(),
    }
}

/// A row's texts: each once, trimmed, the empty ones left out, at most `max_items`
/// (`readStringArray`).
pub fn read_string_array(row: &Value, key: &str, max_items: usize) -> Vec<String> {
    let Some(Value::Array(items)) = row.get(key) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for item in items {
        if let Value::String(text) = item {
            let trimmed = js_trim(text);
            if !trimmed.is_empty() && !out.iter().any(|seen| seen == trimmed) {
                out.push(trimmed.to_string());
                if out.len() >= max_items {
                    break;
                }
            }
        }
    }
    out
}

/// JavaScript's `Math.round`: half up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `value` to `decimals` places, as `Math.round(value * 10^decimals) / 10^decimals`; 0 for
/// what is no finite number (`roundTo`).
pub fn round_to(value: f64, decimals: i32) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    let factor = 10_f64.powi(decimals);
    js_round(value * factor) / factor
}

/// A JavaScript number as Node stored it in an insight's evidence.
pub(crate) fn js_number(value: f64) -> Value {
    ou_telemetry::inventory::js::js_number_value(value)
}

/// The project's RUM applications that are not archived, the newest first
/// (`loadActiveRumApplications`): none when they cannot be read.
pub async fn load_active_rum_applications(
    pool: &PgPool,
    project_id: Uuid,
) -> Vec<ActiveRumApplication> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "appIdentifier" FROM "RumApplication"
            WHERE "projectId" = $1 AND "isArchived" = FALSE AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC
            LIMIT $2"#,
    )
    .bind(project_id)
    .bind(RUM_UX_MAX_APPLICATIONS_PER_SCAN)
    .fetch_all(pool)
    .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(error) => {
            tracing::debug!(%project_id, %error, "RUM UX detectors: could not load the project's RUM applications");
            return Vec::new();
        }
    };
    rows.iter()
        .filter_map(|row| {
            let object_id: Uuid = row.try_get("_id").ok()?;
            let id = object_id.to_string();
            let name: String = row.try_get::<Option<String>, _>("name").ok()??;
            let identifier: String = row
                .try_get::<Option<String>, _>("appIdentifier")
                .ok()
                .flatten()
                .unwrap_or_default();
            let name = if !name.is_empty() {
                name
            } else if !identifier.is_empty() {
                identifier.clone()
            } else {
                id.clone()
            };
            let name = js_trim(&name).to_string();
            let app_identifier = if identifier.is_empty() {
                name.clone()
            } else {
                js_trim(&identifier).to_string()
            };
            Some(ActiveRumApplication {
                id,
                object_id,
                name,
                app_identifier,
            })
        })
        .collect()
}

/// One change event, as a release is matched with it (`ChangeEvent`'s fields read).
#[derive(Debug, Clone, PartialEq)]
pub struct RumChangeEvent {
    pub id: String,
    pub primary_entity_id: Option<String>,
    pub time: Option<DateTime<Utc>>,
    pub event_type: String,
    pub title: String,
    pub attributes: Map<String, Value>,
}

fn text_of(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// The project's change events between `start` and `end`, the latest first
/// (`loadRecentChangeEvents`): none when they cannot be read.
pub async fn load_recent_change_events(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Vec<RumChangeEvent> {
    let mut statement = Statement::new();
    statement
        .push_sql("SELECT _id, primaryEntityId, primaryEntityType, time, eventType, title, attributes FROM ChangeEventV1 WHERE projectId = ")
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(start))
        .push_sql(" AND time <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(end))
        .push_sql(" ORDER BY time DESC LIMIT ")
        .push_param(
            ChParamType::UInt64,
            RUM_UX_MAX_CHANGE_EVENTS_READ.to_string(),
        );
    let rows = match clickhouse
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::debug!(%project_id, %error, "RUM UX detectors: could not load the recent change events");
            return Vec::new();
        }
    };
    rows.iter()
        .map(|row| RumChangeEvent {
            id: text_of(row, "_id"),
            primary_entity_id: Some(text_of(row, "primaryEntityId")).filter(|id| !id.is_empty()),
            time: row
                .get("time")
                .and_then(|time| ou_db_ch::parse_datetime_value(time).ok()),
            event_type: text_of(row, "eventType"),
            title: text_of(row, "title"),
            attributes: row
                .get("attributes")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
        })
        .collect()
}

/// A release or deploy a RUM finding came with (`RumUxReleaseCorrelationEvidence`): a recent
/// change event, a change of the app's version between the windows, or both.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReleaseCorrelation {
    pub change_id: Option<String>,
    /// ISO 8601.
    pub change_time: Option<String>,
    pub change_title: Option<String>,
    pub change_type: Option<String>,
    pub commit_sha: Option<String>,
    pub app_version: Option<String>,
    pub previous_app_version: Option<String>,
}

impl ReleaseCorrelation {
    /// The evidence object, its absent fields left out.
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        for (key, value) in [
            ("changeId", &self.change_id),
            ("changeTime", &self.change_time),
            ("changeTitle", &self.change_title),
            ("changeType", &self.change_type),
            ("commitSha", &self.commit_sha),
            ("appVersion", &self.app_version),
            ("previousAppVersion", &self.previous_app_version),
        ] {
            if let Some(value) = value {
                object.insert(key.to_string(), Value::String(value.clone()));
            }
        }
        Value::Object(object)
    }
}

/// What a RUM finding's release is (`matchReleaseCorrelation`): the change event that best
/// names the app - its own (4), one of the version it now runs (3), one whose title names it
/// (2), a deploy of nothing in particular (1), the latest on a tie - and the app's version
/// before and after; none when there is neither a change nor a new version.
pub fn match_release_correlation(
    rum_application_id: &str,
    rum_application_name: &str,
    app_identifier: &str,
    recent_app_version: Option<&str>,
    baseline_app_version: Option<&str>,
    change_events: &[RumChangeEvent],
) -> Option<ReleaseCorrelation> {
    let recent_version = js_trim(recent_app_version.unwrap_or_default());
    let baseline_version = js_trim(baseline_app_version.unwrap_or_default());
    let has_version_shift = !recent_version.is_empty()
        && !baseline_version.is_empty()
        && recent_version != baseline_version;

    let normalized_app_id = js_trim(rum_application_id).to_lowercase();
    let app_tokens: Vec<String> = [rum_application_name, app_identifier]
        .iter()
        .map(|token| js_trim(token).to_lowercase())
        .filter(|token| token.chars().map(char::len_utf16).sum::<usize>() >= 3)
        .collect();

    let mut best: Option<(&RumChangeEvent, ChangeFields, u8)> = None;
    for event in change_events {
        let fields = ChangeFields::read(&event.attributes);
        if OWN_CHANGE_SOURCES.contains(&fields.source.as_deref().unwrap_or_default()) {
            continue;
        }
        let entity_id = event
            .primary_entity_id
            .clone()
            .filter(|id| !id.is_empty())
            .or_else(|| first_value(&event.attributes, RESOURCE_ID_KEYS))
            .unwrap_or_default();
        let entity_id = js_trim(&entity_id).to_lowercase();
        let change_version = js_trim(fields.version.as_deref().unwrap_or_default());
        let change_title = js_trim(&event.title).to_lowercase();
        let event_type = if event.event_type.is_empty() {
            "deployment".to_string()
        } else {
            js_trim(&event.event_type).to_lowercase()
        };

        let score = if !entity_id.is_empty() && entity_id == normalized_app_id {
            4
        } else if !recent_version.is_empty()
            && !change_version.is_empty()
            && change_version.to_lowercase() == recent_version.to_lowercase()
        {
            3
        } else if app_tokens
            .iter()
            .any(|token| change_title.contains(token.as_str()))
        {
            2
        } else if entity_id.is_empty() && event_type == "deployment" {
            1
        } else {
            0
        };
        if score == 0 {
            continue;
        }
        let millis = |event: &RumChangeEvent| event.time.map_or(0, |time| time.timestamp_millis());
        let is_better = match &best {
            None => true,
            Some((best_event, _, best_score)) => {
                score > *best_score || (score == *best_score && millis(event) > millis(best_event))
            }
        };
        if is_better {
            best = Some((event, fields, score));
        }
    }

    if best.is_none() && !has_version_shift {
        return None;
    }

    let mut correlation = ReleaseCorrelation::default();
    if let Some((event, fields, _)) = &best {
        if !event.id.is_empty() {
            correlation.change_id = Some(event.id.clone());
        }
        correlation.change_time = event
            .time
            .map(|time| time.to_rfc3339_opts(SecondsFormat::Millis, true));
        if !event.title.is_empty() {
            correlation.change_title =
                Some(untrusted_line(&event.title, RUM_UX_MAX_QUOTED_TEXT_LENGTH));
        }
        if !event.event_type.is_empty() {
            correlation.change_type = Some(event.event_type.clone());
        }
        if let Some(sha) = &fields.commit_sha {
            correlation.commit_sha = Some(short_commit_sha(sha));
        }
        if let Some(version) = &fields.version {
            correlation.app_version = Some(untrusted_line(version, 60));
        }
        if let Some(previous) = &fields.previous_version {
            correlation.previous_app_version = Some(untrusted_line(previous, 60));
        }
    }
    if !recent_version.is_empty() && correlation.app_version.is_none() {
        correlation.app_version = Some(untrusted_line(recent_version, 60));
    }
    if has_version_shift && correlation.previous_app_version.is_none() {
        correlation.previous_app_version = Some(untrusted_line(baseline_version, 60));
    }
    Some(correlation)
}

/// The release a finding came with, as one line of its detail
/// (`formatReleaseCorrelationBullet`): none when nothing is known of it.
pub fn format_release_correlation_bullet(
    correlation: Option<&ReleaseCorrelation>,
) -> Option<String> {
    let correlation = correlation?;
    let mut parts: Vec<String> = Vec::new();
    if let Some(title) = correlation
        .change_title
        .as_deref()
        .filter(|title| !title.is_empty())
    {
        parts.push(format!(
            "{} {}",
            correlation
                .change_type
                .as_deref()
                .filter(|kind| !kind.is_empty())
                .unwrap_or("release"),
            code_span(title)
        ));
    }
    if let Some(version) = correlation
        .app_version
        .as_deref()
        .filter(|version| !version.is_empty())
    {
        parts.push(
            match correlation
                .previous_app_version
                .as_deref()
                .filter(|previous| !previous.is_empty())
            {
                Some(previous) => format!(
                    "version {} -> {}",
                    format_code_span(previous, 60),
                    format_code_span(version, 60)
                ),
                None => format!("version {}", format_code_span(version, 60)),
            },
        );
    }
    if let Some(sha) = correlation
        .commit_sha
        .as_deref()
        .filter(|sha| !sha.is_empty())
    {
        parts.push(format!("commit {}", format_code_span(sha, 20)));
    }
    if let Some(time) = correlation
        .change_time
        .as_deref()
        .filter(|time| !time.is_empty())
    {
        parts.push(format!("at {time}"));
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!("- Correlated release: {}", parts.join(", ")))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const APP: &str = "6b2a1c8e-0000-4000-8000-00000000a11a";

    fn change(
        id: &str,
        entity: Option<&str>,
        minutes_ago: i64,
        event_type: &str,
        title: &str,
        attributes: Value,
    ) -> RumChangeEvent {
        RumChangeEvent {
            id: id.to_string(),
            primary_entity_id: entity.map(ToString::to_string),
            time: DateTime::from_timestamp(1_795_000_000 - minutes_ago * 60, 0),
            event_type: event_type.to_string(),
            title: title.to_string(),
            attributes: attributes.as_object().cloned().unwrap_or_default(),
        }
    }

    #[test]
    fn a_route_is_one_finding_whatever_ids_hosts_queries_and_slashes_it_has() {
        for (raw, normalized) in [
            ("", "/"),
            ("   ", "/"),
            ("/", "/"),
            ("/Orders/123", "/orders/:id"),
            ("/orders/456/", "/orders/:id"),
            ("orders//789?tab=items#top", "/orders/:id"),
            (
                "/users/6B2A1C8E-0000-4000-8000-00000000A11A/settings",
                "/users/:id/settings",
            ),
            ("/blobs/0123456789abcdef0123", "/blobs/:id"),
            ("/blobs/0123456789abcde", "/blobs/0123456789abcde"),
            ("https://shop.example.com/Cart/?id=7", "/cart"),
            ("https://shop.example.com/#/orders/42", "/orders/:id"),
            ("https://shop.example.com/app/#!/cart?x=1", "/app/cart"),
            ("HTTPS://shop.example.com", "/"),
            ("/app/#/checkout", "/app/checkout"),
            ("/app#!/checkout", "/app/checkout"),
            ("/page#section", "/page"),
        ] {
            assert_eq!(
                normalize_rum_route_for_fingerprint(raw),
                normalized,
                "{raw:?}"
            );
        }
        // A long segment of hex digits is an id; a long word is cut at 160 characters.
        assert_eq!(
            normalize_rum_route_for_fingerprint(&format!("/{}", "a".repeat(300))),
            "/:id"
        );
        let long = format!("/{}", "z".repeat(300));
        assert_eq!(normalize_rum_route_for_fingerprint(&long).len(), 160);
    }

    #[test]
    fn telemetry_text_is_a_one_line_code_span_without_backticks() {
        assert_eq!(code_span("/checkout"), "`/checkout`");
        assert_eq!(code_span("a`b\n  c"), "`a'b c`");
    }

    #[test]
    fn rows_are_read_as_node_reads_them() {
        let row = json!({
            "count": 12.9,
            "text": " 4 ",
            "negative": -3,
            "empty": "",
            "name": "  checkout ",
            "number": 7,
            "ids": ["a", " a ", "", "b", 3, "c"],
        });
        assert_eq!(read_finite_number(&row, "count"), 12.9);
        assert_eq!(read_finite_number(&row, "text"), 4.0);
        assert_eq!(read_finite_number(&row, "missing"), 0.0);
        assert_eq!(read_optional_finite_number(&row, "empty"), None);
        assert_eq!(read_non_negative_int(&row, "count"), 12);
        assert_eq!(read_non_negative_int(&row, "negative"), 0);
        assert_eq!(read_trimmed_string(&row, "name"), "checkout");
        assert_eq!(read_trimmed_string(&row, "number"), "7");
        assert_eq!(read_trimmed_string(&row, "missing"), "");
        assert_eq!(read_string_array(&row, "ids", 2), ["a", "b"]);
        assert_eq!(read_string_array(&row, "ids", 5), ["a", "b", "c"]);
        assert_eq!(round_to(2.345_67, 2), 2.35);
        assert_eq!(round_to(f64::NAN, 2), 0.0);
        assert_eq!(normalize_sensitivity_multiplier(0.5), 1.0);
        assert_eq!(normalize_sensitivity_multiplier(f64::INFINITY), 1.0);
        assert_eq!(normalize_sensitivity_multiplier(1.5), 1.5);
    }

    #[test]
    fn the_page_of_a_url_is_read_as_product_analytics_names_it() {
        assert_eq!(
            product_analytics_page_of_url_sql("entryUrl"),
            "if(splitByChar('?', multiIf(startsWith(fragment(entryUrl), '/'), fragment(entryUrl), startsWith(fragment(entryUrl), '!/'), substring(fragment(entryUrl), 2), ''))[1] = '', path(entryUrl), concat(if(endsWith(path(entryUrl), '/'), substring(path(entryUrl), 1, length(path(entryUrl)) - 1), path(entryUrl)), splitByChar('?', multiIf(startsWith(fragment(entryUrl), '/'), fragment(entryUrl), startsWith(fragment(entryUrl), '!/'), substring(fragment(entryUrl), 2), ''))[1]))"
        );
    }

    #[test]
    fn the_release_is_the_change_that_best_names_the_app() {
        let events = vec![
            change(
                "project-wide",
                None,
                30,
                "deployment",
                "Deploy everything",
                json!({}),
            ),
            change(
                "by-version",
                None,
                40,
                "deployment",
                "Ship it",
                json!({"service.version": "2.4.1"}),
            ),
            change(
                "by-name",
                Some("other-entity"),
                10,
                "deployment",
                "Roll out Storefront web",
                json!({}),
            ),
            change(
                "own-fix",
                Some(APP),
                5,
                "deployment",
                "OneUptime AI fix",
                json!({"oneuptime.change.source": "oneuptime-ai"}),
            ),
        ];
        // No change of the app's own: the one of the version it now runs.
        let correlation = match_release_correlation(
            APP,
            "Storefront web",
            "storefront",
            Some("2.4.1"),
            Some("2.4.0"),
            &events,
        )
        .unwrap_or_default();
        assert_eq!(correlation.change_id.as_deref(), Some("by-version"));
        assert_eq!(correlation.app_version.as_deref(), Some("2.4.1"));
        assert_eq!(correlation.previous_app_version.as_deref(), Some("2.4.0"));
        assert_eq!(
            correlation.change_time.as_deref(),
            Some("2026-11-18T10:26:40.000Z")
        );

        // The app's own change wins over everything; a resource id names the app too.
        let mut own = events.clone();
        own.push(change(
            "own",
            None,
            50,
            "deployment",
            "Web release",
            json!({"oneuptime.resource.id": APP.to_uppercase(), "git.sha": "0123456789abcdef0123", "previous_version": "1.9"}),
        ));
        let correlation =
            match_release_correlation(APP, "Storefront web", "storefront", None, None, &own)
                .unwrap_or_default();
        assert_eq!(correlation.change_id.as_deref(), Some("own"));
        assert_eq!(correlation.commit_sha.as_deref(), Some("0123456"));
        assert_eq!(correlation.previous_app_version.as_deref(), Some("1.9"));
        assert_eq!(correlation.app_version, None);
        assert_eq!(
            format_release_correlation_bullet(Some(&correlation)).as_deref(),
            Some("- Correlated release: deployment `Web release`, commit `0123456`, at 2026-11-18T10:16:40.000Z")
        );

        // By name: the title names the app; else a deploy of nothing in particular.
        let correlation =
            match_release_correlation(APP, "Storefront web", "sf", None, None, &events[2..])
                .unwrap_or_default();
        assert_eq!(correlation.change_id.as_deref(), Some("by-name"));
        let correlation = match_release_correlation(APP, "Shop", "sf", None, None, &events[..1])
            .unwrap_or_default();
        assert_eq!(correlation.change_id.as_deref(), Some("project-wide"));

        // No change, but a new version: the versions alone.
        let correlation =
            match_release_correlation(APP, "Shop", "sf", Some("3.0"), Some("2.9"), &[])
                .unwrap_or_default();
        assert_eq!(
            correlation,
            ReleaseCorrelation {
                app_version: Some("3.0".to_string()),
                previous_app_version: Some("2.9".to_string()),
                ..ReleaseCorrelation::default()
            }
        );
        assert_eq!(
            correlation.to_json(),
            json!({"appVersion": "3.0", "previousAppVersion": "2.9"})
        );
        assert_eq!(
            format_release_correlation_bullet(Some(&correlation)).as_deref(),
            Some("- Correlated release: version `2.9` -> `3.0`")
        );
        // Nothing at all: none; the same version: none.
        assert_eq!(
            match_release_correlation(APP, "Shop", "sf", Some("3.0"), Some("3.0"), &[]),
            None
        );
        assert_eq!(format_release_correlation_bullet(None), None);
        assert_eq!(
            format_release_correlation_bullet(Some(&ReleaseCorrelation::default())),
            None
        );
    }
}
