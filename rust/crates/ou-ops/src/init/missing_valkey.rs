//! A config.env of an older release names the bundled Valkey, which Compose
//! now starts only with the `ha` profile or a scale tier's, and the server
//! waits for the Valkey its settings name: on a new server it never started
//! (#17210). As npm start's step does (`MissingValkey.js`), the setting is
//! emptied, or that profile turned on where config.env says the Valkey is
//! wanted. When Docker does not answer, nothing changes.

use std::path::Path;

use serde_json::{Map, Value};

use super::preflight::{rendered_compose_config, Config};
use super::InitContext;
use crate::console::{line, listed, Console, OK, WARN};
use crate::runner::Command;
use crate::settings::{set_setting, Environment, Settings};
use crate::update_parity::{
    uses_valkey_compose_profile, KeptOldDefaults, KEEP_OLD_DEFAULTS_SETTING,
};

/// `VALKEY_HOST`, and its name before 13.0.0, which OneUptime still reads.
const HOST_SETTINGS: [&str; 2] = ["VALKEY_HOST", "REDIS_HOST"];

/// The bundled Valkey's service, and its network alias.
const BUNDLED_HOSTS: [&str; 2] = ["valkey", "redis"];

const PROFILES_SETTING: &str = "COMPOSE_PROFILES";

/// A setting that names the bundled Valkey, and the name it gives it.
struct Named {
    setting: &'static str,
    host: String,
}

fn bundled_valkey_settings_of(settings: &Settings) -> Vec<Named> {
    HOST_SETTINGS
        .into_iter()
        .map(|setting| Named {
            setting,
            host: settings.trimmed(setting),
        })
        .filter(|named| BUNDLED_HOSTS.contains(&named.host.to_lowercase().as_str()))
        .collect()
}

/// The bundled Valkey `service` (of `docker compose config`) reaches, as
/// OneUptime reads its environment.
fn bundled_valkey_of(service: &Value) -> Option<String> {
    let environment = service.get("environment")?;
    HOST_SETTINGS
        .into_iter()
        .filter_map(|setting| environment.get(setting)?.as_str())
        .map(|host| host.trim().to_lowercase())
        .find(|host| !host.is_empty())
        .filter(|host| BUNDLED_HOSTS.contains(&host.as_str()))
}

/// Whether `service` answers to `host`: by its name, its container's, or a
/// network alias.
fn answers_to(name: &str, service: &Value, host: &str) -> bool {
    let is_host = |given: &Value| {
        given
            .as_str()
            .is_some_and(|given| given.eq_ignore_ascii_case(host))
    };
    let networks = service.get("networks").and_then(Value::as_object);
    name.eq_ignore_ascii_case(host)
        || service.get("container_name").is_some_and(is_host)
        || networks.into_iter().flat_map(Map::values).any(|network| {
            network
                .get("aliases")
                .and_then(Value::as_array)
                .is_some_and(|aliases| aliases.iter().any(is_host))
        })
}

/// Whether an `extra_hosts` line of `service` says where `host` is.
fn is_told_of(service: &Value, host: &str) -> bool {
    match service.get("extra_hosts") {
        Some(Value::Array(lines)) => lines.iter().filter_map(Value::as_str).any(|line| {
            line.split(['=', ':'])
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case(host))
        }),
        Some(Value::Object(hosts)) => hosts.keys().any(|name| name.eq_ignore_ascii_case(host)),
        _ => false,
    }
}

/// Whether a service `config` (`docker compose config`) starts reaches the
/// bundled Valkey while nothing it starts, and no Valkey of the operator's
/// own, answers to that name.
fn waits_for_no_valkey(config: &Value) -> bool {
    let Some(services) = config.get("services").and_then(Value::as_object) else {
        return false;
    };
    let mut reached = services
        .values()
        .filter_map(|service| Some((service, bundled_valkey_of(service)?)))
        .peekable();
    reached.peek().is_some()
        && reached.all(|(user, host)| {
            !is_told_of(user, &host)
                && !services
                    .iter()
                    .any(|(name, service)| answers_to(name, service, &host))
        })
}

/// Why config.env wants the bundled Valkey all the same, said after "as".
fn wanted_because(settings: &Settings, named: &[Named]) -> Option<String> {
    let kept = KeptOldDefaults::parse(settings.get(KEEP_OLD_DEFAULTS_SETTING));
    if HOST_SETTINGS
        .into_iter()
        .any(|setting| kept.contains(setting))
    {
        return Some(format!(
            "{KEEP_OLD_DEFAULTS_SETTING} keeps {}",
            settings_named(named)
        ));
    }
    uses_valkey_compose_profile(settings)
        .then(|| "a scale tier config.env names shares it".to_string())
}

fn settings_named(named: &[Named]) -> String {
    listed(&named.iter().map(|entry| entry.setting).collect::<Vec<_>>())
}

fn pairs_of(named: &[Named]) -> String {
    listed(
        &named
            .iter()
            .map(|entry| format!("{}={}", entry.setting, entry.host))
            .collect::<Vec<_>>(),
    )
}

/// config.env's text that lets OneUptime start, and the line to say.
/// `profiles`: `COMPOSE_PROFILES` as Compose is run with it.
fn without_missing_valkey(contents: &str, profiles: &str, named: &[Named]) -> (String, String) {
    let pairs = pairs_of(named);
    if let Some(because) = wanted_because(&Settings::parse(contents), named) {
        let mut all: Vec<&str> = profiles
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|profile| !profile.is_empty())
            .collect();
        all.push("ha");
        return (
            set_setting(contents, PROFILES_SETTING, &all.join(",")),
            format!("Added ha to {PROFILES_SETTING} in config.env, so that Compose starts Valkey: {pairs} makes OneUptime wait for it, and nothing started it. It is not emptied, as {because}."),
        );
    }
    let emptied = named.iter().fold(contents.to_string(), |text, entry| {
        set_setting(&text, entry.setting, "")
    });
    (
        emptied,
        format!("Emptied {} in config.env: {pairs} made OneUptime wait for a Valkey that Compose no longer starts by itself and that does not run here. OneUptime keeps its cache in its own process instead. To run Valkey, set VALKEY_HOST=valkey and add ha to {PROFILES_SETTING} in config.env.", settings_named(named)),
    )
}

/// `MissingValkey.js`'s `checkForMissingValkey`.
pub(super) fn missing_valkey(
    context: &InitContext<'_>,
    folder: &Path,
    config: &mut Config<'_>,
    console: &mut Console<'_>,
) {
    let settings = config.settings();
    let named = bundled_valkey_settings_of(&settings);
    if named.is_empty() {
        return;
    }
    let env = Environment::new(settings, context.process.clone());
    let Some(rendered) = rendered_compose_config(context.runner, folder, &env) else {
        return;
    };
    let project = rendered
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if project.is_empty() || !waits_for_no_valkey(&rendered) {
        return;
    }
    let of_project = format!("label=com.docker.compose.project={project}");
    let running = context.runner.run(
        &Command::new(
            "docker",
            [
                "ps",
                "--quiet",
                "--filter",
                of_project.as_str(),
                "--filter",
                "label=com.docker.compose.service=valkey",
            ],
        )
        .cwd(folder.to_path_buf()),
    );
    if !running.succeeded() || !running.stdout.trim().is_empty() {
        return;
    }
    let (contents, said) =
        without_missing_valkey(&config.contents, &env.or(PROFILES_SETTING, ""), &named);
    match config.write(contents) {
        Ok(()) => console.say(&line(OK, &said)),
        Err(reason) => console.warn(&line(WARN, &format!(
            "{} in config.env makes OneUptime wait for a Valkey that Compose does not start and that does not run here, and config.env could not be changed: {reason}. Empty {} in it to run without Valkey, or add ha to {PROFILES_SETTING} to start it.",
            pairs_of(&named),
            settings_named(&named)
        ))),
    }
}
