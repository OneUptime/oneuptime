//! Configuration, `config.env` / `*_FILE` secret expansion, strict `EnvParse`
//! parity, and `APP_ROLE` / `ENABLED_FEATURES` resolution for OneUptime Rust
//! binaries.

pub mod automatic_records;
pub mod connection_shares;
pub mod datastores;
pub mod escape;
pub mod js;
pub mod js_json;
mod js_remade;
pub mod json5;
pub mod limits;
pub mod oldest_key_map;
mod once;
mod password_file;
pub mod placeholders;
#[cfg(test)]
mod read_as_listed;
mod release;
pub mod settings_list;
pub mod settings_read;
pub mod setup;
mod text_room;

pub use connection_shares::ConnectionShares;
pub use datastores::{
    is_postgres_behind_pgbouncer, postgres_pool_size, ClickHouseReadEndpoint, ClickHouseSettings,
    ClickHouseTls, DatastoreConfig, MigrationLockSettings, PostgresSessionSettings,
    PostgresSettings, PostgresTls,
};
pub use limits::{FreePlanLimits, SourceMapLimits};
pub use once::{each_key_once, each_once};
pub use password_file::PasswordFile;
pub use release::published_release;
pub use settings_read::{
    describe_setting_not_read, is_setting_read, setting_not_read, settings_not_read, settings_read,
    settings_set_and_not_read, switches_not_understood, SettingNotRead,
};
pub use setup::{
    is_shipped_secret_value, ClickhouseCapacitySettings, EncryptionSettings, FirstAdminSettings,
    GlobalLlmProviderSettings, GlobalRunnerSettings, InstallKind, MessagingSettings, SetupConfig,
};
pub use text_room::{json_memory, TextRoom, TextTooLong, MAX_FILLED_MB};

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
#[cfg(target_os = "linux")]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use thiserror::Error;

use settings_read::switch_not_understood;

/// The version these crates were built at: the workspace's, which
/// `Scripts/Install/SyncPackageVersions.js` keeps at the repository's
/// `VERSION` (`--check` fails a commit or release that drifts).
pub const BUILD_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Every address a host has, IPv4 and IPv6: where a program listens without a setting, as Node's
/// `listen(port)` did (`ou_runtime::listen` opens the port).
pub const EVERY_ADDRESS: &str = "::";

/// PostgreSQL's password: the one setting whose file is read again while OneUptime runs.
const DATABASE_PASSWORD: &str = "DATABASE_PASSWORD";

/// Errors produced when loading or validating startup configuration.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    /// Reading a dotenv file or `*_FILE` secret failed.
    #[error("failed to read configuration file '{path}': {reason}")]
    FileRead {
        /// Path that could not be read.
        path: String,
        /// Underlying error reason.
        reason: String,
    },
    /// `NAME_FILE` names a file that cannot be read, or an empty one (`SecretFiles.ts`).
    #[error("{setting}_FILE is {path}, but {problem}")]
    SecretFile {
        /// The setting the file is to hold, such as `ENCRYPTION_SECRET`.
        setting: String,
        /// The file `NAME_FILE` names.
        path: String,
        /// What is wrong with it, and what helps.
        problem: String,
    },
    /// A required setting was missing or invalid.
    #[error("invalid configuration for '{key}': {reason}")]
    InvalidValue {
        /// Environment variable name.
        key: String,
        /// Explanation of why the value was rejected.
        reason: String,
    },
}

/// The percent of completed incident and alert investigations that keep a recording for a
/// replay (`AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT`, 0..=100, default 0).
pub const AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT: &str =
    "AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT";

/// The key stored secrets are encrypted with (`EnvSource::encryption_secret`).
pub const ENCRYPTION_SECRET: &str = "ENCRYPTION_SECRET";

/// What stored secrets are encrypted with where `ENCRYPTION_SECRET` is not set, as Node's
/// `EncryptionSecret` was (`EnvSource::encryption_secret_or_default`).
pub const DEFAULT_ENCRYPTION_SECRET: &str = "secret";

/// The key a rotation of `ENCRYPTION_SECRET` replaces (`EnvSource::previous_encryption_secret`).
pub const PREVIOUS_ENCRYPTION_SECRET: &str = "ENCRYPTION_SECRET_PREVIOUS";

/// A non-fatal configuration fallback warning (matches `ENVIRONMENT_CONFIG_WARNINGS`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigWarning {
    /// Environment variable name.
    pub key: String,
    /// Human-readable reason the default was used instead.
    pub message: String,
}

/// The settings this process found invalid, by name, as it read them
/// (Node's `getEnvironmentConfigWarnings`): OneUptime Health says them
/// (`invalid-environment-config`), never their values.
static INVALID_SETTINGS: std::sync::Mutex<BTreeSet<String>> =
    std::sync::Mutex::new(BTreeSet::new());

/// Records that the setting `key` was found invalid, and its default used
/// (`recordEnvironmentConfigWarning`).
pub fn record_invalid_setting(key: &str) {
    let key = key.trim();
    if key.is_empty() {
        return;
    }
    let mut settings = match INVALID_SETTINGS.lock() {
        Ok(settings) => settings,
        Err(poisoned) => poisoned.into_inner(),
    };
    settings.insert(key.to_string());
}

/// The settings this process found invalid so far, by name, sorted.
pub fn invalid_settings() -> Vec<String> {
    let settings = match INVALID_SETTINGS.lock() {
        Ok(settings) => settings,
        Err(poisoned) => poisoned.into_inner(),
    };
    settings.iter().cloned().collect()
}

/// `warning`, kept with the others and its setting recorded as invalid.
fn push_warning(warnings: &mut Vec<ConfigWarning>, warning: ConfigWarning) {
    record_invalid_setting(&warning.key);
    warnings.push(warning);
}

/// Whether outbound requests to user-configured endpoints must block RFC1918 /
/// CGNAT / ULA private addresses (matching Node's
/// `DataSourceEgressGuard.shouldBlockPrivateAddresses()`):
///
/// Always `true` when `billing_enabled` is `true` (OneUptime Cloud / multi-tenant
/// SaaS) — even when `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false` is explicitly
/// set in the environment — and otherwise `true` when
/// `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true`.
///
/// Always parses `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` first so an invalid
/// value still records a [`ConfigWarning`] into `warnings`.
pub fn should_block_private_addresses(
    env: &EnvSource,
    billing_enabled: bool,
    warnings: &mut Vec<ConfigWarning>,
) -> bool {
    let configured = env.parse_switch(
        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
        false,
        false,
        warnings,
    );
    billing_enabled || configured
}

/// A setting read from the file its `NAME_FILE` names. Its [`fmt::Display`] is what the log says
/// of it as a process starts, never what the file holds (`describeSecretFileRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretFileRead {
    /// The setting, such as `ENCRYPTION_SECRET`.
    pub setting: String,
    /// The file it was read from.
    pub path: String,
    /// The setting was set too, to another value, which the file's replaced.
    pub replaced_setting: bool,
}

impl fmt::Display for SecretFileRead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { setting, path, .. } = self;
        write!(
            f,
            "{setting} is read from {path}, the file {setting}_FILE names."
        )?;
        if self.replaced_setting {
            write!(f, " {setting} is set too, and is not used: the file wins.")?;
        }
        Ok(())
    }
}

/// The user this process runs as, by number, where the system says it.
fn own_user() -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        fs::metadata("/proc/self").ok().map(|own| own.uid())
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Why this process, which runs as `user`, cannot read the file of `setting`, and what helps.
fn unreadable_secret_file(setting: &str, error: &io::Error, user: Option<u32>) -> String {
    match (error.kind(), user) {
        (io::ErrorKind::PermissionDenied, Some(user)) => format!(
            "OneUptime runs as user {user}, which may not read that file ({error}). Let it: run sudo chown {user} on the file, on the server it is mounted from, or on Kubernetes set fsGroup: {user} in the pod's securityContext. Or remove {setting}_FILE to have OneUptime use {setting}."
        ),
        (_, user) => {
            let user = user.map_or_else(
                || "the user OneUptime runs as".to_string(),
                |user| format!("user {user}, which OneUptime runs as"),
            );
            format!(
                "OneUptime cannot read that file ({error}). Put {setting} in that file, readable by {user}, or remove {setting}_FILE to have OneUptime use {setting}."
            )
        }
    }
}

/// What the file `path` holds for `setting`, as it is.
fn secret_file_content(setting: &str, path: &str) -> Result<String, ConfigError> {
    let refused = |problem: String| ConfigError::SecretFile {
        setting: setting.to_string(),
        path: path.to_string(),
        problem,
    };
    let content = fs::read_to_string(path)
        .map_err(|error| refused(unreadable_secret_file(setting, &error, own_user())))?;
    if content.trim().is_empty() {
        return Err(refused(format!(
            "that file is empty. Put {setting} in it, or remove {setting}_FILE to have OneUptime use {setting}."
        )));
    }
    Ok(content)
}

/// Environment key-value store supporting dotenv loading and `*_FILE` secret expansion.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvSource {
    values: BTreeMap<String, String>,
    /// The settings read from files so far.
    secret_files: Vec<SecretFileRead>,
    /// PostgreSQL's password, where it was read from a file.
    database_password_file: Option<PasswordFile>,
    /// The files [`Self::load_dotenv_file`] has read.
    dotenv_files: Vec<PathBuf>,
}

impl EnvSource {
    /// Creates an empty `EnvSource`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an `EnvSource` from an iterator of key-value pairs.
    pub fn from_pairs<I, K, V>(iter: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        let mut values = BTreeMap::new();
        for (k, v) in iter {
            values.insert(k.into(), v.into());
        }
        Self {
            values,
            ..Self::default()
        }
    }

    /// Reads the current process environment and expands any `*_FILE` entries.
    pub fn from_process_env() -> Result<Self, ConfigError> {
        let mut source = Self::from_os_pairs(std::env::vars_os());
        source.expand_secret_files()?;
        Ok(source)
    }

    /// [`Self::from_process_env`] for a program that is given a `config.env`-style file: puts
    /// the settings of the file `path` into this process's environment first, so that they count
    /// too where the environment itself is read. One that is there already wins, as in
    /// [`Self::load_dotenv_file`].
    ///
    /// For the start of a program, while it has no other thread: that could read the environment
    /// just as it changes.
    pub fn from_process_env_and(path: &Path) -> Result<Self, ConfigError> {
        let mut file = Self::new();
        file.load_dotenv_file(path)?;
        for (name, value) in &file.values {
            // An environment holds no text with a NUL in it.
            let fits = !name.contains('\0') && !value.contains('\0');
            if fits && std::env::var_os(name).is_none() {
                std::env::set_var(name, value);
            }
        }
        let mut source = Self::from_process_env()?;
        source.dotenv_files = file.dotenv_files;
        Ok(source)
    }

    /// `from_pairs` for names and values as the operating system holds them.
    /// One that is not UTF-8 is read with U+FFFD for the bytes that are not,
    /// as Node's `process.env` reads it, instead of ending the process.
    pub fn from_os_pairs<I>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (OsString, OsString)>,
    {
        Self::from_pairs(
            pairs
                .into_iter()
                .map(|(name, value)| (lossy(&name), lossy(&value))),
        )
    }

    /// Loads key=value pairs from a `config.env`-style file (ignoring blank lines and `#` comments).
    /// Existing keys in `self` take precedence over file defaults. A file is read once: a pipe
    /// gives its settings no second time.
    pub fn load_dotenv_file(&mut self, path: &Path) -> Result<(), ConfigError> {
        if self.dotenv_files.iter().any(|read| read == path) {
            return Ok(());
        }
        let raw = fs::read_to_string(path).map_err(|err| ConfigError::FileRead {
            path: path.display().to_string(),
            reason: err.to_string(),
        })?;
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let stripped = trimmed.strip_prefix("export ").unwrap_or(trimmed).trim();
            if let Some((raw_key, raw_val)) = stripped.split_once('=') {
                let key = raw_key.trim();
                if key.is_empty() {
                    continue;
                }
                let val = unquote_env_value(raw_val.trim());
                self.values.entry(key.to_string()).or_insert(val);
            }
        }
        self.dotenv_files.push(path.to_path_buf());
        Ok(())
    }

    /// Exact list of settings eligible for `NAME_FILE` secret expansion, matching
    /// `SECRETS_READ_FROM_FILES` in `packages/Common/Server/Utils/SecretFiles.ts`
    /// plus `DATABASE_PASSWORD`.
    pub const SECRETS_READ_FROM_FILES: &[&str] = &[
        "DATABASE_PASSWORD",
        "ENCRYPTION_SECRET",
        "ENCRYPTION_SECRET_PREVIOUS",
        "ONEUPTIME_SECRET",
        "REGISTER_PROBE_KEY",
        "GLOBAL_RUNNER_KEY",
        "ONEUPTIME_RUNNER_KEY",
        "CLICKHOUSE_PASSWORD",
        "VALKEY_PASSWORD",
        "VALKEY_SENTINEL_PASSWORD",
        "GLOBAL_EMAIL_SMTP_PASSWORD",
        "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET",
        "GLOBAL_EMAIL_SENDGRID_API_KEY",
        "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY",
        "GLOBAL_EMAIL_MAILGUN_API_KEY",
        "GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN",
        "GLOBAL_EMAIL_RESEND_API_KEY",
        "GLOBAL_TWILIO_AUTH_TOKEN",
        "VAPID_PRIVATE_KEY",
        "LETS_ENCRYPT_ACCOUNT_KEY",
    ];

    /// Expands `NAME_FILE=/path/to/secret` into `NAME` for every setting in
    /// `SECRETS_READ_FROM_FILES`. When `NAME_FILE` is set, the file wins over `NAME`,
    /// and unreadable or empty files return an error, matching `SecretFiles.ts`.
    /// [`Self::secret_files_read`] then names each.
    pub fn expand_secret_files(&mut self) -> Result<(), ConfigError> {
        for &setting in Self::SECRETS_READ_FROM_FILES {
            let Some(path) = self.get_non_empty(&format!("{setting}_FILE")) else {
                continue;
            };
            let value = if setting == DATABASE_PASSWORD {
                let file = PasswordFile::open(&path, self.get(setting))?;
                let password = file.last();
                self.database_password_file = Some(file);
                password
            } else {
                secret_file_content(setting, &path)?.trim().to_string()
            };
            let read = SecretFileRead {
                setting: setting.to_string(),
                path,
                replaced_setting: self
                    .get_non_empty(setting)
                    .is_some_and(|given| given != value),
            };
            match self
                .secret_files
                .iter_mut()
                .find(|earlier| earlier.setting == read.setting)
            {
                // Read again, as after an `--env-file`: `NAME` holds the file's value by now, so
                // whether it held another is what the first read says.
                Some(earlier) if earlier.path == read.path => {}
                Some(earlier) => *earlier = read,
                None => self.secret_files.push(read),
            }
            self.values.insert(setting.to_string(), value);
        }
        Ok(())
    }

    /// The settings [`Self::expand_secret_files`] read from files, for the log of a process that
    /// starts.
    pub fn secret_files_read(&self) -> &[SecretFileRead] {
        &self.secret_files
    }

    /// The file PostgreSQL's password is in, once [`Self::expand_secret_files`] has read it. It
    /// may hold another by the next connection.
    pub fn database_password_file(&self) -> Option<&PasswordFile> {
        self.database_password_file.as_ref()
    }

    /// Inserts or overwrites a key-value entry.
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.values.insert(key.into(), value.into());
    }

    /// Gets the raw value for `key`, if present.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// Gets a trimmed non-empty string, or `None`.
    pub fn get_non_empty(&self, key: &str) -> Option<String> {
        self.get(key)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(ToString::to_string)
    }

    /// `ENCRYPTION_SECRET`, the key stored secrets are encrypted with and
    /// hashes are made with, or `None` when it is unset or empty.
    ///
    /// Read as the Node server read it (`process.env["ENCRYPTION_SECRET"]`):
    /// as it is set, spaces and line breaks included, so a key that ends in
    /// one still opens what Node encrypted with it. From the file
    /// `ENCRYPTION_SECRET_FILE` names when that is set: `expand_secret_files`
    /// reads it, trimmed, as Node's `SecretFiles.ts` did. Every reader of the
    /// key reads it here, so one key opens every stored secret.
    pub fn encryption_secret(&self) -> Option<String> {
        self.get_as_set(ENCRYPTION_SECRET)
    }

    /// The key stored secrets are encrypted with, and read by: [`Self::encryption_secret`], or
    /// [`DEFAULT_ENCRYPTION_SECRET`] on an installation that never set one.
    pub fn encryption_secret_or_default(&self) -> String {
        self.encryption_secret()
            .unwrap_or_else(|| DEFAULT_ENCRYPTION_SECRET.to_string())
    }

    /// `ENCRYPTION_SECRET_PREVIOUS`, the key a rotation replaces while it is
    /// under way, or `None` when it is unset or empty: read as it is set,
    /// as [`Self::encryption_secret`] reads the key itself.
    pub fn previous_encryption_secret(&self) -> Option<String> {
        self.get_as_set(PREVIOUS_ENCRYPTION_SECRET)
    }

    /// The value of `key` as it is set, or `None` when it is unset or empty
    /// (JavaScript's `process.env[key] || null`).
    fn get_as_set(&self, key: &str) -> Option<String> {
        self.get(key)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
    }

    /// The release this process runs, as Node's `AppVersion` read it:
    /// `APP_VERSION`, which the image sets from the release, else
    /// [`BUILD_VERSION`] - the crates' version, which
    /// `Scripts/Install/SyncPackageVersions.js` keeps at `VERSION` (#14399).
    pub fn app_version(&self) -> String {
        self.get_non_empty("APP_VERSION")
            .unwrap_or_else(|| BUILD_VERSION.to_string())
    }

    /// Parses a strict integer (`/^-?\d+$/`) with optional inclusive `[min, max]` bounds.
    /// Records a warning and returns `default` if invalid.
    pub fn parse_int(
        &self,
        key: &str,
        default: i64,
        min: Option<i64>,
        max: Option<i64>,
        warnings: &mut Vec<ConfigWarning>,
    ) -> i64 {
        let Some(raw) = self.get_non_empty(key) else {
            return default;
        };
        if !is_strict_integer(&raw) {
            push_warning(
                warnings,
                ConfigWarning {
                    key: key.to_string(),
                    message: format!("invalid integer '{raw}', falling back to {default}"),
                },
            );
            return default;
        }
        let Ok(parsed) = raw.parse::<i64>() else {
            push_warning(
                warnings,
                ConfigWarning {
                    key: key.to_string(),
                    message: format!("integer out of range '{raw}', falling back to {default}"),
                },
            );
            return default;
        };
        if min.is_some_and(|lo| parsed < lo) {
            push_warning(
                warnings,
                ConfigWarning {
                    key: key.to_string(),
                    message: format!("value {parsed} below minimum, falling back to {default}"),
                },
            );
            return default;
        }
        if max.is_some_and(|hi| parsed > hi) {
            push_warning(
                warnings,
                ConfigWarning {
                    key: key.to_string(),
                    message: format!("value {parsed} above maximum, falling back to {default}"),
                },
            );
            return default;
        }
        parsed
    }

    /// Parses a TCP port (`1..=65535`), rejecting Kubernetes `tcp://...` service variables
    /// (matches `parsePortEnvVar`).
    pub fn parse_port(&self, key: &str, default: u16, warnings: &mut Vec<ConfigWarning>) -> u16 {
        let Some(raw) = self.get_non_empty(key) else {
            return default;
        };
        if raw.contains("://") {
            push_warning(
                warnings,
                ConfigWarning {
                    key: key.to_string(),
                    message: format!(
                        "ignoring service URI '{raw}' for port setting, falling back to {default}"
                    ),
                },
            );
            return default;
        }
        let parsed = self.parse_int(key, i64::from(default), Some(1), Some(65535), warnings);
        u16::try_from(parsed).unwrap_or(default)
    }

    /// Reads a switch, by the one rule the Settings Reference, `npm run config
    /// -- check` and Settings > Configuration know too: unset or blank is
    /// `default`; `true` or `false`, in any case and with spaces around
    /// unless `exact`; anything else is `default`, with a warning. `default`
    /// and `exact` are what the list of settings says of it.
    pub fn parse_switch(
        &self,
        key: &str,
        default: bool,
        exact: bool,
        warnings: &mut Vec<ConfigWarning>,
    ) -> bool {
        let Some(raw) = self.get(key).filter(|raw| !js::trim(raw).is_empty()) else {
            return default;
        };
        let value = if exact {
            raw.to_string()
        } else {
            js::trim(raw).to_lowercase()
        };
        match value.as_str() {
            "true" => true,
            "false" => false,
            _ => {
                let default_value = if default { "true" } else { "false" };
                push_warning(
                    warnings,
                    switch_not_understood(key, raw, exact, Some(default_value)),
                );
                default
            }
        }
    }

    /// Whether the switch `name` of the list of settings is on, by what the
    /// list says of it ([`settings_list::is_switch_on`]). The start says in
    /// the log what cannot be read ([`switches_not_understood`]).
    pub fn is_switch_on(&self, name: &str) -> bool {
        settings_list::is_switch_on(name, self.get(name))
    }

    /// Reads one of `choices`, written exactly, as the Node release's
    /// `parseEnumEnvVar(..., { isExact: true })` does: unset or blank is the
    /// first choice; anything else is the first choice, with Node's warning.
    pub fn parse_exact_choice<'a>(
        &self,
        key: &str,
        choices: &[&'a str],
        warnings: &mut Vec<ConfigWarning>,
    ) -> &'a str {
        let default = choices.first().copied().unwrap_or_default();
        let Some(raw) = self.get(key).filter(|raw| !js::trim(raw).is_empty()) else {
            return default;
        };
        if let Some(choice) = choices.iter().find(|choice| **choice == raw) {
            return choice;
        }
        push_warning(
            warnings,
            choice_not_understood(key, raw, choices, ", exactly as written", default),
        );
        default
    }

    /// How people reach this server (`HTTP_PROTOCOL`): `https` where the setting says exactly
    /// that, else `http`, for every address of this server that anything here builds. The server
    /// warns of any other spelling as it starts.
    pub fn http_protocol(&self) -> &'static str {
        self.parse_exact_choice("HTTP_PROTOCOL", &["http", "https"], &mut Vec::new())
    }

    /// This server's address (`HTTP_PROTOCOL` and `HOST`), without a slash at its end.
    pub fn server_address(&self) -> String {
        let host = self.get_non_empty("HOST");
        let host = host.as_deref().unwrap_or("localhost");
        format!("{}://{}", self.http_protocol(), host.trim_end_matches('/'))
    }

    /// Whether this server orders the certificates of custom domains itself
    /// (`issuesFreeCustomDomainCertificates`). Where it does not, they are up to the
    /// installation's own proxy.
    pub fn issues_free_custom_domain_certificates(&self) -> bool {
        self.get("LETS_ENCRYPT_ACCOUNT_KEY")
            .is_some_and(|key| !key.trim().is_empty())
            || self.is_switch_on("PROVISION_SSL")
            || self
                .get("CUSTOM_DOMAIN_CERTIFICATES")
                .is_some_and(|value| value.trim().eq_ignore_ascii_case("letsencrypt"))
    }

    /// Parses an enum string against a list of allowed lowercase values.
    pub fn parse_enum<'a>(
        &self,
        key: &str,
        allowed: &[&'a str],
        default: &'a str,
        warnings: &mut Vec<ConfigWarning>,
    ) -> &'a str {
        let Some(raw) = self.get_non_empty(key) else {
            return default;
        };
        let lower = raw.to_ascii_lowercase();
        for &candidate in allowed {
            if candidate == lower {
                return candidate;
            }
        }
        push_warning(
            warnings,
            choice_not_understood(key, &raw, allowed, "", default),
        );
        default
    }
}

/// What is said of the setting `key` that is set to `raw`, where it takes one of `choices`,
/// written as `how` says: what is used instead.
fn choice_not_understood(
    key: &str,
    raw: &str,
    choices: &[&str],
    how: &str,
    default: &str,
) -> ConfigWarning {
    let listed = match choices.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => choices.join(""),
    };
    let instead = if default.is_empty() {
        "It is not used.".to_string()
    } else {
        format!("Falling back to default {default}.")
    };
    ConfigWarning {
        key: key.to_string(),
        message: format!(
            "Invalid environment variable {key}=\"{raw}\" (expected {listed}{how}). {instead}"
        ),
    }
}

fn unquote_env_value(raw: &str) -> String {
    if raw.len() >= 2
        && ((raw.starts_with('"') && raw.ends_with('"'))
            || (raw.starts_with('\'') && raw.ends_with('\'')))
    {
        raw[1..raw.len() - 1].to_string()
    } else {
        raw.to_string()
    }
}

fn is_strict_integer(raw: &str) -> bool {
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Node's overall shutdown deadline when `GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS`
/// is not set (`DEFAULT_GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS`): within the 60
/// seconds Kubernetes gives a pod to stop by default.
const DEFAULT_SHUTDOWN_OVERALL_TIMEOUT_MS: u64 = 45_000;

/// The shortest overall shutdown deadline Node takes; a shorter one is raised to it.
const MIN_SHUTDOWN_OVERALL_TIMEOUT_MS: u64 = 5_000;

/// The longest overall shutdown deadline Node takes; a longer one is lowered to it.
const MAX_SHUTDOWN_OVERALL_TIMEOUT_MS: u64 = 300_000;

/// The largest integer a JavaScript number holds exactly (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// A shutdown deadline in milliseconds, read as Node's `GracefulShutdown`
/// reads one (`parseClampedShutdownTimeoutMs`): unset or blank is `default`;
/// a value that is not digits alone once trimmed, or is more than a
/// JavaScript number holds exactly, is `default`, with Node's warning; any
/// other is clamped to `[min, max]`, without one.
fn shutdown_timeout_ms(
    env: &EnvSource,
    key: &str,
    default: u64,
    (min, max): (u64, u64),
    warnings: &mut Vec<ConfigWarning>,
) -> u64 {
    let raw = env.get(key).unwrap_or_default();
    let trimmed = js::trim(raw);
    if trimmed.is_empty() {
        return default;
    }
    let invalid = if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        match trimmed.parse::<u64>() {
            Ok(ms) if ms <= MAX_SAFE_INTEGER => return ms.clamp(min, max),
            _ => format!("GracefulShutdown: invalid {key}=\"{raw}\". Using default {default}ms."),
        }
    } else {
        format!(
            "GracefulShutdown: invalid {key}=\"{raw}\" (expected integer milliseconds). Using default {default}ms."
        )
    };
    push_warning(
        warnings,
        ConfigWarning {
            key: key.to_string(),
            message: invalid,
        },
    );
    default
}

/// Node's `parseIntEnvVar(name, default, { min })`: plain decimal digits,
/// with an optional `-` and JavaScript's spaces around them, for a safe
/// integer from `min` up. Unset or blank is `default`; anything else keeps
/// `default`, with Node's warning.
pub fn parse_int_env_var(
    env: &EnvSource,
    name: &str,
    default: u64,
    min: u64,
    warnings: &mut Vec<ConfigWarning>,
) -> u64 {
    let Some(raw) = env.get(name).filter(|raw| !js::trim(raw).is_empty()) else {
        return default;
    };
    let trimmed = js::trim(raw);
    let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let reason = if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        format!("expected an integer >= {min}")
    } else {
        let safe = trimmed
            .parse::<i64>()
            .ok()
            .filter(|value| value.unsigned_abs() <= MAX_SAFE_INTEGER);
        match safe {
            None => "integer is out of safe range".to_string(),
            Some(value) if value < 0 || value.unsigned_abs() < min => {
                format!("must be at least {min}")
            }
            Some(value) => return value.unsigned_abs(),
        }
    };
    push_warning(
        warnings,
        ConfigWarning {
            key: name.to_string(),
            message: format!(
                "Invalid environment variable {name}=\"{raw}\" ({reason}). Falling back to default {default}."
            ),
        },
    );
    default
}

/// Node's `parseNumberEnvVar(name, default, { min })`: a number written as a number - `1.5`,
/// `0.25`, `1e3` - from `min` up. Unset or blank is `default`; anything else keeps `default`,
/// with Node's warning, as does a number below `min`.
pub fn parse_number_env_var(
    env: &EnvSource,
    name: &str,
    default: f64,
    min: f64,
    warnings: &mut Vec<ConfigWarning>,
) -> f64 {
    let Some(raw) = env.get(name).filter(|raw| !js::trim(raw).is_empty()) else {
        return default;
    };
    let value = js::number(raw);
    let reason = if !value.is_finite() {
        "expected a number".to_string()
    } else if value < min {
        format!("must be at least {}", js_number_text(min))
    } else {
        return value;
    };
    push_warning(
        warnings,
        ConfigWarning {
            key: name.to_string(),
            message: format!(
                "Invalid environment variable {name}=\"{raw}\" ({reason}). Falling back to default {}.",
                js_number_text(default)
            ),
        },
    );
    default
}

/// A number as JavaScript's `String(value)` writes it in a message: `100`, `0.25`.
fn js_number_text(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// How many checked monitors a project on the Free plan may have
/// (`ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`, Node's
/// `AllowedActiveMonitorCountInFreePlan`): an integer from 0, else 10, with
/// Node's warning. The core routes and the platform's both read it here, so
/// both hold a project to the same count.
pub fn free_plan_active_monitor_limit(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> u64 {
    parse_int_env_var(
        env,
        "ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN",
        10,
        0,
        warnings,
    )
}

/// The shortest wait for one part of the shutdown Node takes
/// (`MIN_GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS`); a shorter one is raised to it.
const MIN_SHUTDOWN_HANDLER_TIMEOUT_MS: u64 = 1_000;

/// The longest wait for one part of the shutdown Node takes
/// (`MAX_GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS`); a longer one is lowered to it.
const MAX_SHUTDOWN_HANDLER_TIMEOUT_MS: u64 = 120_000;

/// `GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS`: how long one part of the
/// shutdown - the open HTTP connections, the OTLP/gRPC and MQTT listeners -
/// may take, as Node's `GracefulShutdown` read it: clamped to 1 to 120
/// seconds and never past the whole shutdown's `overall_ms`. `None` when it
/// is unset or not a number (with Node's warning), where the server keeps
/// its own 5 seconds.
pub fn graceful_shutdown_handler_timeout_ms(
    env: &EnvSource,
    overall_ms: u64,
    warnings: &mut Vec<ConfigWarning>,
) -> Option<u64> {
    let key = "GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS";
    let before = warnings.len();
    let unset = u64::MAX;
    let ms = shutdown_timeout_ms(
        env,
        key,
        unset,
        (
            MIN_SHUTDOWN_HANDLER_TIMEOUT_MS,
            MAX_SHUTDOWN_HANDLER_TIMEOUT_MS,
        ),
        warnings,
    );
    (ms != unset && warnings.len() == before).then(|| ms.min(overall_ms))
}

/// Supported `oneuptime` process roles (`APP_ROLE` / `--role`), matching
/// `packages/App/Utils/AppRole.ts` plus Rust multi-role binary extensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppRole {
    /// All core backend feature sets (default).
    All,
    /// API & frontend serving without background workers.
    Api,
    /// Telemetry ingestion role (`["telemetry"]`).
    Ingest,
    /// Telemetry writer role (`["telemetry"]`).
    TelemetryWriter,
    /// Background workers, workflow, and runbook execution.
    Worker,
    /// High-priority worker role (`["workers"]`).
    CriticalWorker,
    /// Status-page serving (`["frontend", "identity", "base-api"]`).
    StatusPage,
    /// Native probe daemon role.
    Probe,
    /// Marketing site & blog (`ou-home`) role.
    Home,
}

impl AppRole {
    /// Parses a role string (trimmed, ASCII case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "api" => Some(Self::Api),
            "ingest" => Some(Self::Ingest),
            "telemetry-writer" => Some(Self::TelemetryWriter),
            "worker" => Some(Self::Worker),
            "critical-worker" => Some(Self::CriticalWorker),
            "status-page" => Some(Self::StatusPage),
            "probe" => Some(Self::Probe),
            "home" => Some(Self::Home),
            _ => None,
        }
    }

    /// Canonical kebab-case string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Api => "api",
            Self::Ingest => "ingest",
            Self::TelemetryWriter => "telemetry-writer",
            Self::Worker => "worker",
            Self::CriticalWorker => "critical-worker",
            Self::StatusPage => "status-page",
            Self::Probe => "probe",
            Self::Home => "home",
        }
    }

    /// Returns the default enabled feature sets for this role.
    pub fn default_features(self) -> Vec<FeatureSet> {
        match self {
            Self::All => FeatureSet::all_app_features().to_vec(),
            Self::Api => vec![
                FeatureSet::Identity,
                FeatureSet::Notification,
                FeatureSet::BaseApi,
                FeatureSet::Mcp,
                FeatureSet::Frontend,
                FeatureSet::Docs,
                FeatureSet::Install,
                FeatureSet::ApiReference,
            ],
            Self::Ingest | Self::TelemetryWriter => vec![FeatureSet::Telemetry],
            Self::Worker => vec![
                FeatureSet::Workers,
                FeatureSet::Workflow,
                FeatureSet::Runbook,
            ],
            Self::CriticalWorker => vec![FeatureSet::Workers],
            Self::StatusPage => vec![
                FeatureSet::Frontend,
                FeatureSet::Identity,
                FeatureSet::BaseApi,
            ],
            Self::Probe => vec![FeatureSet::Probe],
            Self::Home => vec![FeatureSet::Home],
        }
    }
}

impl fmt::Display for AppRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Feature sets matching `AppFeatureSetName` in `packages/App/Index.ts` plus Rust roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FeatureSet {
    /// Identity & SSO routes.
    Identity,
    /// Notification delivery & templates.
    Notification,
    /// Generic CRUD BaseAPI routes.
    BaseApi,
    /// Model Context Protocol server.
    Mcp,
    /// Frontend static app hosting.
    Frontend,
    /// Documentation site.
    Docs,
    /// Install scripts & routes.
    Install,
    /// API reference site.
    ApiReference,
    /// Background workers.
    Workers,
    /// Telemetry ingest & query APIs.
    Telemetry,
    /// Workflow engine.
    Workflow,
    /// Runbook engine.
    Runbook,
    /// Native probe runner.
    Probe,
    /// Marketing & blog site (`ou-home`).
    Home,
}

impl FeatureSet {
    /// Returns the 12 core `packages/App` feature sets in exact boot order.
    pub fn all_app_features() -> &'static [Self] {
        &[
            Self::Identity,
            Self::Notification,
            Self::BaseApi,
            Self::Mcp,
            Self::Frontend,
            Self::Docs,
            Self::Install,
            Self::ApiReference,
            Self::Workers,
            Self::Telemetry,
            Self::Workflow,
            Self::Runbook,
        ]
    }

    /// Parses a feature set name (trimmed, ASCII case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "identity" => Some(Self::Identity),
            "notification" => Some(Self::Notification),
            "base-api" => Some(Self::BaseApi),
            "mcp" => Some(Self::Mcp),
            "frontend" => Some(Self::Frontend),
            "docs" => Some(Self::Docs),
            "install" => Some(Self::Install),
            "api-reference" => Some(Self::ApiReference),
            "workers" => Some(Self::Workers),
            "telemetry" => Some(Self::Telemetry),
            "workflow" => Some(Self::Workflow),
            "runbook" => Some(Self::Runbook),
            "probe" => Some(Self::Probe),
            "home" => Some(Self::Home),
            _ => None,
        }
    }

    /// Canonical kebab-case string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Identity => "identity",
            Self::Notification => "notification",
            Self::BaseApi => "base-api",
            Self::Mcp => "mcp",
            Self::Frontend => "frontend",
            Self::Docs => "docs",
            Self::Install => "install",
            Self::ApiReference => "api-reference",
            Self::Workers => "workers",
            Self::Telemetry => "telemetry",
            Self::Workflow => "workflow",
            Self::Runbook => "runbook",
            Self::Probe => "probe",
            Self::Home => "home",
        }
    }
}

/// Validated runtime configuration parsed from `config.env` / environment variables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    /// Active process role (`APP_ROLE` or CLI override).
    pub role: AppRole,
    /// Active feature sets (`ENABLED_FEATURES` override, else role defaults).
    pub enabled_features: BTreeSet<FeatureSet>,
    /// The address the HTTP port is opened on (`BIND_HOST`, default [`EVERY_ADDRESS`]).
    pub bind_host: String,
    /// HTTP listen port (`PORT` / `HOME_PORT` for home role; default `3002` or `1444`).
    pub port: u16,
    /// Public host (`HOST`, default `"localhost"`).
    pub host: String,
    /// Public HTTP scheme (`HTTP_PROTOCOL`, `"http"` or `"https"`).
    pub http_protocol: String,
    /// Product display name (`PRODUCT_NAME`, default `"OneUptime"`).
    pub product_name: String,
    /// Optional PostgreSQL connection URL or assembled host/port/db config.
    pub database_host: Option<String>,
    /// PostgreSQL port (default `5432`).
    pub database_port: u16,
    /// PostgreSQL database name (default `"oneuptimedb"`, as the Node release's).
    pub database_name: String,
    /// Optional ClickHouse host.
    pub clickhouse_host: Option<String>,
    /// ClickHouse HTTP port (default `8123`).
    pub clickhouse_port: u16,
    /// Optional Valkey/Redis host (when set, enables HA cache/lock/pubsub mode).
    pub valkey_host: Option<String>,
    /// Valkey/Redis port (default `6379`).
    pub valkey_port: u16,
    /// Whether schema migrations run on boot (`RUN_DATABASE_MIGRATIONS_ON_BOOT`, default `true`).
    pub run_database_migrations_on_boot: bool,
    /// Whether queue workers are disabled (`DISABLE_QUEUE_WORKERS`, default `false`).
    pub disable_queue_workers: bool,
    /// Percent of completed incident and alert investigations that keep an `AIRunRecording`
    /// (`AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT`, `0..=100`, default `0`).
    pub ai_investigation_recording_sample_percent: u8,
    /// Overall graceful shutdown deadline in milliseconds
    /// (`GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS`), as Node reads it: default
    /// `45_000`, clamped to `5_000..=300_000`.
    pub graceful_shutdown_timeout_ms: u64,
    /// Structured JSON log output (`LOG_FORMAT=json`).
    pub json_logs: bool,
    /// Non-fatal parse warnings collected while reading settings.
    pub warnings: Vec<ConfigWarning>,
}

impl AppConfig {
    /// Loads and validates `AppConfig` from an `EnvSource`, with an optional CLI role override.
    pub fn from_env(
        env: &EnvSource,
        role_override: Option<AppRole>,
        port_override: Option<u16>,
    ) -> Result<Self, ConfigError> {
        let mut warnings = Vec::new();

        let role = match role_override {
            Some(explicit) => explicit,
            None => match env.get_non_empty("APP_ROLE") {
                Some(raw) => match AppRole::parse(&raw) {
                    Some(parsed) => parsed,
                    None => {
                        push_warning(
                            &mut warnings,
                            ConfigWarning {
                                key: "APP_ROLE".to_string(),
                                message: format!(
                                    "unrecognized APP_ROLE '{raw}', falling back to 'all'"
                                ),
                            },
                        );
                        AppRole::All
                    }
                },
                None => AppRole::All,
            },
        };

        let enabled_features = match env.get_non_empty("ENABLED_FEATURES") {
            Some(raw) => {
                let mut set = BTreeSet::new();
                for token in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    match FeatureSet::parse(token) {
                        Some(fs) => {
                            set.insert(fs);
                        }
                        None => {
                            return Err(ConfigError::InvalidValue {
                                key: "ENABLED_FEATURES".to_string(),
                                reason: format!("unknown feature set '{token}'"),
                            });
                        }
                    }
                }
                set
            }
            None => role.default_features().into_iter().collect(),
        };

        let default_port = if role == AppRole::Home { 1444 } else { 3002 };
        let port = match port_override {
            Some(p) => {
                if p == 0 {
                    return Err(ConfigError::InvalidValue {
                        key: "PORT".to_string(),
                        reason: "port must be between 1 and 65535".to_string(),
                    });
                }
                p
            }
            None => {
                if role == AppRole::Home && env.get_non_empty("PORT").is_none() {
                    env.parse_port("HOME_PORT", default_port, &mut warnings)
                } else {
                    env.parse_port("PORT", default_port, &mut warnings)
                }
            }
        };

        let bind_host = env
            .get_non_empty("BIND_HOST")
            .unwrap_or_else(|| EVERY_ADDRESS.to_string());
        let host = env
            .get_non_empty("HOST")
            .unwrap_or_else(|| "localhost".to_string());
        let http_protocol = env
            .parse_exact_choice("HTTP_PROTOCOL", &["http", "https"], &mut warnings)
            .to_string();
        let product_name = env
            .get_non_empty("PRODUCT_NAME")
            .unwrap_or_else(|| "OneUptime".to_string());

        let database_host = env.get_non_empty("DATABASE_HOST");
        let database_port = env.parse_port("DATABASE_PORT", 5432, &mut warnings);
        let database_name = env
            .get_non_empty("DATABASE_NAME")
            .unwrap_or_else(|| "oneuptimedb".to_string());

        let clickhouse_host = env.get_non_empty("CLICKHOUSE_HOST");
        let clickhouse_port = env.parse_port("CLICKHOUSE_PORT", 8123, &mut warnings);

        let valkey_host = env
            .get_non_empty("VALKEY_HOST")
            .or_else(|| env.get_non_empty("REDIS_HOST"));
        let valkey_port = if env.get_non_empty("VALKEY_PORT").is_some() {
            env.parse_port("VALKEY_PORT", 6379, &mut warnings)
        } else {
            env.parse_port("REDIS_PORT", 6379, &mut warnings)
        };

        let run_database_migrations_on_boot = env.parse_switch(
            "RUN_DATABASE_MIGRATIONS_ON_BOOT",
            true,
            false,
            &mut warnings,
        );
        let disable_queue_workers =
            env.parse_switch("DISABLE_QUEUE_WORKERS", false, false, &mut warnings);
        let ai_investigation_recording_sample_percent = u8::try_from(env.parse_int(
            AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT,
            0,
            Some(0),
            Some(100),
            &mut warnings,
        ))
        .unwrap_or(0);

        let graceful_shutdown_timeout_ms = shutdown_timeout_ms(
            env,
            "GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS",
            DEFAULT_SHUTDOWN_OVERALL_TIMEOUT_MS,
            (
                MIN_SHUTDOWN_OVERALL_TIMEOUT_MS,
                MAX_SHUTDOWN_OVERALL_TIMEOUT_MS,
            ),
            &mut warnings,
        );

        let log_format = env.parse_enum("LOG_FORMAT", &["text", "json"], "text", &mut warnings);
        let json_logs = log_format == "json";

        Ok(Self {
            role,
            enabled_features,
            bind_host,
            port,
            host,
            http_protocol,
            product_name,
            database_host,
            database_port,
            database_name,
            clickhouse_host,
            clickhouse_port,
            valkey_host,
            valkey_port,
            run_database_migrations_on_boot,
            disable_queue_workers,
            ai_investigation_recording_sample_percent,
            graceful_shutdown_timeout_ms,
            json_logs,
            warnings,
        })
    }

    /// Returns `true` if `feature` is active in this process.
    pub fn is_feature_enabled(&self, feature: FeatureSet) -> bool {
        self.enabled_features.contains(&feature)
    }

    /// Returns `true` if Valkey/Redis HA mode is configured.
    pub fn has_valkey_configured(&self) -> bool {
        self.valkey_host.is_some()
    }

    /// Returns the public base URL (`{http_protocol}://{host}`).
    pub fn base_url(&self) -> String {
        format!("{}://{}", self.http_protocol, self.host)
    }
}

/// `text`, with U+FFFD for the bytes that are not UTF-8.
fn lossy(text: &OsStr) -> String {
    text.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    impl AppConfig {
        /// Returns `true` when worker role runs without the notification feature set.
        fn needs_notification_hooks(&self) -> bool {
            self.is_feature_enabled(FeatureSet::Workers)
                && !self.is_feature_enabled(FeatureSet::Notification)
        }

        /// Returns `true` when worker role runs without the docs feature set.
        fn needs_docs_reader(&self) -> bool {
            self.is_feature_enabled(FeatureSet::Workers)
                && !self.is_feature_enabled(FeatureSet::Docs)
        }

        /// Returns `true` when worker role runs without the runbook feature set.
        fn needs_runbook_hooks(&self) -> bool {
            self.is_feature_enabled(FeatureSet::Workers)
                && !self.is_feature_enabled(FeatureSet::Runbook)
        }
    }

    /// People reach a server over https where `HTTP_PROTOCOL` says exactly `https`, else over
    /// http, for every address of the server. Another spelling is said as the server starts.
    #[test]
    fn a_server_is_reached_over_https_only_where_its_settings_say_exactly_that(
    ) -> Result<(), ConfigError> {
        for (setting, protocol, is_said) in [
            (None, "http", false),
            (Some(""), "http", false),
            (Some("http"), "http", false),
            (Some("https"), "https", false),
            (Some("HTTPS"), "http", true),
            (Some("https://"), "http", true),
        ] {
            let mut env = EnvSource::from_pairs([("HOST", "oneuptime.example.com/")]);
            if let Some(setting) = setting {
                env.set("HTTP_PROTOCOL", setting);
            }
            assert_eq!(env.http_protocol(), protocol, "{setting:?}");
            let address = format!("{protocol}://oneuptime.example.com");
            assert_eq!(env.server_address(), address, "{setting:?}");
            let config = AppConfig::from_env(&env, None, None)?;
            assert_eq!(config.http_protocol, protocol, "{setting:?}");
            let said = config
                .warnings
                .iter()
                .any(|said| said.key == "HTTP_PROTOCOL");
            assert_eq!(said, is_said, "{setting:?}");
        }
        assert_eq!(EnvSource::new().server_address(), "http://localhost");
        Ok(())
    }

    /// A number setting is read as Node's `parseNumberEnvVar` reads it: a number from its
    /// minimum, else its default with Node's warning; unset or blank, its default quietly.
    #[test]
    fn a_number_setting_is_a_number_from_its_minimum_else_its_default() {
        let env = EnvSource::from_pairs([
            ("PRICE", " 0.25 "),
            ("BLANK", "  "),
            ("WORDS", "cheap"),
            ("BELOW", "-1"),
            ("EXPONENT", "1e3"),
        ]);
        let mut warnings = Vec::new();
        assert_eq!(
            parse_number_env_var(&env, "PRICE", 1.0, 0.0, &mut warnings),
            0.25
        );
        assert_eq!(
            parse_number_env_var(&env, "EXPONENT", 1.0, 0.0, &mut warnings),
            1000.0
        );
        assert_eq!(
            parse_number_env_var(&env, "BLANK", 1.0, 0.0, &mut warnings),
            1.0
        );
        assert_eq!(
            parse_number_env_var(&env, "UNSET", 0.5, 0.0, &mut warnings),
            0.5
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            parse_number_env_var(&env, "WORDS", 100.0, 0.0, &mut warnings),
            100.0
        );
        assert_eq!(
            parse_number_env_var(&env, "BELOW", 0.25, 0.0, &mut warnings),
            0.25
        );
        assert_eq!(
            warnings
                .iter()
                .map(|warning| warning.message.as_str())
                .collect::<Vec<_>>(),
            vec![
                "Invalid environment variable WORDS=\"cheap\" (expected a number). Falling back to default 100.",
                "Invalid environment variable BELOW=\"-1\" (must be at least 0). Falling back to default 0.25.",
            ]
        );
    }

    /// The release a process says it runs: `APP_VERSION` as the image sets
    /// it, trimmed, else the crates' own version - never an empty one.
    #[test]
    fn app_version_is_app_version_else_the_build_version() {
        let set = EnvSource::from_pairs([("APP_VERSION", " 18.8.1 ")]);
        assert_eq!(set.app_version(), "18.8.1");
        let blank = EnvSource::from_pairs([("APP_VERSION", "  ")]);
        assert_eq!(blank.app_version(), BUILD_VERSION);
        assert_eq!(EnvSource::new().app_version(), BUILD_VERSION);
        assert!(!BUILD_VERSION.is_empty());
    }

    /// The crates' version is the repository's `VERSION`, which
    /// `SyncPackageVersions.js` writes into both workspaces (#14399): a
    /// release whose crates kept the last version said it was the last one.
    #[test]
    fn build_version_is_the_repository_version() {
        let version_file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../VERSION");
        if let Ok(raw) = fs::read_to_string(version_file) {
            assert_eq!(BUILD_VERSION, raw.trim());
        }
    }

    /// The overall shutdown deadline, and its warning, for `raw`.
    fn shutdown_deadline(raw: Option<&str>) -> Result<(u64, Vec<String>), ConfigError> {
        let pairs = raw.map(|raw| ("GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS", raw));
        let config = AppConfig::from_env(&EnvSource::from_pairs(pairs), None, None)?;
        let warnings = config.warnings.into_iter().map(|w| w.message).collect();
        Ok((config.graceful_shutdown_timeout_ms, warnings))
    }

    #[test]
    fn graceful_shutdown_handler_timeout_ms_bounds_each_part_of_the_shutdown() {
        let read = |raw: Option<&str>, overall: u64| {
            let env =
                EnvSource::from_pairs(raw.map(|raw| ("GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS", raw)));
            let mut warnings = Vec::new();
            (
                graceful_shutdown_handler_timeout_ms(&env, overall, &mut warnings),
                warnings.len(),
            )
        };
        assert_eq!(read(None, 45_000), (None, 0));
        assert_eq!(read(Some(""), 45_000), (None, 0));
        assert_eq!(read(Some("15000"), 45_000), (Some(15_000), 0));
        // Clamped to 1 to 120 seconds, and never past the whole shutdown.
        assert_eq!(read(Some("10"), 45_000), (Some(1_000), 0));
        assert_eq!(read(Some("300000"), 300_000), (Some(120_000), 0));
        assert_eq!(read(Some("60000"), 45_000), (Some(45_000), 0));
        // Not a number: Node's warning, and the server's own wait.
        assert_eq!(read(Some("15s"), 45_000), (None, 1));
    }

    #[test]
    fn ai_investigation_recording_sample_percent_reads_whole_percent_or_warns(
    ) -> Result<(), ConfigError> {
        let load = |raw: Option<&str>| -> Result<(u8, bool), ConfigError> {
            let pairs = raw.map(|raw| (AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT, raw));
            let config = AppConfig::from_env(&EnvSource::from_pairs(pairs), None, None)?;
            let warned = config
                .warnings
                .iter()
                .any(|w| w.key == AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT);
            Ok((config.ai_investigation_recording_sample_percent, warned))
        };

        for raw in [None, Some(""), Some("  ")] {
            assert_eq!(load(raw)?, (0, false), "{raw:?}");
        }
        for (raw, expected) in [("0", 0), ("1", 1), ("5", 5), (" 25 ", 25), ("100", 100)] {
            assert_eq!(load(Some(raw))?, (expected, false), "{raw}");
        }
        for raw in ["-1", "101", "2.5", "5%", "ten", "1e2"] {
            assert_eq!(load(Some(raw))?, (0, true), "{raw}");
        }
        Ok(())
    }

    /// `GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS` reads as Node's
    /// `GracefulShutdown.resolveTimeoutsFromEnv` reads it: the cases of
    /// Node's tests, then its reader's edges.
    #[test]
    fn the_shutdown_deadline_is_read_as_node_reads_it() -> Result<(), ConfigError> {
        let none: Vec<String> = Vec::new();
        // Node's tests: the default, an override, and both clamps.
        assert_eq!(shutdown_deadline(None)?, (45_000, none.clone()));
        assert_eq!(shutdown_deadline(Some("55000"))?, (55_000, none.clone()));
        assert_eq!(shutdown_deadline(Some("10000"))?, (10_000, none.clone()));
        assert_eq!(shutdown_deadline(Some("1000"))?, (5_000, none.clone()));
        assert_eq!(shutdown_deadline(Some("9999999"))?, (300_000, none.clone()));
        let (abc, said) = shutdown_deadline(Some("abc"))?;
        assert_eq!(abc, 45_000);
        assert_eq!(said, ["GracefulShutdown: invalid GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS=\"abc\" (expected integer milliseconds). Using default 45000ms."]);

        // Blank is unset, silently; white space is trimmed as JavaScript trims it.
        assert_eq!(shutdown_deadline(Some(" \t "))?, (45_000, none.clone()));
        assert_eq!(
            shutdown_deadline(Some("\u{a0}60000\u{feff}"))?,
            (60_000, none.clone())
        );
        assert_eq!(shutdown_deadline(Some("007000"))?, (7_000, none.clone()));
        assert_eq!(shutdown_deadline(Some("0"))?, (5_000, none.clone()));
        // Digits alone: no sign, unit, fraction or exponent.
        for raw in ["30s", "-6000", "+6000", "6000.0", "6e4", "6_000"] {
            let (ms, said) = shutdown_deadline(Some(raw))?;
            assert_eq!(ms, 45_000, "{raw}");
            assert_eq!(said, [format!("GracefulShutdown: invalid GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS=\"{raw}\" (expected integer milliseconds). Using default 45000ms.")]);
        }
        // Up to the largest integer a JavaScript number holds exactly, then
        // the default, the untrimmed value in the warning.
        let safe = "9007199254740991";
        assert_eq!(shutdown_deadline(Some(safe))?, (300_000, none));
        for raw in [" 9007199254740992", "99999999999999999999999"] {
            let (ms, said) = shutdown_deadline(Some(raw))?;
            assert_eq!(ms, 45_000, "{raw}");
            assert_eq!(said, [format!("GracefulShutdown: invalid GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS=\"{raw}\". Using default 45000ms.")]);
        }
        Ok(())
    }

    #[test]
    fn switches_are_read_as_parse_boolean_env_var_reads_them() {
        let env = EnvSource::from_pairs([
            ("LOOSE", " FALSE "),
            ("EXACT", "true"),
            ("EXACT_SPACED", " true"),
            ("BLANK", " "),
        ]);
        let mut warnings = Vec::new();
        assert!(!env.parse_switch("LOOSE", true, false, &mut warnings));
        assert!(env.parse_switch("EXACT", false, true, &mut warnings));
        assert!(env.parse_switch("BLANK", true, true, &mut warnings));
        assert!(env.parse_switch("UNSET", true, false, &mut warnings));
        assert!(warnings.is_empty());
        assert!(!env.parse_switch("EXACT_SPACED", false, true, &mut warnings));
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].key, "EXACT_SPACED");
    }

    #[test]
    fn exact_choices_are_read_as_parse_enum_env_var_reads_them() {
        let env = EnvSource::from_pairs([("ONE", "b"), ("NONE", "x")]);
        let mut warnings = Vec::new();
        assert_eq!(
            env.parse_exact_choice("ONE", &["a", "b"], &mut warnings),
            "b"
        );
        assert_eq!(
            env.parse_exact_choice("UNSET", &["a", "b"], &mut warnings),
            "a"
        );
        assert!(warnings.is_empty());
        assert_eq!(env.parse_exact_choice("ONE", &["a"], &mut warnings), "a");
        assert_eq!(env.parse_exact_choice("NONE", &[], &mut warnings), "");
        assert_eq!(
            warnings[0].message,
            "Invalid environment variable ONE=\"b\" (expected a, exactly as written). Falling back to default a."
        );
        assert!(warnings[1]
            .message
            .contains("(expected , exactly as written)"));
    }

    #[test]
    fn the_free_plans_monitor_count_is_read_as_node_read_it() {
        let limit = |raw: &str| {
            let mut warnings = Vec::new();
            let env = EnvSource::from_pairs([("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", raw)]);
            (
                free_plan_active_monitor_limit(&env, &mut warnings),
                warnings
                    .into_iter()
                    .map(|warning| warning.message)
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            free_plan_active_monitor_limit(&EnvSource::new(), &mut Vec::new()),
            10
        );
        // A whole number from 0, with JavaScript's spaces around it.
        for (raw, expected) in [("3", 3), (" 0 ", 0), ("\t25\n", 25), ("", 10), ("  ", 10)] {
            assert_eq!(limit(raw), (expected, vec![]), "{raw:?}");
        }
        // Anything else is 10, with Node's warning.
        for (raw, reason) in [
            ("ten", "expected an integer >= 0"),
            ("2.5", "expected an integer >= 0"),
            ("-1", "must be at least 0"),
            ("9007199254740992", "integer is out of safe range"),
        ] {
            assert_eq!(
                limit(raw),
                (
                    10,
                    vec![format!(
                        "Invalid environment variable ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN=\"{raw}\" ({reason}). Falling back to default 10."
                    )]
                ),
                "{raw:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn names_and_values_that_are_not_utf8_are_read_as_node_reads_them() {
        use std::os::unix::ffi::OsStringExt;
        let env = EnvSource::from_os_pairs([
            (
                OsString::from("HOST"),
                OsString::from_vec(b"ex\xffample".to_vec()),
            ),
            (OsString::from_vec(b"X\xfe".to_vec()), OsString::from("1")),
        ]);
        assert_eq!(env.get("HOST"), Some("ex\u{fffd}ample"));
        assert_eq!(env.get("X\u{fffd}"), Some("1"));
    }
    use tempfile::tempdir;

    #[test]
    fn env_source_dotenv_and_secret_file_expansion() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let env_file = dir.path().join("config.env");
        let secret_file = dir.path().join("db_pass.txt");
        fs::write(&secret_file, "s3cr3t-value\r\n")?;
        fs::write(
            &env_file,
            format!(
                "# comment line\n\nexport HOST=\"oneuptime.local\"\nPORT='3002'\nPLAIN=hello\n=ignored\nNO_EQUALS_LINE\nDATABASE_PASSWORD_FILE={}\nEMPTY_FILE=   \n_FILE=ignored\n",
                secret_file.display()
            ),
        )?;

        let mut env = EnvSource::new();
        env.set("PLAIN", "existing-wins");
        env.load_dotenv_file(&env_file)?;
        env.expand_secret_files()?;

        assert_eq!(env.get("HOST"), Some("oneuptime.local"));
        assert_eq!(env.get("PORT"), Some("3002"));
        assert_eq!(env.get("PLAIN"), Some("existing-wins"));
        assert_eq!(env.get("DATABASE_PASSWORD"), Some("s3cr3t-value"));
        record_invalid_setting("   ");
        let _ = invalid_settings();

        // Existing value is replaced when NAME_FILE is set (file wins per SecretFiles.ts)
        let secret_file_2 = dir.path().join("enc_secret.txt");
        fs::write(&secret_file_2, "  file-wins-secret  \n")?;
        env.set("ENCRYPTION_SECRET", "env-value");
        env.set(
            "ENCRYPTION_SECRET_FILE",
            secret_file_2.display().to_string(),
        );
        env.expand_secret_files()?;
        assert_eq!(env.get("ENCRYPTION_SECRET"), Some("file-wins-secret"));

        // Non-allowlisted *_FILE vars (such as LLVM_PROFILE_FILE) are ignored
        env.set("LLVM_PROFILE_FILE", "/nonexistent/%p-%m.profraw");
        env.expand_secret_files()?;

        // An empty file, and one that is not there, stop the process.
        let empty_secret = dir.path().join("empty.txt");
        fs::write(&empty_secret, "   \n")?;
        env.set("ONEUPTIME_SECRET_FILE", empty_secret.display().to_string());
        assert!(matches!(
            env.expand_secret_files(),
            Err(ConfigError::SecretFile { .. })
        ));
        env.set("ONEUPTIME_SECRET_FILE", "");

        let other_secret = dir.path().join("missing_should_not_be_read.txt");
        env.set(
            "CLICKHOUSE_PASSWORD_FILE",
            other_secret.display().to_string(),
        );
        let err = env.expand_secret_files();
        assert!(matches!(err, Err(ConfigError::SecretFile { .. })));

        // Missing dotenv file produces FileRead error
        let missing_env = env.load_dotenv_file(&dir.path().join("does-not-exist.env"));
        assert!(matches!(missing_env, Err(ConfigError::FileRead { .. })));

        // Exercise from_process_env
        let proc_env = EnvSource::from_process_env()?;
        let _ = format!("{proc_env:?}");
        Ok(())
    }

    /// The settings of the file a program is given are its environment's too, and it wins where
    /// it has one already. The file is read once.
    #[test]
    fn a_file_of_settings_is_put_into_the_environment() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempdir()?;
        let file = folder.path().join("config.env");
        fs::write(
            &file,
            "export OU_CONFIG_TEST_FROM_A_FILE='as the file says'\nPATH=as the file says\nOU_CONFIG_TEST_\0=1\n",
        )?;
        let path = std::env::var("PATH")?;

        let mut env = EnvSource::from_process_env_and(&file)?;
        let said = Some("as the file says");
        assert_eq!(env.get("OU_CONFIG_TEST_FROM_A_FILE"), said);
        assert_eq!(
            std::env::var("OU_CONFIG_TEST_FROM_A_FILE").ok().as_deref(),
            said
        );
        assert_eq!(env.get("PATH"), Some(path.as_str()));
        assert_eq!(std::env::var("PATH")?, path);

        fs::remove_file(&file)?;
        env.load_dotenv_file(&file)?;
        assert!(matches!(
            EnvSource::from_process_env_and(&file),
            Err(ConfigError::FileRead { .. })
        ));
        Ok(())
    }

    /// What stopped a process whose `ONEUPTIME_SECRET_FILE` is `path`.
    #[cfg(target_os = "linux")]
    fn refusal_of(path: &Path) -> String {
        let mut env =
            EnvSource::from_pairs([("ONEUPTIME_SECRET_FILE", path.display().to_string())]);
        env.expand_secret_files()
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default()
    }

    /// A key file that cannot be read is named with its setting, the user the process runs as
    /// and what helps (#17341): "Permission denied" alone sent nobody to the file's owner.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_key_file_that_cannot_be_read_is_named_with_its_setting_the_user_and_what_helps(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempdir()?;
        let user = own_user().ok_or("Linux says which user a process runs as")?;

        let missing = dir.path().join("missing");
        assert_eq!(
            refusal_of(&missing),
            format!(
                "ONEUPTIME_SECRET_FILE is {}, but OneUptime cannot read that file (No such file or directory (os error 2)). Put ONEUPTIME_SECRET in that file, readable by user {user}, which OneUptime runs as, or remove ONEUPTIME_SECRET_FILE to have OneUptime use ONEUPTIME_SECRET.",
                missing.display()
            )
        );

        let empty = dir.path().join("empty");
        fs::write(&empty, " \n")?;
        assert_eq!(
            refusal_of(&empty),
            format!(
                "ONEUPTIME_SECRET_FILE is {}, but that file is empty. Put ONEUPTIME_SECRET in it, or remove ONEUPTIME_SECRET_FILE to have OneUptime use ONEUPTIME_SECRET.",
                empty.display()
            )
        );

        // Another user's file: nobody but root may read one of mode 000.
        let locked = dir.path().join("oneuptime_secret");
        fs::write(&locked, "a-key-of-the-installation\n")?;
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000))?;
        if user != 0 {
            assert_eq!(
                refusal_of(&locked),
                format!(
                    "ONEUPTIME_SECRET_FILE is {}, but {}",
                    locked.display(),
                    unreadable_secret_file(
                        "ONEUPTIME_SECRET",
                        &io::Error::from_raw_os_error(13),
                        Some(user)
                    )
                )
            );
        }
        assert_eq!(
            unreadable_secret_file(
                "ENCRYPTION_SECRET",
                &io::Error::from_raw_os_error(13),
                Some(1000)
            ),
            "OneUptime runs as user 1000, which may not read that file (Permission denied (os error 13)). Let it: run sudo chown 1000 on the file, on the server it is mounted from, or on Kubernetes set fsGroup: 1000 in the pod's securityContext. Or remove ENCRYPTION_SECRET_FILE to have OneUptime use ENCRYPTION_SECRET."
        );
        Ok(())
    }

    /// The hardening guide has people look for this line, to see that OneUptime took their file.
    #[test]
    fn each_setting_read_from_a_file_is_named_with_its_file(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let write = |name: &str, content: &str| -> Result<String, std::io::Error> {
            let path = dir.path().join(name);
            fs::write(&path, content)?;
            Ok(path.display().to_string())
        };
        let key = write("encryption_secret", "the-file-s-key\n")?;
        let password = write("clickhouse_password", "the-password")?;
        let secret = write("oneuptime_secret", "one-key")?;
        let mut env = EnvSource::from_pairs([
            (ENCRYPTION_SECRET, "another-key"),
            ("ENCRYPTION_SECRET_FILE", key.as_str()),
            // The file's own value, as a process this one started has it: nobody set it.
            ("CLICKHOUSE_PASSWORD", "the-password"),
            ("CLICKHOUSE_PASSWORD_FILE", password.as_str()),
            ("ONEUPTIME_SECRET_FILE", secret.as_str()),
            ("DATABASE_PASSWORD", "not-from-a-file"),
        ]);
        env.expand_secret_files()?;
        // Again, as the server does once it has read its `--env-file`.
        env.expand_secret_files()?;
        let said: Vec<String> = env
            .secret_files_read()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            said,
            [
                format!("ENCRYPTION_SECRET is read from {key}, the file ENCRYPTION_SECRET_FILE names. ENCRYPTION_SECRET is set too, and is not used: the file wins."),
                format!("ONEUPTIME_SECRET is read from {secret}, the file ONEUPTIME_SECRET_FILE names."),
                format!("CLICKHOUSE_PASSWORD is read from {password}, the file CLICKHOUSE_PASSWORD_FILE names."),
            ]
        );
        Ok(())
    }

    #[test]
    fn encryption_secret_is_read_as_it_is_set() -> Result<(), Box<dyn std::error::Error>> {
        // Node read process.env["ENCRYPTION_SECRET"] as it is: a key that ends
        // in a space or a line break is that key, and opens what Node
        // encrypted with it.
        let env = EnvSource::from_pairs([
            (ENCRYPTION_SECRET, " key with spaces \n"),
            (PREVIOUS_ENCRYPTION_SECRET, "\told key "),
        ]);
        assert_eq!(
            env.encryption_secret().as_deref(),
            Some(" key with spaces \n")
        );
        assert_eq!(
            env.previous_encryption_secret().as_deref(),
            Some("\told key ")
        );

        // Unset or empty is no key; white space alone is a key, as in Node.
        assert_eq!(EnvSource::new().encryption_secret(), None);
        assert_eq!(EnvSource::new().previous_encryption_secret(), None);
        let empty =
            EnvSource::from_pairs([(ENCRYPTION_SECRET, ""), (PREVIOUS_ENCRYPTION_SECRET, "")]);
        assert_eq!(empty.encryption_secret(), None);
        assert_eq!(empty.previous_encryption_secret(), None);
        // What is stored is encrypted with Node's own key then.
        assert_eq!(empty.encryption_secret_or_default(), "secret");
        assert_eq!(env.encryption_secret_or_default(), " key with spaces \n");
        let blank = EnvSource::from_pairs([(ENCRYPTION_SECRET, " ")]);
        assert_eq!(blank.encryption_secret().as_deref(), Some(" "));

        // From a file, trimmed, as SecretFiles.ts reads one.
        let dir = tempdir()?;
        let current = dir.path().join("encryption-secret");
        let previous = dir.path().join("previous-encryption-secret");
        fs::write(&current, "file-key\n")?;
        fs::write(&previous, "  old-file-key  \r\n")?;
        let mut from_files = EnvSource::from_pairs([
            (ENCRYPTION_SECRET, "replaced".to_string()),
            ("ENCRYPTION_SECRET_FILE", current.display().to_string()),
            (
                "ENCRYPTION_SECRET_PREVIOUS_FILE",
                previous.display().to_string(),
            ),
        ]);
        from_files.expand_secret_files()?;
        assert_eq!(from_files.encryption_secret().as_deref(), Some("file-key"));
        assert_eq!(
            from_files.previous_encryption_secret().as_deref(),
            Some("old-file-key")
        );
        Ok(())
    }

    #[test]
    fn strict_env_parsers_and_warnings() {
        let env = EnvSource::from_pairs([
            ("GOOD_INT", "-42"),
            ("BAD_INT", "12abc"),
            ("OVERFLOW_INT", "999999999999999999999999999"),
            ("LOW_INT", "0"),
            ("HIGH_INT", "100"),
            ("K8S_PORT", "tcp://10.0.0.1:5432"),
            ("GOOD_PORT", "8080"),
            ("BOOL_YES", "YES"),
            ("BOOL_NO", "0"),
            ("BOOL_BLANK", "   "),
            ("BOOL_BAD", "maybe"),
            ("BOOL_EXACT_TRUE", "true"),
            ("BOOL_EXACT_UPPER", "TRUE"),
            ("ENUM_GOOD", "HTTPS"),
            ("ENUM_BAD", "ftp"),
        ]);
        let mut warnings = Vec::new();

        assert_eq!(env.parse_int("MISSING", 7, None, None, &mut warnings), 7);
        assert_eq!(
            env.parse_int("GOOD_INT", 7, Some(-50), Some(0), &mut warnings),
            -42
        );
        assert_eq!(env.parse_int("BAD_INT", 7, None, None, &mut warnings), 7);
        assert_eq!(
            env.parse_int("OVERFLOW_INT", 7, None, None, &mut warnings),
            7
        );
        assert_eq!(env.parse_int("LOW_INT", 7, Some(1), None, &mut warnings), 7);
        assert_eq!(
            env.parse_int("HIGH_INT", 7, None, Some(50), &mut warnings),
            7
        );

        assert_eq!(env.parse_port("MISSING_PORT", 3002, &mut warnings), 3002);
        assert_eq!(env.parse_port("K8S_PORT", 5432, &mut warnings), 5432);
        assert_eq!(env.parse_port("GOOD_PORT", 3002, &mut warnings), 8080);

        assert!(!env.parse_switch("MISSING_BOOL", false, false, &mut warnings));
        // Neither true nor false: the default, whatever else the word says.
        assert!(!env.parse_switch("BOOL_YES", false, false, &mut warnings));
        assert!(env.parse_switch("BOOL_NO", true, false, &mut warnings));
        assert!(env.parse_switch("BOOL_BLANK", true, false, &mut warnings));
        assert!(env.parse_switch("BOOL_BAD", true, false, &mut warnings));
        assert!(env.parse_switch("BOOL_EXACT_TRUE", false, true, &mut warnings));
        assert!(!env.parse_switch("BOOL_EXACT_UPPER", false, true, &mut warnings));

        assert_eq!(
            env.parse_enum("MISSING_ENUM", &["http", "https"], "http", &mut warnings),
            "http"
        );
        assert_eq!(
            env.parse_enum("ENUM_GOOD", &["http", "https"], "http", &mut warnings),
            "https"
        );
        assert_eq!(
            env.parse_enum("ENUM_BAD", &["http", "https"], "http", &mut warnings),
            "http"
        );

        assert_eq!(warnings.len(), 10);
        assert_eq!(
            warnings[9].message,
            "Invalid environment variable ENUM_BAD=\"ftp\" (expected http or https). Falling back to default http."
        );
        assert_eq!(env.parse_enum("ENUM_BAD", &["http"], "", &mut warnings), "");
        assert_eq!(
            warnings[10].message,
            "Invalid environment variable ENUM_BAD=\"ftp\" (expected http). It is not used."
        );
        let cloned = warnings.clone();
        assert_eq!(cloned, warnings);
    }

    #[test]
    fn roles_feature_sets_and_app_config() -> Result<(), Box<dyn std::error::Error>> {
        let all_roles = [
            AppRole::All,
            AppRole::Api,
            AppRole::Ingest,
            AppRole::TelemetryWriter,
            AppRole::Worker,
            AppRole::CriticalWorker,
            AppRole::StatusPage,
            AppRole::Probe,
            AppRole::Home,
        ];
        for role in all_roles {
            assert_eq!(AppRole::parse(role.as_str()), Some(role));
            assert_eq!(role.to_string(), role.as_str());
            assert!(!role.default_features().is_empty());
        }
        assert_eq!(AppRole::parse("unknown"), None);

        let all_features = [
            FeatureSet::Identity,
            FeatureSet::Notification,
            FeatureSet::BaseApi,
            FeatureSet::Mcp,
            FeatureSet::Frontend,
            FeatureSet::Docs,
            FeatureSet::Install,
            FeatureSet::ApiReference,
            FeatureSet::Workers,
            FeatureSet::Telemetry,
            FeatureSet::Workflow,
            FeatureSet::Runbook,
            FeatureSet::Probe,
            FeatureSet::Home,
        ];
        for fs in all_features {
            assert_eq!(FeatureSet::parse(fs.as_str()), Some(fs));
        }
        assert_eq!(FeatureSet::parse("nope"), None);

        // Default config
        let default_cfg = AppConfig::from_env(&EnvSource::new(), None, None)?;
        assert_eq!(default_cfg.role, AppRole::All);
        assert_eq!(default_cfg.port, 3002);
        assert_eq!(default_cfg.base_url(), "http://localhost");
        assert!(!default_cfg.has_valkey_configured());
        assert!(!default_cfg.needs_notification_hooks());
        assert!(!default_cfg.needs_docs_reader());
        assert!(!default_cfg.needs_runbook_hooks());

        // Home role uses HOME_PORT when PORT unset
        let home_env = EnvSource::from_pairs([
            ("APP_ROLE", "home"),
            ("HOME_PORT", "1445"),
            ("HOST", "oneuptime.com"),
            ("HTTP_PROTOCOL", "https"),
            ("VALKEY_HOST", "valkey"),
            ("VALKEY_PORT", "6380"),
            ("LOG_FORMAT", "json"),
        ]);
        let home_cfg = AppConfig::from_env(&home_env, None, None)?;
        assert_eq!(home_cfg.role, AppRole::Home);
        assert_eq!(home_cfg.port, 1445);
        assert_eq!(home_cfg.base_url(), "https://oneuptime.com");
        assert!(home_cfg.has_valkey_configured());
        assert_eq!(home_cfg.valkey_port, 6380);
        assert!(home_cfg.json_logs);

        // Critical worker needs notification, docs, and runbook hooks
        let worker_env = EnvSource::from_pairs([
            ("APP_ROLE", "critical-worker"),
            ("REDIS_HOST", "redis"),
            ("REDIS_PORT", "6379"),
        ]);
        let worker_cfg = AppConfig::from_env(&worker_env, None, Some(4000))?;
        assert_eq!(worker_cfg.port, 4000);
        assert!(worker_cfg.needs_notification_hooks());
        assert!(worker_cfg.needs_docs_reader());
        assert!(worker_cfg.needs_runbook_hooks());
        assert!(worker_cfg.has_valkey_configured());

        // Unknown APP_ROLE warns and falls back to All
        let bad_role_env = EnvSource::from_pairs([("APP_ROLE", "bogus")]);
        let bad_role_cfg = AppConfig::from_env(&bad_role_env, None, None)?;
        assert_eq!(bad_role_cfg.role, AppRole::All);
        assert_eq!(bad_role_cfg.warnings.len(), 1);

        // Explicit ENABLED_FEATURES override
        let feat_env = EnvSource::from_pairs([("ENABLED_FEATURES", "identity, base-api")]);
        let feat_cfg = AppConfig::from_env(&feat_env, None, None)?;
        assert!(feat_cfg.is_feature_enabled(FeatureSet::Identity));
        assert!(feat_cfg.is_feature_enabled(FeatureSet::BaseApi));
        assert!(!feat_cfg.is_feature_enabled(FeatureSet::Workers));

        // Invalid ENABLED_FEATURES returns error
        let bad_feat_env = EnvSource::from_pairs([("ENABLED_FEATURES", "identity,bogus")]);
        assert!(matches!(
            AppConfig::from_env(&bad_feat_env, None, None),
            Err(ConfigError::InvalidValue { .. })
        ));

        // Port 0 override returns error
        assert!(matches!(
            AppConfig::from_env(&EnvSource::new(), None, Some(0)),
            Err(ConfigError::InvalidValue { .. })
        ));

        Ok(())
    }

    #[test]
    fn should_block_private_addresses_always_enforces_blocking_when_billing_enabled() {
        let mut warnings = Vec::new();

        // Self-hosted (billing_enabled = false): unset or "false" allows private addresses;
        // "true" (case-insensitive) blocks them.
        assert!(!should_block_private_addresses(
            &EnvSource::new(),
            false,
            &mut warnings
        ));
        assert!(!should_block_private_addresses(
            &EnvSource::from_pairs([("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false")]),
            false,
            &mut warnings
        ));
        assert!(should_block_private_addresses(
            &EnvSource::from_pairs([("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true")]),
            false,
            &mut warnings
        ));
        assert!(should_block_private_addresses(
            &EnvSource::from_pairs([("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "  TRUE  ")]),
            false,
            &mut warnings
        ));
        assert!(warnings.is_empty());

        // SaaS / Cloud (billing_enabled = true): ALWAYS blocks private addresses even when
        // DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false is explicitly present (#16573).
        assert!(should_block_private_addresses(
            &EnvSource::new(),
            true,
            &mut warnings
        ));
        assert!(should_block_private_addresses(
            &EnvSource::from_pairs([("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false")]),
            true,
            &mut warnings
        ));
        assert!(should_block_private_addresses(
            &EnvSource::from_pairs([("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "FALSE")]),
            true,
            &mut warnings
        ));
        assert!(should_block_private_addresses(
            &EnvSource::from_pairs([("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true")]),
            true,
            &mut warnings
        ));
        assert!(warnings.is_empty());

        // Invalid values record a ConfigWarning while preserving the billing_enabled floor.
        let bad = EnvSource::from_pairs([("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "not-a-bool")]);
        assert!(!should_block_private_addresses(&bad, false, &mut warnings));
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].key, "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES");

        warnings.clear();
        assert!(should_block_private_addresses(&bad, true, &mut warnings));
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].key, "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES");
    }
}
