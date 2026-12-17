//! "Test connection" for an OpenStack cloud (`OpenStackCloudConnectionTest`), as Node's
//! `OpenStackConnectionTestStore` checks it - a vCenter test's rules, for what a cloud is: checked
//! like the connection it is about to become, the credential typed or - for a test of a saved
//! cloud - the saved one, only for the address, probe and certificates it was entered for; a few
//! tests at a time per project; and the probe woken.
//!
//! That the probe may collect for the project and the cloud is the project's is the check every
//! write of a test gets (`ou_model_hooks::service_references`).

use super::connection_rules::{
    id_in, is_given, is_true, presented_fingerprint, project_of, read_one, refuse, text, wake,
};
use super::connection_tests::active_tests;
use super::openstack_settings::{
    is_endpoint_interface, normalize_auth_url, normalize_fingerprints, normalize_regions,
    read_credential, rebind_refusal, saved_credential, Credential, CredentialBinding,
    CredentialNames, CREDENTIAL_REQUIRED_MESSAGE, DEFAULT_ENDPOINT_INTERFACE,
    ENDPOINT_INTERFACE_MESSAGE, PROBE,
};
use crate::probe_pending_work::feature;
use async_trait::async_trait;
use ou_cache::CacheBackend;
use ou_db_pg::relation_id;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgRow};
use serde_json::{json, Value};
use std::sync::Arc;

/// `MAX_ACTIVE_OPENSTACK_CONNECTION_TESTS_PER_PROJECT`.
const MAX_ACTIVE_TESTS_PER_PROJECT: u64 = 5;

const PROBE_KEYS: &[&str] = &["probeId", "probe"];
const CLOUD_KEYS: &[&str] = &["openStackCloudId", "openStackCloud"];

/// What a test reads of the cloud it names, to use its saved credential
/// (`OpenStackSavedCloudForTest`).
const SAVED_COLUMNS: &[&str] = &[
    "_id",
    "collectionMethod",
    "authUrl",
    "credentialKind",
    "applicationCredentialId",
    "keystoneUsername",
    "userDomainName",
    "projectName",
    "projectDomainName",
    "credentialSecret",
    "isCredentialSet",
    "collectionProbeId",
    "trustedCertificateFingerprints",
    "presentedCertificate",
];

/// `useSavedCredential`: a test of a saved cloud may use its saved credential, under the rule an
/// update keeps it by.
fn use_saved_credential(
    saved: &PgRow,
    next: &CredentialBinding,
) -> Result<Credential, DbError> {
    let credential = saved_credential(saved)
        .filter(|_| {
            text(saved, "collectionMethod") == Some(PROBE) && is_true(saved, "isCredentialSet")
        })
        .ok_or_else(|| refuse(CREDENTIAL_REQUIRED_MESSAGE))?;
    let saved_binding = CredentialBinding::new(
        text(saved, "authUrl"),
        id_in(saved, "collectionProbeId").as_deref(),
        saved.get("trustedCertificateFingerprints"),
    );
    match rebind_refusal(&saved_binding, next, presented_fingerprint(saved)) {
        Some(refusal) => Err(refuse(refusal)),
        None => Ok(credential),
    }
}

/// `writeCredential`: the credential the test carries for its probe, and what names it.
fn write_credential(data: &mut PgRow, credential: Credential) {
    let mut write = |column: &str, value: String| {
        data.insert(column.to_string(), Value::String(value));
    };
    write("credentialKind", credential.kind().to_string());
    match credential {
        Credential::Application { id, secret } => {
            write("applicationCredentialId", id);
            write("credentialSecret", secret);
        }
        Credential::Password {
            username,
            password,
            user_domain_name,
            project_name,
            project_domain_name,
        } => {
            write("keystoneUsername", username);
            write("userDomainName", user_domain_name);
            write("projectName", project_name);
            write("projectDomainName", project_domain_name);
            write("credentialSecret", password);
        }
    }
}

/// The hooks of `OpenStackCloudConnectionTest`.
#[derive(Clone, Default)]
pub struct OpenStackCloudConnectionTestHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for OpenStackCloudConnectionTestHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenStackCloudConnectionTestHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl OpenStackCloudConnectionTestHooks {
    /// The hooks, waking probes through `cache` (the server's Valkey) when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ModelHooks for OpenStackCloudConnectionTestHooks {
    /// `prepareCreate`.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project = project_of(&create_by.data, &create_by.props)
            .ok_or_else(|| refuse("The test's project is missing."))?;
        let data = &mut create_by.data;
        let address =
            normalize_auth_url(text(data, "authUrl").unwrap_or_default()).map_err(refuse)?;
        data.insert("authUrl".to_string(), Value::String(address.url.clone()));
        match data.get("endpointInterface") {
            None | Some(Value::Null) => {
                data.insert(
                    "endpointInterface".to_string(),
                    Value::String(DEFAULT_ENDPOINT_INTERFACE.to_string()),
                );
            }
            Some(interface) if !is_endpoint_interface(interface) => {
                return Err(refuse(ENDPOINT_INTERFACE_MESSAGE));
            }
            Some(_) => {}
        }
        let regions = normalize_regions(data.get("collectionRegions"))?;
        data.insert("collectionRegions".to_string(), json!(regions));
        let fingerprints =
            json!(normalize_fingerprints(data.get("trustedCertificateFingerprints"))?);
        data.insert(
            "trustedCertificateFingerprints".to_string(),
            fingerprints.clone(),
        );
        let probe = relation_id::read_into_id_column(data, PROBE_KEYS, "Probe")?.ok_or_else(|| {
            refuse("Pick the probe to test from: one in a network that can reach the cloud's APIs.")
        })?;
        let secret = text(data, "credentialSecret").map(str::to_string);
        let is_secret_given = is_given(data.get("credentialSecret"));
        let cloud = relation_id::read_into_id_column(data, CLOUD_KEYS, "OpenStack Cloud")?;
        // A test that brings its own secret still has to name a cloud of this project, if it
        // names one.
        let saved = match &cloud {
            Some(cloud) => Some(
                read_one(
                    ctx,
                    "OpenStackCloud",
                    json!({ "_id": cloud, "projectId": project }),
                    SAVED_COLUMNS,
                )
                .await?
                .ok_or_else(|| refuse("Cloud not found."))?,
            ),
            None => None,
        };
        let credential = match (secret.filter(|_| is_secret_given), &saved) {
            (Some(secret), saved) => read_credential(
                CredentialNames::of_cloud(data),
                saved
                    .as_ref()
                    .map(CredentialNames::of_cloud)
                    .unwrap_or_default(),
                &secret,
            )?,
            (None, Some(saved)) => {
                let next =
                    CredentialBinding::new(Some(&address.url), Some(&probe), Some(&fingerprints));
                use_saved_credential(saved, &next)?
            }
            (None, None) => return Err(refuse(CREDENTIAL_REQUIRED_MESSAGE)),
        };
        write_credential(data, credential);
        if active_tests(ctx, &project, MAX_ACTIVE_TESTS_PER_PROJECT).await?
            >= MAX_ACTIVE_TESTS_PER_PROJECT
        {
            return Err(refuse(
                "Several connection tests are still running in this project. Wait for them to finish, then test again.",
            ));
        }
        Ok(OnCreate::new(create_by))
    }

    /// The probe hears of the test within seconds (#12300); the answer never holds the secret -
    /// for a test of a saved cloud, the saved one, which whoever may test never typed and may not
    /// read.
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        wake(
            self.cache.as_ref(),
            id_in(&created, "probeId"),
            feature::OPENSTACK_WORK,
        )
        .await;
        created.remove("credentialSecret");
        Ok(created)
    }
}
