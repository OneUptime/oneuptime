//! CrowdStrike Falcon's alerts (`CrowdStrikeFalconConnector.ts`), read by when Falcon created
//! them: an alert raised an hour after the behaviour it describes is in the window that covers
//! its creation.
//!
//! Each page costs two requests: its ids, oldest first, and their alerts. The ids being in order
//! is what lets a read that stops early say where the next goes on from.

mod blocking;
mod client;

pub use blocking::{CHECK_KEY as BLOCK_CHECK_KEY, CHECK_NAME as BLOCK_CHECK_NAME};
pub use client::{created_between, FalconClient, IdPage, CLOUDS, OFFSET_CEILING, PAGE_SIZE};

use crate::catalog::{Provider, BLOCK_INDICATORS_KEY};
use crate::transport::ConnectorTransport;
use crate::{
    iso, setting_text, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSample,
    ConnectorSettings, FetchOptions, FetchResult, FetchWindow, SecurityEventConnector, TestOptions,
    TestResult,
};
use async_trait::async_trait;
use blocking::Asker;
use chrono::{DateTime, Duration, Utc};
use ou_security::connector_normalizers::crowdstrike_falcon as normalizer;
use ou_security::log_parsers::helpers::{parse_event_time, read_string, read_value};
use ou_security::log_parsers::json::JsObject;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

const AUTHENTICATION: (&str, &str) = ("authentication", "Authenticate with CrowdStrike Falcon");
const READ: (&str, &str) = ("read-permission", "Read alerts from the Falcon Alerts API");
const AVAILABLE: (&str, &str) = ("detections-available", "Alerts available to import");

const RATE_LIMITED: &str = "Falcon is rate limiting this API client. Wait a few minutes (at least the X-RateLimit-RetryAfter period when the message names one) and test again; scheduled polls retry automatically.";
const READ_THE_MESSAGE: &str = "Read the message prefix to see which step failed, then follow the troubleshooting section of the CrowdStrike Falcon integration docs.";

/// The connector.
#[derive(Debug)]
pub struct CrowdStrikeFalconConnector {
    transport: Arc<dyn ConnectorTransport>,
}

struct Settings {
    client_id: String,
    client_secret: String,
    cloud: &'static str,
    host: &'static str,
}

impl Settings {
    fn read(settings: &ConnectorSettings) -> Result<Self, ConnectorError> {
        let definition = Provider::CrowdStrikeFalcon.definition();
        let refuse = |key: &str, why: &str| {
            Err(ConnectorError::new(format!(
                "{} {why}",
                definition.field_title(key)
            )))
        };
        let client_id = setting_text(&settings.config, "clientId");
        let named = setting_text(&settings.config, "cloud").to_lowercase();
        let client_secret = setting_text(&settings.secrets, "clientSecret");
        // Falcon does not say what an id is made of, so only what can never be one is refused: a
        // wrong one is told by the sign-in.
        let is_id = (8..=128).contains(&client_id.len())
            && client_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'));
        if !is_id {
            return refuse("clientId", "must be the Falcon API client ID shown under API clients and keys in the Falcon console.");
        }
        let named = if named.is_empty() { "us-1" } else { &named };
        let Some((cloud, host)) = CLOUDS.into_iter().find(|(cloud, _)| *cloud == named) else {
            let clouds: Vec<&str> = CLOUDS.iter().map(|(cloud, _)| *cloud).collect();
            return refuse("cloud", &format!("must be one of: {}.", clouds.join(", ")));
        };
        if client_secret.is_empty() {
            return refuse("clientSecret", "is required.");
        }
        Ok(Self {
            client_id,
            client_secret,
            cloud,
            host,
        })
    }
}

/// What to do when Falcon did not let the client in. It answers a client of another cloud 401 or
/// 403, which reads like a wrong secret, so the cloud is named first.
fn sign_in_remediation(error: &ConnectorError, parsed: &Settings) -> String {
    match error.status() {
        Some(401 | 403) => format!("Falcon rejected the client credentials. Check that the Falcon cloud ({}) is the cloud your CID is hosted in (Support and resources > API clients and keys shows the cloud next to the client), that the Client ID matches that API client, and that the Client secret is the one issued with it. Secrets are shown once; if it was lost, reset it in the Falcon console and use Update credentials here.", parsed.cloud),
        Some(429) => RATE_LIMITED.to_owned(),
        None if error.message().contains("could not be completed") => no_answer(parsed),
        _ => READ_THE_MESSAGE.to_owned(),
    }
}

fn read_remediation(error: &ConnectorError, parsed: &Settings) -> String {
    match error.status() {
        Some(403) => "The token was accepted but the Alerts API refused the query. In the Falcon console, open Support and resources > API clients and keys, edit this API client and enable the Alerts: Read scope, then save. Scope changes apply to the next token, so test again after a minute.".to_owned(),
        Some(401) => format!("The token was minted but the Alerts API refused it. Check that the Falcon cloud ({}) matches the cloud of the CID that issued the API client.", parsed.cloud),
        Some(429) => RATE_LIMITED.to_owned(),
        Some(400) => "Falcon rejected the alerts query. The connector sends a fixed FQL filter on created_timestamp; copy the report and contact OneUptime support with it.".to_owned(),
        None if error.message().contains("could not be completed") => no_answer(parsed),
        _ => READ_THE_MESSAGE.to_owned(),
    }
}

fn no_answer(parsed: &Settings) -> String {
    format!("Falcon did not answer in time. Check outbound connectivity from the OneUptime API and worker processes to {}.", parsed.host)
}

fn check(
    step: (&str, &str),
    status: CheckStatus,
    started: Instant,
    message: &str,
) -> ConnectorCheck {
    ConnectorCheck::new(step.0, step.1, status, started, message)
}

/// `alerts` in the order of the ids they were asked for by: Falcon does not promise to answer in
/// it, and where a read got to depends on it. One nobody asked for goes last, where it can only
/// make that more careful.
fn in_query_order(ids: &[String], alerts: Vec<JsObject>) -> Vec<JsObject> {
    let positions: HashMap<&str, usize> = ids
        .iter()
        .enumerate()
        .rev()
        .map(|(index, id)| (id.as_str(), index))
        .collect();
    let mut ranked: Vec<(usize, JsObject)> = alerts
        .into_iter()
        .map(|alert| {
            let id = read_string(&alert, "composite_id");
            (
                positions.get(id.as_str()).copied().unwrap_or(ids.len()),
                alert,
            )
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, alert)| alert).collect()
}

/// When the last alert read was created: where the next poll goes on from. `Err` when Falcon gave
/// them out of order, as then nothing says everything before it was read. A creation time outside
/// the window says nothing of it: the filter leaves such alerts out.
fn resume_point(alerts: &[JsObject], window: FetchWindow) -> Result<Option<DateTime<Utc>>, ()> {
    let mut latest: Option<DateTime<Utc>> = None;
    for alert in alerts {
        let created = parse_event_time(read_value(alert, "created_timestamp"))
            .filter(|at| (window.start..window.end).contains(at));
        match (created, latest) {
            (Some(created), Some(latest)) if created < latest => return Err(()),
            (Some(created), _) => latest = Some(created),
            (None, _) => {}
        }
    }
    Ok(latest)
}

#[async_trait]
impl SecurityEventConnector for CrowdStrikeFalconConnector {
    fn validate_settings(&self, settings: &ConnectorSettings) -> Result<(), ConnectorError> {
        Settings::read(settings).map(|_| ())
    }

    async fn test_connection(
        &self,
        settings: &ConnectorSettings,
        options: &TestOptions,
    ) -> TestResult {
        let blocks = settings.config.get(BLOCK_INDICATORS_KEY) == Some(&Value::Bool(true));
        let parsed = match Settings::read(settings) {
            Ok(parsed) => parsed,
            Err(error) => {
                let mut checks = vec![check(
                    AUTHENTICATION,
                    CheckStatus::Fail,
                    Instant::now(),
                    error.message(),
                )
                .with_remediation(
                    "Correct the highlighted setting and test again. Nothing was contacted.",
                )];
                if blocks {
                    checks.push(blocking_skipped());
                }
                return checks.into();
            }
        };
        let client = self.client(&parsed, options.request_timeout);
        let mut checks = self.read_checks(&client, &parsed).await;
        if blocks {
            let is_signed_in = checks
                .iter()
                .any(|check| check.key == AUTHENTICATION.0 && check.status == CheckStatus::Pass);
            // The token the checks before signed in with, asked of Falcon again only if it ran out.
            let token = if is_signed_in {
                client.access_token().await.ok()
            } else {
                None
            };
            checks.push(match token {
                Some(token) => {
                    Asker {
                        transport: self.transport.as_ref(),
                        host: parsed.host,
                        client_secret: &parsed.client_secret,
                        token: &token,
                    }
                    .check()
                    .await
                }
                None => blocking_skipped(),
            });
        }
        checks.into()
    }

    async fn fetch_events(
        &self,
        settings: &ConnectorSettings,
        window: FetchWindow,
        options: &FetchOptions,
    ) -> Result<FetchResult, ConnectorError> {
        let parsed = Settings::read(settings)?;
        let client = self.client(&parsed, options.request_timeout);
        let filter = created_between(window.start, window.end);
        let mut alerts: Vec<JsObject> = Vec::new();
        // Alerts are created while the pages are read, so an id can come twice.
        let mut seen: HashSet<String> = HashSet::new();
        let mut offset = 0;
        let too_many = || {
            format!(
                "Stopped after collecting {} alerts; the window holds more.",
                options.max_events
            )
        };

        let stopped: Option<String> = loop {
            // A page is its ids and its alerts, and the first one a token: never half of it.
            let sent = client.request_count();
            let needed = if sent == 0 { 3 } else { 2 };
            if sent + needed > options.max_requests {
                break Some(format!(
                    "Stopped after {sent} requests before reading the whole window."
                ));
            }
            // The alerts past it are still reached: the next poll goes on from the last one read,
            // at an offset of none.
            if offset + PAGE_SIZE > OFFSET_CEILING {
                break Some(format!("Falcon's alerts query cannot page past {OFFSET_CEILING} results and this window holds more."));
            }
            let page = client.alert_ids(&filter, PAGE_SIZE, offset).await?;
            let mut ids: Vec<String> = page
                .ids
                .iter()
                .filter(|id| seen.insert((*id).clone()))
                .cloned()
                .collect();
            let room = options.max_events.saturating_sub(alerts.len());
            let is_cut = ids.len() > room;
            ids.truncate(room);
            if !ids.is_empty() {
                alerts.extend(in_query_order(&ids, client.alerts(&ids).await?));
            }
            if is_cut {
                break Some(too_many());
            }
            offset += page.ids.len();
            // Read to its end once Falcon says so, or gives less than a page: it leaves the total
            // out at times.
            if page.ids.len() < PAGE_SIZE || page.total.is_some_and(|total| offset as u64 >= total)
            {
                break None;
            }
            if alerts.len() >= options.max_events {
                break Some(too_many());
            }
        };

        let mut result = FetchResult {
            fetched_count: alerts.len() as u64,
            complete: stopped.is_none(),
            request_count: client.request_count(),
            ..FetchResult::default()
        };
        for alert in &alerts {
            if !normalizer::is_recognized(alert) {
                result.rejected_count += 1;
                continue;
            }
            let normalized = normalizer::normalize(alert);
            if result.samples.len() < options.sample_limit {
                let said = |path: &str| Some(read_string(alert, path)).filter(|s| !s.is_empty());
                result.samples.push(ConnectorSample {
                    id: normalized.event_uid.clone(),
                    title: normalized.message.clone(),
                    severity: normalized.severity_name.clone(),
                    created_time: said("created_timestamp"),
                    event_time: said("timestamp").or_else(|| Some(iso(normalized.time))),
                    is_alert: None,
                });
            }
            result.events.push(normalized);
        }
        if let Some(why) = stopped {
            match resume_point(&alerts, window) {
                Ok(Some(at)) => {
                    result.resume_after = Some(at);
                    result.warnings.push(format!("{why} Alerts are read oldest first; every alert created before {} was read.", iso(at)));
                }
                Ok(None) => result.warnings.push(why),
                Err(()) => {
                    result.warnings.push(why);
                    result.warnings.push("Falcon returned alerts out of created_timestamp order, so this run cannot name a point to resume from.".to_owned());
                }
            }
        }
        Ok(result)
    }
}

fn blocking_skipped() -> ConnectorCheck {
    ConnectorCheck::skipped(
        BLOCK_CHECK_KEY,
        BLOCK_CHECK_NAME,
        "Skipped because authentication failed.",
    )
}

impl CrowdStrikeFalconConnector {
    /// The connector, asking Falcon through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self { transport }
    }

    fn client(&self, parsed: &Settings, timeout: std::time::Duration) -> FalconClient {
        FalconClient::new(
            parsed.host,
            parsed.client_id.clone(),
            parsed.client_secret.clone(),
            Arc::clone(&self.transport),
            timeout,
        )
    }

    /// Signing in, one alert read, and how many there are, each asked once the one before passed.
    async fn read_checks(&self, client: &FalconClient, parsed: &Settings) -> Vec<ConnectorCheck> {
        let started = Instant::now();
        let mut checks = match client.access_token().await {
            Ok(_) => vec![check(
                AUTHENTICATION,
                CheckStatus::Pass,
                started,
                &format!(
                    "Falcon issued an OAuth2 access token for the {} cloud ({}).",
                    parsed.cloud.to_uppercase(),
                    client.host()
                ),
            )],
            Err(error) => {
                let why = "Skipped because authentication failed.";
                return vec![
                    check(AUTHENTICATION, CheckStatus::Fail, started, error.message())
                        .with_remediation(sign_in_remediation(&error, parsed)),
                    ConnectorCheck::skipped(READ.0, READ.1, why),
                    ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why),
                ];
            }
        };

        let now = Utc::now();
        let (day_ago, week_ago) = (now - Duration::days(1), now - Duration::days(7));
        let started = Instant::now();
        match client.alert_ids(&created_between(day_ago, now), 1, 0).await {
            Ok(page) => {
                let plural = if page.ids.len() == 1 { "" } else { "s" };
                checks.push(check(
                    READ,
                    CheckStatus::Pass,
                    started,
                    &format!("The Alerts API accepted a query with the Alerts: Read scope ({} alert id{plural} returned for a one-record probe over the last 24 hours).", page.ids.len()),
                ));
            }
            Err(error) => {
                checks.push(
                    check(READ, CheckStatus::Fail, started, error.message())
                        .with_remediation(read_remediation(&error, parsed)),
                );
                checks.push(ConnectorCheck::skipped(
                    AVAILABLE.0,
                    AVAILABLE.1,
                    "Skipped because the read check failed.",
                ));
                return checks;
            }
        }

        let started = Instant::now();
        let counted = async {
            Ok::<_, ConnectorError>((
                client.count_created_between(day_ago, now).await?,
                client.count_created_between(week_ago, now).await?,
            ))
        };
        checks.push(match counted.await {
            Ok((day, week)) => available(day, week, started),
            Err(error) => check(AVAILABLE, CheckStatus::Fail, started, error.message())
                .with_remediation(read_remediation(&error, parsed)),
        });
        checks
    }
}

fn available(day: (u64, bool), week: (u64, bool), started: Instant) -> ConnectorCheck {
    let label = |(count, is_exact): (u64, bool)| {
        if is_exact {
            count.to_string()
        } else {
            format!("{count}+")
        }
    };
    let (in_a_day, in_a_week) = (label(day), label(week));
    let is_empty = day.0 == 0 && week.0 == 0;
    let made = if is_empty {
        check(AVAILABLE, CheckStatus::Warn, started, "No alerts were created in the last 7 days. Polling will import new alerts as Falcon creates them.")
            .with_remediation("Confirm that alerts exist for this CID in the Falcon console (Endpoint security > Endpoint detections, or Next-Gen SIEM > Alerts). A CID with no sensors deployed produces none.")
    } else {
        let plural = if in_a_day == "1" { "" } else { "s" };
        check(
            AVAILABLE,
            CheckStatus::Pass,
            started,
            &format!("{in_a_day} alert{plural} created in the last 24 hours and {in_a_week} in the last 7 days."),
        )
    };
    made.with_details(json!({
        "createdLast24h": in_a_day,
        "createdLast7d": in_a_week,
        "hasMoreLast24h": !day.1,
        "hasMoreLast7d": !week.1,
    }))
}
