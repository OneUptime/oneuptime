//! Google Workspace (`GoogleWorkspaceConnector.ts`): sign-ins and what Google flagged about them,
//! administrators' changes, apps given access to data, single sign-on and accounts' own security
//! settings, and with Drive activity on, files shared outside the organization or downloaded.

mod client;
mod listings;
mod remedies;

use crate::catalog::Provider;
use crate::google::ServiceAccount;
use crate::redaction::redact_text;
use crate::transport::ConnectorTransport;
use crate::{
    iso, setting_switch, setting_text, CheckStatus, ConnectorCheck, ConnectorError,
    ConnectorSample, ConnectorSettings, FetchBudget, FetchOptions, FetchResult, FetchWindow,
    SecurityEventConnector, TestOptions, TestResult,
};
use async_trait::async_trait;
use chrono::{Duration, Utc};
use client::{Application, WorkspaceClient, AUDIT_SCOPE, PAGE_SIZE};
use listings::{bounds, DRIVE_CHECK, MAX_DURATION, READ_CHECK};
use ou_security::connector_normalizers::google_workspace as normalizer;
use ou_security::log_parsers::js::js_prefix;
use remedies::{drive_remediation, lacks_delegation, remediation};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};

const DRIVE_KEY: &str = "includeDrive";
/// What a security case reads a group's members with, to see that an account an attack added was
/// taken out: the delegation lists it beside the audit logs' scope.
const GROUPS_SCOPE: &str = "https://www.googleapis.com/auth/admin.directory.group.member.readonly";

const AUTHENTICATION: (&str, &str) = ("authentication", "Authenticate with Google");
const GROUPS_CHECK: (&str, &str) = ("read-groups", "Read groups for security cases");
const AVAILABLE: (&str, &str) = ("detections-available", "Activities available to import");

/// The connector.
#[derive(Debug)]
pub struct GoogleWorkspaceConnector {
    transport: Arc<dyn ConnectorTransport>,
}

struct Settings {
    admin: String,
    key: String,
    reads_drive: bool,
}

/// Whether `text` is what Google takes as a user: one `@`, something before it, a domain after.
fn is_email(text: &str) -> bool {
    let Some((name, domain)) = text.split_once('@') else {
        return false;
    };
    text.len() <= 254
        && !name.is_empty()
        && !domain.contains('@')
        && domain.len() > 2
        && domain.find('.').is_some_and(|at| at > 0)
        && !domain.ends_with('.')
        && !text.chars().any(|c| c <= ' ' || c == '\u{7f}')
}

impl Settings {
    fn read(settings: &ConnectorSettings) -> Result<Self, ConnectorError> {
        let definition = Provider::GoogleWorkspace.definition();
        let read = Self {
            admin: setting_text(&settings.config, "adminEmail"),
            key: setting_text(&settings.secrets, "serviceAccountJson"),
            reads_drive: setting_switch(&settings.config, DRIVE_KEY, false),
        };
        if !is_email(&read.admin) {
            return Err(ConnectorError::new(format!("{} must be the email address of a Google Workspace administrator, such as admin@example.com.", definition.field_title("adminEmail"))));
        }
        if read.key.is_empty() {
            return Err(ConnectorError::new(format!(
                "{} is required.",
                definition.field_title("serviceAccountJson")
            )));
        }
        ServiceAccount::read(&read.key)?;
        Ok(read)
    }
}

#[async_trait]
impl SecurityEventConnector for GoogleWorkspaceConnector {
    /// Every listing's own bound, with room for a token and one asked for again: the poller's, for
    /// one list, would leave each a page.
    fn fetch_budget(&self) -> FetchBudget {
        let (requests, records) = bounds();
        FetchBudget {
            max_requests: Some(requests + 3),
            max_events: Some(records),
            max_duration: Some(MAX_DURATION),
        }
    }

    fn validate_settings(&self, settings: &ConnectorSettings) -> Result<(), ConnectorError> {
        Settings::read(settings).map(|_| ())
    }

    async fn test_connection(
        &self,
        settings: &ConnectorSettings,
        options: &TestOptions,
    ) -> TestResult {
        let started = Instant::now();
        let reads_drive = setting_switch(&settings.config, DRIVE_KEY, false);
        let not_signed_in = |error: &ConnectorError, remediation: &str, why: &str| {
            let failed = check(AUTHENTICATION, CheckStatus::Fail, started, error.message())
                .with_remediation(remediation);
            let drive = reads_drive.then_some(DRIVE_CHECK);
            let later = std::iter::once(READ_CHECK)
                .chain(drive)
                .chain([GROUPS_CHECK, AVAILABLE])
                .map(|step| ConnectorCheck::skipped(step.0, step.1, why));
            std::iter::once(failed).chain(later).collect::<Vec<_>>()
        };
        let parsed = match Settings::read(settings) {
            Ok(parsed) => parsed,
            Err(error) => {
                return not_signed_in(
                    &error,
                    "Correct the highlighted setting and test again. Nothing was contacted.",
                    "Skipped because the configuration is not usable.",
                )
                .into()
            }
        };
        let signed_in = async {
            let client = self.client(&parsed, AUDIT_SCOPE, options.request_timeout)?;
            client.token().await?;
            Ok::<_, ConnectorError>(client)
        };
        let client = match signed_in.await {
            Ok(client) => client,
            Err(error) => {
                let why = "Skipped because authentication failed.";
                return not_signed_in(&error, remediation(&error), why).into();
            }
        };
        let mut checks = vec![check(
            AUTHENTICATION,
            CheckStatus::Pass,
            started,
            &format!(
                "Google let the service account {} act as {} to read the audit logs.",
                client.account.email, parsed.admin
            ),
        )];

        let read = read_probe(&client, options.skip_availability).await;
        let (read_check, probe) = match read {
            Ok((read_check, probe)) => (read_check, Some(probe)),
            Err(read_check) => (*read_check, None),
        };
        checks.push(read_check);
        if parsed.reads_drive {
            checks.push(match probe {
                Some(_) => drive_probe(&client).await,
                None => ConnectorCheck::skipped(
                    DRIVE_CHECK.0,
                    DRIVE_CHECK.1,
                    "Skipped because the audit logs could not be read.",
                ),
            });
        }
        checks.push(self.groups_check(&parsed, options.request_timeout).await);
        let skipped = |why: &str| ConnectorCheck::skipped(AVAILABLE.0, AVAILABLE.1, why);
        checks.push(match &probe {
            None => skipped("Skipped because a read check failed; fix that first and test again."),
            Some(_) if options.skip_availability => skipped("Skipped in a queued test run: availability is only counted by the synchronous Test connection."),
            Some(probe) => available(probe),
        });
        TestResult {
            checks,
            counts: None,
            samples: probe
                .map(|probe| probe.samples)
                .filter(|samples| !samples.is_empty()),
        }
    }

    async fn fetch_events(
        &self,
        settings: &ConnectorSettings,
        window: FetchWindow,
        options: &FetchOptions,
    ) -> Result<FetchResult, ConnectorError> {
        let parsed = Settings::read(settings)?;
        let client = self.client(&parsed, AUDIT_SCOPE, options.request_timeout)?;
        listings::read(&client, parsed.reads_drive, window, options).await
    }
}

impl GoogleWorkspaceConnector {
    /// The connector, asking Google through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self { transport }
    }

    fn client(
        &self,
        parsed: &Settings,
        scope: &'static str,
        timeout: StdDuration,
    ) -> Result<WorkspaceClient, ConnectorError> {
        Ok(WorkspaceClient::new(
            ServiceAccount::read(&parsed.key)?,
            parsed.admin.clone(),
            scope,
            Arc::clone(&self.transport),
            timeout,
        ))
    }

    /// Whether a security case can read a group back, asked as a token for that scope alone, which
    /// Google holds to the delegation: so a person who adds it sees that it took, before a case
    /// needs it. A warning at most, as polls work without it.
    async fn groups_check(&self, parsed: &Settings, timeout: StdDuration) -> ConnectorCheck {
        let started = Instant::now();
        let signed_in = async {
            self.client(parsed, GROUPS_SCOPE, timeout)?
                .token()
                .await
                .map(|_| ())
        };
        match signed_in.await {
            Ok(()) => check(GROUPS_CHECK, CheckStatus::Pass, started, &format!("Google let the service account read a group's members as {}: a security case can check that an account an attack added to a group was taken out of it.", parsed.admin)),
            Err(error) if lacks_delegation(&error) => check(GROUPS_CHECK, CheckStatus::Warn, started, &format!("The domain-wide delegation does not have the scope {GROUPS_SCOPE}, so a security case cannot check that an account an attack added to a group was taken out of it: it names the change for you to confirm. Polling works without it."))
                .with_remediation(format!("In the Google Admin console, open Security > Access and data control > API controls > Manage domain-wide delegation, edit the service account's client ID (client_id in the key), and add {GROUPS_SCOPE} beside the scopes it has. Google can take a few minutes to apply it.")),
            Err(error) => check(GROUPS_CHECK, CheckStatus::Warn, started, &format!("Google did not say whether the domain-wide delegation has the scope {GROUPS_SCOPE}: {error}"))
                .with_remediation(remediation(&error)),
        }
    }
}

fn check(step: (&str, &str), status: CheckStatus, started: Instant, said: &str) -> ConnectorCheck {
    ConnectorCheck::new(step.0, step.1, status, started, said)
}

/// What a test read of the last day.
struct Probe {
    sign_ins: String,
    changes: String,
    samples: Vec<ConnectorSample>,
}

fn last_day() -> FetchWindow {
    let now = Utc::now();
    FetchWindow {
        start: now - Duration::days(1),
        end: now,
    }
}

/// Reads the sign-in and admin logs of the last day, one activity of each for a test that only
/// needs to know whether access works. The check that failed, when one cannot be read.
async fn read_probe(
    client: &WorkspaceClient,
    one_is_enough: bool,
) -> Result<(ConnectorCheck, Probe), Box<ConnectorCheck>> {
    let started = Instant::now();
    let size = if one_is_enough { 1 } else { PAGE_SIZE };
    let window = last_day();
    let mut latest: Vec<String> = Vec::new();
    let mut samples = Vec::new();
    let mut counts = Vec::new();
    for application in [Application::Login, Application::Admin] {
        let page = client
            .activities(application, None, window, size, None)
            .await
            .map_err(|error| {
                Box::new(
                    check(READ_CHECK, CheckStatus::Fail, started, error.message())
                        .with_remediation(remediation(&error)),
                )
            })?;
        let more = if page.next.is_some() { "+" } else { "" };
        counts.push(format!("{}{more}", page.activities.len()));
        let first = page.activities.iter().take(50).find_map(|activity| {
            let reading = normalizer::read_activity(activity).into_iter().next()?;
            Some((reading, activity))
        });
        if let Some((reading, activity)) = first {
            latest.push(js_prefix(&redact_text(&reading.message), 200).to_owned());
            let event =
                reading.into_event(normalizer::VENDOR_NAME, normalizer::PRODUCT_NAME, activity);
            samples.push(ConnectorSample {
                id: event.event_uid,
                title: event.message,
                severity: event.severity_name,
                event_time: Some(iso(event.time)),
                ..ConnectorSample::default()
            });
        }
    }
    let said = if latest.is_empty() {
        "Google accepted a read of the sign-in and admin logs. Neither had activity in the last 24 hours.".to_owned()
    } else {
        format!(
            "Google returned the sign-in and admin logs. The latest in the last 24 hours: {}.",
            latest.join("; ")
        )
    };
    let changes = counts.pop().unwrap_or_default();
    let sign_ins = counts.pop().unwrap_or_default();
    let probe = Probe {
        sign_ins,
        changes,
        samples,
    };
    Ok((check(READ_CHECK, CheckStatus::Pass, started, &said), probe))
}

async fn drive_probe(client: &WorkspaceClient) -> ConnectorCheck {
    let started = Instant::now();
    let event = Some("change_document_visibility");
    match client
        .activities(Application::Drive, event, last_day(), 1, None)
        .await
    {
        Ok(_) => check(DRIVE_CHECK, CheckStatus::Pass, started, "Google returned Drive's audit log: files shared outside the organization, made public or downloaded are imported."),
        Err(error) => check(DRIVE_CHECK, CheckStatus::Fail, started, error.message())
            .with_remediation(drive_remediation(&error)),
    }
}

/// What there is to import of the last day. One page is read of each, so a busy domain has
/// "1000+".
fn available(probe: &Probe) -> ConnectorCheck {
    let started = Instant::now();
    let (sign_ins, changes) = (&probe.sign_ins, &probe.changes);
    let made = if sign_ins == "0" && changes == "0" {
        check(AVAILABLE, CheckStatus::Warn, started, "No sign-ins or admin changes in the last 24 hours. Polling imports new activity as Google records it.")
            .with_remediation("A Google Workspace people sign in to every day has sign-ins every day, so an empty day usually means the Administrator email belongs to a different, unused Google Workspace.")
    } else {
        let sign_in = if sign_ins == "1" {
            "activity"
        } else {
            "activities"
        };
        let change = if changes == "1" { "change" } else { "changes" };
        check(
            AVAILABLE,
            CheckStatus::Pass,
            started,
            &format!(
                "{sign_ins} sign-in {sign_in} and {changes} admin {change} in the last 24 hours."
            ),
        )
    };
    made.with_details(json!({ "signInsLast24h": sign_ins, "adminChangesLast24h": changes }))
}
