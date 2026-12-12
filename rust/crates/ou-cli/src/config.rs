//! Configuration file (`~/.oneuptime/config.json`) and credential resolution
//! matching `packages/CLI/Core/ConfigManager.ts` (`#13728`).

use ou_config::EnvSource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Saved CLI connection context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliContext {
    /// Context name (e.g. `"default"`, `"prod"`).
    pub name: String,
    /// Base URL of the OneUptime instance (no trailing slash).
    pub api_url: String,
    /// Project or master API key.
    pub api_key: String,
}

/// On-disk JSON structure stored in `~/.oneuptime/config.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CliConfig {
    /// Name of the active context, or empty if none.
    #[serde(default)]
    pub current_context: String,
    /// Saved contexts keyed by context name.
    #[serde(default)]
    pub contexts: BTreeMap<String, CliContext>,
}

/// CLI flag overrides passed by the user for credential resolution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CredentialFlags {
    /// `--api-key <key>`
    pub api_key: Option<String>,
    /// `--url <url>`
    pub url: Option<String>,
    /// `--context <name>`
    pub context: Option<String>,
}

/// Resolved API key + instance URL + optional context name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCredentials {
    /// Resolved OneUptime instance URL (trailing slash stripped).
    pub api_url: String,
    /// Resolved API key.
    pub api_key: String,
    /// Matched saved context name if credentials came directly from a saved context.
    pub context_name: Option<String>,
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
        let mut serialized = serde_json::to_string_pretty(config)
            .map_err(|e| format!("Failed to serialize CLI config: {e}"))?;
        serialized.push('\n');
        fs::write(&self.config_path, serialized)
            .map_err(|e| format!("Failed to write CLI config: {e}"))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = fs::Permissions::from_mode(0o600);
            fs::set_permissions(&self.config_path, perms)
                .map_err(|e| format!("Failed to set 0600 permissions on config: {e}"))?;
        }

        Ok(())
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
            return Ok(ResolvedCredentials {
                api_url,
                api_key,
                context_name: None,
            });
        }

        if let (Some(ek), Some(eu)) = (env_key.clone(), env_url.clone()) {
            return Ok(ResolvedCredentials {
                api_url: flag_url.unwrap_or(eu),
                api_key: flag_key.unwrap_or(ek),
                context_name: None,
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

        if flag_key.is_some() || flag_url.is_some() || env_key.is_some() || env_url.is_some() {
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

/// Validates that a URL is an `http://` or `https://` URL with a non-empty host.
pub fn validate_instance_url(raw: &str) -> Result<String, String> {
    let cleaned = strip_trailing_slashes(raw);
    let parsed = url::Url::parse(&cleaned).map_err(|_| {
        format!("Invalid OneUptime URL: \"{raw}\". Must start with http:// or https://.")
    })?;
    let scheme = parsed.scheme();
    if (scheme != "http" && scheme != "https") || parsed.host_str().is_none() {
        return Err(format!(
            "Invalid OneUptime URL: \"{raw}\". Must start with http:// or https://."
        ));
    }
    Ok(cleaned)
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
        })?;
        mgr.add_context(CliContext {
            name: "prod".into(),
            api_url: "https://prod.example".into(),
            api_key: "prod-key-12345".into(),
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
        assert!(validate_instance_url("ftp://oneuptime.com").is_err());
        assert!(validate_instance_url("not-a-url").is_err());

        Ok(())
    }
}
