//! `docker compose`, run in the install's folder with config.env's settings
//! exported and `COMPOSE_FILE` made as Scripts/Install/WithConfig.sh makes
//! it: the low-RAM overlay after docker-compose.yml when
//! `ONEUPTIME_COMPOSE_OVERLAY=low-ram`, and an override file read last; and,
//! while `.env` is the link to config.env `oneuptime init` makes, Compose told
//! not to read it (`COMPOSE_DISABLE_ENV_FILE`), as WithConfig.sh tells it.

use std::path::Path;

use crate::runner::Command;

/// Words, as a command's arguments.
pub fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}
use crate::settings::Environment;

/// The override files Compose reads after the others, in WithConfig.sh's order.
const OVERRIDES: [&str; 4] = [
    "compose.override.yml",
    "compose.override.yaml",
    "docker-compose.override.yml",
    "docker-compose.override.yaml",
];

/// The low-RAM overlay.
const LOW_RAM: &str = "docker-compose.low-ram.yml";

/// The file name an entry of COMPOSE_FILE names, without its folders.
fn file_name_of(entry: &str) -> &str {
    let entry = entry.trim();
    let entry = entry.rsplit('/').next().unwrap_or(entry);
    entry.rsplit('\\').next().unwrap_or(entry)
}

/// `COMPOSE_FILE` as WithConfig.sh exports it, or `None` when it leaves it unset.
pub fn compose_file_of(env: &Environment, folder: &Path) -> Option<String> {
    let separator = env.or("COMPOSE_PATH_SEPARATOR", ":");
    let given = env.get("COMPOSE_FILE").map(str::trim).unwrap_or_default();
    let mut files: Vec<String> = if given.is_empty() {
        Vec::new()
    } else {
        given
            .split(separator.as_str())
            .map(str::to_string)
            .collect()
    };
    let names =
        |files: &[String], name: &str| files.iter().any(|entry| file_name_of(entry) == name);
    if env.get("ONEUPTIME_COMPOSE_OVERLAY").map(str::trim) == Some("low-ram") {
        if files.is_empty() {
            files = vec!["docker-compose.yml".to_string(), LOW_RAM.to_string()];
        } else if !names(&files, LOW_RAM) {
            match files
                .iter()
                .position(|entry| file_name_of(entry) == "docker-compose.yml")
            {
                Some(base) => files.insert(base + 1, LOW_RAM.to_string()),
                None => files.push(LOW_RAM.to_string()),
            }
        }
    }
    if files.is_empty() {
        return None;
    }
    if !OVERRIDES.iter().any(|name| names(&files, name)) {
        if let Some(found) = OVERRIDES.iter().find(|name| folder.join(name).is_file()) {
            files.push(found.to_string());
        }
    }
    Some(files.join(separator.as_str()))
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
