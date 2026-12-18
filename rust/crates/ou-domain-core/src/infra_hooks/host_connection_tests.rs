//! "Test connection" for a host a probe will collect (`HostConnectionTest`), as Node's
//! `HostConnectionTestService` checks it: the protocol, address and trusted identity typed, or
//! filled in from the saved host the test names, and the credentials typed or - when none are -
//! those of a saved credential profile; ten tests at a time per project; and the probe woken.
//! The probe is handed a profile's credentials as it takes the test (`ou_ingest::probe_work`), so
//! the test never holds them.
//!
//! That the probe may collect for the project and the host is the project's is the check every
//! write of a test gets (`ou_model_hooks::service_references`).

use super::connection_rules::{
    check_active_tests, id_in, is_given, project_of, read_one, refuse, text, wake,
};
use super::host_collection::{
    check_credentials, identity_setting, is_auth_method, read_host_address, read_profile_for,
    Protocol, PROFILE_KEYS, SECRET_COLUMNS,
};
use crate::probe_pending_work::feature;
use async_trait::async_trait;
use ou_cache::CacheBackend;
use ou_db_pg::relation_id;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgRow};
use ou_model_hooks::js;
use serde_json::{json, Value};
use std::sync::Arc;

/// `MAX_ACTIVE_HOST_CONNECTION_TESTS_PER_PROJECT`.
const MAX_ACTIVE_TESTS_PER_PROJECT: u64 = 10;

const PROBE_KEYS: &[&str] = &["probeId", "probe"];
const HOST_KEYS: &[&str] = &["hostId", "host"];

/// What a test fills in from the saved host it names.
const SAVED_HOST_COLUMNS: &[&str] = &[
    "_id",
    "collectionProtocol",
    "collectionAddress",
    "collectionPort",
    "collectionUseTls",
    "hostCredentialProfileId",
];

/// The hooks of `HostConnectionTest`.
#[derive(Clone, Default)]
pub struct HostConnectionTestHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for HostConnectionTestHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostConnectionTestHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl HostConnectionTestHooks {
    /// The hooks, waking probes through `cache` (the server's Valkey) when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

/// The credentials the test is run with: what the write types, checked as a profile's are, or -
/// when it types no secret - the profile it or its host names.
async fn settle_credentials(
    ctx: HookContext<'_>,
    data: &mut PgRow,
    host: &PgRow,
    project: &str,
    protocol: Protocol,
) -> Result<(), DbError> {
    let profile = relation_id::read_into_id_column(data, PROFILE_KEYS, "host credential profile")?
        .or_else(|| id_in(host, "hostCredentialProfileId"));
    let has_typed_secret = SECRET_COLUMNS
        .iter()
        .any(|secret| is_given(data.get(*secret)));
    if let Some(profile) = profile.filter(|_| !has_typed_secret) {
        let saved = read_profile_for(ctx, &profile, project, protocol).await?;
        relation_id::stamp(data, PROFILE_KEYS, Some(&profile));
        if let Some(method) = saved.get("authMethod").filter(|method| method.is_string()) {
            data.insert("authMethod".to_string(), method.clone());
        }
        return Ok(());
    }
    let method = match data.get("authMethod") {
        method if js::is_falsy(method) => protocol.default_auth_method().to_string(),
        method => method
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    };
    if !is_auth_method(&method) {
        return Err(refuse("Invalid authentication method."));
    }
    data.insert("authMethod".to_string(), json!(method));
    if let Some(username) = text(data, "username").map(|name| js::trim(name).to_string()) {
        data.insert("username".to_string(), json!(username));
    }
    if let Some(domain) = text(data, "winRmDomain").map(|name| js::trim(name).to_string()) {
        if domain.is_empty() {
            data.remove("winRmDomain");
        } else {
            data.insert("winRmDomain".to_string(), json!(domain));
        }
    }
    check_credentials(protocol, &method, data, |_| false)
}

#[async_trait]
impl ModelHooks for HostConnectionTestHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project = project_of(&create_by.data, &create_by.props)
            .ok_or_else(|| refuse("Project ID is required."))?;
        check_active_tests(
            ctx,
            &project,
            MAX_ACTIVE_TESTS_PER_PROJECT,
            "At most 10 host connection tests may run at once per project. Wait for an active test to finish and try again.",
        )
        .await?;
        let data = &mut create_by.data;
        relation_id::read_into_id_column(data, PROBE_KEYS, "probe")?
            .ok_or_else(|| refuse("Pick a probe to run the connection test."))?;
        let host = match relation_id::read_into_id_column(data, HOST_KEYS, "host")? {
            Some(host) => read_one(
                ctx,
                "Host",
                json!({ "_id": host, "projectId": project }),
                SAVED_HOST_COLUMNS,
            )
            .await?
            .ok_or_else(|| refuse("The selected host does not exist."))?,
            None => PgRow::new(),
        };
        // What the test leaves blank is the saved host's.
        let or_hosts = |data: &PgRow, column: &str, theirs: &str| {
            data.get(column)
                .filter(|value| !js::is_falsy(Some(value)))
                .or_else(|| host.get(theirs))
                .cloned()
        };
        let protocol = Protocol::read(or_hosts(data, "protocol", "collectionProtocol").as_ref())
            .ok_or_else(|| refuse("Protocol is required (SSH, WinRM, SNMP, or Redfish)."))?;
        data.insert("protocol".to_string(), json!(protocol.as_str()));
        let set_or_hosts = |data: &PgRow, column: &str, theirs: &str| {
            data.get(column)
                .filter(|value| !value.is_null())
                .or_else(|| host.get(theirs))
                .cloned()
        };
        let typed = or_hosts(data, "address", "collectionAddress");
        let address = read_host_address(
            typed.as_ref().and_then(Value::as_str).unwrap_or_default(),
            protocol,
            set_or_hosts(data, "port", "collectionPort").as_ref(),
            set_or_hosts(data, "useTls", "collectionUseTls").as_ref(),
        )?;
        data.insert("address".to_string(), json!(address.address));
        data.insert("port".to_string(), json!(address.port));
        data.insert("useTls".to_string(), json!(address.use_tls));
        if let Some(identity) = data.get("trustedIdentityFingerprint") {
            let identity = identity_setting(identity)?;
            data.insert("trustedIdentityFingerprint".to_string(), identity);
        }
        settle_credentials(ctx, data, &host, &project, protocol).await?;
        Ok(OnCreate::new(create_by))
    }

    /// A test starts Pending, whoever starts it: written once every permission check is done,
    /// since the status is OneUptime's to write.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let data = &mut on_create.create_by.data;
        data.insert("status".to_string(), json!("Pending"));
        Ok(())
    }

    /// The probe hears of the test within seconds (#12300); the answer never holds a secret.
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        wake(
            self.cache.as_ref(),
            id_in(&created, "probeId"),
            feature::HOST_COLLECTION,
        )
        .await;
        for secret in SECRET_COLUMNS {
            created.remove(*secret);
        }
        Ok(created)
    }
}
