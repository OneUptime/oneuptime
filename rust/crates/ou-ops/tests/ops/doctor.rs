//! `oneuptime doctor`: npm run doctor's findings, output, report and exit codes.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use chrono::TimeZone;
use ou_ops::doctor::config_checks::{self, apply_safe_config_fixes, config_findings};
use ou_ops::doctor::finding::{report_id_of, summary_of, Finding, Level};
use ou_ops::doctor::server::{
    products_findings, server_findings, skipped_of, without_findings_said,
};
use ou_ops::doctor::{self, run, DoctorArgs, DoctorContext};
use ou_ops::files;
use ou_ops::http::Answer;
use ou_ops::runner::Finished;
use ou_ops::settings::Settings;
use serde_json::{json, Value};

use crate::common::{closed_port, placeholder, serve, FakeRunner, Terminal, TestResult};

const DAEMON_DOWN: &str = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn schema() -> Result<Value, Box<dyn std::error::Error>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../Scripts/Install/DoctorReport.schema.json");
    Ok(serde_json::from_str(&fs::read_to_string(path)?)?)
}

/// The keywords DoctorReport.schema.json uses, checked as JSON Schema draft 7 does.
fn validate(schema: &Value, root: &Value, value: &Value, at: &str, errors: &mut Vec<String>) {
    let Some(rules) = schema.as_object() else {
        errors.push(format!("{at}: schema is no object"));
        return;
    };
    for (keyword, rule) in rules {
        match keyword.as_str() {
            "description" | "title" | "$schema" | "$id" | "definitions" | "$comment"
            | "examples" => {}
            "$ref" => {
                let target = rule
                    .as_str()
                    .and_then(|path| path.strip_prefix("#/definitions/"))
                    .and_then(|name| root.get("definitions").and_then(|d| d.get(name)));
                match target {
                    Some(target) => validate(target, root, value, at, errors),
                    None => errors.push(format!("{at}: unknown $ref {rule}")),
                }
            }
            "type" => {
                let types: Vec<&str> = match rule {
                    Value::String(one) => vec![one.as_str()],
                    Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
                    _ => Vec::new(),
                };
                let is = |kind: &str| match kind {
                    "string" => value.is_string(),
                    "null" => value.is_null(),
                    "object" => value.is_object(),
                    "array" => value.is_array(),
                    "integer" => value.is_i64() || value.is_u64(),
                    "number" => value.is_number(),
                    "boolean" => value.is_boolean(),
                    _ => false,
                };
                if !types.iter().any(|kind| is(kind)) {
                    errors.push(format!("{at}: {value} is not {types:?}"));
                }
            }
            "enum" => {
                if !rule
                    .as_array()
                    .is_some_and(|options| options.contains(value))
                {
                    errors.push(format!("{at}: {value} is not one of {rule}"));
                }
            }
            "const" => {
                if rule != value {
                    errors.push(format!("{at}: {value} is not {rule}"));
                }
            }
            "required" => {
                for name in rule
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if value.get(name).is_none() {
                        errors.push(format!("{at}: {name} is missing"));
                    }
                }
            }
            "properties" => {
                for (name, property) in rule.as_object().into_iter().flatten() {
                    if let Some(inner) = value.get(name) {
                        validate(property, root, inner, &format!("{at}.{name}"), errors);
                    }
                }
            }
            "additionalProperties" => {
                let known = rules.get("properties").and_then(Value::as_object);
                if rule == &Value::Bool(false) {
                    for name in value
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(name, _)| name)
                    {
                        if !known.is_some_and(|known| known.contains_key(name)) {
                            errors.push(format!("{at}: {name} is not allowed"));
                        }
                    }
                }
            }
            "items" => {
                for (index, item) in value.as_array().into_iter().flatten().enumerate() {
                    validate(rule, root, item, &format!("{at}[{index}]"), errors);
                }
            }
            "pattern" => {
                let matched = rule
                    .as_str()
                    .and_then(|pattern| regex_automata::meta::Regex::new(pattern).ok())
                    .is_some_and(|regex| value.as_str().is_some_and(|text| regex.is_match(text)));
                if value.is_string() && !matched {
                    errors.push(format!("{at}: {value} does not match {rule}"));
                }
            }
            "minLength" => {
                let least = rule.as_u64().unwrap_or_default();
                if value
                    .as_str()
                    .is_some_and(|text| (text.chars().count() as u64) < least)
                {
                    errors.push(format!("{at}: {value} is shorter than {least}"));
                }
            }
            other => errors.push(format!("{at}: the test does not know the keyword {other}")),
        }
    }
}

fn schema_errors(report: &Value) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let schema = schema()?;
    let mut errors = Vec::new();
    validate(&schema, &schema, report, "report", &mut errors);
    Ok(errors)
}

struct Install {
    folder: tempfile::TempDir,
}

impl Install {
    fn with(config: &str) -> Result<Self, std::io::Error> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("config.env");
        fs::write(&path, config)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(Self { folder })
    }

    fn path(&self) -> &Path {
        self.folder.path()
    }

    fn config(&self) -> Result<String, std::io::Error> {
        fs::read_to_string(self.path().join("config.env"))
    }

    fn args(&self) -> DoctorArgs {
        DoctorArgs {
            folder: self.path().to_path_buf(),
            ..DoctorArgs::default()
        }
    }
}

struct Ran {
    code: i32,
    said: String,
    warned: String,
    runner: FakeRunner,
}

fn docker_down() -> FakeRunner {
    FakeRunner::new(&[(
        "docker info",
        Finished {
            status: Some(1),
            stderr: DAEMON_DOWN.to_string(),
            ..Finished::default()
        },
    )])
}

fn docker_up(df: &str) -> FakeRunner {
    FakeRunner::new(&[
        (
            "docker info",
            Finished::exited(0, "27.3.1|8000000000|/var/lib/docker|server|[]\n"),
        ),
        ("docker compose version", Finished::exited(0, "v2.29.7\n")),
        ("df -Pk -- /var/lib/docker", Finished::exited(0, df)),
    ])
}

async fn doctor_with(args: &DoctorArgs, runner: FakeRunner) -> Ran {
    let mut terminal = Terminal::default();
    let mut console = terminal.console();
    let mut counter = 0;
    let mut make_secret = || {
        counter += 1;
        format!("generated{counter}")
    };
    let mut context = DoctorContext {
        runner: &runner,
        now: chrono::Utc
            .with_ymd_and_hms(2026, 12, 12, 9, 30, 5)
            .single()
            .unwrap_or_default(),
        uid: files::current_uid(),
        make_secret: &mut make_secret,
    };
    assert!(format!("{context:?}").contains("DoctorContext"));
    let code = run(args, &mut console, &mut context).await;
    Ran {
        code,
        said: terminal.said(),
        warned: terminal.warned(),
        runner,
    }
}

#[tokio::test]
async fn it_reports_what_npm_run_doctor_reports_for_the_same_config() -> TestResult {
    let install = Install::with(&fs::read_to_string(fixture("doctor-node.config.env"))?)?;
    let node: Value =
        serde_json::from_str(&fs::read_to_string(fixture("doctor-node.report.json"))?)?;
    let ran = doctor_with(
        &DoctorArgs {
            json: true,
            ..install.args()
        },
        docker_down(),
    )
    .await;
    let report: Value = serde_json::from_str(&ran.said)?;
    assert_eq!(schema_errors(&report)?, Vec::<String>::new());
    assert_eq!(schema_errors(&node)?, Vec::<String>::new());
    let expected: Vec<&Value> = node["findings"].as_array().into_iter().flatten().collect();
    let found: Vec<&Value> = report["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    assert_eq!(found, expected);
    assert_eq!(report["summary"], node["summary"]);
    assert_eq!(
        (ran.code, &report["exitCode"], &node["exitCode"]),
        (1, &json!(1), &json!(1))
    );
    assert_eq!(
        (&report["tool"], &report["target"]["host"]),
        (&node["tool"], &node["target"]["host"])
    );
    assert_eq!(report["toolVersion"], json!(env!("CARGO_PKG_VERSION")));
    assert_eq!(report["checkedAt"], json!("2026-12-12T09:30:05.000Z"));
    assert_eq!(ran.runner.shown(), ["docker info --format {{.ServerVersion}}|{{.MemTotal}}|{{.DockerRootDir}}|{{.Name}}|{{.SecurityOptions}}"]);
    let human = doctor_with(&install.args(), docker_down()).await;
    assert!(human.said.starts_with("Checking this OneUptime:\n  \u{2717} ONEUPTIME_SECRET, REGISTER_PROBE_KEY, CLICKHOUSE_PASSWORD in config.env are still"), "{}", human.said);
    assert!(human
        .said
        .contains("  \u{2717} Docker is installed but not running."));
    assert!(human.said.ends_with("\n\n4 things to fix, and 8 worth a look.\nThe Docker Compose guide has more: https://oneuptime.com/docs/installation/docker-compose#troubleshooting\n"));
    let quiet = doctor_with(
        &DoctorArgs {
            quiet: true,
            ..install.args()
        },
        docker_down(),
    )
    .await;
    assert!(quiet
        .said
        .starts_with("What needs attention on this server:\n"));
    assert!(quiet
        .said
        .ends_with("\n\n4 things to fix, and 8 worth a look.\n"));
    let after_start = doctor_with(
        &DoctorArgs {
            after_start: true,
            ..install.args()
        },
        docker_down(),
    )
    .await;
    assert_eq!(after_start.code, 0);
    assert!(after_start
        .said
        .starts_with("What needs attention on this server:\n"));
    assert!(after_start
        .said
        .ends_with("Run npm run doctor at any time to check again.\n"));
    assert!(after_start.runner.shown().is_empty());
    Ok(())
}

#[tokio::test]
async fn it_stops_at_the_start_as_node_does() -> TestResult {
    let empty = tempfile::tempdir()?;
    let args = DoctorArgs {
        folder: empty.path().to_path_buf(),
        ..DoctorArgs::default()
    };
    let missing = doctor_with(&args, FakeRunner::default()).await;
    assert_eq!(missing.code, 1);
    assert_eq!(missing.said, "  \u{2717} config.env is missing, so this folder holds no OneUptime to check.\n      Fix: Run npm run doctor in the oneuptime folder that npm start ran in.\n");
    let after = doctor_with(
        &DoctorArgs {
            after_start: true,
            ..args.clone()
        },
        FakeRunner::default(),
    )
    .await;
    assert_eq!(after.code, 0);
    let both = doctor_with(
        &DoctorArgs {
            fix: true,
            json: true,
            ..args.clone()
        },
        FakeRunner::default(),
    )
    .await;
    let report: Value = serde_json::from_str(&both.said)?;
    assert_eq!(
        (both.code, &report["findings"][0]["id"]),
        (2, &json!("doctor-option-invalid"))
    );
    assert!(report["findings"][0]["title"]
        .as_str()
        .is_some_and(|t| t.ends_with("does not run with --json.")));
    assert_eq!(schema_errors(&report)?, Vec::<String>::new());
    let quiet = doctor_with(
        &DoctorArgs {
            fix: true,
            quiet: true,
            ..args.clone()
        },
        FakeRunner::default(),
    )
    .await;
    assert!(quiet.said.contains("does not run with --quiet."));
    fs::create_dir(empty.path().join("config.env"))?;
    let failed = doctor_with(&args, FakeRunner::default()).await;
    assert_eq!(failed.code, 2);
    assert!(failed.warned.starts_with("The doctor could not finish ("));
    let failed_json = doctor_with(
        &DoctorArgs {
            json: true,
            ..args.clone()
        },
        FakeRunner::default(),
    )
    .await;
    let report: Value = serde_json::from_str(&failed_json.said)?;
    assert_eq!(
        (&report["findings"][0]["id"], &report["exitCode"]),
        (&json!("doctor-failed"), &json!(2))
    );
    assert_eq!(schema_errors(&report)?, Vec::<String>::new());
    let failed_after = doctor_with(
        &DoctorArgs {
            after_start: true,
            ..args.clone()
        },
        FakeRunner::default(),
    )
    .await;
    assert_eq!(failed_after.code, 0);
    if files::current_uid() != Some(0) {
        fs::remove_dir(empty.path().join("config.env"))?;
        let install = Install::with("HOST=x\n")?;
        fs::set_permissions(
            install.path().join("config.env"),
            fs::Permissions::from_mode(0o000),
        )?;
        let unreadable = doctor_with(&install.args(), FakeRunner::default()).await;
        assert_eq!(unreadable.code, 1);
        assert!(unreadable.said.contains("lets nobody read it."));
    }
    Ok(())
}

#[tokio::test]
async fn fix_makes_the_safe_fixes_and_keeps_a_copy() -> TestResult {
    let p = placeholder();
    let port = closed_port().await?;
    let install = Install::with(&format!("HOST=status.mycompany.org\nONEUPTIME_SECRET={p}\nDATABASE_PASSWORD={p}\nREGISTER_PROBE_KEY={p}\nLETS_ENCRYPT_ACCOUNT_KEY={p}\nDATABASE_RESTORE_PASSWORD=$DATABASE_PASSWORD\nDASHBOARD_CNAME_RECORD=oneuptime.yourcompany.com\nONEUPTIME_HTTP_PORT=127.0.0.1:{port}\n"))?;
    fs::set_permissions(
        install.path().join("config.env"),
        fs::Permissions::from_mode(0o644),
    )?;
    let ran = doctor_with(
        &DoctorArgs {
            fix: true,
            ..install.args()
        },
        docker_down(),
    )
    .await;
    assert!(ran
        .said
        .starts_with("  \u{2713} Fixed: Made config.env private: only "));
    assert!(ran
        .said
        .contains("  \u{2713} Fixed: Generated values for REGISTER_PROBE_KEY in config.env.\n"));
    assert!(ran.said.contains(
        "  \u{2713} Fixed: Cleared the placeholder in LETS_ENCRYPT_ACCOUNT_KEY in config.env:"
    ));
    assert!(ran.said.contains("  \u{2713} Fixed: Cleared unexpanded ${DATABASE_PASSWORD} in DATABASE_RESTORE_PASSWORD so backup.sh and restore.sh inherit DATABASE_PASSWORD.\n"));
    assert!(ran.said.contains("  \u{2713} Fixed: Updated DASHBOARD_CNAME_RECORD from oneuptime.yourcompany.com to status.mycompany.org.\n"));
    assert!(ran.said.contains("  \u{2022} Kept config.env as it was in config.env.bak-20261212-093005: copy it back to undo this.\n"));
    let config = install.config()?;
    assert!(
        config.contains(&format!("ONEUPTIME_SECRET={p}\nDATABASE_PASSWORD")),
        "{config}"
    );
    assert!(config.contains(&format!("ONEUPTIME_SECRET={p}\nDATABASE_PASSWORD={p}\nREGISTER_PROBE_KEY=generated2\nLETS_ENCRYPT_ACCOUNT_KEY=\nDATABASE_RESTORE_PASSWORD=\nDASHBOARD_CNAME_RECORD=status.mycompany.org\n")), "{config}");
    assert!(fs::metadata(install.path().join("config.env.bak-20261212-093005"))?.is_file());
    let again = doctor_with(
        &DoctorArgs {
            fix: true,
            ..install.args()
        },
        docker_down(),
    )
    .await;
    assert!(again
        .said
        .starts_with("  \u{2713} No safe automatic fixes were needed in config.env.\n"));
    if files::current_uid() != Some(0) {
        fs::write(
            install.path().join("config.env"),
            format!("REGISTER_PROBE_KEY={p}\n"),
        )?;
        fs::set_permissions(install.path(), fs::Permissions::from_mode(0o500))?;
        let refused = doctor_with(
            &DoctorArgs {
                fix: true,
                ..install.args()
            },
            docker_down(),
        )
        .await;
        fs::set_permissions(install.path(), fs::Permissions::from_mode(0o700))?;
        assert!(refused.said.contains("  \u{2717} config.env could not be changed, so it is as it was: this user may not write it (EACCES).\n      Fix: Run npm run doctor -- --fix again as the user that owns config.env and its folder.\n"));
    }
    let not_private = files::make_private_with(
        &install.path().join("config.env"),
        files::current_uid(),
        &|_| Err(std::io::Error::other("no")),
    );
    assert_eq!(not_private, None);
    fs::set_permissions(
        install.path().join("config.env"),
        fs::Permissions::from_mode(0o644),
    )?;
    let failed = files::make_private_with(
        &install.path().join("config.env"),
        files::current_uid(),
        &|_| Err(std::io::Error::other("no")),
    );
    assert_eq!(
        failed.map(|made| made.line),
        Some("config.env could not be made private (no).".to_string())
    );
    let ignored = files::make_private_with(
        &install.path().join("config.env"),
        files::current_uid(),
        &|_| Ok(()),
    );
    assert!(ignored.is_some_and(|made| !made.changed && made.line.contains("keeps no permissions")));
    let shared = doctor_with(
        &DoctorArgs {
            fix: true,
            ..install.args()
        },
        docker_down(),
    )
    .await;
    assert!(shared
        .said
        .starts_with("  \u{2713} Fixed: Made config.env private"));
    Ok(())
}

#[tokio::test]
async fn it_checks_docker_and_its_disk() -> TestResult {
    let port = closed_port().await?;
    let install = Install::with(&format!("ONEUPTIME_HTTP_PORT={port}\n"))?;
    let low = "Filesystem 1024-blocks Used Available Capacity Mounted\n/dev/sda1 100000000 99000000 1000000 99% /\n";
    let ran = doctor_with(
        &DoctorArgs {
            all: true,
            ..install.args()
        },
        docker_up(low),
    )
    .await;
    assert!(ran.said.contains("  \u{2717} The disk at /var/lib/docker, where Docker keeps OneUptime's images and databases, is nearly full: 1024 MB free. The databases stop when it fills.\n"));
    assert!(ran
        .said
        .contains("  \u{2713} Docker 27.3.1 with Docker Compose 2.29.7.\n"));
    assert!(ran.said.contains(&format!("  \u{2717} OneUptime does not answer at http://localhost:{port} on this server (connection refused), so nobody can use it.\n")));
    let roomy = "Filesystem 1024-blocks Used Available Capacity Mounted\n/dev/sda1 100000000 1000000 99000000 1% /\n";
    assert!(!doctor_with(&install.args(), docker_up(roomy))
        .await
        .said
        .contains("nearly full"));
    let unreadable_df = doctor_with(&install.args(), docker_up("nonsense")).await;
    assert!(!unreadable_df.said.contains("nearly full"));
    let old = FakeRunner::new(&[
        (
            "docker info",
            Finished::exited(0, "19.03.1|1|/var/lib/docker|n|[]"),
        ),
        ("docker compose version", Finished::exited(0, "2.0.0")),
        ("df", Finished::exited(1, "")),
    ]);
    assert!(doctor_with(&install.args(), old).await.said.contains("  ! Docker 19.03.1 is older than OneUptime is tested with (20.10 and later). Update Docker if anything fails to start.\n"));
    let no_compose = FakeRunner::new(&[
        ("docker info", Finished::exited(0, "27.0.0|1||n|[]")),
        ("docker compose version", Finished::exited(1, "")),
    ]);
    let ran = doctor_with(&install.args(), no_compose).await;
    assert!(ran
        .said
        .contains("  \u{2717} Docker Compose v2 is missing:"));
    assert!(!ran
        .runner
        .shown()
        .iter()
        .any(|command| command.starts_with("df")));
    let unversioned = FakeRunner::new(&[
        ("docker info", Finished::exited(0, "dev|1||n|[]")),
        ("docker compose version", Finished::exited(0, "v2.30")),
    ]);
    assert!(doctor_with(
        &DoctorArgs {
            all: true,
            ..install.args()
        },
        unversioned
    )
    .await
    .said
    .contains("  \u{2713} Docker dev with Docker Compose 2.30.\n"));
    let finished = |stderr: &str, error: Option<&str>| Finished {
        status: Some(1),
        stderr: stderr.to_string(),
        error: error.map(str::to_string),
        ..Finished::default()
    };
    assert!(
        doctor::docker_unavailable_message(&finished("", Some("not-found")))
            .starts_with("Docker is not installed.")
    );
    assert!(doctor::docker_unavailable_message(&finished(
        "Got permission denied while trying",
        None
    ))
    .starts_with("Docker is installed, but your user cannot use it."));
    assert!(
        doctor::docker_unavailable_message(&finished("error during connect: x", None))
            .starts_with("Docker is installed but not running.")
    );
    assert_eq!(doctor::docker_unavailable_message(&finished("\n  odd failure \nmore", None)), "Docker did not answer (odd failure). Check that it runs with docker info, then run npm start again.");
    assert!(
        doctor::docker_unavailable_message(&finished("", Some("spawn failed")))
            .contains("(spawn failed)")
    );
    assert!(doctor::docker_unavailable_message(&finished("", None)).contains("(no answer)"));
    assert_eq!(
        doctor::in_container_fallback::disk_entry_of("a\nb 1 2 3 4"),
        None
    );
    assert_eq!(
        doctor::in_container_fallback::disk_entry_of("a\nfs x 2 3 4 /"),
        None
    );
    assert_eq!(
        doctor::in_container_fallback::disk_entry_of("a\nfs 1 2 y 4 /"),
        None
    );
    Ok(())
}

/// Docker that runs, the install's services as `docker compose config --services` lists
/// them, their containers as `docker compose ps --all --format json` prints them, and
/// `more` (each service's log, `docker inspect`, `docker compose config --format json`).
fn docker_with_services(
    services: &str,
    containers: &[Value],
    more: &[(&str, Finished)],
) -> FakeRunner {
    let listed: Vec<String> = containers.iter().map(Value::to_string).collect();
    let mut answers: Vec<(&str, Finished)> = more.to_vec();
    let listed = listed.join("\n");
    answers.extend([
        (
            "docker info",
            Finished::exited(0, "27.3.1|8000000000|/var/lib/docker|server|[]\n"),
        ),
        ("docker compose version", Finished::exited(0, "v2.29.7\n")),
        ("df -Pk -- /var/lib/docker", Finished::exited(0, ROOMY)),
        (
            "docker compose config --services",
            Finished::exited(0, services),
        ),
        (
            "docker compose ps --all --format json",
            Finished::exited(0, &listed),
        ),
    ]);
    FakeRunner::new(&answers)
}

fn finding_of<'a>(report: &'a Value, id: &str) -> Option<&'a Value> {
    report["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["id"] == id)
}

/// A service still starting while it waits for a datastore, and one failing
/// its health check while it applies a migration, are said so, from the
/// lines the server logs (#14924, `DatastoreWaitLine.js` and
/// `MigrationProgress.js`).
#[tokio::test]
async fn it_says_which_datastore_a_service_waits_for_and_which_migration_it_applies() -> TestResult
{
    let port = closed_port().await?;
    let install = Install::with(&format!("ONEUPTIME_HTTP_PORT={port}\n"))?;
    let app_log = "app-1  | 2026-12-17T10:00:00.000000Z  INFO ou_app: Starting OneUptime\napp-1  | 2026-12-17T10:00:01.000000Z  WARN ou_app::startup: Waiting for PostgreSQL at postgres:5432: authentication failed (28P01). Check DATABASE_USERNAME and DATABASE_PASSWORD in config.env (Helm: postgresql.auth.postgresPassword, or externalPostgres.username and externalPostgres.password or its existingSecret). Trying again in 20 s. operator_notice=true\n";
    let worker_log = "worker-1  | 2026-12-17T10:00:00.000000Z  WARN ou_app::startup: Waiting for PostgreSQL at postgres:5432: still starting. Trying again in 5 s.\nworker-1  | 2026-12-17T10:00:05.000000Z  INFO ou_db_pg::migration_progress: Applying schema migration AddFooIndex1809230000000 (3 of 12). operator_notice=true\nworker-1  | 2026-12-17T10:00:35.000000Z  INFO ou_db_pg::migration_progress: Still applying schema migration AddFooIndex1809230000000 (3 of 12), 30s so far. operator_notice=true\n";
    let services = "app\nworker\npostgres\n";
    let containers = [
        json!({"Service": "app", "Name": "oneuptime-app-1", "State": "running", "Health": "starting"}),
        json!({"Service": "worker", "Name": "oneuptime-worker-1", "State": "running", "Health": "unhealthy"}),
        json!({"Service": "postgres", "Name": "oneuptime-postgres-1", "State": "running", "Health": "healthy"}),
    ];
    let runner = docker_with_services(
        services,
        &containers,
        &[
            (
                "docker compose logs --no-color --tail 200 app",
                Finished::exited(0, app_log),
            ),
            (
                "docker compose logs --no-color --tail 200 worker",
                Finished::exited(0, worker_log),
            ),
            (
                "docker compose config --format json",
                Finished::exited(0, r#"{"services":{}}"#),
            ),
        ],
    );
    let ran = doctor_with(
        &DoctorArgs {
            json: true,
            ..install.args()
        },
        runner,
    )
    .await;
    let report: Value = serde_json::from_str(&ran.said)?;
    assert_eq!(schema_errors(&report)?, Vec::<String>::new());
    let waiting = finding_of(&report, "service-waiting-for-datastore")
        .ok_or("no service-waiting-for-datastore")?;
    assert_eq!(
        (&waiting["level"], &waiting["component"], &waiting["title"]),
        (
            &json!("warn"),
            &json!("app"),
            &json!("The app service is waiting for PostgreSQL at postgres:5432: authentication failed (28P01). Its last lines:")
        )
    );
    assert_eq!(
        waiting["fix"],
        "Check DATABASE_USERNAME and DATABASE_PASSWORD in config.env. Then run npm start. PostgreSQL's own log: npm run logs -- postgres."
    );
    let migrating = finding_of(&report, "service-migrating").ok_or("no service-migrating")?;
    assert_eq!(
        (&migrating["level"], &migrating["component"], &migrating["title"]),
        (
            &json!("warn"),
            &json!("worker"),
            &json!("The worker service is applying schema migration AddFooIndex1809230000000 (3 of 12), and answers once the migrations are done. Its last lines:")
        )
    );
    assert!(migrating["fix"].as_str().is_some_and(|fix| fix.starts_with(
        "Let it finish: stopping or restarting worker now rolls this migration back"
    )));
    // Neither is said as a service starting or failing its health check.
    assert!(finding_of(&report, "service-starting").is_none());
    assert!(finding_of(&report, "service-unhealthy").is_none());
    Ok(())
}

#[tokio::test]
async fn it_says_which_services_stopped_restart_or_fail_their_health_check() -> TestResult {
    let port = closed_port().await?;
    let install = Install::with(&format!(
        "ONEUPTIME_HTTP_PORT={port}\nGLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT=1162\n"
    ))?;
    let mut app_log = String::from("app-1  | Starting OneUptime\napp-1  | Error: connect ECONNREFUSED 10.0.0.5:5432\napp-1  |     at one (a.js:1)\napp-1  |     at two (a.js:2)\napp-1  |     at three (a.js:3)\napp-1  |     at four (a.js:4)\n");
    for second in 0..14 {
        app_log.push_str(&format!(
            "app-1  | {{\"time\":\"2026-12-12T09:29:{second:02}Z\",\"level\":\"info\",\"message\":\"still starting {second}\"}}\n"
        ));
    }
    let services = "app\nworker\nprobe-1\nprobe-2\nclickhouse\nredis\npostgres\ningress\nhome\notel-collector\n";
    let containers = [
        json!({"Service": "app", "Name": "oneuptime-app-1", "State": "restarting", "Health": ""}),
        json!({"Service": "worker", "Name": "oneuptime-worker-1", "State": "exited", "ExitCode": 1}),
        json!({"Service": "probe-1", "Name": "oneuptime-probe-1-1", "State": "restarting"}),
        json!({"Service": "probe-2", "Name": "oneuptime-probe-2-1", "State": "exited", "ExitCode": 137}),
        json!({"Service": "clickhouse", "Name": "oneuptime-clickhouse-1", "State": "running", "Health": "unhealthy"}),
        json!({"Service": "redis", "Name": "oneuptime-redis-1", "State": "running", "Health": "starting"}),
        json!({"Service": "postgres", "Name": "oneuptime-postgres-1", "State": "running", "Health": "healthy"}),
        json!({"Service": "ingress", "Name": "oneuptime-ingress-1", "State": "created"}),
    ];
    let depends_on = json!({"services": {
        "ingress": {"depends_on": {"app": {"condition": "service_healthy"}}},
        "home": {"depends_on": ["ingress"]},
        "otel-collector": {}
    }})
    .to_string();
    let runner = docker_with_services(
        services,
        &containers,
        &[
            ("docker compose logs --no-color --tail 200 app", Finished::exited(0, &app_log)),
            ("docker compose logs --no-color --tail 200 worker", Finished::exited(0, "worker-1  | ENCRYPTION_SECRET is not the key this database was encrypted with\nworker-1  | Worker stopped\n")),
            ("docker compose logs --no-color --tail 200 probe-1", Finished::exited(0, "probe-1-1  | 2026-12-12T09:29:00Z WARN ou_probe::snmp_trap: SNMP trap receiver could not bind UDP port bind_addr=0.0.0.0:1162 error=Address already in use (os error 98)\n")),
            ("docker compose logs --no-color --tail 200 probe-2", Finished::exited(0, "probe-2-1  | Killed\n")),
            ("docker compose logs --no-color --tail 200 clickhouse", Finished::exited(0, "clickhouse-1  | Code: 210. DB::Exception: Connection refused\n")),
            ("docker inspect --format {{.State.OOMKilled}} oneuptime-worker-1", Finished::exited(0, "false\n")),
            ("docker inspect --format {{.State.OOMKilled}} oneuptime-probe-1-1", Finished::exited(0, "false\n")),
            ("docker inspect --format {{.State.OOMKilled}} oneuptime-probe-2-1", Finished::exited(0, "true\n")),
            ("docker compose config --format json", Finished::exited(0, &depends_on)),
        ],
    );
    let ran = doctor_with(
        &DoctorArgs {
            json: true,
            ..install.args()
        },
        runner,
    )
    .await;
    let report: Value = serde_json::from_str(&ran.said)?;
    assert_eq!(schema_errors(&report)?, Vec::<String>::new());
    let ids: Vec<&str> = report["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["id"].as_str())
        .filter(|id| id.starts_with("service"))
        .collect();
    assert_eq!(
        ids,
        [
            "service-restarting",
            "service-stopped",
            "service-restarting",
            "service-oom-killed",
            "service-unhealthy",
            "service-starting",
            "service-no-container",
        ]
    );
    let app = finding_of(&report, "service-restarting").ok_or("no service-restarting")?;
    assert_eq!(
        (&app["level"], &app["component"]),
        (&json!("fix"), &json!("app"))
    );
    // The services that wait for the app are named in its finding, not as failures of their own.
    assert_eq!(app["title"], "The app service keeps restarting, so it never stays up. The ingress and home services wait for it, so they have not started. Its last lines:");
    assert_eq!(
        app["fix"],
        "Read the lines above. For more, run npm run logs -- app."
    );
    let details: Vec<&str> = app["details"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    // The line that says what failed and the two after it, then the last twelve, JSON lines
    // as the text format prints them.
    assert_eq!(
        &details[..5],
        [
            "Error: connect ECONNREFUSED 10.0.0.5:5432",
            "    at one (a.js:1)",
            "    at two (a.js:2)",
            "...",
            "2026-12-12T09:29:02Z info still starting 2",
        ]
    );
    assert_eq!(details.len(), 4 + 12);
    assert_eq!(
        details.last().copied(),
        Some("2026-12-12T09:29:13Z info still starting 13")
    );
    let worker = finding_of(&report, "service-stopped").ok_or("no service-stopped")?;
    assert_eq!(
        worker["title"],
        "The worker service stopped (exit code 1). Its last lines:"
    );
    assert_eq!(worker["fix"], "Read the lines above. For more, run npm run logs -- worker. Then run npm start to start it again.");
    assert_eq!(
        worker["details"],
        json!([
            "ENCRYPTION_SECRET is not the key this database was encrypted with",
            "Worker stopped"
        ])
    );
    let key = finding_of(&report, "encryption-secret-mismatch").ok_or("no wrong key")?;
    assert!(
        key["title"].as_str().is_some_and(|title| title.starts_with(
            "ENCRYPTION_SECRET in config.env is not the key this database was encrypted with, so worker stopped at start:"
        )),
        "{key}"
    );
    let probe = report["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["component"] == "probe-1")
        .ok_or("no probe-1 finding")?;
    assert_eq!(probe["fix"], "Read the lines above. For more, run npm run logs -- probe-1. Another program on this server holds port 1162, where probe-1's SNMP trap receiver listens: set GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_PORT in config.env to a free port above 1024, or GLOBAL_PROBE_1_SNMP_TRAP_RECEIVER_ENABLED=false to turn the SNMP trap receiver off, then run npm start.");
    let killed = finding_of(&report, "service-oom-killed").ok_or("no service-oom-killed")?;
    assert_eq!(
        killed["title"],
        "The probe-2 service was killed by the out-of-memory killer (OOMKilled). Its last lines:"
    );
    assert!(
        killed["fix"].as_str().is_some_and(
            |fix| fix.starts_with("Give Docker more RAM, or turn on the low-RAM profile")
        )
    );
    let unhealthy = finding_of(&report, "service-unhealthy").ok_or("no service-unhealthy")?;
    assert_eq!(
        unhealthy["title"],
        "The clickhouse service runs, but fails its health check. Its last lines:"
    );
    assert_eq!(
        unhealthy["details"],
        json!(["Code: 210. DB::Exception: Connection refused"])
    );
    let starting = finding_of(&report, "service-starting").ok_or("no service-starting")?;
    assert_eq!(
        (&starting["level"], &starting["title"], &starting["fix"]),
        (
            &json!("warn"),
            &json!("The redis service is still starting."),
            &json!("Wait a minute, then run npm run doctor again.")
        )
    );
    let missing = finding_of(&report, "service-no-container").ok_or("no service-no-container")?;
    assert_eq!(
        (&missing["component"], &missing["title"]),
        (
            &json!("otel-collector"),
            &json!("The otel-collector service is not running: it has no container.")
        )
    );
    assert!(finding_of(&report, "services-running").is_none());
    assert_eq!(ran.code, 1);
    // Each command it runs gives up after 30 seconds, as Doctor.js's do.
    assert!(ran
        .runner
        .seen
        .borrow()
        .iter()
        .all(|command| command.timeout == Some(Duration::from_secs(30))));
    // Compose runs as npm start runs it: in the install's folder.
    assert!(ran
        .runner
        .seen
        .borrow()
        .iter()
        .filter(|command| command.shown().starts_with("docker compose"))
        .all(|command| command.cwd.as_deref() == Some(install.path())));
    // Each log read once: those of the services in trouble, and redis's, still starting,
    // for a datastore it waits for or a migration it applies (#14924).
    assert_eq!(
        ran.runner
            .shown()
            .iter()
            .filter(|command| command.starts_with("docker compose logs"))
            .count(),
        6
    );

    // As a person reads it.
    let runner = docker_with_services(
        services,
        &containers,
        &[(
            "docker compose logs --no-color --tail 200 worker",
            Finished::exited(0, "worker-1  | Worker stopped\n"),
        )],
    );
    let human = doctor_with(&install.args(), runner).await;
    assert!(human.said.contains("  \u{2717} The worker service stopped (exit code 1). Its last lines:\n        Worker stopped\n"), "{}", human.said);
    Ok(())
}

#[tokio::test]
async fn it_says_every_service_runs_when_each_does() -> TestResult {
    let port = closed_port().await?;
    let install = Install::with(&format!("ONEUPTIME_HTTP_PORT={port}\n"))?;
    let running = [
        json!({"Service": "app", "Name": "oneuptime-app-1", "State": "running", "Health": "healthy"}),
        json!({"Service": "ingress", "Name": "oneuptime-ingress-1", "State": "running", "Health": ""}),
    ];
    // Compose 2.20 and earlier print one JSON array.
    let as_array = FakeRunner::new(&[
        (
            "docker info",
            Finished::exited(0, "27.3.1|8000000000|/var/lib/docker|server|[]\n"),
        ),
        ("docker compose version", Finished::exited(0, "v2.20.0\n")),
        ("df -Pk -- /var/lib/docker", Finished::exited(0, ROOMY)),
        (
            "docker compose config --services",
            Finished::exited(0, "app\ningress\n"),
        ),
        (
            "docker compose ps --all --format json",
            Finished::exited(0, &Value::Array(running.to_vec()).to_string()),
        ),
    ]);
    let ran = doctor_with(
        &DoctorArgs {
            all: true,
            ..install.args()
        },
        as_array,
    )
    .await;
    assert!(
        ran.said
            .contains("  \u{2713} Every service is running: app, ingress.\n"),
        "{}",
        ran.said
    );
    // Healthy running services do not trigger `docker compose logs`, though `container_run_findings`
    // inspects them for restarts/memory/images.
    assert!(!ran
        .runner
        .shown()
        .iter()
        .any(|command| command.starts_with("docker compose logs")));
    assert!(ran
        .runner
        .shown()
        .iter()
        .any(|command| command.starts_with("docker inspect")));

    // Nothing is said of the services when Compose cannot list them, as Doctor.js says nothing.
    let unlisted = docker_up(ROOMY);
    let ran = doctor_with(
        &DoctorArgs {
            json: true,
            all: true,
            ..install.args()
        },
        unlisted,
    )
    .await;
    let report: Value = serde_json::from_str(&ran.said)?;
    assert!(
        !report["findings"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|entry| entry["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("service"))),
        "{report}"
    );

    // The kernel killed it, said by Compose itself, with the low-RAM profile's advice.
    let low_ram = Install::with(&format!(
        "ONEUPTIME_HTTP_PORT={port}\nONEUPTIME_COMPOSE_OVERLAY=low-ram\n"
    ))?;
    let killed = docker_with_services(
        "app\n",
        &[
            json!({"Service": "app", "Name": "oneuptime-app-1", "State": "exited", "ExitCode": 137, "OOMKilled": true}),
        ],
        &[],
    );
    let ran = doctor_with(
        &DoctorArgs {
            json: true,
            ..low_ram.args()
        },
        killed,
    )
    .await;
    let report: Value = serde_json::from_str(&ran.said)?;
    let entry = finding_of(&report, "service-oom-killed").ok_or("no service-oom-killed")?;
    assert!(entry["fix"]
        .as_str()
        .is_some_and(|fix| fix.starts_with("Give Docker more RAM. The low-RAM profile is on")));
    // Its log could not be read: the finding stands without its lines.
    assert_eq!(entry["details"], json!([]));
    assert!(!ran
        .runner
        .shown()
        .iter()
        .any(|command| command.starts_with("docker inspect")));
    Ok(())
}

#[tokio::test]
async fn a_docker_that_does_not_answer_in_time_is_said_not_running() -> TestResult {
    let port = closed_port().await?;
    let install = Install::with(&format!("ONEUPTIME_HTTP_PORT={port}\n"))?;
    let hung = FakeRunner::new(&[(
        "docker info",
        Finished::timed_out("", "Got permission denied while trying"),
    )]);
    let ran = doctor_with(&install.args(), hung).await;
    assert!(
        ran.said
            .contains("  \u{2717} Docker is installed but not running."),
        "{}",
        ran.said
    );
    assert!(!ran
        .runner
        .shown()
        .iter()
        .any(|command| command.starts_with("docker compose")));
    Ok(())
}

fn ask_router(ready: StatusCode, ready_body: Value, doctor: Option<(StatusCode, Value)>) -> Router {
    let router = Router::new().route(
        "/status/ready",
        get(move || async move { (ready, axum::Json(ready_body)) }),
    );
    match doctor {
        Some((status, body)) => router.route(
            "/api/admin/health/doctor",
            post(move |headers: HeaderMap| async move {
                let key = headers
                    .get(ou_http_kit::cluster_key::CLUSTER_KEY_HEADER)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                let host = headers
                    .get("host")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                if key != "key%20one" || !host.starts_with("localhost:") {
                    return (
                        StatusCode::IM_A_TEAPOT,
                        axum::Json(json!({"key": key, "host": host})),
                    );
                }
                (status, axum::Json(body))
            }),
        ),
        None => router,
    }
}

async fn doctor_asking(
    router: Router,
    extra: &str,
    args: impl Fn(DoctorArgs) -> DoctorArgs,
) -> Result<(Ran, Install), Box<dyn std::error::Error>> {
    doctor_asking_with(router, extra, args, docker_down()).await
}

async fn doctor_asking_with(
    router: Router,
    extra: &str,
    args: impl Fn(DoctorArgs) -> DoctorArgs,
    runner: FakeRunner,
) -> Result<(Ran, Install), Box<dyn std::error::Error>> {
    let address = serve(router).await?;
    let install = Install::with(&format!("HOST=status.mycompany.org\nHTTP_PROTOCOL=https\nONEUPTIME_SECRET=key one\nONEUPTIME_HTTP_PORT=127.0.0.1:{}\n{extra}", address.port()))?;
    let ran = doctor_with(&args(install.args()), runner).await;
    Ok((ran, install))
}

const ROOMY: &str = "Filesystem 1024-blocks Used Available Capacity Mounted\n/dev/sda1 100000000 1000000 99000000 1% /\n";

#[tokio::test]
async fn it_says_everything_looks_right_when_it_does() -> TestResult {
    let healthy = || {
        ask_router(
            StatusCode::OK,
            json!({}),
            Some((
                StatusCode::OK,
                json!({"checked": ["queue-workers"], "version": {"current": "18.7.0"}, "products": {"switchedOff": [{"title": "A"}], "onCount": "9", "switchableCount": 10}}),
            )),
        )
    };
    let (ran, _i) = doctor_asking_with(healthy(), "", |a| a, docker_up(ROOMY)).await?;
    assert_eq!(ran.code, 0);
    assert_eq!(ran.said, "Checking this OneUptime:\n  \u{2022} Products: 9 of 10 on, set by SERVER_PRODUCTS in config.env. Switched off: A.\n\nEverything looks right.\n");
    let (all, _i) = doctor_asking_with(
        healthy(),
        "",
        |a| DoctorArgs { all: true, ..a },
        docker_up(ROOMY),
    )
    .await?;
    assert!(all.said.contains("  \u{2713} PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up.\n"));
    // A server that runs without Valkey is not said to have one that answers (#17580).
    let without = json!({"checked": ["queue-workers"], "valkey": {"configured": false}});
    let (without, _i) = doctor_asking_with(
        ask_router(StatusCode::OK, json!({}), Some((StatusCode::OK, without))),
        "",
        |a| DoctorArgs { all: true, ..a },
        docker_up(ROOMY),
    )
    .await?;
    assert!(without.said.contains("  \u{2713} PostgreSQL and ClickHouse answer, migrations are complete, the queues are moving and the server is set up.\n"));
    let (quiet, _i) = doctor_asking_with(
        healthy(),
        "",
        |a| DoctorArgs { quiet: true, ..a },
        docker_up(ROOMY),
    )
    .await?;
    assert_eq!((quiet.code, quiet.said.as_str()), (0, ""));
    let (shared, install) = doctor_asking_with(healthy(), "", |a| a, docker_up(ROOMY)).await?;
    assert_eq!(shared.code, 0);
    fs::set_permissions(
        install.path().join("config.env"),
        fs::Permissions::from_mode(0o644),
    )?;
    let warned = doctor_with(&install.args(), docker_up(ROOMY)).await;
    assert!(warned.said.contains("  ! Other users of this server can read config.env (mode 644), and it holds OneUptime's passwords and keys.\n"));
    let private = doctor_with(
        &DoctorArgs {
            fix: true,
            ..install.args()
        },
        docker_up(ROOMY),
    )
    .await;
    assert!(private
        .said
        .starts_with("  \u{2713} Fixed: Made config.env private"));
    assert!(!private.said.contains("No safe automatic fixes"));
    let gone = doctor_with(
        &DoctorArgs {
            folder: install.path().join("gone"),
            json: true,
            ..DoctorArgs::default()
        },
        FakeRunner::default(),
    )
    .await;
    let report: Value = serde_json::from_str(&gone.said)?;
    assert!(report["target"]["folder"]
        .as_str()
        .is_some_and(|folder| folder.ends_with("/gone")));
    Ok(())
}

#[tokio::test]
async fn it_says_what_the_server_says() -> TestResult {
    let answer = json!({
        "findings": [
            {"id": "setup-email", "level": "fix", "title": "Email", "sentence": "No SMTP.", "adminPath": "/admin/settings/email", "details": ["one ", " ", 3]},
            {"id": "setup-guide", "level": "warn", "sentence": "Read this.", "guidePath": "/docs/x"},
            {"id": "slow-queue", "level": "warn", "title": "Queues", "sentence": "Slow.", "fixSentence": "Scale it.", "guidePath": "/docs/queues"},
            {"id": "said-alone", "level": "warn", "sentence": "Alone.", "fixSentence": "Do it."},
            {"id": "linked", "level": "warn", "sentence": "Linked.", "guidePath": "/docs/linked"},
            {"id": "plain", "level": "info", "title": "Note", "sentence": "FYI.", "guidePath": "/docs/fyi"},
            {"id": "odd", "level": "other", "sentence": "x"},
            {"id": "silent", "level": "warn"},
            {"id": "unchecked-ignored", "level": "warn", "sentence": "Said as a finding."}
        ],
        "unchecked": [
            {"check": "smtp", "title": "SMTP", "sentence": "Could not run."},
            {"check": "dns", "sentence": "Could not run."},
            {"check": "ignored", "title": "Ignored", "sentence": "Said."},
            {"check": "empty"}
        ],
        "checked": ["a", "b"],
        "version": {"current": "18.7.0", "latest": "18.7.0"},
        "products": {"switchedOff": [{"title": "A"}, {"product": "b"}, {"title": "C"}, {"title": "D"}, {"title": "E"}, {"title": "F"}, {"title": "G"}], "onCount": 3, "switchableCount": 10, "source": "saved", "offByIngestion": [{"title": "Logs"}], "isTelemetryIngestionStopped": true, "shouldSuggestStoppingIngestion": true}
    });
    let (ran, _install) = doctor_asking(
        ask_router(StatusCode::OK, json!({}), Some((StatusCode::OK, answer))),
        "",
        |args| DoctorArgs { all: true, ..args },
    )
    .await?;
    let said = &ran.said;
    assert!(said.contains("  \u{2717} Email: No SMTP.\n        - one\n      Fix: Set it up at https://status.mycompany.org/admin/settings/email\n"), "{said}");
    assert!(said.contains("  ! Read this.\n      Fix: See https://oneuptime.com/docs/x\n"));
    assert!(said
        .contains("  ! Queues: Slow.\n      Fix: Scale it. https://oneuptime.com/docs/queues\n"));
    assert!(said.contains("  ! Alone.\n      Fix: Do it.\n"));
    assert!(said.contains("  ! Linked.\n      Fix: https://oneuptime.com/docs/linked\n"));
    assert!(said.contains("  \u{2022} Note: FYI.\n      Guide: https://oneuptime.com/docs/fyi\n"));
    assert!(said.contains("  \u{2022} SMTP, dns: Could not run.\n"));
    assert!(said.contains("  \u{2713} OneUptime 18.7.0, the latest release.\n"));
    assert!(said.contains("  \u{2022} Products: 3 of 10 on, set in the Admin Dashboard at https://status.mycompany.org/admin/settings/products. Switched off: A, b, C, D, E, F and 1 more.\n"));
    assert!(said.contains("  \u{2022} Telemetry ingestion is stopped (DISABLE_TELEMETRY_INGESTION=true), so Logs is off for every project.\n"));
    assert!(said.contains(
        "  \u{2022} Every telemetry product is switched off, but telemetry ingestion still runs."
    ));
    assert!(said.contains("  \u{2713} OneUptime answers at http://127.0.0.1:"));
    let (json_run, _install) = doctor_asking(ask_router(StatusCode::OK, json!({}), Some((StatusCode::OK, json!({"findings": [], "unchecked": [{"check": "smtp", "title": "SMTP", "sentence": "Could not run."}], "checked": ["queue-workers"], "version": {"current": "18.7.0"}})))), "", |args| DoctorArgs { json: true, ..args }).await?;
    let report: Value = serde_json::from_str(&json_run.said)?;
    assert_eq!(schema_errors(&report)?, Vec::<String>::new());
    assert_eq!(report["version"], json!("18.7.0"));
    assert_eq!(
        report["skipped"],
        json!([{"id": "smtp", "source": "server", "component": "SMTP", "title": "Could not run.", "fix": null}])
    );
    assert_eq!(report["summary"], json!("1 thing to fix."));
    assert!(!report["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|f| f["id"] == json!("server-checks-not-run")));
    let (after, _install) = doctor_asking(ask_router(StatusCode::OK, json!({}), Some((StatusCode::OK, json!({"findings": [], "unchecked": [{"check": "smtp", "sentence": "Could not run."}], "checked": ["queue-workers"]})))), "", |args| DoctorArgs { after_start: true, ..args }).await?;
    assert_eq!(after.said, "\u{2022} Nothing wrong found in 1 of the server's 2 checks; 1 could not run.\n  \u{2022} smtp: Could not run.\n");
    Ok(())
}

#[tokio::test]
async fn it_says_how_the_server_answered() -> TestResult {
    let (too_old, _i) = doctor_asking(
        ask_router(
            StatusCode::OK,
            json!({}),
            Some((StatusCode::NOT_FOUND, json!({}))),
        ),
        "",
        |a| a,
    )
    .await?;
    assert!(too_old
        .said
        .contains("  ! This version of OneUptime cannot tell the doctor"));
    let (refused, _i) = doctor_asking(
        ask_router(
            StatusCode::OK,
            json!({}),
            Some((StatusCode::UNAUTHORIZED, json!({}))),
        ),
        "",
        |a| a,
    )
    .await?;
    assert!(refused.said.contains("  ! OneUptime did not accept ONEUPTIME_SECRET from config.env, so it runs with another one"));
    let (refused_file, _i) = doctor_asking(
        ask_router(
            StatusCode::OK,
            json!({}),
            Some((StatusCode::BAD_REQUEST, json!({}))),
        ),
        "ONEUPTIME_SECRET_FILE=/run/key\n",
        |a| a,
    )
    .await?;
    assert!(refused_file.said.contains("OneUptime reads its key from /run/key, the file ONEUPTIME_SECRET_FILE in config.env names, which holds another."));
    let (unreadable, _i) = doctor_asking(
        ask_router(
            StatusCode::OK,
            json!({}),
            Some((StatusCode::INTERNAL_SERVER_ERROR, json!({}))),
        ),
        "",
        |a| a,
    )
    .await?;
    assert!(unreadable.said.contains("  ! OneUptime could not say how its databases, migrations, queues and setup are (HTTP 500).\n      Fix: Read the app's log with npm run logs -- app.\n"));
    let (healthy, _i) = doctor_asking(ask_router(StatusCode::OK, json!({}), Some((StatusCode::OK, json!({"version": {"current": "18.7.0", "isUpdateAvailable": true}, "products": {"switchedOff": [{"title": "A"}], "onCount": 9, "switchableCount": 10, "presetTitle": "Monitoring", "unknownNames": ["x", ""]}})))), "", |a| DoctorArgs { all: true, ..a }).await?;
    assert!(healthy.said.contains("  \u{2713} PostgreSQL, ClickHouse and Valkey answer, migrations are complete and the server is set up.\n"));
    assert!(healthy.said.contains(
        "  \u{2022} Whether a server takes jobs from the background queues could not be read"
    ));
    assert!(healthy.said.contains(
        "  \u{2022} Products: Monitoring (9 of 10 on), set by SERVER_PRODUCTS in config.env.\n"
    ));
    assert!(healthy.said.contains("  ! SERVER_PRODUCTS in config.env names what OneUptime does not know, so it left it out: x.\n"));
    assert!(!healthy.said.contains("OneUptime 18.7.0"));
    let (not_ready, _i) = doctor_asking(
        ask_router(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"message": " ", "error": "Postgres\n  is   down.."}),
            None,
        ),
        "",
        |a| a,
    )
    .await?;
    assert!(not_ready
        .said
        .contains(" on this server (HTTP 503: Postgres is down.), so nobody can use it.\n"));
    let long = "x".repeat(301);
    let (long_reason, _i) = doctor_asking(
        ask_router(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"message": long}),
            None,
        ),
        "",
        |a| a,
    )
    .await?;
    assert!(long_reason
        .said
        .contains(&format!("(HTTP 503: {}...)", "x".repeat(300))));
    let (no_reason, _i) = doctor_asking(
        ask_router(StatusCode::SERVICE_UNAVAILABLE, json!([1]), None),
        "",
        |a| a,
    )
    .await?;
    assert!(no_reason
        .said
        .contains("does not answer at http://127.0.0.1:"));
    let (placeholder_key, _i) = doctor_asking(
        ask_router(StatusCode::OK, json!({}), Some((StatusCode::OK, json!({})))),
        &format!("ONEUPTIME_SECRET={}\n", placeholder()),
        |a| a,
    )
    .await?;
    assert!(!placeholder_key.said.contains("PostgreSQL, ClickHouse"));
    Ok(())
}

#[tokio::test]
async fn it_says_when_the_server_does_not_answer() -> TestResult {
    let closing = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = closing.local_addr()?;
    tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((mut stream, _)) = closing.accept().await else {
                return;
            };
            let mut buffer = [0_u8; 4096];
            let read = tokio::io::AsyncReadExt::read(&mut stream, &mut buffer)
                .await
                .unwrap_or_default();
            if String::from_utf8_lossy(&buffer[..read]).starts_with("GET /status/ready") {
                let _ = tokio::io::AsyncWriteExt::write_all(
                    &mut stream,
                    b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                )
                .await;
            }
        }
    });
    let install = Install::with(&format!(
        "ONEUPTIME_SECRET=key one\nONEUPTIME_HTTP_PORT=127.0.0.1:{}\n",
        address.port()
    ))?;
    let ran = doctor_with(&install.args(), docker_down()).await;
    assert!(
        ran.said
            .contains("  \u{2717} OneUptime did not answer its own health check ("),
        "{}",
        ran.said
    );
    Ok(())
}

#[tokio::test]
async fn it_says_when_the_server_does_not_answer_in_time() -> TestResult {
    let router = ask_router(StatusCode::OK, json!({}), None).route(
        "/api/admin/health/doctor",
        post(|| async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            "late"
        }),
    );
    let (ran, _i) = doctor_asking(router, "", |a| a).await?;
    assert!(ran
        .said
        .contains("  \u{2717} OneUptime did not answer its own health check within 10 seconds"));
    Ok(())
}

#[test]
fn findings_print_and_sum_up_as_doctor_output_does() {
    let mut warn = Finding::warn("w", "W", "do");
    warn.details = vec!["d".to_string()];
    warn.guide = Some("g".to_string());
    assert_eq!(
        warn.lines(),
        ["  ! W", "        d", "      Fix: do", "      Guide: g"]
    );
    assert_eq!(
        summary_of(&[warn.clone()]),
        "Nothing to fix. 1 thing worth a look."
    );
    assert_eq!(
        summary_of(&[Finding::fix("f", "F", "x"), Finding::fix("g", "G", "x")]),
        "2 things to fix."
    );
    assert_eq!(
        summary_of(&[Finding::fix("f", "F", "x"), warn.clone(), warn]),
        "1 thing to fix, and 2 worth a look."
    );
    assert_eq!(
        summary_of(&[Finding::ok("o", "O")]),
        "Everything looks right."
    );
    assert_eq!(
        Finding::new("", Level::Note, "N", Some(String::new())).id,
        None
    );
    assert_eq!(report_id_of("Already-Kebab"), "already-kebab");
    assert_eq!(report_id_of("  "), "unidentified");
    assert_eq!(report_id_of("ok-1"), "ok-1");
    assert_eq!(report_id_of("-a--b-"), "a-b");
}

#[test]
fn server_words_cover_every_answer() {
    assert_eq!(
        ou_ops::doctor::server::answer_of(Some(&Err("ETIMEDOUT".to_string()))),
        "no answer in time"
    );
    assert!(server_findings(None, None, "")[0]
        .message
        .contains("(no answer)"));
    for (code, words) in [
        ("ENOTFOUND", "the name does not resolve"),
        ("EAI_AGAIN", "the name does not resolve"),
        ("ECONNRESET", "the connection was closed"),
        ("EHOSTUNREACH", "the host cannot be reached"),
        ("EPROTO", "EPROTO"),
    ] {
        let said = server_findings(Some(&Err(code.to_string())), None, "");
        assert!(said[0].message.contains(&format!("({words})")), "{code}");
    }
    let no_json = Answer {
        status: 200,
        body: String::new(),
        json: None,
    };
    assert_eq!(
        server_findings(Some(&Ok(no_json.clone())), None, "")[0]
            .id
            .as_deref(),
        Some("server-answer-unreadable")
    );
    assert!(products_findings(Some(&json!("x")), None).is_empty());
    assert!(products_findings(None, None).is_empty());
    let saved = products_findings(
        Some(&json!({"switchedOff": [{"title": "A"}], "source": "saved", "unknownNames": ["x"]})),
        None,
    );
    assert_eq!(
        saved[0].message,
        "Products: undefined of undefined on, set in the Admin Dashboard. Switched off: A."
    );
    assert_eq!(saved.len(), 1);
    let many = products_findings(
        Some(
            &json!({"switchedOff": [], "unknownNames": ["x", "y"], "isTelemetryIngestionStopped": 1, "offByIngestion": [{"title": "A"}, {"title": "B"}], "shouldSuggestStoppingIngestion": "yes"}),
        ),
        None,
    );
    assert!(many[1].message.contains("so it left them out: x, y."));
    assert!(many[2].message.contains("so A and B are off"));
    assert_eq!(skipped_of(None), Vec::new());
    let covered = Finding {
        covers: vec!["shipped-cluster-key".to_string()],
        ..Finding::ok("x", "x")
    };
    let answer = Answer {
        status: 200,
        body: String::new(),
        json: Some(
            json!({"findings": [{"id": "shipped-cluster-key"}, {"id": "other"}, {"level": "warn"}]}),
        ),
    };
    let kept = without_findings_said(Some(Ok(answer)), std::slice::from_ref(&covered));
    assert_eq!(
        kept.and_then(Result::ok)
            .and_then(|a| a.json)
            .map(|j| j["findings"].as_array().map_or(0, Vec::len)),
        Some(2)
    );
    assert_eq!(
        without_findings_said(Some(Err("E".to_string())), std::slice::from_ref(&covered)),
        Some(Err("E".to_string()))
    );
    let no_list = Answer {
        status: 200,
        body: String::new(),
        json: Some(json!({"version": null})),
    };
    assert_eq!(
        without_findings_said(Some(Ok(no_list.clone())), &[covered]),
        Some(Ok(no_list))
    );
    let truthy = server_findings(
        Some(&Ok(Answer {
            status: 200,
            body: String::new(),
            json: Some(
                json!({"version": {"current": "1", "isUpdateAvailable": 0.0, "latest": null}, "checked": "no"}),
            ),
        })),
        None,
        "",
    );
    assert_eq!(
        truthy
            .iter()
            .map(|f| f.message.as_str())
            .collect::<Vec<_>>()[2],
        "OneUptime 1."
    );
    let flags = server_findings(
        Some(&Ok(Answer {
            status: 200,
            body: String::new(),
            json: Some(json!({"version": {"current": "1", "isUpdateAvailable": [], "latest": {}}})),
        })),
        None,
        "",
    );
    assert_eq!(flags.len(), 2);
    let numbers = server_findings(
        Some(&Ok(Answer {
            status: 200,
            body: String::new(),
            json: Some(
                json!({"version": {"current": "1", "isUpdateAvailable": false, "latest": true}}),
            ),
        })),
        None,
        "",
    );
    assert!(numbers[2].message.ends_with("the latest release."));
}

#[test]
fn config_findings_say_what_doctor_js_says() {
    let p = placeholder();
    let valkey = config_findings(&Settings::parse(&format!(
        "VALKEY_HOST=valkey\nVALKEY_PASSWORD={p}\n"
    )));
    assert!(
        valkey.iter().any(|finding| finding
            .message
            .starts_with("VALKEY_PASSWORD in config.env is still")),
        "{valkey:?}"
    );
    let settings = Settings::parse(&format!("PROVISION_SSL=true\nLETS_ENCRYPT_ACCOUNT_KEY=bm90IGEga2V5\nVALKEY_HOST=elsewhere\nVALKEY_PASSWORD={p}\nCLICKHOUSE_HOST=clickhouse\nCLICKHOUSE_PASSWORD={p}\nENCRYPTION_SECRET={p}\nHOST=localhost:8080\nHTTP_PROTOCOL=HTTPS\nPROBE_MONITORING_WORKERS=11\nPROBE_MONITOR_FETCH_LIMIT=x\nGLOBAL_PROBE_2_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS=5s\nGLOBAL_PROBE_X_MONITORING_WORKERS=1\nDATABASE_BACKUP_PASSWORD={p}\nDATABASE_RESTORE_PASSWORD=$DATABASE_PASSWORD\nSTATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com\n"));
    let findings = config_findings(&settings);
    let ids: Vec<&str> = findings.iter().filter_map(|f| f.id.as_deref()).collect();
    assert_eq!(
        ids,
        [
            "http-protocol-invalid",
            "host-loopback",
            "provision-ssl-without-domain",
            "lets-encrypt-account-key-invalid",
            "lets-encrypt-email-missing",
            "secrets-placeholder",
            "shipped-encryption-secret",
            "backup-password-placeholder",
            "https-with-loopback-host",
            "setting-not-an-integer"
        ]
    );
    assert!(findings[5].covers.is_empty());
    assert!(findings[7]
        .message
        .starts_with("DATABASE_BACKUP_PASSWORD and DATABASE_RESTORE_PASSWORD in config.env hold"));
    assert!(findings[9].message.contains("settings in config.env: PROBE_MONITOR_FETCH_LIMIT=x, GLOBAL_PROBE_2_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS=5s."));
    let fine = Settings::parse("PROVISION_SSL=true\nHTTP_PROTOCOL=https\nLETS_ENCRYPT_ACCOUNT_KEY_FILE=/k\nLETS_ENCRYPT_ACCOUNT_KEY=bad\nLETS_ENCRYPT_NOTIFICATION_EMAIL=ops@mycompany.org\nHOST=status.mycompany.org\nDATABASE_STATEMENT_TIMEOUT_MS=30000\nGLOBAL_PROBE_1_MONITORING_WORKERS=20\nGLOBAL_PROBE_1_MONITOR_FETCH_LIMIT=50\nSTATUS_PAGE_CNAME_RECORD=status.mycompany.org\n");
    assert!(
        config_findings(&fine).is_empty(),
        "{:?}",
        config_findings(&fine)
    );
    let single = config_findings(&Settings::parse("DATABASE_BACKUP_PASSWORD=${DATABASE_PASSWORD}\nHOST=x.org\nHTTP_PROTOCOL=https\nDASHBOARD_CNAME_RECORD=OneUptime.YourCompany.com\n"));
    assert!(single[0]
        .message
        .contains("DASHBOARD_CNAME_RECORD in config.env still points at"));
    assert!(single[1]
        .message
        .ends_with("holds an unexpanded or placeholder password."));
    assert!(config_checks::is_valid_lets_encrypt_email("a@b.co"));
    for bad in [
        "",
        "a@b",
        "a b@c.d",
        "@b.c",
        "a@.c",
        "a@b@c.d",
        "a@x.example.com",
        "a@x.invalid",
        "a@invalid",
    ] {
        assert!(!config_checks::is_valid_lets_encrypt_email(bad), "{bad}");
    }
    use base64::Engine as _;
    let pem = base64::engine::general_purpose::STANDARD
        .encode("-----BEGIN PRIVATE KEY-----\\nabc\\n-----END PRIVATE KEY-----");
    assert!(config_checks::is_valid_lets_encrypt_account_key(&pem));
    let rsa = base64::engine::general_purpose::STANDARD
        .encode("-----BEGIN RSA PRIVATE KEY-----\n-----END RSA PRIVATE KEY-----");
    assert!(config_checks::is_valid_lets_encrypt_account_key(&rsa));
    let lower = base64::engine::general_purpose::STANDARD
        .encode("-----BEGIN rsa PRIVATE KEY-----\n-----END rsa PRIVATE KEY-----");
    assert!(!config_checks::is_valid_lets_encrypt_account_key(&lower));
    assert!(!config_checks::is_valid_lets_encrypt_account_key("secret"));
    assert!(!config_checks::is_valid_lets_encrypt_account_key(
        "not base64!"
    ));
    assert_eq!(
        config_checks::split_host("[::1]:8080"),
        ("[::1]".to_string(), Some(8080))
    );
    assert_eq!(config_checks::split_host("::1"), ("::1".to_string(), None));
    assert_eq!(
        config_checks::split_host("[::1]"),
        ("[::1]".to_string(), None)
    );
    assert_eq!(config_checks::split_host(":80"), (":80".to_string(), None));
    assert!(
        config_checks::is_ip_address("10.0.0.5")
            && !config_checks::is_ip_address("1.2.3")
            && !config_checks::is_ip_address("a.b.c.d")
    );
    assert_eq!(config_checks::cname_target_of_host("LocalHost"), None);
    let all_generated = config_findings(&Settings::parse(&format!("HOST=status.mycompany.org\nHTTP_PROTOCOL=https\nONEUPTIME_SECRET={p}\nREGISTER_PROBE_KEY={p}\nDATABASE_PASSWORD={p}\nVALKEY_HOST=valkey\nVALKEY_PASSWORD={p}\nREDIS_PASSWORD={p}\n")));
    assert_eq!(
        all_generated[0].covers,
        [
            "shipped-probe-key",
            "shipped-cluster-key",
            "shipped-datastore-password"
        ]
    );
    assert!(all_generated[0].message.starts_with(
        "ONEUPTIME_SECRET, REGISTER_PROBE_KEY, VALKEY_PASSWORD, REDIS_PASSWORD in config.env are"
    ));
    assert_eq!(
        all_generated[1].id.as_deref(),
        Some("database-password-placeholder")
    );
    let one = config_findings(&Settings::parse(&format!(
        "HOST=status.mycompany.org\nHTTP_PROTOCOL=https\nGLOBAL_RUNNER_KEY={p}\n"
    )));
    assert!(one[0]
        .message
        .contains("GLOBAL_RUNNER_KEY in config.env is still"));
}

#[test]
fn safe_fixes_never_touch_what_they_must_not() {
    let p = placeholder();
    let mut make = || "new".to_string();
    let fixed = apply_safe_config_fixes(&format!("ONEUPTIME_SECRET={p}\r\nHOST=localhost\nDATABASE_BACKUP_PASSWORD=${{DATABASE_PASSWORD}}\nDATABASE_BACKUP_PASSWORD=$DATABASE_PASSWORD\nSTATUS_PAGE_CNAME_RECORD=\"oneuptime.yourcompany.com\"\n"), &mut make);
    assert_eq!(fixed.contents, format!("ONEUPTIME_SECRET={p}\r\nHOST=localhost\nDATABASE_BACKUP_PASSWORD=\nDATABASE_BACKUP_PASSWORD=\nSTATUS_PAGE_CNAME_RECORD=\"oneuptime.yourcompany.com\"\n"));
    assert_eq!(fixed.fixes.len(), 1);
    let pointed = config_checks::point_cname_records_at_host("HOST=a.org\nSTATUS_PAGE_CNAME_RECORD=x\nSTATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com\nDASHBOARD_CNAME_RECORD=' oneuptime.yourcompany.com '\r\nSTATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com");
    assert_eq!(pointed.0, "HOST=a.org\nSTATUS_PAGE_CNAME_RECORD=x\nSTATUS_PAGE_CNAME_RECORD=a.org\nDASHBOARD_CNAME_RECORD=a.org\r\nSTATUS_PAGE_CNAME_RECORD=a.org");
    assert_eq!(
        pointed.1,
        ["STATUS_PAGE_CNAME_RECORD", "DASHBOARD_CNAME_RECORD"]
    );
    let shifted = apply_safe_config_fixes(&format!("#\nONEUPTIME_SECRET={p}"), &mut make);
    assert_eq!(shifted.contents, format!("#\nONEUPTIME_SECRET={p}"));
}

#[tokio::test]
async fn an_answer_that_is_no_json_is_said_unreadable() -> TestResult {
    let router = Router::new()
        .route("/status/ready", get(|| async { "{}" }))
        .route("/api/admin/health/doctor", post(|| async { "not json" }));
    let (ran, _install) = doctor_asking(router, "", |a| a).await?;
    assert_eq!(ran.code, 1);
    assert!(ran.said.contains("  ! OneUptime could not say how its databases, migrations, queues and setup are (HTTP 200).\n"), "{}", ran.said);
    Ok(())
}

#[tokio::test]
async fn compose_env_file_differs_is_reported_only_when_dot_env_links_to_config_env() -> TestResult
{
    let raw = [
        "# ok",
        "// c-style comment",
        "A='it''s'",
        "B='unclosed",
        "C=a${b",
        "D=${A:?}",
        "E=val # comment",
        "F='safe $val # kept'",
        "stray-line",
    ]
    .join("\n");
    let found = config_checks::compose_env_file_findings(&raw);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id.as_deref(), Some("config-compose-env-differs"));
    assert_eq!(found[0].details.len(), 7);
    let details = found[0].details.join("\n");
    assert!(details.contains("line 2: starts with \"//\""));
    assert!(details.contains("line 3 (A):"));
    assert!(details.contains("line 4 (B): quote is not closed"));
    assert!(details.contains("line 5 (C):"));
    assert!(details.contains("line 6 (D):"));
    assert!(details.contains("line 7 (E):"));
    assert!(!details.contains("line 8 (F)"));
    assert!(details.contains("line 9: has no"));
    assert!(!details.contains("it''s"));

    // Clean template produces zero findings.
    let template_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../config.example.env");
    let template = std::fs::read_to_string(template_path)?;
    assert!(config_checks::compose_env_file_findings(&template).is_empty());

    // Live doctor run: only emitted when `.env` symlinks to `config.env`.
    let router = Router::new()
        .route("/status/ready", get(|| async { "{}" }))
        .route(
            "/api/admin/health/doctor",
            post(|| async { r#"{"findings":[]}"# }),
        );
    let (without_link, install) =
        doctor_asking(router, "// comment compose refuses\n", |a| a).await?;
    assert!(
        !without_link.said.contains("through the .env link"),
        "{}",
        without_link.said
    );

    std::os::unix::fs::symlink("config.env", install.path().join(".env"))?;
    let mut args = install.args();
    args.json = true;
    let ran = doctor_with(&args, docker_down()).await;
    assert!(
        ran.said.contains("\"config-compose-env-differs\""),
        "{}",
        ran.said
    );
    Ok(())
}
