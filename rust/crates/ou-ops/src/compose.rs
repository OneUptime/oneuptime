//! `docker compose`, run in the install's folder with config.env's settings
//! exported and `COMPOSE_FILE` made as Scripts/Install/WithConfig.sh makes
//! it: the low-RAM overlay after docker-compose.yml when
//! `ONEUPTIME_COMPOSE_OVERLAY=low-ram`, and an override file read last; and,
//! while `.env` is the link to config.env `oneuptime init` makes, Compose told
//! not to read it (`COMPOSE_DISABLE_ENV_FILE`), as WithConfig.sh tells it.

use std::path::Path;

use crate::doctor::finding::Finding;
use crate::runner::Command;
use crate::settings::Environment;

/// Words, as a command's arguments.
pub fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

/// The base compose file.
pub const BASE_COMPOSE_FILE: &str = "docker-compose.yml";

/// The override files Compose reads after the others, in WithConfig.sh's order.
pub const OVERRIDES: [&str; 4] = [
    "compose.override.yml",
    "compose.override.yaml",
    "docker-compose.override.yml",
    "docker-compose.override.yaml",
];

/// The setting that turns an overlay on.
pub const OVERLAY_SETTING: &str = "ONEUPTIME_COMPOSE_OVERLAY";

/// The value that explicitly turns off overlays.
pub const NO_OVERLAY: &str = "none";

/// The low-RAM overlay.
pub const LOW_RAM: &str = "docker-compose.low-ram.yml";

/// What `ComposeFiles.js`'s `composeFilesOf` computes for a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposeFilesInfo {
    /// The `COMPOSE_FILE` handed to Compose, or `None` when Compose reads its default.
    pub compose_file: Option<String>,
    /// The overlay file added by `ONEUPTIME_COMPOSE_OVERLAY`, if any.
    pub overlay: Option<String>,
    /// The unknown `ONEUPTIME_COMPOSE_OVERLAY` value, if any.
    pub unknown_overlay: Option<String>,
    /// The override file appended at the end, if any.
    pub override_file: Option<String>,
    /// Override files Compose reads.
    pub read: Vec<String>,
    /// Whether `COMPOSE_FILE` named override files itself.
    pub named: bool,
    /// Override files present in the folder that Compose does not read.
    pub not_read: Vec<String>,
}

/// The file name an entry of COMPOSE_FILE names, without its folders.
pub fn file_name_of(entry: &str) -> &str {
    let entry = entry.trim();
    let entry = entry.rsplit('/').next().unwrap_or(entry);
    entry.rsplit('\\').next().unwrap_or(entry)
}

/// `ComposeFiles.js`'s `composeFilesOf`: what `WithConfig.sh` hands Compose.
pub fn compose_files_of(env: &Environment, folder: &Path) -> ComposeFilesInfo {
    let separator = env.or("COMPOSE_PATH_SEPARATOR", ":");
    let present: Vec<String> = OVERRIDES
        .iter()
        .filter(|name| folder.join(name).is_file())
        .map(|name| (*name).to_string())
        .collect();
    let given = env.get("COMPOSE_FILE").map(str::trim).unwrap_or_default();
    let own_file = (!given.is_empty()).then(|| env.get("COMPOSE_FILE").unwrap_or_default());
    let overlay_name = env.get(OVERLAY_SETTING).map(str::trim).unwrap_or_default();
    let overlay_file = (overlay_name == "low-ram").then_some(LOW_RAM);
    let unknown_overlay =
        (overlay_file.is_none() && !overlay_name.is_empty() && overlay_name != NO_OVERLAY)
            .then(|| overlay_name.to_string());

    let mut files: Vec<String> = match own_file {
        Some(raw) => raw.split(separator.as_str()).map(str::to_string).collect(),
        None => Vec::new(),
    };
    let names = |list: &[String], name: &str| list.iter().any(|entry| file_name_of(entry) == name);
    let mut overlay = None;
    if let Some(overlay_file) = overlay_file {
        if files.is_empty() {
            files = vec![BASE_COMPOSE_FILE.to_string(), overlay_file.to_string()];
            overlay = Some(overlay_file.to_string());
        } else if !names(&files, overlay_file) {
            match files
                .iter()
                .position(|entry| file_name_of(entry) == BASE_COMPOSE_FILE)
            {
                Some(base) => files.insert(base + 1, overlay_file.to_string()),
                None => files.push(overlay_file.to_string()),
            }
            overlay = Some(overlay_file.to_string());
        }
    }

    let mut override_file = None;
    let mut named_overrides: Vec<String> = Vec::new();
    let read: Vec<String> = if files.is_empty() {
        present.iter().take(1).cloned().collect()
    } else {
        for &ov in &OVERRIDES {
            if names(&files, ov) {
                named_overrides.push(ov.to_string());
            }
        }
        if !named_overrides.is_empty() {
            named_overrides.clone()
        } else if let Some(first) = present.first() {
            override_file = Some(first.clone());
            files.push(first.clone());
            vec![first.clone()]
        } else {
            Vec::new()
        }
    };

    let not_read: Vec<String> = present
        .into_iter()
        .filter(|name| !read.contains(name))
        .collect();
    let compose_file = (!files.is_empty()).then(|| files.join(separator.as_str()));

    ComposeFilesInfo {
        compose_file,
        overlay,
        unknown_overlay,
        override_file,
        read,
        named: !named_overrides.is_empty(),
        not_read,
    }
}

/// `COMPOSE_FILE` as WithConfig.sh exports it, or `None` when it leaves it unset.
pub fn compose_file_of(env: &Environment, folder: &Path) -> Option<String> {
    compose_files_of(env, folder).compose_file
}

/// `ComposeFiles.js`'s `overlayFindings`: warns on an unknown `ONEUPTIME_COMPOSE_OVERLAY`.
pub fn overlay_findings(files: &ComposeFilesInfo) -> Vec<Finding> {
    let Some(unknown) = files
        .unknown_overlay
        .as_deref()
        .filter(|value| !value.is_empty())
    else {
        return Vec::new();
    };
    vec![Finding::warn(
        "compose-overlay-unknown",
        format!(
            "{OVERLAY_SETTING}={unknown} names no overlay, so OneUptime starts without one. Set it in config.env to low-ram, or to {NO_OVERLAY}."
        ),
        format!("Set {OVERLAY_SETTING} in config.env to low-ram, or to {NO_OVERLAY}."),
    )]
}

/// `ComposeFiles.js`'s `overrideFindings`: warns on override files Compose leaves out.
pub fn override_findings(files: &ComposeFilesInfo) -> Vec<Finding> {
    if files.not_read.is_empty() || files.read.is_empty() {
        return Vec::new();
    }
    let one = files.not_read.len() == 1;
    let names = files.not_read.join(" and ");
    let kept = files.read.join(" and ");
    let it = if one { "it" } else { "them" };
    let verb = if one { "is" } else { "are" };
    let holds = if one { "it holds" } else { "they hold" };
    let message = if files.named {
        format!(
            "{names} {verb} in this folder, but Compose does not read {it}: COMPOSE_FILE names {kept} instead. Name {it} in COMPOSE_FILE too, or move what {holds} into {kept}."
        )
    } else {
        format!(
            "{names} {verb} in this folder, but Compose does not read {it}: it reads one override file alone, {kept}. Move what {holds} into {kept}, then remove {it}."
        )
    };
    vec![Finding::warn(
        "compose-override-ignored",
        message,
        format!("Consolidate your Compose overrides into {kept}."),
    )]
}

/// The file Compose reads its settings from by itself, in the folder it runs in.
const COMPOSE_ENV_FILE: &str = ".env";

/// The install's settings, in its folder.
const CONFIG_FILE: &str = "config.env";

/// Whether `.env` in `folder` is a link to the folder's config.env, as
/// `oneuptime init` makes it: what `[ -L .env ] && [ .env -ef config.env ]`
/// says in WithConfig.sh.
pub fn env_file_links_to_config(folder: &Path) -> bool {
    let link = folder.join(COMPOSE_ENV_FILE);
    let is_link = std::fs::symlink_metadata(&link).is_ok_and(|meta| meta.file_type().is_symlink());
    if !is_link {
        return false;
    }
    match (
        std::fs::canonicalize(&link),
        std::fs::canonicalize(folder.join(CONFIG_FILE)),
    ) {
        (Ok(linked), Ok(config)) => linked == config,
        _ => false,
    }
}

/// `docker compose <args>` in `folder`, as WithConfig.sh runs it. Every
/// setting of config.env is in its environment, so while `.env` is the link to
/// config.env (`oneuptime init`), Compose is told not to read it again: it
/// refuses some lines this reads (#14015), and stopped on them.
pub fn compose(folder: &Path, env: &Environment, args: &[String]) -> Command {
    let mut all = vec!["compose".to_string()];
    all.extend(args.iter().cloned());
    let mut command = Command::new("docker", all)
        .envs(&env.exported())
        .cwd(folder.to_path_buf());
    if let Some(files) = compose_file_of(env, folder) {
        command = command.env("COMPOSE_FILE", &files);
    }
    if env_file_links_to_config(folder) {
        command = command.env("COMPOSE_DISABLE_ENV_FILE", "true");
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::fs::symlink;

    use crate::settings::Settings;

    fn disables_env_file(folder: &Path) -> bool {
        let env = Environment::new(Settings::default(), HashMap::new());
        compose(folder, &env, &words(&["ps"]))
            .env
            .iter()
            .any(|(name, value)| name == "COMPOSE_DISABLE_ENV_FILE" && value == "true")
    }

    /// The link `oneuptime init` makes is not read by Compose a second time;
    /// a .env of the folder's own, a link elsewhere, or none is left to it.
    #[test]
    fn compose_reads_no_env_file_while_it_is_the_link_to_config_env(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        std::fs::write(folder.path().join(CONFIG_FILE), "HOST=example.com\n")?;
        assert!(!disables_env_file(folder.path()), "no .env");

        symlink(CONFIG_FILE, folder.path().join(COMPOSE_ENV_FILE))?;
        assert!(env_file_links_to_config(folder.path()));
        assert!(disables_env_file(folder.path()), "the link init makes");

        std::fs::remove_file(folder.path().join(COMPOSE_ENV_FILE))?;
        std::fs::write(
            folder.path().join(COMPOSE_ENV_FILE),
            "COMPOSE_PROJECT_NAME=own\n",
        )?;
        assert!(!disables_env_file(folder.path()), "a .env of its own");

        std::fs::remove_file(folder.path().join(COMPOSE_ENV_FILE))?;
        std::fs::write(folder.path().join("other.env"), "X=1\n")?;
        symlink("other.env", folder.path().join(COMPOSE_ENV_FILE))?;
        assert!(!disables_env_file(folder.path()), "a link to another file");
        Ok(())
    }
}
