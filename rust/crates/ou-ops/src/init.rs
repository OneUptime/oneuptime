//! `oneuptime init`: config.env for a Docker Compose install, written as the
//! installer (`packages/Home/Scripts/Install.sh`) and the first steps of
//! `npm start` (`Preflight.js`, `MemoryBudget.js`, `LowRamProfile.js`,
//! `PostgresDataVersion.js`, `GenerateDatabasePassword.js`,
//! `ReplacePlaceholderSecrets.js`, `PointCnameRecordsAtHost.js`) write it, so
//! that what one wrote, the other reads:
//!
//! - created from `config.example.env`, readable by its owner alone, with the
//!   HOST, HTTPS, overlay, product profile, first admin, SMTP email, and
//!   sign-up settings from flags, `ONEUPTIME_*` environment variables, or the
//!   interactive wizard;
//! - Docker (and boot state), memory (with low-RAM offer and per-service
//!   memory budget sizing), disk (and larger mounted data disk), outbound
//!   proxy, overlays/overrides, ports, scale tiers, PostgreSQL data version
//!   (new install and existing-volume `PG_VERSION`), picked ports, HOST/DNS,
//!   image registry, SSL/Let's Encrypt, PROXY protocol, trusted CAs, own
//!   certificate, and setting names/values checked;
//! - `DATABASE_PASSWORD` and `ENCRYPTION_SECRET` given random values while
//!   PostgreSQL has no database yet;
//! - every other placeholder secret, bundled datastores' passwords, a browser
//!   push key pair, and custom domains' CNAME target populated;
//! - `.env` linked to `config.env` for `docker compose`.

use std::collections::HashMap;
use std::fs;
use std::io::IsTerminal;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use clap::Args;
use serde_json::Value;

use crate::compose::{
    compose, compose_file_of, compose_files_of, overlay_findings, override_findings, words,
};
use crate::console::{line, listed, Console, OK, STOP, WARN};
use crate::doctor::config_checks::{
    host_findings, image_registry_findings, picked_port_findings, point_cname_records_at_host,
    proxy_protocol_findings, SHIPPED_CNAME_PLACEHOLDER,
};
use crate::doctor::finding::{Finding, Level};
use crate::files::{
    make_private, not_written_reason_of, shared_finding_of, unreadable_finding_of,
    write_file_atomically, PRIVATE_MODE,
};
use crate::memory_budget::{
    apply_memory_budget, below_minimum_advice, is_low_ram_undecided, offer_low_ram_profile,
    uses_low_ram_override,
};
use crate::preflight_checks::{
    data_disk_findings, default_is_port_in_use, default_lookup_host, detected_local_ipv4, disk_at,
    dns_findings, docker_boot_findings, known_setting_names, outbound_proxy_findings,
    own_certificate_findings, port_findings, preflight_message_of, scale_tier_start_findings,
    setting_name_findings, setting_value_findings, ssl_findings, tls_setting_in_config_findings,
    trusted_ca_file_findings, DaemonInfo, DnsLookup, HostInfo, HOST_SETTING_NAMES,
};
use crate::runner::{Command, Finished, Runner};
use crate::secrets::{
    add_vapid_keys, describe_cleared_acme_key, describe_external_datastore_password,
    describe_made_vapid_keys, describe_no_vapid_keys, describe_replaced_secrets,
    describe_unchanged_config, describe_uncleared_acme_key, replace_placeholder_secrets, VapidKeys,
};
use crate::settings::{
    assigned_key_of, installer_current_value, set_config_literal, set_config_value, set_setting,
    split_line_ending, unquoted_value_of, written_alike, Environment, Settings,
};
use crate::{CONFIG_FILE, CONFIG_TEMPLATE};

/// `oneuptime init`'s options: the installer's settings, as flags.
#[derive(Debug, Clone, Default, Args)]
pub struct InitArgs {
    /// The install's folder: the oneuptime folder git clone made.
    #[arg(long, default_value = ".")]
    pub folder: PathBuf,
    /// The address people open OneUptime at, a domain name or an IP address (the installer's ONEUPTIME_HOST).
    #[arg(long)]
    pub host: Option<String>,
    /// How people connect over HTTPS: http, letsencrypt or proxy (ONEUPTIME_HTTPS_MODE).
    #[arg(long, value_name = "MODE")]
    pub https_mode: Option<String>,
    /// Where Let's Encrypt sends certificate expiry notices (ONEUPTIME_LETS_ENCRYPT_EMAIL).
    #[arg(long, value_name = "EMAIL")]
    pub lets_encrypt_email: Option<String>,
    /// With --https-mode proxy: whether the proxy runs on this server, yes or no (ONEUPTIME_PROXY_ON_THIS_SERVER).
    #[arg(long, value_name = "YES_OR_NO")]
    pub proxy_on_this_server: Option<String>,
    /// Compose overlay to enable: low-ram or none (ONEUPTIME_COMPOSE_OVERLAY).
    #[arg(long, value_name = "OVERLAY")]
    pub overlay: Option<String>,
    /// OneUptime product profile: full, monitoring-and-status-pages, or incident-response (ONEUPTIME_PROFILE).
    #[arg(long, value_name = "PROFILE")]
    pub profile: Option<String>,
    /// Email address for the initial admin account created at first start (ONEUPTIME_FIRST_ADMIN_EMAIL).
    #[arg(long, value_name = "EMAIL")]
    pub first_admin_email: Option<String>,
    /// Password (15 to 100 chars) for the initial admin account (ONEUPTIME_FIRST_ADMIN_PASSWORD).
    #[arg(long, value_name = "PASSWORD")]
    pub first_admin_password: Option<String>,
    /// SMTP mail server hostname for outbound email (ONEUPTIME_SMTP_HOST).
    #[arg(long, value_name = "HOST")]
    pub smtp_host: Option<String>,
    /// SMTP mail server port (default 587; ONEUPTIME_SMTP_PORT).
    #[arg(long, value_name = "PORT")]
    pub smtp_port: Option<String>,
    /// SMTP username (ONEUPTIME_SMTP_USERNAME).
    #[arg(long, value_name = "USERNAME")]
    pub smtp_username: Option<String>,
    /// SMTP password (ONEUPTIME_SMTP_PASSWORD).
    #[arg(long, value_name = "PASSWORD")]
    pub smtp_password: Option<String>,
    /// Sender email address for outbound email (ONEUPTIME_SMTP_FROM).
    #[arg(long, value_name = "EMAIL")]
    pub smtp_from: Option<String>,
    /// Sender display name for outbound email (default OneUptime; ONEUPTIME_SMTP_FROM_NAME).
    #[arg(long, value_name = "NAME")]
    pub smtp_from_name: Option<String>,
    /// Disable public sign-up from first start: true or false (ONEUPTIME_DISABLE_SIGNUP).
    #[arg(long, value_name = "BOOL")]
    pub disable_signup: Option<String>,
    /// Skip interactive prompts even when stdin and stdout are a terminal.
    #[arg(long)]
    pub non_interactive: bool,
}

/// What `oneuptime init` runs with.
pub struct InitContext<'a> {
    /// Runs docker and df.
    pub runner: &'a dyn Runner,
    /// The process's environment: the installer's settings, and Compose's.
    pub process: HashMap<String, String>,
    /// This user, for who may read config.env.
    pub uid: Option<u32>,
    /// A new secret, as `crypto.randomBytes(32).toString("hex")`.
    pub make_secret: &'a mut dyn FnMut() -> String,
    /// A new browser push key pair.
    pub make_vapid_keys: &'a mut dyn FnMut() -> Result<VapidKeys, String>,
}

impl std::fmt::Debug for InitContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InitContext")
            .field("uid", &self.uid)
            .finish_non_exhaustive()
    }
}

/// Callback probing whether `host:port` is accepting connections.
pub type PortProbe<'a> = &'a dyn Fn(&str, u16) -> Option<bool>;

/// Callback performing a DNS lookup for a hostname.
pub type HostLookup<'a> = &'a dyn Fn(&str) -> DnsLookup;

/// Injectable environment hooks for interactive prompts, host checks, TCP port
/// probes, DNS lookups, and clock (`Preflight.js::run` options).
pub struct InitHooks<'a> {
    /// Whether stdin and stdout are an interactive terminal.
    pub interactive: bool,
    /// Local host identity for systemd Docker boot check (`None` skips boot check).
    pub host: Option<HostInfo>,
    /// Probe whether `host:port` is accepting connections (`None` skips port bind checks).
    pub is_port_in_use: Option<PortProbe<'a>>,
    /// DNS lookup for `HOST` (`None` skips DNS check).
    pub lookup_host: Option<HostLookup<'a>>,
    /// Suggested address in interactive wizard (`None` uses detected IPv4 or `localhost`).
    pub suggested_address: Option<String>,
    /// Current UTC time for certificate expiry checks.
    pub now: DateTime<Utc>,
}

impl Default for InitHooks<'_> {
    fn default() -> Self {
        Self {
            interactive: false,
            host: None,
            is_port_in_use: None,
            lookup_host: None,
            suggested_address: None,
            now: Utc::now(),
        }
    }
}

impl InitHooks<'static> {
    /// Real host hooks used by `oneuptime init` on an operator's terminal.
    pub fn system() -> Self {
        Self {
            interactive: std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
            host: Some(HostInfo::current()),
            is_port_in_use: Some(&default_is_port_in_use),
            lookup_host: Some(&default_lookup_host),
            suggested_address: None,
            now: Utc::now(),
        }
    }
}

impl std::fmt::Debug for InitHooks<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InitHooks")
            .field("interactive", &self.interactive)
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

/// The heading `npm start`'s checks print under (StartOutput.js).
pub const HEADING: &str = "Checking this server before OneUptime starts:";
const SKIP_SETTING: &str = "ONEUPTIME_SKIP_PREFLIGHT";
const DOCS_URL: &str = "https://oneuptime.com/docs/installation/docker-compose";
const DOCKER_INSTALL_URL: &str = "https://docs.docker.com/engine/install/";
const COMPOSE_INSTALL_URL: &str = "https://docs.docker.com/compose/install/linux/";
const DATA_DISK_URL: &str =
    "https://oneuptime.com/docs/installation/docker-compose#put-oneuptimes-data-on-its-own-disk";
const CHANGE_PASSWORD_DOCS_URL: &str =
    "https://oneuptime.com/docs/installation/docker-compose#change-the-database-password";
const MINIMUM_MEMORY_BYTES: u64 = 7_000_000_000;
const MINIMUM_FREE_DISK_BYTES: u64 = 20_000_000_000;
const MINIMUM_DOCKER_VERSION: (u64, u64) = (20, 10);
const DOCKER_INFO_FORMAT: &str =
    "{{.ServerVersion}}|{{.MemTotal}}|{{.DockerRootDir}}|{{.Name}}|{{.SecurityOptions}}";

/// The service of the bundled PostgreSQL, and where its image keeps its data.
const POSTGRES_SERVICE: &str = "postgres";
const POSTGRES_DATA: &str = "/var/lib/postgresql/data";
/// The major version Compose runs without POSTGRES_VERSION, and a new install's.
const DEFAULT_POSTGRES_VERSION: u64 = 15;
const TARGET_POSTGRES_VERSION: u64 = 17;
const STOCK_REPOSITORIES: [&str; 4] = [
    "postgres",
    "library/postgres",
    "docker.io/library/postgres",
    "docker.io/postgres",
];

/// GenerateDatabasePassword.js's look into PostgreSQL's data directory.
pub const DATABASE_STATE_SCRIPT: &str = "if [ -s \"$PGDATA/PG_VERSION\" ]; then echo oneuptime-database:created; else echo oneuptime-database:not-created; fi";
const DATABASE_STATE_MARK: &str = "oneuptime-database:";
const ALLOW_PLACEHOLDER_SECRETS: &str = "ONEUPTIME_ALLOW_PLACEHOLDER_SECRETS";
/// The file Docker Compose reads settings from by itself, beside its files.
const COMPOSE_ENV_FILE: &str = ".env";

fn is_truthy(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// Install.sh's `cleaned_host`: an address as people type it, without a
/// scheme, a path or spaces.
pub fn cleaned_host(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            let scheme_end = line.find("://").filter(|at| {
                let scheme = &line[..*at];
                scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                    && scheme
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
            });
            let rest = scheme_end.map_or(line, |at| &line[at + 3..]);
            rest.split(['/', '?', '#'])
                .next()
                .unwrap_or_default()
                .to_string()
        })
        .collect::<String>()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// Why Install.sh refuses `host`, or `None` for an address people can open.
pub fn host_problem(host: &str) -> Option<String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "[].:_-".contains(c);
    if host.is_empty() || !host.chars().all(allowed) {
        return Some(format!("\"{host}\" is not an address people can open. Run this again with a domain name or an IP address, such as ONEUPTIME_HOST=oneuptime.example.com."));
    }
    if host.starts_with('[') || host.matches(':').count() < 2 {
        return None;
    }
    if host
        .chars()
        .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
    {
        return Some(format!("\"{host}\" is an IPv6 address without brackets, which no browser can open. Run this again with it in brackets, such as ONEUPTIME_HOST=[{host}], and any port after them, such as [2001:db8::1]:8080."));
    }
    Some(format!("\"{host}\" is not an address people can open: only an IPv6 address has two colons, and it goes in brackets. Run this again with a domain name or an IP address, such as ONEUPTIME_HOST=oneuptime.example.com or ONEUPTIME_HOST=[2001:db8::1]."))
}

/// Install.sh's `cname_target_of`: HOST's name without its port, when a
/// CNAME record can point at it.
pub fn installer_cname_target(host: &str) -> Option<String> {
    if host.starts_with('[') {
        return None;
    }
    let name = host.split(':').next().unwrap_or_default();
    let parts: Vec<&str> = name.split('.').collect();
    let ipv4 = parts.len() == 4
        && parts
            .iter()
            .all(|part| (1..=3).contains(&part.len()) && part.chars().all(|c| c.is_ascii_digit()));
    (!name.is_empty() && name.to_lowercase() != "localhost" && !ipv4).then(|| name.to_string())
}

fn is_valid_email_shape(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && !email.chars().any(char::is_whitespace)
        && domain
            .char_indices()
            .any(|(at, ch)| ch == '.' && at > 0 && at + 1 < domain.len())
}

fn has_unkeepable_password_edges(password: &str) -> bool {
    let starts_space = password.chars().next().is_some_and(char::is_whitespace);
    let ends_space = password
        .chars()
        .next_back()
        .is_some_and(char::is_whitespace);
    let double_quoted = password.starts_with('"') && password.ends_with('"') && password.len() >= 2;
    let single_quoted =
        password.starts_with('\'') && password.ends_with('\'') && password.len() >= 2;
    starts_space || ends_space || double_quoted || single_quoted
}

/// A setting given as a flag, else as the installer's environment names it.
fn given(flag: &Option<String>, process: &HashMap<String, String>, name: &str) -> String {
    flag.clone()
        .or_else(|| process.get(name).cloned())
        .unwrap_or_default()
}

/// What the installer said, and config.env as it left it.
#[derive(Debug, Default)]
struct Configured {
    contents: String,
    said: Vec<String>,
}

impl Configured {
    fn set(&mut self, key: &str, value: &str) {
        self.contents = set_config_value(&self.contents, key, value);
    }

    fn set_literal(&mut self, key: &str, value: &str) {
        self.contents = set_config_literal(&self.contents, key, value);
    }

    fn done(&mut self, text: &str) {
        self.said.push(format!("{OK} {text}"));
    }

    fn warn(&mut self, text: &str) {
        self.said.push(format!("{WARN} {text}"));
    }
}

fn read_trimmed_answer(console: &mut Console<'_>, prompt: &str) -> String {
    console
        .ask(prompt)
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

fn docker_memory_bytes_for_wizard(runner: &dyn Runner, folder: &Path) -> Option<u64> {
    let info = runner.run(
        &Command::new("docker", ["info", "--format", "{{.MemTotal}}"]).cwd(folder.to_path_buf()),
    );
    if !info.succeeded() {
        return None;
    }
    info.stdout
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|&bytes| bytes > 0)
}

/// Install.sh's `configure_host` (including interactive wizard, overlay, profile,
/// first admin, SMTP email, and sign-up switch).
fn configure(
    contents: &str,
    args: &InitArgs,
    context: &InitContext<'_>,
    hooks: &InitHooks<'_>,
    folder: &Path,
    console: &mut Console<'_>,
) -> Result<Configured, String> {
    let process = &context.process;
    let mut configured = Configured {
        contents: contents.to_string(),
        said: Vec::new(),
    };
    let current = installer_current_value(contents, "HOST");
    let wanted = given(&args.host, process, "ONEUPTIME_HOST");
    let wizard_interactive =
        hooks.interactive && !args.non_interactive && wanted.is_empty() && current == "localhost";

    let host = if !wanted.is_empty() {
        cleaned_host(&wanted)
    } else if wizard_interactive {
        let suggested = hooks
            .suggested_address
            .clone()
            .or_else(detected_local_ipv4)
            .unwrap_or_else(|| "localhost".to_string());
        console.say("");
        console.say("Which address will people use to open OneUptime?");
        console.say("  A domain name (oneuptime.example.com) or this server's IP address, an IPv6 one in brackets ([2001:db8::1]). Type localhost to try OneUptime on this computer only.");
        let answer = console
            .ask(&format!("Address [{suggested}]: "))
            .unwrap_or_default();
        let cleaned = cleaned_host(&answer);
        if cleaned.is_empty() {
            suggested
        } else {
            cleaned
        }
    } else {
        current.clone()
    };

    if let Some(problem) = host_problem(&host) {
        return Err(problem);
    }
    if host != current {
        configured.set("HOST", &host);
        for key in ["STATUS_PAGE_CNAME_RECORD", "DASHBOARD_CNAME_RECORD"] {
            let Some(target) = installer_cname_target(&host) else {
                break;
            };
            if installer_current_value(&configured.contents, key).to_lowercase()
                == SHIPPED_CNAME_PLACEHOLDER
            {
                configured.set(key, &target);
                configured.done(&format!(
                    "{key}={target} in config.env, for custom domains to point their CNAME records at"
                ));
            }
        }
    }
    configured.done(&format!("HOST={host} in config.env"));

    // Q2: HTTPS mode.
    let mut mode = given(&args.https_mode, process, "ONEUPTIME_HTTPS_MODE");
    let mut email = given(
        &args.lets_encrypt_email,
        process,
        "ONEUPTIME_LETS_ENCRYPT_EMAIL",
    );
    if mode.is_empty() && wizard_interactive {
        console.say("");
        console.say("How will people connect over HTTPS?");
        console.say("  1) HTTP for now (default — set up HTTPS later)");
        console.say("  2) Built-in Let's Encrypt HTTPS (requires a domain name pointing at this server on ports 80 & 443)");
        console.say("  3) My own reverse proxy (Caddy, Nginx, Traefik, Cloudflare, or ALB)");
        let ans = read_trimmed_answer(console, "HTTPS mode [1]: ").to_ascii_lowercase();
        mode = match ans.as_str() {
            "2" | "letsencrypt" | "built-in" | "ssl" => "letsencrypt".to_string(),
            "3" | "proxy" | "reverse-proxy" => "proxy".to_string(),
            _ => "http".to_string(),
        };
    }

    match mode.to_lowercase().as_str() {
        "letsencrypt" | "built-in" | "ssl" => {
            configured.set("HTTP_PROTOCOL", "https");
            configured.set("PROVISION_SSL", "true");
            if email.trim().is_empty() && wizard_interactive {
                email = read_trimmed_answer(
                    console,
                    "Email for Let's Encrypt certificate expiry notices (optional, press Enter to skip): ",
                );
            }
            let email = email.trim();
            if !email.is_empty() {
                let Some(written) = written_alike(email) else {
                    return Err(format!("\"{email}\" cannot be written to config.env so that docker compose and npm start both read it as it is. Run this again with another email address, such as ONEUPTIME_LETS_ENCRYPT_EMAIL=ops@example.com."));
                };
                configured.set("LETS_ENCRYPT_NOTIFICATION_EMAIL", &written);
            }
            configured.done(
                "Built-in Let's Encrypt HTTPS enabled (PROVISION_SSL=true, HTTP_PROTOCOL=https)",
            );
        }
        "proxy" | "reverse-proxy" => {
            configured.set("HTTP_PROTOCOL", "https");
            configured.set("PROVISION_SSL", "false");
            configured.set("TRUSTED_PROXY_HOPS", "2");
            configured.done("Reverse-proxy HTTPS configured (HTTP_PROTOCOL=https, PROVISION_SSL=false, TRUSTED_PROXY_HOPS=2)");
            let mut on_this_server = given(
                &args.proxy_on_this_server,
                process,
                "ONEUPTIME_PROXY_ON_THIS_SERVER",
            );
            if on_this_server.is_empty() && wizard_interactive {
                console.say("");
                console.say("Does the proxy run on this server?");
                console.say("  Yes moves OneUptime to 127.0.0.1:8080 and 127.0.0.1:8443, and OTLP over gRPC to 127.0.0.1:4317, where only this server reaches them, and leaves ports 80 and 443 to the proxy. No keeps OneUptime on ports 80 and 443, for a proxy on another machine.");
                let ans = read_trimmed_answer(console, "Proxy on this server? [Y/n]: ");
                on_this_server = if ans.is_empty() {
                    "yes".to_string()
                } else {
                    ans
                };
            }
            configure_reverse_proxy(&mut configured, &on_this_server);
        }
        "" | "http" => {}
        _ => configured.warn(&format!(
            "Unknown ONEUPTIME_HTTPS_MODE=\"{mode}\" — leaving HTTPS settings at their defaults."
        )),
    }

    // Q3: Low-RAM overlay and product profile.
    let mut overlay = given(&args.overlay, process, "ONEUPTIME_COMPOSE_OVERLAY");
    let mut profile = given(&args.profile, process, "ONEUPTIME_PROFILE");

    if overlay.is_empty() && wizard_interactive {
        if let Some(memory) = docker_memory_bytes_for_wizard(context.runner, folder)
            .filter(|&m| m < MINIMUM_MEMORY_BYTES)
        {
            console.say("");
            console.say(&format!(
                "This server has {} of memory for Docker, and OneUptime needs 8 GB to run everything.",
                gigabytes(memory)
            ));
            console.say("  The low-RAM profile runs monitoring, status pages, incidents and on-call in 4 to 8 GB, without telemetry.");
            let ans = read_trimmed_answer(console, "Run the low-RAM profile? [Y/n]: ")
                .to_ascii_lowercase();
            overlay = match ans.as_str() {
                "n" | "no" => "none".to_string(),
                _ => "low-ram".to_string(),
            };
        }
    }

    match overlay.trim().to_ascii_lowercase().as_str() {
        "low-ram" => {
            configured.set("ONEUPTIME_COMPOSE_OVERLAY", "low-ram");
            if profile.trim().is_empty() {
                profile = "monitoring-and-status-pages".to_string();
            }
            configured.done(
                "ONEUPTIME_COMPOSE_OVERLAY=low-ram in config.env: OneUptime runs the low-RAM profile",
            );
        }
        "none" => {
            configured.set("ONEUPTIME_COMPOSE_OVERLAY", "none");
            configured.done(
                "ONEUPTIME_COMPOSE_OVERLAY=none in config.env: npm start runs the full stack, and does not ask again",
            );
        }
        "" => {}
        other => configured.warn(&format!(
            "Unknown ONEUPTIME_COMPOSE_OVERLAY=\"{other}\" — running without an overlay."
        )),
    }

    if profile.trim().is_empty() && wizard_interactive {
        console.say("");
        console.say("Which OneUptime products do you want to run?");
        console.say("  1) Full platform (all products, default)");
        console.say("  2) Monitoring and status pages (lighter footprint)");
        console.say("  3) Incidents and on-call (incident-response)");
        let ans = read_trimmed_answer(console, "Product profile [1]: ").to_ascii_lowercase();
        profile = match ans.as_str() {
            "2" | "monitoring-and-status-pages" => "monitoring-and-status-pages".to_string(),
            "3" | "incident-response" | "incidents-and-on-call" => "incident-response".to_string(),
            _ => "full".to_string(),
        };
    }

    match profile.trim().to_ascii_lowercase().as_str() {
        "monitoring-and-status-pages" => {
            configured.set("SERVER_PRODUCTS", "monitoring-and-status-pages");
            configured.done("SERVER_PRODUCTS=monitoring-and-status-pages in config.env");
        }
        "incident-response" | "incidents-and-on-call" => {
            configured.set("SERVER_PRODUCTS", "incident-response");
            configured.done("SERVER_PRODUCTS=incident-response in config.env");
        }
        "" | "full" | "everything" => {}
        other => configured.warn(&format!(
            "Unknown ONEUPTIME_PROFILE=\"{other}\" — keeping SERVER_PRODUCTS=everything."
        )),
    }

    configure_first_admin(&mut configured, args, process, wizard_interactive, console);
    configure_email(&mut configured, args, process, wizard_interactive, console);
    configure_signups(&mut configured, args, process);

    Ok(configured)
}

/// Install.sh's `configure_first_admin`.
fn configure_first_admin(
    configured: &mut Configured,
    args: &InitArgs,
    process: &HashMap<String, String>,
    interactive: bool,
    console: &mut Console<'_>,
) {
    let mut email = given(
        &args.first_admin_email,
        process,
        "ONEUPTIME_FIRST_ADMIN_EMAIL",
    );
    let mut password = given(
        &args.first_admin_password,
        process,
        "ONEUPTIME_FIRST_ADMIN_PASSWORD",
    );
    if email.is_empty() && interactive {
        console.say("");
        console.say("Create the admin account now? OneUptime creates it as it starts, so nobody else can sign up first.");
        console.say("  Type the admin's email address, or press Enter to create it in your browser with the sign-up link npm start prints.");
        email = read_trimmed_answer(console, "Admin email: ");
        if !email.is_empty() && password.is_empty() {
            password = console
                .ask("Admin password (15 to 100 characters, not shown): ")
                .unwrap_or_default();
        }
    }
    if email.is_empty() {
        return;
    }
    if !is_valid_email_shape(&email) {
        configured.warn(&format!(
            "\"{email}\" is not an email address, so the admin account was not set up. Create it with the sign-up link npm start prints."
        ));
        return;
    }
    if password.is_empty() {
        configured.warn(&format!(
            "No password was given for the admin account {email}, so it was not set up. Create it with the sign-up link npm start prints."
        ));
        return;
    }
    let char_len = password.chars().count();
    if !(15..=100).contains(&char_len) {
        configured.warn("The admin's password needs 15 to 100 characters, so the admin account was not set up. Create it with the sign-up link npm start prints.");
        return;
    }
    if has_unkeepable_password_edges(&password) {
        configured.warn("A password that starts or ends with a space, or is in quotes, cannot be kept in config.env as typed, so the admin account was not set up. Create it with the sign-up link npm start prints.");
        return;
    }
    configured.set_literal("ONEUPTIME_FIRST_ADMIN_EMAIL", &email);
    configured.set_literal("ONEUPTIME_FIRST_ADMIN_PASSWORD", &password);
    configured.done(&format!(
        "OneUptime creates the admin account {email} as it starts, unless it already has an account. You can then delete ONEUPTIME_FIRST_ADMIN_PASSWORD from config.env."
    ));
}

/// Install.sh's `configure_email`.
fn configure_email(
    configured: &mut Configured,
    args: &InitArgs,
    process: &HashMap<String, String>,
    interactive: bool,
    console: &mut Console<'_>,
) {
    let mut smtp_host = given(&args.smtp_host, process, "ONEUPTIME_SMTP_HOST");
    let mut smtp_port = given(&args.smtp_port, process, "ONEUPTIME_SMTP_PORT");
    let mut smtp_username = given(&args.smtp_username, process, "ONEUPTIME_SMTP_USERNAME");
    let mut smtp_password = given(&args.smtp_password, process, "ONEUPTIME_SMTP_PASSWORD");
    let mut from_email = given(&args.smtp_from, process, "ONEUPTIME_SMTP_FROM");
    let from_name = {
        let raw = given(&args.smtp_from_name, process, "ONEUPTIME_SMTP_FROM_NAME");
        if raw.is_empty() {
            "OneUptime".to_string()
        } else {
            raw
        }
    };
    let later = "Set email up in the Admin Dashboard once OneUptime is up.";

    if smtp_host.is_empty() && interactive {
        console.say("");
        console.say("Set up email now? OneUptime emails invitations, password resets and alerts, and sends the admin a test email once it is up.");
        console.say("  Type your mail server's address (smtp.example.com), or press Enter to set email up later in the Admin Dashboard.");
        smtp_host = read_trimmed_answer(console, "Mail server: ");
        if !smtp_host.is_empty() {
            smtp_port = read_trimmed_answer(console, "Port [587]: ");
            smtp_username = read_trimmed_answer(
                console,
                "Username (press Enter to send without signing in): ",
            );
            if !smtp_username.is_empty() {
                smtp_password = console.ask("Password (not shown): ").unwrap_or_default();
            }
            let from_prompt = if smtp_username.contains('@') {
                format!("Send email from [{smtp_username}]: ")
            } else {
                "Send email from (such as alerts@example.com): ".to_string()
            };
            from_email = read_trimmed_answer(console, &from_prompt);
        }
    }

    if smtp_host.is_empty() {
        return;
    }
    if smtp_port.is_empty() {
        smtp_port = "587".to_string();
    }
    if from_email.is_empty() && smtp_username.contains('@') {
        from_email = smtp_username.clone();
    }
    if !smtp_host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "[].:_-".contains(c))
    {
        configured.warn(&format!(
            "\"{smtp_host}\" is not a mail server's address, so email was not set up. {later}"
        ));
        return;
    }
    let valid_port = (1..=5).contains(&smtp_port.len())
        && smtp_port.bytes().all(|b| b.is_ascii_digit())
        && smtp_port
            .parse::<u32>()
            .is_ok_and(|p| (1..=65535).contains(&p));
    if !valid_port {
        configured.warn(&format!(
            "\"{smtp_port}\" is not a port, so email was not set up. {later}"
        ));
        return;
    }
    if !is_valid_email_shape(&from_email) {
        let extra = if from_email.is_empty() {
            String::new()
        } else {
            format!(", and \"{from_email}\" is not one")
        };
        configured.warn(&format!(
            "Email was not set up: it needs the address every email comes from, such as alerts@example.com{extra}. {later}"
        ));
        return;
    }
    if !smtp_username.is_empty() && smtp_password.is_empty() {
        configured.warn(&format!(
            "No password was given for the mail server's user {smtp_username}, so email was not set up. {later}"
        ));
        return;
    }
    if !smtp_password.is_empty() && has_unkeepable_password_edges(&smtp_password) {
        configured.warn(&format!(
            "A password that starts or ends with a space, or is in quotes, cannot be kept in config.env as typed, so email was not set up. {later}"
        ));
        return;
    }

    configured.set("GLOBAL_EMAIL_SERVER_TYPE", "custom-smtp");
    configured.set("GLOBAL_EMAIL_SMTP_HOST", &smtp_host);
    configured.set("GLOBAL_EMAIL_SMTP_PORT", &smtp_port);
    configured.set_literal("GLOBAL_EMAIL_SMTP_USERNAME", &smtp_username);
    configured.set_literal("GLOBAL_EMAIL_SMTP_PASSWORD", &smtp_password);
    configured.set_literal("GLOBAL_EMAIL_FROM_EMAIL", &from_email);
    configured.set_literal("GLOBAL_EMAIL_FROM_NAME", &from_name);
    configured.done(&format!(
        "OneUptime emails through {smtp_host}:{smtp_port}, from {from_email} (the GLOBAL_EMAIL_ settings in config.env). Once it is up, it sends the admin a test email."
    ));
}

/// Install.sh's `configure_signups`.
fn configure_signups(
    configured: &mut Configured,
    args: &InitArgs,
    process: &HashMap<String, String>,
) {
    let disable = given(&args.disable_signup, process, "ONEUPTIME_DISABLE_SIGNUP");
    match disable.trim().to_ascii_lowercase().as_str() {
        "" => {}
        "true" | "yes" | "1" => {
            configured.set("DISABLE_SIGNUP", "true");
            configured.done("DISABLE_SIGNUP=true in config.env: from OneUptime's first start, only people invited to a project can create an account. The admin account is created either way.");
        }
        "false" | "no" | "0" => {
            configured.set("DISABLE_SIGNUP", "false");
        }
        _ => configured.warn(&format!(
            "ONEUPTIME_DISABLE_SIGNUP=\"{disable}\" is neither true nor false, so anyone who can open OneUptime can sign up until you turn it off in the Admin Dashboard, under Settings > Authentication."
        )),
    }
}

/// Install.sh's `configure_reverse_proxy`.
fn configure_reverse_proxy(configured: &mut Configured, on_this_server: &str) {
    let guide = format!("{DOCS_URL}#use-your-own-reverse-proxy");
    let around = "anyone who reaches OneUptime around the proxy can choose the address OneUptime counts them by";
    let both_ways = format!("With the proxy on this server, set ONEUPTIME_HTTP_PORT=127.0.0.1:8080, STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443 and ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317 in config.env, then run npm start. With the proxy on another machine, let only the proxy reach ports 80 and 443, with your cloud provider's firewall: {around}. See {guide}");
    match on_this_server.to_lowercase().as_str() {
        "y" | "yes" | "true" | "1" => {
            configured.set("ONEUPTIME_HTTP_PORT", "127.0.0.1:8080");
            configured.set("STATUS_PAGE_HTTPS_PORT", "127.0.0.1:8443");
            configured.set("ONEUPTIME_OTLP_GRPC_PORT", "127.0.0.1:4317");
            configured.done("OneUptime listens on 127.0.0.1:8080 and 127.0.0.1:8443, and takes OTLP over gRPC on 127.0.0.1:4317, where only this server reaches them, leaving ports 80 and 443 to your proxy (ONEUPTIME_HTTP_PORT, STATUS_PAGE_HTTPS_PORT, ONEUPTIME_OTLP_GRPC_PORT)");
            configured.said.push(format!("  Point your proxy at http://127.0.0.1:8080, passing on the host name people open, as the guide shows for Caddy and Nginx: {guide}"));
        }
        "n" | "no" | "false" | "0" => configured.warn(&format!("OneUptime stays on ports 80 and 443 for your proxy on another machine. Let only the proxy reach them, with your cloud provider's firewall: {around}. See {guide}")),
        "" => configured.warn(&format!("OneUptime stays on ports 80 and 443. {both_ways}")),
        _ => configured.warn(&format!("\"{on_this_server}\" is neither yes nor no, so OneUptime stays on ports 80 and 443. {both_ways}")),
    }
}

/// StartOutput.js's `gigabytes`: "3.8 GB", "4 GB", "15 GB".
pub fn gigabytes(bytes: u64) -> String {
    let value = bytes as f64 / 1e9;
    let shown = if value >= 10.0 {
        value.round()
    } else {
        (value * 10.0).round() / 10.0
    };
    format!("{shown} GB")
}

/// Preflight.js's `versionNumbers`: "v27.1.1" -> (27, 1).
pub fn version_numbers(text: &str) -> Option<(u64, u64)> {
    let text = text.trim();
    let text = text.strip_prefix('v').unwrap_or(text);
    let major = leading_digits(text);
    let minor = text[major.len()..]
        .strip_prefix('.')
        .map(leading_digits)
        .unwrap_or_default();
    Some((major.parse().ok()?, minor.parse().unwrap_or(0)))
}

fn leading_digits(text: &str) -> String {
    text.chars().take_while(char::is_ascii_digit).collect()
}

/// What Docker said of itself, for the checks after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Docker {
    /// Its version.
    pub version: String,
    /// The memory it has, in bytes (0 when it does not say).
    pub memory_bytes: u64,
    /// Where it keeps images and volumes.
    pub root_directory: String,
    /// Daemon name (`{{.Name}}`) and rootless flag (`{{.SecurityOptions}}`).
    pub daemon: DaemonInfo,
}

/// A line of the list, and whether it stops the start.
type Found = (String, bool);

fn ok_line(text: &str) -> Found {
    (line(OK, text), false)
}

fn warn_line(text: &str) -> Found {
    (line(WARN, text), false)
}

fn stop_line(text: &str) -> Found {
    (line(STOP, text), true)
}

fn from_finding(finding: &Finding, include_fix: bool) -> Found {
    let message = if include_fix {
        preflight_message_of(finding)
    } else {
        finding.message.clone()
    };
    match finding.level {
        Level::Ok => ok_line(&message),
        Level::Fix => stop_line(&message),
        Level::Warn | Level::Note => warn_line(&message),
    }
}

/// Preflight.js's `dockerFailureOf` and `DOCKER_MESSAGES`: why Docker did not answer.
pub fn docker_unavailable(info: &Finished) -> String {
    let text = format!("{}\n{}", info.stderr, info.stdout).to_lowercase();
    if info.error.as_deref() == Some("not-found") {
        format!("Docker is not installed. Install Docker Engine with its Compose plugin ({DOCKER_INSTALL_URL}), then run npm start again.")
    } else if text.contains("permission denied") {
        "Docker is installed, but your user cannot use it. Add your user to the docker group with sudo usermod -aG docker $USER, sign out and back in, then run npm start again.".to_string()
    } else if [
        "cannot connect to the docker daemon",
        "is the docker daemon running",
        "error during connect",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
    {
        "Docker is installed but not running. Start it, and have it start at every boot, with sudo systemctl enable --now docker, or open Docker Desktop, then run npm start again.".to_string()
    } else {
        let said = format!("{}\n{}", info.stderr, info.stdout);
        let first = said
            .split('\n')
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_string)
            .or_else(|| info.error.clone())
            .unwrap_or_else(|| "no answer".to_string());
        format!("Docker did not answer ({first}). Check that it runs with docker info, then run npm start again.")
    }
}

/// Preflight.js's `dockerFindings`, including `dockerBootFindings` when `host` is given.
fn docker_findings(
    runner: &dyn Runner,
    folder: &Path,
    host: Option<&HostInfo>,
) -> (Vec<Found>, Option<Docker>) {
    let info = runner.run(
        &Command::new("docker", ["info", "--format", DOCKER_INFO_FORMAT]).cwd(folder.to_path_buf()),
    );
    if !info.succeeded() {
        return (vec![stop_line(&docker_unavailable(&info))], None);
    }
    let fields: Vec<&str> = info.stdout.trim().split('|').collect();
    let field = |at: usize| fields.get(at).copied().unwrap_or_default().to_string();
    let sec = field(4);
    let rootless = sec
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '=')
        .any(|token| token == "name=rootless");
    let docker = Docker {
        version: field(0),
        memory_bytes: field(1).parse().unwrap_or(0),
        root_directory: field(2),
        daemon: DaemonInfo {
            name: field(3).trim().to_string(),
            rootless,
        },
    };
    let compose = runner
        .run(&Command::new("docker", ["compose", "version", "--short"]).cwd(folder.to_path_buf()));
    let compose_version = if compose.succeeded() {
        compose.stdout.trim().to_string()
    } else {
        String::new()
    };
    if version_numbers(&compose_version).is_none_or(|(major, _)| major < 2) {
        return (vec![stop_line(&format!("Docker Compose v2 is missing: Docker cannot run the docker compose command. Install the Docker Compose plugin ({COMPOSE_INSTALL_URL}), then run npm start again. The older docker-compose command is not enough."))], Some(docker));
    }
    let mut findings = vec![match version_numbers(&docker.version) {
        Some(numbers) if numbers < MINIMUM_DOCKER_VERSION => warn_line(&format!(
            "Docker {} is older than OneUptime is tested with ({}.{} and later). Update Docker if anything fails to start.",
            docker.version, MINIMUM_DOCKER_VERSION.0, MINIMUM_DOCKER_VERSION.1
        )),
        _ => ok_line(&format!(
            "Docker {} with Docker Compose {}.",
            docker.version,
            compose_version.strip_prefix('v').unwrap_or(&compose_version)
        )),
    }];
    if let Some(host) = host {
        for boot in docker_boot_findings(runner, &docker.daemon, host, false) {
            findings.push(from_finding(&boot, false));
        }
    }
    (findings, Some(docker))
}

fn memory_finding(memory: u64, low_ram_on: bool, offering: bool) -> Option<Found> {
    if memory == 0 {
        return None;
    }
    if memory < MINIMUM_MEMORY_BYTES {
        let low_ram = if offering && !low_ram_on {
            String::new()
        } else {
            format!(" {}", below_minimum_advice(low_ram_on))
        };
        Some(warn_line(&format!(
            "Docker has {} of memory. OneUptime needs at least 8 GB, and without it may run slowly or stop.{low_ram}",
            gigabytes(memory)
        )))
    } else {
        Some(ok_line(&format!("{} of memory.", gigabytes(memory))))
    }
}

fn disk_finding(root: &str, total: u64, free: u64) -> Found {
    let make_room = format!(
        "free up space or give them a larger disk ({DATA_DISK_URL}), or OneUptime may stop when the disk fills."
    );
    let share = (total > 0).then(|| free as f64 / total as f64);
    if free < MINIMUM_FREE_DISK_BYTES {
        warn_line(&format!(
            "Only {} free at {root}, where Docker keeps its images and data. OneUptime's images take about 15 GB and its databases grow with your data: {make_room}",
            gigabytes(free)
        ))
    } else if let Some(share) = share.filter(|share| *share < 0.2) {
        warn_line(&format!(
            "Only {} free at {root}, {}% of its disk, where Docker keeps its images and data. OneUptime's databases grow with your data: {make_room}",
            gigabytes(free),
            (share * 100.0).floor()
        ))
    } else {
        ok_line(&format!(
            "{} free for Docker's images and data.",
            gigabytes(free)
        ))
    }
}

/// `docker compose config --format json`, as config.env and the
/// environment hand Compose its files: `None` when Compose did not say.
fn rendered_compose_config(runner: &dyn Runner, folder: &Path, env: &Environment) -> Option<Value> {
    let rendered = runner.run(&compose(
        folder,
        env,
        &words(&["config", "--format", "json"]),
    ));
    if !rendered.succeeded() {
        return None;
    }
    serde_json::from_str(&rendered.stdout).ok()
}

fn text_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The name Compose gives the volume `mount` is, when it is a named one.
fn volume_name_of(config: &Value, mount: &Value) -> Option<String> {
    let source = text_of(mount, "source");
    if text_of(mount, "type") != "volume" || source.is_empty() {
        return None;
    }
    let name = config
        .get("volumes")
        .and_then(|volumes| volumes.get(source));
    Some(text_of(name?, "name").trim().to_string()).filter(|name| !name.is_empty())
}

fn postgres_mounts(config: &Value) -> Vec<Value> {
    config
        .get("services")
        .and_then(|services| services.get(POSTGRES_SERVICE))
        .and_then(|service| service.get("volumes"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// PostgresDataVersion.js's `dataVolumeOf`: the named volume mounted at
/// the image's data directory.
pub fn postgres_data_volume(config: &Value) -> Option<String> {
    let mount = postgres_mounts(config).into_iter().find(|mount| {
        text_of(mount, "type") == "volume"
            && text_of(mount, "target").trim_end_matches('/') == POSTGRES_DATA
            && !text_of(mount, "source").is_empty()
    })?;
    volume_name_of(config, &mount)
}

/// GenerateDatabasePassword.js's `dataVolumeOf`: the named volume that
/// holds PostgreSQL's data directory (PGDATA, or the image's), the deepest
/// mount that holds it.
pub fn database_data_volume(config: &Value) -> Option<String> {
    let service = config.get("services")?.get(POSTGRES_SERVICE)?;
    service.get("volumes")?.as_array()?;
    let pgdata = service
        .get("environment")
        .map_or("", |environment| text_of(environment, "PGDATA"))
        .trim();
    let data = if pgdata.is_empty() {
        POSTGRES_DATA.to_string()
    } else {
        pgdata.trim_end_matches('/').to_string()
    };
    let mut deepest: Option<Value> = None;
    for mount in postgres_mounts(config) {
        let target = text_of(&mount, "target").trim_end_matches('/');
        let holds =
            !target.is_empty() && (data == target || data.starts_with(&format!("{target}/")));
        let deeper = deepest
            .as_ref()
            .is_none_or(|kept| text_of(&mount, "target").len() > text_of(kept, "target").len());
        if holds && deeper {
            deepest = Some(mount);
        }
    }
    volume_name_of(config, &deepest?)
}

/// PostgresDataVersion.js's `partsOfImage` and `majorOf`: "postgres:15" -> ("postgres", Some(15)).
pub fn image_parts(image: &str) -> (String, Option<u64>) {
    let named = image.split('@').next().unwrap_or_default();
    let slash = named.rfind('/');
    let (repository, tag) = match named.rfind(':') {
        Some(colon) if slash.is_none_or(|slash| colon > slash) => {
            (&named[..colon], &named[colon + 1..])
        }
        _ => (named, "latest"),
    };
    (
        repository.to_string(),
        leading_digits(tag.trim_start()).parse().ok(),
    )
}

/// PostgresDataVersion.js's `isStockRepository`: the stock image, also under IMAGE_REGISTRY.
fn is_stock_repository(repository: &str, settings: &Settings) -> bool {
    let registry = settings.trimmed("IMAGE_REGISTRY");
    let prefix = format!("{registry}/");
    let named = if !registry.is_empty() && repository.starts_with(&prefix) {
        &repository[prefix.len()..]
    } else {
        repository
    };
    STOCK_REPOSITORIES.contains(&named)
}

/// UpgradePostgres.js's `usesBundledPostgres`.
fn uses_bundled_postgres(settings: &Settings) -> bool {
    let setting = |name: &str| {
        let value = settings.trimmed(name).to_lowercase();
        if value.is_empty() {
            POSTGRES_SERVICE.to_string()
        } else {
            value
        }
    };
    match setting("DATABASE_HOST").as_str() {
        POSTGRES_SERVICE => true,
        "pgbouncer" => setting("PGBOUNCER_BACKEND_HOST") == POSTGRES_SERVICE,
        _ => false,
    }
}

/// config.env as a step left it, and where it is.
struct Config<'a> {
    path: &'a Path,
    contents: String,
}

impl Config<'_> {
    fn settings(&self) -> Settings {
        Settings::parse(&self.contents)
    }

    /// config.env written with `contents`: the error's words, when it was not.
    fn write(&mut self, contents: String) -> Result<(), String> {
        write_file_atomically(self.path, &contents, PRIVATE_MODE)
            .map_err(|error| not_written_reason_of(&error))?;
        self.contents = contents;
        Ok(())
    }
}

/// PostgresDataVersion.js's `postgresDataFindings`, for both a new install
/// (missing volume -> set `POSTGRES_VERSION=17`) and an existing volume
/// (read `/data/PG_VERSION` and align `POSTGRES_VERSION` on mismatch).
fn postgres_version_findings(
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
    config: &mut Config<'_>,
    rendered: Option<&Value>,
) -> Vec<Found> {
    let settings = config.settings();
    let Some(rendered) = rendered.filter(|_| uses_bundled_postgres(&settings)) else {
        return Vec::new();
    };
    let image = rendered
        .get("services")
        .and_then(|services| services.get(POSTGRES_SERVICE))
        .map_or("", |service| text_of(service, "image"));
    let (repository, major) = image_parts(image);
    let volume = postgres_data_volume(rendered);
    let (Some(volume), Some(major)) = (volume, major) else {
        return Vec::new();
    };
    if image.is_empty() || !is_stock_repository(&repository, &settings) {
        return Vec::new();
    }
    let inspected = runner.run(
        &Command::new("docker", ["volume", "inspect", volume.as_str()]).cwd(folder.to_path_buf()),
    );
    if !inspected.succeeded() {
        let said = format!("{} {}", inspected.stderr, inspected.stdout).to_lowercase();
        let missing = inspected.error.is_none() && said.contains("no such volume");
        if !missing
            || !settings.trimmed("POSTGRES_VERSION").is_empty()
            || major != DEFAULT_POSTGRES_VERSION
        {
            return Vec::new();
        }
        let version = TARGET_POSTGRES_VERSION.to_string();
        return match config.write(set_setting(&config.contents, "POSTGRES_VERSION", &version)) {
            Ok(()) => vec![ok_line(&format!("A new install: PostgreSQL {version} makes its data in the {volume} volume, as config.env says now (POSTGRES_VERSION={version})."))],
            Err(reason) => vec![warn_line(&format!("A new install starts on PostgreSQL {version}, but config.env could not be written ({reason}), so it starts on {DEFAULT_POSTGRES_VERSION}. For {version}, set POSTGRES_VERSION={version} in config.env before OneUptime first starts."))],
        };
    }

    // Existing volume: read /data/PG_VERSION using a local image (never pulled).
    let mut candidates = vec![image.to_string()];
    let listed_containers = runner.run(&compose(
        folder,
        env,
        &words(&["ps", "--all", "--quiet", POSTGRES_SERVICE]),
    ));
    if listed_containers.succeeded() {
        if let Some(container) = listed_containers
            .stdout
            .split('\n')
            .map(str::trim)
            .find(|line| !line.is_empty())
        {
            let inspected_img = runner.run(
                &Command::new(
                    "docker",
                    ["inspect", "--format", "{{.Config.Image}}", container],
                )
                .cwd(folder.to_path_buf()),
            );
            let container_image = inspected_img.stdout.trim();
            if inspected_img.succeeded()
                && !container_image.is_empty()
                && !candidates.iter().any(|c| c == container_image)
            {
                candidates.push(container_image.to_string());
            }
        }
    }

    let mut data_major: Option<u64> = None;
    let mount_arg = format!("{volume}:/data:ro");
    for candidate in &candidates {
        let read = runner.run(
            &Command::new(
                "docker",
                [
                    "run",
                    "--rm",
                    "--pull",
                    "never",
                    "--network",
                    "none",
                    "--entrypoint",
                    "cat",
                    "--volume",
                    mount_arg.as_str(),
                    candidate.as_str(),
                    "/data/PG_VERSION",
                ],
            )
            .cwd(folder.to_path_buf()),
        );
        if read.succeeded() {
            data_major = leading_digits(read.stdout.trim()).parse().ok();
            break;
        }
    }

    let Some(data_major) = data_major.filter(|&dm| dm != major) else {
        return Vec::new();
    };
    let said = format!(
        "The {volume} volume holds PostgreSQL {data_major}'s data, which PostgreSQL {major} (POSTGRES_VERSION in config.env) does not start on"
    );
    let version = data_major.to_string();
    match config.write(set_setting(&config.contents, "POSTGRES_VERSION", &version)) {
        Ok(()) => vec![warn_line(&format!(
            "{said}: config.env says POSTGRES_VERSION={data_major} now. npm run upgrade-postgres moves the data to a newer major version, as the upgrade guide describes."
        ))],
        Err(reason) => vec![stop_line(&format!(
            "{said}, and config.env could not be written ({reason}). Set POSTGRES_VERSION={data_major} in config.env, then run npm start again."
        ))],
    }
}

/// Whether the bundled PostgreSQL has made its database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseState {
    /// It has: its data directory holds PG_VERSION.
    Created,
    /// Not yet: no volume, or no PG_VERSION in it.
    NotCreated,
    /// Docker could not say.
    Unknown,
}

/// GenerateDatabasePassword.js's `parseDatabaseState`.
pub fn parse_database_state(said: &Finished) -> DatabaseState {
    if !said.succeeded() {
        return DatabaseState::Unknown;
    }
    let answer = said
        .stdout
        .split('\n')
        .map(str::trim)
        .find(|line| line.starts_with(DATABASE_STATE_MARK));
    match answer.map(|answer| &answer[DATABASE_STATE_MARK.len()..]) {
        Some("created") => DatabaseState::Created,
        Some("not-created") => DatabaseState::NotCreated,
        _ => DatabaseState::Unknown,
    }
}

/// GenerateDatabasePassword.js's `bundledDatabaseState`: no volume, no
/// database, asked without the image; else the image looks in the volume.
fn database_state(runner: &dyn Runner, folder: &Path, env: &Environment) -> DatabaseState {
    let volume = rendered_compose_config(runner, folder, env)
        .as_ref()
        .and_then(database_data_volume);
    if let Some(volume) = volume {
        let filter = format!("name={volume}");
        let listed = runner.run(
            &Command::new(
                "docker",
                ["volume", "ls", "--quiet", "--filter", filter.as_str()],
            )
            .cwd(folder.to_path_buf()),
        );
        if listed.succeeded() && !listed.stdout.split('\n').any(|line| line.trim() == volume) {
            return DatabaseState::NotCreated;
        }
    }
    parse_database_state(&runner.run(&compose(
        folder,
        env,
        &words(&[
            "run",
            "--rm",
            "--no-deps",
            "-T",
            "--entrypoint",
            "sh",
            POSTGRES_SERVICE,
            "-c",
            DATABASE_STATE_SCRIPT,
        ]),
    )))
}

/// GenerateDatabasePassword.js's `isShippedValue`.
pub fn is_shipped_value(value: Option<&str>) -> bool {
    value.is_some_and(|value| value.trim() == "secret" || value.contains("please-change-this"))
}

/// GenerateDatabasePassword.js's `replaceShippedValue`: each `setting` line
/// that holds a shipped value set to `value`, every other byte kept.
pub fn replace_shipped_value(contents: &str, setting: &str, value: &str) -> String {
    contents
        .split('\n')
        .map(|line| {
            let (body, ending) = split_line_ending(line);
            if assigned_key_of(line).as_deref() != Some(setting)
                || !is_shipped_value(Some(&unquoted_value_of(body)))
            {
                return line.to_string();
            }
            let at = body.find('=').map_or(body.len(), |at| at + 1);
            format!("{}{value}{ending}", &body[..at])
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// GenerateDatabasePassword.js's `run`: DATABASE_PASSWORD and
/// ENCRYPTION_SECRET given random values while the bundled PostgreSQL has
/// no database. `Err` when the start must stop: Docker could not say, and
/// a placeholder would be kept for good.
fn database_secrets(
    context: &mut InitContext<'_>,
    folder: &Path,
    config: &mut Config<'_>,
    console: &mut Console<'_>,
) -> Result<(), ()> {
    let settings = config.settings();
    let bundled = settings.get("DATABASE_HOST").unwrap_or_default().trim() == POSTGRES_SERVICE;
    let password_shipped = is_shipped_value(settings.get("DATABASE_PASSWORD"));
    let secret_shipped = is_shipped_value(settings.get("ENCRYPTION_SECRET"))
        && !settings.is_value_unused("ENCRYPTION_SECRET");
    let state = if (password_shipped || secret_shipped) && bundled {
        let env = Environment::new(settings.clone(), context.process.clone());
        database_state(context.runner, folder, &env)
    } else {
        DatabaseState::Unknown
    };
    let allowed = context
        .process
        .get(ALLOW_PLACEHOLDER_SECRETS)
        .is_some_and(|value| matches!(value.trim().to_lowercase().as_str(), "true" | "1" | "yes"));
    if (password_shipped || secret_shipped)
        && bundled
        && state == DatabaseState::Unknown
        && !allowed
    {
        let left: Vec<&str> = ["DATABASE_PASSWORD", "ENCRYPTION_SECRET"]
            .into_iter()
            .filter(|name| is_shipped_value(settings.get(name)))
            .collect();
        let both = left.len() > 1;
        console.warn(&line(STOP, &format!(
            "{} in config.env {} still the placeholder from config.example.env, which is public, and Docker could not say whether PostgreSQL has created its database yet, so OneUptime did not start: its first start would keep {} for good. Run npm start again once Docker answers (a first start pulls the PostgreSQL image, so check this server reaches its registry), or set {} to a long random value yourself before the first start (openssl rand -hex 32 makes one). If PostgreSQL already has its database, see {CHANGE_PASSWORD_DOCS_URL} instead. To start anyway, run {ALLOW_PLACEHOLDER_SECRETS}=true npm start.",
            listed(&left),
            if both { "are" } else { "is" },
            if both { "them" } else { "it" },
            if both { "each" } else { "it" },
        )));
        return Err(());
    }
    let generate_password = password_shipped && bundled && state == DatabaseState::NotCreated;
    let generate_secret = secret_shipped && bundled && state == DatabaseState::NotCreated;
    let mut contents = config.contents.clone();
    if generate_password {
        contents = replace_shipped_value(&contents, "DATABASE_PASSWORD", &(context.make_secret)());
    }
    if generate_secret {
        contents = replace_shipped_value(&contents, "ENCRYPTION_SECRET", &(context.make_secret)());
    }
    if contents != config.contents {
        // Node's step stops here with its error, and the start goes on.
        if let Err(reason) = config.write(contents) {
            console.warn(&format!(
                "Could not check DATABASE_PASSWORD in config.env: {reason}"
            ));
            return Ok(());
        }
    }
    let said = match (generate_password, generate_secret) {
        (true, true) => Some("Gave DATABASE_PASSWORD and ENCRYPTION_SECRET their own random values in config.env, before PostgreSQL creates its database."),
        (true, false) => Some("Gave DATABASE_PASSWORD its own random value in config.env, before PostgreSQL creates its database."),
        (false, true) => Some("Gave ENCRYPTION_SECRET its own random value in config.env, before OneUptime stores anything encrypted with it."),
        (false, false) => None,
    };
    if let Some(said) = said {
        console.say(&line(OK, said));
    }
    let warned = if !password_shipped || generate_password {
        None
    } else if !bundled {
        Some("DATABASE_PASSWORD in config.env is still the placeholder from config.example.env, which is public. Give the database at DATABASE_HOST a long random password, and set DATABASE_PASSWORD to it.".to_string())
    } else if state == DatabaseState::Created {
        Some(format!("DATABASE_PASSWORD in config.env is still the placeholder from config.example.env, which is public, and PostgreSQL was created with it. PostgreSQL keeps the password it was created with: change it there and in config.env together, as {CHANGE_PASSWORD_DOCS_URL} shows."))
    } else {
        Some(format!("DATABASE_PASSWORD in config.env is still the placeholder from config.example.env, which is public, and Docker could not say whether PostgreSQL has created its database yet, so it was left as it is. Before the first start, set DATABASE_PASSWORD to a long random value; after it, see {CHANGE_PASSWORD_DOCS_URL}"))
    };
    if let Some(warned) = warned {
        console.warn(&line(WARN, &warned));
    }
    Ok(())
}

/// ReplacePlaceholderSecrets.js's `init`: every other placeholder secret,
/// the bundled datastores' passwords, the Let's Encrypt key's placeholder
/// cleared, and a browser push key pair.
fn placeholder_secrets(
    context: &mut InitContext<'_>,
    config: &mut Config<'_>,
    console: &mut Console<'_>,
) {
    let result = replace_placeholder_secrets(&config.contents, &mut *context.make_secret);
    for entry in &result.left_for_operator {
        console.warn(&describe_external_datastore_password(entry));
    }
    let (contents, made_vapid) =
        match add_vapid_keys(&result.contents, &mut *context.make_vapid_keys) {
            Ok(Some(contents)) => (contents, true),
            Ok(None) => (result.contents.clone(), false),
            Err(reason) => {
                console.warn(&describe_no_vapid_keys(&reason));
                (result.contents.clone(), false)
            }
        };
    if result.replaced.is_empty() && result.cleared.is_empty() && !made_vapid {
        return;
    }
    if let Err(reason) = config.write(contents) {
        console.warn(&if !result.replaced.is_empty() {
            describe_unchanged_config("written", &reason)
        } else if !result.cleared.is_empty() {
            describe_uncleared_acme_key(&reason)
        } else {
            describe_no_vapid_keys(&reason)
        });
        return;
    }
    if !result.replaced.is_empty() {
        console.say(&describe_replaced_secrets(&result.replaced));
    }
    if !result.cleared.is_empty() {
        console.say(&describe_cleared_acme_key());
    }
    if made_vapid {
        console.say(&describe_made_vapid_keys());
    }
}

/// PointCnameRecordsAtHost.js's `init`: custom domains' CNAME records
/// pointed at HOST while they hold the placeholder.
fn cname_records(config: &mut Config<'_>, console: &mut Console<'_>) {
    let (contents, pointed, target) = point_cname_records_at_host(&config.contents);
    let Some(target) = target.filter(|_| !pointed.is_empty()) else {
        return;
    };
    if config.write(contents).is_ok() {
        console.say(&line(OK, &format!(
            "Pointed custom domains' CNAME records at HOST: {} {} now {target} in config.env, in place of the placeholder {SHIPPED_CNAME_PLACEHOLDER}.",
            listed(&pointed),
            if pointed.len() == 1 { "is" } else { "are" }
        )));
    }
}

/// Install.sh's way of saying it stopped, and its exit code.
fn failed(console: &mut Console<'_>, text: &str) -> i32 {
    console.warn(&format!("{STOP} {text}"));
    1
}

/// `oneuptime init` on `args.folder` with deterministic default hooks (used by tests).
pub fn run(args: &InitArgs, context: &mut InitContext<'_>, console: &mut Console<'_>) -> i32 {
    let hooks = InitHooks::default();
    run_with_hooks(args, context, &hooks, console)
}

/// `oneuptime init` on `args.folder` with explicit [`InitHooks`]: its exit code,
/// 1 when something stops the install, as the installer and `npm start` stop.
pub fn run_with_hooks(
    args: &InitArgs,
    context: &mut InitContext<'_>,
    hooks: &InitHooks<'_>,
    console: &mut Console<'_>,
) -> i32 {
    let folder = std::path::absolute(&args.folder).unwrap_or(args.folder.clone());
    let path = folder.join(CONFIG_FILE);
    let mut said = Vec::new();
    if !path.is_file() {
        let Ok(template) = fs::read_to_string(folder.join(CONFIG_TEMPLATE)) else {
            return failed(console, &format!("{CONFIG_FILE} and {CONFIG_TEMPLATE} are both missing. Run oneuptime init in the oneuptime folder that git clone made."));
        };
        if let Err(error) = write_file_atomically(&path, &template, PRIVATE_MODE) {
            return failed(console, &format!("{CONFIG_FILE} could not be written, so it is as it was: {}. Free up space on its disk, or run this as the user that owns its folder, then run this again.", not_written_reason_of(&error)));
        }
        said.push(format!("{OK} Created {CONFIG_FILE} from {CONFIG_TEMPLATE}"));
    }
    let contents = match fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(_) => {
            let found = unreadable_finding_of(&path, "oneuptime init", context.uid);
            let text = found.map_or_else(
                || format!("{CONFIG_FILE} could not be read."),
                |found| format!("{} {}", found.message, found.fix),
            );
            return failed(console, &text);
        }
    };
    let configured = match configure(&contents, args, context, hooks, &folder, console) {
        Ok(configured) => configured,
        Err(problem) => {
            for text in &said {
                console.say(text);
            }
            return failed(console, &problem);
        }
    };
    said.extend(configured.said);
    for text in &said {
        console.say(text);
    }
    let mut config = Config {
        path: &path,
        contents,
    };
    if configured.contents != config.contents {
        if let Err(reason) = config.write(configured.contents) {
            return failed(console, &format!("{CONFIG_FILE} could not be written, so it is as it was: {reason}. Free up space on its disk, or run this as the user that owns {CONFIG_FILE} and its folder, then run this again."));
        }
    }
    console.say("");
    if is_truthy(context.process.get(SKIP_SETTING).map(String::as_str)) {
        console.say(&format!(
            "Not checking this server before OneUptime starts: {SKIP_SETTING} is set."
        ));
    } else if is_truthy(config.settings().get(SKIP_SETTING)) {
        console.say(&format!(
            "Not checking this server before OneUptime starts: {SKIP_SETTING} is set in {CONFIG_FILE}. Delete it from {CONFIG_FILE} to have each start checked again."
        ));
    } else {
        console.say(HEADING);
        if preflight(args, context, hooks, &folder, &mut config, console) {
            console.say("");
            console.say(&format!("{CONFIG_FILE} is not finished. Fix what is marked {STOP}, then run oneuptime init again. The Docker Compose guide has more: {DOCS_URL}"));
            return 1;
        }
    }
    if database_secrets(context, &folder, &mut config, console).is_err() {
        return 1;
    }
    placeholder_secrets(context, &mut config, console);
    cname_records(&mut config, console);
    let linked = link_compose_env(&folder, console);
    let settings = config.settings();
    if linked {
        say_overridden(&settings, &context.process, console);
    }
    let env = Environment::new(settings, context.process.clone());
    let ready = match (linked, compose_file_of(&env, &folder)) {
        (false, _) => "npm start starts OneUptime with it.".to_string(),
        (true, None) => {
            "docker compose up -d starts OneUptime with it, and so does npm start.".to_string()
        }
        (true, Some(files)) => format!(
            "COMPOSE_FILE={files} docker compose up -d starts OneUptime with it, and so does npm start."
        ),
    };
    console.say("");
    console.say(&format!("{CONFIG_FILE} is ready: {ready}"));
    0
}

/// `.env` made a link to config.env, so that `docker compose`, run in the
/// folder without npm start, reads config.env's settings, and keeps reading
/// them as config.env changes: whether `.env` is that link.
fn link_compose_env(folder: &Path, console: &mut Console<'_>) -> bool {
    let link = folder.join(COMPOSE_ENV_FILE);
    if fs::symlink_metadata(&link).is_err() {
        return match symlink(CONFIG_FILE, &link) {
            Ok(()) => {
                console.say(&line(OK, &format!("Made {COMPOSE_ENV_FILE} a link to {CONFIG_FILE}, the file docker compose reads its settings from by itself.")));
                true
            }
            Err(error) => {
                console.warn(&line(WARN, &format!("{COMPOSE_ENV_FILE} could not be made a link to {CONFIG_FILE} ({}), so docker compose gets config.env's settings only through npm start.", not_written_reason_of(&error))));
                false
            }
        };
    }
    let config = fs::canonicalize(folder.join(CONFIG_FILE)).ok();
    let target = fs::canonicalize(&link).ok();
    if fs::read_link(&link).is_ok() && target.is_some() && target == config {
        return true;
    }
    console.warn(&line(WARN, &format!("This folder has a {COMPOSE_ENV_FILE} of its own, and docker compose reads its settings from it rather than from {CONFIG_FILE}: start OneUptime with npm start, which hands Compose config.env's, or move {COMPOSE_ENV_FILE} away and run oneuptime init again to make it a link to {CONFIG_FILE}.")));
    false
}

/// The settings this shell's environment gives other values than config.env
/// does, said: Docker Compose takes the environment's over its `.env`'s,
/// where WithConfig.sh hands it config.env's.
fn say_overridden(
    settings: &Settings,
    process: &HashMap<String, String>,
    console: &mut Console<'_>,
) {
    let overridden: Vec<String> = settings
        .pairs()
        .into_iter()
        .filter(|(key, value)| process.get(key).is_some_and(|set| set != value))
        .map(|(key, _)| key)
        .collect();
    if overridden.is_empty() {
        return;
    }
    let one = overridden.len() == 1;
    console.warn(&line(WARN, &format!(
        "{} {} set in this shell's environment too, to {}, and docker compose takes the environment's over config.env's: unset {} before docker compose up -d, or start OneUptime with npm start, which takes config.env's.",
        listed(&overridden),
        if one { "is" } else { "are" },
        if one { "another value" } else { "other values" },
        if one { "it" } else { "them" },
    )));
}

/// Full `Preflight.js::run` checks: config.env privacy, Docker & boot state,
/// memory & low-RAM offer, disk & data disk, memory budget sizing, outbound
/// proxy, overlays/overrides, ports, scale tiers, PostgreSQL data version,
/// picked ports, HOST, image registry, SSL/Let's Encrypt, PROXY protocol,
/// trusted CAs, own certificate, setting names & values, and DNS.
/// Returns `true` if any stop finding was emitted.
fn preflight(
    args: &InitArgs,
    context: &mut InitContext<'_>,
    hooks: &InitHooks<'_>,
    folder: &Path,
    config: &mut Config<'_>,
    console: &mut Console<'_>,
) -> bool {
    let mut stopped = false;
    let mut report = |entries: Vec<Found>, console: &mut Console<'_>| {
        for (text, stops) in entries {
            if stops {
                stopped = true;
            }
            console.say(&text);
        }
    };

    // 1. config.env permissions.
    if config.settings().is_placeholder("ONEUPTIME_SECRET") {
        if let Some(made) = make_private(config.path, context.uid) {
            report(
                vec![(
                    line(if made.changed { OK } else { WARN }, &made.line),
                    false,
                )],
                console,
            );
        }
    } else if let Some(shared) = shared_finding_of(config.path, context.uid) {
        report(
            vec![warn_line(&format!("{} {}", shared.message, shared.fix))],
            console,
        );
    }

    // 2. Docker & Compose & boot state.
    let (docker_found, docker) = docker_findings(context.runner, folder, hooks.host.as_ref());
    let docker_works = docker.is_some() && docker_found.iter().all(|(_, stops)| !stops);
    report(docker_found, console);

    let mut env = Environment::new(config.settings(), context.process.clone());
    let mut files_info = compose_files_of(&env, folder);

    // 3. Memory, interactive low-RAM offer, disk, and larger data disk.
    if let Some(docker) = &docker {
        let separator = env.or("COMPOSE_PATH_SEPARATOR", ":");
        let below_min = docker.memory_bytes > 0 && docker.memory_bytes < MINIMUM_MEMORY_BYTES;
        let offering = hooks.interactive
            && !args.non_interactive
            && !config.settings().is_empty()
            && below_min
            && is_low_ram_undecided(&env, files_info.compose_file.as_deref(), &separator);
        let low_ram_on = uses_low_ram_override(files_info.compose_file.as_deref(), &separator);

        if let Some(line) = memory_finding(docker.memory_bytes, low_ram_on, offering) {
            report(vec![line], console);
        }

        if offering {
            let (offer_found, updated_contents) = offer_low_ram_profile(config.path, console);
            report(
                offer_found.iter().map(|f| from_finding(f, false)).collect(),
                console,
            );
            if let Some(contents) = updated_contents {
                config.contents = contents;
                env = Environment::new(config.settings(), context.process.clone());
                files_info = compose_files_of(&env, folder);
            }
        }

        let disk = (!docker.root_directory.is_empty())
            .then(|| disk_at(context.runner, &docker.root_directory))
            .flatten();
        if let Some(ref d) = disk {
            report(
                vec![disk_finding(
                    &docker.root_directory,
                    d.total_bytes,
                    d.free_bytes,
                )],
                console,
            );
        }
        let data_disk = data_disk_findings(context.runner, disk.as_ref(), &docker.root_directory);
        report(
            data_disk.iter().map(|f| from_finding(f, false)).collect(),
            console,
        );
    }

    // 4. Memory budget sizing (`MemoryBudget.js`).
    if let Some(docker) = &docker {
        if !config.settings().is_empty() {
            let separator = env.or("COMPOSE_PATH_SEPARATOR", ":");
            let profiles = env.get("COMPOSE_PROFILES").map(str::to_string);
            let (budget_found, updated_contents) = apply_memory_budget(
                config.path,
                docker.memory_bytes,
                files_info.compose_file.as_deref(),
                &separator,
                profiles.as_deref(),
                docker.memory_bytes >= MINIMUM_MEMORY_BYTES,
            );
            if let Some(contents) = updated_contents {
                config.contents = contents;
                env = Environment::new(config.settings(), context.process.clone());
                files_info = compose_files_of(&env, folder);
            }
            report(
                budget_found
                    .iter()
                    .map(|f| from_finding(f, false))
                    .collect(),
                console,
            );
        }
    }

    // 5. Outbound proxy, overlays, and overrides.
    let settings_now = config.settings();
    let proxy_found = outbound_proxy_findings(
        &context.process,
        &settings_now,
        docker_works.then_some(context.runner),
    );
    report(
        proxy_found.iter().map(|f| from_finding(f, false)).collect(),
        console,
    );
    report(
        overlay_findings(&files_info)
            .iter()
            .map(|f| from_finding(f, false))
            .collect(),
        console,
    );
    report(
        override_findings(&files_info)
            .iter()
            .map(|f| from_finding(f, false))
            .collect(),
        console,
    );

    // 6. Rendered Compose checks: ports, scale tiers, PostgreSQL data version.
    if docker_works && !config.settings().is_empty() {
        let rendered = rendered_compose_config(context.runner, folder, &env);
        if let Some(is_port_in_use) = hooks.is_port_in_use {
            let ports = port_findings(
                context.runner,
                folder,
                &env,
                rendered.as_ref(),
                is_port_in_use,
            );
            report(
                ports.iter().map(|f| from_finding(f, false)).collect(),
                console,
            );
        }
        if let Some(rendered_ref) = rendered.as_ref() {
            let tiers = scale_tier_start_findings(&env, rendered_ref);
            report(
                tiers.iter().map(|f| from_finding(f, false)).collect(),
                console,
            );
        }
        let pg = postgres_version_findings(context.runner, folder, &env, config, rendered.as_ref());
        report(pg, console);
    }

    // 7. Static config.env checks and DNS.
    let settings = config.settings();
    if !settings.is_empty() {
        let mut static_lines: Vec<Found> = Vec::new();
        for f in picked_port_findings(&settings) {
            static_lines.push(from_finding(&f, false));
        }
        for f in host_findings(&settings) {
            static_lines.push(from_finding(&f, false));
        }
        for f in image_registry_findings(&settings) {
            static_lines.push(from_finding(&f, false));
        }
        for f in ssl_findings(&settings) {
            static_lines.push(from_finding(&f, false));
        }
        for f in proxy_protocol_findings(&settings) {
            static_lines.push(from_finding(&f, false));
        }
        for f in trusted_ca_file_findings(&settings, folder, hooks.now) {
            static_lines.push(from_finding(&f, true));
        }
        for f in tls_setting_in_config_findings(&settings) {
            static_lines.push(from_finding(&f, true));
        }
        for f in own_certificate_findings(&settings, folder, hooks.now) {
            static_lines.push(from_finding(&f, true));
        }
        let known = known_setting_names(folder, &settings);
        for f in setting_name_findings(&settings, known.as_ref()) {
            static_lines.push(from_finding(&f, false));
        }
        for f in setting_value_findings(&settings, "in config.env", "then run npm start") {
            if f.level == Level::Warn
                && f.component
                    .as_deref()
                    .is_none_or(|name| !HOST_SETTING_NAMES.contains(&name))
            {
                static_lines.push(from_finding(&f, false));
            }
        }
        if let Some(lookup_host) = hooks.lookup_host {
            for f in dns_findings(&settings, lookup_host) {
                static_lines.push(from_finding(&f, false));
            }
        }
        report(static_lines, console);
    }

    stopped
}

/// `oneuptime init` on this server's terminal.
pub fn main(args: &InitArgs) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    let mut make_secret = crate::secrets::generate_secret;
    let mut make_vapid_keys = crate::secrets::generate_vapid_keys;
    let mut context = InitContext {
        runner: &crate::runner::SystemRunner,
        process: std::env::vars().collect(),
        uid: crate::files::current_uid(),
        make_secret: &mut make_secret,
        make_vapid_keys: &mut make_vapid_keys,
    };
    let hooks = InitHooks::system();
    run_with_hooks(args, &mut context, &hooks, &mut console)
}
