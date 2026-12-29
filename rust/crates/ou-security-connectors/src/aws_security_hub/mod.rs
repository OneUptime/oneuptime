//! AWS Security Hub's findings (`AwsSecurityHubConnector.ts`): those of one Region of one
//! account, best the administrator's home Region, where every member account's are collected.
//!
//! They are read by `CreatedAt`, oldest first. That is when a finding's product created it, and
//! Security Hub has it minutes later, or hours when its delivery was tried again: the catalog
//! gives its polls ten minutes of overlap and an hourly look at the three hours before.
//!
//! A connection signs in with an access key of its own, or as this server where its operator lets
//! it, and either may sign in to an IAM role from there ([`crate::aws_sign_in`]).

mod client;

use crate::aws_sign_in::{
    fix_the_key, sts_unreached, AwsKeys, AwsSignIn, AwsSignInFailure, AwsSignInRequest,
    AwsSignInStep, AwsSignedIn, NoAwsSignIn, FIX_THE_CLOCK,
};
use crate::ordered_read::{resume_point, OutOfOrder};
use crate::transport::ConnectorTransport;
use crate::{
    iso, setting_text, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSample,
    ConnectorSettings, FetchOptions, FetchResult, FetchWindow, Provider, SecurityEventConnector,
    TestOptions, TestResult,
};
use async_trait::async_trait;
use chrono::{Duration, Utc};
use client::{
    is_of_the_key, is_of_the_policy, Page, SecurityHubClient, SignedBy, CLOCK_CODES, PAGE_SIZE,
};
use ou_http_kit::{aws_partition, is_aws_role_arn};
use ou_security::connector_normalizers::aws_security_hub as normalizer;
use ou_security::log_parsers::helpers::{parse_event_time, read_string, read_value};
use ou_security::log_parsers::json::JsObject;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};

/// The setting that says who a connection signs in as, and its two ways: with an access key of
/// its own, which one that does not say has, and as this server.
pub const AUTH_METHOD_KEY: &str = "authMethod";
/// An access key of the connection's own.
pub const ACCESS_KEY: &str = "access-key";
/// This server's AWS identity, where its operator lets connections use it.
pub const SERVER_IDENTITY: &str = "server-identity";

const AUTHENTICATION: (&str, &str) = ("authentication", "Authenticate with AWS");
const ROLE: (&str, &str) = ("role-sign-in", "Sign in to the IAM role");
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
    sign_in: Arc<dyn AwsSignIn>,
}

/// How a connection signs in.
enum Way {
    /// With its own access key, as it is.
    AccessKey(AwsKeys),
    /// To the role `arn`, with its own access key, or as this server without one.
    Role {
        own_key: Option<AwsKeys>,
        arn: String,
    },
    /// As this server.
    Server,
}

struct Settings {
    region: String,
    way: Way,
}

/// Whether a connection signs in to AWS as this server, which only its operator can let it.
pub fn signs_in_as_the_server(settings: &ConnectorSettings) -> bool {
    settings.provider == Provider::AwsSecurityHub
        && setting_text(&settings.config, AUTH_METHOD_KEY) == SERVER_IDENTITY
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

/// The connection's own access key, or what is wrong with it.
fn own_key(settings: &ConnectorSettings) -> Result<AwsKeys, &'static str> {
    let keys = AwsKeys {
        access_key_id: setting_text(&settings.config, "accessKeyId"),
        secret_access_key: setting_text(&settings.secrets, "secretAccessKey"),
        session_token: setting_text(&settings.secrets, "sessionToken"),
    };
    let id = &keys.access_key_id;
    let is_id = (16..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric());
    if !is_id {
        Err("Access key ID must be 16-128 letters or digits, such as the 20-character id that starts with AKIA (long-lived) or ASIA (temporary).")
    } else if keys.secret_access_key.is_empty() {
        Err("Secret access key is required.")
    } else if id.starts_with("ASIA") && keys.session_token.is_empty() {
        // AWS answers either mistake as it does a wrong key.
        Err("Session token is required for a temporary access key (an Access key ID starting with ASIA).")
    } else if id.starts_with("AKIA") && !keys.session_token.is_empty() {
        Err("Session token must be empty for a long-lived access key (an Access key ID starting with AKIA). Remove the stored Session token, or enter the temporary Access key ID (starting with ASIA) that the token was issued with.")
    } else {
        Ok(keys)
    }
}

impl Settings {
    fn read(settings: &ConnectorSettings) -> Result<Self, ConnectorError> {
        let region = setting_text(&settings.config, "region").to_lowercase();
        if !is_region(&region) {
            return Err(ConnectorError::new(
                "Region must be an AWS Region code such as us-east-1, eu-central-1 or us-gov-west-1.",
            ));
        }
        let own_key = if signs_in_as_the_server(settings) {
            None
        } else {
            Some(own_key(settings).map_err(ConnectorError::new)?)
        };
        let arn = setting_text(&settings.config, "roleArn");
        let way = match own_key {
            own_key if !arn.is_empty() => {
                if !is_aws_role_arn(&arn) {
                    return Err(ConnectorError::new(
                        "IAM role ARN must be the ARN of an IAM role, such as arn:aws:iam::123456789012:role/OneUptimeSecurityHub.",
                    ));
                }
                let partition = aws_partition(&region);
                if !arn.starts_with(&format!("arn:{partition}:")) {
                    return Err(ConnectorError::new(format!(
                        "IAM role ARN must be a role that can read the Region {region}, whose roles start with arn:{partition}: - AWS keeps its GovCloud (US) and China Regions apart from the others."
                    )));
                }
                Way::Role { own_key, arn }
            }
            Some(key) => Way::AccessKey(key),
            None => Way::Server,
        };
        Ok(Self { region, way })
    }

    fn signed_by(&self) -> SignedBy {
        match self.way {
            Way::AccessKey(_) => SignedBy::AccessKey,
            Way::Role { .. } => SignedBy::Role,
            Way::Server => SignedBy::Server,
        }
    }

    /// Who signs in, and to which role.
    fn request(&self) -> AwsSignInRequest<'_> {
        let (own_key, role_arn) = match &self.way {
            Way::AccessKey(key) => (Some(key), None),
            Way::Role { own_key, arn } => (own_key.as_ref(), Some(arn.as_str())),
            Way::Server => (None, None),
        };
        AwsSignInRequest {
            own_key,
            role_arn,
            region: &self.region,
        }
    }

    /// The step before the role's, which passed: AWS knew who asked for it.
    fn identity_check(&self, started: Instant) -> ConnectorCheck {
        let who = match self.request().own_key {
            Some(_) => "AWS accepted the access key.",
            None => "AWS accepted this server's own AWS identity.",
        };
        check(AUTHENTICATION, CheckStatus::Pass, started, who)
    }
}

/// A connection signed in to AWS, for one read or one test.
struct Access<'a> {
    settings: &'a Settings,
    sign_in: &'a dyn AwsSignIn,
    timeout: StdDuration,
    client: SecurityHubClient,
    /// Whether its keys may be from an earlier sign-in, which AWS may have ended since.
    is_kept: bool,
}

async fn signed_in(
    sign_in: &dyn AwsSignIn,
    request: &AwsSignInRequest<'_>,
    timeout: StdDuration,
) -> Result<AwsSignedIn, AwsSignInFailure> {
    tokio::time::timeout(timeout, sign_in.sign_in(request))
        .await
        .unwrap_or_else(|_| {
            Err(AwsSignInFailure {
                step: AwsSignInStep::Identity,
                message: match request.role_arn {
                    Some(_) => "AWS did not answer while OneUptime signed in to the role.",
                    None => "AWS did not answer while OneUptime signed in.",
                }
                .to_owned(),
                remediation: sts_unreached(request.region),
            })
        })
}

impl Access<'_> {
    /// A page of findings ([`SecurityHubClient::findings`]). A role's sessions can be revoked, and
    /// a role made again: kept keys that AWS refuses are forgotten, and it is asked once more.
    async fn findings(
        &mut self,
        window: FetchWindow,
        size: usize,
        next: Option<&str>,
    ) -> Result<Page, ConnectorError> {
        let refused = match self.client.findings(window, size, next).await {
            Err(error) if self.is_kept && is_of_the_session(&error) => error,
            answer => return answer,
        };
        self.is_kept = false;
        let request = self.settings.request();
        if !self.sign_in.forget(&request, self.client.keys()) {
            return Err(refused);
        }
        let Ok(renewed) = signed_in(self.sign_in, &request, self.timeout).await else {
            return Err(refused);
        };
        self.client.sign_with(renewed.keys);
        self.client.findings(window, size, next).await
    }
}

/// Whether another session of the same role may do what AWS refused this one: it does not know
/// it, or does not let it do anything any more.
fn is_of_the_session(error: &ConnectorError) -> bool {
    match error.code() {
        Some("AccessDeniedException") => true,
        Some(code) if CLOCK_CODES.contains(&code) => false,
        _ => is_of_the_key(error),
    }
}

fn sign_in_remediation(error: &ConnectorError, signed_by: SignedBy) -> &'static str {
    let code = error.code().unwrap_or("");
    match (error.status(), code) {
        (None, _) if error.message().contains("did not complete") => UNREACHED,
        _ if CLOCK_CODES.contains(&code) => FIX_THE_CLOCK,
        (Some(404), _) => "No Security Hub endpoint answered at this Region. Compare the Region with the AWS console's Region selector (for example us-east-1) and test again.",
        (Some(429), _) => THROTTLED,
        (Some(500..), _) => BROKEN,
        _ if signed_by == SignedBy::Server => "Check that the Region is one the server's AWS account has enabled, or ask whoever runs this OneUptime to check the IAM role the server runs as: the server's log has what AWS answered.",
        (Some(403), _) if !is_of_the_key(error) => "AWS answered 403 without an error code, so the response does not say whether the credentials or the IAM policy refused the request. First compare the Access key ID in IAM > Users > the connector user > Security credentials with the connection and paste a fresh Secret access key (plus the Session token for an ASIA key, none for an AKIA key). If the credentials are right, allow securityhub:GetFindings for that user or role.",
        _ => fix_the_key(code),
    }
}

fn read_remediation(error: &ConnectorError, signed_by: SignedBy) -> &'static str {
    match (error.status(), error.code().unwrap_or("")) {
        (None, _) if error.message().contains("did not complete") => UNREACHED,
        (_, code) if CLOCK_CODES.contains(&code) => FIX_THE_CLOCK,
        _ if is_of_the_key(error) => "Check the Region: it has to be enabled for the role's AWS account (Account > AWS Regions), with Security Hub on. If it is, test again: OneUptime signs in to the role anew.",
        (_, "InvalidAccessException") => "Enable Security Hub in this Region for this account (Security Hub > Get started), or point the connection at the delegated administrator account's home Region where findings are aggregated.",
        (_, "AccessDeniedException") | (Some(403), _) => match signed_by {
            SignedBy::AccessKey => "Allow securityhub:GetFindings for the IAM identity: attach the AWSSecurityHubReadOnlyAccess managed policy, or an inline policy with Action securityhub:GetFindings on Resource *, to the user or role whose access key the connection uses. To see member accounts' findings, use a key from the Security Hub delegated administrator account in its home (aggregation) Region.",
            SignedBy::Role => "Allow securityhub:GetFindings for the IAM role: attach the AWSSecurityHubReadOnlyAccess managed policy to it, or an inline policy with Action securityhub:GetFindings on Resource *. To see member accounts' findings, use a role in the Security Hub delegated administrator account, and its home (aggregation) Region.",
            SignedBy::Server => "Ask whoever runs this OneUptime to allow securityhub:GetFindings for the IAM role the server runs as: the AWSSecurityHubReadOnlyAccess managed policy, or an inline policy with Action securityhub:GetFindings on Resource *. The server's log names the identity AWS saw. To read another account, enter an IAM role of that account.",
        },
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
            Ok(parsed) => self
                .checks_of(&parsed, options.request_timeout)
                .await
                .into(),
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
        let settings = Settings::read(settings)?;
        let started = Instant::now();
        let mut access = self
            .open(&settings, options.request_timeout)
            .await
            .map_err(|failure| {
                ConnectorError::new(&failure.message)
                    .with_checks(vec![failed_step(&failure, started)])
            })?;
        let most = options.max_events.max(1);
        let mut findings: Vec<JsObject> = Vec::new();
        let mut next: Option<String> = None;
        let stopped = loop {
            let sent = access.client.request_count();
            if sent >= options.max_requests.max(1) {
                break Some(format!(
                    "{sent} findings requests (the per-run request limit)"
                ));
            }
            let page = access.findings(window, PAGE_SIZE, next.as_deref()).await?;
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
            request_count: access.client.request_count(),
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
    /// The connector, asking Security Hub through `transport`, for connections that sign in with
    /// an access key of their own.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self {
            transport,
            sign_in: Arc::new(NoAwsSignIn),
        }
    }

    /// The same, for the one connection that `sign_in` signs in, to a role or as this server too.
    #[must_use]
    pub fn signing_in_with(mut self, sign_in: Arc<dyn AwsSignIn>) -> Self {
        self.sign_in = sign_in;
        self
    }

    async fn open<'a>(
        &'a self,
        settings: &'a Settings,
        timeout: StdDuration,
    ) -> Result<Access<'a>, AwsSignInFailure> {
        let sign_in = self.sign_in.as_ref();
        let AwsSignedIn { keys, is_kept } = match &settings.way {
            Way::AccessKey(key) => AwsSignedIn {
                keys: key.clone(),
                is_kept: false,
            },
            Way::Role { .. } | Way::Server => {
                signed_in(sign_in, &settings.request(), timeout).await?
            }
        };
        let client = SecurityHubClient::new(
            settings.region.clone(),
            keys,
            settings.signed_by(),
            Arc::clone(&self.transport),
            timeout,
        );
        Ok(Access {
            settings,
            sign_in,
            timeout,
            client,
            is_kept,
        })
    }

    /// Signs in, and reads: each step its own check, those after the one that failed not made.
    async fn checks_of(&self, settings: &Settings, timeout: StdDuration) -> Vec<ConnectorCheck> {
        let started = Instant::now();
        let has_role = matches!(settings.way, Way::Role { .. });
        let mut access = match self.open(settings, timeout).await {
            Ok(access) => access,
            Err(failure) => {
                let mut checks = Vec::new();
                let why = match failure.step {
                    AwsSignInStep::Identity => "Skipped because authentication failed.",
                    AwsSignInStep::Role => "Skipped because the role was not signed in to.",
                };
                if failure.step == AwsSignInStep::Role {
                    checks.push(settings.identity_check(started));
                }
                checks.push(failed_step(&failure, started));
                if has_role && failure.step == AwsSignInStep::Identity {
                    checks.push(ConnectorCheck::skipped(ROLE.0, ROLE.1, why));
                }
                checks.push(ConnectorCheck::skipped(READ.0, READ.1, why));
                checks.push(ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why));
                return checks;
            }
        };
        let Way::Role { arn, .. } = &settings.way else {
            return checks_of_reading(&mut access).await;
        };
        let mut checks = vec![
            settings.identity_check(started),
            check(
                ROLE,
                CheckStatus::Pass,
                started,
                &format!("Signed in to {arn}."),
            ),
        ];
        checks.extend(checks_of_reading(&mut access).await);
        checks
    }
}

fn check(step: (&str, &str), status: CheckStatus, started: Instant, said: &str) -> ConnectorCheck {
    ConnectorCheck::new(step.0, step.1, status, started, said)
}

/// The step of a sign-in that failed.
fn failed_step(failure: &AwsSignInFailure, started: Instant) -> ConnectorCheck {
    let step = match failure.step {
        AwsSignInStep::Identity => AUTHENTICATION,
        AwsSignInStep::Role => ROLE,
    };
    check(step, CheckStatus::Fail, started, &failure.message)
        .with_remediation(failure.remediation.as_str())
}

/// One finding read says whether the keys may read, and, where no role was signed in to with
/// them, whether they are right: AWS checks the signature before Security Hub looks at the policy.
/// Only Security Hub's own refusal proves the keys.
async fn checks_of_reading(access: &mut Access<'_>) -> Vec<ConnectorCheck> {
    let now = Utc::now();
    let last = |days: i64| FetchWindow {
        start: now - Duration::days(days),
        end: now,
    };
    let region = &access.settings.region;
    let signed_by = access.settings.signed_by();
    // Signing in to the role said it already.
    let is_known = signed_by == SignedBy::Role;
    let by_the_server = signed_by == SignedBy::Server;
    let started = Instant::now();
    let mut checks = Vec::new();
    match access.findings(last(1), 1, None).await {
        Ok(page) => {
            let count = page.findings.len();
            let of_none = if count == 0 {
                " (no finding was created in the last 24 hours)"
            } else {
                ""
            };
            if !is_known {
                let said = if by_the_server {
                    format!("Security Hub in {region} accepted the request signed with this server's own AWS identity.")
                } else {
                    format!("Security Hub in {region} accepted the Signature Version 4 request signed with the access key.")
                };
                checks.push(check(AUTHENTICATION, CheckStatus::Pass, started, &said));
            }
            checks.push(
                check(READ, CheckStatus::Pass, started, &format!("Security Hub answered a GetFindings query{of_none}; the IAM identity is allowed securityhub:GetFindings."))
                    .with_details(json!({ "region": region, "sampleFindingCount": count })),
            );
        }
        Err(error) if is_known || is_of_the_policy(&error) => {
            if !is_known {
                let said = if by_the_server {
                    format!("Security Hub in {region} verified the request signature, so this server's own AWS identity is valid.")
                } else {
                    format!("Security Hub in {region} verified the request signature, so the access key and secret are valid.")
                };
                checks.push(check(AUTHENTICATION, CheckStatus::Pass, started, &said));
            }
            checks.push(
                check(READ, CheckStatus::Fail, started, error.message())
                    .with_remediation(read_remediation(&error, signed_by)),
            );
            checks.push(ConnectorCheck::skipped(
                AVAILABLE.0,
                AVAILABLE.1,
                "Skipped because findings could not be read.",
            ));
            return checks;
        }
        Err(error) => {
            let why = "Skipped because authentication failed.";
            return vec![
                check(AUTHENTICATION, CheckStatus::Fail, started, error.message())
                    .with_remediation(sign_in_remediation(&error, signed_by)),
                ConnectorCheck::skipped(READ.0, READ.1, why),
                ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why),
            ];
        }
    }

    let started = Instant::now();
    let day = access.findings(last(1), PAGE_SIZE, None).await;
    let counted = match day {
        Ok(day) => access
            .findings(last(7), PAGE_SIZE, None)
            .await
            .map(|week| (day, week)),
        Err(error) => Err(error),
    };
    checks.push(match counted {
        Ok((day, week)) => available(&day, &week, started),
        Err(error) => check(AVAILABLE, CheckStatus::Fail, started, error.message())
            .with_remediation(read_remediation(&error, signed_by)),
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
