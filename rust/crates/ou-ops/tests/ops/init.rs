//! `oneuptime init`: config.env as the installer and `npm start` write it.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Output;

use std::time::{Duration as StdDuration, SystemTime};

use chrono::Utc;
use ou_ops::init::*;
use ou_ops::memory_budget::*;
use ou_ops::preflight_checks::*;
use ou_ops::runner::Finished;
use ou_ops::settings::Settings;
use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use serde_json::{json, Value};

use crate::common::{placeholder, FakeRunner, Terminal, TestResult};
use crate::world::{failed, ok, ROOMY_DF};

/// Docker's answers, by the start of the command they answer.
type Answers = Vec<(&'static str, Finished)>;

/// A setting of the process's environment.
type Setting<'a> = (&'a str, &'a str);

/// What config.example.env ships, as the repository has it now.
fn template() -> std::io::Result<String> {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../config.example.env"))
}

/// What `docker compose config --format json` says of the stock install.
fn rendered() -> Value {
    json!({
        "name": "oneuptime",
        "services": {"postgres": {"image": "postgres:15", "volumes": [
            {"type": "volume", "source": "postgres", "target": "/var/lib/postgresql/data"}
        ]}},
        "volumes": {"postgres": {"name": "oneuptime_postgres"}}
    })
}

/// Docker's answers on a server where OneUptime has never run.
fn new_install() -> Vec<(&'static str, Finished)> {
    vec![
        (
            "docker info",
            ok("27.1.1|16000000000|/var/lib/docker|host|[name=seccomp]\n"),
        ),
        ("docker compose version", ok("v2.29.1\n")),
        ("docker compose config", ok(&rendered().to_string())),
        (
            "docker volume inspect",
            failed(
                1,
                "Error response from daemon: get oneuptime_postgres: no such volume",
            ),
        ),
        ("docker volume ls", ok("")),
        ("df -Pk", ok(ROOMY_DF)),
    ]
}

/// The answers, with `changed` in place of the ones they name.
fn with(changed: &[(&'static str, Finished)]) -> Vec<(&'static str, Finished)> {
    let mut answers = changed.to_vec();
    answers.extend(new_install());
    answers
}

#[derive(Debug)]
struct Ran {
    code: i32,
    said: String,
    warned: String,
    config: String,
    commands: Vec<String>,
}

fn init_with(
    folder: &Path,
    args: InitArgs,
    answers: &[(&str, Finished)],
    process: &[(&str, &str)],
    vapid: Result<(String, String), String>,
) -> Ran {
    let runner = FakeRunner::new(answers);
    let mut made = 0_u32;
    let mut make_secret = || {
        made += 1;
        format!("{made:064x}")
    };
    let mut make_vapid_keys = || vapid.clone();
    let mut context = InitContext {
        runner: &runner,
        process: process
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        uid: ou_ops::files::current_uid(),
        make_secret: &mut make_secret,
        make_vapid_keys: &mut make_vapid_keys,
    };
    let mut terminal = Terminal::default();
    let code = run(
        &InitArgs {
            folder: folder.to_path_buf(),
            ..args
        },
        &mut context,
        &mut terminal.console(),
    );
    Ran {
        code,
        said: terminal.said(),
        warned: terminal.warned(),
        config: fs::read_to_string(folder.join("config.env")).unwrap_or_default(),
        commands: runner.shown(),
    }
}

fn pair() -> Result<(String, String), String> {
    Ok(("A".repeat(87), "B".repeat(43)))
}

fn init_in(
    folder: &Path,
    args: InitArgs,
    answers: &[(&str, Finished)],
    process: &[(&str, &str)],
) -> Ran {
    init_with(folder, args, answers, process, pair())
}

/// A folder holding config.example.env.
fn install() -> std::io::Result<tempfile::TempDir> {
    let folder = tempfile::tempdir()?;
    fs::write(folder.path().join("config.example.env"), template()?)?;
    Ok(folder)
}

/// A folder whose config.env holds `contents`.
fn configured(contents: &str) -> std::io::Result<tempfile::TempDir> {
    let folder = tempfile::tempdir()?;
    fs::write(folder.path().join("config.env"), contents)?;
    fs::set_permissions(
        folder.path().join("config.env"),
        fs::Permissions::from_mode(0o600),
    )?;
    Ok(folder)
}

fn host(host: &str) -> InitArgs {
    InitArgs {
        host: Some(host.to_string()),
        ..InitArgs::default()
    }
}

/// The lines `written` changed or added to config.example.env, its random values masked.
fn changed_lines(template: &str, written: &str) -> String {
    let template: Vec<&str> = template.split('\n').collect();
    let mut changed = String::new();
    for (at, line) in written.split('\n').enumerate() {
        if template.get(at) == Some(&line) {
            continue;
        }
        let (key, value) = line.split_once('=').unwrap_or((line, ""));
        let base64url = |length: usize| {
            value.len() == length
                && value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        };
        let masked = if value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit()) {
            format!("{key}=<hex64>")
        } else if key == "VAPID_PUBLIC_KEY" && base64url(87) {
            format!("{key}=<public>")
        } else if key == "VAPID_PRIVATE_KEY" && base64url(43) {
            format!("{key}=<private>")
        } else {
            line.to_string()
        };
        changed.push_str(&masked);
        changed.push('\n');
    }
    changed
}

#[test]
fn it_writes_the_config_env_the_installer_and_npm_start_write() -> TestResult {
    let folder = install()?;
    let args = InitArgs {
        host: Some("oneuptime.example.com".into()),
        https_mode: Some("letsencrypt".into()),
        lets_encrypt_email: Some("ops@example.com".into()),
        ..InitArgs::default()
    };
    let ran = init_in(folder.path(), args, &new_install(), &[]);
    assert_eq!(ran.code, 0, "{ran:?}");
    // What Install.sh's configure_host and npm start's steps wrote to the same template (Node, scratch folder).
    assert_eq!(
        changed_lines(&template()?, &ran.config),
        include_str!("../fixtures/init-node.changed")
    );
    let mode = fs::metadata(folder.path().join("config.env"))?
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    assert!(ran.said.starts_with("✓ Created config.env from config.example.env\n✓ STATUS_PAGE_CNAME_RECORD=oneuptime.example.com in config.env, for custom domains to point their CNAME records at\n✓ DASHBOARD_CNAME_RECORD=oneuptime.example.com in config.env, for custom domains to point their CNAME records at\n✓ HOST=oneuptime.example.com in config.env\n✓ Built-in Let's Encrypt HTTPS enabled (PROVISION_SSL=true, HTTP_PROTOCOL=https)\n\nChecking this server before OneUptime starts:\n  ✓ Docker 27.1.1 with Docker Compose 2.29.1.\n  ✓ 16 GB of memory.\n  ✓ 101 GB free for Docker's images and data.\n  ✓ A new install: PostgreSQL 17 makes its data in the oneuptime_postgres volume, as config.env says now (POSTGRES_VERSION=17).\n  ! PROVISION_SSL=true, but LETS_ENCRYPT_NOTIFICATION_EMAIL in config.env is ops@example.com, which Let's Encrypt rejects as an invalid contact address. Set it to a real email address you monitor (or leave it empty).\n  ✓ Gave DATABASE_PASSWORD and ENCRYPTION_SECRET their own random values in config.env, before PostgreSQL creates its database.\n"), "{}", ran.said);
    assert!(ran.said.ends_with("\n  ✓ Made .env a link to config.env, the file docker compose reads its settings from by itself.\n\nconfig.env is ready: docker compose up -d starts OneUptime with it, and so does npm start.\n"), "{}", ran.said);
    assert_eq!(
        fs::read_link(folder.path().join(".env"))?,
        Path::new("config.env")
    );
    assert_eq!(ran.warned, "");
    assert!(ran
        .commands
        .contains(&"docker volume ls --quiet --filter name=oneuptime_postgres".to_string()));
    // Run again, it keeps every value it gave, and the link.
    let again = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
    assert_eq!((again.code, &again.config), (0, &ran.config), "{again:?}");
    assert!(again
        .said
        .starts_with("✓ HOST=oneuptime.example.com in config.env\n\nChecking"));
    assert!(!again.said.contains("Made .env"), "{}", again.said);
    assert!(again.said.ends_with("\n\nconfig.env is ready: docker compose up -d starts OneUptime with it, and so does npm start.\n"), "{}", again.said);
    Ok(())
}

/// Whether this machine runs `docker compose`, which the tests that render
/// the compose files need.
fn has_docker_compose() -> bool {
    std::process::Command::new("docker")
        .args(["compose", "version"])
        .output()
        .is_ok_and(|done| done.status.success())
}

/// `program args`, run in `folder` with nothing of this process's
/// environment but what finds Docker: as a new shell runs it.
fn run_clean(folder: &Path, program: &str, args: &[&str]) -> std::io::Result<Output> {
    let mut command = std::process::Command::new(program);
    command.args(args).current_dir(folder).env_clear();
    for name in ["PATH", "HOME", "DOCKER_CONFIG"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command.output()
}

/// `KEY=value` entries, split at `separator`.
fn entries(text: &[u8], separator: char) -> HashMap<String, String> {
    String::from_utf8_lossy(text)
        .split(separator)
        .filter_map(|entry| entry.split_once('='))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

#[test]
fn docker_compose_up_reads_the_settings_init_wrote() -> TestResult {
    if !has_docker_compose() {
        eprintln!("No docker compose on this machine, so the compose files were not rendered.");
        return Ok(());
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let folder = install()?;
    for file in ["docker-compose.yml", "docker-compose.base.yml"] {
        fs::copy(root.join(file), folder.path().join(file))?;
    }
    let email = "ops$team #1@example.com";
    let args = InitArgs {
        host: Some("oneuptime.example.com".into()),
        https_mode: Some("letsencrypt".into()),
        lets_encrypt_email: Some(email.into()),
        ..InitArgs::default()
    };
    let ran = init_in(folder.path(), args, &new_install(), &[]);
    assert_eq!(ran.code, 0, "{ran:?}");
    assert!(ran
        .config
        .contains("\nLETS_ENCRYPT_NOTIFICATION_EMAIL='ops$team #1@example.com'\n"));
    let written = Settings::parse(&ran.config);
    // docker compose config renders the files as docker compose up -d
    // starts them, starting nothing: each setting they read is config.env's
    // (--profile ha includes Valkey, which is optional in lean single-node mode).
    let rendered = run_clean(
        folder.path(),
        "docker",
        &["compose", "--profile", "ha", "config", "--format", "json"],
    )?;
    let warned = String::from_utf8_lossy(&rendered.stderr);
    assert!(
        rendered.status.success() && !warned.contains("is not set"),
        "{warned}"
    );
    let config: Value = serde_json::from_slice(&rendered.stdout)?;
    let services = &config["services"];
    assert_eq!(
        services["app"]["environment"]["HOST"],
        "oneuptime.example.com"
    );
    for (service, variable, setting) in [
        ("app", "DATABASE_PASSWORD", "DATABASE_PASSWORD"),
        ("app", "ENCRYPTION_SECRET", "ENCRYPTION_SECRET"),
        ("app", "ONEUPTIME_SECRET", "ONEUPTIME_SECRET"),
        ("app", "CLICKHOUSE_PASSWORD", "CLICKHOUSE_PASSWORD"),
        ("postgres", "POSTGRES_PASSWORD", "DATABASE_PASSWORD"),
        ("clickhouse", "CLICKHOUSE_PASSWORD", "CLICKHOUSE_PASSWORD"),
        ("valkey", "VALKEY_PASSWORD", "VALKEY_PASSWORD"),
        ("probe-1", "PROBE_KEY", "GLOBAL_PROBE_1_KEY"),
        ("global-runner", "ONEUPTIME_RUNNER_KEY", "GLOBAL_RUNNER_KEY"),
    ] {
        let value = written.get(setting).unwrap_or_default();
        assert!(
            value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit()),
            "{setting}={value} is not a secret init made"
        );
        assert_eq!(
            services[service]["environment"][variable], value,
            "{service} {variable}"
        );
    }
    // A rendered file writes $ as $$, which Compose reads back as $.
    assert_eq!(
        services["app"]["environment"]["LETS_ENCRYPT_NOTIFICATION_EMAIL"],
        email.replace('$', "$$")
    );
    // Every setting reads alike in Compose and in WithConfig.sh, npm start's way.
    let compose = run_clean(
        folder.path(),
        "docker",
        &["compose", "config", "--environment"],
    )?;
    let script = root.join("Scripts/Install/WithConfig.sh");
    let with_config = run_clean(
        folder.path(),
        "sh",
        &[&script.to_string_lossy(), "env", "-0"],
    )?;
    assert!(compose.status.success() && with_config.status.success());
    let (compose, with_config) = (
        entries(&compose.stdout, '\n'),
        entries(&with_config.stdout, '\0'),
    );
    assert!(written.keys().len() > 400, "{}", written.keys().len());
    for key in written.keys() {
        assert_eq!(compose.get(key), with_config.get(key), "{key}");
    }
    assert_eq!(
        compose
            .get("LETS_ENCRYPT_NOTIFICATION_EMAIL")
            .map(String::as_str),
        Some(email)
    );
    Ok(())
}

#[test]
fn a_env_of_its_own_is_left_as_it_is() -> TestResult {
    let p = placeholder();
    let set = format!("HOST=localhost\nDATABASE_PASSWORD=a\nONEUPTIME_SECRET={p}\n");
    // Another file: said, and kept.
    let folder = configured(&set)?;
    fs::write(folder.path().join(".env"), "HOST=mine\n")?;
    let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
    assert_eq!(ran.code, 0, "{ran:?}");
    assert_eq!(
        fs::read_to_string(folder.path().join(".env"))?,
        "HOST=mine\n"
    );
    assert!(ran.warned.contains("  ! This folder has a .env of its own, and docker compose reads its settings from it rather than from config.env: start OneUptime with npm start, which hands Compose config.env's, or move .env away and run oneuptime init again to make it a link to config.env.\n"), "{ran:?}");
    assert!(ran
        .said
        .ends_with("\n\nconfig.env is ready: npm start starts OneUptime with it.\n"));
    // A link to nothing, or to another config.env: the same.
    for target in ["gone.env", "other/config.env"] {
        let folder = configured(&set)?;
        fs::create_dir(folder.path().join("other"))?;
        fs::write(folder.path().join("other/config.env"), &set)?;
        std::os::unix::fs::symlink(target, folder.path().join(".env"))?;
        let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
        assert_eq!(
            fs::read_link(folder.path().join(".env"))?,
            Path::new(target)
        );
        assert!(
            ran.warned
                .contains("  ! This folder has a .env of its own,"),
            "{ran:?}"
        );
    }
    // A link to config.env by another path is the link.
    let folder = configured(&set)?;
    std::os::unix::fs::symlink(folder.path().join("config.env"), folder.path().join(".env"))?;
    let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
    assert!(!ran.warned.contains(".env"), "{ran:?}");
    assert!(ran.said.ends_with("\nconfig.env is ready: docker compose up -d starts OneUptime with it, and so does npm start.\n"));
    Ok(())
}

#[test]
fn what_plain_docker_compose_would_miss_is_said() -> TestResult {
    let p = placeholder();
    // Settings this shell's environment gives other values: Compose takes the environment's.
    let folder = configured(&format!(
        "HOST=status.example.com\nDATABASE_PASSWORD=a\nONEUPTIME_SECRET={p}\nPORT=80\n"
    ))?;
    let ran = init_in(
        folder.path(),
        InitArgs::default(),
        &new_install(),
        &[("HOST", "laptop"), ("PORT", "80")],
    );
    assert!(ran.warned.contains("  ! HOST is set in this shell's environment too, to another value, and docker compose takes the environment's over config.env's: unset it before docker compose up -d, or start OneUptime with npm start, which takes config.env's.\n"), "{ran:?}");
    let ran = init_in(
        folder.path(),
        InitArgs::default(),
        &new_install(),
        &[("HOST", "laptop"), ("PORT", "8080")],
    );
    assert!(ran.warned.contains("  ! HOST and PORT are set in this shell's environment too, to other values, and docker compose takes the environment's over config.env's: unset them before"), "{ran:?}");
    // The low-RAM profile: Compose reads its file only when told to.
    let folder = configured(&format!("HOST=localhost\nDATABASE_PASSWORD=a\nONEUPTIME_SECRET={p}\nONEUPTIME_COMPOSE_OVERLAY=low-ram\n"))?;
    let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
    assert!(ran.said.ends_with("\n\nconfig.env is ready: COMPOSE_FILE=docker-compose.yml:docker-compose.low-ram.yml docker compose up -d starts OneUptime with it, and so does npm start.\n"), "{ran:?}");
    Ok(())
}

#[test]
fn addresses_are_taken_as_the_installer_takes_them() {
    assert_eq!(
        cleaned_host("https://Example.com:8443/path?x#y "),
        "Example.com:8443"
    );
    assert_eq!(cleaned_host(" https://Example.com/"), "https:");
    assert_eq!(cleaned_host("1http://x"), "1http:");
    assert_eq!(cleaned_host("a b\nc/d"), "abc");
    assert_eq!(host_problem("example.com"), None);
    assert_eq!(host_problem("[2001:db8::1]:8080"), None);
    assert!(host_problem("")
        .is_some_and(|said| said.starts_with("\"\" is not an address people can open. Run")));
    assert!(host_problem("a b").is_some());
    assert!(host_problem("2001:db8::1")
        .is_some_and(|said| said.contains("an IPv6 address without brackets")
            && said.contains("ONEUPTIME_HOST=[2001:db8::1]")));
    assert!(host_problem("host:80:80x")
        .is_some_and(|said| said.contains("only an IPv6 address has two colons")));
    assert_eq!(installer_cname_target("[::1]"), None);
    assert_eq!(installer_cname_target("LocalHost:3000"), None);
    assert_eq!(installer_cname_target("10.0.0.1:80"), None);
    assert_eq!(installer_cname_target(":80"), None);
    assert_eq!(
        installer_cname_target("10.0.0.x"),
        Some("10.0.0.x".to_string())
    );
    assert_eq!(
        installer_cname_target("status.example.com:8080"),
        Some("status.example.com".to_string())
    );
}

#[test]
fn numbers_are_said_as_npm_start_says_them() {
    assert_eq!(gigabytes(15_600_000_000), "16 GB");
    assert_eq!(gigabytes(3_840_000_000), "3.8 GB");
    assert_eq!(gigabytes(4_000_000_000), "4 GB");
    assert_eq!(version_numbers(" v27.1.1"), Some((27, 1)));
    assert_eq!(version_numbers("27"), Some((27, 0)));
    assert_eq!(version_numbers("27x.1"), Some((27, 0)));
    assert_eq!(version_numbers("x"), None);
    assert_eq!(
        image_parts("postgres:15"),
        ("postgres".to_string(), Some(15))
    );
    assert_eq!(
        image_parts("registry:5000/postgres"),
        ("registry:5000/postgres".to_string(), None)
    );
    assert_eq!(
        image_parts("postgres:17-alpine@sha256:ab"),
        ("postgres".to_string(), Some(17))
    );
    assert_eq!(image_parts("postgres"), ("postgres".to_string(), None));
}

#[test]
fn the_volume_is_the_one_postgres_keeps_its_data_in() {
    assert_eq!(
        postgres_data_volume(&rendered()),
        Some("oneuptime_postgres".to_string())
    );
    assert_eq!(
        database_data_volume(&rendered()),
        Some("oneuptime_postgres".to_string())
    );
    assert_eq!(postgres_data_volume(&json!({})), None);
    assert_eq!(database_data_volume(&json!({})), None);
    assert_eq!(
        database_data_volume(&json!({"services": {"postgres": {}}})),
        None
    );
    let mounts = json!({
        "services": {"postgres": {"environment": {"PGDATA": "/data/pg/"}, "volumes": [
            {"type": "volume", "source": "outer", "target": "/data"},
            {"type": "volume", "source": "inner", "target": "/data/pg"},
            {"type": "volume", "source": "twin", "target": "/data/pg/"},
            {"type": "volume", "source": "same", "target": "/data/pg"},
            {"type": "bind", "source": "/srv", "target": "/elsewhere"},
            {"type": "volume", "source": "", "target": "/var/lib/postgresql/data"}
        ]}},
        "volumes": {"inner": {"name": " oneuptime_inner "}, "twin": {"name": "oneuptime_twin"}}
    });
    assert_eq!(
        database_data_volume(&mounts),
        Some("oneuptime_twin".to_string())
    );
    assert_eq!(postgres_data_volume(&mounts), None);
    let bound = json!({"services": {"postgres": {"volumes": [{"type": "bind", "source": "/srv/pg", "target": "/var/lib/postgresql/data"}]}}});
    assert_eq!(database_data_volume(&bound), None);
    let unnamed = json!({"services": {"postgres": {"volumes": [{"type": "volume", "source": "pg", "target": "/var/lib/postgresql/data"}]}}, "volumes": {"pg": {"name": " "}}});
    assert_eq!(database_data_volume(&unnamed), None);
    assert_eq!(
        postgres_data_volume(
            &json!({"services": {"postgres": {"volumes": [{"type": "volume", "source": "pg", "target": "/var/lib/postgresql/data"}]}}})
        ),
        None
    );
}

#[test]
fn shipped_values_are_found_and_replaced_as_node_does() {
    let p = placeholder();
    assert!(
        is_shipped_value(Some(" secret "))
            && is_shipped_value(Some(&p))
            && !is_shipped_value(Some("mine"))
            && !is_shipped_value(None)
    );
    assert_eq!(
        replace_shipped_value(&format!("A=1\r\nDATABASE_PASSWORD = \"{p}\"\r\nDATABASE_PASSWORD=mine\nDATABASE_PASSWORDX={p}"), "DATABASE_PASSWORD", "new"),
        format!("A=1\r\nDATABASE_PASSWORD =new\r\nDATABASE_PASSWORD=mine\nDATABASE_PASSWORDX={p}")
    );
    assert_eq!(
        parse_database_state(&ok("pulling\noneuptime-database:created\n")),
        DatabaseState::Created
    );
    assert_eq!(
        parse_database_state(&ok(" oneuptime-database:not-created ")),
        DatabaseState::NotCreated
    );
    assert_eq!(
        parse_database_state(&ok("oneuptime-database:maybe")),
        DatabaseState::Unknown
    );
    assert_eq!(parse_database_state(&ok("")), DatabaseState::Unknown);
    assert_eq!(parse_database_state(&failed(1, "")), DatabaseState::Unknown);
    assert!(DATABASE_STATE_SCRIPT.contains("$PGDATA/PG_VERSION"));
}

#[test]
fn it_says_why_docker_did_not_answer() {
    let said = |finished: Finished| docker_unavailable(&finished);
    assert!(said(Finished::not_run("not-found")).starts_with("Docker is not installed."));
    assert!(
        said(failed(1, "Got Permission Denied while trying to connect"))
            .starts_with("Docker is installed, but your user cannot use it.")
    );
    assert!(said(failed(
        1,
        "Cannot connect to the Docker daemon at unix:///var/run/docker.sock"
    ))
    .starts_with("Docker is installed but not running."));
    assert_eq!(said(failed(1, "\n  boom  \nmore")), "Docker did not answer (boom). Check that it runs with docker info, then run npm start again.");
    assert_eq!(said(Finished::not_run("killed")), "Docker did not answer (killed). Check that it runs with docker info, then run npm start again.");
    assert_eq!(said(Finished { status: None, ..Finished::default() }), "Docker did not answer (no answer). Check that it runs with docker info, then run npm start again.");
}

#[test]
fn docker_its_memory_and_its_disk_are_checked_first() -> TestResult {
    let p = placeholder();
    let start = format!("HOST=localhost\nONEUPTIME_SECRET={p}\nDATABASE_HOST=postgres\n");
    let cases: Vec<(Answers, &str, &str, i32)> = vec![
        (vec![("docker info", Finished::not_run("not-found"))], "", "  ✗ Docker is not installed.", 1),
        (vec![("docker compose version", failed(1, ""))], "", "  ✗ Docker Compose v2 is missing", 1),
        (vec![("docker compose version", ok("1.29.2"))], "", "  ✓ 16 GB of memory.\n", 1),
        (vec![("docker info", ok("19.03.1|3800000000|/var/lib/docker|h|x"))], "", "  ! Docker 19.03.1 is older than OneUptime is tested with (20.10 and later). Update Docker if anything fails to start.\n  ! Docker has 3.8 GB of memory. OneUptime needs at least 8 GB, and without it may run slowly or stop. To run monitoring, status pages, incidents and on-call in 4 to 8 GB, without telemetry, set ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages in config.env, then run npm start again.\n", 0),
        (vec![("docker info", ok("unknown|3800000000|/var/lib/docker"))], "ONEUPTIME_COMPOSE_OVERLAY=low-ram\n", "  ✓ Docker unknown with Docker Compose 2.29.1.\n  ! Docker has 3.8 GB of memory. OneUptime needs at least 8 GB, and without it may run slowly or stop. The low-RAM profile (docker-compose.low-ram.yml) is on, so OneUptime runs monitoring, status pages, incidents and on-call within it, without telemetry.\n", 0),
        (vec![("docker info", ok("27.0.0"))], "COMPOSE_FILE=docker-compose.yml\n", "  ✓ Docker 27.0.0 with Docker Compose 2.29.1.\n  ✓ A new install", 0),
        (vec![("df -Pk", failed(1, ""))], "", "  ✓ 16 GB of memory.\n  ✓ A new", 0),
        (vec![("df -Pk", ok("F 1024-blocks Used Available C M\n/dev/x 20000000 1 15000000 1% /\n"))], "", "  ! Only 15 GB free at /var/lib/docker, where Docker keeps its images and data. OneUptime's images take about 15 GB and its databases grow with your data: free up space or give them a larger disk (https://oneuptime.com/docs/installation/docker-compose#put-oneuptimes-data-on-its-own-disk), or OneUptime may stop when the disk fills.\n", 0),
        (vec![("df -Pk", ok("F 1024-blocks Used Available C M\n/dev/x 200000000 1 25000000 1% /\n"))], "", "  ! Only 26 GB free at /var/lib/docker, 12% of its disk, where Docker keeps its images and data. OneUptime's databases grow with your data:", 0),
        (vec![("df -Pk", ok("F 1024-blocks Used Available C M\n/dev/x 0 1 25000000 1% /\n"))], "", "  ✓ 26 GB free for Docker's images and data.\n", 0),
    ];
    for (answers, more, expected, code) in cases {
        let folder = configured(&format!("{start}{more}"))?;
        let ran = init_in(folder.path(), InitArgs::default(), &with(&answers), &[]);
        assert_eq!(ran.code, code, "{expected}: {ran:?}");
        assert!(ran.said.contains(expected), "{expected}: {}", ran.said);
        if code == 1 {
            assert!(ran.said.ends_with("\nconfig.env is not finished. Fix what is marked ✗, then run oneuptime init again. The Docker Compose guide has more: https://oneuptime.com/docs/installation/docker-compose\n"));
            assert!(!ran.config.contains("POSTGRES_VERSION") && ran.config.contains(&p));
        }
    }
    Ok(())
}

#[test]
fn postgres_version_is_set_for_a_new_install_only() -> TestResult {
    let image = |image: &str| {
        let mut config = rendered();
        config["services"]["postgres"]["image"] = json!(image);
        ok(&config.to_string())
    };
    let cases: Vec<(Vec<(&'static str, Finished)>, &str)> = vec![
        (vec![("docker compose config", failed(1, ""))], ""),
        (vec![("docker compose config", ok("not json"))], ""),
        (vec![], "DATABASE_HOST=db.example.com\n"),
        (
            vec![],
            "DATABASE_HOST=pgbouncer\nPGBOUNCER_BACKEND_HOST=db.example.com\nONEUPTIME_TIERS_ON_OTHER_HOSTS=pgbouncer\n",
        ),
        (vec![("docker compose config", ok("{}"))], ""),
        (vec![("docker compose config", image("postgres"))], ""),
        (
            vec![("docker compose config", image("example.com/postgres:15"))],
            "",
        ),
        (vec![("docker volume inspect", ok("[{}]"))], ""),
        (
            vec![("docker volume inspect", Finished::not_run("no such volume"))],
            "",
        ),
        (
            vec![("docker volume inspect", failed(1, "permission denied"))],
            "",
        ),
        (vec![], "POSTGRES_VERSION=15\n"),
        (vec![("docker compose config", image("postgres:16"))], ""),
    ];
    for (answers, more) in cases {
        let folder = configured(&format!("HOST=localhost\n{more}"))?;
        let ran = init_in(folder.path(), InitArgs::default(), &with(&answers), &[]);
        assert_eq!(ran.code, 0, "{more}: {ran:?}");
        assert!(!ran.said.contains("PostgreSQL 17"), "{more}: {}", ran.said);
        assert_eq!(
            ran.config.matches("POSTGRES_VERSION").count(),
            more.matches("POSTGRES_VERSION").count()
        );
    }
    for (more, registry) in [
        ("DATABASE_HOST=pgbouncer\n", ""),
        ("IMAGE_REGISTRY=example.com\n", "example.com/"),
        ("", "docker.io/"),
    ] {
        let folder = configured(&format!("HOST=localhost\n{more}"))?;
        let ran = init_in(
            folder.path(),
            InitArgs::default(),
            &with(&[(
                "docker compose config",
                image(&format!("{registry}postgres:15")),
            )]),
            &[],
        );
        assert!(
            ran.config.ends_with("POSTGRES_VERSION=17\n"),
            "{more}: {ran:?}"
        );
    }
    Ok(())
}

#[test]
fn database_secrets_are_given_values_only_before_postgres_makes_its_database() -> TestResult {
    let p = placeholder();
    let both = format!(
        "HOST=localhost\nDATABASE_HOST=postgres\nDATABASE_PASSWORD={p}\nENCRYPTION_SECRET={p}\n"
    );
    let run_says = |said: &str| ok(said);
    let cases: Vec<(String, Answers, Vec<Setting<'_>>, i32, &str)> = vec![
        (both.clone(), vec![("docker volume ls", ok("oneuptime_postgres\n")), ("docker compose run", run_says("oneuptime-database:created"))], vec![], 0, "  ! DATABASE_PASSWORD in config.env is still the placeholder from config.example.env, which is public, and PostgreSQL was created with it."),
        (both.clone(), vec![("docker volume ls", ok("oneuptime_postgres\n")), ("docker compose run", run_says("oneuptime-database:not-created"))], vec![], 0, ""),
        (both.clone(), vec![("docker volume ls", failed(1, "")), ("docker compose run", failed(1, ""))], vec![], 1, "  ✗ DATABASE_PASSWORD and ENCRYPTION_SECRET in config.env are still the placeholder from config.example.env, which is public, and Docker could not say whether PostgreSQL has created its database yet, so OneUptime did not start: its first start would keep them for good."),
        (both.clone(), vec![("docker compose config", failed(1, "")), ("docker compose run", failed(1, ""))], vec![("ONEUPTIME_ALLOW_PLACEHOLDER_SECRETS", " Yes ")], 0, "  ! DATABASE_PASSWORD in config.env is still the placeholder from config.example.env, which is public, and Docker could not say whether PostgreSQL has created its database yet, so it was left as it is."),
        (format!("HOST=localhost\nDATABASE_HOST=postgres\nDATABASE_PASSWORD={p}\nENCRYPTION_SECRET=mine\n"), vec![("docker compose config", failed(1, "")), ("docker compose run", failed(1, ""))], vec![], 1, "  ✗ DATABASE_PASSWORD in config.env is still the placeholder from config.example.env, which is public, and Docker could not say whether PostgreSQL has created its database yet, so OneUptime did not start: its first start would keep it for good."),
        (format!("HOST=localhost\nDATABASE_HOST=db.example.com\nDATABASE_PASSWORD={p}\n"), vec![], vec![], 0, "  ! DATABASE_PASSWORD in config.env is still the placeholder from config.example.env, which is public. Give the database at DATABASE_HOST a long random password, and set DATABASE_PASSWORD to it.\n"),
    ];
    for (contents, answers, process, code, warned) in cases {
        let folder = configured(&contents)?;
        let ran = init_in(
            folder.path(),
            InitArgs::default(),
            &with(&answers),
            &process,
        );
        assert_eq!(ran.code, code, "{warned}: {ran:?}");
        assert!(ran.warned.starts_with(warned), "{warned}: {}", ran.warned);
    }
    let said = [
        (format!("HOST=localhost\nDATABASE_HOST=postgres\nDATABASE_PASSWORD={p}\nENCRYPTION_SECRET=mine\n"), "  ✓ Gave DATABASE_PASSWORD its own random value in config.env, before PostgreSQL creates its database.\n"),
        (format!("HOST=localhost\nDATABASE_HOST=postgres\nDATABASE_PASSWORD=mine\nENCRYPTION_SECRET={p}\n"), "  ✓ Gave ENCRYPTION_SECRET its own random value in config.env, before OneUptime stores anything encrypted with it.\n"),
        (format!("HOST=localhost\nDATABASE_HOST=postgres\nDATABASE_PASSWORD={p}\nENCRYPTION_SECRET={p}\nENCRYPTION_SECRET_FILE=/run/key\n"), "  ✓ Gave DATABASE_PASSWORD its own random value"),
    ];
    for (contents, expected) in said {
        let folder = configured(&contents)?;
        let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
        assert!(ran.said.contains(expected), "{expected}: {ran:?}");
        assert!(
            !ran.config.contains("DATABASE_PASSWORD=please")
                && ran.config.contains("ENCRYPTION_SECRET=")
        );
    }
    Ok(())
}

#[test]
fn every_other_placeholder_secret_and_a_push_key_pair_are_given_values() -> TestResult {
    let p = placeholder();
    let set = "ONEUPTIME_SECRET=a\nREGISTER_PROBE_KEY=a\nGLOBAL_PROBE_1_KEY=a\nGLOBAL_PROBE_2_KEY=a\nGLOBAL_RUNNER_KEY=a\nONEUPTIME_SETUP_TOKEN=a\n";
    let folder = configured(&format!("HOST=localhost\nDATABASE_PASSWORD=a\nCLICKHOUSE_HOST=ch.example.com\nCLICKHOUSE_PASSWORD={p}\n{set}VAPID_PUBLIC_KEY=\nVAPID_PRIVATE_KEY=\n"))?;
    let ran = init_with(
        folder.path(),
        InitArgs::default(),
        &new_install(),
        &[],
        Err("no key pair could be made".into()),
    );
    assert!(ran.warned.starts_with("  ! CLICKHOUSE_PASSWORD in config.env is still the placeholder from config.example.env, which is public, and CLICKHOUSE_HOST points at a ClickHouse that Docker Compose does not run"), "{ran:?}");
    assert!(ran.warned.contains(
        "  ! config.env was not given a browser push key pair: no key pair could be made."
    ));
    let folder = configured(&format!("HOST=localhost\nDATABASE_PASSWORD=a\n{set}LETS_ENCRYPT_ACCOUNT_KEY={p}\nVAPID_PUBLIC_KEY=\nVAPID_PRIVATE_KEY=\n"))?;
    let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
    assert!(
        ran.said
            .contains("  ✓ Cleared LETS_ENCRYPT_ACCOUNT_KEY in config.env")
            && ran
                .said
                .contains("  ✓ Gave config.env a browser push key pair of its own"),
        "{ran:?}"
    );
    assert!(
        ran.config.contains("LETS_ENCRYPT_ACCOUNT_KEY=\n")
            && ran
                .config
                .contains(&format!("VAPID_PRIVATE_KEY={}", "B".repeat(43)))
    );
    Ok(())
}

#[test]
fn custom_domains_point_at_host() -> TestResult {
    let p = "oneuptime.yourcompany.com";
    for (contents, said) in [
        (format!("HOST=status.example.com\nSTATUS_PAGE_CNAME_RECORD={p}\n"), "  ✓ Pointed custom domains' CNAME records at HOST: STATUS_PAGE_CNAME_RECORD is now status.example.com in config.env, in place of the placeholder oneuptime.yourcompany.com.\n"),
        (format!("HOST=status.example.com\nSTATUS_PAGE_CNAME_RECORD={p}\nDASHBOARD_CNAME_RECORD=ONEUPTIME.yourcompany.com\n"), "STATUS_PAGE_CNAME_RECORD and DASHBOARD_CNAME_RECORD are now status.example.com"),
    ] {
        let folder = configured(&contents)?;
        let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
        assert!(ran.said.contains(said), "{ran:?}");
    }
    // The installer points them when it sets HOST, and only while they hold the placeholder.
    let folder = configured(&format!(
        "HOST=localhost\nSTATUS_PAGE_CNAME_RECORD=mine.example.com\nDASHBOARD_CNAME_RECORD={p}\n"
    ))?;
    let ran = init_in(folder.path(), host("ops.example.com"), &new_install(), &[]);
    assert!(ran.said.starts_with("✓ DASHBOARD_CNAME_RECORD=ops.example.com in config.env, for custom domains to point their CNAME records at\n✓ HOST=ops.example.com in config.env\n"), "{ran:?}");
    assert!(ran
        .config
        .contains("STATUS_PAGE_CNAME_RECORD=mine.example.com\n"));
    let ran = init_in(folder.path(), host("10.0.0.2"), &new_install(), &[]);
    assert!(
        ran.said.starts_with("✓ HOST=10.0.0.2 in config.env\n"),
        "{ran:?}"
    );
    Ok(())
}

/// #17210: a config.env of an older release names the Valkey Compose started
/// then, and the server would wait for it forever.
#[test]
fn a_valkey_that_nothing_starts_is_taken_out_of_the_settings() -> TestResult {
    // The stack as Compose renders it: `app` reaches `host`, beside `more` services.
    let stack = |host: &str, more: Value| {
        let mut config = rendered();
        config["services"]["app"] = json!({"environment": {"VALKEY_HOST": host}});
        if let Some(services) = more.as_object() {
            for (name, service) in services {
                config["services"][name] = service.clone();
            }
        }
        ok(&config.to_string())
    };
    let ran_with = |contents: &str, config: Finished, running: Finished| -> std::io::Result<Ran> {
        let folder = configured(&format!("HOST=localhost\n{contents}"))?;
        let answers = with(&[("docker compose config", config), ("docker ps", running)]);
        Ok(init_in(folder.path(), InitArgs::default(), &answers, &[]))
    };
    let alone = json!({});

    for (setting, host) in [("VALKEY_HOST", "valkey"), ("REDIS_HOST", "redis")] {
        let ran = ran_with(
            &format!("{setting}={host}\n"),
            stack(host, alone.clone()),
            ok("\n"),
        )?;
        assert_eq!(
            Settings::parse(&ran.config).get(setting),
            Some(""),
            "{ran:?}"
        );
        assert!(ran.said.contains(&format!("  ✓ Emptied {setting} in config.env: {setting}={host} made OneUptime wait for a Valkey that Compose no longer starts by itself and that does not run here. OneUptime keeps its cache in its own process instead. To run Valkey, set VALKEY_HOST=valkey and add ha to COMPOSE_PROFILES in config.env.\n")), "{ran:?}");
        assert!(ran.commands.contains(&"docker ps --quiet --filter label=com.docker.compose.project=oneuptime --filter label=com.docker.compose.service=valkey".to_string()), "{ran:?}");
    }

    // Wanted all the same, its profile is turned on.
    for (contents, because, profiles) in [
        ("VALKEY_HOST=valkey\nCOMPOSE_PROFILES=clamav\nONEUPTIME_KEEP_OLD_DEFAULTS=VALKEY_HOST\n", "ONEUPTIME_KEEP_OLD_DEFAULTS keeps VALKEY_HOST", "clamav,ha"),
        ("VALKEY_HOST=valkey\nONEUPTIME_TIERS_ON_OTHER_HOSTS=worker\n", "a scale tier config.env names shares it", "ha"),
    ] {
        let ran = ran_with(contents, stack("valkey", alone.clone()), ok(""))?;
        let settings = Settings::parse(&ran.config);
        assert_eq!(settings.get("COMPOSE_PROFILES"), Some(profiles), "{ran:?}");
        assert_eq!(settings.get("VALKEY_HOST"), Some("valkey"));
        assert!(ran.said.contains(&format!("  ✓ Added ha to COMPOSE_PROFILES in config.env, so that Compose starts Valkey: VALKEY_HOST=valkey makes OneUptime wait for it, and nothing started it. It is not emptied, as {because}.\n")), "{ran:?}");
    }

    // One that runs, one Compose starts, one of the operator's own, and a
    // Docker that does not answer: nothing changes.
    for (config, running) in [
        (stack("valkey", alone.clone()), ok("0123456789ab\n")),
        (
            stack(
                "redis",
                json!({"valkey": {"networks": {"oneuptime": {"aliases": ["redis"]}}}}),
            ),
            ok(""),
        ),
        (
            stack(
                "valkey",
                json!({"cache": {"container_name": "valkey", "networks": {"oneuptime": null}}}),
            ),
            ok(""),
        ),
        (
            stack(
                "valkey",
                json!({"app": {"environment": {"VALKEY_HOST": "valkey"}, "extra_hosts": ["valkey=192.0.2.10"]}}),
            ),
            ok(""),
        ),
        (stack("cache.example.com", alone.clone()), ok("")),
        (failed(1, "no such file"), ok("")),
        (stack("valkey", alone.clone()), failed(1, "Cannot connect")),
    ] {
        let ran = ran_with("VALKEY_HOST=valkey\n", config, running)?;
        assert_eq!(
            Settings::parse(&ran.config).get("VALKEY_HOST"),
            Some("valkey"),
            "{ran:?}"
        );
        assert!(!ran.said.contains("Valkey"), "{ran:?}");
    }
    Ok(())
}

#[test]
fn https_is_set_up_as_the_installer_sets_it() -> TestResult {
    let cases: Vec<(InitArgs, Vec<Setting<'_>>, &str, &str)> = vec![
        (InitArgs { https_mode: Some("SSL".into()), ..InitArgs::default() }, vec![], "✓ Built-in Let's Encrypt HTTPS enabled", "HTTP_PROTOCOL=https\n\nPROVISION_SSL=true\n"),
        (InitArgs::default(), vec![("ONEUPTIME_HTTPS_MODE", "proxy"), ("ONEUPTIME_PROXY_ON_THIS_SERVER", "Yes")], "  Point your proxy at http://127.0.0.1:8080, passing on the host name people open, as the guide shows for Caddy and Nginx: ", "TRUSTED_PROXY_HOPS=2\n\nONEUPTIME_HTTP_PORT=127.0.0.1:8080\n\nSTATUS_PAGE_HTTPS_PORT=127.0.0.1:8443\n\nONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317\n"),
        (InitArgs { https_mode: Some("reverse-proxy".into()), proxy_on_this_server: Some("0".into()), ..InitArgs::default() }, vec![], "! OneUptime stays on ports 80 and 443 for your proxy on another machine.", "PROVISION_SSL=false\n\nTRUSTED_PROXY_HOPS=2\n"),
        (InitArgs { https_mode: Some("proxy".into()), ..InitArgs::default() }, vec![], "! OneUptime stays on ports 80 and 443. With the proxy on this server,", "TRUSTED_PROXY_HOPS=2\n"),
        (InitArgs { https_mode: Some("proxy".into()), proxy_on_this_server: Some("maybe".into()), ..InitArgs::default() }, vec![], "! \"maybe\" is neither yes nor no, so OneUptime stays on ports 80 and 443.", "TRUSTED_PROXY_HOPS=2\n"),
        (InitArgs { https_mode: Some("HTTP".into()), ..InitArgs::default() }, vec![], "✓ HOST=localhost in config.env\n\n", "HOST=localhost\n"),
        (InitArgs { https_mode: Some("tls".into()), ..InitArgs::default() }, vec![], "! Unknown ONEUPTIME_HTTPS_MODE=\"tls\" — leaving HTTPS settings at their defaults.\n", "HOST=localhost\n"),
        // An address Docker Compose would read otherwise goes in quotes.
        (InitArgs { https_mode: Some("letsencrypt".into()), lets_encrypt_email: Some(" ops$team@example.com ".into()), ..InitArgs::default() }, vec![], "✓ Built-in Let's Encrypt HTTPS enabled", "\nLETS_ENCRYPT_NOTIFICATION_EMAIL='ops$team@example.com'\n"),
        (InitArgs { https_mode: Some("letsencrypt".into()), ..InitArgs::default() }, vec![("ONEUPTIME_LETS_ENCRYPT_EMAIL", "o'brien@example.com")], "✓ Built-in Let's Encrypt HTTPS enabled", "\nLETS_ENCRYPT_NOTIFICATION_EMAIL=o'brien@example.com\n"),
    ];
    for (args, process, said, written) in cases {
        let folder = configured("HOST=localhost\n")?;
        let ran = init_in(folder.path(), args, &new_install(), &process);
        assert!(ran.said.contains(said), "{said}: {ran:?}");
        assert!(ran.config.contains(written), "{written}: {}", ran.config);
    }
    Ok(())
}

#[test]
fn it_stops_where_the_installer_stops() -> TestResult {
    let empty = tempfile::tempdir()?;
    let ran = init_in(empty.path(), InitArgs::default(), &new_install(), &[]);
    assert_eq!((ran.code, ran.warned.as_str()), (1, "✗ config.env and config.example.env are both missing. Run oneuptime init in the oneuptime folder that git clone made.\n"));
    let folder = install()?;
    let ran = init_in(folder.path(), host("2001:db8::1"), &new_install(), &[]);
    assert_eq!(ran.code, 1);
    assert_eq!(ran.said, "✓ Created config.env from config.example.env\n");
    assert!(ran
        .warned
        .starts_with("✗ \"2001:db8::1\" is an IPv6 address without brackets"));
    let ran = init_in(
        folder.path(),
        InitArgs {
            https_mode: Some("letsencrypt".into()),
            lets_encrypt_email: Some("o'brien$1@example.com".into()),
            ..InitArgs::default()
        },
        &new_install(),
        &[],
    );
    assert_eq!((ran.code, ran.warned.as_str()), (1, "✗ \"o'brien$1@example.com\" cannot be written to config.env so that docker compose and npm start both read it as it is. Run this again with another email address, such as ONEUPTIME_LETS_ENCRYPT_EMAIL=ops@example.com.\n"), "{ran:?}");
    assert!(ran.config.contains("\nPROVISION_SSL=false\n"));
    let ran = init_in(
        folder.path(),
        InitArgs::default(),
        &new_install(),
        &[("ONEUPTIME_HOST", "bad!host")],
    );
    assert_eq!((ran.code, ran.said.as_str()), (1, ""));
    assert!(
        ran.warned
            .starts_with("✗ \"bad!host\" is not an address people can open."),
        "{ran:?}"
    );
    Ok(())
}

#[test]
fn a_config_env_it_cannot_read_or_write_is_said_and_left_as_it_was() -> TestResult {
    if ou_ops::files::current_uid() == Some(0) {
        return Ok(());
    }
    let p = placeholder();
    // A folder it may not write: config.env is not created.
    let folder = install()?;
    fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o555))?;
    let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
    fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o755))?;
    assert_eq!(ran.code, 1);
    assert!(ran.warned.starts_with("✗ config.env could not be written, so it is as it was: this user may not write it (EACCES)."), "{ran:?}");
    // A config.env it may not read.
    let folder = configured("HOST=localhost\n")?;
    fs::set_permissions(
        folder.path().join("config.env"),
        fs::Permissions::from_mode(0o200),
    )?;
    let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
    assert_eq!(ran.code, 1);
    assert!(
        ran.warned
            .starts_with("✗ config.env is here, but its mode, 200, lets nobody read it."),
        "{ran:?}"
    );
    // A config.env it may not write: HOST is not set.
    let folder = configured("HOST=localhost\n")?;
    fs::set_permissions(
        folder.path().join("config.env"),
        fs::Permissions::from_mode(0o400),
    )?;
    let ran = init_in(folder.path(), host("example.com"), &new_install(), &[]);
    assert_eq!(ran.code, 1);
    assert!(ran.warned.starts_with("✗ config.env could not be written, so it is as it was: this user may not write it (EACCES)."), "{ran:?}");
    // A folder that turns read-only after HOST: each later step says it could not write.
    let contents = format!("HOST=status.example.com\nDATABASE_HOST=postgres\nDATABASE_PASSWORD={p}\nENCRYPTION_SECRET=mine\nONEUPTIME_SECRET={p}\nSTATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com\n");
    let folder = configured(&contents)?;
    fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o555))?;
    let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
    fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o755))?;
    assert_eq!((ran.code, &ran.config), (0, &contents), "{ran:?}");
    assert!(ran.said.contains("  ! A new install starts on PostgreSQL 17, but config.env could not be written (this user may not write it (EACCES)), so it starts on 15. For 17, set POSTGRES_VERSION=17 in config.env before OneUptime first starts.\n"), "{}", ran.said);
    assert!(ran.warned.contains(
        "Could not check DATABASE_PASSWORD in config.env: this user may not write it (EACCES)\n"
    ));
    assert!(ran.warned.contains("  ! config.env could not be written (this user may not write it (EACCES)), so its placeholder secrets were not given random values."));
    assert!(!ran.said.contains("Pointed"));
    assert!(ran.warned.contains("  ! .env could not be made a link to config.env (this user may not write it (EACCES)), so docker compose gets config.env's settings only through npm start.\n"), "{ran:?}");
    assert!(ran
        .said
        .ends_with("\n\nconfig.env is ready: npm start starts OneUptime with it.\n"));
    for (more, warned) in [
        (format!("LETS_ENCRYPT_ACCOUNT_KEY={p}\nVAPID_PUBLIC_KEY=x\n"), "  ! config.env could not be written (this user may not write it (EACCES)), so LETS_ENCRYPT_ACCOUNT_KEY still holds the public placeholder"),
        ("VAPID_PUBLIC_KEY=\nVAPID_PRIVATE_KEY=\n".to_string(), "  ! config.env was not given a browser push key pair: this user may not write it (EACCES)."),
    ] {
        let set = "HOST=localhost\nDATABASE_PASSWORD=a\nONEUPTIME_SECRET=a\nREGISTER_PROBE_KEY=a\nGLOBAL_PROBE_1_KEY=a\nGLOBAL_PROBE_2_KEY=a\nGLOBAL_RUNNER_KEY=a\nONEUPTIME_SETUP_TOKEN=a\nPOSTGRES_VERSION=15\n";
        let folder = configured(&format!("{set}{more}"))?;
        fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o555))?;
        let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
        fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o755))?;
        assert!(ran.warned.contains(warned), "{warned}: {ran:?}");
    }
    Ok(())
}

#[test]
fn who_may_read_config_env_is_said_as_npm_start_says_it() -> TestResult {
    let p = placeholder();
    let folder = configured(&format!("HOST=localhost\nONEUPTIME_SECRET={p}\n"))?;
    fs::set_permissions(
        folder.path().join("config.env"),
        fs::Permissions::from_mode(0o644),
    )?;
    let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
    assert!(
        ran.said.contains(
            "Checking this server before OneUptime starts:\n  ✓ Made config.env private: only "
        ),
        "{ran:?}"
    );
    let folder = configured("HOST=localhost\nONEUPTIME_SECRET=mine\n")?;
    fs::set_permissions(
        folder.path().join("config.env"),
        fs::Permissions::from_mode(0o644),
    )?;
    let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
    assert!(ran.said.contains("Checking this server before OneUptime starts:\n  ! Other users of this server can read config.env (mode 644)"), "{ran:?}");
    Ok(())
}

#[test]
fn a_config_env_that_is_no_text_is_not_read() -> TestResult {
    let folder = tempfile::tempdir()?;
    fs::write(folder.path().join("config.env"), [0xff_u8, 0xfe, b'\n'])?;
    let ran = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
    assert_eq!(
        (ran.code, ran.warned.as_str()),
        (1, "✗ config.env could not be read.\n")
    );
    let runner = FakeRunner::new(&[]);
    let (mut secret, mut pair) = (String::new, pair);
    let context = InitContext {
        runner: &runner,
        process: std::collections::HashMap::new(),
        uid: Some(1000),
        make_secret: &mut secret,
        make_vapid_keys: &mut pair,
    };
    assert_eq!(
        format!("{context:?}"),
        "InitContext { uid: Some(1000), .. }"
    );
    Ok(())
}

fn init_with_hooks(
    folder: &Path,
    args: InitArgs,
    answers: &[(&str, Finished)],
    process: &[(&str, &str)],
    hooks: &InitHooks<'_>,
    stdin_lines: &str,
) -> Ran {
    let runner = FakeRunner::new(answers);
    let mut made = 0_u32;
    let mut make_secret = || {
        made += 1;
        format!("{made:064x}")
    };
    let mut make_vapid_keys = || Ok((format!("pub{:084}", 1), format!("prv{:040}", 1)));
    let mut context = InitContext {
        runner: &runner,
        process: process
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        uid: ou_ops::files::current_uid(),
        make_secret: &mut make_secret,
        make_vapid_keys: &mut make_vapid_keys,
    };
    let mut terminal = Terminal::answering(stdin_lines);
    let code = run_with_hooks(
        &InitArgs {
            folder: folder.to_path_buf(),
            ..args
        },
        &mut context,
        hooks,
        &mut terminal.console(),
    );
    Ran {
        code,
        said: terminal.said(),
        warned: terminal.warned(),
        config: fs::read_to_string(folder.join("config.env")).unwrap_or_default(),
        commands: runner.shown(),
    }
}

#[test]
fn installer_overlay_profile_admin_smtp_and_signups_work_non_interactively() -> TestResult {
    let folder = install()?;
    let ran = init_in(
        folder.path(),
        InitArgs {
            host: Some("status.acme.org".into()),
            overlay: Some("low-ram".into()),
            first_admin_email: Some("admin@acme.org".into()),
            first_admin_password: Some("Tricky&Pass\\#12345!".into()),
            smtp_host: Some("smtp.acme.org".into()),
            smtp_port: Some("465".into()),
            smtp_username: Some("alerts@acme.org".into()),
            smtp_password: Some("Smtp&Secret\\#999".into()),
            smtp_from_name: Some("Acme Alerts".into()),
            disable_signup: Some("true".into()),
            ..InitArgs::default()
        },
        &new_install(),
        &[],
    );
    assert_eq!(ran.code, 0, "{ran:?}");
    let settings = Settings::parse(&ran.config);
    assert_eq!(settings.trimmed("ONEUPTIME_COMPOSE_OVERLAY"), "low-ram");
    assert_eq!(
        settings.trimmed("SERVER_PRODUCTS"),
        "monitoring-and-status-pages"
    );
    assert_eq!(
        settings.trimmed("ONEUPTIME_FIRST_ADMIN_EMAIL"),
        "admin@acme.org"
    );
    assert_eq!(
        settings.trimmed("ONEUPTIME_FIRST_ADMIN_PASSWORD"),
        "Tricky&Pass\\#12345!"
    );
    assert_eq!(settings.trimmed("GLOBAL_EMAIL_SERVER_TYPE"), "custom-smtp");
    assert_eq!(settings.trimmed("GLOBAL_EMAIL_SMTP_HOST"), "smtp.acme.org");
    assert_eq!(settings.trimmed("GLOBAL_EMAIL_SMTP_PORT"), "465");
    assert_eq!(
        settings.trimmed("GLOBAL_EMAIL_SMTP_USERNAME"),
        "alerts@acme.org"
    );
    assert_eq!(
        settings.trimmed("GLOBAL_EMAIL_SMTP_PASSWORD"),
        "Smtp&Secret\\#999"
    );
    assert_eq!(
        settings.trimmed("GLOBAL_EMAIL_FROM_EMAIL"),
        "alerts@acme.org"
    );
    assert_eq!(settings.trimmed("GLOBAL_EMAIL_FROM_NAME"), "Acme Alerts");
    assert_eq!(settings.trimmed("DISABLE_SIGNUP"), "true");

    // Validation warnings for bad admin password / bad SMTP port / bad signup flag.
    let folder2 = install()?;
    let bad = init_in(
        folder2.path(),
        InitArgs {
            host: Some("status.acme.org".into()),
            first_admin_email: Some("admin@acme.org".into()),
            first_admin_password: Some("too-short".into()),
            smtp_host: Some("smtp.acme.org".into()),
            smtp_port: Some("99999".into()),
            disable_signup: Some("maybe".into()),
            ..InitArgs::default()
        },
        &new_install(),
        &[],
    );
    assert_eq!(bad.code, 0, "{bad:?}");
    assert!(
        bad.said.contains("needs 15 to 100 characters"),
        "{}",
        bad.said
    );
    assert!(bad.said.contains("\"99999\" is not a port"), "{}", bad.said);
    assert!(
        bad.said.contains("ONEUPTIME_DISABLE_SIGNUP=\"maybe\""),
        "{}",
        bad.said
    );
    Ok(())
}

#[test]
fn interactive_wizard_configures_host_https_low_ram_profile_admin_and_smtp() -> TestResult {
    let folder = install()?;
    let answers = with(&[(
        "docker info",
        ok("27.1.1|4200000000|/var/lib/docker|host|[name=seccomp]\n"),
    )]);
    // Also answer `docker info --format {{.MemTotal}}` for the wizard's low-RAM prompt.
    let mut wizard_answers = vec![("docker info --format {{.MemTotal}}", ok("4200000000\n"))];
    wizard_answers.extend(answers);
    let hooks = InitHooks {
        interactive: true,
        suggested_address: Some("10.0.0.5".into()),
        ..InitHooks::default()
    };
    // Answers:
    // 1. Address -> monitor.acme.org
    // 2. HTTPS mode -> 3 (proxy)
    // 3. Proxy on this server -> y
    // 4. Low-RAM profile -> y (auto-sets profile to monitoring-and-status-pages)
    // 5. Admin email -> boss@acme.org
    // 6. Admin password -> VeryStrongAdminPass123!
    // 7. Mail server -> (skip)
    let input = "monitor.acme.org\n3\ny\ny\nboss@acme.org\nVeryStrongAdminPass123!\n\n";
    let ran = init_with_hooks(
        folder.path(),
        InitArgs::default(),
        &wizard_answers,
        &[],
        &hooks,
        input,
    );
    assert_eq!(ran.code, 0, "{ran:?}");
    let settings = Settings::parse(&ran.config);
    assert_eq!(settings.trimmed("HOST"), "monitor.acme.org");
    assert_eq!(settings.trimmed("HTTP_PROTOCOL"), "https");
    assert_eq!(settings.trimmed("TRUSTED_PROXY_HOPS"), "2");
    assert_eq!(settings.trimmed("ONEUPTIME_HTTP_PORT"), "127.0.0.1:8080");
    assert_eq!(settings.trimmed("ONEUPTIME_COMPOSE_OVERLAY"), "low-ram");
    assert_eq!(
        settings.trimmed("SERVER_PRODUCTS"),
        "monitoring-and-status-pages"
    );
    assert_eq!(
        settings.trimmed("ONEUPTIME_FIRST_ADMIN_EMAIL"),
        "boss@acme.org"
    );
    assert_eq!(
        settings.trimmed("ONEUPTIME_FIRST_ADMIN_PASSWORD"),
        "VeryStrongAdminPass123!"
    );
    Ok(())
}

#[test]
fn memory_budget_sizes_resizes_empties_and_respects_low_ram_and_scale() -> TestResult {
    // Stock < 15 GB (8.1 GB) sizes ClickHouse, Valkey, probe-1, and records ONEUPTIME_MEMORY_SIZED_FOR.
    let folder = configured("HOST=status.acme.org\nHTTP_PROTOCOL=http\nDATABASE_HOST=postgres\n")?;
    let ran = init_in(
        folder.path(),
        InitArgs::default(),
        &with(&[(
            "docker info",
            ok("27.1.1|8100000000|/var/lib/docker|host|[name=seccomp]\n"),
        )]),
        &[],
    );
    assert_eq!(ran.code, 0, "{ran:?}");
    let s = Settings::parse(&ran.config);
    assert_eq!(
        s.trimmed("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE"),
        "2684354560"
    );
    assert_eq!(s.trimmed("VALKEY_MAX_MEMORY"), "448mb");
    assert_eq!(s.trimmed("GLOBAL_PROBE_1_MEMORY_LIMIT"), "2048m");
    assert_eq!(s.trimmed("ONEUPTIME_MEMORY_SIZED_FOR"), "8100000000");
    assert!(
        ran.said
            .contains("Sized the memory limits to the 8.1 GB Docker has"),
        "{}",
        ran.said
    );

    // Growing server to 16 GB empties the auto-sized limits and legacy Node heaps.
    let mut with_heap = ran.config.clone();
    with_heap.push_str("APP_NODE_MAX_HEAP_MB=1920\n");
    fs::write(folder.path().join("config.env"), &with_heap)?;
    let resized = init_in(folder.path(), InitArgs::default(), &new_install(), &[]);
    assert_eq!(resized.code, 0, "{resized:?}");
    let s2 = Settings::parse(&resized.config);
    assert_eq!(s2.trimmed("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE"), "");
    assert_eq!(s2.trimmed("VALKEY_MAX_MEMORY"), "");
    assert_eq!(s2.trimmed("GLOBAL_PROBE_1_MEMORY_LIMIT"), "");
    assert_eq!(s2.trimmed("APP_NODE_MAX_HEAP_MB"), "");
    assert_eq!(s2.trimmed("ONEUPTIME_MEMORY_SIZED_FOR"), "");
    assert!(
        resized.said.contains("Emptied APP_NODE_MAX_HEAP_MB=1920"),
        "{}",
        resized.said
    );

    // Held-by probe synthetic setting prevents GLOBAL_PROBE_1_MEMORY_LIMIT from being set.
    let held = size_memory_budget(
        "GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=4\n",
        8_100_000_000,
        BudgetMode::Stock,
        None,
    );
    assert_eq!(held.held.len(), 1);
    assert_eq!(held.held[0].setting, "GLOBAL_PROBE_1_MEMORY_LIMIT");

    // Scale overlay sizes on 16+ GB servers using remainder for ClickHouse.
    let scale = size_memory_budget(
        "COMPOSE_FILE=docker-compose.yml:docker-compose.scale.yml\nCOMPOSE_PROFILES=worker,critical-worker,telemetry-writer\n",
        16_000_000_000,
        BudgetMode::Scale,
        Some("worker,critical-worker,telemetry-writer"),
    );
    let scale_settings = Settings::parse(&scale.contents);
    assert!(!scale_settings
        .trimmed("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE")
        .is_empty());
    assert_eq!(
        scale_settings.trimmed("GLOBAL_PROBE_1_MEMORY_LIMIT"),
        "2048m"
    );
    assert_eq!(scale_settings.trimmed("VALKEY_MAX_MEMORY"), "");
    Ok(())
}

#[test]
fn low_ram_profile_offer_during_preflight_writes_decision() -> TestResult {
    // Accepting writes ONEUPTIME_COMPOSE_OVERLAY=low-ram and SERVER_PRODUCTS=monitoring-and-status-pages
    // and skips stock memory budget sizing.
    let folder =
        configured("HOST=status.acme.org\nHTTP_PROTOCOL=http\nSERVER_PRODUCTS=everything\n")?;
    let answers = with(&[(
        "docker info",
        ok("27.1.1|4200000000|/var/lib/docker|host|[name=seccomp]\n"),
    )]);
    let hooks = InitHooks {
        interactive: true,
        ..InitHooks::default()
    };
    let yes = init_with_hooks(
        folder.path(),
        InitArgs::default(),
        &answers,
        &[],
        &hooks,
        "y\n",
    );
    assert_eq!(yes.code, 0, "{yes:?}");
    let s = Settings::parse(&yes.config);
    assert_eq!(s.trimmed("ONEUPTIME_COMPOSE_OVERLAY"), "low-ram");
    assert_eq!(s.trimmed("SERVER_PRODUCTS"), "monitoring-and-status-pages");
    assert_eq!(s.trimmed("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE"), "");
    assert!(
        yes.said.contains("Turned on the low-RAM profile"),
        "{}",
        yes.said
    );

    // Declining writes ONEUPTIME_COMPOSE_OVERLAY=none and sizes stock memory limits.
    let folder2 = configured("HOST=status.acme.org\nHTTP_PROTOCOL=http\n")?;
    let no = init_with_hooks(
        folder2.path(),
        InitArgs::default(),
        &answers,
        &[],
        &hooks,
        "n\n",
    );
    assert_eq!(no.code, 0, "{no:?}");
    let s2 = Settings::parse(&no.config);
    assert_eq!(s2.trimmed("ONEUPTIME_COMPOSE_OVERLAY"), "none");
    assert!(!s2.trimmed("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE").is_empty());
    assert!(no.said.contains("Kept the full stack"), "{}", no.said);
    Ok(())
}

#[test]
fn existing_postgres_volume_reads_pg_version_and_aligns_postgres_version() -> TestResult {
    let folder = configured("HOST=status.acme.org\nHTTP_PROTOCOL=http\nPOSTGRES_VERSION=17\n")?;
    let mut cfg = rendered();
    cfg["services"]["postgres"]["image"] = json!("postgres:17");
    let answers = with(&[
        ("docker compose config", ok(&cfg.to_string())),
        ("docker volume inspect", ok("[{}]")),
        ("docker compose ps --all --quiet postgres", ok("pg-cid\n")),
        (
            "docker inspect --format {{.Config.Image}}",
            ok("postgres:15\n"),
        ),
        ("docker run --rm --pull never", ok("15\n")),
    ]);
    let ran = init_in(folder.path(), InitArgs::default(), &answers, &[]);
    assert_eq!(ran.code, 0, "{ran:?}");
    assert_eq!(
        Settings::parse(&ran.config).trimmed("POSTGRES_VERSION"),
        "15"
    );
    assert!(
        ran.said.contains(
            "The oneuptime_postgres volume holds PostgreSQL 15's data, which PostgreSQL 17 (POSTGRES_VERSION in config.env) does not start on: config.env says POSTGRES_VERSION=15 now."
        ),
        "{}",
        ran.said
    );
    Ok(())
}

#[test]
fn preflight_checks_boot_disk_proxy_overlays_ports_tiers_tls_settings_and_dns() -> TestResult {
    // 1. Docker boot disabled + small disk with larger mounted disk + outbound proxy + overlays/overrides + ports + DNS.
    let folder = configured(
        "HOST=unresolvable.acme.invalid\nHTTP_PROTOCOL=http\nONEUPTIME_COMPOSE_OVERLAY=unknown-ov\nHTTP_PROXY=http://127.0.0.1:8888\nTRUSTED_PROXY_HOPS=not-a-number\nNODE_TLS_REJECT_UNAUTHORIZED=0\nNODE_EXTRA_CA_CERTS=/tmp/ca.pem\n",
    )?;
    fs::write(folder.path().join("compose.override.yml"), "services: {}\n")?;
    fs::write(
        folder.path().join("docker-compose.override.yml"),
        "services: {}\n",
    )?;
    let mut cfg = rendered();
    cfg["services"]["ingress"] = json!({
        "ports": [{"published": 80, "target": 7849, "host_ip": ""}]
    });
    let answers = with(&[
        ("docker compose config", ok(&cfg.to_string())),
        (
            "docker info --format {{.HTTPProxy}}|{{.HTTPSProxy}}",
            ok("|\n"),
        ),
        (
            "systemctl show docker.service",
            ok("ActiveState=active\nUnitFileState=disabled\n"),
        ),
        (
            "df -Pk -- /var/lib/docker",
            ok("Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 50000000 20000000 30000000 40% /\n"),
        ),
        (
            "df -Pkl",
            ok("Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 50000000 20000000 30000000 40% /\n/dev/nvme1n1 400000000 10000000 390000000 3% /mnt/data\n"),
        ),
        ("docker compose ps --format json", ok("")),
        ("docker ps --filter publish=80", ok("other-nginx\n")),
    ]);
    let port_busy = |_host: &str, port: u16| Some(port == 80);
    let dns_missing = |_host: &str| DnsLookup::NotFound;
    let hooks = InitHooks {
        interactive: false,
        host: Some(HostInfo {
            platform: "linux".into(),
            hostname: "host".into(),
            systemd: true,
        }),
        is_port_in_use: Some(&port_busy),
        lookup_host: Some(&dns_missing),
        suggested_address: None,
        now: Utc::now(),
    };
    let ran = init_with_hooks(
        folder.path(),
        InitArgs::default(),
        &answers,
        &[("https_proxy", "http://user:pass@proxy.corp:3128")],
        &hooks,
        "",
    );
    assert_eq!(ran.code, 1, "{ran:?}");
    assert!(
        ran.said.contains("Docker does not start at boot"),
        "{}",
        ran.said
    );
    assert!(ran.said.contains("/mnt/data has"), "{}", ran.said);
    assert!(
        ran.said.contains("this server's loopback address"),
        "{}",
        ran.said
    );
    assert!(
        ran.said.contains("the Docker daemon has none"),
        "{}",
        ran.said
    );
    assert!(
        !ran.said.contains("user:pass"),
        "must not leak proxy credentials: {}",
        ran.said
    );
    assert!(
        ran.said.contains("ONEUPTIME_COMPOSE_OVERLAY=unknown-ov"),
        "{}",
        ran.said
    );
    assert!(
        ran.said
            .contains("docker-compose.override.yml is in this folder"),
        "{}",
        ran.said
    );
    assert!(
        ran.said
            .contains("Port 80 is already in use by the container other-nginx"),
        "{}",
        ran.said
    );
    assert!(
        ran.said.contains("NODE_TLS_REJECT_UNAUTHORIZED=0"),
        "{}",
        ran.said
    );
    assert!(
        ran.said.contains("NODE_EXTRA_CA_CERTS=/tmp/ca.pem"),
        "{}",
        ran.said
    );
    assert!(
        ran.said.contains("TRUSTED_PROXY_HOPS=not-a-number"),
        "{}",
        ran.said
    );
    assert!(
        ran.said
            .contains("unresolvable.acme.invalid does not resolve yet"),
        "{}",
        ran.said
    );

    // 2. Trusted CA & Own Certificate checks using generated PEM certificates.
    let cert_folder = configured(
        "HOST=status.acme.org\nHTTP_PROTOCOL=https\nPROVISION_SSL=false\nTRUSTED_CA_CERTIFICATES_FILE=./certs/ca.pem\nSSL_CERTIFICATE_FILE=./certs/host.crt\nSSL_CERTIFICATE_KEY_FILE=./certs/host.key\n",
    )?;
    fs::create_dir_all(cert_folder.path().join("certs"))?;
    let mut params = CertificateParams::new(vec!["status.acme.org".to_string()])?;
    params
        .distinguished_name
        .push(DnType::CommonName, "status.acme.org");
    params.not_before = (SystemTime::now() - StdDuration::from_secs(86_400)).into();
    params.not_after = (SystemTime::now() + StdDuration::from_secs(60 * 86_400)).into();
    params.subject_alt_names = vec![SanType::DnsName("status.acme.org".try_into()?)];
    let key_pair = KeyPair::generate()?;
    let cert = params.self_signed(&key_pair)?;
    let ca_path = cert_folder.path().join("certs/ca.pem");
    let crt_path = cert_folder.path().join("certs/host.crt");
    let key_path = cert_folder.path().join("certs/host.key");
    fs::write(&ca_path, cert.pem())?;
    fs::set_permissions(&ca_path, fs::Permissions::from_mode(0o644))?;
    fs::write(&crt_path, cert.pem())?;
    fs::set_permissions(&crt_path, fs::Permissions::from_mode(0o644))?;
    fs::write(&key_path, key_pair.serialize_pem())?;
    fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600))?;

    let cert_ran = init_in(cert_folder.path(), InitArgs::default(), &new_install(), &[]);
    assert_eq!(cert_ran.code, 0, "{cert_ran:?}");
    assert!(
        cert_ran
            .said
            .contains("OneUptime trusts 1 certificate authority of your own"),
        "{}",
        cert_ran.said
    );
    assert!(
        cert_ran
            .said
            .contains("HOST (status.acme.org) is served with the certificate in ./certs/host.crt"),
        "{}",
        cert_ran.said
    );

    // 3. Unknown / typo setting names detected when config.example.env & docker-compose.base.yml exist.
    let names_folder = configured(
        "HOST=status.acme.org\nHTTP_PROTOCOL=http\nPROVISON_SSL=true\nONEUPTIME_UPDATE_TO=18.8.0\n",
    )?;
    fs::write(
        names_folder.path().join("config.example.env"),
        "HOST=localhost\nPROVISION_SSL=false\n",
    )?;
    fs::write(
        names_folder.path().join("docker-compose.base.yml"),
        "x-settings-by-name:\n  HOST:\n  PROVISION_SSL:\n",
    )?;
    let names_ran = init_in(
        names_folder.path(),
        InitArgs::default(),
        &new_install(),
        &[],
    );
    assert_eq!(names_ran.code, 0, "{names_ran:?}");
    assert!(
        names_ran.said.contains("Did you mean PROVISION_SSL?"),
        "{}",
        names_ran.said
    );
    assert!(
        names_ran
            .said
            .contains("ONEUPTIME_UPDATE_TO in config.env does nothing"),
        "{}",
        names_ran.said
    );

    // 4. ONEUPTIME_SKIP_PREFLIGHT=true skips all preflight checks.
    let skip_folder = configured("HOST=status.acme.org\nONEUPTIME_SKIP_PREFLIGHT=true\n")?;
    let skip_ran = init_in(
        skip_folder.path(),
        InitArgs::default(),
        &[("docker info", Finished::not_run("not-found"))],
        &[],
    );
    assert_eq!(skip_ran.code, 0, "{skip_ran:?}");
    assert!(
        skip_ran.said.contains("Not checking this server before OneUptime starts: ONEUPTIME_SKIP_PREFLIGHT is set in config.env."),
        "{}",
        skip_ran.said
    );
    Ok(())
}
