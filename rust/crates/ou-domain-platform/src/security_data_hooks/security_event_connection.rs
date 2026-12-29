//! `SecurityEventConnection` model hooks (`SecurityEventConnectionService.ts`): a connection that
//! saves is one the poller can use. Its settings are held to the product's entry in the
//! connector catalog, to the product's own rules and to the addresses the server may reach when
//! it is saved, so a wrong key, a missing credential or an address the server may not call is
//! said to the person filling the form rather than on the next poll. So is a connection to AWS that
//! signs in as this server, where whoever runs it does not let it. An edit's credentials are
//! merged over the stored ones (a value replaces the stored one, `""` or none keeps it, `null`
//! takes it away), and its product is fixed once it is made. A connection that blocks is a
//! destination of the project's blocklist: the blocklist is reconciled at once when one is made,
//! changed or deleted. A Cloudflare connection that blocks addresses, or whose lists and rules
//! OneUptime is still taking away, is not deleted.

use super::common::{id_of, select, settle_case_minimum_severity, text_of};
use super::security_blocklist_jobs::{queue_reconcile, queue_reconciles, ReconcileOptions};
use super::SecurityDataHookDeps;
use crate::security_connections::aws_sign_in::server_identity_refusal;
use crate::security_connections::connection::check_saved_credentials;
use async_trait::async_trait;
use ou_config::EnvSource;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_security::log_parsers::js::js_trim;
use ou_security_connectors::aws_security_hub::signs_in_as_the_server;
use ou_security_connectors::settings::{
    definition_of, merge_secrets, parse_json_object, validate_poll_interval, validate_settings,
};
use ou_security_connectors::transport::GuardedTransport;
use ou_security_connectors::{ConnectorSettings, ConnectorTransport, Provider};
use serde_json::{json, Map, Value};
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// What a connection told to import something other than true or false is told.
pub const ALERTING_ONLY_REFUSED: &str = "Alerting records only must be true or false.";
/// What an update naming a connection's product is told.
pub const PROVIDER_FIXED: &str =
    "The provider of a connection cannot be changed. Create a new connection instead.";
/// What an update of the settings of more than one connection is told.
pub const ONE_CONNECTION_AT_A_TIME: &str =
    "Configuration and credentials can only be updated one connection at a time.";
/// What an update of a connection that is gone is told.
pub const CONNECTION_GONE: &str = "The connection no longer exists.";

/// The setting that lets OneUptime block through a connection (`BLOCK_INDICATORS_KEY`).
const BLOCK_INDICATORS_KEY: &str = "blockIndicators";

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// Whether a connection's settings let OneUptime block through it (`isBlockingTurnedOn`).
fn is_blocking_turned_on(config: Option<&Value>) -> bool {
    config.and_then(|config| config.get(BLOCK_INDICATORS_KEY)) == Some(&Value::Bool(true))
}

/// What a write says of `alertingOnly`: `None` when it says nothing.
fn alerting_only_of(data: &PgRow) -> Result<Option<bool>, DbError> {
    match data.get("alertingOnly") {
        None => Ok(None),
        Some(Value::Bool(alerting_only)) => Ok(Some(*alerting_only)),
        Some(_) => Err(bad_data(ALERTING_ONLY_REFUSED)),
    }
}

/// The id of the one row a write names by its id (`getOneRowIdNamedBy`, then `isValidUUID`).
fn one_row_id(query: &Map<String, Value>) -> Option<Uuid> {
    query
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(js_trim(&id)).ok())
}

/// The server's way out to the products, for the addresses a form names: private networks kept
/// off as Node's `shouldBlockPrivateAddresses` says when a connection is saved
/// (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, or a server that bills its projects).
fn transport_of_the_server(env: &EnvSource) -> Arc<dyn ConnectorTransport> {
    let mut warnings = Vec::new();
    let block_private = env.parse_switch(
        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
        false,
        false,
        &mut warnings,
    ) || env.parse_switch("BILLING_ENABLED", false, true, &mut warnings);
    Arc::new(GuardedTransport::new(block_private, "OneUptime"))
}

// --- Cloudflare blocking, as a connection stores it (`CloudflareBlocking.ts`) ------------------

/// A moment of `value`, as JavaScript's `new Date(text).getTime()` compares two.
fn moment(value: Option<&Value>) -> Option<chrono::DateTime<chrono::Utc>> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .and_then(|text| super::common::date_of(&Value::String(text.to_string())))
}

/// `isLater`: a request after what was done for it, or with nothing done yet.
fn is_later(request: Option<&Value>, fulfilled: Option<&Value>) -> bool {
    let has_text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty())
    };
    if !has_text(request) {
        return false;
    }
    if !has_text(fulfilled) {
        return true;
    }
    match (moment(request), moment(fulfilled)) {
        (Some(request), Some(fulfilled)) => request > fulfilled,
        // An invalid date compares as NaN: never later.
        _ => false,
    }
}

/// `readCloudflareBlockingStatus`: the status as stored, `None` when OneUptime read nothing yet.
fn blocking_status(value: Option<&Value>) -> Option<&Map<String, Value>> {
    let status = value?.as_object()?;
    let checked = status
        .get("checkedAt")
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty());
    (checked && status.get("actions").is_some_and(Value::is_array)).then_some(status)
}

/// Whether a Cloudflare connection blocks addresses, and whether OneUptime is still taking its
/// lists and rules away (`readCloudflareBlockingSettings`, `isCloudflareBlockingRemovalPending`).
fn cloudflare_blocking(row: &PgRow) -> (bool, bool) {
    let settings = row.get("blockingSettings").and_then(Value::as_object);
    let is_enabled =
        settings.and_then(|settings| settings.get("isEnabled")) == Some(&Value::Bool(true));
    // Read as `readText` reads it: trimmed, and none when that leaves nothing.
    let removal_requested = settings
        .and_then(|settings| settings.get("removalRequestedAt"))
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|text| !text.is_empty())
        .map(|text| Value::String(text.to_string()));
    let removal_done =
        blocking_status(row.get("blockingStatus")).and_then(|status| status.get("removalDoneFor"));
    let is_removal_pending = !is_enabled && is_later(removal_requested.as_ref(), removal_done);
    (is_enabled, is_removal_pending)
}

/// The project whose blocklist an update changes, carried to its success.
struct BlocklistChanged {
    project_id: String,
}

/// The projects whose blocklists a delete changes, carried to its success.
struct BlocklistsChanged {
    project_ids: Vec<String>,
}

/// Model hooks for `SecurityEventConnection` (`SecurityEventConnectionService`).
#[derive(Clone)]
pub struct SecurityEventConnectionHooks {
    deps: SecurityDataHookDeps,
    /// The way out a form's addresses are checked against: the server's, made when a connection is
    /// saved, unless a test gives its own.
    transport: Option<Arc<dyn ConnectorTransport>>,
    /// The settings of the server: its environment, read when a connection is saved, unless a test
    /// gives its own.
    env: Option<Arc<EnvSource>>,
}

impl fmt::Debug for SecurityEventConnectionHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecurityEventConnectionHooks")
            .field("deps", &self.deps)
            .finish_non_exhaustive()
    }
}

impl SecurityEventConnectionHooks {
    /// The hooks, reaching `deps`, with the server's way out.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self {
            deps,
            transport: None,
            env: None,
        }
    }

    /// The same, checking addresses against `transport`: a test's.
    #[must_use]
    pub fn with_transport(mut self, transport: Arc<dyn ConnectorTransport>) -> Self {
        self.transport = Some(transport);
        self
    }

    /// The same, on a server set up as `env` says: a test's.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_env(mut self, env: Arc<EnvSource>) -> Self {
        self.env = Some(env);
        self
    }

    /// `validateSettings`: the catalog's shape, the product's own rules, the egress policy, and
    /// whether whoever runs the server lets connections sign in as it.
    async fn validate(&self, settings: ConnectorSettings) -> Result<ConnectorSettings, DbError> {
        let env = match &self.env {
            Some(env) => Arc::clone(env),
            None => Arc::new(EnvSource::from_process_env().unwrap_or_default()),
        };
        let transport = match &self.transport {
            Some(transport) => Arc::clone(transport),
            None => transport_of_the_server(&env),
        };
        let settings = validate_settings(settings, &transport)
            .await
            .map_err(bad_data)?;
        if signs_in_as_the_server(&settings) {
            if let Some(no) = server_identity_refusal(&env, env.is_switch_on("BILLING_ENABLED")) {
                return Err(bad_data(format!("{} {}", no.message, no.remediation)));
            }
        }
        Ok(settings)
    }

    async fn queue_reconciles(&self, project_ids: &[&str]) {
        queue_reconciles(
            self.deps.postgres.as_ref(),
            self.deps.cache.as_deref(),
            project_ids,
            ReconcileOptions::default(),
        )
        .await;
    }
}

#[async_trait]
impl ModelHooks for SecurityEventConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let definition = definition_of(data.get("provider")).map_err(bad_data)?;
        let config = parse_json_object(data.get("config"), "Configuration").map_err(bad_data)?;
        let secrets = parse_json_object(data.get("secrets"), "Credentials").map_err(bad_data)?;
        validate_poll_interval(data.get("pollIntervalInMinutes")).map_err(bad_data)?;
        let alerting_only = alerting_only_of(data)?;
        settle_case_minimum_severity(data)?;
        let settings = self
            .validate(ConnectorSettings {
                provider: definition.provider,
                config,
                secrets,
                alerting_only: alerting_only != Some(false),
                blocking: None,
            })
            .await?;
        data.insert("config".to_string(), Value::Object(settings.config));
        data.insert(
            "secrets".to_string(),
            Value::String(Value::Object(settings.secrets).to_string()),
        );
        data.entry("pollIntervalInMinutes".to_string())
            .or_insert_with(|| json!(definition.default_poll_interval_in_minutes));
        Ok(OnCreate::new(create_by))
    }

    /// A connection that blocks is a new destination of the blocklist: its project is
    /// reconciled at once, not at the sweep.
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let data = &on_create.create_by.data;
        let project_id = id_of(&created, "projectId").or_else(|| id_of(data, "projectId"));
        let config = created
            .get("config")
            .filter(|config| !config.is_null())
            .or_else(|| data.get("config"));
        if let Some(project_id) = project_id.filter(|_| is_blocking_turned_on(config)) {
            queue_reconcile(
                self.deps.postgres.as_ref(),
                self.deps.cache.as_deref(),
                &project_id,
            )
            .await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("provider") {
            return Err(bad_data(PROVIDER_FIXED));
        }
        validate_poll_interval(update_by.data.get("pollIntervalInMinutes")).map_err(bad_data)?;
        let alerting_only = alerting_only_of(&update_by.data)?;
        settle_case_minimum_severity(&mut update_by.data)?;
        let config_written = update_by.data.contains_key("config");
        if !config_written && !update_by.data.contains_key("secrets") {
            return Ok(OnUpdate::new(update_by));
        }
        let id = one_row_id(&update_by.query).ok_or_else(|| bad_data(ONE_CONNECTION_AT_A_TIME))?;
        let current = ctx
            .service
            .find_one_by_id(
                ctx.table,
                id,
                Some(&select(&[
                    "_id",
                    "projectId",
                    "provider",
                    "config",
                    "secrets",
                    "alertingOnly",
                ])),
                &InteractionProps::root(),
            )
            .await?
            .filter(|row| text_of(row, "provider").is_some_and(|provider| !provider.is_empty()))
            .ok_or_else(|| bad_data(CONNECTION_GONE))?;
        let definition = definition_of(current.get("provider")).map_err(bad_data)?;
        let config = parse_json_object(
            if config_written {
                update_by.data.get("config")
            } else {
                current.get("config")
            },
            "Configuration",
        )
        .map_err(bad_data)?;
        let stored = parse_json_object(current.get("secrets"), "Credentials").map_err(bad_data)?;
        let provided =
            parse_json_object(update_by.data.get("secrets"), "Credentials").map_err(bad_data)?;
        let secrets = merge_secrets(definition, &config, &stored, &provided).map_err(bad_data)?;
        let settings = self
            .validate(ConnectorSettings {
                provider: definition.provider,
                config,
                secrets,
                alerting_only: alerting_only
                    .unwrap_or(current.get("alertingOnly") != Some(&Value::Bool(false))),
                blocking: None,
            })
            .await?;
        let was_at = parse_json_object(current.get("config"), "Configuration").map_err(bad_data)?;
        check_saved_credentials(&was_at, &settings, &provided).map_err(bad_data)?;
        // Blocking turned on or off, or its settings changed while it blocks: the blocklist is
        // reconciled once the update is saved.
        let config = Value::Object(settings.config);
        let blocklist_changed =
            is_blocking_turned_on(current.get("config")) || is_blocking_turned_on(Some(&config));
        update_by.data.insert("config".to_string(), config);
        update_by.data.insert(
            "secrets".to_string(),
            Value::String(Value::Object(settings.secrets).to_string()),
        );
        Ok(
            match id_of(&current, "projectId").filter(|_| blocklist_changed) {
                Some(project_id) => OnUpdate::with_carry_forward(
                    update_by,
                    CarryForward::new(BlocklistChanged { project_id }),
                ),
                None => OnUpdate::new(update_by),
            },
        )
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(changed) = on_update.carry_forward.take::<BlocklistChanged>() {
            queue_reconcile(
                self.deps.postgres.as_ref(),
                self.deps.cache.as_deref(),
                &changed.project_id,
            )
            .await;
        }
        Ok(())
    }

    /// A Cloudflare connection that blocks addresses, or whose lists and rules OneUptime is still
    /// taking away, is not deleted: turning blocking off first asks whether to take OneUptime's
    /// lists and rules away from Cloudflare, which takes the connection's token, gone with the
    /// connection. The projects that lose a destination of their blocklist are reconciled once
    /// the delete is done.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select(&[
                    "_id",
                    "projectId",
                    "name",
                    "provider",
                    "config",
                    "blockingSettings",
                    "blockingStatus",
                ]),
            )
            .await?;
        for row in &rows {
            if text_of(row, "provider").and_then(Provider::parse) != Some(Provider::Cloudflare) {
                continue;
            }
            let name = text_of(row, "name").filter(|name| !name.is_empty());
            let (is_enabled, is_removal_pending) = cloudflare_blocking(row);
            if is_enabled {
                return Err(bad_data(format!(
                    "{} blocks addresses at Cloudflare. Turn blocking off first: OneUptime then asks whether to remove its lists and rules from Cloudflare.",
                    name.unwrap_or("This connection")
                )));
            }
            if is_removal_pending {
                return Err(bad_data(format!(
                    "OneUptime is still removing its lists and rules from Cloudflare for {}. Delete it once that is done, in a few minutes.",
                    name.unwrap_or("this connection")
                )));
            }
        }
        let mut project_ids: Vec<String> = Vec::new();
        for row in &rows {
            if let Some(project_id) =
                id_of(row, "projectId").filter(|_| is_blocking_turned_on(row.get("config")))
            {
                if !project_ids.contains(&project_id) {
                    project_ids.push(project_id);
                }
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(BlocklistsChanged { project_ids }),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(changed) = on_delete.carry_forward.take::<BlocklistsChanged>() {
            let project_ids: Vec<&str> = changed.project_ids.iter().map(String::as_str).collect();
            self.queue_reconciles(&project_ids).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocking_is_on_when_the_settings_say_true() {
        assert!(is_blocking_turned_on(Some(
            &json!({ "blockIndicators": true })
        )));
        assert!(!is_blocking_turned_on(Some(&json!(
            "{\"blockIndicators\":true}"
        ))));
        assert!(!is_blocking_turned_on(Some(
            &json!({ "blockIndicators": "true" })
        )));
        assert!(!is_blocking_turned_on(Some(&json!({}))));
        assert!(!is_blocking_turned_on(Some(&Value::Null)));
        assert!(!is_blocking_turned_on(None));
    }

    #[test]
    fn a_removal_is_pending_until_one_is_done_after_it_was_asked_for() {
        let row = |settings: Value, status: Value| {
            PgRow::from_iter([
                ("blockingSettings".to_string(), settings),
                ("blockingStatus".to_string(), status),
            ])
        };
        let asked = json!({ "isEnabled": false, "removalRequestedAt": "2026-12-18T10:00:00.000Z" });
        let status = |done: &str| json!({ "checkedAt": "2026-12-18T10:01:00.000Z", "actions": [], "removalDoneFor": done });
        assert_eq!(
            cloudflare_blocking(&row(asked.clone(), Value::Null)),
            (false, true)
        );
        assert_eq!(
            cloudflare_blocking(&row(asked.clone(), status("2026-12-18T09:00:00.000Z"))),
            (false, true)
        );
        assert_eq!(
            cloudflare_blocking(&row(asked.clone(), status("2026-12-18T10:00:00.000Z"))),
            (false, false)
        );
        // A status OneUptime never wrote whole is none.
        assert_eq!(
            cloudflare_blocking(&row(
                asked,
                json!({ "removalDoneFor": "2026-12-18T11:00:00.000Z" })
            )),
            (false, true)
        );
        assert_eq!(
            cloudflare_blocking(&row(json!({ "isEnabled": true }), Value::Null)),
            (true, false)
        );
        assert_eq!(
            cloudflare_blocking(&row(Value::Null, Value::Null)),
            (false, false)
        );
        // A request of white space only is none; one around white space is read.
        assert_eq!(
            cloudflare_blocking(&row(json!({ "removalRequestedAt": "  " }), Value::Null)),
            (false, false)
        );
        assert_eq!(
            cloudflare_blocking(&row(
                json!({ "removalRequestedAt": " 2026-12-18T10:00:00.000Z " }),
                status("2026-12-18T09:00:00.000Z")
            )),
            (false, true)
        );
    }

    #[test]
    fn alerting_only_is_true_false_or_unsaid() -> Result<(), DbError> {
        let data = |value: Value| PgRow::from_iter([("alertingOnly".to_string(), value)]);
        assert_eq!(alerting_only_of(&PgRow::new())?, None);
        assert_eq!(alerting_only_of(&data(json!(false)))?, Some(false));
        for refused in [json!("false"), Value::Null, json!(0)] {
            assert!(
                matches!(alerting_only_of(&data(refused)), Err(DbError::BadData(message)) if message == ALERTING_ONLY_REFUSED)
            );
        }
        Ok(())
    }
}
