//! Unit and integration tests for `doctor/container_runs.rs` (`ContainerRuns.js` & `DoctorFixes.js`).

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use chrono::{Duration, TimeZone, Utc};
use ou_ops::doctor::container_runs::{
    changed_settings_of, compose_file_args_of, container_run_findings,
    encryption_secret_mismatch_findings, events_of, fixes_of, image_findings, inspected_of,
    last_end_of, local_images_of, make_fixes, memory_findings, memory_fix_of, memory_percents_of,
    probe_url_findings, rendered_images_of, restart_findings, version_of_container, DockerEvent,
    DoctorFix, DoctorFixKind, FixContext, InspectedContainer, LastEnd, LocalImage,
    ENCRYPTION_SECRET_MISMATCH_LINE,
};
use ou_ops::doctor::finding::Level;
use ou_ops::runner::Finished;
use ou_ops::settings::{Environment, Settings};
use serde_json::json;

use crate::common::{FakeRunner, Terminal, TestResult};

fn sample_container(name: &str) -> InspectedContainer {
    InspectedContainer {
        name: name.to_string(),
        id: format!("id-{name}"),
        restart_count: 2,
        started_at: "2026-12-12T11:55:00Z".to_string(),
        oom_killed: false,
        exit_code: Some(1),
        memory_limit: 0,
        image: "oneuptime/app:release".to_string(),
        image_id: "sha256:111111111111222222222222".to_string(),
        version: "18.8.0".to_string(),
        revision: "abc123".to_string(),
    }
}

#[test]
fn parsers_handle_versions_inspected_events_stats_rendered_and_local_images() {
    // version_of_container: APP_VERSION env wins, OCI label fallback, missing -> empty
    assert_eq!(
        version_of_container(&json!({
            "Config": {
                "Env": ["FOO=bar", "APP_VERSION=v18.7.2"],
                "Labels": {"org.opencontainers.image.version": "18.6.0"}
            }
        })),
        "18.7.2"
    );
    assert_eq!(
        version_of_container(&json!({
            "Config": {
                "Env": ["APP_VERSION=not-a-semver"],
                "Labels": {"org.opencontainers.image.version": "18.6.1"}
            }
        })),
        "18.6.1"
    );
    assert_eq!(version_of_container(&json!({})), "");

    // inspected_of: empty, invalid JSON, missing/empty Name, numeric strings & floats
    assert!(inspected_of("").is_empty());
    assert!(inspected_of("not json").is_empty());
    let inspected = inspected_of(
        &json!([
            {"Name": ""},
            {"Id": "no-name"},
            {
                "Name": "/oneuptime-app-1",
                "Id": "abc123",
                "RestartCount": "3",
                "Image": "sha256:abcdef0123456789",
                "State": {
                    "StartedAt": "2026-12-12T11:00:00Z",
                    "OOMKilled": true,
                    "ExitCode": 137.0
                },
                "HostConfig": {"Memory": "1073741824"},
                "Config": {
                    "Image": "oneuptime/app:release",
                    "Env": ["APP_VERSION=18.8.0"],
                    "Labels": {"org.opencontainers.image.revision": "deadbeef"}
                }
            }
        ])
        .to_string(),
    );
    assert_eq!(inspected.len(), 1);
    assert_eq!(inspected[0].name, "oneuptime-app-1");
    assert_eq!(inspected[0].restart_count, 3);
    assert!(inspected[0].oom_killed);
    assert_eq!(inspected[0].exit_code, Some(137));
    assert_eq!(inspected[0].memory_limit, 1_073_741_824);
    assert_eq!(inspected[0].revision, "deadbeef");

    // events_of: timeNano vs time, status/id fallback, exitCode string & number, invalid lines ignored
    let events_raw = format!(
        "bad-json\n[]\n{}\n{}\n",
        json!({
            "Action": "die",
            "timeNano": 1_700_000_000_000_000_000_i64,
            "Actor": {"ID": "cid-1", "Attributes": {"name": "app", "exitCode": "137"}}
        }),
        json!({
            "status": "oom",
            "id": "cid-2",
            "time": 1_700_000_000_i64,
            "Actor": {"Attributes": {"name": "worker"}}
        })
    );
    let events = events_of(&events_raw);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].action, "die");
    assert_eq!(events[0].exit_code, Some(137));
    assert_eq!(events[0].time_ms, 1_700_000_000_000);
    assert_eq!(events[1].action, "oom");
    assert_eq!(events[1].id, "cid-2");
    assert_eq!(events[1].time_ms, 1_700_000_000_000);

    // memory_percents_of: valid, leading slash, invalid JSON, missing Name, invalid MemPerc
    let stats_raw = format!(
        "not json\n{}\n{}\n{}\n",
        json!({"Name": "", "MemPerc": "95%"}),
        json!({"Name": "/oneuptime-app-1", "MemPerc": "92.4%"}),
        json!({"Name": "oneuptime-db-1", "MemPerc": "N/A"})
    );
    let percents = memory_percents_of(&stats_raw);
    assert_eq!(percents.len(), 1);
    assert_eq!(percents.get("oneuptime-app-1"), Some(&92.4));

    // rendered_images_of & local_images_of
    assert!(rendered_images_of("invalid").is_empty());
    let rendered = rendered_images_of(
        &json!({
            "services": {
                "app": {"image": "oneuptime/app:release"},
                "empty": {"image": ""}
            }
        })
        .to_string(),
    );
    assert_eq!(
        rendered.get("app").map(String::as_str),
        Some("oneuptime/app:release")
    );
    assert!(!rendered.contains_key("empty"));

    assert!(local_images_of("").is_empty());
    assert!(local_images_of("invalid").is_empty());
    let local = local_images_of(
        &json!([
            {"Id": ""},
            {
                "Id": "sha256:aaaa",
                "RepoTags": ["oneuptime/app:release"],
                "Config": {"Env": ["APP_VERSION=18.9.0"]}
            }
        ])
        .to_string(),
    );
    assert_eq!(local.len(), 1);
    assert_eq!(local[0].release, "18.9.0");
}

#[test]
fn last_end_memory_fix_restart_and_memory_findings_cover_all_branches() {
    let now = Utc
        .with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
        .single()
        .unwrap_or_default();
    let started_ms = (now - Duration::minutes(5)).timestamp_millis();

    // last_end_of: no die event, die by id + oom within window, die by name without oom
    let mut c = sample_container("oneuptime-app-1");
    c.oom_killed = true;
    assert_eq!(
        last_end_of(&c, &[], started_ms),
        LastEnd {
            exit_code: None,
            killed_for_memory: true
        }
    );
    c.oom_killed = false;
    let events = vec![
        DockerEvent {
            action: "oom".to_string(),
            id: c.id.clone(),
            name: String::new(),
            exit_code: None,
            time_ms: started_ms - 10_000,
        },
        DockerEvent {
            action: "die".to_string(),
            id: String::new(),
            name: c.name.clone(),
            exit_code: Some(137),
            time_ms: started_ms - 5_000,
        },
    ];
    assert_eq!(
        last_end_of(&c, &events, started_ms),
        LastEnd {
            exit_code: Some(137),
            killed_for_memory: true
        }
    );

    // memory_fix_of across all branches (probe-1, low-ram with COMPOSE_FILE vs overlay, mem_limit, unlimited services)
    let settings_compose =
        Settings::parse("COMPOSE_FILE=docker-compose.yml:docker-compose.low-ram.yml\n");
    let settings_plain = Settings::parse("");
    let mut limited = sample_container("oneuptime-probe-1");
    limited.memory_limit = 2 * 1024 * 1024 * 1024; // exact 2 GiB
    assert!(
        memory_fix_of("probe-1", &limited, &settings_plain, None, None)
            .contains("2 GiB: raise GLOBAL_PROBE_1_MEMORY_LIMIT")
    );

    limited.memory_limit = 1_610_612_736; // 1.5 GiB
    assert!(
        memory_fix_of(
            "app",
            &limited,
            &settings_compose,
            Some("docker-compose.yml:docker-compose.low-ram.yml"),
            None,
        )
        .contains("1.5 GiB")
            && memory_fix_of(
                "app",
                &limited,
                &settings_compose,
                Some("docker-compose.yml:docker-compose.low-ram.yml"),
                None,
            )
            .contains("take docker-compose.low-ram.yml out of COMPOSE_FILE")
    );

    limited.memory_limit = 512 * 1024 * 1024; // 512 MiB
    assert!(
        memory_fix_of(
            "postgres",
            &limited,
            &settings_plain,
            Some("docker-compose.yml;docker-compose.low-ram.yml"),
            Some(";"),
        )
        .contains("512 MiB")
            && memory_fix_of(
                "postgres",
                &limited,
                &settings_plain,
                Some("docker-compose.yml;docker-compose.low-ram.yml"),
                Some(";"),
            )
            .contains("COMPOSE_OVERLAY=none")
    );

    assert!(
        memory_fix_of("custom-svc", &limited, &settings_plain, None, None)
            .contains("raise its mem_limit")
    );

    let unlimited = sample_container("oneuptime-clickhouse-1");
    assert!(
        memory_fix_of("clickhouse", &unlimited, &settings_plain, None, None)
            .contains("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE")
    );
    assert!(
        memory_fix_of("valkey", &unlimited, &settings_plain, None, None)
            .contains("VALKEY_MAX_MEMORY")
    );
    assert!(
        memory_fix_of("postgres", &unlimited, &settings_plain, None, None)
            .contains("POSTGRES_SHARED_BUFFERS")
    );
    let app_unlim_off = memory_fix_of("app", &unlimited, &settings_plain, None, None);
    assert!(app_unlim_off.contains("turn on the low-RAM profile"));
    let app_unlim_on = memory_fix_of(
        "app",
        &unlimited,
        &settings_plain,
        Some("docker-compose.yml:docker-compose.low-ram.yml"),
        None,
    );
    assert!(!app_unlim_on.contains("turn on the low-RAM profile"));

    // restart_findings across time formats (<1m, 1m, 5m, 1h, 3h), OOM, exit code, no exit code, skipped cases
    let services: Vec<String> = [
        "stopped",
        "no-inspect",
        "no-restart",
        "bad-ts",
        "old",
        "sec-ago",
        "one-min",
        "five-min",
        "one-hr",
        "three-hr",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    let containers = vec![
        json!({"Service": "stopped", "State": "exited", "Name": "stopped"}),
        json!({"Service": "no-inspect", "State": "running", "Name": "missing"}),
        json!({"Service": "no-restart", "State": "running", "Name": "no-restart"}),
        json!({"Service": "bad-ts", "State": "running", "Name": "bad-ts"}),
        json!({"Service": "old", "State": "running", "Name": "old"}),
        json!({"Service": "sec-ago", "State": "running", "Name": "sec-ago"}),
        json!({"Service": "one-min", "State": "running", "Name": "one-min"}),
        json!({"Service": "five-min", "State": "running", "Name": "five-min"}),
        json!({"Service": "one-hr", "State": "running", "Name": "one-hr"}),
        json!({"Service": "three-hr", "State": "running", "Name": "three-hr"}),
    ];
    let make_c = |name: &str, restarts: u64, started: String, oom: bool| InspectedContainer {
        restart_count: restarts,
        started_at: started,
        oom_killed: oom,
        ..sample_container(name)
    };
    let inspected = vec![
        make_c(
            "no-restart",
            0,
            (now - Duration::minutes(1)).to_rfc3339(),
            false,
        ),
        make_c("bad-ts", 1, "not-a-timestamp".to_string(), false),
        make_c("old", 1, (now - Duration::hours(30)).to_rfc3339(), false),
        make_c(
            "sec-ago",
            1,
            (now - Duration::seconds(20)).to_rfc3339(),
            true,
        ),
        make_c(
            "one-min",
            2,
            (now - Duration::minutes(1)).to_rfc3339(),
            false,
        ),
        make_c(
            "five-min",
            2,
            (now - Duration::minutes(5)).to_rfc3339(),
            false,
        ),
        make_c("one-hr", 1, (now - Duration::hours(1)).to_rfc3339(), false),
        make_c(
            "three-hr",
            3,
            (now - Duration::hours(3)).to_rfc3339(),
            false,
        ),
    ];
    let evs = vec![DockerEvent {
        action: "die".to_string(),
        id: "id-one-min".to_string(),
        name: "one-min".to_string(),
        exit_code: Some(42),
        time_ms: (now - Duration::minutes(1)).timestamp_millis() - 1_000,
    }];
    let mut lines_cb = |c: &InspectedContainer| {
        if c.name == "one-min" {
            vec!["  fatal error line".to_string()]
        } else {
            Vec::new()
        }
    };
    let r_findings = restart_findings(
        &services,
        &containers,
        &inspected,
        &evs,
        &mut lines_cb,
        &settings_plain,
        now,
        None,
        None,
    );
    assert_eq!(r_findings.len(), 5);
    assert!(
        r_findings[0].message.contains("1 time")
            && r_findings[0].message.contains("less than a minute")
            && r_findings[0].message.contains("exit code 137")
    );
    assert!(
        r_findings[1].message.contains("1 minute ago")
            && r_findings[1].message.contains("exit code 42")
            && r_findings[1]
                .message
                .contains("Its last lines before that:")
    );
    assert!(r_findings[2].message.contains("5 minutes ago"));
    assert!(r_findings[3].message.contains("1 hour ago"));
    assert!(r_findings[4].message.contains("3 hours ago"));

    // memory_findings: above 90% triggers, below 90% or unlimited ignored
    let mut percents = HashMap::new();
    percents.insert("one-min".to_string(), 95.6);
    percents.insert("five-min".to_string(), 80.0);
    let mut mem_inspected = inspected.clone();
    mem_inspected[4].memory_limit = 1024 * 1024 * 1024;
    mem_inspected[5].memory_limit = 1024 * 1024 * 1024;
    let m_findings = memory_findings(
        &services,
        &containers,
        &mem_inspected,
        &percents,
        &settings_plain,
        None,
        None,
    );
    assert_eq!(m_findings.len(), 1);
    assert!(m_findings[0]
        .message
        .contains("96% of its 1 GiB memory limit"));
}

#[test]
fn image_findings_covers_mixed_releases_stale_local_and_not_pulled() {
    let services = vec![
        "app".to_string(),
        "probe-1".to_string(),
        "ingress".to_string(),
        "postgres".to_string(),
        "stopped".to_string(),
    ];
    let containers = vec![
        json!({"Service": "app", "State": "running", "Name": "c-app"}),
        json!({"Service": "probe-1", "State": "running", "Name": "c-probe"}),
        json!({"Service": "ingress", "State": "running", "Name": "c-ingress"}),
        json!({"Service": "postgres", "State": "running", "Name": "c-pg"}),
        json!({"Service": "stopped", "State": "exited", "Name": "c-stopped"}),
    ];

    let mut c_app = sample_container("c-app");
    c_app.image = "docker.io/oneuptime/app".to_string(); // no tag -> :latest
    c_app.image_id = "sha256:111111111111aaaa".to_string();
    c_app.version = "18.8.0".to_string();

    let mut c_probe = sample_container("c-probe");
    c_probe.image = "index.docker.io/oneuptime/probe:18.7.0".to_string();
    c_probe.image_id = "sha256:222222222222bbbb".to_string();
    c_probe.version = "18.7.0".to_string();

    let mut c_ingress = sample_container("c-ingress");
    c_ingress.image = "ghcr.io/oneuptime/ingress:18.7.0".to_string();
    c_ingress.image_id = "sha256:333333333333cccc".to_string();
    c_ingress.version = String::new(); // unknown release

    let mut c_pg = sample_container("c-pg");
    c_pg.image = "postgres:15".to_string(); // not a oneuptime image

    let inspected = vec![c_app, c_probe, c_ingress, c_pg];

    // 1. Mixed releases + stale local (with unknown next release) + not pulled
    let mut rendered = HashMap::new();
    rendered.insert("app".to_string(), "oneuptime/app:latest".to_string());
    rendered.insert("probe-1".to_string(), "oneuptime/probe:18.8.0".to_string());
    rendered.insert(
        "ingress".to_string(),
        "ghcr.io/oneuptime/ingress:18.8.0".to_string(),
    );
    let local = vec![
        LocalImage {
            id: "sha256:111111111111aaaa".to_string(),
            tags: vec!["oneuptime/app:latest".to_string()],
            release: "18.8.0".to_string(),
        },
        LocalImage {
            id: "sha256:999999999999dddd".to_string(),
            tags: vec!["oneuptime/probe:18.8.0".to_string()],
            release: String::new(),
        },
    ];
    let findings = image_findings(
        &services,
        &containers,
        &inspected,
        &rendered,
        &local,
        true,
        Some("18.8.0"),
    );
    assert_eq!(findings.len(), 1);
    assert!(findings[0].message.contains("run different releases"));
    assert!(findings[0].message.contains("they still run"));
    assert!(findings[0]
        .fix
        .as_deref()
        .is_some_and(|f| f.contains("Run npm start: Compose recreates")));
    assert!(findings[0]
        .details
        .iter()
        .any(|d| d.contains("has not pulled yet")));
    assert!(findings[0]
        .details
        .iter()
        .any(|d| d.contains("release unknown")));

    // 2. Odd release NOT recreated (no local/not-pulled next image) -> pull+start fix with default APP_TAG
    let findings_no_next = image_findings(
        &services,
        &containers,
        &inspected,
        &HashMap::new(),
        &[],
        false,
        None,
    );
    assert_eq!(findings_no_next.len(), 1);
    assert!(findings_no_next[0]
        .fix
        .as_deref()
        .is_some_and(|f| f.contains("image of APP_TAG in config.env")));

    // 3. Single stale service with same release
    let single_inspected = vec![InspectedContainer {
        version: "18.8.0".to_string(),
        ..inspected[1].clone()
    }];
    let single_findings = image_findings(
        &["probe-1".to_string()],
        &containers,
        &single_inspected,
        &rendered,
        &[LocalImage {
            id: "sha256:888888888888".to_string(),
            tags: vec!["oneuptime/probe:18.8.0".to_string()],
            release: "18.8.1".to_string(),
        }],
        true,
        Some("18.8.1"),
    );
    assert_eq!(single_findings.len(), 1);
    assert!(single_findings[0].message.contains("it still runs"));
    assert!(single_findings[0]
        .fix
        .as_deref()
        .is_some_and(|f| f.contains("start it on now")));
}

#[test]
fn container_run_findings_exercises_docker_inspect_events_logs_stats_and_images() -> TestResult {
    let dir = tempfile::tempdir()?;
    let env = Environment::new(Settings::parse("APP_TAG=18.8.0\n"), HashMap::new());
    let now = Utc
        .with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
        .single()
        .unwrap_or_default();
    let services = vec!["app".to_string()];

    // Empty running containers -> empty findings
    let empty_runner = FakeRunner::default();
    assert!(
        container_run_findings(&empty_runner, dir.path(), &env, &services, &[], now).is_empty()
    );

    let containers = vec![json!({"Service": "app", "State": "running", "Name": "/ou-app-1"})];

    // All reason_of_result failure shapes for docker inspect
    for (finished, expected) in [
        (
            Finished::exited(0, "not-json"),
            "its answer could not be read",
        ),
        (
            Finished {
                stderr: "daemon unreachable\nsecond line".to_string(),
                ..Finished::exited(1, "")
            },
            "daemon unreachable",
        ),
        (Finished::not_run("spawn failed"), "spawn failed"),
        (Finished::exited(2, ""), "exit code 2"),
        (
            Finished {
                status: None,
                stdout: String::new(),
                stderr: String::new(),
                error: None,
            },
            "exit code unknown",
        ),
    ] {
        let runner = FakeRunner::new(&[("docker inspect", finished)]);
        let res = container_run_findings(&runner, dir.path(), &env, &services, &containers, now);
        assert_eq!(res.len(), 1);
        assert!(res[0].message.contains(expected), "{}", res[0].message);
    }

    // Full path: restarted + memory-limited + oneuptime image, with stats/config/image inspect failures
    let inspect_json = json!([{
        "Name": "/ou-app-1",
        "Id": "cid1",
        "RestartCount": 2,
        "Image": "sha256:111111111111",
        "State": {
            "StartedAt": (now - Duration::minutes(3)).to_rfc3339(),
            "OOMKilled": false,
            "ExitCode": 1
        },
        "HostConfig": {"Memory": 1_073_741_824_u64},
        "Config": {
            "Image": "oneuptime/app:18.7.0",
            "Env": ["APP_VERSION=18.7.0"]
        }
    }])
    .to_string();

    let runner_errs = FakeRunner::new(&[
        ("docker inspect", Finished::exited(0, &inspect_json)),
        ("docker events", Finished::exited(1, "")),
        ("docker logs", Finished::exited(1, "")),
        ("docker stats", Finished::exited(1, "")),
        ("docker compose", Finished::exited(1, "")),
    ]);
    let findings_errs =
        container_run_findings(&runner_errs, dir.path(), &env, &services, &containers, now);
    assert!(findings_errs
        .iter()
        .any(|f| f.id.as_deref() == Some("service-restarted")));
    assert!(findings_errs
        .iter()
        .any(|f| f.message.contains("docker stats")));
    assert!(findings_errs
        .iter()
        .any(|f| f.message.contains("docker compose config")));

    // Success path for events, logs, stats, compose config, and image inspect with "no such image"
    let compose_cfg = json!({
        "services": {
            "app": {"image": "oneuptime/app:18.8.0"}
        }
    })
    .to_string();
    let runner_ok = FakeRunner::new(&[
        ("docker inspect", Finished::exited(0, &inspect_json)),
        (
            "docker events",
            Finished::exited(
                0,
                &json!({
                    "Action": "die",
                    "time": (now - Duration::minutes(4)).timestamp(),
                    "Actor": {"ID": "cid1", "Attributes": {"name": "ou-app-1", "exitCode": "1"}}
                })
                .to_string(),
            ),
        ),
        ("docker logs", Finished::exited(0, "Error: boom\n")),
        (
            "docker stats",
            Finished::exited(
                0,
                &json!({"Name": "ou-app-1", "MemPerc": "95.0%"}).to_string(),
            ),
        ),
        ("docker compose", Finished::exited(0, &compose_cfg)),
        (
            "docker image inspect",
            Finished {
                stderr: "Error: No such image: oneuptime/app:18.8.0\n".to_string(),
                ..Finished::exited(1, "[]")
            },
        ),
    ]);
    let findings_ok =
        container_run_findings(&runner_ok, dir.path(), &env, &services, &containers, now);
    assert!(findings_ok
        .iter()
        .any(|f| f.id.as_deref() == Some("service-restarted") && !f.details.is_empty()));
    assert!(findings_ok
        .iter()
        .any(|f| f.id.as_deref() == Some("service-memory-near-limit")));
    assert!(findings_ok
        .iter()
        .any(|f| f.id.as_deref() == Some("images-differ")));

    // Real docker image inspect error (not "no such image") adds note
    let runner_img_err = FakeRunner::new(&[
        ("docker inspect", Finished::exited(0, &inspect_json)),
        ("docker events", Finished::exited(0, "")),
        ("docker logs", Finished::exited(0, "")),
        ("docker stats", Finished::exited(0, "")),
        ("docker compose", Finished::exited(0, &compose_cfg)),
        (
            "docker image inspect",
            Finished {
                stderr: "permission denied connecting to docker".to_string(),
                ..Finished::exited(1, "")
            },
        ),
    ]);
    let findings_img_err = container_run_findings(
        &runner_img_err,
        dir.path(),
        &env,
        &services,
        &containers,
        now,
    );
    assert!(findings_img_err
        .iter()
        .any(|f| f.message.contains("docker image inspect")));
    Ok(())
}

#[test]
fn encryption_mismatch_probe_urls_changed_settings_and_compose_file_args() {
    let services = vec!["app".to_string(), "worker".to_string()];
    let containers = vec![
        json!({"Service": "app", "State": "restarting"}),
        json!({"Service": "worker", "State": "running"}),
    ];
    let mut logs = |svc: &str| {
        if svc == "app" {
            vec![format!("FATAL: {ENCRYPTION_SECRET_MISMATCH_LINE}")]
        } else {
            Vec::new()
        }
    };
    let with_file =
        encryption_secret_mismatch_findings(&services, &containers, &mut logs, "/etc/ou/key");
    assert_eq!(with_file.len(), 1);
    assert!(with_file[0].message.contains("read from /etc/ou/key"));

    let without_file = encryption_secret_mismatch_findings(&services, &containers, &mut logs, "  ");
    assert_eq!(without_file.len(), 1);
    assert!(without_file[0]
        .message
        .contains("ENCRYPTION_SECRET in config.env"));

    let no_mismatch =
        encryption_secret_mismatch_findings(&services, &containers, &mut |_| Vec::new(), "");
    assert!(no_mismatch.is_empty());

    // probe_url_findings: 1 vs 2 probes, ingress running at port vs stopped, proxy protocol
    let raw_one = "ONEUPTIME_HTTP_PORT=8080\nGLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost\n";
    let raw_two_pp = "ONEUPTIME_HTTP_PORT=8080\nINGRESS_PROXY_PROTOCOL=true\nGLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost:8080\nGLOBAL_PROBE_2_ONEUPTIME_URL=http://localhost\n";
    let ingress_up = vec![json!({
        "Service": "ingress",
        "State": "running",
        "Publishers": [{"TargetPort": 7849, "PublishedPort": 8080}]
    })];
    let f_up_one = probe_url_findings(raw_one, &ingress_up);
    assert_eq!(f_up_one.len(), 1);
    assert_eq!(f_up_one[0].level, Level::Fix);
    assert!(f_up_one[0].message.contains("It reaches nothing there"));

    let f_down_one = probe_url_findings(raw_one, &[]);
    assert_eq!(f_down_one.len(), 1);
    assert_eq!(f_down_one[0].level, Level::Warn);
    assert!(f_down_one[0]
        .message
        .contains("Started with these settings, it would"));

    let f_up_two = probe_url_findings(raw_two_pp, &ingress_up);
    assert_eq!(f_up_two.len(), 1);
    assert!(f_up_two[0].message.contains("INGRESS_PROXY_PROTOCOL=true"));
    assert!(f_up_two[0].message.contains("probes call"));

    let f_down_two = probe_url_findings(raw_two_pp, &[]);
    assert_eq!(f_down_two.len(), 1);
    assert!(f_down_two[0].message.contains("they would reach nothing"));

    // changed_settings_of
    let changes = changed_settings_of("A=1\nB=2\n", "A=1\nB=3\nC=4\n");
    assert_eq!(
        changes,
        vec![
            ("B".to_string(), "3".to_string()),
            ("C".to_string(), "4".to_string()),
        ]
    );

    // compose_file_args_of: Object labels, String labels with comma inside value, default elision, outside path
    let env_empty = Environment::new(Settings::parse(""), HashMap::new());
    let env_with_cf =
        Environment::new(Settings::parse("COMPOSE_FILE=custom.yml\n"), HashMap::new());
    let default_only = vec![json!({
        "Labels": {"com.docker.compose.project.config_files": "/srv/ou/docker-compose.yml"}
    })];
    assert!(compose_file_args_of(&default_only, Path::new("/srv/ou"), &env_empty).is_empty());
    assert_eq!(
        compose_file_args_of(&default_only, Path::new("/srv/ou"), &env_with_cf),
        vec!["-f", "docker-compose.yml"]
    );
    let string_labels = vec![json!({
        "Labels": "com.docker.compose.project.config_files=/srv/ou/docker-compose.yml,/opt/extra.yml,other=val"
    })];
    assert_eq!(
        compose_file_args_of(&string_labels, Path::new("/srv/ou"), &env_empty),
        vec!["-f", "docker-compose.yml", "-f", "/opt/extra.yml"]
    );
}

#[test]
fn fixes_of_and_make_fixes_cover_all_fix_kinds_prompts_and_errors() -> TestResult {
    let dir = tempfile::tempdir()?;
    let config_path = dir.path().join("config.env");
    let raw_config = "ONEUPTIME_HTTP_PORT=8080\nGLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost\nIMAGE_REGISTRY=registry.example.com\nAPP_TAG=18.8.0\nNEW_SECRET=super-unique-secret-value-123\n";
    fs::write(&config_path, raw_config)?;
    let env = Environment::new(Settings::parse(raw_config), HashMap::new());
    let now = Utc
        .with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
        .single()
        .unwrap_or_default();

    let rendered_cfg = json!({
        "services": {
            "app": {"environment": ["HOST=example.com", "CHANGED_KEY=val"]},
            "worker": {"environment": {"OTHER": "x"}, "command": ["run", "super-unique-secret-value-123"]},
            "unused": {"environment": ["SHORT=abc"]}
        }
    })
    .to_string();

    let containers = vec![
        json!({"Service": "app", "State": "running", "Name": "ou-app"}),
        json!({"Service": "worker", "State": "running", "Name": "ou-worker"}),
        json!({
            "Service": "ingress",
            "State": "running",
            "Name": "ou-ingress",
            "Publishers": [{"TargetPort": 7849, "PublishedPort": 8080}]
        }),
        json!({"Service": "probe-1", "State": "running", "Name": "ou-probe-1"}),
        json!({"Service": "postgres", "State": "exited", "OOMKilled": false, "Name": "ou-pg"}),
        json!({"Service": "oom-svc", "State": "exited", "OOMKilled": "true", "Name": "ou-oom"}),
    ];
    let service_names: Vec<String> = [
        "app", "worker", "ingress", "probe-1", "postgres", "valkey", "oom-svc", "waiter",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    let waiting = vec![("postgres".to_string(), vec!["waiter".to_string()])];
    let config_changes = vec![
        ("CHANGED_KEY".to_string(), "short".to_string()),
        (
            "NEW_SECRET".to_string(),
            "super-unique-secret-value-123".to_string(),
        ),
    ];

    let runner = FakeRunner::new(&[
        ("docker compose config", Finished::exited(0, &rendered_cfg)),
        (
            "docker image ls",
            Finished::exited(
                0,
                "sha256:1111111111111111 oneuptime/app:18.8.0\n\
                 sha256:2222222222222222 oneuptime/app:18.7.0\n\
                 sha256:3333333333333333 oneuptime/probe:<none>\n\
                 sha256:4444444444444444 oneuptime/app:18.6.0\n",
            ),
        ),
        (
            "docker ps --all",
            Finished::exited(0, "sha256:444444444444\n"),
        ),
        ("docker compose up", Finished::exited(0, "")),
        ("docker image rm", Finished::exited(0, "")),
    ]);

    let ctx = FixContext {
        folder: dir.path(),
        config_path: &config_path,
        env: &env,
        runner: &runner,
        raw_config,
        now,
        service_names: &service_names,
        containers: &containers,
        waiting: &waiting,
        config_changes: &config_changes,
        disk_is_low: true,
    };
    assert!(format!("{ctx:?}").contains("FixContext"));

    let fixes = fixes_of(&ctx);
    assert_eq!(fixes.len(), 4);
    assert!(fixes[0].words.contains("Recreate"));
    assert!(fixes[1].words.contains("Point the bundled probe"));
    assert!(
        fixes[2].words.contains("Start")
            && fixes[2]
                .words
                .contains("which are stopped or have no container")
    );
    assert!(fixes[3].words.contains("Remove the 2 images"));

    // make_fixes: empty -> 0
    let mut term = Terminal::default();
    let mut said = Vec::new();
    assert_eq!(
        make_fixes(
            &[],
            true,
            false,
            &runner,
            dir.path(),
            &env,
            &mut term.console(),
            &mut said
        ),
        0
    );

    // make_fixes: non-interactive without --yes -> unasked
    let mut said = Vec::new();
    assert_eq!(
        make_fixes(
            &fixes,
            false,
            false,
            &runner,
            dir.path(),
            &env,
            &mut term.console(),
            &mut said
        ),
        0
    );
    assert!(said.iter().any(|l| l.contains("No one can answer here")));

    // make_fixes: interactive with y, n, yes, EOF
    let mut term_i = Terminal::answering("y\nn\nyes\n");
    let mut said = Vec::new();
    let made = make_fixes(
        &fixes,
        false,
        true,
        &runner,
        dir.path(),
        &env,
        &mut term_i.console(),
        &mut said,
    );
    assert_eq!(made, 2);
    assert!(said.iter().any(|l| l.contains("Left as it is.")));
    assert!(said.iter().any(|l| l.contains("No one can answer here")));
    assert!(said.iter().any(|l| l.contains("Run npm run doctor again")));

    // make_fixes: --yes applies all 4 fixes including rewriting config.env for ProbeUrl
    let mut term_y = Terminal::default();
    let mut said = Vec::new();
    let made = make_fixes(
        &fixes,
        true,
        false,
        &runner,
        dir.path(),
        &env,
        &mut term_y.console(),
        &mut said,
    );
    assert_eq!(made, 4);
    let updated_cfg = fs::read_to_string(&config_path)?;
    assert!(updated_cfg.contains("GLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost:8080"));

    // Error paths in make_fixes: timeout, Finished.error, stderr, exit-code-only, ProbeUrl recreate failure & missing config
    let err_fixes = vec![
        DoctorFix {
            words: "w1".to_string(),
            shown: "docker timeout".to_string(),
            question: "q".to_string(),
            done: "d".to_string(),
            failed: "f1".to_string(),
            kind: DoctorFixKind::DockerCommand {
                args: vec!["timeout-cmd".to_string()],
            },
        },
        DoctorFix {
            words: "w2".to_string(),
            shown: "docker err".to_string(),
            question: "q".to_string(),
            done: "d".to_string(),
            failed: "f2".to_string(),
            kind: DoctorFixKind::DockerCommand {
                args: vec!["err-cmd".to_string()],
            },
        },
        DoctorFix {
            words: "w3".to_string(),
            shown: "docker code".to_string(),
            question: "q".to_string(),
            done: "d".to_string(),
            failed: "f3".to_string(),
            kind: DoctorFixKind::DockerCommand {
                args: vec!["code-cmd".to_string()],
            },
        },
        DoctorFix {
            words: "w4".to_string(),
            shown: "probe missing".to_string(),
            question: "q".to_string(),
            done: "d".to_string(),
            failed: "f4".to_string(),
            kind: DoctorFixKind::ProbeUrl {
                config_path: dir.path().join("missing.env"),
                now,
                recreate_args: None,
                one: true,
            },
        },
        DoctorFix {
            words: "w5".to_string(),
            shown: "probe recreate fail".to_string(),
            question: "q".to_string(),
            done: "d".to_string(),
            failed: "f5".to_string(),
            kind: DoctorFixKind::ProbeUrl {
                config_path: config_path.clone(),
                now,
                recreate_args: Some(vec!["recreate-fail".to_string()]),
                one: false,
            },
        },
        DoctorFix {
            words: "w6".to_string(),
            shown: "probe no recreate".to_string(),
            question: "q".to_string(),
            done: "d6".to_string(),
            failed: "f6".to_string(),
            kind: DoctorFixKind::ProbeUrl {
                config_path: config_path.clone(),
                now,
                recreate_args: None,
                one: true,
            },
        },
    ];
    let err_runner = FakeRunner::new(&[
        ("docker timeout-cmd", Finished::timed_out("", "")),
        ("docker err-cmd", Finished::not_run("exec failed")),
        ("docker code-cmd", Finished::exited(7, "")),
        (
            "docker recreate-fail",
            Finished {
                stderr: "boom stderr".to_string(),
                ..Finished::exited(1, "")
            },
        ),
    ]);
    let mut term_e = Terminal::default();
    let mut said = Vec::new();
    let made = make_fixes(
        &err_fixes,
        true,
        false,
        &err_runner,
        dir.path(),
        &env,
        &mut term_e.console(),
        &mut said,
    );
    assert_eq!(made, 1);
    assert!(said.iter().any(|l| l.contains("more than 10 minutes")));
    assert!(said.iter().any(|l| l.contains("exec failed")));
    assert!(said.iter().any(|l| l.contains("exited with code 7")));
    assert!(said
        .iter()
        .any(|l| l.contains("points them at the ingress, but boom stderr")));
    Ok(())
}
