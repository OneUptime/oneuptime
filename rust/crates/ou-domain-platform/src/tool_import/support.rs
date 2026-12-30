//! What every adapter needs and none should write twice
//! (`ToolImportAdapterSupport`): a client that can only call the tool's own
//! hosts with the key in the tool's header, readers that take a JSON value
//! apart without trusting its shape, and the rule for a list the key may not
//! read (a note, not a failure).

use super::catalog::{
    definition, read_api_url, resolve_region, AuthorizationScheme, ToolImportCredentials,
};
use super::http::{
    ClientOptions, HttpErrorKind, Pacer, ReadError, ToolImportHttpClient, ToolImportTransport,
};
use super::types::{
    note_with, ImportedPerson, NoteCode, NoteValue, ToolImportNote, ToolImportResourceKind,
    ToolImportSource, TOOL_IMPORT_MAX_DESCRIPTION_LENGTH, TOOL_IMPORT_MAX_NAME_LENGTH,
    TOOL_IMPORT_MAX_RECORDS_PER_KIND,
};
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use ou_monitor::json::{js_number_text, truthy};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

/// What a read is given (`ToolImportReadSettings`).
#[derive(Clone)]
pub struct ReadSettings {
    /// The tool.
    pub source: ToolImportSource,
    /// The key, the id and the address the person gave.
    pub credentials: ToolImportCredentials,
    /// The region's value ("" for a tool with one API).
    pub region: String,
}

impl fmt::Debug for ReadSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadSettings")
            .field("source", &self.source)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// Told what an adapter reads next, for the progress line on the page.
#[async_trait]
pub trait ReadProgress: Send + Sync {
    /// The adapter starts reading `kind`.
    async fn reading(&self, kind: ToolImportResourceKind);
}

/// How a read reaches the tool, and its budget (`ToolImportReadContext`).
#[derive(Clone)]
pub struct ReadContext {
    /// How requests go out.
    pub transport: Arc<dyn ToolImportTransport>,
    /// The clock and the waits.
    pub pacer: Arc<dyn Pacer>,
    /// The most requests.
    pub max_requests: u32,
    /// Epoch ms the read must finish by.
    pub deadline_at_ms: i64,
    /// How long one request may take (0: the default).
    pub request_timeout_ms: u64,
    /// Told what is read next.
    pub progress: Option<Arc<dyn ReadProgress>>,
    /// The tool's ids of the status page subscribers earlier imports brought
    /// over that the project still has (`importedSubscriberIds`): a read
    /// passes over them, so a page with more of them than one read collects
    /// comes over one import after another. None: none.
    pub imported_subscriber_ids: Option<Arc<HashSet<String>>>,
}

impl fmt::Debug for ReadContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadContext")
            .field("transport", &self.transport)
            .field("max_requests", &self.max_requests)
            .field("deadline_at_ms", &self.deadline_at_ms)
            .finish_non_exhaustive()
    }
}

impl ReadContext {
    /// Tells the page what is read next.
    pub async fn reading(&self, kind: ToolImportResourceKind) {
        if let Some(progress) = &self.progress {
            progress.reading(kind).await;
        }
    }

    /// Now, in epoch milliseconds.
    pub fn now_ms(&self) -> i64 {
        self.pacer.now_ms()
    }
}

/// `createToolImportClient`: the client an adapter reads through.
pub fn create_client(
    settings: &ReadSettings,
    context: &ReadContext,
) -> Result<ToolImportHttpClient, ReadError> {
    let definition = definition(settings.source);
    let region_value =
        (!settings.region.is_empty()).then(|| Value::String(settings.region.clone()));
    let Some(region) = resolve_region(settings.source, region_value.as_ref()) else {
        return Err(ReadError::Read(format!(
            "Choose one of {}'s regions.",
            definition.title
        )));
    };
    let mut base_url = format!("https://{}", region.host);
    let mut base_path = String::new();
    let mut allowed_hosts: Vec<String> = definition
        .hosts
        .iter()
        .map(|host| (*host).to_string())
        .collect();
    let mut allow_http = false;
    if definition.is_address_given() {
        let Some(address) = read_api_url(settings.credentials.api_url.as_deref()) else {
            return Err(ReadError::Read(format!(
                "Paste your {} API URL.",
                definition.title
            )));
        };
        base_url = address.origin;
        base_path = address.base_path;
        allowed_hosts = vec![address.hostname];
        allow_http = !address.is_https;
    }
    let api_key = settings.credentials.api_key.trim().to_string();
    if api_key.is_empty() {
        return Err(ReadError::Read(format!(
            "Paste your {} API key.",
            definition.title
        )));
    }
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut secrets = vec![api_key.clone()];
    let authorization = match definition.authorization_scheme {
        AuthorizationScheme::GenieKey => Some(format!("GenieKey {api_key}")),
        AuthorizationScheme::TokenToken => Some(format!("Token token={api_key}")),
        AuthorizationScheme::Plain => Some(api_key.clone()),
        AuthorizationScheme::OAuth => Some(format!("OAuth {api_key}")),
        AuthorizationScheme::Bearer => Some(format!("Bearer {api_key}")),
        AuthorizationScheme::None => {
            return Err(ReadError::Read(format!(
                "{} is read from a file. Choose the file to read.",
                definition.title
            )));
        }
        AuthorizationScheme::ApiIdAndKey => {
            let api_key_id = settings
                .credentials
                .api_key_id
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_string();
            if api_key_id.is_empty() {
                return Err(ReadError::Read(format!(
                    "Paste your {} API ID.",
                    definition.title
                )));
            }
            headers.push(("X-VO-Api-Id".into(), api_key_id.clone()));
            headers.push(("X-VO-Api-Key".into(), api_key.clone()));
            secrets.push(api_key_id);
            None
        }
    };
    if let Some(authorization) = authorization {
        secrets.push(authorization.clone());
        headers.push(("Authorization".into(), authorization));
    }
    let mut all_headers: Vec<(String, String)> = definition
        .headers
        .iter()
        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
        .collect();
    all_headers.extend(headers);
    ToolImportHttpClient::new(
        ClientOptions {
            tool_name: definition.title.to_string(),
            base_url,
            base_path,
            allow_http,
            allowed_hosts,
            min_request_interval_ms: definition.min_request_interval_ms,
            headers: all_headers,
            secrets,
            max_requests: context.max_requests,
            deadline_at_ms: context.deadline_at_ms,
            request_timeout_ms: context.request_timeout_ms,
        },
        Arc::clone(&context.transport),
        Arc::clone(&context.pacer),
    )
}

// ---- Reading JSON without trusting its shape.

/// `asRecord(value)[key]`: the field, or null.
pub fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}

/// `value || other`: `value`, or `other` when JavaScript counts `value` as false.
pub fn either<'a>(value: &'a Value, other: &'a Value) -> &'a Value {
    if truthy(Some(value)) {
        value
    } else {
        other
    }
}

/// `asArray`: the items, or none.
pub fn as_array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// `asString`: text trimmed with NUL characters removed, a finite number as text, anything else empty.
pub fn as_string(value: &Value) -> String {
    match value {
        Value::String(text) => ou_wire::strip_nul(text).trim().to_string(),
        Value::Number(number) => {
            if let Some(whole) = number.as_i64() {
                whole.to_string()
            } else if let Some(whole) = number.as_u64() {
                whole.to_string()
            } else {
                number
                    .as_f64()
                    .filter(|f| f.is_finite())
                    .map(js_number_text)
                    .unwrap_or_default()
            }
        }
        _ => String::new(),
    }
}

/// `asNumber`: a finite number, from a number or its text.
pub fn as_number(value: &Value) -> Option<f64> {
    let number = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) if text.is_empty() => return None,
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                0.0
            } else if trimmed
                .chars()
                .any(|c| c.is_ascii_alphabetic() && c != 'e' && c != 'E')
            {
                return None;
            } else {
                trimmed.parse::<f64>().ok()?
            }
        }
        _ => return None,
    };
    number.is_finite().then_some(number)
}

/// `asNumber(value) || undefined`: a number other than 0, or none.
pub fn non_zero_number(value: &Value) -> Option<f64> {
    as_number(value).filter(|number| *number != 0.0)
}

/// A port as a monitor keeps it, a whole number. A fraction is none: the
/// preview then calls the address one it cannot read, as Node's did of a port
/// that is not whole (`isPort`).
pub fn whole_port(port: f64) -> Option<i64> {
    #[allow(clippy::cast_possible_truncation)]
    let whole = port as i64;
    (port.fract() == 0.0).then_some(whole)
}

/// `asBoolean`.
pub fn as_boolean(value: &Value, fallback: bool) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::String(text) if text == "true" => true,
        Value::String(text) if text == "false" => false,
        _ => fallback,
    }
}

/// `cleanName`: trimmed, on one line, cut to the column.
pub fn clean_name(value: &Value, fallback: &str) -> String {
    let text = as_string(value);
    let mut one_line = String::with_capacity(text.len());
    let mut in_break = false;
    for c in text.chars() {
        if matches!(c, '\r' | '\n' | '\t') {
            if !in_break {
                one_line.push(' ');
            }
            in_break = true;
        } else {
            in_break = false;
            one_line.push(c);
        }
    }
    let name = one_line.trim();
    let fallback_clean = ou_wire::strip_nul(fallback);
    let chosen = if name.is_empty() {
        fallback_clean.as_ref()
    } else {
        name
    };
    if chosen.chars().count() > TOOL_IMPORT_MAX_NAME_LENGTH {
        chosen
            .chars()
            .take(TOOL_IMPORT_MAX_NAME_LENGTH)
            .collect::<String>()
            .trim()
            .to_string()
    } else {
        chosen.to_string()
    }
}

/// `cleanDescription`: cut to the column, or none.
pub fn clean_description(value: &Value) -> Option<String> {
    let description = as_string(value);
    if description.is_empty() {
        return None;
    }
    if description.chars().count() > TOOL_IMPORT_MAX_DESCRIPTION_LENGTH {
        let cut: String = description
            .chars()
            .take(TOOL_IMPORT_MAX_DESCRIPTION_LENGTH - 1)
            .collect();
        return Some(format!("{}…", cut.trim()));
    }
    Some(description)
}

/// `cleanEmail`: lowercase, or none when it is not an address.
pub fn clean_email(value: &Value) -> Option<String> {
    let email = as_string(value).to_lowercase();
    if email.is_empty() || email.chars().count() > 100 {
        return None;
    }
    let (local, domain) = email.split_once('@')?;
    let no_space_or_at =
        |part: &str| !part.is_empty() && !part.chars().any(|c| c.is_whitespace() || c == '@');
    if !no_space_or_at(local) || !no_space_or_at(domain) {
        return None;
    }
    let (name, tld) = domain.rsplit_once('.')?;
    if name.is_empty() || tld.is_empty() {
        return None;
    }
    Some(email)
}

/// `cleanTime`: an ISO 8601 time (with milliseconds), or none.
pub fn clean_time(value: &Value) -> Option<String> {
    let text = as_string(value);
    if text.is_empty() {
        return None;
    }
    let at: DateTime<Utc> = if let Ok(at) = DateTime::parse_from_rfc3339(&text) {
        at.with_timezone(&Utc)
    } else if let Ok(at) = DateTime::parse_from_str(&text, "%Y-%m-%dT%H:%M:%S%z") {
        at.with_timezone(&Utc)
    } else if let Ok(at) = NaiveDateTime::parse_from_str(&text, "%Y-%m-%dT%H:%M:%S%.f") {
        at.and_utc()
    } else if let Ok(day) = NaiveDate::parse_from_str(&text, "%Y-%m-%d") {
        day.and_hms_opt(0, 0, 0)?.and_utc()
    } else {
        return None;
    };
    Some(at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

/// `uniqueStrings`: each non-empty value once, in order.
pub fn unique_strings(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .into_iter()
        .filter(|value| !value.is_empty() && seen.insert(value.clone()))
        .collect()
}

/// `isListNotAvailable`: the key may not read it (403), the tool does not
/// have it (404), or the plan does not include it (402).
pub fn is_list_not_available(error: &ReadError) -> bool {
    matches!(error, ReadError::Http(http) if matches!(http.kind, HttpErrorKind::Forbidden | HttpErrorKind::NotFound) || http.status == Some(402))
}

/// The note that the key cannot read a list: a kind's, or another one of the tool's.
pub fn could_not_read(list: &str) -> ToolImportNote {
    note_with(NoteCode::CouldNotRead, [("kind", NoteValue::from(list))])
}

/// `readOptionalList`: a list the key may not read is a `CouldNotRead` note,
/// not a failed read.
pub fn optional_list<T>(
    kind: ToolImportResourceKind,
    notes: &mut Vec<ToolImportNote>,
    read: Result<Vec<T>, ReadError>,
) -> Result<Vec<T>, ReadError> {
    match read {
        Ok(records) => Ok(records),
        Err(error) if is_list_not_available(&error) => {
            notes.push(could_not_read(kind.as_str()));
            Ok(Vec::new())
        }
        Err(error) => Err(error),
    }
}

/// `capRecords`: at most `TOOL_IMPORT_MAX_RECORDS_PER_KIND`, with a
/// `ReadLimitReached` note when there were more.
pub fn cap_records<T>(
    kind: ToolImportResourceKind,
    mut records: Vec<T>,
    notes: &mut Vec<ToolImportNote>,
    has_more: bool,
) -> Vec<T> {
    if records.len() > TOOL_IMPORT_MAX_RECORDS_PER_KIND || has_more {
        notes.push(note_with(
            NoteCode::ReadLimitReached,
            [
                ("kind", NoteValue::from(kind.as_str())),
                ("limit", NoteValue::from(TOOL_IMPORT_MAX_RECORDS_PER_KIND)),
            ],
        ));
    }
    records.truncate(TOOL_IMPORT_MAX_RECORDS_PER_KIND);
    records
}

/// The people a read found, by the tool's id and by email (`ToolImportPeopleIndex`).
#[derive(Debug, Default)]
pub struct PeopleIndex {
    ids: HashSet<String>,
    by_email: HashMap<String, String>,
}

impl PeopleIndex {
    /// The index of `people`.
    pub fn new(people: &[ImportedPerson]) -> Self {
        let mut index = Self::default();
        for person in people {
            index.ids.insert(person.source_id.clone());
            if let Some(email) = &person.email {
                index
                    .by_email
                    .insert(email.clone(), person.source_id.clone());
            }
        }
        index
    }

    /// The person with `id`, else the one with `email`, else none.
    pub fn find(&self, id: &str, email: &str) -> Option<String> {
        if !id.is_empty() && self.ids.contains(id) {
            return Some(id.to_string());
        }
        let email = clean_email(&Value::String(email.to_string()))?;
        self.by_email.get(&email).cloned()
    }
}

/// `readOffsetPaged`: every record of a `limit`/`offset`/`more` list, until a
/// page says there is no more, comes back empty, or the limit is reached.
pub async fn read_offset_paged(
    client: &mut ToolImportHttpClient,
    path: &str,
    field_name: &str,
    page_size: usize,
    query: &[(&str, String)],
) -> Result<(Vec<Value>, bool), ReadError> {
    let mut records: Vec<Value> = Vec::new();
    let mut offset: usize = 0;
    loop {
        let mut page_query: Vec<(&str, String)> = query.to_vec();
        page_query.push(("limit", page_size.to_string()));
        page_query.push(("offset", offset.to_string()));
        let body = client.get_json(path, &page_query).await?;
        let page = as_array(field(&body, field_name));
        records.extend(page.iter().cloned());
        offset += page.len();
        let more = as_boolean(field(&body, "more"), false);
        if !more || page.is_empty() {
            return Ok((records, false));
        }
        if records.len() >= TOOL_IMPORT_MAX_RECORDS_PER_KIND {
            return Ok((records, true));
        }
    }
}

/// `toFatalReadError`: a refused key, in words the person can act on.
pub fn to_fatal_read_error(error: ReadError, tool_name: &str, key_advice: &str) -> ReadError {
    match &error {
        ReadError::Http(http) if http.kind == HttpErrorKind::Unauthorized => ReadError::Read(
            format!("{tool_name} did not accept the API key. {key_advice}"),
        ),
        _ => error,
    }
}

/// `encodeURIComponent`.
pub fn encode_component(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_import::http::{CatalogTransport, HttpError, RealPacer};
    use serde_json::json;

    #[test]
    fn values_are_read_as_node_reads_them() {
        assert_eq!(as_string(&json!(" a ")), "a");
        assert_eq!(as_string(&json!(12)), "12");
        assert_eq!(as_number(&json!("15")), Some(15.0));
        assert_eq!(as_number(&json!(true)), None);
        assert_eq!(clean_name(&json!("A\r\nB"), "x"), "A B");
        assert_eq!(clean_name(&json!(""), "fallback"), "fallback");
        assert_eq!(
            clean_email(&json!("Ann@Example.COM")),
            Some("ann@example.com".into())
        );
        assert_eq!(clean_email(&json!("not an email")), None);
        assert_eq!(
            clean_time(&json!("2026-01-05T09:00:00+01:00")),
            Some("2026-01-05T08:00:00.000Z".into())
        );
        assert_eq!(encode_component("a b/c"), "a%20b%2Fc");

        // create_client across all 7 AuthorizationScheme variants + validation errors
        let ctx = ReadContext {
            transport: Arc::new(CatalogTransport::new(Vec::new())),
            pacer: Arc::new(RealPacer),
            max_requests: 10,
            deadline_at_ms: i64::MAX,
            request_timeout_ms: 5_000,
            progress: None,
            imported_subscriber_ids: None,
        };
        let mk_settings = |source: ToolImportSource,
                           region: &str,
                           api_key: &str,
                           api_key_id: Option<&str>,
                           api_url: Option<&str>| ReadSettings {
            source,
            region: region.into(),
            credentials: ToolImportCredentials {
                api_key: api_key.into(),
                api_key_id: api_key_id.map(str::to_string),
                api_url: api_url.map(str::to_string),
            },
        };

        assert!(create_client(
            &mk_settings(ToolImportSource::OpsGenie, "INVALID", "k", None, None),
            &ctx
        )
        .is_err());
        assert!(create_client(
            &mk_settings(ToolImportSource::GrafanaOnCall, "", "k", None, None),
            &ctx
        )
        .is_err());
        assert!(create_client(
            &mk_settings(ToolImportSource::OpsGenie, "US", "   ", None, None),
            &ctx
        )
        .is_err());
        assert!(create_client(
            &mk_settings(ToolImportSource::SplunkOnCall, "", "k", None, None),
            &ctx
        )
        .is_err());
        assert!(create_client(
            &mk_settings(ToolImportSource::UptimeKuma, "", "k", None, None),
            &ctx
        )
        .is_err());

        assert!(create_client(
            &mk_settings(ToolImportSource::OpsGenie, "US", "og-key", None, None),
            &ctx
        )
        .is_ok());
        assert!(create_client(
            &mk_settings(ToolImportSource::PagerDuty, "US", "pd-key", None, None),
            &ctx
        )
        .is_ok());
        assert!(create_client(
            &mk_settings(
                ToolImportSource::GrafanaOnCall,
                "",
                "gf-key",
                None,
                Some("https://oncall.example.com/api/v1")
            ),
            &ctx
        )
        .is_ok());
        assert!(create_client(
            &mk_settings(
                ToolImportSource::AtlassianStatuspage,
                "",
                "at-key",
                None,
                None
            ),
            &ctx
        )
        .is_ok());
        assert!(create_client(
            &mk_settings(ToolImportSource::BetterStack, "", "bs-key", None, None),
            &ctx
        )
        .is_ok());
        assert!(create_client(
            &mk_settings(
                ToolImportSource::SplunkOnCall,
                "",
                "vo-key",
                Some("vo-id"),
                None
            ),
            &ctx
        )
        .is_ok());

        // to_fatal_read_error for unauthorized vs passthrough
        let unauth = ReadError::Http(HttpError {
            kind: HttpErrorKind::Unauthorized,
            status: Some(401),
            message: "401".into(),
        });
        assert!(matches!(
            to_fatal_read_error(unauth, "Opsgenie", "Check key."),
            ReadError::Read(msg) if msg.contains("Opsgenie")
        ));
        let other = ReadError::Read("timeout".into());
        assert!(matches!(
            to_fatal_read_error(other, "Opsgenie", "Check key."),
            ReadError::Read(msg) if msg == "timeout"
        ));
    }
}
