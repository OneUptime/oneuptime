//! Pingdom (`PingdomAdapter`): reads, with an API token from My Pingdom >
//! Settings > Pingdom API (one with Read access is enough - an import never
//! writes to Pingdom), through Pingdom's API 3.1, documented at
//! <https://docs.pingdom.com/api/> and in its OpenAPI definition
//! (`API_3.1.yaml`):
//!
//! - `GET /api/3.1/checks?include_tags=true&showencryption=true`: every
//!   uptime check, in one answer;
//! - `GET /api/3.1/checks/{checkid}`: one check's settings - its path, port,
//!   keyword, headers;
//! - `GET /api/3.1/tms/check`: transaction checks (only named);
//! - `GET /api/3.1/maintenance`: maintenance windows (only counted).
//!
//! Auth is `Authorization: Bearer <token>` against api.pingdom.com. Pingdom
//! counts every request against the token's hourly allowance, so a check's
//! settings are read only for the checks that have any (a ping check has
//! none beyond its host), one request at a time.
//!
//! How Pingdom's checks map:
//!
//! - HTTP checks are Website monitors (API monitors when they post data or
//!   send headers), with the text the page should (or should not) contain.
//!   One that treats an expiring certificate as down also gets an SSL
//!   Certificate monitor, warning that many days ahead.
//! - TCP checks are Port monitors; SMTP, POP3 and IMAP checks are Port
//!   monitors on their port, and the preview says OneUptime checks the port,
//!   not the conversation on it.
//! - Ping checks are Ping monitors, DNS checks DNS monitors (without the
//!   address they expect, which the preview names).
//! - UDP, custom HTTP and transaction checks have no OneUptime monitor that
//!   does the same, and are named as left out.

use crate::tool_import::http::{HttpErrorKind, ReadError, ToolImportHttpClient};
use crate::tool_import::monitor_mapping::{
    interval_notes, to_certificate_monitor, to_http_monitor, to_unsupported_monitor,
    CertificateCheckInput, HttpCheckHeader, HttpCheckInput, UnsupportedCheckInput,
};
use crate::tool_import::schedule_rules::iso;
use crate::tool_import::support::{
    as_array, as_boolean, as_number, as_string, cap_records, clean_name, create_client,
    encode_component, field, is_list_not_available, non_zero_number, to_fatal_read_error,
    whole_port, ReadContext, ReadSettings,
};
use crate::tool_import::types::{
    note, note_with, ImportedKeyword, ImportedMonitor, NoteCode, NoteValue,
    ToolImportResourceKind as Kind, ToolImportSnapshot, ToolImportSource,
};
use chrono::{DateTime, Utc};
use serde_json::Value;

const KEY_ADVICE: &str = "Check that you copied the whole token, and that it is an API token from My Pingdom > Settings > Pingdom API.";

/// The port a mail protocol listens on when the check names none, plainly
/// and over TLS (`MAIL_PORTS`).
#[derive(Debug, Clone, Copy)]
struct MailPorts {
    port: i64,
    secure: i64,
}

fn mail_ports(check_type: &str) -> Option<MailPorts> {
    match check_type {
        "smtp" => Some(MailPorts {
            port: 25,
            secure: 465,
        }),
        "pop3" => Some(MailPorts {
            port: 110,
            secure: 995,
        }),
        "imap" => Some(MailPorts {
            port: 143,
            secure: 993,
        }),
        _ => None,
    }
}

/// What the preview calls a check type OneUptime has no monitor for
/// (`UNSUPPORTED_TYPE_NAMES`), or the type as Pingdom names it.
fn unsupported_type_name(check_type: &str) -> &str {
    match check_type {
        "udp" => "UDP",
        "httpcustom" => "custom HTTP",
        "" => "unknown",
        other => other,
    }
}

/// Reads a Pingdom account: every uptime check, as the monitor it becomes
/// (and an SSL Certificate monitor for an HTTP check that is down while its
/// certificate expires soon), the transaction checks named as left out, and
/// how many maintenance windows are not brought over.
pub async fn read(
    settings: &ReadSettings,
    context: &ReadContext,
) -> Result<ToolImportSnapshot, ReadError> {
    let mut client = create_client(settings, context)?;
    let mut snapshot = ToolImportSnapshot::empty(ToolImportSource::Pingdom, String::new());
    let result: Result<(), ReadError> = async {
        context.reading(Kind::Monitor).await;
        let list = client
            .get_json(
                "/api/3.1/checks",
                &[
                    ("include_tags", "true".to_string()),
                    ("showencryption", "true".to_string()),
                ],
            )
            .await?;
        let checks = cap_records(
            Kind::Monitor,
            as_array(field(&list, "checks")).to_vec(),
            &mut snapshot.notes,
            false,
        );
        let mut monitors = Vec::new();
        let mut certificates = Vec::new();
        for check in &checks {
            let mut made = read_check(&mut client, check).await?.into_iter();
            if let Some(monitor) = made.next() {
                monitors.push(monitor);
            }
            if let Some(certificate) = made.next() {
                certificates.push(certificate);
            }
        }
        // Transaction checks: named in the preview as not brought over.
        monitors.extend(read_transaction_checks(&mut client).await?);
        monitors.extend(certificates);
        snapshot.monitors = monitors;
        let windows = count_maintenance_windows(&mut client).await?;
        if windows > 0 {
            snapshot.notes.push(note_with(
                NoteCode::MaintenanceWindowsNotRead,
                [("count", NoteValue::from(windows))],
            ));
        }
        Ok(())
    }
    .await;
    result.map_err(|error| to_fatal_read_error(error, "Pingdom", KEY_ADVICE))?;
    snapshot.read_at =
        iso(DateTime::from_timestamp_millis(context.now_ms()).unwrap_or_else(Utc::now));
    Ok(snapshot)
}

/// `readCheck`: one check, read whole where it has settings beyond its host:
/// the monitor it becomes and, for an HTTP check that treats an expiring
/// certificate as down, its SSL Certificate monitor. Nothing for a check
/// with no id, or one deleted between the list and now.
async fn read_check(
    client: &mut ToolImportHttpClient,
    listed: &Value,
) -> Result<Vec<ImportedMonitor>, ReadError> {
    let check_id = as_string(field(listed, "id"));
    let check_type = as_string(field(listed, "type")).to_lowercase();
    if check_id.is_empty() {
        return Ok(Vec::new());
    }
    if matches!(check_type.as_str(), "ping" | "udp" | "httpcustom") {
        return Ok(vec![to_monitor(listed)]);
    }
    let detail = match client
        .get_json(
            &format!("/api/3.1/checks/{}", encode_component(&check_id)),
            &[],
        )
        .await
    {
        Ok(body) => field(&body, "check").clone(),
        // Deleted between the list and now: nothing left to bring over.
        Err(error) if error.kind == HttpErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(ReadError::Http(error)),
    };
    Ok(to_monitors(&merged(listed, &detail)))
}

/// `{ ...listed, ...detail }`: the check as the list names it, with its own
/// settings over it.
fn merged(listed: &Value, detail: &Value) -> Value {
    let mut check = listed.as_object().cloned().unwrap_or_default();
    if let Some(detail) = detail.as_object() {
        check.extend(detail.clone());
    }
    Value::Object(check)
}

/// `toMonitors`: the monitor a check becomes, and its SSL Certificate
/// monitor when it has one.
pub fn to_monitors(check: &Value) -> Vec<ImportedMonitor> {
    let monitor = to_monitor(check);
    match to_certificate(check, &monitor) {
        Some(certificate) => vec![monitor, certificate],
        None => vec![monitor],
    }
}

/// What every check has, whatever its type.
#[derive(Debug)]
struct CheckBasics {
    source_id: String,
    name: String,
    hostname: String,
    interval_seconds: Option<f64>,
    is_paused: bool,
}

/// `toMonitor`: the monitor a check becomes - as the list names it, or with
/// its own settings, which Pingdom keys by its type.
pub fn to_monitor(check: &Value) -> ImportedMonitor {
    let source_id = as_string(field(check, "id"));
    let name = clean_name(field(check, "name"), &format!("Check {source_id}"));
    let hostname = as_string(field(check, "hostname"));
    let type_settings = field(check, "type");
    // The list names the type; a check's own settings are keyed by it.
    let listed_type = as_string(type_settings);
    let named_type = if listed_type.is_empty() {
        type_settings
            .as_object()
            .and_then(|types| types.keys().next().cloned())
            .unwrap_or_default()
    } else {
        listed_type
    };
    let check_type = named_type.to_lowercase();
    let settings = field(type_settings, &check_type);
    let resolution_seconds = as_number(field(check, "resolution")).unwrap_or(0.0) * 60.0;
    let interval_seconds = (resolution_seconds != 0.0).then_some(resolution_seconds);
    let is_paused = as_string(field(check, "status")).to_lowercase() == "paused"
        || matches!(field(check, "paused"), Value::Bool(true));
    let basics = CheckBasics {
        source_id,
        name,
        hostname,
        interval_seconds,
        is_paused,
    };

    if check_type == "http" {
        return to_web_monitor(basics, settings);
    }

    if check_type == "ping" {
        return plain_monitor(basics, "ping", "Ping");
    }

    if check_type == "tcp" {
        let mut monitor = plain_monitor(basics, "TCP", "Port");
        monitor.port = non_zero_number(field(settings, "port")).and_then(whole_port);
        if !as_string(field(settings, "stringtoexpect")).is_empty() {
            monitor.notes.push(note_with(
                NoteCode::MonitorChecksPortOnly,
                [("protocol", NoteValue::from("TCP"))],
            ));
        }
        return monitor;
    }

    if let Some(ports) = mail_ports(&check_type) {
        let protocol = check_type.to_uppercase();
        let mut monitor = plain_monitor(basics, &protocol, "Port");
        monitor.port = match non_zero_number(field(settings, "port")) {
            Some(port) => whole_port(port),
            None => Some(if as_boolean(field(settings, "encryption"), false) {
                ports.secure
            } else {
                ports.port
            }),
        };
        monitor.notes.push(note_with(
            NoteCode::MonitorChecksPortOnly,
            [("protocol", NoteValue::from(protocol))],
        ));
        return monitor;
    }

    if check_type == "dns" {
        let mut monitor = plain_monitor(basics, "DNS", "DNS");
        let nameserver = as_string(field(settings, "nameserver"));
        if !nameserver.is_empty() {
            monitor.dns_server = Some(nameserver);
        }
        if !as_string(field(settings, "expectedip")).is_empty() {
            monitor.notes.push(note(NoteCode::MonitorDnsAnswersLeftOut));
        }
        return monitor;
    }

    to_unsupported_monitor(UnsupportedCheckInput {
        source_type: unsupported_type_name(&check_type).to_string(),
        destination: (!basics.hostname.is_empty()).then_some(basics.hostname),
        source_id: basics.source_id,
        name: basics.name,
        skip_reason: None,
    })
}

/// `toWebMonitor`: an HTTP check as the Website or API monitor that loads
/// the same address, with the text the page should (or should not) contain.
fn to_web_monitor(basics: CheckBasics, settings: &Value) -> ImportedMonitor {
    let is_encrypted = as_boolean(field(settings, "encryption"), false);
    let port = as_number(field(settings, "port"));
    let default_port = if is_encrypted { 443.0 } else { 80.0 };
    // The port, written as JavaScript writes the number.
    let port_part = match port {
        Some(port) if port != default_port => format!(":{}", as_string(&Value::from(port))),
        _ => String::new(),
    };
    let path = as_string(field(settings, "url"));
    let path = if path.is_empty() {
        "/".to_string()
    } else {
        path
    };
    let url = format!(
        "{}://{}{port_part}{}{path}",
        if is_encrypted { "https" } else { "http" },
        basics.hostname,
        if path.starts_with('/') { "" } else { "/" },
    );
    let should_contain = as_string(field(settings, "shouldcontain"));
    let should_not_contain = as_string(field(settings, "shouldnotcontain"));
    let post_data = as_string(field(settings, "postdata"));
    let keyword = if !should_contain.is_empty() {
        Some(ImportedKeyword {
            value: should_contain,
            is_present: true,
            is_case_sensitive: true,
        })
    } else if !should_not_contain.is_empty() {
        Some(ImportedKeyword {
            value: should_not_contain,
            is_present: false,
            is_case_sensitive: true,
        })
    } else {
        None
    };
    let method = if post_data.is_empty() { "GET" } else { "POST" };
    to_http_monitor(HttpCheckInput {
        source_id: basics.source_id,
        name: basics.name,
        source_type: "HTTP".to_string(),
        url,
        method: Some(method.to_string()),
        headers: read_headers(field(settings, "requestheaders")),
        body: (!post_data.is_empty()).then_some(post_data),
        interval_seconds: basics.interval_seconds,
        keyword,
        signs_in: !as_string(field(settings, "username")).is_empty(),
        is_paused: basics.is_paused,
        ..HttpCheckInput::default()
    })
}

/// `readHeaders`: a check's request headers, in either of the shapes
/// Pingdom writes them - an object of names and values, or "Name: value"
/// lines.
fn read_headers(value: &Value) -> Vec<HttpCheckHeader> {
    if let Value::Array(lines) = value {
        return lines
            .iter()
            .map(as_string)
            .filter_map(|line| {
                let (name, header_value) = line.split_once(':')?;
                Some(HttpCheckHeader {
                    name: name.trim().to_string(),
                    value: header_value.trim().to_string(),
                })
            })
            .collect();
    }
    let Value::Object(headers) = value else {
        return Vec::new();
    };
    headers
        .iter()
        .map(|(name, value)| HttpCheckHeader {
            name: name.clone(),
            value: as_string(value),
        })
        // Pingdom sends its own user agent: not a header the check chose.
        .filter(|header| header.name.to_lowercase() != "user-agent")
        .collect()
}

/// `plainMonitor`: a check OneUptime checks the same way, on its host.
fn plain_monitor(basics: CheckBasics, source_type: &str, monitor_type: &str) -> ImportedMonitor {
    let mut notes = interval_notes(basics.interval_seconds);
    if basics.is_paused {
        notes.push(note(NoteCode::MonitorPaused));
    }
    ImportedMonitor {
        source_id: basics.source_id,
        name: basics.name,
        source_type: source_type.to_string(),
        monitor_type: Some(monitor_type.to_string()),
        destination: Some(basics.hostname),
        interval_seconds: basics.interval_seconds,
        is_paused: basics.is_paused,
        notes,
        ..ImportedMonitor::default()
    }
}

/// `toCertificate`: an HTTP check that treats a certificate expiring within
/// so many days as down. OneUptime watches the certificate with its own
/// monitor, which warns that many days ahead.
fn to_certificate(check: &Value, monitor: &ImportedMonitor) -> Option<ImportedMonitor> {
    let settings = field(field(check, "type"), "http");
    let days = as_number(field(settings, "ssl_down_days_before")).unwrap_or(0.0);
    let destination = monitor
        .destination
        .as_deref()
        .filter(|destination| !destination.is_empty())?;
    if days < 1.0 || !as_boolean(field(settings, "verify_certificate"), true) {
        return None;
    }
    to_certificate_monitor(CertificateCheckInput {
        source_id: monitor.source_id.clone(),
        name: monitor.name.clone(),
        url: destination.to_string(),
        warning_days: Some(days),
        interval_seconds: monitor.interval_seconds,
        is_paused: monitor.is_paused,
    })
}

/// `readTransactionChecks`: the transaction checks, each named as left out;
/// none when the token may not read them.
async fn read_transaction_checks(
    client: &mut ToolImportHttpClient,
) -> Result<Vec<ImportedMonitor>, ReadError> {
    let body = match client.get_json("/api/3.1/tms/check", &[]).await {
        Ok(body) => body,
        Err(error) => {
            let error = ReadError::Http(error);
            return if is_list_not_available(&error) {
                Ok(Vec::new())
            } else {
                Err(error)
            };
        }
    };
    Ok(as_array(field(&body, "checks"))
        .iter()
        .filter_map(|check| {
            let id = as_string(field(check, "id"));
            if id.is_empty() {
                return None;
            }
            let source_id = format!("transaction:{id}");
            Some(to_unsupported_monitor(UnsupportedCheckInput {
                name: clean_name(field(check, "name"), &format!("Transaction {source_id}")),
                source_id,
                source_type: "transaction".to_string(),
                ..UnsupportedCheckInput::default()
            }))
        })
        .collect())
}

/// `countMaintenanceWindows`: how many maintenance windows the account has;
/// none when the token may not read them.
async fn count_maintenance_windows(client: &mut ToolImportHttpClient) -> Result<usize, ReadError> {
    match client.get_json("/api/3.1/maintenance", &[]).await {
        Ok(body) => Ok(as_array(field(&body, "maintenance")).len()),
        Err(error) => {
            let error = ReadError::Http(error);
            if is_list_not_available(&error) {
                Ok(0)
            } else {
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    //! Node's `PingdomAdapter.test.ts`, case by case: the adapter against a
    //! fixture Pingdom in API 3.1's documented shapes - what each check type
    //! becomes, which are named as left out, and how it reads: only
    //! api.pingdom.com, the token as a Bearer header, a check's settings
    //! read only when it has any.

    use super::*;
    use crate::tool_import::adapters::fixture_api::{
        context, json, json_status, FixtureApi, RecordingPacer,
    };
    use crate::tool_import::adapters::pingdom_fixtures::{
        pingdom_api, pingdom_checks, pingdom_error, CUSTOM_ID, DATABASE_ID, GATEWAY_ID, HOME_ID,
        INBOX_ID, LOGIN_ID, MAIL_ID, NAMES_ID, ORDERS_ID, PINGDOM_TOKEN, PLAIN_ID, REDIS_ID,
        SYSLOG_ID, TRANSACTION_ID,
    };
    use crate::tool_import::catalog::{ToolImportCredentials, PINGDOM_HOST};
    use crate::tool_import::monitors::{monitor_problem, MonitorProblem};
    use serde_json::json as value;
    use std::collections::{BTreeMap, HashSet};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// 2026-10-08T12:00:00Z, when every read starts.
    const NOW_MS: i64 = 1_791_460_800_000;

    fn settings() -> ReadSettings {
        ReadSettings {
            source: ToolImportSource::Pingdom,
            credentials: ToolImportCredentials {
                api_key: PINGDOM_TOKEN.to_string(),
                ..ToolImportCredentials::default()
            },
            region: String::new(),
        }
    }

    /// Reads `api` from `NOW_MS`, with the pacer that recorded its waits.
    async fn read_with(
        api: &Arc<FixtureApi>,
    ) -> Result<(ToolImportSnapshot, Arc<RecordingPacer>), String> {
        let (context, pacer) = context(api, NOW_MS);
        let snapshot = read(&settings(), &context)
            .await
            .map_err(|error| error.message().to_string())?;
        Ok((snapshot, pacer))
    }

    async fn read_account() -> Result<ToolImportSnapshot, String> {
        Ok(read_with(&pingdom_api()).await?.0)
    }

    fn id(number: i64) -> String {
        number.to_string()
    }

    fn source_ids(snapshot: &ToolImportSnapshot) -> Vec<String> {
        snapshot
            .monitors
            .iter()
            .map(|monitor| monitor.source_id.clone())
            .collect()
    }

    fn monitor_of<'a>(
        snapshot: &'a ToolImportSnapshot,
        source_id: &str,
    ) -> Result<&'a ImportedMonitor, String> {
        snapshot
            .monitors
            .iter()
            .find(|monitor| monitor.source_id == source_id)
            .ok_or_else(|| format!("No monitor {source_id}"))
    }

    fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect()
    }

    fn checks_port_only(protocol: &str) -> crate::tool_import::types::ToolImportNote {
        note_with(
            NoteCode::MonitorChecksPortOnly,
            [("protocol", NoteValue::from(protocol))],
        )
    }

    // ---- What a Pingdom account becomes.

    #[tokio::test]
    async fn every_check_in_the_accounts_order_then_the_transaction_checks_then_the_certificate_monitors(
    ) -> TestResult {
        let snapshot = read_account().await?;
        assert_eq!(snapshot.source, ToolImportSource::Pingdom);
        let mut expected: Vec<String> = pingdom_checks()
            .iter()
            .map(|check| as_string(&check["id"]))
            .collect();
        expected.push(format!("transaction:{TRANSACTION_ID}"));
        expected.push(format!("{HOME_ID}:certificate"));
        assert_eq!(source_ids(&snapshot), expected);
        // Twelve requests, half a second apart.
        assert_eq!(snapshot.read_at, "2026-10-08T12:00:05.500Z");
        Ok(())
    }

    #[tokio::test]
    async fn an_http_check_is_a_website_monitor_on_its_address_with_the_text_it_should_contain_matched_by_case(
    ) -> TestResult {
        let snapshot = read_account().await?;
        assert_eq!(
            *monitor_of(&snapshot, &id(HOME_ID))?,
            ImportedMonitor {
                source_id: id(HOME_ID),
                name: "Home page".into(),
                source_type: "HTTP".into(),
                monitor_type: Some("Website".into()),
                destination: Some("https://example.com/".into()),
                http_method: Some("GET".into()),
                follow_redirects: None,
                timeout_seconds: None,
                interval_seconds: Some(300.0),
                is_paused: false,
                keyword: Some(ImportedKeyword {
                    value: "Welcome".into(),
                    is_present: true,
                    is_case_sensitive: true,
                }),
                // Pingdom's own user agent is not a header the check chose.
                notes: Vec::new(),
                ..ImportedMonitor::default()
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_check_that_is_down_while_its_certificate_expires_soon_gets_an_ssl_certificate_monitor_warning_that_far_ahead(
    ) -> TestResult {
        let snapshot = read_account().await?;
        assert_eq!(
            *monitor_of(&snapshot, &format!("{HOME_ID}:certificate"))?,
            ImportedMonitor {
                source_id: format!("{HOME_ID}:certificate"),
                name: "Home page certificate".into(),
                source_type: "certificate".into(),
                monitor_type: Some("SSL Certificate".into()),
                destination: Some("https://example.com/".into()),
                interval_seconds: Some(3600.0),
                is_paused: false,
                certificate_expiry_warning_days: Some(14.0),
                notes: Vec::new(),
                ..ImportedMonitor::default()
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_check_that_posts_data_is_an_api_monitor_on_its_port_its_secret_header_left_out_paused_as_it_was(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let orders = monitor_of(&snapshot, &id(ORDERS_ID))?;
        assert_eq!(orders.monitor_type.as_deref(), Some("API"));
        assert_eq!(
            orders.destination.as_deref(),
            Some("https://api.example.com:8443/orders")
        );
        assert_eq!(orders.http_method.as_deref(), Some("POST"));
        assert_eq!(orders.request_headers, Some(headers(&[("X-Team", "shop")])));
        assert_eq!(orders.request_body.as_deref(), Some(r#"{"ping":true}"#));
        assert_eq!(orders.interval_seconds, Some(60.0));
        assert!(orders.is_paused);
        assert_eq!(
            orders.notes,
            vec![
                note_with(
                    NoteCode::MonitorHeaderLeftOut,
                    [("header", NoteValue::from("X-Api-Key"))],
                ),
                note(NoteCode::MonitorPaused),
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn text_that_should_not_be_there_headers_as_lines_and_a_sign_in_that_is_said_not_copied(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let login = monitor_of(&snapshot, &id(LOGIN_ID))?;
        assert_eq!(login.monitor_type.as_deref(), Some("API"));
        assert_eq!(
            login.destination.as_deref(),
            Some("http://login.example.com/login")
        );
        assert_eq!(login.http_method.as_deref(), Some("GET"));
        assert_eq!(login.request_headers, Some(headers(&[("X-Env", "prod")])));
        assert_eq!(
            login.keyword,
            Some(ImportedKeyword {
                value: "Error".into(),
                is_present: false,
                is_case_sensitive: true,
            })
        );
        assert_eq!(login.interval_seconds, Some(900.0));
        assert_eq!(login.notes, vec![note(NoteCode::MonitorSignInLeftOut)]);
        assert!(!serde_json::to_string(login)?.contains("admin"));
        Ok(())
    }

    #[tokio::test]
    async fn no_certificate_monitor_where_the_check_ignores_certificates_or_never_warns(
    ) -> TestResult {
        let ids = source_ids(&read_account().await?);
        for check in [ORDERS_ID, LOGIN_ID, PLAIN_ID] {
            assert!(
                !ids.contains(&format!("{check}:certificate")),
                "{check}: {ids:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn tcp_checks_are_port_monitors_one_that_talks_to_the_port_says_only_the_port_is_checked(
    ) -> TestResult {
        let snapshot = read_account().await?;
        assert_eq!(
            *monitor_of(&snapshot, &id(DATABASE_ID))?,
            ImportedMonitor {
                source_id: id(DATABASE_ID),
                name: "Database".into(),
                source_type: "TCP".into(),
                monitor_type: Some("Port".into()),
                destination: Some("db.example.com".into()),
                port: Some(5432),
                interval_seconds: Some(300.0),
                is_paused: false,
                notes: Vec::new(),
                ..ImportedMonitor::default()
            }
        );
        let redis = monitor_of(&snapshot, &id(REDIS_ID))?;
        assert_eq!(redis.port, Some(6379));
        assert_eq!(redis.notes, vec![checks_port_only("TCP")]);
        Ok(())
    }

    #[tokio::test]
    async fn mail_checks_are_port_monitors_on_their_protocols_port_secure_or_not() -> TestResult {
        let snapshot = read_account().await?;
        let mail = monitor_of(&snapshot, &id(MAIL_ID))?;
        assert_eq!(mail.source_type, "SMTP");
        assert_eq!(mail.monitor_type.as_deref(), Some("Port"));
        assert_eq!(mail.destination.as_deref(), Some("mail.example.com"));
        assert_eq!(mail.port, Some(465));
        assert_eq!(mail.notes, vec![checks_port_only("SMTP")]);
        let inbox = monitor_of(&snapshot, &id(INBOX_ID))?;
        assert_eq!(inbox.source_type, "IMAP");
        assert_eq!(inbox.port, Some(143));
        assert_eq!(inbox.interval_seconds, Some(1800.0));
        Ok(())
    }

    #[tokio::test]
    async fn ping_and_dns_checks_keep_their_host_and_name_server_a_dns_checks_expected_address_is_said(
    ) -> TestResult {
        let snapshot = read_account().await?;
        let gateway = monitor_of(&snapshot, &id(GATEWAY_ID))?;
        assert_eq!(gateway.monitor_type.as_deref(), Some("Ping"));
        assert_eq!(gateway.destination.as_deref(), Some("10.0.0.1"));
        assert_eq!(gateway.interval_seconds, Some(60.0));
        assert!(gateway.notes.is_empty());
        let names = monitor_of(&snapshot, &id(NAMES_ID))?;
        assert_eq!(names.monitor_type.as_deref(), Some("DNS"));
        assert_eq!(names.destination.as_deref(), Some("example.com"));
        assert_eq!(names.dns_server.as_deref(), Some("8.8.8.8"));
        assert_eq!(names.interval_seconds, Some(3600.0));
        assert_eq!(names.notes, vec![note(NoteCode::MonitorDnsAnswersLeftOut)]);
        Ok(())
    }

    #[tokio::test]
    async fn udp_custom_http_and_transaction_checks_are_named_as_left_out() -> TestResult {
        let snapshot = read_account().await?;
        let syslog = monitor_of(&snapshot, &id(SYSLOG_ID))?;
        assert_eq!(syslog.source_type, "UDP");
        assert_eq!(syslog.monitor_type, None);
        assert_eq!(syslog.destination.as_deref(), Some("logs.example.com"));
        let custom = monitor_of(&snapshot, &id(CUSTOM_ID))?;
        assert_eq!(custom.source_type, "custom HTTP");
        assert_eq!(custom.monitor_type, None);
        assert_eq!(
            *monitor_of(&snapshot, &format!("transaction:{TRANSACTION_ID}"))?,
            ImportedMonitor {
                source_id: format!("transaction:{TRANSACTION_ID}"),
                name: "Checkout flow".into(),
                source_type: "transaction".into(),
                monitor_type: None,
                is_paused: false,
                notes: Vec::new(),
                ..ImportedMonitor::default()
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn maintenance_windows_are_counted_not_brought_over() -> TestResult {
        assert_eq!(
            read_account().await?.notes,
            vec![note_with(
                NoteCode::MaintenanceWindowsNotRead,
                [("count", NoteValue::from(3_usize))],
            )]
        );
        Ok(())
    }

    // ---- How it reads.

    #[tokio::test]
    async fn only_api_pingdom_com_the_token_as_a_bearer_header_half_a_second_apart() -> TestResult {
        let api = pingdom_api();
        let (_, pacer) = read_with(&api).await?;
        let hosts: HashSet<String> = api
            .urls()
            .iter()
            .filter_map(|url| url.host_str().map(str::to_string))
            .collect();
        assert_eq!(hosts, HashSet::from([PINGDOM_HOST.to_string()]));
        let bearer = format!("Bearer {PINGDOM_TOKEN}");
        let requests = api.requests();
        assert!(requests.iter().all(|request| request
            .headers
            .iter()
            .any(|(name, value)| name == "Authorization" && *value == bearer)));
        assert_eq!(pacer.waits(), vec![500_u64; requests.len() - 1]);
        let list = api
            .calls_to("/api/3.1/checks")
            .first()
            .cloned()
            .ok_or("the check list is read")?;
        assert_eq!(
            FixtureApi::query_of(&list, "include_tags").as_deref(),
            Some("true")
        );
        assert_eq!(
            FixtureApi::query_of(&list, "showencryption").as_deref(),
            Some("true")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_checks_settings_are_read_only_for_the_checks_that_have_any() -> TestResult {
        let api = pingdom_api();
        read_with(&api).await?;
        for check in [GATEWAY_ID, SYSLOG_ID, CUSTOM_ID] {
            assert!(
                api.calls_to(&format!("/api/3.1/checks/{check}")).is_empty(),
                "{check}"
            );
        }
        for check in [HOME_ID, ORDERS_ID, DATABASE_ID, NAMES_ID] {
            assert_eq!(
                api.calls_to(&format!("/api/3.1/checks/{check}")).len(),
                1,
                "{check}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_check_deleted_while_reading_is_left_out_and_the_rest_still_come() -> TestResult {
        let api = pingdom_api();
        api.route(
            &format!("/api/3.1/checks/{DATABASE_ID}"),
            vec![json_status(pingdom_error(404, "Check not found"), 404)],
        );
        let (snapshot, _) = read_with(&api).await?;
        assert!(!source_ids(&snapshot).contains(&id(DATABASE_ID)));
        assert_eq!(snapshot.monitors.len(), pingdom_checks().len() + 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_token_stops_the_read_with_what_to_check() -> TestResult {
        let api = pingdom_api();
        api.route(
            "/api/3.1/checks",
            vec![json_status(pingdom_error(401, "Invalid token"), 401)],
        );
        let (context, _) = context(&api, NOW_MS);
        let failure = read(&settings(), &context)
            .await
            .err()
            .ok_or("the read should fail")?;
        assert!(matches!(failure, ReadError::Read(_)), "{failure:?}");
        assert_eq!(
            failure.message(),
            "Pingdom did not accept the API key. Check that you copied the whole token, and that it is an API token from My Pingdom > Settings > Pingdom API."
        );
        assert!(!failure.message().contains(PINGDOM_TOKEN));
        Ok(())
    }

    #[tokio::test]
    async fn transaction_checks_and_maintenance_windows_the_token_may_not_read_say_nothing(
    ) -> TestResult {
        let api = pingdom_api();
        api.route(
            "/api/3.1/tms/check",
            vec![json_status(pingdom_error(403, "Forbidden"), 403)],
        )
        .route(
            "/api/3.1/maintenance",
            vec![json_status(pingdom_error(403, "Forbidden"), 403)],
        );
        let (snapshot, _) = read_with(&api).await?;
        assert!(snapshot.notes.is_empty(), "{:?}", snapshot.notes);
        assert_eq!(snapshot.monitors.len(), pingdom_checks().len() + 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_check_with_no_id_is_skipped() -> TestResult {
        let api = pingdom_api();
        api.route(
            "/api/3.1/checks",
            vec![json(value!({
                "checks": [{ "name": "Ghost", "type": "http", "hostname": "ghost.example" }],
            }))],
        );
        let (snapshot, _) = read_with(&api).await?;
        assert_eq!(
            source_ids(&snapshot),
            vec![format!("transaction:{TRANSACTION_ID}")]
        );
        Ok(())
    }

    // ---- The rest of what a check's settings say (`toMonitor`).

    #[test]
    fn the_rest_of_what_a_checks_settings_say() {
        // POP3 on its own port, plain or over TLS, unless the check names one.
        let pop3 = |pop3_settings: Value| {
            to_monitor(&value!({
                "id": 7, "name": "Mailbox", "hostname": "pop.example.com",
                "type": { "pop3": pop3_settings },
            }))
        };
        assert_eq!(pop3(value!({})).port, Some(110));
        assert_eq!(pop3(value!({ "encryption": true })).port, Some(995));
        assert_eq!(
            pop3(value!({ "encryption": true, "port": 1995 })).port,
            Some(1995)
        );
        assert_eq!(pop3(value!({})).source_type, "POP3");
        // A port that is not a whole number is no port: the preview names the
        // address as one OneUptime cannot read, as Node's did.
        let odd_port = pop3(value!({ "port": 110.5 }));
        assert_eq!(odd_port.port, None);
        assert_eq!(monitor_problem(&odd_port), Some(MonitorProblem::Address));
        // Plain HTTP on a port of its own; paused by its flag; no name, no pace.
        let web = to_monitor(&value!({
            "id": 8, "hostname": "intranet.example.com", "paused": true,
            "type": { "http": { "url": "status", "port": 8080 } },
        }));
        assert_eq!(
            web.destination.as_deref(),
            Some("http://intranet.example.com:8080/status")
        );
        assert_eq!(web.name, "Check 8");
        assert!(web.is_paused);
        assert_eq!(web.interval_seconds, None);
        assert_eq!(web.notes, vec![note(NoteCode::MonitorPaused)]);
        // A type Pingdom may add later is named as it is called.
        let later = to_monitor(&value!({ "id": 9, "name": "Later", "type": "grpc" }));
        assert_eq!(later.source_type, "grpc");
        assert_eq!(later.monitor_type, None);
        assert_eq!(later.destination, None);
        // An HTTP check with a certificate warning but plain HTTP gets no certificate monitor.
        assert_eq!(
            to_monitors(&value!({
                "id": 10, "name": "Plain", "hostname": "plain.example.com",
                "type": { "http": { "encryption": false, "ssl_down_days_before": 30 } },
            }))
            .len(),
            1
        );
    }
}
