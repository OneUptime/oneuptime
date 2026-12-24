//! The environment the frontends read as `window.process.env` (Node's
//! `getFrontendEnvironmentVariables`, ported as
//! `ou_frontend_host::spa::frontend_environment`), with the browser-push
//! public key Node keeps in PostgreSQL (and auto-generates on first use) when
//! the environment sets none (`#14453`).

use std::collections::BTreeMap;
use std::sync::Arc;

use ou_config::EnvSource;
use ou_crypto::{decrypt_with_rotation, encrypt, ENCRYPTED_VALUE_PREFIX};
use ou_db_pg::enterprise_features::{
    help_and_support_is_active, CommunityEditionFeatures, EnterpriseFeatures,
};
use ou_frontend_host::spa::{
    frontend_environment, frontend_environment_script, inline_script_json, ProductBranding,
    ProductBrandingProvider, VAPID_PUBLIC_KEY_SETTING,
};
use ou_notifications::push_support::load_or_create_vapid_keys_with_pool;
use serde_json::{Map, Value};
use sqlx::PgPool;
use tokio::sync::OnceCell;

use crate::edition::{is_enterprise_edition_requested, Edition};
use crate::enterprise::{EnterpriseBranding, EnterpriseModule};
use crate::keys::DEFAULT_ENCRYPTION_SECRET;
use crate::licensing::{server_features, LicensingRelay};

/// The `env.js` key that carries Enterprise product branding (`PRODUCT_BRANDING_ENVIRONMENT_KEY`).
pub const PRODUCT_BRANDING_ENVIRONMENT_KEY: &str = "PRODUCT_BRANDING";

/// The `env.js` key that carries Enterprise Help & Support settings (`HELP_AND_SUPPORT_ENVIRONMENT_KEY`).
pub const HELP_AND_SUPPORT_ENVIRONMENT_KEY: &str = "HELP_AND_SUPPORT";

/// The 6 Help & Support items carried to Dashboard/Accounts via `env.js`
/// (`HELP_AND_SUPPORT_ENVIRONMENT_ITEMS`).
const HELP_AND_SUPPORT_ENVIRONMENT_ITEMS: [&str; 6] = [
    "supportEmail",
    "chat",
    "helpLink",
    "requestDemo",
    "mobileApp",
    "gitHub",
];

/// The subset of Help & Support items whose `value` is safe to expose publicly
/// in `env.js` (`HELP_AND_SUPPORT_PUBLIC_VALUE_ITEMS`).
const HELP_AND_SUPPORT_PUBLIC_VALUE_ITEMS: [&str; 2] = ["supportEmail", "helpLink"];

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
    enterprise: Option<Arc<dyn EnterpriseModule>>,
    enterprise_features: Arc<dyn EnterpriseFeatures>,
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
            encryption_secret: env.encryption_secret().unwrap_or_default(),
            previous_encryption_secret: env.previous_encryption_secret(),
            enterprise: None,
            enterprise_features: Arc::new(CommunityEditionFeatures),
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
        self.enterprise = edition.module().cloned();
        self.enterprise_features =
            server_features(loaded, crate::billing_enabled(env), LicensingRelay::new());
        self
    }

    /// Attaches the server's live [`EnterpriseFeatures`] so `HELP_AND_SUPPORT` is
    /// emitted only while `EnterpriseFeature.HelpAndSupport` is active (`#14825`).
    pub fn with_enterprise_features(mut self, features: Arc<dyn EnterpriseFeatures>) -> Self {
        self.enterprise_features = features;
        self
    }

    /// The variables, with the stored (or newly generated) browser-push key
    /// when the environment sets no key pair (Node's `VapidKeys.getPublicKey`)
    /// and `PRODUCT_BRANDING`, while the installation may brand itself: without that, the
    /// key is not there at all.
    pub async fn variables(&self) -> Map<String, Value> {
        self.variables_for(false).await
    }

    /// The variables for a specific frontend: includes `HELP_AND_SUPPORT` only
    /// when `include_help_and_support` is `true` (Dashboard and Accounts),
    /// matching `shouldCarryHelpAndSupport` in `HelpAndSupport.ts` (`#14482`).
    pub async fn variables_for(&self, include_help_and_support: bool) -> Map<String, Value> {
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
        if let Some(module) = self.enterprise.as_ref() {
            let branding = EnterpriseBranding(Arc::clone(module));
            if let Some(branding) = branding.current_branding().await {
                variables.insert(
                    PRODUCT_BRANDING_ENVIRONMENT_KEY.to_string(),
                    Value::String(serialize_product_branding_env(&branding)),
                );
            }
            if include_help_and_support
                && help_and_support_is_active(self.enterprise_features.as_ref())
            {
                match module.help_and_support_settings().await {
                    Ok(Some(settings)) => {
                        if let Some(serialized) = serialize_help_and_support_env(&settings) {
                            variables.insert(
                                HELP_AND_SUPPORT_ENVIRONMENT_KEY.to_string(),
                                Value::String(serialized),
                            );
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::debug!(
                            error = %err,
                            "Enterprise help_and_support_settings unavailable for env.js"
                        );
                    }
                }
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
        self.script_for(false).await
    }

    /// `env.js` for a specific frontend (`include_help_and_support` is `true` for Dashboard/Accounts).
    pub async fn script_for(&self, include_help_and_support: bool) -> String {
        frontend_environment_script(
            &Value::Object(self.variables_for(include_help_and_support).await).to_string(),
        )
    }

    /// The same, written for a `<script>` element in a page
    /// (Node's `getInlineFrontendEnvironmentScript`).
    pub async fn inline_script(&self) -> String {
        self.inline_script_for(false).await
    }

    /// Inline `<script>` environment for a specific frontend.
    pub async fn inline_script_for(&self, include_help_and_support: bool) -> String {
        frontend_environment_script(&inline_script_json(&Value::Object(
            self.variables_for(include_help_and_support).await,
        )))
    }
}

/// `branding` as env.js carries it, one JSON string (`ProductBrandingUtil.toEnvironmentValue`).
/// `{}` when nothing of it is set: that the installation may brand itself is what shows the
/// White Label page in the Admin Dashboard, where it is set.
fn serialize_product_branding_env(branding: &ProductBranding) -> String {
    let branding = branding.sanitized();
    let mut carried = Map::new();
    for (key, value) in [
        ("productName", branding.product_name),
        ("websiteUrl", branding.website_url),
        ("logoUrl", branding.logo_url),
        ("darkLogoUrl", branding.dark_logo_url),
        ("faviconUrl", branding.favicon_url),
    ] {
        if let Some(value) = value {
            carried.insert(key.to_string(), Value::String(value));
        }
    }
    if branding.is_logo_email_safe {
        carried.insert("isLogoEmailSafe".to_string(), Value::Bool(true));
    }
    Value::Object(carried).to_string()
}

fn serialize_help_and_support_env(settings: &Value) -> Option<String> {
    let source = settings.as_object()?;
    let mut out = Map::new();
    for item in HELP_AND_SUPPORT_ENVIRONMENT_ITEMS {
        let Some(entry) = source.get(item).and_then(Value::as_object) else {
            continue;
        };
        let Some(choice) = entry
            .get("choice")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "default")
        else {
            continue;
        };
        let mut encoded = Map::new();
        encoded.insert("choice".to_string(), Value::String(choice.to_string()));
        if HELP_AND_SUPPORT_PUBLIC_VALUE_ITEMS.contains(&item) {
            if let Some(value) = entry
                .get("value")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                encoded.insert("value".to_string(), Value::String(value.to_string()));
            }
        }
        out.insert(item.to_string(), Value::Object(encoded));
    }
    (!out.is_empty()).then(|| Value::Object(out).to_string())
}
