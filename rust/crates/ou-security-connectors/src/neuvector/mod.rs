//! NeuVector (`NeuVectorConnector.ts`). Its webhook sends OneUptime each security event and CVE
//! report as it is made, so nothing here polls. What the connection may hold besides is the
//! controller's REST API, for playbooks that quarantine containers: its address, an API key or a
//! user, and the organization's own CA. Its test asks whether that side works.

pub(crate) mod client;

use crate::catalog::{Provider, PUSHED_ALERTS_NOTHING_TO_POLL};
use crate::pem::{check_certificates, Problem};
use crate::transport::{is_reached_in_the_clear, ConnectorTransport};
use crate::{
    setting_text, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSettings, FetchOptions,
    FetchResult, FetchWindow, SecurityEventConnector, TestOptions, TestResult,
};
use async_trait::async_trait;
use client::{Controller, ControllerClient, SignIn};
use std::sync::Arc;
use std::time::Instant;
use url::Url;

const REACH: (&str, &str) = (
    "reachability",
    "Reach and sign in to the NeuVector controller",
);
const WORKLOADS: (&str, &str) = ("workloads", "Read running workloads for quarantine");

/// The connector.
#[derive(Debug)]
pub struct NeuVectorConnector {
    transport: Arc<dyn ConnectorTransport>,
}

/// The controller's address as people paste it, with or without its version.
fn controller_url(pasted: &str) -> Result<String, ConnectorError> {
    let refuse = |why: &str| Err(ConnectorError::new(why));
    let Ok(url) = Url::parse(pasted) else {
        return refuse("Controller URL must be a valid https:// (or http://) URL, such as https://neuvector-controller.example.com:10443.");
    };
    if !matches!(url.scheme(), "https" | "http") {
        return refuse("Controller URL must start with https:// or http://.");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return refuse("Keep credentials out of the Controller URL; enter your API key or username and password in their own fields.");
    }
    let path = match url.path().trim_end_matches('/') {
        "/v1" => "",
        path => path,
    };
    Ok(format!("{}{path}", url.origin().ascii_serialization()))
}

/// Checks that `ca` is certificates, and that they are used.
fn check_ca(ca: &str, is_https: bool, title: &str) -> Result<(), ConnectorError> {
    let refuse = |why: String| Err(ConnectorError::new(format!("{title} {why}")));
    if !is_https {
        return refuse(format!("is used only over https, and the Controller URL is http. Use https or leave {title} empty."));
    }
    let Err(problem) = check_certificates(ca) else {
        return Ok(());
    };
    refuse(match problem {
        Problem::HoldsAKey => "holds a private key. Paste only your CA certificate.".to_owned(),
        Problem::TooLong => "is longer than 64 KB. Paste only your CA certificate.".to_owned(),
        Problem::NotACertificate => "is not a certificate in PEM. Paste your CA certificate from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----.".to_owned(),
    })
}

/// The controller's settings; `None` for a connection that only receives events.
pub(crate) fn read_controller(
    settings: &ConnectorSettings,
) -> Result<Option<Controller>, ConnectorError> {
    let title = |key: &str| Provider::NeuVector.definition().field_title(key);
    let refuse = |said: String| Err(ConnectorError::new(said));
    let url = setting_text(&settings.config, "controllerUrl");
    let name = setting_text(&settings.config, "username");
    let api_key = setting_text(&settings.secrets, "apiKey");
    let password = setting_text(&settings.secrets, "password");
    let ca = setting_text(&settings.secrets, "caCertificate");
    let (url_title, key_title, name_title, password_title) = (
        title("controllerUrl"),
        title("apiKey"),
        title("username"),
        title("password"),
    );
    if url.is_empty() {
        let names_one = [&name, &api_key, &password, &ca]
            .iter()
            .any(|value| !value.is_empty());
        return if names_one {
            refuse(format!(
                "NeuVector's REST API needs its {url_title} beside its credentials."
            ))
        } else {
            Ok(None)
        };
    }
    let url = controller_url(&url)?;
    if !ca.is_empty() {
        check_ca(&ca, url.starts_with("https:"), title("caCertificate"))?;
    }
    let sign_in = match (api_key.is_empty(), name.is_empty(), password.is_empty()) {
        (false, true, true) => {
            let is_key = api_key.split(':').count() == 2
                && !api_key.starts_with(':')
                && !api_key.ends_with(':')
                && !api_key.contains(char::is_whitespace);
            if !is_key {
                return refuse("API key must be in NeuVector's name:secret format (with no spaces), copied when creating the API key in NeuVector.".to_owned());
            }
            SignIn::ApiKey(api_key)
        }
        (false, ..) => return refuse(format!("Sign in to NeuVector with an {key_title} or with {name_title} and {password_title}, not both.")),
        (true, true, true) => return refuse(format!("Provide an {key_title} (recommended) or a {name_title} and {password_title} to connect to the NeuVector controller.")),
        (true, false, false) => SignIn::User { name, password },
        (true, is_nameless, _) => {
            let missing = if is_nameless { name_title } else { password_title };
            return refuse(format!("Signing in to NeuVector with a user account needs both {name_title} and {password_title}. Missing: {missing}."));
        }
    };
    Ok(Some(Controller {
        url,
        sign_in,
        ca: Some(ca).filter(|ca| !ca.is_empty()),
    }))
}

fn check(step: (&str, &str), status: CheckStatus, started: Instant, said: &str) -> ConnectorCheck {
    ConnectorCheck::new(step.0, step.1, status, started, said)
}

async fn checks_of(client: &ControllerClient, url: &str) -> Vec<ConnectorCheck> {
    let started = Instant::now();
    let summary = match client.summary().await {
        Ok(summary) => summary,
        Err(error) => {
            return vec![
                check(REACH, CheckStatus::Fail, started, error.message()),
                ConnectorCheck::skipped(
                    WORKLOADS.0,
                    WORKLOADS.1,
                    "Skipped until OneUptime can reach and sign in to the NeuVector controller.",
                ),
            ]
        }
    };
    let mut said = match (summary.platform.as_str(), summary.kubernetes.as_str()) {
        ("", _) => String::new(),
        (platform, "") => format!("{platform}, "),
        (platform, version) => format!("{platform} {version}, "),
    };
    said = format!(
        "Connected to NeuVector ({said}{} hosts, {} enforcers, {} running pods).",
        summary.hosts, summary.enforcers, summary.running_pods
    );
    let mut status = CheckStatus::Pass;
    if is_reached_in_the_clear(url) {
        status = CheckStatus::Warn;
        said.push_str(
            " Reached over http across a network — switch to https so credentials stay encrypted.",
        );
    }
    let mut checks = vec![check(REACH, status, started, &said)];
    let started = Instant::now();
    checks.push(match client.lists_a_pod().await {
        Ok(true) => check(WORKLOADS, CheckStatus::Pass, started, "Workload API is readable; container quarantine playbooks can look up and isolate running pods."),
        Ok(false) => check(WORKLOADS, CheckStatus::Pass, started, "Workload API is readable (no running pods returned yet)."),
        Err(error) => check(WORKLOADS, CheckStatus::Fail, started, error.message()),
    });
    checks
}

#[async_trait]
impl SecurityEventConnector for NeuVectorConnector {
    fn validate_settings(&self, settings: &ConnectorSettings) -> Result<(), ConnectorError> {
        read_controller(settings).map(|_| ())
    }

    async fn test_connection(
        &self,
        settings: &ConnectorSettings,
        _options: &TestOptions,
    ) -> TestResult {
        let started = Instant::now();
        let controller = match read_controller(settings) {
            Ok(Some(controller)) => controller,
            Ok(None) => return vec![ConnectorCheck::skipped(REACH.0, REACH.1, "No Controller URL is set, so this connection only receives NeuVector alerts and CVE reports. Add the Controller URL and an API key to quarantine containers.")].into(),
            Err(error) => {
                return vec![check(REACH, CheckStatus::Fail, started, error.message())].into()
            }
        };
        let url = controller.url.clone();
        let client = ControllerClient::new(controller, Arc::clone(&self.transport));
        let checks = checks_of(&client, &url).await;
        client.close().await;
        checks.into()
    }

    async fn fetch_events(
        &self,
        _settings: &ConnectorSettings,
        _window: FetchWindow,
        _options: &FetchOptions,
    ) -> Result<FetchResult, ConnectorError> {
        Err(ConnectorError::new(PUSHED_ALERTS_NOTHING_TO_POLL))
    }
}

impl NeuVectorConnector {
    /// The connector, asking the controller through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self { transport }
    }
}
