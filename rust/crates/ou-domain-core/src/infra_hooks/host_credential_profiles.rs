//! The credentials probes collect hosts with (`HostCredentialProfile`), as Node's
//! `HostCredentialProfileService` holds them: a named profile for one protocol, with an
//! authentication method the protocol takes and what that method logs in with
//! (`super::host_collection::check_credentials`), its secrets write-only and said to be saved by
//! flags only the server writes. New credentials send the hosts a probe halted on the old ones
//! back to it at once, and a profile hosts still use is not deleted.

use super::connection_rules::{
    id_in, is_given, is_true, refuse, select_of, text, uuid_in, wake, write_server_columns,
    ServerValue,
};
use super::host_collection::{
    check_credentials, collect_host_again, is_auth_method, Protocol, SECRET_COLUMNS,
};
use crate::probe_pending_work::feature;
use async_trait::async_trait;
use chrono::{SecondsFormat, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::{
    find_table, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_model_hooks::js;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// The flag that says each secret of [`SECRET_COLUMNS`] is saved, in their order.
const SECRET_FLAGS: [&str; 6] = [
    "isPasswordSet",
    "isSshPrivateKeySet",
    "isSshPassphraseSet",
    "isSnmpCommunitySet",
    "isSnmpV3AuthKeySet",
    "isSnmpV3PrivKeySet",
];

/// What names a credential beside its secrets.
const NAME_COLUMNS: &[&str] = &[
    "username",
    "winRmDomain",
    "snmpV3SecurityLevel",
    "snmpV3AuthProtocol",
    "snmpV3PrivProtocol",
];

/// `normalizeName`.
fn name_setting(name: Option<&Value>) -> Result<Value, DbError> {
    let name = name.and_then(Value::as_str).map(js::trim).unwrap_or("");
    if name.is_empty() {
        return Err(refuse("Credential profile name is required."));
    }
    Ok(json!(name))
}

/// The user name and domain a write sets, trimmed; a blank domain is none.
fn normalize_account(data: &mut PgRow) {
    if let Some(username) = text(data, "username").map(|name| js::trim(name).to_string()) {
        data.insert("username".to_string(), json!(username));
    }
    if let Some(domain) = text(data, "winRmDomain").map(|name| js::trim(name).to_string()) {
        let domain = Some(domain).filter(|domain| !domain.is_empty());
        data.insert(
            "winRmDomain".to_string(),
            domain.map_or(Value::Null, Value::String),
        );
    }
}

/// The authentication method a write sets, or the one `saved`.
fn auth_method(data: &PgRow, saved: &str) -> Result<String, DbError> {
    let method = match data.get("authMethod") {
        method if js::is_falsy(method) => saved,
        method => method.and_then(Value::as_str).unwrap_or_default(),
    };
    if !is_auth_method(method) {
        return Err(refuse("Invalid authentication method."));
    }
    Ok(method.to_string())
}

/// Whether each secret is saved once the write is: the ones it sets, and the ones it leaves.
fn flags_after(data: &PgRow, saved: &PgRow) -> Vec<(&'static str, bool)> {
    SECRET_COLUMNS
        .iter()
        .zip(SECRET_FLAGS)
        .map(|(secret, flag)| match data.get(*secret) {
            Some(secret) => (flag, is_given(Some(secret))),
            None => (flag, is_true(saved, flag)),
        })
        .collect()
}

/// What an update decided for one profile, to do once it is saved.
#[derive(Debug, Clone)]
struct Change {
    profile: Uuid,
    flags: Vec<(&'static str, bool)>,
}

/// `resumeAuthFailedHostsForProfiles`: the hosts a probe halted because `profile`'s credentials
/// were refused are collected again now, with the new ones, and their probes told.
async fn resume_halted_hosts(
    ctx: HookContext<'_>,
    cache: Option<&Arc<dyn CacheBackend>>,
    profile: Uuid,
) -> Result<(), DbError> {
    let table = find_table("Host")
        .ok_or_else(|| DbError::Database("Host table metadata missing.".to_string()))?;
    let query = json!({
        "hostCredentialProfileId": profile.to_string(),
        "collectionMethod": "Probe",
        "collectionStatus": "AuthFailed",
    });
    let halted = ctx
        .service
        .find_by(
            table,
            query.as_object().cloned().unwrap_or_default(),
            Some(&select_of(&["_id", "collectionProbeId"])),
            None,
            0,
            LIMIT_MAX,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    let mut probes = BTreeSet::new();
    for host in &halted.rows {
        let Some(id) = uuid_in(host, "_id") else {
            continue;
        };
        let version = Some("collectionSettingsVersion");
        write_server_columns(ctx, "Host", id, collect_host_again(), version).await?;
        probes.extend(id_in(host, "collectionProbeId"));
    }
    for probe in probes {
        wake(cache, Some(probe), feature::HOST_COLLECTION).await;
    }
    Ok(())
}

/// The hooks of `HostCredentialProfile`.
#[derive(Clone, Default)]
pub struct HostCredentialProfileHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for HostCredentialProfileHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostCredentialProfileHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl HostCredentialProfileHooks {
    /// The hooks, waking probes through `cache` (the server's Valkey) when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ModelHooks for HostCredentialProfileHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let name = name_setting(data.get("name"))?;
        data.insert("name".to_string(), name);
        let protocol = Protocol::read(data.get("protocol"))
            .ok_or_else(|| refuse("Protocol is required (SSH, WinRM, SNMP, or Redfish)."))?;
        let method = auth_method(data, protocol.default_auth_method())?;
        normalize_account(data);
        check_credentials(protocol, &method, data, |_| false)?;
        data.insert("authMethod".to_string(), json!(method));
        // Decided from the secrets as sent: by the time the profile is written they are encrypted.
        let flags = flags_after(data, &PgRow::new());
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(flags),
        ))
    }

    /// The flags, once the create is permitted: no caller may write them.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let flags = on_create
            .carry_forward
            .take::<Vec<(&'static str, bool)>>()
            .unwrap_or_default();
        let data = &mut on_create.create_by.data;
        for (flag, is_set) in flags {
            data.insert(flag.to_string(), json!(is_set));
        }
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        data.insert("credentialsUpdatedAt".to_string(), json!(now));
        Ok(())
    }

    /// The answer never holds a secret: they are write-only.
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        for secret in SECRET_COLUMNS {
            created.remove(*secret);
        }
        Ok(created)
    }

    /// An update of more than the profile's name and description is checked against each profile
    /// it writes, as each will be once it is saved.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        if data.contains_key("name") {
            let name = name_setting(data.get("name"))?;
            data.insert("name".to_string(), name);
        }
        normalize_account(data);
        if data
            .keys()
            .all(|column| ["name", "description"].contains(&column.as_str()))
        {
            return Ok(OnUpdate::new(update_by));
        }
        let mut columns = vec!["_id", "protocol", "authMethod"];
        columns.extend_from_slice(NAME_COLUMNS);
        columns.extend_from_slice(&SECRET_FLAGS);
        let profiles = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select_of(&columns))
            .await?;
        let data = &update_by.data;
        let mut changes = Vec::new();
        for saved in &profiles {
            let (Some(profile), Some(protocol)) =
                (uuid_in(saved, "_id"), Protocol::read(saved.get("protocol")))
            else {
                continue;
            };
            let method = auth_method(data, text(saved, "authMethod").unwrap_or_default())?;
            let mut next = data.clone();
            for column in NAME_COLUMNS {
                if let Some(value) = saved.get(*column).filter(|_| !data.contains_key(*column)) {
                    next.insert((*column).to_string(), value.clone());
                }
            }
            check_credentials(protocol, &method, &next, |secret| {
                SECRET_COLUMNS
                    .iter()
                    .zip(SECRET_FLAGS)
                    .any(|(column, flag)| *column == secret && is_true(saved, flag))
            })?;
            changes.push(Change {
                profile,
                flags: flags_after(data, saved),
            });
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(changes),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let changes = on_update
            .carry_forward
            .take::<Vec<Change>>()
            .unwrap_or_default();
        for change in changes
            .into_iter()
            .filter(|change| updated_ids.contains(&change.profile))
        {
            let mut values: Vec<(&'static str, ServerValue)> = change
                .flags
                .iter()
                .map(|(flag, is_set)| (*flag, ServerValue::Bool(*is_set)))
                .collect();
            values.push(("credentialsUpdatedAt", ServerValue::At(Utc::now())));
            write_server_columns(ctx, "HostCredentialProfile", change.profile, values, None)
                .await?;
            resume_halted_hosts(ctx, self.cache.as_ref(), change.profile).await?;
        }
        Ok(())
    }

    /// A profile hosts still use is not deleted, so deleting one never silently stops their
    /// collection.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let hosts = find_table("Host")
            .ok_or_else(|| DbError::Database("Host table metadata missing.".to_string()))?;
        let profiles = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select_of(&["_id", "name", "projectId"]),
            )
            .await?;
        for profile in &profiles {
            let (Some(id), Some(project)) = (id_in(profile, "_id"), id_in(profile, "projectId"))
            else {
                continue;
            };
            let query = json!({ "projectId": project, "hostCredentialProfileId": id });
            let count = ctx
                .service
                .count_by(
                    hosts,
                    query.as_object().cloned().unwrap_or_default(),
                    None,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?
                .count;
            if count > 0 {
                let label = text(profile, "name")
                    .filter(|name| !name.is_empty())
                    .map_or_else(
                        || "This credential profile".to_string(),
                        |name| format!("\"{name}\""),
                    );
                let noun = if count == 1 { "host" } else { "hosts" };
                return Err(refuse(format!(
                    "{label} is still used by {count} {noun}. Reassign or switch those {noun} before deleting this credential profile."
                )));
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}
