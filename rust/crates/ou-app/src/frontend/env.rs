//! The environment the frontends read as `window.process.env` (Node's
//! `getFrontendEnvironmentVariables`, ported as
//! `ou_frontend_host::spa::frontend_environment`), with the browser-push
//! public key Node keeps in PostgreSQL when the environment sets none.

use std::collections::BTreeMap;

use ou_config::EnvSource;
use ou_frontend_host::spa::{
    frontend_environment, frontend_environment_script, inline_script_json, VAPID_PUBLIC_KEY_SETTING,
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use tokio::sync::OnceCell;

use crate::edition::{is_enterprise_edition_requested, Edition};

/// The row Node keeps the installation's browser-push keys in (`InstanceVapidKey`).
const INSTANCE_VAPID_KEY_ROW_ID: &str = "00000000-0000-0000-0000-000000000000";

/// The frontends' environment: what the server's environment gives, read
/// once, and the browser-push key PostgreSQL keeps, read when first asked for.
#[derive(Debug)]
pub struct FrontendEnvironment {
    variables: BTreeMap<String, String>,
    stored_vapid_key: OnceCell<Option<String>>,
    postgres: PgPool,
}

impl FrontendEnvironment {
    /// The environment for the frontends from `env`, whose names are
    /// `names` (it cannot list them itself).
    pub fn new(env: &EnvSource, names: &[String], postgres: PgPool) -> Self {
        Self {
            variables: frontend_environment(env, names),
            stored_vapid_key: OnceCell::new(),
            postgres,
        }
    }

    /// The same, telling the frontends the edition the server runs, as Node's
    /// `IS_ENTERPRISE_EDITION` and `ENTERPRISE_EDITION_REQUESTED_BUT_NOT_LOADED`
    /// do: whether its Enterprise module is loaded, and whether `env` asks for
    /// the Enterprise Edition without it.
    pub fn with_edition(mut self, env: &EnvSource, edition: &Edition) -> Self {
        let loaded = edition.is_enterprise();
        let missing = is_enterprise_edition_requested(env) && !loaded;
        for (name, value) in [
            ("IS_ENTERPRISE_EDITION", loaded),
            ("ENTERPRISE_EDITION_REQUESTED_BUT_NOT_LOADED", missing),
        ] {
            self.variables.insert(name.to_string(), value.to_string());
        }
        self
    }

    /// The variables, with the stored browser-push key when the environment
    /// sets no key pair and PostgreSQL has one (Node's `VapidKeys.getPublicKey`).
    pub async fn variables(&self) -> Map<String, Value> {
        let mut variables: Map<String, Value> = self
            .variables
            .iter()
            .map(|(name, value)| (name.clone(), Value::String(value.clone())))
            .collect();
        if !variables.contains_key(VAPID_PUBLIC_KEY_SETTING) {
            if let Some(key) = self.stored_vapid_key().await {
                variables.insert(VAPID_PUBLIC_KEY_SETTING.to_string(), Value::String(key));
            }
        }
        variables
    }

    /// The key Node's boot stored, read once it is there; a failed read is
    /// tried again on the next request.
    async fn stored_vapid_key(&self) -> Option<String> {
        self.stored_vapid_key
            .get_or_try_init(|| async {
                sqlx::query_scalar::<_, String>(
                    r#"SELECT "publicKey" FROM "InstanceVapidKey" WHERE "_id" = $1::uuid"#,
                )
                .bind(INSTANCE_VAPID_KEY_ROW_ID)
                .fetch_optional(&self.postgres)
                .await
                .map(|key| key.filter(|key| !key.trim().is_empty()))
            })
            .await
            .ok()
            .and_then(Clone::clone)
    }

    /// `env.js`: the environment as a script (Node's `getFrontendEnvironmentScript`).
    pub async fn script(&self) -> String {
        frontend_environment_script(&Value::Object(self.variables().await).to_string())
    }

    /// The same, written for a `<script>` element in a page
    /// (Node's `getInlineFrontendEnvironmentScript`).
    pub async fn inline_script(&self) -> String {
        frontend_environment_script(&inline_script_json(&Value::Object(self.variables().await)))
    }
}
