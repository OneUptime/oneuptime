//! The rules an OpenStack cloud's settings are held to, whichever table holds them - the cloud,
//! a test of its connection, or its checks - as Node's `OpenStackAuthUrl` and
//! `OpenStackCollectionSettings` hold them: Keystone's address, the endpoint interface, the
//! regions, the trusted certificates, what is read beyond the defaults, and the credential, one
//! of two kinds with one secret, bound to where it was entered for.

use super::connection_rules::{
    interval_setting, normalize_dedup_fingerprints, normalize_fingerprint, read_address, refuse,
    text, words_in, AddressFault,
};
use ou_config::each_once;
use ou_db_pg::{DbError, PgRow};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use std::fmt;

/// `OpenStackCollectionMethod.Agent`: the OpenStack agent sends the data.
pub(super) const AGENT: &str = "Agent";
/// `OpenStackCollectionMethod.Probe`: a probe logs in to the cloud and reads it.
pub(super) const PROBE: &str = "Probe";
/// `OpenStackCollectionMethodUtil.getAll`.
pub(super) const METHODS: &[&str] = &[AGENT, PROBE];

/// `DEFAULT_OPENSTACK_ENDPOINT_INTERFACE`.
pub(super) const DEFAULT_ENDPOINT_INTERFACE: &str = "public";
const ENDPOINT_INTERFACES: &[&str] = &["public", "internal", "admin"];

/// `MAX_OPENSTACK_CREDENTIAL_FIELD_LENGTH`.
pub(super) const MAX_CREDENTIAL_FIELD_LENGTH: usize = 256;
/// `MAX_OPENSTACK_SECRET_LENGTH`.
pub(super) const MAX_SECRET_LENGTH: usize = 1024;
/// `MAX_OPENSTACK_REGIONS`.
pub(super) const MAX_REGIONS: usize = 64;
/// `MAX_OPENSTACK_REGION_NAME_LENGTH`.
pub(super) const MAX_REGION_NAME_LENGTH: usize = 255;
/// `MAX_OPENSTACK_TRUSTED_CERTIFICATES`: a cloud can have a host per service, each with a
/// certificate of its own.
pub(super) const MAX_TRUSTED_CERTIFICATES: usize = 32;
/// `MAX_OPENSTACK_PORT_SCOPES`: ports are read one list per network or project named.
const MAX_PORT_SCOPES: usize = 64;
/// `MAX_OPENSTACK_RECON_ADDRESSES`.
const MAX_RECON_ADDRESSES: usize = 64;

const INVALID_ADDRESS_MESSAGE: &str = "Enter Keystone's address as your clouds.yaml or openrc file has it, such as https://keystone.example.com:5000/v3.";
/// What a write with no credential at all is told.
pub(super) const CREDENTIAL_REQUIRED_MESSAGE: &str =
    "Enter an application credential's ID and secret.";
/// What a write naming another credential beside the saved secret is told.
pub(super) const SECRET_AGAIN_MESSAGE: &str = "Enter the credential's secret again: a saved one only goes with the credential it was entered for.";
/// What an interface that is none of the three is told.
pub(super) const ENDPOINT_INTERFACE_MESSAGE: &str =
    "The endpoint interface is public, internal or admin.";

/// Keystone's address as it is kept (`OpenStackAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KeystoneAddress {
    /// `https://host[:port][/path]`, with no version and no trailing slash.
    pub(super) url: String,
    pub(super) host: String,
    pub(super) port: u16,
    /// The path, with no version and no trailing slash: "" or "/identity".
    pub(super) path: String,
}

/// `OpenStackAuthUrl.normalize`: the address a clouds.yaml or openrc file says, written back
/// without the version on its end, which the probe adds itself. Unlike a vCenter, Keystone often
/// lives under a path, so a path stays.
pub(super) fn normalize_auth_url(input: &str) -> Result<KeystoneAddress, &'static str> {
    let words = |fault: AddressFault| {
        match fault {
        AddressFault::Empty => {
            "Enter Keystone's address, such as https://keystone.example.com:5000/v3."
        }
        AddressFault::Http => "Use https://. OneUptime never sends a credential or a token unencrypted. For a cloud whose APIs only speak plain HTTP, turn on TLS, or use the OpenStack agent, which runs beside it.",
        AddressFault::Invalid => INVALID_ADDRESS_MESSAGE,
        AddressFault::Credentials => {
            "Leave the user name and password out of the address. They have fields of their own."
        }
        AddressFault::Forbidden => "Loopback, link-local and cloud metadata addresses are never used. Enter Keystone's own host name or IP address.",
    }
    };
    let address = read_address(input).map_err(words)?;
    address.check_host().map_err(words)?;
    let lower = address.path.to_lowercase();
    let without_version = ["/v3", "/v3.0", "/v2.0"]
        .iter()
        .find(|version| lower.ends_with(**version))
        .and_then(|version| address.path.get(..address.path.len() - version.len()))
        .unwrap_or(&address.path);
    let path = without_version.trim_end_matches('/').to_string();
    Ok(KeystoneAddress {
        url: format!("{}{path}", address.https_url(address.port)),
        port: address.port.unwrap_or(443),
        host: address.host,
        path,
    })
}

/// `OpenStackAuthUrl.getEndpointKey`: the `host:port/path` a saved credential is bound to. The
/// path counts: `/identity` on a shared host is Keystone, and another path there need not be.
pub(super) fn endpoint_key(url: Option<&str>) -> Option<String> {
    let address = normalize_auth_url(url?).ok()?;
    Some(format!("{}:{}{}", address.host, address.port, address.path))
}

/// `OpenStackCollectionSettings.isEndpointInterface`.
pub(super) fn is_endpoint_interface(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|interface| ENDPOINT_INTERFACES.contains(&interface))
}

/// `OpenStackCollectionSettings.getIntervalRefusal`, for the interval a write sets.
pub(super) fn collection_interval(raw: &Value) -> Result<Value, DbError> {
    interval_setting(
        raw,
        (1, 60),
        "Collect every 1 to 60 minutes, in whole minutes.",
    )
}

/// `OpenStackCollectionSettings.normalizeRegions`: the regions a person picked, a list or text
/// with commas between, trimmed, without repeats, bounded. A region's name is the cloud's own
/// word, so its case stays.
pub(super) fn normalize_regions(value: Option<&Value>) -> Result<Vec<String>, DbError> {
    let items: Vec<Value> = match value {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::String(text)) => text.split(',').map(Value::from).collect(),
        _ => Vec::new(),
    };
    let mut regions: Vec<&str> = Vec::new();
    for item in &items {
        let name = item
            .as_str()
            .map(js::trim)
            .ok_or_else(|| refuse("A region's name is text, such as RegionOne."))?;
        if js::length(name) > MAX_REGION_NAME_LENGTH {
            return Err(refuse("That region's name is too long to be one."));
        }
        if !name.is_empty() {
            regions.push(name);
        }
    }
    let regions = each_once(regions);
    if regions.len() > MAX_REGIONS {
        return Err(refuse(format!(
            "One cloud can have at most {MAX_REGIONS} regions."
        )));
    }
    Ok(regions.into_iter().map(str::to_string).collect())
}

/// `OpenStackCollectionSettings.normalizeFingerprints`: the trusted certificates a person gave,
/// in the one spelling and without repeats.
pub(super) fn normalize_fingerprints(value: Option<&Value>) -> Result<Vec<String>, DbError> {
    let items = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::String(text)) if text.is_empty() => return Ok(Vec::new()),
        Some(Value::Array(items)) => items.as_slice(),
        Some(single) => std::slice::from_ref(single),
    };
    let fingerprints = normalize_dedup_fingerprints(
        items,
        "A trusted certificate fingerprint must be a SHA-256 fingerprint: 64 hexadecimal characters, such as AB:CD:EF:... .",
    )?;
    if fingerprints.len() > MAX_TRUSTED_CERTIFICATES {
        return Err(refuse(format!(
            "One cloud can trust at most {MAX_TRUSTED_CERTIFICATES} certificates."
        )));
    }
    Ok(fingerprints)
}

/// `isOpenStackReconAddress`: `host:port`, the host a name or an address, in brackets when it is
/// IPv6.
fn is_recon_address(address: &str) -> bool {
    let Some((host, port)) = address.rsplit_once(':') else {
        return false;
    };
    let is_port = (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit());
    let is_host = match host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
    {
        Some(inner) => {
            !inner.is_empty()
                && inner
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        }
        None => {
            host.bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric())
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        }
    };
    address.len() <= 300 && is_port && is_host
}

/// `OpenStackCollectionSettings.normalizeOptions`: what is read beyond the defaults - the two
/// switches, the ports' scopes and Swift's storage servers. Anything else in it is dropped: the
/// probe is handed this as it is, so it holds what the probe knows and nothing more.
pub(super) fn normalize_options(value: &Value) -> Result<Value, DbError> {
    let raw = match value {
        Value::Null => return Ok(json!({})),
        Value::Object(raw) => raw,
        _ => {
            return Err(refuse(
                "The collection options are not in the form they should be.",
            ))
        }
    };
    let mut options = Map::new();
    for switch in ["collectPorts", "collectProjectLimits"] {
        if raw.get(switch) == Some(&Value::Bool(true)) {
            options.insert(switch.to_string(), Value::Bool(true));
        }
    }
    let names_of = |key: &str, refusal: &'static str| -> Result<Vec<String>, DbError> {
        let items = match raw.get(key) {
            None | Some(Value::Null) => return Ok(Vec::new()),
            Some(Value::Array(items)) => items,
            Some(_) => return Err(refuse(refusal)),
        };
        items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(|item| js::trim(item).to_string())
                    .ok_or_else(|| refuse(refusal))
            })
            .collect()
    };
    let distinct = |names: Vec<String>| {
        let mut kept: Vec<String> = Vec::new();
        for name in names {
            if !name.is_empty() && !kept.contains(&name) {
                kept.push(name);
            }
        }
        kept
    };
    let mut scopes = 0;
    for key in ["portNetworkIds", "portProjectIds"] {
        let ids = names_of(key, "Name ports' networks and projects by their IDs.")?;
        if ids
            .iter()
            .any(|id| js::length(id) > MAX_CREDENTIAL_FIELD_LENGTH)
        {
            return Err(refuse("That network or project ID is too long to be one."));
        }
        let ids = distinct(ids);
        scopes += ids.len();
        if !ids.is_empty() {
            options.insert(key.to_string(), json!(ids));
        }
    }
    if scopes > MAX_PORT_SCOPES {
        return Err(refuse(format!(
            "Name at most {MAX_PORT_SCOPES} networks and projects to read ports from: each is a list on every collection."
        )));
    }
    let addresses = names_of(
        "swiftReconAddresses",
        "Name Swift's storage servers as host:port.",
    )?;
    if addresses
        .iter()
        .any(|address| !address.is_empty() && !is_recon_address(address))
    {
        return Err(refuse(
            "Name each of Swift's storage servers as a host and port, such as 10.0.0.5:6200.",
        ));
    }
    let addresses = distinct(addresses);
    if addresses.len() > MAX_RECON_ADDRESSES {
        return Err(refuse(format!(
            "Name at most {MAX_RECON_ADDRESSES} of Swift's storage servers."
        )));
    }
    if !addresses.is_empty() {
        options.insert("swiftReconAddresses".to_string(), json!(addresses));
    }
    Ok(Value::Object(options))
}

/// `OpenStackCredential`: one of the two kinds a probe logs in with.
#[derive(Clone, PartialEq, Eq)]
pub(super) enum Credential {
    /// The better of the two: it can be limited to reading, and can expire.
    Application { id: String, secret: String },
    Password {
        username: String,
        password: String,
        user_domain_name: String,
        project_name: String,
        project_domain_name: String,
    },
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Application { id, .. } => f
                .debug_struct("Credential::Application")
                .field("id", id)
                .field("secret", &"[REDACTED]")
                .finish(),
            Self::Password {
                username,
                user_domain_name,
                project_name,
                project_domain_name,
                ..
            } => f
                .debug_struct("Credential::Password")
                .field("username", username)
                .field("password", &"[REDACTED]")
                .field("user_domain_name", user_domain_name)
                .field("project_name", project_name)
                .field("project_domain_name", project_domain_name)
                .finish(),
        }
    }
}

impl Credential {
    /// `credentialKind`, as the column stores it.
    pub(super) fn kind(&self) -> &'static str {
        match self {
            Self::Application { .. } => "applicationCredential",
            Self::Password { .. } => "password",
        }
    }
}

/// `OpenStackCredentialColumns`: what names a credential in a row's columns, none for a column the
/// row does not hold. The secret is one column, for either kind.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct CredentialNames<'a> {
    kind: Option<&'a Value>,
    application_credential_id: Option<&'a Value>,
    keystone_username: Option<&'a Value>,
    user_domain_name: Option<&'a Value>,
    project_name: Option<&'a Value>,
    project_domain_name: Option<&'a Value>,
}

impl<'a> CredentialNames<'a> {
    /// Those of a cloud, or of a test of its connection.
    pub(super) fn of_cloud(row: &'a PgRow) -> Self {
        Self::named_by(row, "projectName", "projectDomainName")
    }

    /// Those of a cloud's checks, whose own project is the lifecycle check's.
    pub(super) fn of_checks(row: &'a PgRow) -> Self {
        Self::named_by(row, "credentialProjectName", "credentialProjectDomainName")
    }

    fn named_by(row: &'a PgRow, project: &str, project_domain: &str) -> Self {
        Self {
            kind: row.get("credentialKind"),
            application_credential_id: row.get("applicationCredentialId"),
            keystone_username: row.get("keystoneUsername"),
            user_domain_name: row.get("userDomainName"),
            project_name: row.get(project),
            project_domain_name: row.get(project_domain),
        }
    }
}

/// `OpenStackCollectionSettings.readCredentialColumns`: the credential a write gives - the one
/// secret, and the columns that name it. What the write names decides which kind it is, then what
/// is saved: a new password for the saved user is that user's, a new secret for the saved
/// application credential that credential's. An application credential wins when both are named.
pub(super) fn read_credential(
    written: CredentialNames<'_>,
    saved: CredentialNames<'_>,
    secret: &str,
) -> Result<Credential, DbError> {
    let is_given = |value: Option<&Value>| !words_in(value).is_empty();
    let is_password = !is_given(written.application_credential_id)
        && (is_given(written.keystone_username)
            || is_given(written.project_name)
            || saved.kind.and_then(Value::as_str) == Some("password"));
    if !is_password {
        let id = if is_given(written.application_credential_id) {
            words_in(written.application_credential_id)
        } else {
            words_in(saved.application_credential_id)
        };
        if id.is_empty() || secret.is_empty() {
            return Err(refuse(
                "An application credential needs both its ID and its secret.",
            ));
        }
        if js::length(id) > MAX_CREDENTIAL_FIELD_LENGTH || js::length(secret) > MAX_SECRET_LENGTH {
            return Err(refuse("That application credential is too long to be one."));
        }
        return Ok(Credential::Application {
            id: id.to_string(),
            secret: secret.to_string(),
        });
    }
    let username = words_in(written.keystone_username.or(saved.keystone_username));
    let project_name = words_in(written.project_name.or(saved.project_name));
    if username.is_empty() || secret.is_empty() || project_name.is_empty() {
        return Err(refuse(
            "A user name and password also need the project they log in to.",
        ));
    }
    if js::length(username) > MAX_CREDENTIAL_FIELD_LENGTH
        || js::length(project_name) > MAX_CREDENTIAL_FIELD_LENGTH
        || js::length(secret) > MAX_SECRET_LENGTH
    {
        return Err(refuse("That user name, password or project is too long."));
    }
    let domain = |written: Option<&Value>, saved: Option<&Value>| {
        Some(words_in(written.or(saved)))
            .filter(|domain| !domain.is_empty())
            .unwrap_or("Default")
            .to_string()
    };
    Ok(Credential::Password {
        username: username.to_string(),
        password: secret.to_string(),
        user_domain_name: domain(written.user_domain_name, saved.user_domain_name),
        project_name: project_name.to_string(),
        project_domain_name: domain(written.project_domain_name, saved.project_domain_name),
    })
}

/// `OpenStackProbeCollectionStore.readCredential`: the credential a saved cloud holds with its
/// secret, or none when it holds none it can use.
pub(super) fn saved_credential(row: &PgRow) -> Option<Credential> {
    let secret = text(row, "credentialSecret").filter(|secret| !secret.is_empty())?;
    let held = |column: &str| text(row, column).filter(|value| !value.is_empty());
    match text(row, "credentialKind")? {
        "applicationCredential" => Some(Credential::Application {
            id: held("applicationCredentialId")?.to_string(),
            secret: secret.to_string(),
        }),
        "password" => Some(Credential::Password {
            username: held("keystoneUsername")?.to_string(),
            password: secret.to_string(),
            user_domain_name: held("userDomainName").unwrap_or("Default").to_string(),
            project_name: held("projectName")?.to_string(),
            project_domain_name: held("projectDomainName").unwrap_or("Default").to_string(),
        }),
        _ => None,
    }
}

/// `OpenStackCredentialBinding`: where a saved credential may be sent - the Keystone it was
/// entered for, through the probe it was entered for, to the certificates trusted when it was.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct CredentialBinding {
    pub(super) endpoint_key: Option<String>,
    pub(super) probe: Option<String>,
    pub(super) fingerprints: Vec<String>,
}

impl CredentialBinding {
    /// `OpenStackCloudConnection.getBinding`.
    pub(super) fn new(
        auth_url: Option<&str>,
        probe: Option<&str>,
        fingerprints: Option<&Value>,
    ) -> Self {
        Self {
            endpoint_key: endpoint_key(auth_url),
            probe: probe
                .filter(|probe| !probe.is_empty())
                .map(str::to_lowercase),
            fingerprints: normalize_fingerprints(fingerprints).unwrap_or_default(),
        }
    }

    /// The certificates `next` trusts that this binding did not.
    fn added_by<'a>(&self, next: &'a Self) -> Vec<&'a String> {
        next.fingerprints
            .iter()
            .filter(|fingerprint| !self.fingerprints.contains(fingerprint))
            .collect()
    }
}

/// `OpenStackCloudConnection.getRebindRefusal`: why `next` may not keep the credential saved for
/// `saved`, or none when it may. Trusting exactly the one more certificate the probe found at the
/// saved address, through the saved probe, keeps it: that one is not one an editor chose.
/// Trusting fewer is stricter, so it keeps it too.
pub(super) fn rebind_refusal(
    saved: &CredentialBinding,
    next: &CredentialBinding,
    presented: Option<&str>,
) -> Option<&'static str> {
    if saved.endpoint_key != next.endpoint_key {
        return Some("Enter the credential again: a saved credential is only sent to the Keystone it was entered for.");
    }
    if saved.probe != next.probe {
        return Some("Enter the credential again: a saved credential is only sent through the probe it was entered for.");
    }
    let presented = presented.and_then(normalize_fingerprint);
    match saved.added_by(next).as_slice() {
        [] => None,
        [added] if presented.as_ref() == Some(*added) => None,
        _ => Some("Enter the credential again: a saved credential is only sent to the certificates that were trusted when it was entered."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn keystones_address_keeps_its_path_and_loses_its_version() {
        let url = |input: &str| normalize_auth_url(input).map(|address| address.url);
        assert_eq!(
            url("https://Keystone.example.com:5000/v3"),
            Ok("https://keystone.example.com:5000".to_string())
        );
        assert_eq!(
            url("cloud.example.com/identity/V3/"),
            Ok("https://cloud.example.com/identity".to_string())
        );
        assert_eq!(
            url("https://cloud.example.com:443/identity/v2.0"),
            Ok("https://cloud.example.com/identity".to_string())
        );
        assert_eq!(
            url("http://keystone.example.com:5000/v3"),
            Err("Use https://. OneUptime never sends a credential or a token unencrypted. For a cloud whose APIs only speak plain HTTP, turn on TLS, or use the OpenStack agent, which runs beside it.")
        );
        assert_eq!(url("https://k/?a=1"), Err(INVALID_ADDRESS_MESSAGE));
        assert_eq!(
            endpoint_key(Some("https://cloud.example.com/identity/v3")),
            Some("cloud.example.com:443/identity".to_string())
        );
        assert_eq!(endpoint_key(Some("not an address")), None);
    }

    #[test]
    fn regions_and_certificates_are_each_kept_once() {
        assert_eq!(
            normalize_regions(Some(&json!(["RegionOne", " RegionOne ", "", "regionone"]))),
            Ok(vec!["RegionOne".to_string(), "regionone".to_string()])
        );
        assert_eq!(
            normalize_regions(Some(&json!("a, b,a"))),
            Ok(vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(
            normalize_regions(Some(&json!([1]))),
            Err(refuse("A region's name is text, such as RegionOne."))
        );
        let many: Vec<String> = (0..65).map(|index| format!("r{index}")).collect();
        assert_eq!(
            normalize_regions(Some(&json!(many))),
            Err(refuse("One cloud can have at most 64 regions."))
        );
        let lower = "ab".repeat(32);
        let kept = vec!["AB"; 32].join(":");
        assert_eq!(
            normalize_fingerprints(Some(&json!([lower, kept]))),
            Ok(vec![kept.clone()])
        );
        assert_eq!(normalize_fingerprints(Some(&json!(lower))), Ok(vec![kept]));
        assert_eq!(normalize_fingerprints(Some(&json!(""))), Ok(Vec::new()));
        assert!(normalize_fingerprints(Some(&json!(["nope"]))).is_err());
    }

    #[test]
    fn the_options_hold_what_the_probe_knows() {
        assert_eq!(
            normalize_options(&json!({
                "collectPorts": true,
                "collectProjectLimits": "yes",
                "portNetworkIds": [" n1 ", "n1", ""],
                "portProjectIds": null,
                "swiftReconAddresses": ["10.0.0.5:6200", "[2001:db8::1]:6200"],
                "password": "no option",
            })),
            Ok(json!({
                "collectPorts": true,
                "portNetworkIds": ["n1"],
                "swiftReconAddresses": ["10.0.0.5:6200", "[2001:db8::1]:6200"],
            }))
        );
        assert_eq!(normalize_options(&Value::Null), Ok(json!({})));
        for (options, refusal) in [
            (
                json!([]),
                "The collection options are not in the form they should be.",
            ),
            (
                json!({ "portNetworkIds": "n1" }),
                "Name ports' networks and projects by their IDs.",
            ),
            (
                json!({ "swiftReconAddresses": ["10.0.0.5"] }),
                "Name each of Swift's storage servers as a host and port, such as 10.0.0.5:6200.",
            ),
            (
                json!({ "swiftReconAddresses": [5] }),
                "Name Swift's storage servers as host:port.",
            ),
        ] {
            assert_eq!(
                normalize_options(&options),
                Err(refuse(refusal)),
                "{options}"
            );
        }
    }

    #[test]
    fn the_kind_written_wins_then_the_one_saved() {
        let saved = row(
            json!({ "credentialKind": "password", "keystoneUsername": "ops", "projectName": "admin" }),
        );
        let nothing = PgRow::new();
        let read = |written: Value, saved: &PgRow, secret: &str| {
            read_credential(
                CredentialNames::of_cloud(&row(written)),
                CredentialNames::of_cloud(saved),
                secret,
            )
        };
        // A new password for the saved user.
        assert_eq!(
            read(json!({}), &saved, "new"),
            Ok(Credential::Password {
                username: "ops".to_string(),
                password: "new".to_string(),
                user_domain_name: "Default".to_string(),
                project_name: "admin".to_string(),
                project_domain_name: "Default".to_string(),
            })
        );
        // An application credential wins over the user saved, or named beside it.
        assert_eq!(
            read(
                json!({ "applicationCredentialId": " id ", "keystoneUsername": "ops" }),
                &saved,
                " s "
            ),
            Ok(Credential::Application {
                id: "id".to_string(),
                secret: " s ".to_string(),
            })
        );
        assert_eq!(
            read(json!({}), &nothing, "s"),
            Err(refuse(
                "An application credential needs both its ID and its secret."
            ))
        );
        assert_eq!(
            read(json!({ "keystoneUsername": "ops" }), &nothing, "s"),
            Err(refuse(
                "A user name and password also need the project they log in to."
            ))
        );
    }

    #[test]
    fn a_saved_credential_stays_where_it_was_entered_for() {
        let (first, second, third) = ("AA".repeat(32), "BB".repeat(32), "CC".repeat(32));
        let of = |url: &str, probe: &str, certificates: Value| {
            CredentialBinding::new(Some(url), Some(probe), Some(&certificates))
        };
        let saved = of("https://k:5000/v3", "P", json!([first]));
        let keeps = |next: CredentialBinding, presented: Option<&str>| {
            rebind_refusal(&saved, &next, presented).is_none()
        };
        assert!(keeps(of("https://k:5000", "p", json!([first])), None));
        assert!(keeps(of("https://k:5000", "p", json!([])), None));
        assert!(!keeps(
            of("https://k:5000/other", "p", json!([first])),
            None
        ));
        assert!(!keeps(of("https://k:5000", "q", json!([first])), None));
        assert!(!keeps(of("https://k:5000", "p", json!([second])), None));
        let trusting = of("https://k:5000", "p", json!([first, second]));
        assert!(keeps(trusting.clone(), Some(&second)));
        assert!(!keeps(trusting, Some(&third)));
        // One more than what was found there is one an editor chose.
        assert!(!keeps(
            of("https://k:5000", "p", json!([first, second, third])),
            Some(&second)
        ));
    }

    #[test]
    fn many_regions_are_refused_in_a_time_in_line_with_their_number() {
        assert!(normalize_regions(Some(&json!(ou_testkit::very_many_ids()))).is_err());
        let names = json!(["RegionOne", " RegionTwo ", "RegionOne", ""]);
        let kept = normalize_regions(Some(&names)).ok();
        assert_eq!(
            kept,
            Some(vec!["RegionOne".to_string(), "RegionTwo".to_string()])
        );
    }

    #[test]
    fn credential_debug_redacts_secrets() {
        let app = Credential::Application {
            id: "app-id-1".to_string(),
            secret: "app-secret-value".to_string(),
        };
        assert!(!format!("{app:?}").contains("app-secret-value"));

        let pw = Credential::Password {
            username: "admin".to_string(),
            password: "pw-secret-value".to_string(),
            user_domain_name: "Default".to_string(),
            project_name: "proj".to_string(),
            project_domain_name: "Default".to_string(),
        };
        assert!(!format!("{pw:?}").contains("pw-secret-value"));
    }
}
