//! What `oneuptime migrate` reads for the steps the Node release's migrate
//! job runs after the schema (`packages/App/Migrate.ts`): the
//! ENCRYPTION_SECRET check, the data migration UpdateGlobalConfigFromEnv and
//! the startup migrations. Each setting is read as the Node code that reads
//! it does: the same name, `|| default`, and trimmed where that code trims,
//! so a `config.env` written for the Node release works unchanged.

use crate::{js, ConfigWarning, EnvSource};
use serde::{Deserialize, Serialize};
use std::fmt;

/// What a secret's Debug output says instead of the secret.
const REDACTED: &str = "<redacted>";

/// ENCRYPTION_SECRET and the settings around it (`Server/EnvironmentConfig.ts`).
#[derive(Clone, PartialEq, Eq)]
pub struct EncryptionSettings {
    /// `ENCRYPTION_SECRET`, or `secret` when it is unset or empty.
    pub secret: String,
    /// `ENCRYPTION_SECRET_PREVIOUS` while a rotation is under way: none when
    /// it is unset, empty, or ENCRYPTION_SECRET itself
    /// (`PreviousEncryptionSecret.get`).
    pub previous: Option<String>,
    /// `ALLOW_ENCRYPTION_SECRET_MISMATCH`: OneUptime starts though the
    /// database's key check says ENCRYPTION_SECRET is not its key.
    pub allow_mismatch: bool,
    /// ENCRYPTION_SECRET is unset, blank or a value the repository ships
    /// (`IsEncryptionSecretInsecure`).
    pub is_insecure: bool,
}

impl fmt::Debug for EncryptionSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EncryptionSettings")
            .field("secret", &REDACTED)
            .field("previous", &self.previous.as_ref().map(|_| REDACTED))
            .field("allow_mismatch", &self.allow_mismatch)
            .field("is_insecure", &self.is_insecure)
            .finish()
    }
}

/// How this server was installed (`Server/Utils/ServerSetup/ServerInstallKind.ts`):
/// some messages tell how to fix a problem in the words of an install.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstallKind {
    /// In a Kubernetes pod (`POD_NAME` or `KUBERNETES_SERVICE_HOST`).
    Kubernetes,
    /// With Docker Compose (`INSTALLED_WITH=docker-compose`).
    DockerCompose,
    /// With the Docker Compose quickstart (`INSTALLED_WITH=docker-compose-quickstart`).
    DockerComposeQuickstart,
    /// None of these, or more than one.
    Unknown,
}

impl InstallKind {
    /// Reads it from `env`, as `getServerInstallKind` does.
    pub fn from_env(env: &EnvSource) -> Self {
        let set = |key: &str| {
            env.get(key)
                .is_some_and(|value| !js::trim(value).is_empty())
        };
        let kubernetes = set("POD_NAME") || set("KUBERNETES_SERVICE_HOST");
        let installed_with = js::trim(env.get("INSTALLED_WITH").unwrap_or_default()).to_lowercase();
        match (kubernetes, installed_with.as_str()) {
            (false, "docker-compose") => Self::DockerCompose,
            (false, "docker-compose-quickstart") => Self::DockerComposeQuickstart,
            (true, "docker-compose" | "docker-compose-quickstart") => Self::Unknown,
            (true, _) => Self::Kubernetes,
            (false, _) => Self::Unknown,
        }
    }
}

/// The mail and Twilio settings the data migration UpdateGlobalConfigFromEnv
/// copies into GlobalConfig (`DataMigrations/UpdateGlobalCongfigFromEnv.ts`).
#[derive(Clone, PartialEq, Eq)]
pub struct MessagingSettings {
    /// `TWILIO_ACCOUNT_SID`.
    pub twilio_account_sid: String,
    /// `TWILIO_AUTH_TOKEN`.
    pub twilio_auth_token: String,
    /// `TWILIO_PHONE_NUMBER`.
    pub twilio_phone_number: String,
    /// `SMTP_USERNAME`.
    pub smtp_username: String,
    /// `SMTP_PASSWORD`.
    pub smtp_password: String,
    /// `SMTP_HOST`, trimmed.
    pub smtp_host: String,
    /// `SMTP_PORT`, trimmed.
    pub smtp_port: String,
    /// `SMTP_IS_SECURE` (default false).
    pub smtp_is_secure: bool,
    /// `SMTP_FROM_EMAIL`, else `SMTP_EMAIL`.
    pub smtp_from_email: String,
    /// `SMTP_FROM_NAME`.
    pub smtp_from_name: String,
    /// `SENDGRID_API_KEY`.
    pub sendgrid_api_key: String,
    /// `DISABLE_SIGNUP` (default false).
    pub disable_signup: bool,
}

impl fmt::Debug for MessagingSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secret = |value: &str| if value.is_empty() { "" } else { REDACTED };
        f.debug_struct("MessagingSettings")
            .field("twilio_account_sid", &self.twilio_account_sid)
            .field("twilio_auth_token", &secret(&self.twilio_auth_token))
            .field("twilio_phone_number", &self.twilio_phone_number)
            .field("smtp_username", &self.smtp_username)
            .field("smtp_password", &secret(&self.smtp_password))
            .field("smtp_host", &self.smtp_host)
            .field("smtp_port", &self.smtp_port)
            .field("smtp_is_secure", &self.smtp_is_secure)
            .field("smtp_from_email", &self.smtp_from_email)
            .field("smtp_from_name", &self.smtp_from_name)
            .field("sendgrid_api_key", &secret(&self.sendgrid_api_key))
            .field("disable_signup", &self.disable_signup)
            .finish()
    }
}

/// The settings of the ClickHouse page of OneUptime Health a server can
/// start with (`Types/InstanceCapacity/ClickhouseCapacitySeed.ts`), each
/// trimmed, empty when unset.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClickhouseCapacitySettings {
    /// `CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED`.
    pub notification_enabled: String,
    /// `CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT`.
    pub notification_threshold_percent: String,
    /// `CLICKHOUSE_DATA_PRUNING_ENABLED`.
    pub pruning_enabled: String,
    /// `CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT`.
    pub pruning_threshold_percent: String,
    /// `CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT`.
    pub pruning_target_percent: String,
}

/// The global LLM provider a server can start with
/// (`StartupMigrations/SeedGlobalLlmProviderFromEnv.ts`).
#[derive(Clone, PartialEq, Eq)]
pub struct GlobalLlmProviderSettings {
    /// `GLOBAL_LLM_PROVIDER_TYPE`.
    pub llm_type: String,
    /// `GLOBAL_LLM_PROVIDER_NAME` (default `Global LLM Provider`), cut to 50 characters.
    pub name: String,
    /// `GLOBAL_LLM_PROVIDER_DESCRIPTION`, cut to 500 characters.
    pub description: String,
    /// `GLOBAL_LLM_PROVIDER_BASE_URL`.
    pub base_url: String,
    /// `GLOBAL_LLM_PROVIDER_MODEL_NAME`.
    pub model_name: String,
    /// `GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME`, trimmed.
    pub fast_model_name: String,
    /// `GLOBAL_LLM_PROVIDER_API_KEY`.
    pub api_key: String,
}

impl fmt::Debug for GlobalLlmProviderSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GlobalLlmProviderSettings")
            .field("llm_type", &self.llm_type)
            .field("name", &self.name)
            .field("description", &self.description)
            .field("base_url", &self.base_url)
            .field("model_name", &self.model_name)
            .field("fast_model_name", &self.fast_model_name)
            .field("api_key", &(!self.api_key.is_empty()).then_some(REDACTED))
            .finish()
    }
}

/// The Runner that runs with the server (`StartupMigrations/SeedBundledGlobalRunner.ts`).
#[derive(Clone, PartialEq, Eq)]
pub struct GlobalRunnerSettings {
    /// `GLOBAL_RUNNER_KEY`, trimmed.
    pub key: String,
    /// `GLOBAL_RUNNER_REPLICAS`, trimmed and in lower case.
    pub replicas: String,
}

impl fmt::Debug for GlobalRunnerSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GlobalRunnerSettings")
            .field("key", &(!self.key.is_empty()).then_some(REDACTED))
            .field("replicas", &self.replicas)
            .finish()
    }
}

/// The admin account a server can start with
/// (`Server/Utils/FirstAdmin/FirstAdminFromConfiguration.ts`).
#[derive(Clone, PartialEq, Eq)]
pub struct FirstAdminSettings {
    /// `BILLING_ENABLED`, exactly `true`: OneUptime's cloud, where nobody
    /// is made an admin from the configuration.
    pub billing_enabled: bool,
    /// `ONEUPTIME_FIRST_ADMIN_EMAIL`, trimmed and in lower case.
    pub email: String,
    /// `ONEUPTIME_FIRST_ADMIN_PASSWORD`.
    pub password: String,
    /// `ONEUPTIME_FIRST_ADMIN_NAME`, trimmed (default `Admin`).
    pub name: String,
    /// The server's setup token is known to this process: `ONEUPTIME_SETUP_TOKEN`
    /// is usable, or ENCRYPTION_SECRET, which it is made from, is not the
    /// repository's (`FirstAdminSetupToken.isKnown`).
    pub setup_token_known: bool,
}

impl fmt::Debug for FirstAdminSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FirstAdminSettings")
            .field("billing_enabled", &self.billing_enabled)
            .field("email", &self.email)
            .field("password", &(!self.password.is_empty()).then_some(REDACTED))
            .field("name", &self.name)
            .field("setup_token_known", &self.setup_token_known)
            .finish()
    }
}

/// Everything the steps after the schema read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupConfig {
    /// ENCRYPTION_SECRET and the settings around it.
    pub encryption: EncryptionSettings,
    /// How this server was installed.
    pub install_kind: InstallKind,
    /// What UpdateGlobalConfigFromEnv copies into GlobalConfig.
    pub messaging: MessagingSettings,
    /// What the ClickHouse page of OneUptime Health starts with.
    pub clickhouse_capacity: ClickhouseCapacitySettings,
    /// The global LLM provider.
    pub llm_provider: GlobalLlmProviderSettings,
    /// The Runner that runs with the server.
    pub global_runner: GlobalRunnerSettings,
    /// The admin account the server starts with.
    pub first_admin: FirstAdminSettings,
    /// Where people sign in: `HTTP_PROTOCOL`, `HOST` (default `localhost`)
    /// and `/accounts` (`DatabaseConfig.getAccountsUrl`).
    pub accounts_url: String,
    /// Settings that were not usable, and the defaults used instead, in
    /// the Node release's words.
    pub warnings: Vec<ConfigWarning>,
}

/// The setup token's longest (`SETUP_TOKEN_MAX_LENGTH`).
const SETUP_TOKEN_MAX_LENGTH: usize = 512;

impl SetupConfig {
    /// Reads them from `env`, after `EnvSource::expand_secret_files`.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        // `process.env[key] || default`: an empty value is the default.
        let or = |key: &str, default: &str| -> String {
            env.get(key)
                .filter(|value| !value.is_empty())
                .unwrap_or(default)
                .to_string()
        };
        let trimmed = |key: &str| js::trim(&or(key, "")).to_string();

        let secret = env
            .encryption_secret()
            .unwrap_or_else(|| "secret".to_string());
        let previous = env
            .previous_encryption_secret()
            .filter(|previous| *previous != secret);
        let is_insecure = env.get("ENCRYPTION_SECRET").is_none_or(|raw| {
            let value = js::trim(raw);
            value.is_empty() || value == "secret" || value.starts_with("please-change-this")
        });
        let encryption = EncryptionSettings {
            allow_mismatch: trimmed("ALLOW_ENCRYPTION_SECRET_MISMATCH").to_lowercase() == "true",
            secret,
            previous,
            is_insecure,
        };

        let messaging = MessagingSettings {
            twilio_account_sid: or("TWILIO_ACCOUNT_SID", ""),
            twilio_auth_token: or("TWILIO_AUTH_TOKEN", ""),
            twilio_phone_number: or("TWILIO_PHONE_NUMBER", ""),
            smtp_username: or("SMTP_USERNAME", ""),
            smtp_password: or("SMTP_PASSWORD", ""),
            smtp_host: trimmed("SMTP_HOST"),
            smtp_port: trimmed("SMTP_PORT"),
            smtp_is_secure: env.parse_switch("SMTP_IS_SECURE", false, false, &mut warnings),
            smtp_from_email: or("SMTP_FROM_EMAIL", &or("SMTP_EMAIL", "")),
            smtp_from_name: or("SMTP_FROM_NAME", ""),
            sendgrid_api_key: or("SENDGRID_API_KEY", ""),
            disable_signup: env.parse_switch("DISABLE_SIGNUP", false, false, &mut warnings),
        };

        let clickhouse_capacity = ClickhouseCapacitySettings {
            notification_enabled: trimmed("CLICKHOUSE_CAPACITY_NOTIFICATION_ENABLED"),
            notification_threshold_percent: trimmed(
                "CLICKHOUSE_CAPACITY_NOTIFICATION_THRESHOLD_PERCENT",
            ),
            pruning_enabled: trimmed("CLICKHOUSE_DATA_PRUNING_ENABLED"),
            pruning_threshold_percent: trimmed("CLICKHOUSE_DATA_PRUNING_THRESHOLD_PERCENT"),
            pruning_target_percent: trimmed("CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT"),
        };

        let llm_provider = GlobalLlmProviderSettings {
            llm_type: or("GLOBAL_LLM_PROVIDER_TYPE", ""),
            name: js::substring(&or("GLOBAL_LLM_PROVIDER_NAME", "Global LLM Provider"), 50),
            description: js::substring(&or("GLOBAL_LLM_PROVIDER_DESCRIPTION", ""), 500),
            base_url: or("GLOBAL_LLM_PROVIDER_BASE_URL", ""),
            model_name: or("GLOBAL_LLM_PROVIDER_MODEL_NAME", ""),
            fast_model_name: trimmed("GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME"),
            api_key: or("GLOBAL_LLM_PROVIDER_API_KEY", ""),
        };

        let global_runner = GlobalRunnerSettings {
            key: trimmed("GLOBAL_RUNNER_KEY"),
            replicas: trimmed("GLOBAL_RUNNER_REPLICAS").to_lowercase(),
        };

        let setup_token_configured = env.get("ONEUPTIME_SETUP_TOKEN").is_some_and(|token| {
            !is_shipped_secret_value(Some(token))
                && js::utf16_len(js::trim(token)) <= SETUP_TOKEN_MAX_LENGTH
        });
        let first_admin = FirstAdminSettings {
            billing_enabled: env.parse_switch("BILLING_ENABLED", false, true, &mut warnings),
            email: js::trim(env.get("ONEUPTIME_FIRST_ADMIN_EMAIL").unwrap_or_default())
                .to_lowercase(),
            password: or("ONEUPTIME_FIRST_ADMIN_PASSWORD", ""),
            name: Some(js::trim(
                env.get("ONEUPTIME_FIRST_ADMIN_NAME").unwrap_or_default(),
            ))
            .filter(|name| !name.is_empty())
            .unwrap_or("Admin")
            .to_string(),
            setup_token_known: setup_token_configured || !encryption.is_insecure,
        };

        let protocol = env.parse_exact_choice("HTTP_PROTOCOL", &["http", "https"], &mut warnings);
        let host = js::trim(&or("HOST", "localhost")).to_string();
        let accounts_url = format!(
            "{protocol}://{}/accounts",
            if host.is_empty() { "localhost" } else { &host }
        );

        Self {
            install_kind: InstallKind::from_env(env),
            encryption,
            messaging,
            clickhouse_capacity,
            llm_provider,
            global_runner,
            first_admin,
            accounts_url,
            warnings,
        }
    }
}

/// Whether `value` is unset, blank, `secret`, or holds `please-change-this`:
/// a value the OneUptime repository ships, which is public
/// (`EnvironmentConfig.isShippedSecretValue`).
pub fn is_shipped_secret_value(value: Option<&str>) -> bool {
    value.is_none_or(|raw| {
        let value = js::trim(raw);
        value.is_empty() || value == "secret" || value.contains("please-change-this")
    })
}

/// The placeholders the inbound email guide prints, whatever their case
/// (`PublishedInboundEmailWebhookSecrets`).
pub const PUBLISHED_INBOUND_EMAIL_WEBHOOK_SECRETS: [&str; 3] = [
    "your_secret",
    "your-secret",
    "replace-with-a-strong-random-secret",
];

/// The inbound email webhook secret OneUptime may use, trimmed, or `None`
/// for one that is unset, a value the repository ships, or a placeholder
/// the guide prints (`getUsableInboundEmailWebhookSecret`): without one,
/// every delivery is refused, as nothing could tell the provider's from
/// anybody else's.
pub fn usable_inbound_email_webhook_secret(value: Option<&str>) -> Option<String> {
    let value = value?;
    if is_shipped_secret_value(Some(value)) {
        return None;
    }
    let trimmed = js::trim(value);
    if PUBLISHED_INBOUND_EMAIL_WEBHOOK_SECRETS.contains(&trimmed.to_lowercase().as_str()) {
        return None;
    }
    Some(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inbound_email_secret_from_the_guide_is_none_of_your_own() {
        for placeholder in [
            None,
            Some(" "),
            Some("secret"),
            Some(" Your_Secret "),
            Some("REPLACE-WITH-A-STRONG-RANDOM-SECRET"),
        ] {
            assert_eq!(
                usable_inbound_email_webhook_secret(placeholder),
                None,
                "{placeholder:?}"
            );
        }
        assert_eq!(
            usable_inbound_email_webhook_secret(Some(" a-long-random-value ")).as_deref(),
            Some("a-long-random-value")
        );
    }

    fn env(pairs: &[(&str, &str)]) -> EnvSource {
        EnvSource::from_pairs(pairs.iter().copied())
    }

    #[test]
    fn the_defaults_are_the_node_releases() {
        let config = SetupConfig::from_env(&EnvSource::new());
        assert_eq!(config.encryption.secret, "secret");
        assert_eq!(config.encryption.previous, None);
        assert!(!config.encryption.allow_mismatch);
        assert!(config.encryption.is_insecure);
        assert_eq!(config.install_kind, InstallKind::Unknown);
        assert_eq!(config.messaging.smtp_host, "");
        assert!(!config.messaging.smtp_is_secure);
        assert!(!config.messaging.disable_signup);
        assert_eq!(
            config.clickhouse_capacity,
            ClickhouseCapacitySettings::default()
        );
        assert_eq!(config.llm_provider.llm_type, "");
        assert_eq!(config.llm_provider.name, "Global LLM Provider");
        assert_eq!(config.global_runner.key, "");
        assert!(!config.first_admin.billing_enabled);
        assert_eq!(config.first_admin.name, "Admin");
        assert!(!config.first_admin.setup_token_known);
        assert_eq!(config.accounts_url, "http://localhost/accounts");
        assert!(config.warnings.is_empty());
    }

    #[test]
    fn settings_are_read_as_the_node_code_reads_them() {
        let long_name = "N".repeat(60);
        let config = SetupConfig::from_env(&env(&[
            ("ENCRYPTION_SECRET", "a-long-random-key"),
            ("ENCRYPTION_SECRET_PREVIOUS", "the-old-key"),
            ("ALLOW_ENCRYPTION_SECRET_MISMATCH", " TRUE "),
            ("TWILIO_ACCOUNT_SID", "AC1"),
            ("TWILIO_AUTH_TOKEN", "twilio-token"),
            ("TWILIO_PHONE_NUMBER", "+15550100"),
            ("SMTP_USERNAME", "mailer"),
            ("SMTP_PASSWORD", "smtp-password"),
            ("SMTP_HOST", " smtp.example.com "),
            ("SMTP_PORT", " 587 "),
            ("SMTP_IS_SECURE", " True "),
            ("SMTP_EMAIL", "from@example.com"),
            ("SMTP_FROM_NAME", "OneUptime"),
            ("SENDGRID_API_KEY", "sendgrid-key"),
            ("DISABLE_SIGNUP", "false"),
            ("CLICKHOUSE_DATA_PRUNING_TARGET_PERCENT", " 70 "),
            ("GLOBAL_LLM_PROVIDER_TYPE", "OpenAI"),
            ("GLOBAL_LLM_PROVIDER_NAME", &long_name),
            ("GLOBAL_LLM_PROVIDER_FAST_MODEL_NAME", " fast "),
            ("GLOBAL_LLM_PROVIDER_API_KEY", "llm-key"),
            ("GLOBAL_RUNNER_KEY", " runner-key "),
            ("GLOBAL_RUNNER_REPLICAS", " 0 "),
            ("BILLING_ENABLED", "true"),
            ("ONEUPTIME_FIRST_ADMIN_EMAIL", " Admin@Example.COM "),
            ("ONEUPTIME_FIRST_ADMIN_PASSWORD", " kept as written "),
            ("ONEUPTIME_FIRST_ADMIN_NAME", " Ada "),
            ("HTTP_PROTOCOL", "https"),
            ("HOST", "status.example.com:8443"),
        ]));
        assert_eq!(config.encryption.previous.as_deref(), Some("the-old-key"));
        assert!(config.encryption.allow_mismatch);
        assert!(!config.encryption.is_insecure);
        assert_eq!(config.messaging.smtp_host, "smtp.example.com");
        assert_eq!(config.messaging.smtp_port, "587");
        assert!(config.messaging.smtp_is_secure);
        assert_eq!(config.messaging.smtp_from_email, "from@example.com");
        assert_eq!(config.clickhouse_capacity.pruning_target_percent, "70");
        assert_eq!(config.llm_provider.name, "N".repeat(50));
        assert_eq!(config.llm_provider.fast_model_name, "fast");
        assert_eq!(config.global_runner.key, "runner-key");
        assert_eq!(config.global_runner.replicas, "0");
        assert!(config.first_admin.billing_enabled);
        assert_eq!(config.first_admin.email, "admin@example.com");
        assert_eq!(config.first_admin.password, " kept as written ");
        assert_eq!(config.first_admin.name, "Ada");
        assert!(config.first_admin.setup_token_known);
        assert_eq!(
            config.accounts_url,
            "https://status.example.com:8443/accounts"
        );
        assert!(config.warnings.is_empty());

        // SMTP_FROM_EMAIL wins over SMTP_EMAIL; the previous key is no
        // previous key when it is the key itself.
        let config = SetupConfig::from_env(&env(&[
            ("SMTP_FROM_EMAIL", "first@example.com"),
            ("SMTP_EMAIL", "second@example.com"),
            ("ENCRYPTION_SECRET", "same"),
            ("ENCRYPTION_SECRET_PREVIOUS", "same"),
            ("HOST", "   "),
        ]));
        assert_eq!(config.messaging.smtp_from_email, "first@example.com");
        assert_eq!(config.encryption.previous, None);
        assert_eq!(config.accounts_url, "http://localhost/accounts");
    }

    #[test]
    fn values_node_does_not_take_are_said_in_its_words() {
        let config = SetupConfig::from_env(&env(&[
            ("SMTP_IS_SECURE", "yes"),
            ("BILLING_ENABLED", "True"),
            ("HTTP_PROTOCOL", "HTTPS"),
        ]));
        assert!(!config.messaging.smtp_is_secure);
        assert!(!config.first_admin.billing_enabled);
        assert_eq!(config.accounts_url, "http://localhost/accounts");
        let messages: Vec<&str> = config
            .warnings
            .iter()
            .map(|warning| warning.message.as_str())
            .collect();
        assert_eq!(
            messages,
            vec![
                "Invalid environment variable SMTP_IS_SECURE=\"yes\" (expected true or false). Falling back to default false. Set SMTP_IS_SECURE=true or SMTP_IS_SECURE=false.",
                "Invalid environment variable BILLING_ENABLED=\"True\" (expected true or false, exactly as written). Falling back to default false. Set BILLING_ENABLED=true or BILLING_ENABLED=false.",
                "Invalid environment variable HTTP_PROTOCOL=\"HTTPS\" (expected http or https, exactly as written). Falling back to default http.",
            ]
        );
    }

    #[test]
    fn the_setup_token_is_known_from_a_usable_token_or_key() {
        let known = |pairs: &[(&str, &str)]| {
            SetupConfig::from_env(&env(pairs))
                .first_admin
                .setup_token_known
        };
        assert!(known(&[("ONEUPTIME_SETUP_TOKEN", "a-token")]));
        assert!(!known(&[("ONEUPTIME_SETUP_TOKEN", "please-change-this")]));
        assert!(!known(&[("ONEUPTIME_SETUP_TOKEN", &"t".repeat(513))]));
        assert!(!known(&[(
            "ENCRYPTION_SECRET",
            "please-change-this-to-random-value"
        )]));
        assert!(!known(&[("ENCRYPTION_SECRET", " ")]));
        assert!(known(&[("ENCRYPTION_SECRET", "a-real-key")]));
    }

    #[test]
    fn the_install_kind_is_read_as_node_reads_it() {
        let kind = |pairs: &[(&str, &str)]| InstallKind::from_env(&env(pairs));
        assert_eq!(kind(&[("POD_NAME", "app-0")]), InstallKind::Kubernetes);
        assert_eq!(
            kind(&[("KUBERNETES_SERVICE_HOST", "10.0.0.1")]),
            InstallKind::Kubernetes
        );
        assert_eq!(kind(&[("POD_NAME", " ")]), InstallKind::Unknown);
        assert_eq!(
            kind(&[("INSTALLED_WITH", " Docker-Compose ")]),
            InstallKind::DockerCompose
        );
        assert_eq!(
            kind(&[("INSTALLED_WITH", "docker-compose-quickstart")]),
            InstallKind::DockerComposeQuickstart
        );
        assert_eq!(
            kind(&[("INSTALLED_WITH", "docker-compose"), ("POD_NAME", "x")]),
            InstallKind::Unknown
        );
        assert_eq!(kind(&[("INSTALLED_WITH", "helm")]), InstallKind::Unknown);
    }

    #[test]
    fn shipped_secret_values_are_known() {
        assert!(is_shipped_secret_value(None));
        assert!(is_shipped_secret_value(Some(" ")));
        assert!(is_shipped_secret_value(Some(" secret ")));
        assert!(is_shipped_secret_value(Some("x-please-change-this-x")));
        assert!(!is_shipped_secret_value(Some("a-real-value")));
    }

    #[test]
    fn secrets_stay_out_of_debug_output() {
        let config = SetupConfig::from_env(&env(&[
            ("ENCRYPTION_SECRET", "enc-secret-1"),
            ("ENCRYPTION_SECRET_PREVIOUS", "enc-secret-0"),
            ("TWILIO_AUTH_TOKEN", "twilio-secret"),
            ("SMTP_PASSWORD", "smtp-secret"),
            ("SENDGRID_API_KEY", "sendgrid-secret"),
            ("GLOBAL_LLM_PROVIDER_API_KEY", "llm-secret"),
            ("GLOBAL_RUNNER_KEY", "runner-secret"),
            ("ONEUPTIME_FIRST_ADMIN_PASSWORD", "admin-secret"),
        ]));
        let debug = format!("{config:?}");
        for secret in [
            "enc-secret-1",
            "enc-secret-0",
            "twilio-secret",
            "smtp-secret",
            "sendgrid-secret",
            "llm-secret",
            "runner-secret",
            "admin-secret",
        ] {
            assert!(!debug.contains(secret), "{secret} in {debug}");
        }
        assert!(debug.contains(REDACTED));
        // An unset secret is said to be unset.
        let empty = format!("{:?}", SetupConfig::from_env(&EnvSource::new()));
        assert!(empty.contains("twilio_auth_token: \"\""));
        assert!(empty.contains("api_key: None"));
    }
}
