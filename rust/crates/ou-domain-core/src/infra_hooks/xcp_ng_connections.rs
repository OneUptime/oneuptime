//! XCP-ng connections (`XcpNgConnection`, OneUptime issues #10996 and #10999: a Xen Orchestra,
//! or a pool's own XAPI, read by one of the project's probes), as Node's `XcpNgConnectionRules`
//! hold them - a vCenter's probe collection rules (`super::vcenter_connections`), rule for rule:
//!
//! - the address is normalized as that one's, and a connection nobody named is named after it;
//! - a Xen Orchestra connection has its OpenMetrics plugin's secret and may have an API token,
//!   an XAPI connection has a user name and a password, and each takes only its own;
//! - the secrets are write-only and bound to where they were entered for: an update that keeps
//!   them may not change the address or the probe, or trust another certificate, except the very
//!   one the probe found at the saved address. A saved API token that is not entered again when
//!   its binding moves is forgotten, not sent somewhere new.
//!
//! What only the server writes - whether each secret is saved, when the credentials changed, that
//! the probe should read with the new settings now - is written once the write is saved, and the
//! probe is told.
//!
//! That the probe may collect for the project is the check every write of the table gets
//! (`ou_model_hooks::service_references`).

use super::connection_rules::{
    as_text, collect_again, id_in, is_given, is_true, normalize_fingerprint_and_interval,
    plan_collection_anew, presented_fingerprint, project_of, refuse, select_of, text, uuid_in,
    wake, wake_probe_of, write_server_columns, ServerValue, COLLECTION_PROBE_KEYS, NEXT_COLLECTION,
};
use super::xcp_ng_connection_tests::{
    binding, normalize_address, normalize_secrets, rebind_refusal, required_secret_name,
    username_setting, CONNECTION_TYPES, SECRET_COLUMNS, XAPI, XEN_ORCHESTRA,
};
use crate::probe_pending_work::feature;
use async_trait::async_trait;
use chrono::Utc;
use ou_cache::CacheBackend;
use ou_db_pg::relation_id;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy,
};
use ou_model_hooks::js;
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

/// `MIN_` and `MAX_XCP_NG_COLLECTION_INTERVAL_IN_MINUTES`.
const INTERVAL_BOUNDS: (i64, i64) = (1, 60);
// A no-break space: the figure and its unit stay on one line.
const INTERVAL_MESSAGE: &str = "Collect every 1 to 60\u{a0}minutes, in whole minutes.";

const PROBE_MESSAGE: &str = "Pick the probe that reads this connection: one in a network that reaches it on its HTTPS port.";
const PROJECT_MISSING_MESSAGE: &str = "The connection's project is missing.";

/// `XCP_NG_CONNECTION_SETTING_COLUMNS`: what a person sets to set up a connection.
const SETTING_COLUMNS: &[&str] = &[
    "connectionType",
    "address",
    "openMetricsSecret",
    "apiToken",
    "username",
    "password",
    "collectionProbeId",
    "collectionProbe",
    "trustedCertificateFingerprint",
    "collectionIntervalInMinutes",
];

/// `XCP_NG_CONNECTION_SAVED_SELECT`: what an update is checked against.
const SAVED_COLUMNS: &[&str] = &[
    "_id",
    "projectId",
    "connectionType",
    "address",
    "username",
    "isOpenMetricsSecretSet",
    "isApiTokenSet",
    "isPasswordSet",
    "collectionProbeId",
    "trustedCertificateFingerprint",
    "presentedCertificate",
];

/// `XcpNgConnectionChange`: what a write decided for one connection, to do once it is saved.
#[derive(Debug, Clone, Default)]
struct Change {
    connection: Option<Uuid>,
    /// The settings changed in a way the probe must try again.
    is_connection_changed: bool,
    /// A secret, the token or the account changed.
    is_credential_changed: bool,
    /// Whether each secret is saved now; `None` when the write left it alone.
    is_open_metrics_secret_set: Option<bool>,
    is_api_token_set: Option<bool>,
    is_password_set: Option<bool>,
    /// The address moved: what was learned of the old one is forgotten.
    is_address_changed: bool,
}

fn is_connection_write(data: &PgRow) -> bool {
    SETTING_COLUMNS
        .iter()
        .any(|column| data.contains_key(*column))
}

fn type_in(row: &PgRow) -> Option<&'static str> {
    let named = text(row, "connectionType");
    CONNECTION_TYPES
        .iter()
        .find(|kind| Some(**kind) == named)
        .copied()
}

/// What an address missing from a connection of this type is told.
fn address_missing(connection_type: &str) -> DbError {
    refuse(
        normalize_address("", connection_type)
            .err()
            .unwrap_or("Enter the address."),
    )
}

/// `normalizeOptionalSettings`: what the write sets of the address, the account, the secrets, the
/// fingerprint and the interval, normalized; settings it leaves out are left alone.
fn normalize_settings(data: &mut PgRow, connection_type: &str) -> Result<(), DbError> {
    if let Some(address) = data.get("address").filter(|value| !value.is_null()) {
        let address = normalize_address(&as_text(address), connection_type).map_err(refuse)?;
        data.insert("address".to_string(), Value::String(address.url));
    }
    if let Some(username) = data.get("username").filter(|value| !value.is_null()) {
        let username = username_setting(&as_text(username))?;
        data.insert("username".to_string(), username);
    }
    normalize_secrets(data)?;
    normalize_fingerprint_and_interval(data, INTERVAL_BOUNDS, INTERVAL_MESSAGE)?;
    Ok(())
}

/// `requireSecrets`: a Xen Orchestra connection needs the plugin's secret - a new one, or the one
/// saved - and takes no XAPI account; an XAPI connection needs a user name and a password and
/// takes none of Xen Orchestra's secrets.
fn require_secrets(
    data: &PgRow,
    connection_type: &str,
    has_saved_required_secret: bool,
    has_saved_username: bool,
) -> Result<(), DbError> {
    if connection_type == XEN_ORCHESTRA {
        if is_given(data.get("password")) || is_given(data.get("username")) {
            return Err(refuse("A Xen Orchestra connection takes no XAPI account: leave the user name and password out."));
        }
        if !is_given(data.get("openMetricsSecret")) && !has_saved_required_secret {
            return Err(refuse("Enter the OpenMetrics plugin's secret, from Settings, then Plugins, then openmetrics in Xen Orchestra."));
        }
        return Ok(());
    }
    if is_given(data.get("openMetricsSecret")) || is_given(data.get("apiToken")) {
        return Err(refuse("An XAPI connection takes no Xen Orchestra secret: leave the OpenMetrics secret and the API token out."));
    }
    if js::is_falsy(data.get("username")) && !has_saved_username {
        return Err(refuse(
            "Enter the XAPI user name: root, or an Active Directory user with the read-only role.",
        ));
    }
    if !is_given(data.get("password")) && !has_saved_required_secret {
        return Err(refuse("Enter the XAPI password."));
    }
    Ok(())
}

/// `prepareCreate`: a new connection checked and normalized in place, and what to do once it is
/// saved.
fn prepare_create(create_by: &mut CreateBy) -> Result<Change, DbError> {
    let project = project_of(&create_by.data, &create_by.props);
    let data = &mut create_by.data;
    let connection_type = type_in(data).ok_or_else(|| {
        refuse(format!(
            "Say what the connection reads: connectionType is one of {}.",
            CONNECTION_TYPES.join(", ")
        ))
    })?;
    normalize_settings(data, connection_type)?;
    if js::is_falsy(data.get("address")) {
        return Err(address_missing(connection_type));
    }
    require_secrets(data, connection_type, false, false)?;
    if project.is_none() {
        return Err(refuse(PROJECT_MISSING_MESSAGE));
    }
    relation_id::read_into_id_column(data, COLLECTION_PROBE_KEYS, "Collection Probe")?
        .ok_or_else(|| refuse(PROBE_MESSAGE))?;
    // A connection nobody named is named after its address.
    if text(data, "name").is_none_or(|name| js::trim(name).is_empty()) {
        let host = text(data, "address")
            .and_then(|address| normalize_address(address, connection_type).ok())
            .map(|address| address.host);
        data.insert("name".to_string(), host.map_or(Value::Null, Value::String));
    }
    let is_xen_orchestra = connection_type == XEN_ORCHESTRA;
    Ok(Change {
        connection: None,
        is_connection_changed: true,
        is_credential_changed: true,
        is_open_metrics_secret_set: Some(
            is_xen_orchestra && is_given(data.get("openMetricsSecret")),
        ),
        is_api_token_set: Some(is_xen_orchestra && is_given(data.get("apiToken"))),
        is_password_set: Some(!is_xen_orchestra && is_given(data.get("password"))),
        is_address_changed: true,
    })
}

/// `prepareUpdate`, against the saved row the update writes: checked and normalized in place, and
/// what to do once it is saved.
fn prepare_update(update_by: &mut UpdateBy, saved: &PgRow) -> Result<Change, DbError> {
    let project = id_in(saved, "projectId").or_else(|| update_by.props.normalized_tenant_id());
    let update = &mut update_by.data;
    let connection_type = type_in(saved).unwrap_or(XEN_ORCHESTRA);
    if update
        .get("connectionType")
        .is_some_and(|named| named.as_str() != Some(connection_type))
    {
        return Err(refuse("A connection reads what it was made for. To read the pools another way, connect them again and remove this connection."));
    }
    update.remove("connectionType");
    normalize_settings(update, connection_type)?;

    // An empty secret in an update is "keep the saved one" - the edit form sends its empty field -
    // never "clear it". Only the API token, which a connection may go without, is cleared, by
    // sending null.
    let is_open_metrics_secret_given = is_given(update.get("openMetricsSecret"));
    let is_api_token_given = is_given(update.get("apiToken"));
    let is_api_token_cleared = update.get("apiToken") == Some(&Value::Null);
    let is_password_given = is_given(update.get("password"));
    for (column, is_kept) in [
        ("openMetricsSecret", !is_open_metrics_secret_given),
        ("password", !is_password_given),
        ("apiToken", !is_api_token_given && !is_api_token_cleared),
    ] {
        if is_kept {
            update.remove(column);
        }
    }
    if project.is_none() {
        return Err(refuse(PROJECT_MISSING_MESSAGE));
    }

    // The connection as it will be once the update is saved.
    let mut next = PgRow::new();
    for column in ["address", "username", "trustedCertificateFingerprint"] {
        if let Some(value) = update.get(column).or_else(|| saved.get(column)) {
            next.insert(column.to_string(), value.clone());
        }
    }
    for column in SECRET_COLUMNS {
        if let Some(secret) = update.get(*column).filter(|secret| is_given(Some(secret))) {
            next.insert((*column).to_string(), secret.clone());
        }
    }
    if js::is_falsy(next.get("address")) {
        return Err(address_missing(connection_type));
    }
    let required_secret_flag = if connection_type == XAPI {
        "isPasswordSet"
    } else {
        "isOpenMetricsSecretSet"
    };
    require_secrets(
        &next,
        connection_type,
        is_true(saved, required_secret_flag),
        is_given(saved.get("username")),
    )?;
    let saved_probe = id_in(saved, "collectionProbeId");
    let next_probe = if relation_id::is_present(update, COLLECTION_PROBE_KEYS) {
        relation_id::read_into_id_column(update, COLLECTION_PROBE_KEYS, "Collection Probe")?
    } else {
        saved_probe.clone()
    }
    .ok_or_else(|| refuse(PROBE_MESSAGE))?;

    let saved_binding = binding(
        text(saved, "address"),
        connection_type,
        saved_probe.as_deref(),
        text(saved, "trustedCertificateFingerprint"),
    );
    let next_binding = binding(
        text(&next, "address"),
        connection_type,
        Some(&next_probe),
        text(&next, "trustedCertificateFingerprint"),
    );
    let is_required_secret_given = if connection_type == XAPI {
        is_password_given
    } else {
        is_open_metrics_secret_given
    };
    let refusal = rebind_refusal(
        &saved_binding,
        &next_binding,
        presented_fingerprint(saved),
        required_secret_name(connection_type),
    );
    if let Some(refusal) = refusal.as_ref().filter(|_| !is_required_secret_given) {
        return Err(refuse(refusal.as_str()));
    }
    // `isBindingKept`: the very same binding, or one that trusts what the probe found there.
    // Trusting no certificate of its own any more is another binding: stricter, so the required
    // secret stays, but an API token is forgotten.
    let is_binding_kept =
        saved_binding == next_binding || (refusal.is_none() && next_binding.fingerprint.is_some());

    let mut change = Change {
        connection: uuid_in(saved, "_id"),
        is_open_metrics_secret_set: is_open_metrics_secret_given.then_some(true),
        is_api_token_set: if is_api_token_given {
            Some(true)
        } else {
            is_api_token_cleared.then_some(false)
        },
        is_password_set: is_password_given.then_some(true),
        is_address_changed: saved_binding.endpoint_key != next_binding.endpoint_key,
        ..Change::default()
    };
    // A saved API token goes only where it was entered for: a binding that moves forgets it,
    // unless it was entered again.
    if !is_binding_kept && is_true(saved, "isApiTokenSet") && change.is_api_token_set.is_none() {
        update.insert("apiToken".to_string(), Value::Null);
        change.is_api_token_set = Some(false);
    }
    let is_username_changed = update.get("username").is_some_and(|username| {
        Some(username).filter(|username| !js::is_falsy(Some(username)))
            != saved
                .get("username")
                .filter(|username| !js::is_falsy(Some(username)))
    });
    change.is_credential_changed = is_open_metrics_secret_given
        || is_password_given
        || is_username_changed
        || change.is_api_token_set.is_some();
    change.is_connection_changed = saved_binding != next_binding || change.is_credential_changed;
    Ok(change)
}

/// `afterWrite`: once the write is saved, the columns only the server writes, as OneUptime - the
/// person's own write already went through their permission checks.
async fn after_write(ctx: HookContext<'_>, change: &Change) -> Result<(), DbError> {
    let Some(connection) = change.connection else {
        return Ok(());
    };
    let now = Utc::now();
    let mut values = Vec::new();
    if let Some(is_set) = change.is_open_metrics_secret_set {
        values.push(("isOpenMetricsSecretSet", ServerValue::Bool(is_set)));
    }
    if let Some(is_set) = change.is_api_token_set {
        values.push(("isApiTokenSet", ServerValue::Bool(is_set)));
        // A new token's expiry, or none's, is read again.
        values.push(("apiTokenExpiresAt", ServerValue::Null));
        values.push(("apiTokenExpiryWarnedAt", ServerValue::Null));
    }
    if let Some(is_set) = change.is_password_set {
        values.push(("isPasswordSet", ServerValue::Bool(is_set)));
    }
    if change.is_credential_changed {
        values.push(("credentialsUpdatedAt", ServerValue::At(now)));
    }
    if change.is_address_changed {
        // Another address may be another pool: what was learned of the old one - its hosts and
        // their certificates, its master, where reading its messages stood - is not carried over.
        for column in [
            "xapiPoolId",
            "xapiMasterAddress",
            "xapiPoolHosts",
            "messageWatermark",
            "xapiAccountKind",
        ] {
            values.push((column, ServerValue::Null));
        }
    }
    if change.is_connection_changed {
        values.extend(collect_again(now));
    }
    write_server_columns(
        ctx,
        "XcpNgConnection",
        connection,
        values,
        change
            .is_connection_changed
            .then_some("collectionSettingsVersion"),
    )
    .await
}

/// The hooks of `XcpNgConnection`.
#[derive(Clone, Default)]
pub struct XcpNgConnectionHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for XcpNgConnectionHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XcpNgConnectionHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl XcpNgConnectionHooks {
    /// The hooks, waking probes through `cache` (the server's Valkey) when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ModelHooks for XcpNgConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let change = prepare_create(&mut create_by)?;
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(change),
        ))
    }

    /// The new connection's own columns, then its probe polls for it within seconds (#12300). The
    /// answer never holds a secret: nothing needs one back.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(mut change) = on_create.carry_forward.take::<Change>() {
            change.connection = uuid_in(&created, "_id");
            after_write(ctx, &change).await?;
        }
        wake(
            self.cache.as_ref(),
            id_in(&created, "collectionProbeId"),
            feature::XCP_NG,
        )
        .await;
        for column in SECRET_COLUMNS {
            created.remove(*column);
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !is_connection_write(&update_by.data) {
            return Ok(OnUpdate::new(update_by));
        }
        let saved = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select_of(SAVED_COLUMNS))
            .await?;
        let change = match saved.as_slice() {
            [] => return Ok(OnUpdate::new(update_by)),
            [saved] => prepare_update(&mut update_by, saved)?,
            _ => {
                return Err(refuse(
                    "Change the settings of one XCP-ng connection at a time.",
                ))
            }
        };
        plan_collection_anew(&mut update_by);
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(change),
        ))
    }

    /// The server's own columns of the connection the write changed; one made due at once waits
    /// on the probe that reads it now, which is told within seconds.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(change) = on_update.carry_forward.take::<Change>() else {
            return Ok(());
        };
        let Some(connection) = change.connection.filter(|id| updated_ids.contains(id)) else {
            return Ok(());
        };
        after_write(ctx, &change).await?;
        if change.is_connection_changed
            || on_update
                .update_by
                .row_write_sql
                .contains_key(NEXT_COLLECTION)
        {
            wake_probe_of(
                ctx,
                self.cache.as_ref(),
                connection,
                "collectionProbeId",
                feature::XCP_NG,
            )
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::InteractionProps;
    use serde_json::json;

    fn saved(certificate: Option<&str>) -> PgRow {
        let row = json!({
            "_id": "11111111-1111-4111-8111-111111111111",
            "projectId": "22222222-2222-4222-8222-222222222222",
            "connectionType": XEN_ORCHESTRA,
            "address": "https://xo.example.com",
            "isOpenMetricsSecretSet": true,
            "isApiTokenSet": true,
            "collectionProbeId": "33333333-3333-4333-8333-333333333333",
            "trustedCertificateFingerprint": certificate,
        });
        row.as_object().cloned().unwrap_or_default()
    }

    fn updated(saved: &PgRow, data: Value) -> Result<(PgRow, Change), DbError> {
        let mut update_by = UpdateBy::new(
            PgRow::new(),
            data.as_object().cloned().unwrap_or_default(),
            InteractionProps::root(),
        );
        let change = prepare_update(&mut update_by, saved)?;
        Ok((update_by.data, change))
    }

    /// Going back to certificates an authority signed is stricter, so the required secret stays;
    /// the API token is entered again, as Node's `isBindingKept` has it.
    #[test]
    fn a_token_is_forgotten_when_its_binding_moves() -> Result<(), DbError> {
        let trusted = vec!["AB"; 32].join(":");
        let (data, change) = updated(
            &saved(Some(&trusted)),
            json!({ "trustedCertificateFingerprint": "" }),
        )?;
        assert_eq!(data.get("apiToken"), Some(&Value::Null));
        assert_eq!(change.is_api_token_set, Some(false));
        assert!(change.is_connection_changed && !change.is_address_changed);

        let (data, change) = updated(
            &saved(None),
            json!({ "address": "xo2.example.com", "openMetricsSecret": "new" }),
        )?;
        assert_eq!(data.get("apiToken"), Some(&Value::Null));
        assert!(change.is_address_changed);

        // Entered again, it is saved for where the connection goes now.
        let (data, change) = updated(
            &saved(None),
            json!({ "address": "xo2.example.com", "openMetricsSecret": "new", "apiToken": " t " }),
        )?;
        assert_eq!(data.get("apiToken"), Some(&json!("t")));
        assert_eq!(change.is_api_token_set, Some(true));
        Ok(())
    }

    /// An edit form sends its empty secrets, and the interval, with whatever else changed.
    #[test]
    fn an_empty_secret_keeps_the_saved_one() -> Result<(), DbError> {
        let (data, change) = updated(
            &saved(None),
            json!({ "openMetricsSecret": "", "apiToken": "", "collectionIntervalInMinutes": 5 }),
        )?;
        assert_eq!(
            Value::Object(data),
            json!({ "collectionIntervalInMinutes": 5 })
        );
        assert!(!change.is_connection_changed && !change.is_credential_changed);
        assert_eq!(change.is_api_token_set, None);
        Ok(())
    }

    #[test]
    fn missing_address_is_refused_with_connection_type_message() {
        let err = address_missing(XEN_ORCHESTRA);
        assert!(matches!(err, DbError::BadData(ref msg) if !msg.is_empty()));
        let err_pool = address_missing(XAPI);
        assert!(matches!(err_pool, DbError::BadData(ref msg) if !msg.is_empty()));
    }
}
