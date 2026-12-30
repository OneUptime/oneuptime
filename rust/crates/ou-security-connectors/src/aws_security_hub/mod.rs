//! AWS Security Hub's findings (`AwsSecurityHubConnector.ts`): those of one Region of one
//! account, best the administrator's home Region, where every member account's are collected.
//!
//! They are read by `CreatedAt`, oldest first. That is when a finding's product created it, and
//! Security Hub has it minutes later, or hours when its delivery was tried again: the catalog
//! gives its polls ten minutes of overlap and an hourly look at the three hours before.

mod client;

use crate::ordered_read::{resume_point, OutOfOrder};
use crate::transport::ConnectorTransport;
use crate::{
    iso, setting_text, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSample,
    ConnectorSettings, FetchOptions, FetchResult, FetchWindow, SecurityEventConnector, TestOptions,
    TestResult,
};
use async_trait::async_trait;
use chrono::{Duration, Utc};
use client::{is_of_the_key, is_of_the_policy, AccessKey, Page, SecurityHubClient, PAGE_SIZE};
use ou_security::connector_normalizers::aws_security_hub as normalizer;
use ou_security::log_parsers::helpers::{parse_event_time, read_string, read_value};
use ou_security::log_parsers::json::JsObject;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};

const AUTHENTICATION: (&str, &str) = ("authentication", "Authenticate with AWS");
const READ: (&str, &str) = ("read-permission", "Read findings");
const AVAILABLE: (&str, &str) = ("detections-available", "Findings available to import");

const UNREACHED: &str = "Security Hub could not be reached or did not answer in time. Check outbound HTTPS access (DNS, firewall, proxy) from the OneUptime app and worker processes to securityhub.<region>.amazonaws.com and test again.";
const THROTTLED: &str =
    "Security Hub is throttling GetFindings for this account. Wait a minute and test again.";
const BROKEN: &str = "Security Hub reported a server-side problem. Test again in a few minutes; polling retries on its own.";

/// The connector.
#[derive(Debug)]
pub struct AwsSecurityHubConnector {
    transport: Arc<dyn ConnectorTransport>,
}

struct Settings {
    region: String,
    access_key_id: String,
    secret_access_key: String,
    session_token: String,
}

/// Whether `text` is a Region's code (`us-east-1`, `us-gov-west-1`): it goes into an address
/// (`AwsSecurityHubClient.validateRegion`, which the Amazon Bedrock connection checks with too).
pub fn is_region(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let is_word = |part: &&str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase());
    match parts.as_slice() {
        [partition, words @ .., number] => {
            (2..=4).contains(&partition.len())
                && is_word(partition)
                && !words.is_empty()
                && words.iter().all(is_word)
                && !number.is_empty()
                && number.bytes().all(|b| b.is_ascii_digit())
        }
        _ => false,
    }
}

impl Settings {
    fn read(settings: &ConnectorSettings) -> Result<Self, ConnectorError> {
        let read = Self {
            region: setting_text(&settings.config, "region").to_lowercase(),
            access_key_id: setting_text(&settings.config, "accessKeyId"),
            secret_access_key: setting_text(&settings.secrets, "secretAccessKey"),
            session_token: setting_text(&settings.secrets, "sessionToken"),
        };
        let id = &read.access_key_id;
        let is_id = (16..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric());
        let is_temporary = id.starts_with("ASIA");
        let why = if !is_region(&read.region) {
            "Region must be an AWS Region code such as us-east-1, eu-central-1 or us-gov-west-1."
        } else if !is_id {
            "Access key ID must be 16-128 letters or digits, such as the 20-character id that starts with AKIA (long-lived) or ASIA (temporary)."
        } else if read.secret_access_key.is_empty() {
            "Secret access key is required."
        } else if is_temporary && read.session_token.is_empty() {
            // AWS answers either mistake as it does a wrong key.
            "Session token is required for a temporary access key (an Access key ID starting with ASIA)."
        } else if id.starts_with("AKIA") && !read.session_token.is_empty() {
            "Session token must be empty for a long-lived access key (an Access key ID starting with AKIA). Remove the stored Session token, or enter the temporary Access key ID (starting with ASIA) that the token was issued with."
        } else {
            return Ok(read);
        };
        Err(ConnectorError::new(why))
    }

    fn client(
        self,
        transport: &Arc<dyn ConnectorTransport>,
        timeout: StdDuration,
    ) -> SecurityHubClient {
        let key = AccessKey {
            id: self.access_key_id,
            secret: self.secret_access_key,
            session_token: self.session_token,
        };
        SecurityHubClient::new(self.region, key, Arc::clone(transport), timeout)
    }
}

fn sign_in_remediation(error: &ConnectorError) -> &'static str {
    match (error.status(), error.code().unwrap_or("")) {
        (None, _) if error.message().contains("did not complete") => UNREACHED,
        (_, "ExpiredTokenException" | "ExpiredToken") => "The temporary credentials have expired. Issue new credentials with STS and use Update credentials on the connection, or switch to a long-lived access key.",
        (_, "RequestExpired" | "RequestTimeTooSkewed") => "AWS rejected the request time. The OneUptime server clock is more than five minutes off; fix NTP on the app and worker hosts and test again.",
        (Some(404), _) => "No Security Hub endpoint answered at this Region. Compare the Region with the AWS console's Region selector (for example us-east-1) and test again.",
        (Some(429), _) => THROTTLED,
        (Some(500..), _) => BROKEN,
        (Some(403), _) if !is_of_the_key(error) => "AWS answered 403 without an error code, so the response does not say whether the credentials or the IAM policy refused the request. First compare the Access key ID in IAM > Users > the connector user > Security credentials with the connection and paste a fresh Secret access key (plus the Session token for an ASIA key, none for an AKIA key). If the credentials are right, allow securityhub:GetFindings for that user or role.",
        _ => "Open IAM > Users > the connector user > Security credentials and compare the Access key ID with the connection, then create a new access key and paste its Secret access key. For temporary credentials also paste the Session token (leave it empty for a long-lived AKIA key), and use the Region where Security Hub is enabled.",
    }
}

fn read_remediation(error: &ConnectorError) -> &'static str {
    match (error.status(), error.code().unwrap_or("")) {
        (None, _) if error.message().contains("did not complete") => UNREACHED,
        (_, "InvalidAccessException") => "Enable Security Hub in this Region for this account (Security Hub > Get started), or point the connection at the delegated administrator account's home Region where findings are aggregated.",
        (_, "AccessDeniedException") | (Some(403), _) => "Allow securityhub:GetFindings for the IAM identity: attach the AWSSecurityHubReadOnlyAccess managed policy, or an inline policy with Action securityhub:GetFindings on Resource *, to the user or role whose access key the connection uses. To see member accounts' findings, use a key from the Security Hub delegated administrator account in its home (aggregation) Region.",
        (Some(429), _) => THROTTLED,
        (Some(500..), _) => BROKEN,
        _ => "Read the message: it names the step that failed and the response AWS returned. Correct the setting it points at and test again.",
    }
}

#[async_trait]
impl SecurityEventConnector for AwsSecurityHubConnector {
    fn validate_settings(&self, settings: &ConnectorSettings) -> Result<(), ConnectorError> {
        Settings::read(settings).map(|_| ())
    }

    async fn test_connection(
        &self,
        settings: &ConnectorSettings,
        options: &TestOptions,
    ) -> TestResult {
        match Settings::read(settings) {
            Ok(parsed) => {
                let region = parsed.region.clone();
                let client = parsed.client(&self.transport, options.request_timeout);
                checks_of(&client, &region).await.into()
            }
            Err(error) => {
                let why = "Skipped because the configuration is not usable.";
                vec![
                    check(
                        AUTHENTICATION,
                        CheckStatus::Fail,
                        Instant::now(),
                        error.message(),
                    )
                    .with_remediation(
                        "Correct the highlighted setting and test again. Nothing was contacted.",
                    ),
                    ConnectorCheck::skipped(READ.0, READ.1, why),
                    ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why),
                ]
                .into()
            }
        }
    }

    async fn fetch_events(
        &self,
        settings: &ConnectorSettings,
        window: FetchWindow,
        options: &FetchOptions,
    ) -> Result<FetchResult, ConnectorError> {
        let client = Settings::read(settings)?.client(&self.transport, options.request_timeout);
        let most = options.max_events.max(1);
        let mut findings: Vec<JsObject> = Vec::new();
        let mut next: Option<String> = None;
        let stopped = loop {
            let sent = client.request_count();
            if sent >= options.max_requests.max(1) {
                break Some(format!(
                    "{sent} findings requests (the per-run request limit)"
                ));
            }
            let page = client.findings(window, PAGE_SIZE, next.as_deref()).await?;
            let room = most.saturating_sub(findings.len());
            let is_cut = page.findings.len() > room;
            findings.extend(page.findings.into_iter().take(room));
            next = page.next;
            if is_cut || (next.is_some() && findings.len() >= most) {
                break Some(format!(
                    "{} findings (the per-run record limit)",
                    findings.len()
                ));
            }
            if next.is_none() {
                break None;
            }
        };

        let mut result = FetchResult {
            fetched_count: findings.len() as u64,
            complete: stopped.is_none(),
            request_count: client.request_count(),
            ..FetchResult::default()
        };
        for finding in &findings {
            if !normalizer::is_recognized(finding) {
                result.rejected_count += 1;
                continue;
            }
            let event = normalizer::normalize(finding);
            if result.samples.len() < options.sample_limit {
                let said = |key: &str| Some(read_string(finding, key)).filter(|s| !s.is_empty());
                result.samples.push(ConnectorSample {
                    id: event.event_uid.clone(),
                    title: event.message.clone(),
                    severity: event.severity_name.clone(),
                    created_time: said("CreatedAt"),
                    // When what it is about was first seen, so a person sees how far behind it
                    // was made.
                    event_time: said("FirstObservedAt").or_else(|| Some(iso(event.time))),
                    is_alert: None,
                });
            }
            result.events.push(event);
        }
        if let Some(at) = stopped {
            let created = findings
                .iter()
                .map(|finding| parse_event_time(read_value(finding, "CreatedAt")));
            let got_to = match resume_point(created, window) {
                Ok(Some(at)) => {
                    result.resume_after = Some(at);
                    format!("The last finding read was created at {}.", iso(at))
                }
                Ok(None) => {
                    "No finding read carried a readable CreatedAt, so no resume point is reported."
                        .to_owned()
                }
                Err(OutOfOrder) => "Security Hub returned findings out of CreatedAt order, so this run cannot name a point to resume from.".to_owned(),
            };
            result.warnings.push(format!(
                "Stopped after {at} before the window was fully read. {got_to}"
            ));
        }
        Ok(result)
    }
}

impl AwsSecurityHubConnector {
    /// The connector, asking AWS through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self { transport }
    }
}

fn check(step: (&str, &str), status: CheckStatus, started: Instant, said: &str) -> ConnectorCheck {
    ConnectorCheck::new(step.0, step.1, status, started, said)
}

/// One finding read says both whether the key is right and whether it may read: AWS checks the
/// signature before Security Hub looks at the policy. Only Security Hub's own refusal proves the
/// key.
async fn checks_of(client: &SecurityHubClient, region: &str) -> Vec<ConnectorCheck> {
    let now = Utc::now();
    let first_page = |days: i64, size: usize| {
        let window = FetchWindow {
            start: now - Duration::days(days),
            end: now,
        };
        client.findings(window, size, None)
    };
    let started = Instant::now();
    let mut checks = match first_page(1, 1).await {
        Ok(page) => {
            let count = page.findings.len();
            let of_none = if count == 0 {
                " (no finding was created in the last 24 hours)"
            } else {
                ""
            };
            vec![
                check(AUTHENTICATION, CheckStatus::Pass, started, &format!("Security Hub in {region} accepted the Signature Version 4 request signed with the access key.")),
                check(READ, CheckStatus::Pass, started, &format!("Security Hub answered a GetFindings query{of_none}; the IAM identity is allowed securityhub:GetFindings."))
                    .with_details(json!({ "region": region, "sampleFindingCount": count })),
            ]
        }
        Err(error) if is_of_the_policy(&error) => {
            return vec![
                check(AUTHENTICATION, CheckStatus::Pass, started, &format!("Security Hub in {region} verified the request signature, so the access key and secret are valid.")),
                check(READ, CheckStatus::Fail, started, error.message())
                    .with_remediation(read_remediation(&error)),
                ConnectorCheck::skipped(
                    AVAILABLE.0,
                    AVAILABLE.1,
                    "Skipped because findings could not be read.",
                ),
            ];
        }
        Err(error) => {
            let why = "Skipped because authentication failed.";
            return vec![
                check(AUTHENTICATION, CheckStatus::Fail, started, error.message())
                    .with_remediation(sign_in_remediation(&error)),
                ConnectorCheck::skipped(READ.0, READ.1, why),
                ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why),
            ];
        }
    };

    let started = Instant::now();
    let counted = async {
        Ok::<_, ConnectorError>((
            first_page(1, PAGE_SIZE).await?,
            first_page(7, PAGE_SIZE).await?,
        ))
    };
    checks.push(match counted.await {
        Ok((day, week)) => available(&day, &week, started),
        Err(error) => check(AVAILABLE, CheckStatus::Fail, started, error.message())
            .with_remediation(read_remediation(&error)),
    });
    checks
}

/// What there is to import. One page is read of each, so an account with more has "100+".
fn available(day: &Page, week: &Page, started: Instant) -> ConnectorCheck {
    let label = |page: &Page| {
        let more = if page.next.is_some() { "+" } else { "" };
        format!("{}{more}", page.findings.len())
    };
    let (in_a_day, in_a_week) = (label(day), label(week));
    let made = if in_a_day == "0" && in_a_week == "0" {
        check(AVAILABLE, CheckStatus::Warn, started, "No findings were created in the last 7 days. Polling will import new findings as Security Hub creates them.")
            .with_remediation("Confirm that Security Hub has integrations (GuardDuty, Inspector, Macie, IAM Access Analyzer, partner products) or security standards enabled in this Region, and that this account is the administrator or home Region if you expect other accounts' and Regions' findings here. A quiet account is not a connector fault.")
    } else {
        let plural = if in_a_day == "1" { "" } else { "s" };
        check(AVAILABLE, CheckStatus::Pass, started, &format!("{in_a_day} finding{plural} created in the last 24 hours and {in_a_week} in the last 7 days."))
    };
    made.with_details(json!({
        "createdLast24h": day.findings.len(),
        "hasMoreLast24h": day.next.is_some(),
        "createdLast7d": week.findings.len(),
        "hasMoreLast7d": week.next.is_some(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_region_is_a_code_and_nothing_an_address_could_turn_on() {
        for region in ["us-east-1", "us-gov-west-1", "ap-southeast-3", "cn-north-1"] {
            assert!(is_region(region), "{region}");
        }
        for other in [
            "",
            "us-east",
            "us-1",
            "US-EAST-1",
            "us-east-1.evil.example",
            "us-east-1/",
            "-east-1",
        ] {
            assert!(!is_region(other), "{other}");
        }
    }
}
