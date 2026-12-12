//! `docker compose`, run in the install's folder with config.env's settings
//! exported and `COMPOSE_FILE` made as Scripts/Install/WithConfig.sh makes
//! it: the low-RAM overlay after docker-compose.yml when
//! `ONEUPTIME_COMPOSE_OVERLAY=low-ram`, and an override file read last.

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

/// `docker compose <args>` in `folder`, as WithConfig.sh runs it.
pub fn compose(folder: &Path, env: &Environment, args: &[String]) -> Command {
    let mut all = vec!["compose".to_string()];
    all.extend(args.iter().cloned());
    let mut command = Command::new("docker", all)
        .envs(&env.exported())
        .cwd(folder.to_path_buf());
    if let Some(files) = compose_file_of(env, folder) {
        command = command.env("COMPOSE_FILE", &files);
    }
    command
}
