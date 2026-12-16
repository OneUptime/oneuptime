//! "Test connection" for a vCenter (`VMwareVCenterConnectionTest`), as Node's
//! `VMwareVCenterConnectionTestService` checks it like the connection it is about to become:
//! the address, user and certificate fingerprint normalized as a vCenter's are, the probe one
//! the project may collect with, the password typed or - for a test of a saved vCenter - the
//! saved one, under the rule that keeps it bound to the address, probe and certificate it was
//! entered for; a few tests at a time per project; and the probe woken.

use crate::probe_pending_work::{self, feature};
use async_trait::async_trait;
use ou_cache::CacheBackend;
use ou_db_pg::relation_id;
use ou_db_pg::{
    find_table, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, PgRow,
};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// `DEFAULT_VCENTER_HTTPS_PORT`.
const DEFAULT_VCENTER_HTTPS_PORT: u16 = 443;
/// `MAX_VMWARE_USERNAME_LENGTH`.
const MAX_VMWARE_USERNAME_LENGTH: usize = 256;
/// `MAX_VMWARE_PASSWORD_LENGTH`.
const MAX_VMWARE_PASSWORD_LENGTH: usize = 256;
/// `MAX_ACTIVE_VMWARE_CONNECTION_TESTS_PER_PROJECT`.
const MAX_ACTIVE_TESTS_PER_PROJECT: u64 = 5;

const INVALID_ADDRESS_MESSAGE: &str =
    "Enter vCenter's address as you open it in a browser, such as https://vcsa.example.com.";

const FORBIDDEN_HOST_NAMES: &[&str] = &[
    "localhost",
    "localhost.localdomain",
    "ip6-localhost",
    "ip6-loopback",
    "metadata",
    "metadata.google.internal",
    "metadata.goog",
    "instance-data",
    "instance-data.ec2.internal",
];
const FORBIDDEN_IP_ADDRESSES: &[&str] = &["fd00:ec2::254", "100.100.100.200"];

/// A vCenter's address as it is kept (`VCenterAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VCenterAddress {
    /// `https://host[:port]`: the port only when it is not 443.
    pub url: String,
    pub host: String,
    pub port: u16,
}

fn ipv4_octets(host: &str) -> Option<[u32; 4]> {
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut octets = [0u32; 4];
    for (slot, part) in octets.iter_mut().zip(parts) {
        if !(1..=3).contains(&part.len()) || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    Some(octets)
}

/// `isForbiddenIpv4`: this network, loopback, link-local.
fn is_forbidden_ipv4(octets: [u32; 4]) -> bool {
    octets[0] == 0 || octets[0] == 127 || (octets[0] == 169 && octets[1] == 254)
}

/// `isForbiddenIpv6`.
fn is_forbidden_ipv6(address: &str) -> bool {
    let lower = address.to_lowercase();
    if lower == "::" || lower == "::1" {
        return true;
    }
    let first = lower.split(':').next().unwrap_or_default();
    if first.len() == 4 && first.starts_with("fe") {
        let second = u32::from_str_radix(&first[2..3], 16).unwrap_or(0);
        if (8..=11).contains(&second) {
            return true;
        }
    }
    if let Some(rest) = lower.strip_prefix("::ffff:") {
        if let Some(octets) = ipv4_octets(rest) {
            return is_forbidden_ipv4(octets);
        }
        let groups: Vec<&str> = rest.split(':').collect();
        if let [high, low] = groups.as_slice() {
            if let (Ok(high), Ok(low)) =
                (u32::from_str_radix(high, 16), u32::from_str_radix(low, 16))
            {
                return is_forbidden_ipv4([high / 256, high % 256, low / 256, low % 256]);
            }
        }
    }
    false
}

/// `VMwareVCenterAddress.isForbiddenHost`: loopback, link-local and cloud metadata addresses.
pub fn is_forbidden_host(host: &str) -> bool {
    let mut host = js::trim(host).to_lowercase();
    if host.starts_with('[') && host.ends_with(']') && host.len() >= 2 {
        host = host[1..host.len() - 1].to_string();
    }
    if let Some(stripped) = host.strip_suffix('.') {
        host = stripped.to_string();
    }
    if host.is_empty() {
        return true;
    }
    if FORBIDDEN_HOST_NAMES.contains(&host.as_str()) || host.ends_with(".localhost") {
        return true;
    }
    if FORBIDDEN_IP_ADDRESSES.contains(&host.as_str()) {
        return true;
    }
    if let Some(octets) = ipv4_octets(&host) {
        return is_forbidden_ipv4(octets);
    }
    host.contains(':') && is_forbidden_ipv6(&host)
}

/// `VMwareVCenterAddress.normalize`: the address as it is kept, or what to write instead.
pub fn normalize_vcenter_address(input: &str) -> Result<VCenterAddress, &'static str> {
    let raw = js::trim(input);
    if raw.is_empty() {
        return Err("Enter vCenter's address, such as vcsa.example.com or https://10.0.0.20.");
    }
    if raw.chars().any(js::is_space) {
        return Err(INVALID_ADDRESS_MESSAGE);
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
            return Err("Use https://. vCenter serves its API over HTTPS only, and OneUptime never sends a password unencrypted.")
        }
        Some("https") | None => {}
        Some(_) => return Err(INVALID_ADDRESS_MESSAGE),
    }
    let candidate = if scheme.is_some() {
        raw.to_string()
    } else if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        format!("https://{raw}")
    };
    let parsed = url::Url::parse(&candidate).map_err(|_| INVALID_ADDRESS_MESSAGE)?;
    if !parsed.username().is_empty() || parsed.password().is_some() || raw.contains('@') {
        return Err(
            "Leave the user name and password out of the address. They have fields of their own.",
        );
    }
    if raw.contains('?') || raw.contains('#') {
        return Err(INVALID_ADDRESS_MESSAGE);
    }
    let path = parsed.path().trim_end_matches('/').to_lowercase();
    if !path.is_empty() && !["/sdk", "/ui"].contains(&path.as_str()) {
        return Err(
            "Enter only vCenter's address, without a path - such as https://vcsa.example.com.",
        );
    }
    let mut host = parsed.host_str().unwrap_or_default().to_lowercase();
    if host.starts_with('[') && host.ends_with(']') && host.len() >= 2 {
        host = host[1..host.len() - 1].to_string();
    }
    if let Some(stripped) = host.strip_suffix('.') {
        host = stripped.to_string();
    }
    if host.is_empty() {
        return Err(INVALID_ADDRESS_MESSAGE);
    }
    if is_forbidden_host(&host) {
        return Err("Loopback, link-local and cloud metadata addresses are never used. Enter vCenter's own host name or IP address.");
    }
    let port = parsed.port().unwrap_or(DEFAULT_VCENTER_HTTPS_PORT);
    let host_for_url = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let url = if port == DEFAULT_VCENTER_HTTPS_PORT {
        format!("https://{host_for_url}")
    } else {
        format!("https://{host_for_url}:{port}")
    };
    Ok(VCenterAddress { url, host, port })
}

/// `VMwareCertificateFingerprint.normalize`: a SHA-256 fingerprint as `AB:CD:...`, whichever
/// way it was written, or `None` when it is not one.
pub fn normalize_fingerprint(input: &str) -> Option<String> {
    let value = js::trim(input);
    if value.is_empty() {
        return None;
    }
    // A leading "SHA256 Fingerprint=" or "sha-256:" is dropped.
    let lower = value.to_lowercase();
    let mut rest = value;
    if lower.starts_with("sha256") || lower.starts_with("sha-256") {
        let skip = if lower.starts_with("sha-256") { 7 } else { 6 };
        let mut tail = value[skip..].trim_start_matches(js::is_space);
        if tail.to_lowercase().starts_with("fingerprint") {
            tail = tail["fingerprint".len()..].trim_start_matches(js::is_space);
        }
        tail = tail.strip_prefix([':', '=']).unwrap_or(tail);
        rest = tail.trim_start_matches(js::is_space);
    }
    let hex: String = rest
        .chars()
        .filter(|c| !(js::is_space(*c) || *c == ':' || *c == '-'))
        .collect();
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let upper = hex.to_uppercase();
    Some(
        upper
            .as_bytes()
            .chunks(2)
            .map(|pair| String::from_utf8_lossy(pair).into_owned())
            .collect::<Vec<_>>()
            .join(":"),
    )
}

/// `VMwarePasswordBinding`: where a saved password may be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PasswordBinding {
    endpoint_key: Option<String>,
    probe: Option<String>,
    fingerprint: Option<String>,
}

/// `VMwareVCenterConnection.getBinding`.
fn binding(url: Option<&str>, probe: Option<&str>, fingerprint: Option<&str>) -> PasswordBinding {
    PasswordBinding {
        endpoint_key: url
            .and_then(|url| normalize_vcenter_address(url).ok())
            .map(|address| format!("{}:{}", address.host, address.port)),
        probe: probe.map(str::to_lowercase),
        fingerprint: fingerprint.and_then(normalize_fingerprint),
    }
}

/// `VMwareVCenterConnection.getRebindRefusal`: a saved password is only sent to the address,
/// through the probe and to the certificate it was entered for - or to exactly the certificate
/// the probe found at the saved address, through the saved probe.
fn rebind_refusal(
    saved: &PasswordBinding,
    next: &PasswordBinding,
    presented: Option<&str>,
) -> Option<&'static str> {
    let is_only_trusting_what_was_presented = saved.endpoint_key == next.endpoint_key
        && saved.probe == next.probe
        && next.fingerprint.is_some()
        && presented
            .and_then(normalize_fingerprint)
            .is_some_and(|presented| next.fingerprint.as_deref() == Some(presented.as_str()));
    if is_only_trusting_what_was_presented {
        return None;
    }
    if saved.endpoint_key != next.endpoint_key {
        return Some("Enter the password again: a saved password is only sent to the vCenter address it was entered for.");
    }
    if saved.probe != next.probe {
        return Some("Enter the password again: a saved password is only sent through the probe it was entered for.");
    }
    if let Some(next_fingerprint) = &next.fingerprint {
        if saved.fingerprint.as_deref() != Some(next_fingerprint.as_str()) {
            return Some("Enter the password again: a saved password is only sent to the certificate that was trusted when it was entered.");
        }
    }
    None
}

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

fn text<'a>(row: &'a PgRow, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

/// `readUsableSavedPassword`: a test of a saved vCenter may use its saved password, under the
/// rule an update keeps it by. A test that brings its own password still names a vCenter of
/// this project.
async fn saved_password(
    ctx: HookContext<'_>,
    vcenter: &str,
    project: &str,
    needs_password: bool,
    next: &PasswordBinding,
) -> Result<Option<String>, DbError> {
    let table = find_table("VMwareVCenter")
        .ok_or_else(|| DbError::Database("VMwareVCenter table metadata missing.".to_string()))?;
    let select: Map<String, Value> = [
        "_id",
        "collectionMethod",
        "vcenterUrl",
        "vcenterPassword",
        "isVCenterPasswordSet",
        "collectionProbeId",
        "trustedCertificateFingerprint",
        "presentedCertificate",
    ]
    .iter()
    .map(|column| ((*column).to_string(), Value::Bool(true)))
    .collect();
    let query = json!({ "_id": vcenter, "projectId": project });
    let found = ctx
        .service
        .find_by(
            table,
            query.as_object().cloned().unwrap_or_default(),
            Some(&select),
            None,
            0,
            1,
            &root_no_hooks(),
            false,
        )
        .await?;
    let Some(saved) = found.rows.first() else {
        return Err(DbError::BadData("vCenter not found.".to_string()));
    };
    if !needs_password {
        return Ok(None);
    }
    let password = text(saved, "vcenterPassword").filter(|password| !password.is_empty());
    let usable = text(saved, "collectionMethod") == Some("Probe")
        && saved.get("isVCenterPasswordSet") == Some(&Value::Bool(true));
    let (true, Some(password)) = (usable, password) else {
        return Err(DbError::BadData("Enter the vCenter password.".to_string()));
    };
    let saved_binding = binding(
        text(saved, "vcenterUrl"),
        saved
            .get("collectionProbeId")
            .and_then(relation_id::read)
            .as_deref(),
        text(saved, "trustedCertificateFingerprint"),
    );
    let presented = saved
        .get("presentedCertificate")
        .and_then(|certificate| certificate.get("fingerprint256"))
        .and_then(Value::as_str);
    if let Some(refusal) = rebind_refusal(&saved_binding, next, presented) {
        return Err(DbError::BadData(refusal.to_string()));
    }
    Ok(Some(password.to_string()))
}

/// The hooks of `VMwareVCenterConnectionTest`.
#[derive(Clone, Default)]
pub struct VMwareVCenterConnectionTestHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for VMwareVCenterConnectionTestHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VMwareVCenterConnectionTestHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl VMwareVCenterConnectionTestHooks {
    /// The hooks, waking probes through `cache` when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ModelHooks for VMwareVCenterConnectionTestHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let refuse = |message: &str| DbError::BadData(message.to_string());
        let project = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id())
            .ok_or_else(|| refuse("The test's project is missing."))?;
        let data = &mut create_by.data;
        let address = normalize_vcenter_address(text(data, "vcenterUrl").unwrap_or_default())
            .map_err(refuse)?;
        data.insert("vcenterUrl".to_string(), Value::String(address.url.clone()));
        let username = text(data, "vcenterUsername")
            .map(|name| js::trim(name).to_string())
            .unwrap_or_default();
        if username.is_empty() {
            return Err(refuse(
                "Enter the vCenter user name, such as oneuptime@vsphere.local.",
            ));
        }
        if js::length(&username) > MAX_VMWARE_USERNAME_LENGTH {
            return Err(DbError::BadData(format!(
                "The vCenter user name may be at most {MAX_VMWARE_USERNAME_LENGTH} characters."
            )));
        }
        data.insert("vcenterUsername".to_string(), Value::String(username));
        let fingerprint = match data.get("trustedCertificateFingerprint") {
            None | Some(Value::Null) => None,
            Some(Value::String(raw)) if js::trim(raw).is_empty() => None,
            Some(raw) => Some(normalize_fingerprint(&js::to_string(raw)).ok_or_else(|| {
                refuse("The trusted certificate fingerprint must be a SHA-256 fingerprint: 64 hexadecimal characters, such as AB:CD:EF:... .")
            })?),
        };
        data.insert(
            "trustedCertificateFingerprint".to_string(),
            fingerprint.clone().map_or(Value::Null, Value::String),
        );
        let probe = relation_id::read_into_id_column(data, &["probeId", "probe"], "Probe")?
            .ok_or_else(|| {
                refuse("Pick the probe to test from: one in a network that can reach vCenter on TCP 443.")
            })?;
        let password = text(data, "vcenterPassword").filter(|password| !password.is_empty());
        if password.is_some_and(|password| js::length(password) > MAX_VMWARE_PASSWORD_LENGTH) {
            return Err(DbError::BadData(format!(
                "The vCenter password may be at most {MAX_VMWARE_PASSWORD_LENGTH} characters."
            )));
        }
        let is_password_given = password.is_some();
        let vcenter = relation_id::read_into_id_column(
            data,
            &["vmwareVCenterId", "vmwareVCenter"],
            "vCenter",
        )?;
        match vcenter {
            Some(vcenter) => {
                let next = binding(Some(&address.url), Some(&probe), fingerprint.as_deref());
                let saved =
                    saved_password(ctx, &vcenter, &project, !is_password_given, &next).await?;
                if let Some(saved) = saved {
                    create_by
                        .data
                        .insert("vcenterPassword".to_string(), Value::String(saved));
                }
            }
            None if !is_password_given => return Err(refuse("Enter the vCenter password.")),
            None => {}
        }
        let query = json!({ "projectId": project, "status": { "_type": "Includes", "value": ["Pending", "Running"] } });
        let active = ctx
            .service
            .count_by(
                ctx.table,
                query.as_object().cloned().unwrap_or_default(),
                Some(MAX_ACTIVE_TESTS_PER_PROJECT),
                &root_no_hooks(),
                false,
            )
            .await?;
        if active.count >= MAX_ACTIVE_TESTS_PER_PROJECT {
            return Err(refuse(
                "Several connection tests are still running in this project. Wait for them to finish, then test again.",
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    /// The probe hears of the test within seconds; the answer never holds the password, which
    /// for a test of a saved vCenter is one whoever tests never typed and may not read.
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(cache), Some(probe)) = (
            &self.cache,
            created.get("probeId").and_then(relation_id::read),
        ) {
            probe_pending_work::mark_pending(cache.as_ref(), &probe, feature::VMWARE).await;
        }
        created.remove("vcenterPassword");
        Ok(created)
    }
}
