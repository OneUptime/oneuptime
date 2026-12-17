//! "Test connection" for an XCP-ng connection (`XcpNgConnectionTest`), as Node's
//! `XcpNgConnectionTestService` checks it - a vCenter test's rules, rule for rule: what is tested
//! (a Xen Orchestra, or a pool's XAPI), the address read as that one's (`XcpNgConnectionAddress`:
//! https only, its own paths, never a loopback, link-local or cloud metadata host), the
//! certificate fingerprint, the secrets the type needs and no others, the probe it runs on, and -
//! for a test of a saved connection - the saved secrets, only for the address, probe and
//! certificate they were entered for. A few tests at a time per project; the probe is woken; the
//! answer never holds a secret.
//!
//! That the probe may collect for the project and the connection is the project's is the check
//! every write of a test gets (`ou_model_hooks::service_references`).

use super::connection_rules::{
    fingerprint_setting, id_in, is_given, presented_fingerprint, project_of, read_one, refuse,
    text, wake, what_moved, Moved, SecretBinding,
};
use super::connection_tests::active_tests;
use super::vmware_connection_tests::is_forbidden_host;
use crate::probe_pending_work::feature;
use async_trait::async_trait;
use ou_cache::CacheBackend;
use ou_db_pg::relation_id;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgRow};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// `XcpNgConnectionType.XenOrchestra`: a Xen Orchestra and every pool it manages.
pub const XEN_ORCHESTRA: &str = "XenOrchestra";
/// `XcpNgConnectionType.Xapi`: one pool, through XAPI on its pool master.
pub const XAPI: &str = "Xapi";
pub(super) const CONNECTION_TYPES: &[&str] = &[XEN_ORCHESTRA, XAPI];

/// `DEFAULT_XCP_NG_HTTPS_PORT`.
const DEFAULT_HTTPS_PORT: u16 = 443;
/// `MAX_XCP_NG_SECRET_LENGTH`.
pub(super) const MAX_SECRET_LENGTH: usize = 1024;
/// `MAX_XCP_NG_USERNAME_LENGTH`.
pub(super) const MAX_USERNAME_LENGTH: usize = 256;
/// `MAX_XCP_NG_PASSWORD_LENGTH`.
pub(super) const MAX_PASSWORD_LENGTH: usize = 256;
/// `MAX_ACTIVE_XCP_NG_CONNECTION_TESTS_PER_PROJECT`.
const MAX_ACTIVE_TESTS_PER_PROJECT: u64 = 5;

/// The secrets a connection or a test may carry, which no answer ever holds.
pub(super) const SECRET_COLUMNS: &[&str] = &["openMetricsSecret", "apiToken", "password"];

const PROBE_KEYS: &[&str] = &["probeId", "probe"];
const CONNECTION_KEYS: &[&str] = &["xcpNgConnectionId", "xcpNgConnection"];

const TOO_MANY_TESTS_MESSAGE: &str = "Several connection tests are still running in this project. Wait for them to finish, then test again.";

/// What an address refusal says, in the words of what is connected (`AddressWords`).
struct AddressWords {
    empty: &'static str,
    invalid: &'static str,
    path: &'static str,
    forbidden: &'static str,
}

fn words(connection_type: &str) -> AddressWords {
    if connection_type == XAPI {
        return AddressWords {
            empty: "Enter the pool master's address, such as xcp-01.example.com or https://10.0.0.10.",
            invalid: "Enter the pool master's address, such as https://10.0.0.10: the host XAPI answers on.",
            path: "Enter only the pool master's address, without a path - such as https://10.0.0.10.",
            forbidden: "Loopback, link-local and cloud metadata addresses are never used. Enter the pool master's own host name or IP address.",
        };
    }
    AddressWords {
        empty: "Enter Xen Orchestra's address, such as xo.example.com or https://10.0.0.5.",
        invalid: "Enter Xen Orchestra's address as you open it in a browser, such as https://xo.example.com.",
        path: "Enter only Xen Orchestra's address, without a path - such as https://xo.example.com.",
        forbidden: "Loopback, link-local and cloud metadata addresses are never used. Enter Xen Orchestra's own host name or IP address.",
    }
}

/// `ACCEPTED_PATHS`: what a browser or an API client shows for each, and an empty one.
fn accepted_paths(connection_type: &str) -> &'static [&'static str] {
    if connection_type == XAPI {
        return &["/", "/jsonrpc"];
    }
    &[
        "/",
        "/v5",
        "/v6",
        "/openmetrics",
        "/openmetrics/metrics",
        "/rest/v0",
    ]
}

/// An XCP-ng connection's address as it is kept (`XcpNgAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgAddress {
    /// `https://host[:port]`: the port only when it is not 443.
    pub url: String,
    pub host: String,
    pub port: u16,
}

/// `XcpNgConnectionAddress.normalize`: the address a person types, accepted as a browser shows
/// it and written back as the canonical `https://host[:port]` - or what to write instead.
pub fn normalize_address(input: &str, connection_type: &str) -> Result<XcpNgAddress, &'static str> {
    let words = words(connection_type);
    let mut raw = js::trim(input);
    if raw.is_empty() {
        return Err(words.empty);
    }
    if raw.chars().any(js::is_space) {
        return Err(words.invalid);
    }
    // A fragment never reaches the server: Xen Orchestra 5's pages live behind one.
    if let Some(at) = raw.find('#') {
        raw = &raw[..at];
    }
    let scheme = raw.find("://").and_then(|at| {
        let scheme = &raw[..at];
        let mut chars = scheme.chars();
        let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c));
        valid.then(|| scheme.to_lowercase())
    });
    match scheme.as_deref() {
        Some("http") => {
            return Err("Use https://. A probe reads XCP-ng over HTTPS only, and OneUptime never sends a secret unencrypted.")
        }
        Some("https") | None => {}
        Some(_) => return Err(words.invalid),
    }
    let candidate = if scheme.is_some() {
        raw.to_string()
    } else if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        format!("https://{raw}")
    };
    let parsed = url::Url::parse(&candidate).map_err(|_| words.invalid)?;
    if !parsed.username().is_empty() || parsed.password().is_some() || raw.contains('@') {
        return Err("Leave the user name, password and secrets out of the address. They have fields of their own.");
    }
    if raw.contains('?') {
        return Err(words.invalid);
    }
    let path = parsed.path().trim_end_matches('/').to_lowercase();
    if !path.is_empty() && !accepted_paths(connection_type).contains(&path.as_str()) {
        return Err(words.path);
    }
    let mut host = parsed.host_str().unwrap_or_default().to_lowercase();
    if host.starts_with('[') && host.ends_with(']') && host.len() >= 2 {
        host = host[1..host.len() - 1].to_string();
    }
    // A trailing dot names the same host; keep one spelling of it.
    if let Some(stripped) = host.strip_suffix('.') {
        host = stripped.to_string();
    }
    if host.is_empty() {
        return Err(words.invalid);
    }
    if is_forbidden_host(&host) {
        return Err(words.forbidden);
    }
    let port = parsed.port().unwrap_or(DEFAULT_HTTPS_PORT);
    let host_for_url = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let url = if port == DEFAULT_HTTPS_PORT {
        format!("https://{host_for_url}")
    } else {
        format!("https://{host_for_url}:{port}")
    };
    Ok(XcpNgAddress { url, host, port })
}

/// `XcpNgConnectionRules.getBinding`: where a connection's secrets were entered for.
pub(super) fn binding(
    address: Option<&str>,
    connection_type: &str,
    probe: Option<&str>,
    fingerprint: Option<&str>,
) -> SecretBinding {
    let endpoint_key = address
        .and_then(|address| normalize_address(address, connection_type).ok())
        .map(|address| format!("{}:{}", address.host, address.port));
    SecretBinding::new(endpoint_key, probe, fingerprint)
}

/// `getRequiredSecretName`.
pub(super) fn required_secret_name(connection_type: &str) -> &'static str {
    if connection_type == XAPI {
        "the XAPI password"
    } else {
        "the OpenMetrics secret"
    }
}

/// `XcpNgConnectionRules.getRebindRefusal`: a saved secret is only sent to the address, through
/// the probe and to the certificate it was entered for - or to exactly the certificate the probe
/// found at the saved address, through the saved probe.
pub(super) fn rebind_refusal(
    saved: &SecretBinding,
    next: &SecretBinding,
    presented: Option<&str>,
    secret_name: &str,
) -> Option<String> {
    let where_to = match what_moved(saved, next, presented)? {
        Moved::Address => "to the address it was entered for",
        Moved::Probe => "through the probe it was entered for",
        Moved::Certificate => "to the certificate that was trusted when it was entered",
    };
    Some(format!(
        "Enter {secret_name} again: a saved secret is only sent {where_to}."
    ))
}

/// Checks the lengths of the secrets a write gives, and takes off a stray space or line break
/// pasted around one: never part of a secret here, a password's aside.
pub(super) fn normalize_secrets(data: &mut Map<String, Value>) -> Result<(), DbError> {
    for (column, max, what) in [
        ("openMetricsSecret", MAX_SECRET_LENGTH, "OpenMetrics secret"),
        ("apiToken", MAX_SECRET_LENGTH, "API token"),
        ("password", MAX_PASSWORD_LENGTH, "XAPI password"),
    ] {
        let Some(value) = text(data, column).map(str::to_string) else {
            continue;
        };
        if js::length(&value) > max {
            return Err(refuse(format!(
                "The {what} may be at most {max} characters."
            )));
        }
        if column != "password" {
            data.insert(
                column.to_string(),
                Value::String(js::trim(&value).to_string()),
            );
        }
    }
    Ok(())
}

/// The account name a write sets, trimmed; blank is none.
pub(super) fn username_setting(typed: &str) -> Result<Value, DbError> {
    let username = js::trim(typed);
    if js::length(username) > MAX_USERNAME_LENGTH {
        return Err(refuse(format!(
            "The XAPI user name may be at most {MAX_USERNAME_LENGTH} characters."
        )));
    }
    Ok(Some(username)
        .filter(|username| !username.is_empty())
        .map_or(Value::Null, |username| Value::String(username.to_string())))
}

/// `fillSavedSecrets`: a test of an existing connection may use its saved secrets, under the
/// rule an update keeps them by. A test that brings its own still names a connection of this
/// project, read as what it reads.
async fn fill_saved_secrets(
    ctx: HookContext<'_>,
    data: &mut Map<String, Value>,
    connection_type: &str,
    connection: &str,
    project: &str,
    probe: &str,
) -> Result<(), DbError> {
    let saved = read_one(
        ctx,
        "XcpNgConnection",
        json!({ "_id": connection, "projectId": project }),
        &[
            "_id",
            "connectionType",
            "address",
            "username",
            "openMetricsSecret",
            "apiToken",
            "password",
            "collectionProbeId",
            "trustedCertificateFingerprint",
            "presentedCertificate",
        ],
    )
    .await?
    .ok_or_else(|| refuse("XCP-ng connection not found."))?;
    if text(&saved, "connectionType") != Some(connection_type) {
        return Err(refuse(
            "Test the connection as what it reads: a Xen Orchestra, or a pool's XAPI.",
        ));
    }
    let required = if connection_type == XAPI {
        "password"
    } else {
        "openMetricsSecret"
    };
    let needs_saved = SECRET_COLUMNS
        .iter()
        .any(|column| !is_given(data.get(*column)));
    if !needs_saved {
        return Ok(());
    }
    let saved_probe = id_in(&saved, "collectionProbeId");
    let refusal = rebind_refusal(
        &binding(
            text(&saved, "address"),
            connection_type,
            saved_probe.as_deref(),
            text(&saved, "trustedCertificateFingerprint"),
        ),
        &binding(
            text(data, "address"),
            connection_type,
            Some(probe),
            text(data, "trustedCertificateFingerprint"),
        ),
        presented_fingerprint(&saved),
        required_secret_name(connection_type),
    );
    if let Some(refusal) = refusal {
        // Only what is missing needs the saved one: a test bringing its own is fine.
        if !is_given(data.get(required)) {
            return Err(refuse(refusal));
        }
        return Ok(());
    }
    let saved_text = |key: &str| {
        text(&saved, key)
            .filter(|value| !value.is_empty())
            .map(|value| Value::String(value.to_string()))
    };
    if connection_type == XAPI {
        if !is_given(data.get("password")) {
            if let Some(password) = saved_text("password") {
                data.insert("password".to_string(), password);
            }
        }
        if js::is_falsy(data.get("username")) {
            if let Some(username) = saved_text("username") {
                data.insert("username".to_string(), username);
            }
        }
        return Ok(());
    }
    for column in ["openMetricsSecret", "apiToken"] {
        if !is_given(data.get(column)) {
            if let Some(secret) = saved_text(column) {
                data.insert(column.to_string(), secret);
            }
        }
    }
    Ok(())
}

/// The hooks of `XcpNgConnectionTest`.
#[derive(Clone, Default)]
pub struct XcpNgConnectionTestHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for XcpNgConnectionTestHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XcpNgConnectionTestHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl XcpNgConnectionTestHooks {
    /// The hooks, waking probes through `cache` (the server's Valkey) when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ModelHooks for XcpNgConnectionTestHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let project = project_of(data, &create_by.props)
            .ok_or_else(|| refuse("The test's project is missing."))?;
        let connection_type = text(data, "connectionType")
            .filter(|kind| CONNECTION_TYPES.contains(kind))
            .ok_or_else(|| {
                refuse(format!(
                    "Say what is tested: connectionType is one of {}.",
                    CONNECTION_TYPES.join(", ")
                ))
            })?
            .to_string();
        let typed = text(data, "address").unwrap_or_default().to_string();
        let address = normalize_address(&typed, &connection_type).map_err(refuse)?;
        data.insert("address".to_string(), Value::String(address.url));
        let fingerprint = match data.get("trustedCertificateFingerprint") {
            None => Value::Null,
            Some(raw) => fingerprint_setting(raw)?,
        };
        data.insert("trustedCertificateFingerprint".to_string(), fingerprint);
        normalize_secrets(data)?;
        if connection_type == XAPI {
            let username = username_setting(text(data, "username").unwrap_or_default())?;
            data.insert("username".to_string(), username);
            data.insert("openMetricsSecret".to_string(), Value::Null);
            data.insert("apiToken".to_string(), Value::Null);
        } else {
            data.insert("username".to_string(), Value::Null);
            data.insert("password".to_string(), Value::Null);
        }
        let probe = relation_id::read_into_id_column(data, PROBE_KEYS, "Probe")?.ok_or_else(|| {
            refuse(
                "Pick the probe to test from: one in a network that reaches the address on its HTTPS port.",
            )
        })?;
        if let Some(connection) =
            relation_id::read_into_id_column(data, CONNECTION_KEYS, "XCP-ng Connection")?
        {
            fill_saved_secrets(ctx, data, &connection_type, &connection, &project, &probe).await?;
        }
        if connection_type == XAPI {
            if js::is_falsy(data.get("username")) {
                return Err(refuse(
                    "Enter the XAPI user name: root, or an Active Directory user with the read-only role.",
                ));
            }
            if !is_given(data.get("password")) {
                return Err(refuse("Enter the XAPI password."));
            }
        } else if !is_given(data.get("openMetricsSecret")) {
            return Err(refuse(
                "Enter the OpenMetrics plugin's secret, from Settings, then Plugins, then openmetrics in Xen Orchestra.",
            ));
        }
        if active_tests(ctx, &project, MAX_ACTIVE_TESTS_PER_PROJECT).await?
            >= MAX_ACTIVE_TESTS_PER_PROJECT
        {
            return Err(refuse(TOO_MANY_TESTS_MESSAGE));
        }
        Ok(OnCreate::new(create_by))
    }

    /// The probe hears of the test within seconds (#12300); the answer never holds a secret -
    /// for a test of a saved connection, its saved ones, which whoever may test never typed and
    /// may not read.
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        wake(
            self.cache.as_ref(),
            id_in(&created, "probeId"),
            feature::XCP_NG,
        )
        .await;
        for column in SECRET_COLUMNS {
            created.remove(*column);
        }
        Ok(created)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_read_as_what_it_connects_to() {
        let url = |input: &str, kind: &str| normalize_address(input, kind).map(|a| a.url);
        assert_eq!(
            url("XO.example.com/v6/", XEN_ORCHESTRA),
            Ok("https://xo.example.com".to_string())
        );
        assert_eq!(
            url("https://xo.example.com:8443/#/home", XEN_ORCHESTRA),
            Ok("https://xo.example.com:8443".to_string())
        );
        assert_eq!(
            url("10.0.0.10/jsonrpc", XAPI),
            Ok("https://10.0.0.10".to_string())
        );
        assert_eq!(
            url("10.0.0.10/v6", XAPI),
            Err("Enter only the pool master's address, without a path - such as https://10.0.0.10.")
        );
        assert_eq!(
            url("http://xo.example.com", XEN_ORCHESTRA),
            Err("Use https://. A probe reads XCP-ng over HTTPS only, and OneUptime never sends a secret unencrypted.")
        );
        assert_eq!(
            url("localhost", XAPI),
            Err("Loopback, link-local and cloud metadata addresses are never used. Enter the pool master's own host name or IP address.")
        );
        assert_eq!(
            url("xo.example.com?a=1", XEN_ORCHESTRA),
            Err("Enter Xen Orchestra's address as you open it in a browser, such as https://xo.example.com.")
        );
    }

    #[test]
    fn a_saved_secret_is_asked_for_again_in_the_types_words() {
        let saved = binding(Some("https://xo.example.com"), XEN_ORCHESTRA, Some("p"), None);
        let moved = binding(Some("https://xo2.example.com"), XEN_ORCHESTRA, Some("p"), None);
        assert_eq!(
            rebind_refusal(&saved, &moved, None, required_secret_name(XEN_ORCHESTRA)),
            Some("Enter the OpenMetrics secret again: a saved secret is only sent to the address it was entered for.".to_string())
        );
        let elsewhere = binding(Some("xo.example.com"), XEN_ORCHESTRA, Some("q"), None);
        assert_eq!(
            rebind_refusal(&saved, &elsewhere, None, required_secret_name(XAPI)),
            Some("Enter the XAPI password again: a saved secret is only sent through the probe it was entered for.".to_string())
        );
        let same = binding(Some("xo.example.com:443"), XEN_ORCHESTRA, Some("P"), None);
        assert_eq!(rebind_refusal(&saved, &same, None, "the secret"), None);
    }
}
