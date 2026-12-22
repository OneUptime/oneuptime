//! Configuration file (`~/.oneuptime/config.json`) and credential resolution
//! matching `packages/CLI/Core/ConfigManager.ts` (`#13728`).

use crate::js_value::array_index;
use ou_config::EnvSource;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Saved CLI connection context.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliContext {
    /// Context name (e.g. `"default"`, `"prod"`).
    #[serde(default)]
    pub name: String,
    /// Base URL of the OneUptime instance (no trailing slash).
    #[serde(default)]
    pub api_url: String,
    /// Project or master API key.
    #[serde(default)]
    pub api_key: String,
    /// Whatever else the file holds for the context, kept as it was (Node's CLI wrote back
    /// the object it read).
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

impl std::fmt::Debug for CliContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CliContext")
            .field("name", &self.name)
            .field("api_url", &self.api_url)
            .field("api_key", &"[REDACTED]")
            .finish()
    }
}

/// On-disk JSON structure stored in `~/.oneuptime/config.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliConfig {
    /// Name of the active context, or empty if none (`null` in the file is none).
    #[serde(default, deserialize_with = "null_as_empty")]
    pub current_context: String,
    /// Saved contexts keyed by context name, in the order they were saved.
    #[serde(default)]
    pub contexts: Contexts,
    /// Whatever else the file holds, kept as it was.
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

/// A text that may be `null`, read as empty.
fn null_as_empty<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

/// The saved contexts, as the JavaScript object Node's CLI kept them in: by name, in the
/// order they were first saved (names that are array indexes first, in their order, as
/// JavaScript orders an object's keys). The first is the one that becomes current when the
/// current one is deleted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Contexts(Vec<(String, CliContext)>);

impl Contexts {
    /// The context named `name`.
    pub fn get(&self, name: &str) -> Option<&CliContext> {
        self.0
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, context)| context)
    }

    /// Whether a context is named `name`.
    pub fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Saves `context` as `name`: in its place when one was saved under the name already.
    pub fn insert(&mut self, name: String, context: CliContext) {
        match self.0.iter_mut().find(|(key, _)| *key == name) {
            Some(saved) => saved.1 = context,
            None => self.0.push((name, context)),
        }
    }

    /// Takes the context named `name` out.
    pub fn remove(&mut self, name: &str) -> Option<CliContext> {
        let at = self.0.iter().position(|(key, _)| key == name)?;
        Some(self.0.remove(at).1)
    }

    /// Whether no context is saved.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The contexts in JavaScript's order of an object's keys.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &CliContext)> {
        let mut entries: Vec<&(String, CliContext)> = self.0.iter().collect();
        // A stable sort: array indexes first, by their value; every other name stays put.
        entries.sort_by_key(|(key, _)| array_index(key).map_or((1, 0), |index| (0, index)));
        entries.into_iter().map(|(key, context)| (key, context))
    }

    /// The names, in JavaScript's order.
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.iter().map(|(key, _)| key)
    }

    /// The contexts, in JavaScript's order.
    pub fn values(&self) -> impl Iterator<Item = &CliContext> {
        self.iter().map(|(_, context)| context)
    }
}

impl Serialize for Contexts {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, context) in self.iter() {
            map.serialize_entry(key, context)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Contexts {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Contexts;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object of contexts")
            }
            fn visit_unit<E>(self) -> Result<Contexts, E> {
                Ok(Contexts::default())
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut entries: A,
            ) -> Result<Contexts, A::Error> {
                let mut contexts = Contexts::default();
                // `JSON.parse`: a name given twice keeps its first place and its last value.
                while let Some((name, context)) = entries.next_entry::<String, CliContext>()? {
                    contexts.insert(name, context);
                }
                Ok(contexts)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// CLI flag overrides passed by the user for credential resolution.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct CredentialFlags {
    /// `--api-key <key>`
    pub api_key: Option<String>,
    /// `--url <url>`
    pub url: Option<String>,
    /// `--context <name>`
    pub context: Option<String>,
}

impl std::fmt::Debug for CredentialFlags {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialFlags")
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("url", &self.url)
            .field("context", &self.context)
            .finish()
    }
}

/// Resolved API key + instance URL + optional context name.
#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedCredentials {
    /// Resolved OneUptime instance URL (trailing slash stripped).
    pub api_url: String,
    /// Resolved API key.
    pub api_key: String,
    /// The context `--context` names, else the current one, when the URL and the key are that
    /// context's own (`contextName` of `whoami` and `doctor`), whichever source gave them.
    pub context_name: Option<String>,
}

impl std::fmt::Debug for ResolvedCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedCredentials")
            .field("api_url", &self.api_url)
            .field("api_key", &"[REDACTED]")
            .field("context_name", &self.context_name)
            .finish()
    }
}

/// The process's environment, as `process.env` holds it. `packages/CLI` reads no `*_FILE`
/// secret, so a `DATABASE_PASSWORD_FILE` naming a file this user cannot read changes nothing
/// here either (#14472, finding 12: every command exited 1).
pub fn process_env() -> EnvSource {
    EnvSource::from_os_pairs(std::env::vars_os())
}

/// Manages reading and writing `~/.oneuptime/config.json`.
#[derive(Debug, Clone)]
pub struct ConfigManager {
    config_path: PathBuf,
}

impl ConfigManager {
    /// Constructs a `ConfigManager` targeting the given config file path.
    pub fn new(config_path: PathBuf) -> Self {
        Self { config_path }
    }

    /// Constructs a `ConfigManager` rooted at `<home>/.oneuptime/config.json`.
    pub fn from_home(home_dir: &Path) -> Self {
        Self::new(home_dir.join(".oneuptime").join("config.json"))
    }

    /// Resolves the home directory from `EnvSource` (`HOME` / `USERPROFILE`) or `std::env`.
    pub fn from_env(env: &EnvSource) -> Self {
        let home = env
            .get_non_empty("HOME")
            .or_else(|| env.get_non_empty("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        Self::from_home(&home)
    }

    /// Returns the absolute path of the config file.
    pub fn path(&self) -> &Path {
        &self.config_path
    }

    /// Loads config from disk. Missing or malformed JSON returns an empty config
    /// (matching `packages/CLI/Core/ConfigManager.ts`).
    pub fn load(&self) -> CliConfig {
        let Ok(raw) = fs::read_to_string(&self.config_path) else {
            return CliConfig::default();
        };
        serde_json::from_str::<CliConfig>(&raw).unwrap_or_default()
    }

    /// Saves config to disk with `0600` permissions on Unix.
    pub fn save(&self, config: &CliConfig) -> Result<(), String> {
        if let Some(parent) = self.config_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create config directory: {e}"))?;
        }
        self.write_owner_only(config)
            .map_err(|e| format!("Failed to write CLI config: {e}"))
    }

    /// Writes `config` as pretty JSON into a file only its owner can read (`packages/CLI`
    /// writes it with `mode: 0o600`), so the API keys are never readable by others.
    fn write_owner_only(&self, config: &CliConfig) -> std::io::Result<()> {
        self.write_owner_only_with(config, write_config)
    }

    /// Writes the config with `write` into a new file beside it, created `0600`, which then
    /// takes the config's place in one rename: an existing config, whatever its permissions,
    /// is replaced by an owner-only file, and one that fails part way leaves the config as it
    /// was rather than empty (which `load` reads as no contexts at all). A config that is a
    /// link is written through to the file it names, as writing it in place would.
    fn write_owner_only_with(
        &self,
        config: &CliConfig,
        write: fn(&mut fs::File, &CliConfig) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let target = fs::canonicalize(&self.config_path).unwrap_or(self.config_path.clone());
        let name = target.file_name().ok_or(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the config path names no file",
        ))?;
        let mut staged_name = std::ffi::OsString::from(".");
        staged_name.push(name);
        staged_name.push(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
        let staged = target.with_file_name(staged_name);

        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&staged)?;
        let written = write(&mut file, config);
        drop(file);
        let replaced = written.and_then(|()| fs::rename(&staged, &target));
        if replaced.is_err() {
            // Nothing took the config's place: what was staged for it goes.
            let _ = fs::remove_file(&staged);
        }
        replaced
    }

    /// Adds or replaces a named context. Sets `current_context` only if it was empty.
    pub fn add_context(&self, mut ctx: CliContext) -> Result<CliConfig, String> {
        ctx.api_url = strip_trailing_slashes(&ctx.api_url);
        let mut config = self.load();
        if config.current_context.is_empty() {
            config.current_context = ctx.name.clone();
        }
        config.contexts.insert(ctx.name.clone(), ctx);
        self.save(&config)?;
        Ok(config)
    }

    /// Switches `current_context` to an existing context name.
    pub fn set_current_context(&self, name: &str) -> Result<CliConfig, String> {
        let mut config = self.load();
        if !config.contexts.contains_key(name) {
            return Err(format!("Context \"{name}\" does not exist."));
        }
        config.current_context = name.to_string();
        self.save(&config)?;
        Ok(config)
    }

    /// Removes a saved context. If it was active, promotes the first remaining context (or empty).
    pub fn remove_context(&self, name: &str) -> Result<CliConfig, String> {
        let mut config = self.load();
        if config.contexts.remove(name).is_none() {
            return Err(format!("Context \"{name}\" does not exist."));
        }
        if config.current_context == name {
            config.current_context = config.contexts.keys().next().cloned().unwrap_or_default();
        }
        self.save(&config)?;
        Ok(config)
    }

    /// Resolves API credentials using the exact precedence of `ConfigManager.getResolvedCredentials`:
    /// 1. Both `--api-key` and `--url` flags
    /// 2. Both `ONEUPTIME_API_KEY` and `ONEUPTIME_URL` env vars (with single-flag override)
    /// 3. `--context <name>` (overridden by env, then CLI flags)
    /// 4. `currentContext` (overridden by env, then CLI flags)
    /// 5. Partial env vars or single CLI flags
    pub fn resolve_credentials(
        &self,
        flags: &CredentialFlags,
        env: &EnvSource,
    ) -> Result<ResolvedCredentials, String> {
        let flag_key = non_empty_opt(flags.api_key.as_deref());
        let flag_url = non_empty_opt(flags.url.as_deref())
            .as_deref()
            .map(strip_trailing_slashes);
        let env_key = env.get_non_empty("ONEUPTIME_API_KEY");
        let env_url = env
            .get_non_empty("ONEUPTIME_URL")
            .map(|u| strip_trailing_slashes(&u));

        if let (Some(api_key), Some(api_url)) = (flag_key.clone(), flag_url.clone()) {
            let context_name = self.context_of(flags, &api_url, &api_key);
            return Ok(ResolvedCredentials {
                api_url,
                api_key,
                context_name,
            });
        }

        if let (Some(ek), Some(eu)) = (env_key.clone(), env_url.clone()) {
            let api_url = flag_url.unwrap_or(eu);
            let api_key = flag_key.unwrap_or(ek);
            let context_name = self.context_of(flags, &api_url, &api_key);
            return Ok(ResolvedCredentials {
                api_url,
                api_key,
                context_name,
            });
        }

        let config = self.load();

        let base_ctx: Option<CliContext> =
            if let Some(ctx_name) = non_empty_opt(flags.context.as_deref()) {
                let found = config
                    .contexts
                    .get(&ctx_name)
                    .cloned()
                    .ok_or_else(|| format!("Context \"{ctx_name}\" does not exist."))?;
                Some(found)
            } else if !config.current_context.is_empty() {
                config.contexts.get(&config.current_context).cloned()
            } else {
                None
            };

        if let Some(ctx) = base_ctx {
            let api_url = flag_url
                .or(env_url)
                .unwrap_or_else(|| strip_trailing_slashes(&ctx.api_url));
            let api_key = flag_key.or(env_key).unwrap_or_else(|| ctx.api_key.clone());
            let matched_context =
                if api_url == strip_trailing_slashes(&ctx.api_url) && api_key == ctx.api_key {
                    Some(ctx.name)
                } else {
                    None
                };
            return Ok(ResolvedCredentials {
                api_url,
                api_key,
                context_name: matched_context,
            });
        }

        // Partial environment variables with no saved context to fill the other field; a
        // flag alone is not enough (#14472, finding 12: `--api-key` alone went on with no URL).
        if env_key.is_some() || env_url.is_some() {
            return Ok(ResolvedCredentials {
                api_url: flag_url.or(env_url).unwrap_or_default(),
                api_key: flag_key.or(env_key).unwrap_or_default(),
                context_name: None,
            });
        }

        Err(
            "No credentials found. Run `oneuptime login` or set ONEUPTIME_API_KEY and ONEUPTIME_URL environment variables."
                .to_string(),
        )
    }

    /// The context `--context` names, else the current one, when `api_url` and `api_key` are
    /// its own: `ctx && ctx.apiKey === creds.apiKey && ctx.apiUrl === creds.apiUrl`.
    fn context_of(&self, flags: &CredentialFlags, api_url: &str, api_key: &str) -> Option<String> {
        let config = self.load();
        let name = non_empty_opt(flags.context.as_deref()).unwrap_or(config.current_context);
        config
            .contexts
            .get(&name)
            .filter(|ctx| ctx.api_key == api_key && strip_trailing_slashes(&ctx.api_url) == api_url)
            .map(|ctx| ctx.name.clone())
    }

    /// Resolves only the OneUptime instance URL for telemetry/ingest commands
    /// (`deploy`, `dbt upload`, `dsym upload`).
    pub fn resolve_instance_url(
        &self,
        flags: &CredentialFlags,
        env: &EnvSource,
    ) -> Result<String, String> {
        if let Some(u) = non_empty_opt(flags.url.as_deref()) {
            return Ok(strip_trailing_slashes(&u));
        }
        if let Some(u) = env.get_non_empty("ONEUPTIME_URL") {
            return Ok(strip_trailing_slashes(&u));
        }
        let config = self.load();
        if let Some(ctx_name) = non_empty_opt(flags.context.as_deref()) {
            let ctx = config
                .contexts
                .get(&ctx_name)
                .ok_or_else(|| format!("Context \"{ctx_name}\" does not exist."))?;
            return Ok(strip_trailing_slashes(&ctx.api_url));
        }
        if let Some(ctx) = config.contexts.get(&config.current_context) {
            return Ok(strip_trailing_slashes(&ctx.api_url));
        }
        Err(
            "No OneUptime URL found. Pass --url, set ONEUPTIME_URL, or run `oneuptime login`."
                .to_string(),
        )
    }

    /// Resolves telemetry ingestion key (`--ingestion-key` > `ONEUPTIME_TELEMETRY_INGESTION_KEY`).
    pub fn resolve_ingestion_key(flag: Option<&str>, env: &EnvSource) -> Result<String, String> {
        if let Some(k) = non_empty_opt(flag) {
            return Ok(k);
        }
        if let Some(k) = env.get_non_empty("ONEUPTIME_TELEMETRY_INGESTION_KEY") {
            return Ok(k);
        }
        Err(
            "No telemetry ingestion key found. Pass --ingestion-key or set ONEUPTIME_TELEMETRY_INGESTION_KEY; create one under Project Settings → Telemetry & APM → Ingestion Keys."
                .to_string(),
        )
    }
}

/// The config as JSON, two-space indented as `packages/CLI` writes it, and a line break.
fn write_config(file: &mut fs::File, config: &CliConfig) -> std::io::Result<()> {
    serde_json::to_writer_pretty(&mut *file, config)?;
    file.write_all(b"\n")
}

/// Masks an API key for display (`abcd****wxyz` for keys > 8 chars, else `****`).
pub fn mask_api_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() > 8 {
        let prefix: String = chars[..4].iter().collect();
        let suffix: String = chars[chars.len() - 4..].iter().collect();
        format!("{prefix}****{suffix}")
    } else {
        "****".to_string()
    }
}

/// Strips trailing slashes from a URL string.
pub fn strip_trailing_slashes(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

/// The instance URL `oneuptime login` saves, checked as `ConfigCommands.ts` checks it: `raw`
/// (already trimmed) without its trailing slashes, which must start with `http://` or
/// `https://` in any case, and whose hostname `URL.fromString` must take. The errors are
/// Node's.
pub fn validate_instance_url(raw: &str) -> Result<String, String> {
    let normalized = raw.trim_end_matches('/');
    let Some(rest) = ["https://", "http://"].into_iter().find_map(|scheme| {
        let head = normalized.get(..scheme.len())?;
        head.eq_ignore_ascii_case(scheme)
            .then(|| &normalized[scheme.len()..])
    }) else {
        return Err(format!(
            "Invalid instance URL \"{raw}\". Include http:// or https:// (for example, https://oneuptime.com)."
        ));
    };
    // `new Hostname(authority)`: the authority ends at the first `/`, `?` or `#`, and is
    // checked, trimmed, unless it is empty.
    let authority = ou_config::js::trim(rest.split(['/', '?', '#']).next().unwrap_or_default());
    if !authority.is_empty() && !is_valid_hostname(authority) {
        return Err(format!(
            "Hostname {} is not in valid format.",
            refused_value(authority)
        ));
    }
    Ok(normalized.to_string())
}

/// `Hostname.isValid` (`Common/Types/API/Hostname.ts`) for a trimmed authority: optional
/// user information without URL delimiters, then a bracketed IPv6 address with an optional
/// port, a bare IPv6 address, or a host name of letters, digits, `_` and `-` in labels of up
/// to 63 characters, with an optional port of up to five digits.
fn is_valid_hostname(value: &str) -> bool {
    if ou_config::js::utf16_len(value) > 512 {
        return false;
    }
    let authority = match value.rsplit_once('@') {
        Some((user_info, authority)) => {
            // `/^[^@/?#\s[\]]*$/`
            if user_info.chars().any(|ch| {
                matches!(ch, '@' | '/' | '?' | '#' | '[' | ']') || ou_config::js::is_whitespace(ch)
            }) {
                return false;
            }
            authority
        }
        None => value,
    };
    if let Some(inside) = authority.strip_prefix('[') {
        // `/^\[([0-9a-fA-F:.]+)\](?::(\d{1,5}))?$/`, else no address at all.
        return inside.split_once(']').is_some_and(|(address, after)| {
            !address.is_empty()
                && address
                    .chars()
                    .all(|ch| ch.is_ascii_hexdigit() || ch == ':' || ch == '.')
                && (after.is_empty() || after.strip_prefix(':').is_some_and(is_port))
                && address.parse::<std::net::Ipv6Addr>().is_ok()
        });
    }
    if authority.matches(':').count() > 1 {
        return authority.parse::<std::net::Ipv6Addr>().is_ok();
    }
    let host = match authority.split_once(':') {
        Some((host, port)) if is_port(port) => host,
        Some(_) => return false,
        None => authority,
    };
    // `HOST_REGEX`: labels of 1 to 63 characters, neither starting nor ending with `-`,
    // and an optional trailing dot.
    let host = host.strip_suffix('.').unwrap_or(host);
    !host.is_empty()
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

/// `/^\d{1,5}$/`
fn is_port(port: &str) -> bool {
    (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit())
}

/// `refusedValue` (`Common/Utils/RefusedValue.ts`): the text, cut to 80 UTF-16 code units
/// with `…` after it when longer, never between the halves of a character.
fn refused_value(text: &str) -> String {
    const MAX: usize = 80;
    if ou_config::js::utf16_len(text) <= MAX {
        return text.to_string();
    }
    let mut units = 0;
    let mut cut = String::new();
    for ch in text.chars() {
        units += ch.len_utf16();
        if units > MAX {
            break;
        }
        cut.push(ch);
    }
    cut.push('…');
    cut
}

fn non_empty_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn context(name: &str) -> CliContext {
        CliContext {
            name: name.into(),
            api_url: format!("https://{name}.example"),
            api_key: format!("{name}-key-1234567890"),
            other: Default::default(),
        }
    }

    /// REGRESSION (#14472, finding 12): a context lacking a field, or a null current context,
    /// made the whole file read as empty, so the next `login` wrote over every saved context;
    /// and deleting the current context made the alphabetically first one current, not the
    /// first saved.
    #[test]
    fn a_context_without_a_field_or_a_null_current_context_keeps_the_file() -> TestResult {
        let dir = tempfile::tempdir()?;
        let mgr = ConfigManager::from_home(dir.path());
        fs::create_dir_all(dir.path().join(".oneuptime"))?;
        fs::write(
            mgr.path(),
            r#"{"currentContext":null,"contexts":{"zeta":{"name":"zeta","apiUrl":"https://z.example","apiKey":"z-key"},"alpha":{"name":"alpha","apiUrl":"https://a.example"}},"telemetry":{"seen":true}}"#,
        )?;
        let cfg = mgr.load();
        assert_eq!(cfg.current_context, "");
        assert_eq!(
            cfg.contexts.keys().collect::<Vec<_>>(),
            vec!["zeta", "alpha"]
        );

        // A login saves its context beside them, and the file keeps what else it held.
        mgr.add_context(context("prod"))?;
        let saved: serde_json::Value = serde_json::from_str(&fs::read_to_string(mgr.path())?)?;
        assert_eq!(
            saved["contexts"].as_object().map(serde_json::Map::len),
            Some(3)
        );
        assert_eq!(saved["contexts"]["alpha"]["apiUrl"], "https://a.example");
        assert_eq!(saved["telemetry"], serde_json::json!({ "seen": true }));
        assert_eq!(saved["currentContext"], "prod");

        // Deleting the current context makes the first one saved current.
        assert_eq!(mgr.remove_context("prod")?.current_context, "zeta");
        Ok(())
    }

    /// REGRESSION (#14472, finding 12): `--api-key` alone, nothing saved and no environment,
    /// went on with an empty URL, where Node said no credentials were found (exit 2).
    #[test]
    fn a_key_flag_alone_with_nothing_saved_finds_no_credentials() -> TestResult {
        let dir = tempdir()?;
        let mgr = ConfigManager::from_home(dir.path());
        let flags = CredentialFlags {
            api_key: Some("key-only".into()),
            ..CredentialFlags::default()
        };
        let err = mgr
            .resolve_credentials(
                &flags,
                &EnvSource::from_pairs(Vec::<(String, String)>::new()),
            )
            .err()
            .ok_or("a key alone is no credentials")?;
        assert!(err.starts_with("No credentials found"), "{err}");
        Ok(())
    }

    #[test]
    fn from_env_falls_back_to_userprofile_without_home() {
        let env = EnvSource::from_pairs([("USERPROFILE", "/users/alice")]);
        assert_eq!(
            ConfigManager::from_env(&env).path(),
            Path::new("/users/alice/.oneuptime/config.json")
        );
    }

    #[test]
    fn from_env_falls_back_to_the_working_directory() {
        assert_eq!(
            ConfigManager::from_env(&EnvSource::new()).path(),
            Path::new("./.oneuptime/config.json")
        );
    }

    #[test]
    fn save_reports_a_config_directory_that_cannot_be_created() -> TestResult {
        let dir = tempdir()?;
        let blocker = dir.path().join("not-a-dir");
        fs::write(&blocker, "a file where the config folder should be")?;
        let err = ConfigManager::new(blocker.join("config.json"))
            .save(&CliConfig::default())
            .err()
            .ok_or("a file cannot hold a config folder")?;
        assert!(
            err.starts_with("Failed to create config directory: "),
            "{err}"
        );
        Ok(())
    }

    #[test]
    fn save_reports_a_config_file_that_cannot_be_written() -> TestResult {
        let dir = tempdir()?;
        let folder = dir.path().join("config.json");
        fs::create_dir(&folder)?;
        let err = ConfigManager::new(folder)
            .save(&CliConfig::default())
            .err()
            .ok_or("a folder cannot be written as a file")?;
        assert!(err.starts_with("Failed to write CLI config: "), "{err}");
        assert_eq!(file_names(dir.path())?, vec!["config.json"]);
        Ok(())
    }

    #[test]
    fn save_to_a_path_without_parent_fails_cleanly() -> TestResult {
        let err = ConfigManager::new(PathBuf::new())
            .save(&CliConfig::default())
            .err()
            .ok_or("an empty path cannot be written")?;
        assert!(err.starts_with("Failed to write CLI config: "), "{err}");
        Ok(())
    }

    #[test]
    fn save_writes_pretty_json_with_a_trailing_newline() -> TestResult {
        let dir = tempdir()?;
        let mgr = ConfigManager::from_home(dir.path());
        let config = mgr.add_context(context("prod"))?;
        assert_eq!(
            fs::read_to_string(mgr.path())?,
            format!("{}\n", serde_json::to_string_pretty(&config)?)
        );
        assert_eq!(mgr.load(), config);
        Ok(())
    }

    /// REGRESSION: the config was emptied when it was opened, before its permissions were set
    /// and the JSON written, so when either failed (a file the user cannot chmod, a disk that
    /// is full) the save failed with the file empty, and `load` read that as no contexts at all.
    #[test]
    fn a_save_that_fails_part_way_keeps_the_saved_contexts() -> TestResult {
        let dir = tempdir()?;
        let mgr = ConfigManager::new(dir.path().join("config.json"));
        mgr.add_context(context("default"))?;
        let saved = mgr.add_context(context("prod"))?;
        let saved_text = fs::read_to_string(mgr.path())?;

        let err = mgr
            .write_owner_only_with(&CliConfig::default(), |_, _| {
                Err(std::io::Error::other("No space left on device"))
            })
            .err()
            .ok_or("the write was made to fail")?;

        assert_eq!(err.to_string(), "No space left on device");
        assert_eq!(fs::read_to_string(mgr.path())?, saved_text);
        assert_eq!(mgr.load(), saved);
        assert_eq!(file_names(dir.path())?, vec!["config.json"]);
        Ok(())
    }

    /// The names in a folder, in order.
    fn file_names(dir: &Path) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(dir)? {
            names.push(entry?.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    }

    #[cfg(unix)]
    #[test]
    fn save_writes_through_a_linked_config_to_the_file_it_names() -> TestResult {
        let dir = tempdir()?;
        let dotfiles = dir.path().join("dotfiles");
        fs::create_dir(&dotfiles)?;
        let real = dotfiles.join("oneuptime.json");
        let mgr = ConfigManager::new(dir.path().join("config.json"));
        ConfigManager::new(real.clone()).add_context(context("default"))?;
        std::os::unix::fs::symlink(&real, mgr.path())?;

        let saved = mgr.add_context(context("prod"))?;

        assert_eq!(fs::read_link(mgr.path())?, real);
        assert_eq!(ConfigManager::new(real).load(), saved);
        assert_eq!(file_names(&dotfiles)?, vec!["oneuptime.json"]);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn save_narrows_an_existing_world_readable_config_to_owner_only() -> TestResult {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir()?;
        let mgr = ConfigManager::from_home(dir.path());
        fs::create_dir_all(mgr.path().parent().ok_or("no parent")?)?;
        fs::write(mgr.path(), "{}")?;
        fs::set_permissions(mgr.path(), fs::Permissions::from_mode(0o644))?;
        mgr.add_context(context("prod"))?;
        assert_eq!(
            fs::metadata(mgr.path())?.permissions().mode() & 0o777,
            0o600
        );
        Ok(())
    }

    #[test]
    fn removing_an_inactive_context_keeps_the_current_one() -> TestResult {
        let dir = tempdir()?;
        let mgr = ConfigManager::from_home(dir.path());
        mgr.add_context(context("default"))?;
        mgr.add_context(context("staging"))?;
        let cfg = mgr.remove_context("staging")?;
        assert_eq!(cfg.current_context, "default");
        assert_eq!(cfg.contexts.keys().collect::<Vec<_>>(), vec!["default"]);
        Ok(())
    }

    #[test]
    fn instance_url_for_an_unknown_context_is_an_error() -> TestResult {
        let dir = tempdir()?;
        let mgr = ConfigManager::from_home(dir.path());
        mgr.add_context(context("default"))?;
        let err = mgr
            .resolve_instance_url(
                &CredentialFlags {
                    context: Some("nope".into()),
                    ..Default::default()
                },
                &EnvSource::new(),
            )
            .err()
            .ok_or("unknown context must fail")?;
        assert_eq!(err, "Context \"nope\" does not exist.");
        Ok(())
    }

    #[test]
    fn config_crud_permissions_and_corrupt_fallback() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let mgr = ConfigManager::from_home(dir.path());
        assert!(mgr.path().ends_with(".oneuptime/config.json"));
        assert_eq!(mgr.load(), CliConfig::default());

        // Corrupt JSON silently falls back to empty config
        fs::create_dir_all(mgr.path().parent().ok_or("no parent")?)?;
        fs::write(mgr.path(), "{not-json")?;
        assert_eq!(mgr.load(), CliConfig::default());

        // Add first context sets current_context automatically
        let cfg = mgr.add_context(CliContext {
            name: "default".into(),
            api_url: "https://oneuptime.com///".into(),
            api_key: "key-1234567890".into(),
            other: Default::default(),
        })?;
        assert_eq!(cfg.current_context, "default");
        assert_eq!(
            cfg.contexts.get("default").map(|c| c.api_url.as_str()),
            Some("https://oneuptime.com")
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(mgr.path())?.permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Second context preserves current_context until explicitly switched
        let cfg2 = mgr.add_context(CliContext {
            name: "staging".into(),
            api_url: "https://staging.oneuptime.com".into(),
            api_key: "stg-1234567890".into(),
            other: Default::default(),
        })?;
        assert_eq!(cfg2.current_context, "default");

        let cfg3 = mgr.set_current_context("staging")?;
        assert_eq!(cfg3.current_context, "staging");
        assert!(mgr.set_current_context("missing").is_err());

        // Removing active context switches to remaining context
        let cfg4 = mgr.remove_context("staging")?;
        assert_eq!(cfg4.current_context, "default");
        let cfg5 = mgr.remove_context("default")?;
        assert_eq!(cfg5.current_context, "");
        assert!(mgr.remove_context("default").is_err());

        // from_env picks HOME
        let env = EnvSource::from_pairs([("HOME", dir.path().to_str().ok_or("utf8")?)]);
        let mgr_env = ConfigManager::from_env(&env);
        assert_eq!(mgr_env.path(), mgr.path());

        Ok(())
    }

    #[test]
    fn credential_resolution_precedence_matrix() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let mgr = ConfigManager::from_home(dir.path());
        let empty_env = EnvSource::new();

        // No credentials at all -> error
        assert!(mgr
            .resolve_credentials(&CredentialFlags::default(), &empty_env)
            .is_err());
        assert!(mgr
            .resolve_instance_url(&CredentialFlags::default(), &empty_env)
            .is_err());
        assert!(ConfigManager::resolve_ingestion_key(None, &empty_env).is_err());

        // Save two contexts
        mgr.add_context(CliContext {
            name: "default".into(),
            api_url: "https://default.example".into(),
            api_key: "def-key-12345".into(),
            other: Default::default(),
        })?;
        mgr.add_context(CliContext {
            name: "prod".into(),
            api_url: "https://prod.example".into(),
            api_key: "prod-key-12345".into(),
            other: Default::default(),
        })?;

        // 1. Both CLI flags win over everything
        let env_both = EnvSource::from_pairs([
            ("ONEUPTIME_API_KEY", "env-key"),
            ("ONEUPTIME_URL", "https://env.example/"),
            ("ONEUPTIME_TELEMETRY_INGESTION_KEY", "env-ingest"),
        ]);
        let r1 = mgr.resolve_credentials(
            &CredentialFlags {
                api_key: Some("flag-key".into()),
                url: Some("https://flag.example/".into()),
                context: Some("prod".into()),
            },
            &env_both,
        )?;
        assert_eq!(r1.api_url, "https://flag.example");
        assert_eq!(r1.api_key, "flag-key");
        assert_eq!(r1.context_name, None);

        // 2. Both env vars win over context, with single CLI flag override
        let r2 = mgr.resolve_credentials(
            &CredentialFlags {
                api_key: Some("flag-key".into()),
                url: None,
                context: None,
            },
            &env_both,
        )?;
        assert_eq!(r2.api_url, "https://env.example");
        assert_eq!(r2.api_key, "flag-key");
        assert_eq!(r2.context_name, None);

        // 3. Explicit --context
        let r3 = mgr.resolve_credentials(
            &CredentialFlags {
                context: Some("prod".into()),
                ..Default::default()
            },
            &empty_env,
        )?;
        assert_eq!(r3.api_url, "https://prod.example");
        assert_eq!(r3.api_key, "prod-key-12345");
        assert_eq!(r3.context_name.as_deref(), Some("prod"));

        // Explicit --context with single override clears matched context name
        let r3b = mgr.resolve_credentials(
            &CredentialFlags {
                context: Some("prod".into()),
                api_key: Some("override-key".into()),
                ..Default::default()
            },
            &empty_env,
        )?;
        assert_eq!(r3b.api_key, "override-key");
        assert_eq!(r3b.context_name, None);

        // Missing --context errors
        assert!(mgr
            .resolve_credentials(
                &CredentialFlags {
                    context: Some("nope".into()),
                    ..Default::default()
                },
                &empty_env
            )
            .is_err());

        // 4. Current context fallback
        let r4 = mgr.resolve_credentials(&CredentialFlags::default(), &empty_env)?;
        assert_eq!(r4.context_name.as_deref(), Some("default"));

        // Flags or variables that give a context's own URL and key name it, as whoami's
        // `contextName` does: the current context's, or the one --context names.
        let same_as_default = EnvSource::from_pairs([
            ("ONEUPTIME_API_KEY", "def-key-12345"),
            ("ONEUPTIME_URL", "https://default.example/"),
        ]);
        let r5 = mgr.resolve_credentials(&CredentialFlags::default(), &same_as_default)?;
        assert_eq!(r5.context_name.as_deref(), Some("default"));
        let r6 = mgr.resolve_credentials(
            &CredentialFlags {
                api_key: Some("prod-key-12345".into()),
                url: Some("https://prod.example".into()),
                context: Some("prod".into()),
            },
            &empty_env,
        )?;
        assert_eq!(r6.context_name.as_deref(), Some("prod"));
        let r7 = mgr.resolve_credentials(
            &CredentialFlags {
                api_key: Some("prod-key-12345".into()),
                url: Some("https://prod.example".into()),
                context: None,
            },
            &empty_env,
        )?;
        assert_eq!(r7.context_name, None, "the current context is another");
        assert_eq!(
            mgr.resolve_instance_url(&CredentialFlags::default(), &empty_env)?,
            "https://default.example"
        );
        assert_eq!(
            mgr.resolve_instance_url(
                &CredentialFlags {
                    context: Some("prod".into()),
                    ..Default::default()
                },
                &empty_env
            )?,
            "https://prod.example"
        );
        assert_eq!(
            mgr.resolve_instance_url(&CredentialFlags::default(), &env_both)?,
            "https://env.example"
        );
        assert_eq!(
            mgr.resolve_instance_url(
                &CredentialFlags {
                    url: Some("https://flag.example/".into()),
                    ..Default::default()
                },
                &env_both
            )?,
            "https://flag.example"
        );

        // Ingestion key precedence
        assert_eq!(
            ConfigManager::resolve_ingestion_key(Some("flag-ing"), &env_both)?,
            "flag-ing"
        );
        assert_eq!(
            ConfigManager::resolve_ingestion_key(None, &env_both)?,
            "env-ingest"
        );

        // 5. Partial env without contexts
        let dir2 = tempdir()?;
        let mgr2 = ConfigManager::from_home(dir2.path());
        let env_partial = EnvSource::from_pairs([("ONEUPTIME_API_KEY", "only-key")]);
        let r5 = mgr2.resolve_credentials(&CredentialFlags::default(), &env_partial)?;
        assert_eq!(r5.api_key, "only-key");
        assert_eq!(r5.api_url, "");

        // Masking and URL validation
        assert_eq!(mask_api_key("short"), "****");
        assert_eq!(mask_api_key("12345678"), "****");
        assert_eq!(mask_api_key("123456789"), "1234****6789");
        assert_eq!(
            validate_instance_url("https://oneuptime.com/")?,
            "https://oneuptime.com"
        );

        Ok(())
    }

    /// `oneuptime login`'s checks of the instance URL, in `ConfigCommands.ts`'s words.
    #[test]
    fn instance_urls_are_checked_as_node_login_checks_them() {
        let invalid = |raw: &str| {
            Err(format!(
                "Invalid instance URL \"{raw}\". Include http:// or https:// (for example, https://oneuptime.com)."
            ))
        };
        let bad_host = |host: &str| Err(format!("Hostname {host} is not in valid format."));
        let long_label = "a".repeat(64);
        let long_host = format!("https://{}", "b".repeat(90));
        let cases: Vec<(&str, Result<String, String>)> = vec![
            (
                "https://oneuptime.com//",
                Ok("https://oneuptime.com".into()),
            ),
            (
                "HTTP://Example.com:8080/x/",
                Ok("HTTP://Example.com:8080/x".into()),
            ),
            (
                "https://user:pw@host.example",
                Ok("https://user:pw@host.example".into()),
            ),
            ("http://[::1]:3000", Ok("http://[::1]:3000".into())),
            ("http://[::1]", Ok("http://[::1]".into())),
            ("http://::1", Ok("http://::1".into())),
            (
                "https://my_host.internal.",
                Ok("https://my_host.internal.".into()),
            ),
            ("https://?q=1", Ok("https://?q=1".into())),
            ("ftp://oneuptime.com", invalid("ftp://oneuptime.com")),
            ("oneuptime.com", invalid("oneuptime.com")),
            ("https:/", invalid("https:/")),
            ("https://bad host", bad_host("bad host")),
            ("https://-dash.example", bad_host("-dash.example")),
            ("https://host:99999", Ok("https://host:99999".into())),
            ("https://host:123456", bad_host("host:123456")),
            ("https://host:", bad_host("host:")),
            ("https://us er@host", bad_host("us er@host")),
            ("https://@host", Ok("https://@host".into())),
            ("https://user@", bad_host("user@")),
            ("http://[::1", bad_host("[::1")),
            ("http://[::1]x", bad_host("[::1]x")),
            ("http://[zz::1]", bad_host("[zz::1]")),
            ("http://[]", bad_host("[]")),
            ("http://1:2:3", bad_host("1:2:3")),
            ("https://.", bad_host(".")),
        ];
        for (raw, expected) in cases {
            assert_eq!(validate_instance_url(raw), expected, "{raw}");
        }
        let label = format!("https://{long_label}.example");
        assert_eq!(
            validate_instance_url(&label),
            bad_host(&format!("{long_label}.example"))
        );
        // A refused value is cut at 80 characters.
        assert_eq!(
            validate_instance_url(&format!("{long_host}:x")),
            Err(format!(
                "Hostname {}… is not in valid format.",
                "b".repeat(80)
            ))
        );
        assert_eq!(
            refused_value("😀".repeat(41).as_str()),
            format!("{}…", "😀".repeat(40))
        );
        assert!(!is_valid_hostname(&"c".repeat(513)));
    }

    #[test]
    fn cli_config_structs_redact_api_keys_in_debug() {
        let ctx = CliContext {
            name: "prod".to_string(),
            api_url: "https://oneuptime.example.com".to_string(),
            api_key: "ctx-secret-key-999".to_string(),
            other: Default::default(),
        };
        let ctx_dbg = format!("{ctx:?}");
        assert!(ctx_dbg.contains("[REDACTED]"));
        assert!(!ctx_dbg.contains("ctx-secret-key-999"));

        let flags = CredentialFlags {
            api_key: Some("flag-secret-key-888".to_string()),
            url: Some("https://oneuptime.example.com".to_string()),
            context: None,
        };
        let flags_dbg = format!("{flags:?}");
        assert!(flags_dbg.contains("[REDACTED]"));
        assert!(!flags_dbg.contains("flag-secret-key-888"));

        let resolved = ResolvedCredentials {
            api_url: "https://oneuptime.example.com".to_string(),
            api_key: "resolved-secret-key-777".to_string(),
            context_name: Some("prod".to_string()),
        };
        let resolved_dbg = format!("{resolved:?}");
        assert!(resolved_dbg.contains("[REDACTED]"));
        assert!(!resolved_dbg.contains("resolved-secret-key-777"));

        // Contexts deserialization: null yields empty Contexts, non-object reports expectation.
        let from_null: Contexts = serde_json::from_str("null").unwrap_or_default();
        assert!(from_null.is_empty());
        let bad = serde_json::from_str::<Contexts>("42");
        assert!(bad
            .err()
            .is_some_and(|e| e.to_string().contains("an object of contexts")));
    }
}
