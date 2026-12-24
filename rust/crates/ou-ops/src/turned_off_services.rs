//! The containers of services that config.env turns off, which Compose leaves
//! running and `npm start` takes away (`StopTurnedOffServices.js`): the bundled
//! Valkey's last, once OneUptime runs without it and has taken over what it
//! holds.

use std::time::Duration;

use serde_json::{Map, Value};

use crate::before_update::docker;
use crate::console::{listed, Console, OK, WARN};
use crate::doctor::in_container_fallback::ask_the_app;
use crate::doctor::kubernetes::AppAnswer;
use crate::init::preflight::rendered_compose_config;
use crate::install::Install;
use crate::runner::{Command, Finished, Runner};

const VALKEY_SERVICE: &str = "valkey";
const BUNDLED_VALKEY_HOSTS: [&str; 2] = ["valkey", "redis"];
/// The settings that name the Valkey a service reads; the first one set counts.
pub(crate) const VALKEY_HOST_SETTINGS: [&str; 2] = ["VALKEY_HOST", "REDIS_HOST"];
/// What each kind of the app's `leftInValkey` is.
const LEFT_IN_VALKEY: [(&str, &str); 2] = [
    ("values", "records such as approvals and webhooks"),
    ("queues", "queued jobs"),
];
/// How long the containers have to stop.
const STOP_WITHIN: Duration = Duration::from_secs(5 * 60);

/// Containers of this install, each with its service.
#[derive(Debug, Default)]
struct Containers(Vec<(String, String)>);

impl Containers {
    fn is_one(&self) -> bool {
        self.0.len() == 1
    }

    fn services(&self) -> Vec<&str> {
        let mut services: Vec<&str> = self.0.iter().map(|(_, service)| service.as_str()).collect();
        services.sort_unstable();
        services.dedup();
        services
    }

    /// `the valkey container`, `the a and b containers`.
    fn named(&self) -> String {
        let noun = if self.is_one() {
            "container"
        } else {
            "containers"
        };
        format!("the {} {noun}", listed(&self.services()))
    }

    /// `one` of a single container, else `more`.
    fn say<'a>(&self, one: &'a str, more: &'a str) -> &'a str {
        if self.is_one() {
            one
        } else {
            more
        }
    }
}

/// The services Compose starts with config.env's settings, and the containers
/// of this install's other services: none when Docker or Compose do not say.
fn turned_off(install: &Install, runner: &dyn Runner) -> (Map<String, Value>, Containers) {
    let nothing = || (Map::new(), Containers::default());
    let Some(config) = rendered_compose_config(runner, &install.folder, &install.env) else {
        return nothing();
    };
    let project = config
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let Some(services) = config
        .get("services")
        .and_then(Value::as_object)
        .filter(|services| !services.is_empty() && !project.is_empty())
    else {
        return nothing();
    };
    let said = docker(
        install,
        runner,
        &[
            "ps",
            "--all",
            "--no-trunc",
            "--filter",
            &format!("label=com.docker.compose.project={project}"),
            "--filter",
            "label=com.docker.compose.oneoff=False",
            "--format",
            "{{.ID}} {{.Label \"com.docker.compose.service\"}}",
        ],
    );
    if !said.succeeded() {
        return nothing();
    }
    let is_id =
        |id: &str| (12..=64).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    let containers = said
        .stdout
        .lines()
        .filter_map(|line| line.trim().split_once(char::is_whitespace))
        .map(|(id, service)| (id, service.trim()))
        .filter(|(id, service)| {
            is_id(id) && !service.is_empty() && !services.contains_key(*service)
        })
        .map(|(id, service)| (id.to_string(), service.to_string()))
        .collect();
    (services.clone(), Containers(containers))
}

/// Why a command did not do what it was run for.
fn reason_of(done: &Finished) -> String {
    done.stderr
        .lines()
        .chain(done.stdout.lines())
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map_or_else(|| format!("exit code {}", done.code()), str::to_string)
}

/// Stops and removes `containers`, and says so in the words of `removed`.
fn remove(
    install: &Install,
    runner: &dyn Runner,
    containers: &Containers,
    removed: impl Fn() -> String,
    console: &mut Console<'_>,
) {
    let ids = |verb: &'static str| -> Vec<&str> {
        std::iter::once(verb)
            .chain(containers.0.iter().map(|(id, _)| id.as_str()))
            .collect()
    };
    let mut done = runner.run(
        &Command::new("docker", ids("stop"))
            .envs(&install.env.exported())
            .cwd(install.folder.clone())
            .timeout(STOP_WITHIN),
    );
    if done.succeeded() {
        done = docker(install, runner, &ids("rm"));
    }
    if done.succeeded() {
        console.say(&format!("  {OK} {}", removed()));
        return;
    }
    console.say(&format!(
        "  {WARN} Could not stop and remove {}, whose {} Compose no longer starts with config.env's settings: {}. {} on running beside OneUptime: docker stop, then docker rm, takes {} away.",
        containers.named(),
        if containers.services().len() == 1 { "service" } else { "services" },
        reason_of(&done),
        containers.say("It goes", "They go"),
        containers.say("it", "them"),
    ));
}

/// Before OneUptime starts: stops and removes the containers of services that
/// Compose no longer starts with config.env's settings, which
/// `up --remove-orphans` leaves running, but for the bundled Valkey's. Their
/// volumes stay.
pub(crate) fn stop_turned_off_services(
    install: &Install,
    runner: &dyn Runner,
    console: &mut Console<'_>,
) {
    let (_, mut containers) = turned_off(install, runner);
    containers
        .0
        .retain(|(_, service)| service != VALKEY_SERVICE);
    if containers.0.is_empty() {
        return;
    }
    let removed = || {
        format!(
            "Stopped and removed {}: with config.env's settings, Compose no longer starts {}, and would have left {} running. {} volumes stay.",
            containers.named(),
            if containers.services().len() == 1 { "that service" } else { "those services" },
            containers.say("it", "them"),
            containers.say("Its", "Their"),
        )
    };
    remove(install, runner, &containers, removed, console);
}

/// The services that reach the bundled Valkey, with the setting that says so.
fn bundled_valkey_users(services: &Map<String, Value>) -> Vec<(&str, String)> {
    let host_of = |service: &Value, setting: &str| {
        let host = service.get("environment")?.get(setting)?.as_str()?.trim();
        (!host.is_empty()).then(|| host.to_string())
    };
    services
        .iter()
        .filter_map(|(name, service)| {
            let (setting, host) = VALKEY_HOST_SETTINGS
                .iter()
                .find_map(|setting| Some((*setting, host_of(service, setting)?)))?;
            BUNDLED_VALKEY_HOSTS
                .contains(&host.to_ascii_lowercase().as_str())
                .then(|| (name.as_str(), format!("{setting}={host}")))
        })
        .collect()
}

/// What only the bundled Valkey may still hold, as the app says it: `values`
/// and `queues`. `None` when it does not say, as a release before 18.8 does not.
fn left_in_valkey(install: &Install, runner: &dyn Runner) -> Option<Vec<String>> {
    let AppAnswer::Answered { answer, .. } = ask_the_app(runner, &install.folder, &install.env)?
    else {
        return None;
    };
    let left = answer.json.as_ref()?.get("leftInValkey")?.as_array()?;
    Some(
        left.iter()
            .map(|kind| kind.as_str().unwrap_or_default().to_string())
            .collect(),
    )
}

/// Once OneUptime has started: stops and removes the bundled Valkey's container
/// when config.env turns it off, no service reaches it, and OneUptime has taken
/// over what it holds; else says why it stays (#18704).
pub(crate) fn stop_turned_off_valkey(
    install: &Install,
    runner: &dyn Runner,
    console: &mut Console<'_>,
) {
    let (services, mut valkeys) = turned_off(install, runner);
    valkeys.0.retain(|(_, service)| service == VALKEY_SERVICE);
    if valkeys.0.is_empty() {
        return;
    }
    let users = bundled_valkey_users(&services);
    if !users.is_empty() {
        say_kept(install, &valkeys, &users, console);
        return;
    }
    let left = left_in_valkey(install, runner);
    if left.as_ref().is_some_and(Vec::is_empty) {
        let removed = || {
            format!(
                "Stopped and removed {}: OneUptime runs without Valkey now, and has taken over what {} held. {} volumes stay.",
                valkeys.named(),
                valkeys.say("it", "they"),
                valkeys.say("Its", "Their"),
            )
        };
        remove(install, runner, &valkeys, removed, console);
        return;
    }
    let held = valkeys.say("it holds", "they hold");
    let why = match left {
        None => format!("did not say whether it has taken over what {held}"),
        Some(left) => {
            let kinds: Vec<&str> = LEFT_IN_VALKEY
                .iter()
                .filter(|(kind, _)| left.iter().any(|one| one == kind))
                .map(|(_, what)| *what)
                .collect();
            let kinds = if kinds.is_empty() {
                String::new()
            } else {
                format!(" ({})", kinds.join(", and "))
            };
            format!("has not taken over all {held} yet{kinds}")
        }
    };
    let them = valkeys.say("it", "them");
    console.say(&format!(
        "  {WARN} Left {} as {}: OneUptime runs without Valkey now, but {why}. Do not remove {them}: run npm start in a few minutes, which removes {them} once OneUptime has.",
        valkeys.named(),
        valkeys.say("it is", "they are"),
    ));
}

/// Says that the Valkey stays, which services still reach.
fn say_kept(
    install: &Install,
    kept: &Containers,
    users: &[(&str, String)],
    console: &mut Console<'_>,
) {
    let services: Vec<&str> = users.iter().map(|(service, _)| *service).collect();
    let mut reached: Vec<&str> = users.iter().map(|(_, pair)| pair.as_str()).collect();
    reached.sort_unstable();
    reached.dedup();
    let setting = VALKEY_HOST_SETTINGS
        .into_iter()
        .find(|setting| !install.env.or(setting, "").trim().is_empty());
    let without = setting.map_or_else(String::new, |setting| {
        let them = kept.say("it", "them");
        format!(" To run without Valkey, as OneUptime then keeps its cache in its own process, empty {setting} in config.env: npm start removes {them} once OneUptime runs without {them}.")
    });
    console.say(&format!(
        "  {WARN} Left {} running: Compose no longer starts {} with config.env's settings, but the {} {} Valkey there ({}), and would be left with none. To keep Valkey, add ha to COMPOSE_PROFILES in config.env.{without}",
        kept.named(),
        kept.say("it", "them"),
        listed(&services),
        if services.len() == 1 { "service still reaches" } else { "services still reach" },
        listed(&reached),
    ));
}
