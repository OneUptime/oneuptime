//! A cloud's checks from outside it (`OpenStackCloudCheck`: the API checks, and the lifecycle
//! check that boots an instance in a project of its own), as Node's `OpenStackCloudCheckService`
//! and `OpenStackCheckSettings` hold a write of them to the rules of the cloud's own connection -
//! for the same reason: they hold a credential of their own, and one of them writes to the cloud.
//!
//! A check connects to its own address, with its own credential, or - when it names none - to the
//! address a probe collects the cloud from, with the cloud's credential, which is what makes API
//! checks one click on a cloud a probe already collects. The lifecycle check never uses the
//! cloud's credential, and only runs in a project it has to itself.
//!
//! What only the server may say - whether a secret is saved, what it was entered for, when the
//! check is next due - is written once the write is saved, with a line in the cloud's feed saying
//! what changed and who changed it, because who turned a check on is something people will want
//! to find out.
//!
//! That the probe may collect for the project and the cloud is the project's is the check every
//! write of the table gets (`ou_model_hooks::service_references`).

use super::connection_rules::{
    id_in, is_true, normalize_dedup_fingerprints, plan_anew, planned_anew, project_of, read_one,
    record_in_feed, refuse, select_of, text, uuid_in, wake, words_in, write_server_columns,
    ServerValue,
};
use super::openstack_clouds::{CLOUD_FEED, UPDATED_EVENT};
use super::openstack_settings::{
    endpoint_key, is_endpoint_interface, normalize_auth_url, read_credential, rebind_refusal,
    Credential, CredentialBinding, CredentialNames, DEFAULT_ENDPOINT_INTERFACE,
    MAX_CREDENTIAL_FIELD_LENGTH, MAX_REGIONS, MAX_REGION_NAME_LENGTH, MAX_SECRET_LENGTH,
    MAX_TRUSTED_CERTIFICATES, PROBE, SECRET_AGAIN_MESSAGE,
};
use crate::probe_pending_work::feature;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::relation_id;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy,
};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::feed::{BLUE_500, GRAY_500};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// `OPENSTACK_API_CHECK_INTERVALS_IN_MINUTES`: offered as a choice, not typed.
const API_INTERVALS: &[i64] = &[1, 2, 5];
/// `MIN_` and `MAX_OPENSTACK_LIFECYCLE_CHECK_INTERVAL_IN_MINUTES`.
const LIFECYCLE_INTERVAL_BOUNDS: (i64, i64) = (15, 24 * 60);
/// `DEFAULT_OPENSTACK_LIFECYCLE_VOLUME_SIZE_IN_GIB`.
const DEFAULT_VOLUME_SIZE_IN_GIB: i64 = 1;
/// `MAX_OPENSTACK_LIFECYCLE_VOLUME_SIZE_IN_GIB`.
const MAX_VOLUME_SIZE_IN_GIB: i64 = 16;
/// The longest name of a flavor, image, network or volume type a person can give.
const MAX_OPTION_LENGTH: usize = 255;

const PROBE_KEYS: &[&str] = &["probeId", "probe"];
const CLOUD_KEYS: &[&str] = &["openStackCloudId", "openStackCloud"];

/// `OPENSTACK_CHECK_SETTING_COLUMNS`: what a person writes to change what a check does; any other
/// write is nothing to decide.
const SETTING_COLUMNS: &[&str] = &[
    "probeId",
    "probe",
    "authUrl",
    "endpointInterface",
    "regions",
    "trustedCertificateFingerprints",
    "credentialKind",
    "applicationCredentialId",
    "keystoneUsername",
    "userDomainName",
    "credentialProjectName",
    "credentialProjectDomainName",
    "credentialSecret",
    "isApiCheckEnabled",
    API_INTERVAL,
    "isLifecycleCheckEnabled",
    LIFECYCLE_INTERVAL,
    "lifecycleProjectName",
    "lifecycleCheckOptions",
    RUN_REQUESTED,
    "osProfilerKey",
];
const API_INTERVAL: &str = "apiCheckIntervalInMinutes";
const LIFECYCLE_INTERVAL: &str = "lifecycleCheckIntervalInMinutes";
const RUN_REQUESTED: &str = "lifecycleRunRequestedAt";
const NEXT_API_CHECK: &str = "nextApiCheckAt";
const NEXT_LIFECYCLE_CHECK: &str = "nextLifecycleCheckAt";

/// The columns that say where the checks go and what they do there. With others, what a run finds
/// says nothing of the check any more. The credential, the key and what is turned on are the rest
/// of it, and each change of these is one that the cloud's feed names.
const REPORTED_ON: &[&str] = &[
    "probeId",
    "authUrl",
    "endpointInterface",
    "regions",
    "trustedCertificateFingerprints",
    "lifecycleProjectName",
    "lifecycleCheckOptions",
];

/// `CREDENTIAL_NAME_COLUMNS`.
const CREDENTIAL_NAME_COLUMNS: &[&str] = &[
    "applicationCredentialId",
    "keystoneUsername",
    "userDomainName",
    "credentialProjectName",
    "credentialProjectDomainName",
];

/// `SAVED_SELECT`: what an update is checked against.
const SAVED_COLUMNS: &[&str] = &[
    "_id",
    "projectId",
    "openStackCloudId",
    "probeId",
    "authUrl",
    "endpointInterface",
    "regions",
    "trustedCertificateFingerprints",
    "credentialKind",
    "applicationCredentialId",
    "keystoneUsername",
    "userDomainName",
    "credentialProjectName",
    "credentialProjectDomainName",
    "isCredentialSet",
    "credentialBinding",
    "isApiCheckEnabled",
    "isLifecycleCheckEnabled",
    LIFECYCLE_INTERVAL,
    "lifecycleProjectName",
    "lifecycleCheckOptions",
    "lastLifecycleCheckAt",
    "isSweepPending",
    "isOsProfilerKeySet",
];

/// `OpenStackCheckCloudFacts`: what a cloud has of its own that a check's connection can use.
const CLOUD_COLUMNS: &[&str] = &[
    "_id",
    "projectId",
    "collectionMethod",
    "authUrl",
    "trustedCertificateFingerprints",
    "collectionProbeId",
    "isCredentialSet",
];

/// `getOpenStackCheckConnection`: where a check connects. An address of its own wins, for a cloud
/// the agent collects, or one checked from somewhere other than where it is collected from;
/// otherwise the cloud's.
struct Connection {
    probe: Option<String>,
    auth_url: Option<String>,
    fingerprints: Value,
    /// These are the cloud's own settings, so a probe that collects it can use its credential.
    is_clouds_own: bool,
}

impl Connection {
    fn of(check: &PgRow, cloud: &PgRow) -> Self {
        let probe = id_in(check, "probeId").or_else(|| id_in(cloud, "collectionProbeId"));
        let address_of = |row: &PgRow| {
            text(row, "authUrl")
                .filter(|url| !url.is_empty())
                .map(str::to_string)
        };
        let certificates_of = |row: &PgRow| {
            row.get("trustedCertificateFingerprints")
                .filter(|fingerprints| fingerprints.is_array())
                .cloned()
                .unwrap_or_else(|| json!([]))
        };
        if let Some(own) = address_of(check) {
            return Self {
                probe,
                auth_url: Some(own),
                fingerprints: certificates_of(check),
                is_clouds_own: false,
            };
        }
        let collected_from =
            address_of(cloud).filter(|_| text(cloud, "collectionMethod") == Some(PROBE));
        Self {
            probe,
            is_clouds_own: collected_from.is_some(),
            auth_url: collected_from,
            fingerprints: certificates_of(cloud),
        }
    }

    /// The credential that the cloud is collected with goes only to where it is collected from,
    /// and only through the probe that collects it. The worker that keeps what the checks found
    /// asks the same of the database (`Check::locked` in ou-workers).
    fn takes_credential_of(&self, cloud: &PgRow) -> bool {
        self.is_clouds_own
            && self.probe == id_in(cloud, "collectionProbeId")
            && is_true(cloud, "isCredentialSet")
    }

    /// `getOpenStackCheckBinding`, as the column keeps it.
    fn binding(&self) -> Value {
        json!({
            "endpointKey": endpoint_key(self.auth_url.as_deref()),
            "probeId": self.probe,
            "trustedCertificateFingerprints": self.fingerprints,
        })
    }

    /// `getOpenStackCheckBindingRefusal`: why a credential entered for `saved` does not cover
    /// where the check now connects, or none when it does.
    fn binding_refusal(&self, saved: Option<&Value>) -> Option<&'static str> {
        let Some(saved) = saved.and_then(Value::as_object) else {
            return Some("Enter the credential again: nothing says where it was entered for.");
        };
        // The saved endpoint key is one already, where an address would be read.
        let mut entered_for = CredentialBinding::new(
            None,
            text(saved, "probeId"),
            saved.get("trustedCertificateFingerprints"),
        );
        entered_for.endpoint_key = text(saved, "endpointKey").map(str::to_string);
        let next = CredentialBinding::new(
            self.auth_url.as_deref(),
            self.probe.as_deref(),
            Some(&self.fingerprints),
        );
        rebind_refusal(&entered_for, &next, None)
    }
}

/// Which of a cloud's checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckKind {
    Api,
    Lifecycle,
}

/// Where a probe runs a check of a cloud, and whose credential it takes there.
#[derive(Debug)]
pub struct CheckRun<'a> {
    pub auth_url: String,
    pub endpoint_interface: &'a str,
    /// Empty for every region that the cloud has.
    pub regions: Value,
    pub trusted_certificate_fingerprints: Value,
    /// It logs in with the check's own credential, not with the cloud's.
    pub is_own_credential: bool,
}

impl<'a> CheckRun<'a> {
    /// How `check` runs as it and its cloud are saved now, or in a sentence for its page why it
    /// does not. This has to be asked whenever a check is handed to its probe: the address, the
    /// probe and the certificates it was saved for can be the cloud's, and change with the cloud.
    pub fn of(kind: CheckKind, check: &'a PgRow, cloud: &'a PgRow) -> Result<Self, &'static str> {
        let connection = Connection::of(check, cloud);
        let Some(auth_url) = connection.auth_url.clone() else {
            return Err("Give these checks Keystone's address and a credential: this cloud no longer has a probe that collects it.");
        };
        let is_own_credential = is_true(check, "isCredentialSet");
        if is_own_credential {
            if let Some(refusal) = connection.binding_refusal(check.get("credentialBinding")) {
                return Err(refusal);
            }
        } else if kind == CheckKind::Lifecycle {
            return Err("Give the lifecycle check a credential of its own.");
        } else if !connection.takes_credential_of(cloud) {
            return Err("Give these checks a credential: the one this cloud is collected with is gone, or goes through another probe.");
        }
        if kind == CheckKind::Lifecycle && words_in(check.get("lifecycleProjectName")).is_empty() {
            return Err("Say which project the lifecycle check has to itself.");
        }
        let (connected_by, regions) = if connection.is_clouds_own {
            (cloud, "collectionRegions")
        } else {
            (check, "regions")
        };
        let endpoint_interface = connected_by
            .get("endpointInterface")
            .filter(|interface| is_endpoint_interface(interface))
            .and_then(Value::as_str);
        let regions = connected_by
            .get(regions)
            .filter(|regions| regions.is_array());
        Ok(Self {
            auth_url,
            endpoint_interface: endpoint_interface.unwrap_or(DEFAULT_ENDPOINT_INTERFACE),
            regions: regions.cloned().unwrap_or_else(|| json!([])),
            trusted_certificate_fingerprints: connection.fingerprints,
            is_own_credential,
        })
    }
}

/// `normalizeOpenStackLifecycleOptions`: what the lifecycle check was told to boot, held to what
/// it can use: what a form left blank is left out, and a size is a whole number of GiB a check has
/// any business asking for.
fn normalize_lifecycle_options(value: &Value) -> Result<Value, DbError> {
    let raw = match value {
        Value::Null => return Ok(json!({})),
        Value::Object(raw) => raw,
        _ => {
            return Err(refuse(
                "The lifecycle check's options are not ones it can read.",
            ))
        }
    };
    let mut options = Map::new();
    for key in [
        "flavor",
        "image",
        "network",
        "floatingIpNetwork",
        "volumeType",
    ] {
        let Some(item) = raw.get(key).filter(|item| !item.is_null()) else {
            continue;
        };
        let name = item
            .as_str()
            .map(js::trim)
            .ok_or_else(|| refuse(format!("The lifecycle check's {key} has to be text.")))?;
        if js::length(name) > MAX_OPTION_LENGTH {
            return Err(refuse(format!(
                "The lifecycle check's {key} is too long to be one."
            )));
        }
        if !name.is_empty() {
            options.insert(key.to_string(), json!(name));
        }
    }
    if raw.get("isFloatingIpEnabled") == Some(&Value::Bool(true)) {
        options.insert("isFloatingIpEnabled".to_string(), json!(true));
    }
    if raw.get("isVolumeEnabled") == Some(&Value::Bool(true)) {
        options.insert("isVolumeEnabled".to_string(), json!(true));
        let size = match raw.get("volumeSizeInGiB") {
            None | Some(Value::Null) => Some(DEFAULT_VOLUME_SIZE_IN_GIB as f64),
            Some(size) => size.as_f64(),
        };
        let size = size
            .filter(|size| {
                size.fract() == 0.0 && (1.0..=MAX_VOLUME_SIZE_IN_GIB as f64).contains(size)
            })
            .ok_or_else(|| {
                refuse(format!(
                    "The lifecycle check's volume is 1 to {MAX_VOLUME_SIZE_IN_GIB}\u{a0}GiB, in whole GiB."
                ))
            })?;
        options.insert("volumeSizeInGiB".to_string(), json!(size as i64));
    }
    Ok(Value::Object(options))
}

/// What the write sets of where the check connects, how often it runs and what it boots, checked
/// and normalized in place; settings it leaves out are left alone.
fn normalize_settings(values: &mut PgRow) -> Result<(), DbError> {
    if let Some(url) = values.get("authUrl") {
        let typed = words_in(Some(url));
        let address = match typed {
            "" => Value::Null,
            typed => Value::String(normalize_auth_url(typed).map_err(refuse)?.url),
        };
        values.insert("authUrl".to_string(), address);
    }
    let set =
        |values: &PgRow, column: &str| values.get(column).filter(|value| !value.is_null()).cloned();
    if set(values, "endpointInterface").is_some_and(|value| !is_endpoint_interface(&value)) {
        return Err(refuse("Check the public, internal or admin endpoints."));
    }
    if let Some(regions) = set(values, "regions") {
        let regions = regions
            .as_array()
            .filter(|regions| regions.len() <= MAX_REGIONS)
            .and_then(|regions| {
                regions
                    .iter()
                    .map(|region| {
                        region
                            .as_str()
                            .filter(|region| js::length(region) <= MAX_REGION_NAME_LENGTH)
                            .map(js::trim)
                            .filter(|region| !region.is_empty())
                    })
                    .collect::<Option<Vec<_>>>()
                    .map(|regions| json!(regions))
            })
            .ok_or_else(|| refuse("Regions are a list of the catalog's region names."))?;
        values.insert("regions".to_string(), regions);
    }
    if let Some(fingerprints) = set(values, "trustedCertificateFingerprints") {
        let items = fingerprints
            .as_array()
            .filter(|items| items.len() <= MAX_TRUSTED_CERTIFICATES)
            .ok_or_else(|| refuse("Trusted certificates are a list of fingerprints."))?;
        let kept = normalize_dedup_fingerprints(
            items,
            "That is not a certificate's SHA-256 fingerprint.",
        )?;
        values.insert("trustedCertificateFingerprints".to_string(), json!(kept));
    }
    if let Some(minutes) = values.get(API_INTERVAL) {
        if minutes
            .as_i64()
            .is_none_or(|minutes| !API_INTERVALS.contains(&minutes))
        {
            return Err(refuse("Run the API checks every 1, 2, 5 minutes."));
        }
    }
    if let Some(minutes) = values.get(LIFECYCLE_INTERVAL) {
        let (min, max) = LIFECYCLE_INTERVAL_BOUNDS;
        if minutes
            .as_i64()
            .is_none_or(|minutes| !(min..=max).contains(&minutes))
        {
            return Err(refuse(format!(
                "Run the lifecycle check every {min} minutes to every {} hours, in whole minutes.",
                max / 60
            )));
        }
    }
    if let Some(options) = values.get("lifecycleCheckOptions") {
        let options = normalize_lifecycle_options(options)?;
        values.insert("lifecycleCheckOptions".to_string(), options);
    }
    if let Some(name) = values.get("lifecycleProjectName") {
        let name = words_in(Some(name)).to_string();
        if js::length(&name) > MAX_CREDENTIAL_FIELD_LENGTH {
            return Err(refuse("That project's name is too long to be one."));
        }
        if ["admin", "service"].contains(&name.to_lowercase().as_str()) {
            return Err(refuse(format!(
                "Project {name} is the cloud's own. The lifecycle check only runs in a project it has to itself: create one with its own quota."
            )));
        }
        let name = Some(name).filter(|name| !name.is_empty());
        values.insert(
            "lifecycleProjectName".to_string(),
            name.map_or(Value::Null, Value::String),
        );
    }
    Ok(())
}

/// The credential a write with a secret gives, and every column that names it: only one kind is
/// ever saved, so the other's columns are cleared.
fn write_credential(values: &mut PgRow, saved: &PgRow, secret: &str) -> Result<(), DbError> {
    let credential = read_credential(
        CredentialNames::of_checks(values),
        CredentialNames::of_checks(saved),
        secret,
    )?;
    let mut write = |column: &str, value: Option<String>| {
        values.insert(column.to_string(), value.map_or(Value::Null, Value::String));
    };
    write("credentialKind", Some(credential.kind().to_string()));
    let (id, username, user_domain, project, project_domain) = match credential {
        Credential::Application { id, .. } => (Some(id), None, None, None, None),
        Credential::Password {
            username,
            user_domain_name,
            project_name,
            project_domain_name,
            ..
        } => (
            None,
            Some(username),
            Some(user_domain_name),
            Some(project_name),
            Some(project_domain_name),
        ),
    };
    write("applicationCredentialId", id);
    write("keystoneUsername", username);
    write("userDomainName", user_domain);
    write("credentialProjectName", project);
    write("credentialProjectDomainName", project_domain);
    Ok(())
}

/// What `row` holds in `column`. An empty text, list or object is nothing, as null is.
fn held<'a>(row: &'a PgRow, column: &str) -> Option<&'a Value> {
    row.get(column).filter(|value| match value {
        Value::Null => false,
        Value::String(text) => !js::trim(text).is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
        Value::Bool(_) | Value::Number(_) => true,
    })
}

/// `OpenStackCheckWriteDecision`: what a write leaves for the server to write once it is saved.
#[derive(Debug, Clone, Default)]
struct Decision {
    server: Vec<(&'static str, ServerValue)>,
    /// What a feed line says of the write. Empty when nobody would want to know.
    changes: Vec<&'static str>,
    /// What the checks report on changed, so an older report no longer speaks for them. A form
    /// sends all of its fields, and how often a check runs changes nothing of what it finds.
    is_settings_changed: bool,
    /// The probe that runs the checks from now on.
    probe: Option<String>,
}

/// `prepareOpenStackCheckWrite`: one write of a check, against the row it changes (empty for a
/// new one) and the cloud it is of, checked and normalized in place.
fn prepare_write(
    values: &mut PgRow,
    saved: &PgRow,
    cloud: &PgRow,
    now: DateTime<Utc>,
) -> Result<Decision, DbError> {
    let mut decision = Decision::default();
    let Decision {
        server, changes, ..
    } = &mut decision;
    normalize_settings(values)?;

    // An empty secret in an update is "keep the saved one" - the form sends its empty field - and
    // never "clear it".
    let secret = text(values, "credentialSecret")
        .filter(|secret| !secret.is_empty())
        .map(str::to_string);
    if secret.is_none() {
        values.remove("credentialSecret");
    }
    let is_set = |values: &PgRow, column: &str| match values.get(column) {
        Some(value) => value == &Value::Bool(true),
        None => is_true(saved, column),
    };
    if let Some(secret) = &secret {
        write_credential(values, saved, secret)?;
        server.push(("isCredentialSet", ServerValue::Bool(true)));
        server.push(("credentialsUpdatedAt", ServerValue::At(now)));
        // A new credential can be for another project, and that has to be verified again.
        server.push(("pinnedLifecycleProjectId", ServerValue::Null));
        changes.push("the credential was changed");
    } else {
        // A saved one is read as its kind says.
        let kind = is_true(saved, "isCredentialSet").then_some(&"credentialKind");
        let mut names = CREDENTIAL_NAME_COLUMNS.iter().chain(kind);
        if names.any(|column| {
            values
                .get(*column)
                .is_some_and(|name| words_in(Some(name)) != words_in(saved.get(*column)))
        }) {
            return Err(refuse(SECRET_AGAIN_MESSAGE));
        }
    }

    let mut merged = saved.clone();
    merged.extend(values.clone());
    let connection = Connection::of(&merged, cloud);
    let is_secret_saved = secret.is_some() || is_true(saved, "isCredentialSet");
    if secret.is_some() {
        server.push(("credentialBinding", ServerValue::Json(connection.binding())));
    } else if is_true(saved, "isCredentialSet") {
        if let Some(refusal) = connection.binding_refusal(saved.get("credentialBinding")) {
            return Err(refuse(refusal));
        }
    }

    // The API checks are what carries the lifecycle check's series, so turning it on turns them
    // on, and turning them off turns it off.
    if values.get("isLifecycleCheckEnabled") == Some(&Value::Bool(true)) {
        values.insert("isApiCheckEnabled".to_string(), json!(true));
    }
    if values.get("isApiCheckEnabled") == Some(&Value::Bool(false))
        && is_set(values, "isLifecycleCheckEnabled")
    {
        values.insert("isLifecycleCheckEnabled".to_string(), json!(false));
    }
    let was_api_on = is_true(saved, "isApiCheckEnabled");
    let was_lifecycle_on = is_true(saved, "isLifecycleCheckEnabled");
    let is_api_on = is_set(values, "isApiCheckEnabled");
    let is_lifecycle_on = is_set(values, "isLifecycleCheckEnabled");

    if is_api_on {
        if connection.auth_url.is_none() {
            return Err(refuse("Give these checks Keystone's address and a credential: this cloud's agent has them, and no probe does."));
        }
        if connection.probe.is_none() {
            return Err(refuse("Pick a probe to run these checks, outside the cloud. A check inside a failed cloud says nothing."));
        }
        if !(is_secret_saved || connection.is_clouds_own && is_true(cloud, "isCredentialSet")) {
            return Err(refuse(
                "Give these checks a credential: this cloud has no saved one a probe can use.",
            ));
        }
    }
    if is_lifecycle_on {
        if !is_secret_saved {
            return Err(refuse("Give the lifecycle check a credential of its own, on a project it has to itself. It writes, so it never uses the one that collects this cloud."));
        }
        if js::is_falsy(merged.get("lifecycleProjectName")) {
            return Err(refuse("Say which project the lifecycle check has to itself. A credential on any other is refused before anything is written."));
        }
    }
    if values
        .get("lifecycleProjectName")
        .is_some_and(|name| words_in(Some(name)) != words_in(saved.get("lifecycleProjectName")))
    {
        server.push(("pinnedLifecycleProjectId", ServerValue::Null));
    }
    if is_api_on && !was_api_on {
        server.push((NEXT_API_CHECK, ServerValue::At(now)));
        changes.push("API checks were turned on");
    }
    if !is_api_on && was_api_on {
        changes.push("API checks were turned off");
    }
    if is_lifecycle_on && !was_lifecycle_on {
        server.push((NEXT_LIFECYCLE_CHECK, ServerValue::At(now)));
        server.push(("isSweepPending", ServerValue::Bool(false)));
        changes.push("the lifecycle check was turned on");
    }
    if !is_lifecycle_on && was_lifecycle_on {
        changes.push("the lifecycle check was turned off");
    }

    // Turned off with runs behind it: anything a dead run left is still there, and only this
    // check's credential can reach it, so that is kept until a sweep finds nothing named for it.
    let has_run = !js::is_falsy(saved.get("lastLifecycleCheckAt"));
    let is_sweep_pending =
        !is_lifecycle_on && (is_true(saved, "isSweepPending") || was_lifecycle_on && has_run);
    if was_lifecycle_on && is_sweep_pending {
        server.push(("isSweepPending", ServerValue::Bool(true)));
        server.push((NEXT_LIFECYCLE_CHECK, ServerValue::At(now)));
    }

    // A run someone asked for runs next, if it can run at all.
    if values.contains_key(RUN_REQUESTED) {
        if !is_lifecycle_on {
            return Err(refuse("Turn the lifecycle check on to run it."));
        }
        values.insert(
            RUN_REQUESTED.to_string(),
            json!(now.to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        server.push((NEXT_LIFECYCLE_CHECK, ServerValue::At(now)));
    }

    match values.get("osProfilerKey") {
        Some(Value::Null) if is_true(saved, "isOsProfilerKeySet") => {
            server.push(("isOsProfilerKeySet", ServerValue::Bool(false)));
            changes.push("the OSProfiler key was removed");
        }
        Some(Value::String(key)) if !js::trim(key).is_empty() => {
            if js::length(key) > MAX_SECRET_LENGTH {
                return Err(refuse("That key is too long to be one."));
            }
            server.push(("isOsProfilerKeySet", ServerValue::Bool(true)));
            changes.push("the OSProfiler key was changed");
        }
        _ => {
            values.remove("osProfilerKey");
        }
    }

    // With no check left that needs it, a secret is only something to lose. Asked for again if
    // anyone turns one back on. The key is the lifecycle check's alone. Its credential serves the
    // API checks too, and is kept for them where they cannot go on with the cloud's.
    if !is_lifecycle_on && !is_sweep_pending {
        let is_none_on = !is_api_on && is_secret_saved;
        if is_none_on || was_lifecycle_on {
            values.insert("osProfilerKey".to_string(), Value::Null);
            server.push(("isOsProfilerKeySet", ServerValue::Bool(false)));
        }
        let is_replaced = secret.is_none() && connection.takes_credential_of(cloud);
        if is_none_on || was_lifecycle_on && is_replaced {
            values.insert("credentialSecret".to_string(), Value::Null);
            server.push(("isCredentialSet", ServerValue::Bool(false)));
            server.push(("credentialBinding", ServerValue::Null));
            server.push(("pinnedLifecycleProjectId", ServerValue::Null));
        }
    }
    server.push(("checkError", ServerValue::Null));
    decision.is_settings_changed = !decision.changes.is_empty()
        || REPORTED_ON.iter().any(|column| {
            values.contains_key(*column) && held(values, column) != held(saved, column)
        });
    decision.probe = connection.probe;
    Ok(decision)
}

/// What is kept of the runs where the lifecycle check runs every `minutes` from now on, in the
/// SQL of that write. A verdict counts for two and a half intervals. So that the last one counts
/// until the run that is next now has had its time, it counts as one that came a new interval
/// before that run is due. One that was too old to count stays so.
fn records_from_now_on(minutes: i64) -> String {
    let next = planned_anew(NEXT_LIFECYCLE_CHECK, LIFECYCLE_INTERVAL, minutes);
    format!(
        r#"COALESCE((
             SELECT jsonb_object_agg(region, CASE
                 WHEN GREATEST((found #>> '{{lastVerdict,finishedAt}}')::timestamptz,
                               (found ->> 'countsFrom')::timestamptz)
                      >= now() - "{LIFECYCLE_INTERVAL}" * interval '150 seconds'
                 THEN found || jsonb_build_object('countsFrom', date_trunc('milliseconds',
                      GREATEST({next}, now()) - make_interval(mins => {minutes})))
                 ELSE found END)
             FROM jsonb_each("lifecycleRecords") AS known(region, found)), "lifecycleRecords")"#
    )
}

/// What a write's before-hook hands its success hook.
#[derive(Debug, Clone)]
struct Change {
    decision: Decision,
    cloud: Uuid,
    project: String,
}

/// `readCloudFacts`: the cloud a check is of, one of `project`'s.
async fn read_cloud(ctx: HookContext<'_>, cloud: &str, project: &str) -> Result<PgRow, DbError> {
    let query = json!({ "_id": cloud, "projectId": project });
    read_one(ctx, "OpenStackCloud", query, CLOUD_COLUMNS)
        .await?
        .ok_or_else(|| refuse("OpenStack cloud not found."))
}

/// `decide`: the rules, for a write of the checks of `cloud`.
async fn decide(
    ctx: HookContext<'_>,
    values: &mut PgRow,
    saved: &PgRow,
    (cloud, project): (String, String),
) -> Result<Change, DbError> {
    if let Some(probe) = relation_id::read_into_id_column(values, PROBE_KEYS, "Probe")? {
        // In the form in which the saved one is read.
        values.insert("probeId".to_string(), Value::String(probe));
    }
    let facts = read_cloud(ctx, &cloud, &project).await?;
    let decision = prepare_write(values, saved, &facts, Utc::now())?;
    let cloud = uuid_in(&facts, "_id").ok_or_else(|| refuse("OpenStack cloud not found."))?;
    Ok(Change {
        decision,
        cloud,
        project,
    })
}

/// `afterWrite`: what only the server writes, then the word to the probe, for which a check can be
/// due now, and the feed line. Neither of these two fails a write: the checks are set either way.
async fn after_write(
    ctx: HookContext<'_>,
    cache: Option<&Arc<dyn CacheBackend>>,
    check: Uuid,
    change: Change,
    user: Option<String>,
) -> Result<(), DbError> {
    let Decision {
        server,
        changes,
        is_settings_changed,
        probe,
    } = change.decision;
    write_server_columns(
        ctx,
        "OpenStackCloudCheck",
        check,
        last_of_each(server),
        is_settings_changed.then_some("settingsVersion"),
    )
    .await?;
    wake(cache, probe, feature::OPENSTACK_CHECKS).await;
    if changes.is_empty() {
        return Ok(());
    }
    let lines: Vec<MarkdownArg<'_>> = changes.iter().map(|line| MarkdownArg::Text(line)).collect();
    let lines = FeedMarkdown::join(&lines, "; ");
    let is_something_off = changes.iter().any(|line| line.ends_with("off"));
    record_in_feed(
        ctx,
        CLOUD_FEED,
        UPDATED_EVENT,
        change.cloud,
        Some(change.project),
        (
            if is_something_off { GRAY_500 } else { BLUE_500 },
            FeedMarkdown::template(
                &["**Checks from outside changed:** ", "."],
                &[MarkdownArg::Markdown(&lines)],
            )
            .into_string(),
        ),
        user,
    )
    .await;
    Ok(())
}

/// Each column once, with the last value decided for it, as a JavaScript object keeps it.
fn last_of_each(values: Vec<(&'static str, ServerValue)>) -> Vec<(&'static str, ServerValue)> {
    let mut kept: Vec<(&'static str, ServerValue)> = Vec::new();
    for (column, value) in values {
        match kept.iter_mut().find(|(name, _)| *name == column) {
            Some((_, held)) => *held = value,
            None => kept.push((column, value)),
        }
    }
    kept
}

/// The hooks of `OpenStackCloudCheck`.
#[derive(Clone, Default)]
pub struct OpenStackCloudCheckHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for OpenStackCloudCheckHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenStackCloudCheckHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl OpenStackCloudCheckHooks {
    /// The hooks, waking probes through `cache` (the server's Valkey) when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ModelHooks for OpenStackCloudCheckHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project = project_of(&create_by.data, &create_by.props);
        let cloud =
            relation_id::read_into_id_column(&mut create_by.data, CLOUD_KEYS, "OpenStack Cloud")?;
        let (Some(project), Some(cloud)) = (project, cloud) else {
            return Err(refuse("Say which OpenStack cloud these checks are of."));
        };
        let query = json!({ "openStackCloudId": cloud, "projectId": project });
        if read_one(ctx, "OpenStackCloudCheck", query, &["_id"])
            .await?
            .is_some()
        {
            return Err(refuse("This OpenStack cloud has its checks already."));
        }
        let change = decide(ctx, &mut create_by.data, &PgRow::new(), (cloud, project)).await?;
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(change),
        ))
    }

    /// What only the server writes of the new checks; the answer never holds a secret.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(check), Some(change)) = (
            uuid_in(&created, "_id"),
            on_create.carry_forward.take::<Change>(),
        ) {
            let user = on_create.create_by.props.user_id.clone();
            after_write(ctx, self.cache.as_ref(), check, change, user).await?;
        }
        for column in ["credentialSecret", "osProfilerKey"] {
            created.remove(column);
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !SETTING_COLUMNS
            .iter()
            .any(|column| update_by.data.contains_key(*column))
        {
            return Ok(OnUpdate::new(update_by));
        }
        let saved = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select_of(SAVED_COLUMNS))
            .await?;
        let saved = match saved.as_slice() {
            [] => return Ok(OnUpdate::new(update_by)),
            [saved] => saved,
            _ => return Err(refuse("Change one cloud's checks at a time.")),
        };
        let (Some(cloud), Some(project)) =
            (id_in(saved, "openStackCloudId"), id_in(saved, "projectId"))
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let change = decide(ctx, &mut update_by.data, saved, (cloud, project)).await?;
        plan_anew(&mut update_by, NEXT_API_CHECK, API_INTERVAL);
        plan_anew(&mut update_by, NEXT_LIFECYCLE_CHECK, LIFECYCLE_INTERVAL);
        let interval = |row: &PgRow| row.get(LIFECYCLE_INTERVAL).and_then(Value::as_i64);
        if let Some(minutes) = interval(&update_by.data).filter(|new| interval(saved) != Some(*new))
        {
            update_by
                .row_write_sql
                .insert("lifecycleRecords".to_string(), records_from_now_on(minutes));
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(change),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let user = on_update.update_by.props.user_id.clone();
        if let (Some(change), [check]) = (on_update.carry_forward.take::<Change>(), updated_ids) {
            after_write(ctx, self.cache.as_ref(), *check, change, user).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    /// A cloud a probe collects, with a credential saved.
    fn collected() -> PgRow {
        row(json!({
            "collectionMethod": "Probe",
            "authUrl": "https://keystone.example.com:5000",
            "trustedCertificateFingerprints": [],
            "collectionProbeId": "P1",
            "isCredentialSet": true,
        }))
    }

    fn written(values: Value, saved: &PgRow, cloud: &PgRow) -> Result<(PgRow, Decision), DbError> {
        let mut values = row(values);
        let decision = prepare_write(&mut values, saved, cloud, Utc::now())?;
        Ok((values, decision))
    }

    fn server_value<'a>(decision: &'a Decision, column: &str) -> Option<&'a ServerValue> {
        decision
            .server
            .iter()
            .rev()
            .find(|(name, _)| *name == column)
            .map(|(_, value)| value)
    }

    #[test]
    fn api_checks_are_one_click_on_a_cloud_a_probe_collects() -> Result<(), DbError> {
        let (_, decision) = written(
            json!({ "isApiCheckEnabled": true }),
            &PgRow::new(),
            &collected(),
        )?;
        assert_eq!(decision.changes, ["API checks were turned on"]);
        assert!(decision.is_settings_changed);
        assert!(matches!(
            server_value(&decision, "nextApiCheckAt"),
            Some(ServerValue::At(_))
        ));

        // One its agent collects has an address and a credential no probe does.
        let agents = row(json!({ "collectionMethod": "Agent" }));
        assert_eq!(
            written(json!({ "isApiCheckEnabled": true }), &PgRow::new(), &agents).err(),
            Some(refuse("Give these checks Keystone's address and a credential: this cloud's agent has them, and no probe does."))
        );
        Ok(())
    }

    /// A report that was on its way as a check was saved is of what it still does.
    #[test]
    fn an_older_report_is_worthless_only_once_the_checks_do_something_else() -> Result<(), DbError>
    {
        let saved = row(json!({
            "credentialKind": "applicationCredential",
            "applicationCredentialId": "id",
            "isCredentialSet": true,
            "credentialBinding": { "endpointKey": "keystone.example.com:5000", "probeId": "p1", "trustedCertificateFingerprints": [] },
            "isOsProfilerKeySet": true,
            "isApiCheckEnabled": true,
            "isLifecycleCheckEnabled": true,
            "lifecycleCheckIntervalInMinutes": 30,
            "lifecycleProjectName": "canary",
            "lifecycleCheckOptions": { "flavor": "m1.tiny" },
        }));
        // Every field that the form has, as it is saved or as nobody filled it in.
        let form = json!({
            "isApiCheckEnabled": true, "isLifecycleCheckEnabled": true, "authUrl": "",
            "probeId": null, "regions": [], "endpointInterface": null,
            "trustedCertificateFingerprints": [], "credentialKind": "applicationCredential",
            "applicationCredentialId": " id ", "keystoneUsername": "", "credentialSecret": "",
            "lifecycleProjectName": " canary ", "osProfilerKey": " ",
            "lifecycleCheckOptions": { "flavor": " m1.tiny ", "image": "" },
        });
        for (change, is_changed) in [
            (json!({}), false),
            (json!({ "apiCheckIntervalInMinutes": 5 }), false),
            (json!({ "lifecycleCheckIntervalInMinutes": 15 }), false),
            (json!({ RUN_REQUESTED: "now" }), false),
            (json!({ "lifecycleProjectName": "nightly" }), true),
            (
                json!({ "lifecycleCheckOptions": { "flavor": "m1.small" } }),
                true,
            ),
            (json!({ "lifecycleCheckOptions": {} }), true),
            (json!({ "regions": ["RegionOne"] }), true),
            (json!({ "endpointInterface": "internal" }), true),
            (json!({ "probeId": "p1" }), true),
            (json!({ "credentialSecret": "another" }), true),
            (json!({ "osProfilerKey": "key" }), true),
            (json!({ "osProfilerKey": null }), true),
            (json!({ "isLifecycleCheckEnabled": false }), true),
        ] {
            let mut write = row(form.clone());
            write.extend(row(change.clone()));
            for write in [Value::Object(write), change] {
                let (_, decision) = written(write.clone(), &saved, &collected())?;
                assert_eq!(decision.is_settings_changed, is_changed, "{write}");
            }
        }
        // A key that was never there is none that is taken away.
        let mut without_key = saved.clone();
        without_key.remove("isOsProfilerKeySet");
        let (_, decision) = written(json!({ "osProfilerKey": null }), &without_key, &collected())?;
        assert_eq!(
            (decision.is_settings_changed, decision.changes.len()),
            (false, 0)
        );
        // The saved secret goes with a credential of its own kind only.
        assert_eq!(
            written(
                json!({ "credentialKind": "password" }),
                &saved,
                &collected()
            )
            .err(),
            Some(refuse(SECRET_AGAIN_MESSAGE))
        );
        Ok(())
    }

    #[test]
    fn the_lifecycle_check_has_a_credential_and_a_project_of_its_own() -> Result<(), DbError> {
        let refusal = |values: Value| written(values, &PgRow::new(), &collected()).err();
        assert_eq!(
            refusal(json!({ "isLifecycleCheckEnabled": true })),
            Some(refuse("Give the lifecycle check a credential of its own, on a project it has to itself. It writes, so it never uses the one that collects this cloud."))
        );
        let credential = json!({ "applicationCredentialId": "id", "credentialSecret": "secret", "isLifecycleCheckEnabled": true });
        assert_eq!(
            refusal(credential.clone()),
            Some(refuse("Say which project the lifecycle check has to itself. A credential on any other is refused before anything is written."))
        );
        assert_eq!(
            refusal(json!({ "lifecycleProjectName": "Admin" })),
            Some(refuse("Project Admin is the cloud's own. The lifecycle check only runs in a project it has to itself: create one with its own quota."))
        );
        let mut whole = row(credential);
        whole.insert("lifecycleProjectName".to_string(), json!(" canary "));
        let (values, decision) = written(Value::Object(whole), &PgRow::new(), &collected())?;
        // It turns the API checks on, which carry its series.
        assert_eq!(values.get("isApiCheckEnabled"), Some(&json!(true)));
        assert_eq!(values.get("lifecycleProjectName"), Some(&json!("canary")));
        assert_eq!(
            server_value(&decision, "credentialBinding"),
            Some(&ServerValue::Json(json!({
                "endpointKey": "keystone.example.com:5000",
                "probeId": "P1",
                "trustedCertificateFingerprints": [],
            })))
        );
        assert_eq!(
            decision.changes,
            [
                "the credential was changed",
                "API checks were turned on",
                "the lifecycle check was turned on"
            ]
        );
        Ok(())
    }

    #[test]
    fn a_secret_is_kept_while_a_dead_run_may_have_left_something() -> Result<(), DbError> {
        let running = row(json!({
            "credentialKind": "applicationCredential",
            "applicationCredentialId": "id",
            "isCredentialSet": true,
            "credentialBinding": { "endpointKey": "keystone.example.com:5000", "probeId": "p1", "trustedCertificateFingerprints": [] },
            "isApiCheckEnabled": true,
            "isLifecycleCheckEnabled": true,
            "lifecycleProjectName": "canary",
            "lastLifecycleCheckAt": "2026-12-01T00:00:00.000Z",
        }));
        let (values, decision) = written(
            json!({ "isApiCheckEnabled": false }),
            &running,
            &collected(),
        )?;
        assert_eq!(values.get("isLifecycleCheckEnabled"), Some(&json!(false)));
        assert_eq!(
            server_value(&decision, "isSweepPending"),
            Some(&ServerValue::Bool(true))
        );
        assert!(!values.contains_key("credentialSecret"));

        // It never ran: nothing is left, and the secret goes with the last check.
        let mut never_ran = running.clone();
        never_ran.remove("lastLifecycleCheckAt");
        let (values, decision) = written(
            json!({ "isApiCheckEnabled": false }),
            &never_ran,
            &collected(),
        )?;
        assert_eq!(values.get("credentialSecret"), Some(&Value::Null));
        assert_eq!(
            server_value(&decision, "isCredentialSet"),
            Some(&ServerValue::Bool(false))
        );

        // Where the credential was entered for moves with the cloud's own address.
        let mut moved = collected();
        moved.insert(
            "authUrl".to_string(),
            json!("https://elsewhere.example.com"),
        );
        assert_eq!(
            written(json!({ "apiCheckIntervalInMinutes": 2 }), &running, &moved).err(),
            Some(refuse("Enter the credential again: a saved credential is only sent to the Keystone it was entered for."))
        );
        Ok(())
    }

    /// The API checks go on with the cloud's credential where they can, and keep the lifecycle
    /// check's where they have no other. Its key is for its runs alone (#18754).
    #[test]
    fn a_lifecycle_check_that_never_ran_leaves_only_what_the_api_checks_need() -> Result<(), DbError>
    {
        let on = row(json!({
            "credentialKind": "applicationCredential",
            "applicationCredentialId": "id",
            "isCredentialSet": true,
            "isOsProfilerKeySet": true,
            "isApiCheckEnabled": true,
            "isLifecycleCheckEnabled": true,
            "lifecycleProjectName": "canary",
        }));
        let turned_off = json!({ "isLifecycleCheckEnabled": false });
        let another = json!({
            "isLifecycleCheckEnabled": false,
            "applicationCredentialId": "reader",
            "credentialSecret": "secret",
        });
        let agents = row(json!({ "collectionMethod": "Agent" }));
        let mut without = collected();
        without.insert("isCredentialSet".to_string(), json!(false));
        let elsewhere = json!({ "authUrl": "https://outside.example.com", "probeId": "P1" });
        let ran = json!({ "lastLifecycleCheckAt": "2026-12-01T00:00:00.000Z" });
        for (case, written_now, more, cloud, is_key_kept, is_credential_kept) in [
            (
                "as the cloud",
                &turned_off,
                json!({}),
                collected(),
                false,
                false,
            ),
            (
                "the cloud's probe",
                &turned_off,
                json!({ "probeId": "P1" }),
                collected(),
                false,
                false,
            ),
            (
                "another probe",
                &turned_off,
                json!({ "probeId": "P2" }),
                collected(),
                false,
                true,
            ),
            (
                "another address",
                &turned_off,
                elsewhere.clone(),
                collected(),
                false,
                true,
            ),
            (
                "an agent's cloud",
                &turned_off,
                elsewhere,
                agents,
                false,
                true,
            ),
            (
                "a cloud without one",
                &turned_off,
                json!({}),
                without,
                false,
                true,
            ),
            (
                "with another one entered",
                &another,
                json!({}),
                collected(),
                false,
                true,
            ),
            (
                "with something left",
                &turned_off,
                ran,
                collected(),
                true,
                true,
            ),
        ] {
            let mut saved = on.clone();
            saved.extend(row(more));
            let binding = Connection::of(&saved, &cloud).binding();
            saved.insert("credentialBinding".to_string(), binding);
            let (values, decision) = written(written_now.clone(), &saved, &cloud)?;
            let forgotten = [
                ("osProfilerKey", "isOsProfilerKeySet", is_key_kept),
                ("credentialSecret", "isCredentialSet", is_credential_kept),
            ];
            for (secret, flag, is_kept) in forgotten {
                let is_forgotten = values.get(secret) == Some(&Value::Null);
                assert_eq!(is_forgotten, !is_kept, "{case}: {secret}");
                let is_unset = server_value(&decision, flag) == Some(&ServerValue::Bool(false));
                assert_eq!(is_unset, !is_kept, "{case}: {flag}");
            }
            assert_eq!(values.get("isApiCheckEnabled"), None, "{case}");
        }
        Ok(())
    }

    #[test]
    fn a_check_runs_with_a_credential_that_was_entered_for_where_it_connects() {
        const MOVED: &str = "Enter the credential again: a saved credential is only sent to the Keystone it was entered for.";
        const GONE: &str = "Give these checks a credential: the one this cloud is collected with is gone, or goes through another probe.";
        const NO_ADDRESS: &str = "Give these checks Keystone's address and a credential: this cloud no longer has a probe that collects it.";
        let run = |kind, check: &Value, of_the_cloud: Value| {
            let mut cloud = collected();
            cloud.extend(row(of_the_cloud));
            let check = row(check.clone());
            let run = CheckRun::of(kind, &check, &cloud)?;
            let connection = json!([
                run.auth_url,
                run.endpoint_interface,
                run.regions,
                run.trusted_certificate_fingerprints,
            ]);
            Ok::<_, &'static str>((run.is_own_credential, connection))
        };
        let clouds = |more: Value| {
            let cloud = json!({ "endpointInterface": "internal", "collectionRegions": ["One"] });
            Value::Object(row(cloud).into_iter().chain(row(more)).collect())
        };
        let at_the_clouds = json!(["https://keystone.example.com:5000", "internal", ["One"], []]);
        let other = ["AB"; 32].join(":");

        // One with a credential of its own, at the cloud's address. What else it has saved of a
        // connection is of an address that it no longer has.
        let own = json!({
            "isCredentialSet": true,
            "credentialBinding": { "endpointKey": "keystone.example.com:5000", "probeId": "p1", "trustedCertificateFingerprints": [] },
            "lifecycleProjectName": "canary",
            "endpointInterface": "admin",
            "regions": ["Two"],
            "trustedCertificateFingerprints": [other],
        });
        for kind in [CheckKind::Api, CheckKind::Lifecycle] {
            let expected = Ok((true, at_the_clouds.clone()));
            assert_eq!(run(kind, &own, clouds(json!({}))), expected);
            for (change, refusal) in [
                (json!({ "authUrl": "https://elsewhere.example.com" }), MOVED),
                (json!({ "collectionProbeId": "P2" }), "Enter the credential again: a saved credential is only sent through the probe it was entered for."),
                (json!({ "trustedCertificateFingerprints": [other] }), "Enter the credential again: a saved credential is only sent to the certificates that were trusted when it was entered."),
                (json!({ "collectionMethod": "Agent" }), NO_ADDRESS),
            ] {
                assert_eq!(run(kind, &own, clouds(change)), Err(refusal));
            }
            let mut unbound = row(own.clone());
            unbound.remove("credentialBinding");
            assert_eq!(
                run(kind, &Value::Object(unbound), clouds(json!({}))),
                Err("Enter the credential again: nothing says where it was entered for.")
            );
        }

        // One without: the cloud's goes where it goes already, and never to a check that writes.
        let without = json!({ "lifecycleProjectName": "canary" });
        assert_eq!(
            run(CheckKind::Api, &without, clouds(json!({}))),
            Ok((false, at_the_clouds))
        );
        for (check, cloud) in [
            (
                json!({ "authUrl": "https://keystone.example.com:5000" }),
                json!({}),
            ),
            (json!({ "probeId": "P2" }), json!({})),
            (json!({}), json!({ "isCredentialSet": false })),
        ] {
            assert_eq!(run(CheckKind::Api, &check, cloud), Err(GONE), "{check}");
        }
        assert_eq!(
            run(CheckKind::Lifecycle, &without, json!({})),
            Err("Give the lifecycle check a credential of its own.")
        );
        let mut no_project = row(own.clone());
        no_project.remove("lifecycleProjectName");
        assert_eq!(
            run(CheckKind::Lifecycle, &Value::Object(no_project), json!({})),
            Err("Say which project the lifecycle check has to itself.")
        );

        // One with an address of its own takes all of its connection from there.
        let mut elsewhere = row(own);
        elsewhere.insert("authUrl".to_string(), json!("https://outside.example.com"));
        elsewhere.insert(
            "credentialBinding".to_string(),
            json!({ "endpointKey": "outside.example.com:443", "probeId": "p1", "trustedCertificateFingerprints": [other] }),
        );
        assert_eq!(
            run(CheckKind::Api, &Value::Object(elsewhere), clouds(json!({}))),
            Ok((
                true,
                json!(["https://outside.example.com", "admin", ["Two"], [other]])
            ))
        );
    }

    #[test]
    fn options_and_intervals_are_ones_the_checks_can_use() {
        assert_eq!(
            normalize_lifecycle_options(&json!({
                "flavor": " m1.tiny ", "image": "", "isVolumeEnabled": true, "isFloatingIpEnabled": "yes", "other": 1
            })),
            Ok(json!({ "flavor": "m1.tiny", "isVolumeEnabled": true, "volumeSizeInGiB": 1 }))
        );
        for (values, refusal) in [
            (
                json!({ "lifecycleCheckOptions": { "isVolumeEnabled": true, "volumeSizeInGiB": 17 } }),
                "The lifecycle check's volume is 1 to 16\u{a0}GiB, in whole GiB.",
            ),
            (
                json!({ "lifecycleCheckOptions": { "image": 5 } }),
                "The lifecycle check's image has to be text.",
            ),
            (
                json!({ "apiCheckIntervalInMinutes": 3 }),
                "Run the API checks every 1, 2, 5 minutes.",
            ),
            (
                json!({ "lifecycleCheckIntervalInMinutes": 10 }),
                "Run the lifecycle check every 15 minutes to every 24 hours, in whole minutes.",
            ),
            (
                json!({ "endpointInterface": "private" }),
                "Check the public, internal or admin endpoints.",
            ),
            (
                json!({ "regions": ["RegionOne", " "] }),
                "Regions are a list of the catalog's region names.",
            ),
            (
                json!({ "trustedCertificateFingerprints": ["nope"] }),
                "That is not a certificate's SHA-256 fingerprint.",
            ),
            (
                json!({ RUN_REQUESTED: "now" }),
                "Turn the lifecycle check on to run it.",
            ),
        ] {
            assert_eq!(
                written(values.clone(), &PgRow::new(), &collected()).err(),
                Some(refuse(refusal)),
                "{values}"
            );
        }
    }
}
