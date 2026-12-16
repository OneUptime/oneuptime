//! The environment the frontends read as `window.process.env` (Node's
//! `getFrontendEnvironmentVariables`, ported as
//! `ou_frontend_host::spa::frontend_environment`), with the browser-push
//! public key Node keeps in PostgreSQL (and auto-generates on first use) when
//! the environment sets none (`#14453`).

use std::collections::BTreeMap;

use ou_config::EnvSource;
use ou_crypto::{decrypt_with_rotation, encrypt, ENCRYPTED_VALUE_PREFIX};
use ou_frontend_host::spa::{
    frontend_environment, frontend_environment_script, inline_script_json, VAPID_PUBLIC_KEY_SETTING,
};
use ou_notifications::push_support::load_or_create_vapid_keys_with_pool;
use serde_json::{Map, Value};
use sqlx::PgPool;
use tokio::sync::OnceCell;

use crate::edition::{is_enterprise_edition_requested, Edition};
use crate::keys::DEFAULT_ENCRYPTION_SECRET;

/// The frontends' environment: what the server's environment gives, read
/// once, and the browser-push key PostgreSQL keeps (or auto-generates on first
/// request), read when first asked for.
#[derive(Debug)]
pub struct FrontendEnvironment {
    variables: BTreeMap<String, String>,
    stored_vapid_key: OnceCell<Option<String>>,
    postgres: PgPool,
    env_vapid_public_key: Option<String>,
    env_vapid_private_key: Option<String>,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
}

impl FrontendEnvironment {
    /// The environment for the frontends from `env`, whose names are
    /// `names` (it cannot list them itself).
    pub fn new(env: &EnvSource, names: &[String], postgres: PgPool) -> Self {
        Self {
            variables: frontend_environment(env, names),
            stored_vapid_key: OnceCell::new(),
            postgres,
            env_vapid_public_key: env.get_non_empty("VAPID_PUBLIC_KEY"),
            env_vapid_private_key: env.get_non_empty("VAPID_PRIVATE_KEY"),
            encryption_secret: env.get_non_empty("ENCRYPTION_SECRET").unwrap_or_default(),
            previous_encryption_secret: env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS"),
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

    /// The variables, with the stored (or newly generated) browser-push key
    /// when the environment sets no key pair (Node's `VapidKeys.getPublicKey`).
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

    /// Loads or creates the installation's browser-push VAPID key pair in
    /// `"InstanceVapidKey"` (`#14453`) so `env.js` and Web Push workers always
    /// share the same key; a failed read/write is tried again on the next request.
    async fn stored_vapid_key(&self) -> Option<String> {
        self.stored_vapid_key
            .get_or_try_init(|| async {
                let enc_secret = self.encryption_secret.clone();
                let dec_secret = self.encryption_secret.clone();
                let prev = self.previous_encryption_secret.clone();
                let pair = load_or_create_vapid_keys_with_pool(
                    &self.postgres,
                    self.env_vapid_public_key.as_deref(),
                    self.env_vapid_private_key.as_deref(),
                    move |plain| {
                        if enc_secret.is_empty() {
                            Ok(plain.to_owned())
                        } else {
                            Ok(encrypt(plain, &enc_secret))
                        }
                    },
                    move |stored| {
                        let trimmed = stored.trim();
                        if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) {
                            let secret = if dec_secret.is_empty() {
                                DEFAULT_ENCRYPTION_SECRET
                            } else {
                                dec_secret.as_str()
                            };
                            decrypt_with_rotation(trimmed, secret, prev.as_deref())
                                .map_err(|e| e.to_string())
                        } else {
                            Ok(trimmed.to_owned())
                        }
                    },
                )
                .await?;
                Ok::<_, ou_notifications::messaging_push::MessagingError>(
                    pair.map(|keys| keys.public_key)
                        .filter(|key| !key.trim().is_empty()),
                )
            })
            .await
            .map_err(|err| {
                tracing::debug!(error = %err, "InstanceVapidKey load/create deferred");
                err
            })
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
