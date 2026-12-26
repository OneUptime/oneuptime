//! What `npm start` checks and sets in config.env before it starts OneUptime,
//! for `oneuptime update`, once the new release's images are here (#18707): a
//! release brings settings of its own, whose placeholders get values of this
//! install's.

use std::fs;
use std::path::Path;

use crate::console::{line, listed, Console, OK, STOP, WARN};
use crate::files::{current_uid, unreadable_finding_of};
use crate::ingress::follow_ingress_port;
use crate::install::Context;
use crate::secrets::{generate_secret, generate_vapid_keys};
use crate::settings::Settings;
use crate::CONFIG_FILE;

use super::missing_valkey::missing_valkey;
use super::preflight::{cname_records, database_secrets, placeholder_secrets, preflight, Config};
use super::{is_check_skipped, InitArgs, InitContext, InitHooks, DOCS_URL, HEADING, SKIP_SETTING};

/// What a proxy on this server is given in place of an ingress on every address.
const REVERSE_PROXY_DOCS_URL: &str =
    "https://oneuptime.com/docs/installation/docker-compose#use-your-own-reverse-proxy";

/// The settings that publish the ingress, with the port each has by default.
const INGRESS_PORTS: [(&str, &str); 2] = [
    ("ONEUPTIME_HTTP_PORT", "80"),
    ("STATUS_PAGE_HTTPS_PORT", "443"),
];

/// Whether OneUptime can be started with the config.env in `folder`, which has
/// what this release wants in it then; `false` once what is wrong is said.
pub(crate) fn ready_to_start(
    folder: &Path,
    context: &Context<'_>,
    console: &mut Console<'_>,
) -> bool {
    let path = folder.join(CONFIG_FILE);
    let contents = match fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(error) => {
            let why = unreadable_finding_of(&path, "oneuptime update", current_uid()).map_or_else(
                || format!("{CONFIG_FILE} could not be read: {error}."),
                |found| format!("{} {}", found.message, found.fix),
            );
            console.say(&line(STOP, &why));
            return false;
        }
    };
    let mut config = Config {
        path: &path,
        contents,
    };
    let (mut make_secret, mut make_vapid_keys) = (generate_secret, generate_vapid_keys);
    let mut checked = InitContext {
        runner: context.runner,
        process: context.process.clone(),
        uid: current_uid(),
        make_secret: &mut make_secret,
        make_vapid_keys: &mut make_vapid_keys,
    };
    let hooks = InitHooks {
        now: context.now,
        ..InitHooks::system()
    };
    console.say("");
    if !is_check_skipped(&context.process, &config.settings(), console) {
        console.say(HEADING);
        let args = InitArgs::default();
        if preflight(&args, &mut checked, &hooks, folder, &mut config, console) {
            console.say("");
            console.say(&format!("Nothing was restarted: the release that ran still runs. Fix what is marked {STOP}, then run oneuptime update again, or run it without these checks: {SKIP_SETTING}=true oneuptime update. The Docker Compose guide has more: {DOCS_URL}"));
            return false;
        }
    }
    if database_secrets(&mut checked, folder, &mut config, console).is_err() {
        return false;
    }
    placeholder_secrets(&mut checked, &mut config, console);
    point_probes_at_ingress(&mut config, console);
    cname_records(&mut config, console);
    missing_valkey(&checked, folder, &mut config, console);
    if let Some(warning) = ingress_around_a_proxy(&config.settings()) {
        console.warn(&line(WARN, &warning));
    }
    true
}

/// `FollowIngressPort.js`: the bundled probes reach OneUptime where its ingress is published.
fn point_probes_at_ingress(config: &mut Config<'_>, console: &mut Console<'_>) {
    let followed = follow_ingress_port(&config.contents);
    let Some(url) = followed.url.filter(|_| !followed.moved.is_empty()) else {
        return;
    };
    if config.write(followed.contents).is_ok() {
        let (probes, are) = if followed.moved.len() == 1 {
            ("probe", "is")
        } else {
            ("probes", "are")
        };
        console.say(&line(
            OK,
            &format!(
                "Pointed the bundled {probes} at the ingress: {} {are} now {url} in {CONFIG_FILE}.",
                listed(&followed.moved)
            ),
        ));
    }
}

/// `CheckIngressPorts.js`: with a proxy counted in front (`TRUSTED_PROXY_HOPS`), an ingress moved
/// off its port for it and still published on every address of the server.
fn ingress_around_a_proxy(settings: &Settings) -> Option<String> {
    let hops = settings.trimmed("TRUSTED_PROXY_HOPS").parse::<u32>().ok()?;
    if hops < 2 {
        return None;
    }
    let ports: Vec<(&str, String)> = INGRESS_PORTS
        .into_iter()
        .map(|(name, default)| (name, default, settings.trimmed(name)))
        .filter(|(_, default, port)| {
            port != default
                && (1..=5).contains(&port.len())
                && port.bytes().all(|byte| byte.is_ascii_digit())
        })
        .map(|(name, _, port)| (name, port))
        .collect();
    let (name, port) = ports.first()?;
    let with = |address: &str| {
        let set: Vec<String> = ports
            .iter()
            .map(|(name, port)| format!("{name}={address}{port}"))
            .collect();
        listed(&set)
    };
    let one = ports.len() == 1;
    Some(format!(
        "{CONFIG_FILE} sets TRUSTED_PROXY_HOPS={hops}, so OneUptime takes each visitor's address from what your proxy writes, which holds only while that proxy is the one way in. {} {} OneUptime on every address of this server, around the proxy. With the proxy on this server, publish {} on the loopback address only: set {} in {CONFIG_FILE}, then run npm start. If a firewall already lets only your proxy reach {}, write the address {} published on instead, such as {name}=0.0.0.0:{port}, and this warning stops. See {REVERSE_PROXY_DOCS_URL}",
        with(""),
        if one { "publishes" } else { "publish" },
        if one { "it" } else { "them" },
        with("127.0.0.1:"),
        if one { "this port" } else { "these ports" },
        if one { "it is" } else { "they are" },
    ))
}
