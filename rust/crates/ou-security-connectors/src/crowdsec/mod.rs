//! CrowdSec (`CrowdSecConnector.ts`). Its notification plugin sends OneUptime each alert as it is
//! made, so nothing here polls. What the connection may hold besides is CrowdSec's Local API, to
//! block addresses through: its address, the machine OneUptime signs in as and, over https, the
//! organization's own CA. Its test checks that side in order, each later check not made once one
//! fails, so the report names one cause.

mod certificates;
mod client;

use crate::catalog::{Provider, BLOCK_INDICATORS_KEY};
use crate::response_http::count_in_words;
use crate::transport::{is_reached_in_the_clear, ConnectorTransport};
use crate::{
    setting_switch, setting_text, CheckStatus, ConnectorCheck, ConnectorError, ConnectorSettings,
    FetchOptions, FetchResult, FetchWindow, SecurityEventConnector, TestOptions, TestResult,
};
use async_trait::async_trait;
use certificates::{Certificates, CLIENT_CERTIFICATE, CLIENT_KEY};
pub use client::{crowdsec_user_agent, parse_go_duration_ms, CrowdSecScope, HeldDecision};
use client::{Lapi, LapiClient};
use ou_security::log_parsers::js::js_trim;
use serde_json::json;
use std::sync::Arc;
use std::time::Instant;
use url::Url;

const REACH: (&str, &str) = ("reachability", "Reach CrowdSec's Local API");
const SIGN_IN: (&str, &str) = ("authentication", "Sign in to the Local API");
const ALLOWLISTS: (&str, &str) = ("allowlists", "Read CrowdSec's allowlists");
const BLOCK: (&str, &str) = ("block-permission", "Block with CrowdSec");

/// The connector.
#[derive(Debug)]
pub struct CrowdSecConnector {
    transport: Arc<dyn ConnectorTransport>,
}

/// The address of the Local API as people paste it, with or without its version.
fn lapi_url(pasted: &str) -> Result<String, ConnectorError> {
    let refuse = |why: &str| Err(ConnectorError::new(why));
    let Ok(url) = Url::parse(pasted) else {
        return refuse(
            "The Local API URL must be an address such as https://crowdsec.example.com:8080.",
        );
    };
    if !matches!(url.scheme(), "https" | "http") {
        return refuse("The Local API URL must use https or http.");
    }
    let is_plain = url.query().is_none_or(str::is_empty)
        && url.fragment().is_none_or(str::is_empty)
        && url.username().is_empty()
        && url.password().is_none();
    if !is_plain {
        return refuse(
            "The Local API URL must not hold a query, a fragment, a user name or a password.",
        );
    }
    let path = url.path().trim_end_matches('/');
    let path = path
        .strip_suffix("/v1")
        .unwrap_or(path)
        .trim_end_matches('/');
    Ok(format!("{}{path}", url.origin().ascii_serialization()))
}

/// The Local API's address as a bouncer's `api_url`, without its version, from what a person typed
/// in a form (`normalizeLapiUrl`): a threat intel feed's, which reads the Local API as a bouncer.
///
/// # Errors
///
/// When it is not an http(s) address without a query, a fragment, a user name or a password, in
/// the words the form shows.
pub fn normalize_lapi_url(pasted: &str) -> Result<String, String> {
    lapi_url(js_trim(pasted)).map_err(|error| error.message().to_owned())
}

/// The Local API's settings; `None` for a connection that only receives alerts.
fn read_lapi(settings: &ConnectorSettings) -> Result<Option<Lapi>, ConnectorError> {
    let title = |key: &str| Provider::CrowdSec.definition().field_title(key);
    let refuse = |said: String| Err(ConnectorError::new(said));
    let url = setting_text(&settings.config, "lapiUrl");
    let machine_id = setting_text(&settings.config, "machineId");
    let password = setting_text(&settings.secrets, "password");
    let certificates = Certificates::read(settings);
    let is_machine = format!("a {} with its {}", title("machineId"), title("password"));
    let is_certified = format!(
        "a {} with its {}",
        title(CLIENT_CERTIFICATE),
        title(CLIENT_KEY)
    );
    let names_one = !machine_id.is_empty()
        || !password.is_empty()
        || certificates.has_client()
        || certificates.has_ca();
    if url.is_empty() && !names_one {
        if setting_switch(&settings.config, BLOCK_INDICATORS_KEY, false) {
            return refuse(format!("To block addresses with CrowdSec, give its {}, and {is_machine} or {is_certified}.", title("lapiUrl")));
        }
        return Ok(None);
    }
    if url.is_empty() {
        return refuse(format!("CrowdSec's Local API needs its URL beside the machine OneUptime signs in as. Missing: {}.", title("lapiUrl")));
    }
    let url = lapi_url(&url)?;
    if !password.is_empty() && certificates.has_client() {
        let (password, certificate) = (title("password"), title(CLIENT_CERTIFICATE));
        return refuse(format!("A machine signs in with its {password} or with a {certificate}, not both. Remove the stored {password} to sign in with the certificate, or remove the certificate and its key."));
    }
    certificates.check(url.starts_with("https:"))?;
    if certificates.signs_in() {
        // The Local API names such a machine itself, from its certificate.
        return Ok(Some(Lapi {
            url,
            machine_id: String::new(),
            password: String::new(),
            certificates,
        }));
    }
    let missing: Vec<&str> = [("machineId", &machine_id), ("password", &password)]
        .into_iter()
        .filter(|(_, value)| value.is_empty())
        .map(|(key, _)| title(key))
        .collect();
    if !missing.is_empty() {
        return refuse(format!("CrowdSec's Local API needs a machine to sign in as: {is_machine}, or {is_certified}. Missing: {}.", missing.join(", ")));
    }
    let length = machine_id.encode_utf16().count();
    if length > 255 || machine_id.contains(|c: char| c.is_whitespace() || c == '/') {
        return refuse(format!(
            "{} must be a machine's ID as cscli machines list shows it, without spaces or slashes.",
            title("machineId")
        ));
    }
    Ok(Some(Lapi {
        url,
        machine_id,
        password,
        certificates,
    }))
}

fn check(step: (&str, &str), status: CheckStatus, started: Instant, said: &str) -> ConnectorCheck {
    ConnectorCheck::new(step.0, step.1, status, started, said)
}

async fn reach(client: &LapiClient, lapi: &Lapi) -> ConnectorCheck {
    let started = Instant::now();
    if let Err(failure) = client.check_health().await {
        let failed = check(REACH, CheckStatus::Fail, started, failure.error.message());
        // A certificate that was refused says which, and what to change.
        return if failure.is_certificate {
            failed
        } else {
            failed.with_remediation("LAPI listens on 127.0.0.1:8080 unless told otherwise. Make it reachable from OneUptime: set api.server.listen_uri in CrowdSec's config.yaml, serve it over TLS or behind an https proxy, and let OneUptime's addresses through your firewall.")
        };
    }
    let url = &lapi.url;
    if is_reached_in_the_clear(url) {
        let said = format!(
            "{url} answers over http, so the machine's password crosses the network unencrypted."
        );
        return check(REACH, CheckStatus::Warn, started, &said).with_remediation("Serve the Local API over TLS (api.server.tls in CrowdSec's config.yaml) or put an https proxy in front of it, unless it is on a network only you use.");
    }
    let said = if lapi.certificates.has_ca() {
        format!("{url} answers, over https with a certificate your CA certificate signed.")
    } else {
        format!("{url} answers.")
    };
    check(REACH, CheckStatus::Pass, started, &said)
}

async fn sign_in(client: &LapiClient, lapi: &Lapi) -> ConnectorCheck {
    let started = Instant::now();
    if let Err(error) = client.sign_in().await {
        return check(SIGN_IN, CheckStatus::Fail, started, error.message());
    }
    let machine = client.machine();
    let said = match (lapi.certificates.signs_in(), machine.as_str()) {
        (true, "") => "Signed in with the client certificate.".to_owned(),
        (true, machine) => {
            format!("Signed in with the client certificate, as the machine {machine}.")
        }
        (false, machine) => format!("Signed in as the machine {machine}."),
    };
    check(SIGN_IN, CheckStatus::Pass, started, &said)
}

async fn read_allowlists(client: &LapiClient) -> ConnectorCheck {
    let started = Instant::now();
    match client.count_allowlists().await {
        Ok((0, _)) => check(ALLOWLISTS, CheckStatus::Pass, started, "CrowdSec has no allowlist, or is older than 1.6.8, which has none."),
        Ok((lists, held)) => {
            let lists = format!("{} {}", count_in_words(lists), if lists == 1 { "allowlist" } else { "allowlists" });
            let held = format!("{} {}", count_in_words(held), if held == 1 { "address or range" } else { "addresses and ranges" });
            let said = format!("CrowdSec has {lists} holding {held}. OneUptime never bans one of them.");
            check(ALLOWLISTS, CheckStatus::Pass, started, &said)
        }
        Err(error) => check(ALLOWLISTS, CheckStatus::Fail, started, error.message())
            .with_remediation("OneUptime bans nothing in CrowdSec while it cannot read its allowlists. Check that the machine is allowed to read them."),
    }
}

async fn may_block(client: &LapiClient) -> ConnectorCheck {
    let started = Instant::now();
    match client.count_own_decisions().await {
        Ok(count) => {
            let held = format!(
                "{} {}",
                count_in_words(count),
                if count == 1 { "decision" } else { "decisions" }
            );
            let said = format!("OneUptime can make decisions as this machine, and reads its decisions back. It has {held} in force on this Local API. Nothing was changed.");
            check(BLOCK, CheckStatus::Pass, started, &said)
                .with_details(json!({ "bansInForce": count }))
        }
        Err(error) => check(BLOCK, CheckStatus::Fail, started, error.message()),
    }
}

#[async_trait]
impl SecurityEventConnector for CrowdSecConnector {
    fn validate_settings(&self, settings: &ConnectorSettings) -> Result<(), ConnectorError> {
        read_lapi(settings).map(|_| ())
    }

    async fn test_connection(
        &self,
        settings: &ConnectorSettings,
        _options: &TestOptions,
    ) -> TestResult {
        let started = Instant::now();
        let lapi = match read_lapi(settings) {
            Ok(Some(lapi)) => lapi,
            Ok(None) => {
                return vec![ConnectorCheck::skipped(REACH.0, REACH.1, "No Local API is set, so this connection only receives CrowdSec's alerts. Give its Local API URL and a machine - its ID and password, or its client certificate and key - to block addresses in CrowdSec.")].into()
            }
            Err(error) => {
                return vec![check(REACH, CheckStatus::Fail, started, error.message())].into()
            }
        };
        let client = LapiClient::new(lapi.clone(), Arc::clone(&self.transport));
        let mut checks = vec![reach(&client, &lapi).await];
        if checks[0].status == CheckStatus::Fail {
            checks.push(ConnectorCheck::skipped(
                SIGN_IN.0,
                SIGN_IN.1,
                "Skipped because the Local API could not be reached.",
            ));
        } else {
            checks.push(sign_in(&client, &lapi).await);
        }
        let is_signed_in = checks[1].status == CheckStatus::Pass;
        if is_signed_in {
            checks.push(read_allowlists(&client).await);
        }
        if setting_switch(&settings.config, BLOCK_INDICATORS_KEY, false) {
            checks.push(if is_signed_in {
                may_block(&client).await
            } else {
                ConnectorCheck::skipped(BLOCK.0, BLOCK.1, "Skipped because authentication failed.")
            });
        }
        checks.into()
    }

    async fn fetch_events(
        &self,
        _settings: &ConnectorSettings,
        _window: FetchWindow,
        _options: &FetchOptions,
    ) -> Result<FetchResult, ConnectorError> {
        Err(ConnectorError::new("CrowdSec sends its alerts to OneUptime through its notification plugin, so there is nothing to poll."))
    }
}

impl CrowdSecConnector {
    /// The connector, asking the Local API through `transport`.
    pub fn new(transport: Arc<dyn ConnectorTransport>) -> Self {
        Self { transport }
    }
}

/// Public client for a CrowdSec connection's Local API, built from validated connection settings.
#[derive(Debug)]
pub struct CrowdSecLapiClient {
    inner: LapiClient,
}

impl CrowdSecLapiClient {
    /// Builds a Local API client from a CrowdSec connection's settings, or returns `Ok(None)` when
    /// the connection has no Local API configured (`readLapiSettings` + `buildClientFor`).
    ///
    /// # Errors
    ///
    /// When the Local API settings are incomplete or invalid.
    pub fn from_settings(
        settings: &ConnectorSettings,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Option<Self>, ConnectorError> {
        let Some(lapi) = read_lapi(settings)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            inner: LapiClient::new(lapi, transport),
        }))
    }

    /// Finds active non-OneUptime decisions in force on exactly `value` (`findDecisionsOn`).
    ///
    /// # Errors
    ///
    /// When `value` is invalid, login fails, or LAPI rejects the read.
    pub async fn find_decisions_on(
        &self,
        scope: CrowdSecScope,
        value: &str,
    ) -> Result<Vec<HeldDecision>, ConnectorError> {
        self.inner.find_decisions_on(scope, value).await
    }

    /// Ends one decision on LAPI (`deleteDecision`). Already-gone decisions succeed.
    ///
    /// # Errors
    ///
    /// When `id` is not a numeric decision id, login fails, or LAPI refuses the delete.
    pub async fn delete_decision(&self, id: &str) -> Result<(), ConnectorError> {
        self.inner.delete_decision(id).await
    }
}
