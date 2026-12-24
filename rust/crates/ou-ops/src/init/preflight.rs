//! Server preflight checks (Docker, memory, disk, Postgres version, secrets, and CNAME).

use serde_json::Value;

use crate::compose::{compose, compose_files_of, overlay_findings, override_findings, words};
use crate::doctor::config_checks::{
    host_findings, image_registry_findings, picked_port_findings, point_cname_records_at_host,
    proxy_protocol_findings,
};
use crate::doctor::finding::{Finding, Level};
use crate::files::{make_private, shared_finding_of};
use crate::memory_budget::{
    apply_memory_budget, below_minimum_advice, is_low_ram_undecided, offer_low_ram_profile,
    uses_low_ram_override,
};
use crate::preflight_checks::{
    data_disk_findings, disk_at, dns_findings, docker_boot_findings, known_setting_names,
    outbound_proxy_findings, own_certificate_findings, port_findings, preflight_message_of,
    scale_tier_start_findings, setting_name_findings, setting_value_findings, ssl_findings,
    tls_setting_in_config_findings, trusted_ca_file_findings, DaemonInfo, HOST_SETTING_NAMES,
};
use crate::runner::Finished;
use crate::secrets::{
    add_vapid_keys, describe_cleared_acme_key, describe_external_datastore_password,
    describe_made_vapid_keys, describe_no_vapid_keys, describe_replaced_secrets,
    describe_unchanged_config, describe_uncleared_acme_key, replace_placeholder_secrets,
};
use crate::settings::{assigned_key_of, set_setting, split_line_ending, unquoted_value_of};

use super::*;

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
    let share = (total > 0).then_some(free as f64 / total as f64);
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
pub(super) fn rendered_compose_config(
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
) -> Option<Value> {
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
pub(super) struct Config<'a> {
    pub(super) path: &'a Path,
    pub(super) contents: String,
}

impl Config<'_> {
    pub(super) fn settings(&self) -> Settings {
        Settings::parse(&self.contents)
    }

    /// config.env written with `contents`: the error's words, when it was not.
    pub(super) fn write(&mut self, contents: String) -> Result<(), String> {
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
pub(super) fn database_secrets(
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
pub(super) fn placeholder_secrets(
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
pub(super) fn cname_records(config: &mut Config<'_>, console: &mut Console<'_>) {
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

/// Runs all `Preflight.js::run` server checks. Returns `true` if any stop finding was emitted.
pub(super) fn preflight(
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
