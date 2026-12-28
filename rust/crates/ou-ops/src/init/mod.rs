//! `oneuptime init`: config.env for a Docker Compose install, written as the
//! installer (`packages/Home/Scripts/Install.sh`) and the first steps of
//! `npm start` (`Preflight.js`, `MemoryBudget.js`, `LowRamProfile.js`,
//! `PostgresDataVersion.js`, `GenerateDatabasePassword.js`,
//! `ReplacePlaceholderSecrets.js`, `PointCnameRecordsAtHost.js`,
//! `MissingValkey.js`) write it, so that what one wrote, the other reads:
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
//! - a bundled Valkey the settings name and nothing starts emptied out of them;
//! - `.env` linked to `config.env` for `docker compose`.

use std::collections::HashMap;
use std::fs;
use std::io::IsTerminal;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use clap::Args;

use crate::compose::compose_file_of;
use crate::console::{line, listed, Console, OK, STOP, WARN};
use crate::doctor::config_checks::SHIPPED_CNAME_PLACEHOLDER;
use crate::files::{
    not_written_reason_of, unreadable_finding_of, write_file_atomically, PRIVATE_MODE,
};
use crate::preflight_checks::{
    default_is_port_in_use, default_lookup_host, detected_local_ipv4, DnsLookup, HostInfo,
};
use crate::runner::{Command, Runner};
use crate::secrets::VapidKeys;
use crate::settings::{
    installer_current_value, set_config_literal, set_config_value, written_alike, Environment,
    Settings,
};
use crate::{CONFIG_FILE, CONFIG_TEMPLATE};

mod missing_valkey;
pub(crate) mod preflight;
mod ready;

use missing_valkey::missing_valkey;
use preflight::{cname_records, database_secrets, placeholder_secrets, preflight, Config};
pub use preflight::{
    database_data_volume, docker_unavailable, gigabytes, image_parts, is_shipped_value,
    parse_database_state, postgres_data_volume, replace_shipped_value, version_numbers,
    DatabaseState, Docker,
};
pub(crate) use ready::ready_to_start;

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
    let Some(safe_email) = written_alike(&email) else {
        configured.warn(&format!(
            "\"{email}\" cannot be kept in config.env safely, so the admin account was not set up. Create it with the sign-up link npm start prints."
        ));
        return;
    };
    let Some(safe_password) = written_alike(&password) else {
        configured.warn("The admin's password cannot be kept in config.env as typed, so the admin account was not set up. Create it with the sign-up link npm start prints.");
        return;
    };
    configured.set_literal("ONEUPTIME_FIRST_ADMIN_EMAIL", &safe_email);
    configured.set_literal("ONEUPTIME_FIRST_ADMIN_PASSWORD", &safe_password);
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
    let Some(safe_username) = written_alike(&smtp_username) else {
        configured.warn(&format!(
            "The mail server's username cannot be kept in config.env as typed, so email was not set up. {later}"
        ));
        return;
    };
    let Some(safe_password) = written_alike(&smtp_password) else {
        configured.warn(&format!(
            "The mail server's password cannot be kept in config.env as typed, so email was not set up. {later}"
        ));
        return;
    };
    let Some(safe_from_email) = written_alike(&from_email) else {
        configured.warn(&format!(
            "The sender email address cannot be kept in config.env as typed, so email was not set up. {later}"
        ));
        return;
    };
    let Some(safe_from_name) = written_alike(&from_name) else {
        configured.warn(&format!(
            "The sender name cannot be kept in config.env as typed, so email was not set up. {later}"
        ));
        return;
    };

    configured.set("GLOBAL_EMAIL_SERVER_TYPE", "custom-smtp");
    configured.set("GLOBAL_EMAIL_SMTP_HOST", &smtp_host);
    configured.set("GLOBAL_EMAIL_SMTP_PORT", &smtp_port);
    configured.set_literal("GLOBAL_EMAIL_SMTP_USERNAME", &safe_username);
    configured.set_literal("GLOBAL_EMAIL_SMTP_PASSWORD", &safe_password);
    configured.set_literal("GLOBAL_EMAIL_FROM_EMAIL", &safe_from_email);
    configured.set_literal("GLOBAL_EMAIL_FROM_NAME", &safe_from_name);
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

fn failed(console: &mut Console<'_>, text: &str) -> i32 {
    console.warn(&format!("{STOP} {text}"));
    1
}

/// `oneuptime init` on `args.folder` with deterministic default hooks (used by tests).
#[cfg(any(test, feature = "testkit"))]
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
    if !is_check_skipped(&context.process, &config.settings(), console) {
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
    missing_valkey(context, &folder, &mut config, console);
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

/// Whether the checks of this server are switched off, by the environment or
/// config.env, which is said then.
fn is_check_skipped(
    process: &HashMap<String, String>,
    settings: &Settings,
    console: &mut Console<'_>,
) -> bool {
    if is_truthy(process.get(SKIP_SETTING).map(String::as_str)) {
        console.say(&format!(
            "Not checking this server before OneUptime starts: {SKIP_SETTING} is set."
        ));
    } else if is_truthy(settings.get(SKIP_SETTING)) {
        console.say(&format!(
            "Not checking this server before OneUptime starts: {SKIP_SETTING} is set in {CONFIG_FILE}. Delete it from {CONFIG_FILE} to have each start checked again."
        ));
    } else {
        return false;
    }
    true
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
