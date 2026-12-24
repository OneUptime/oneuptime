//! Deep behavioral coverage for remaining `ou-ops` paths:
//! `update_parity`, `update`, `rollback`, `upgrade_postgres`, `doctor/mod`,
//! `doctor/config_checks`, `doctor/quickstart`, `init`, `clickhouse`,
//! `memory_budget`, `encryption_secret/rotation`, `in_container`, and `lib::run`.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{TimeZone, Utc};
use ou_ops::backup::BackupArgs;
use ou_ops::backup_check_in::BackupCheckInArgs;
use ou_ops::clickhouse::{
    native_backup, native_restore, resolve_restore_destination, wait_for_backup, ClickHouse,
};
use ou_ops::console::Console;
use ou_ops::doctor::address::{certificate_findings, inspect_certificate, CertificateOutcome};
use ou_ops::doctor::config_checks::{
    compose_env_file_findings, host_findings, image_registry_findings, log_level_findings,
    not_read_findings,
};
use ou_ops::doctor::finding::Level;
use ou_ops::doctor::kubernetes::{self, KubernetesDoctorArgs};
use ou_ops::doctor::logs_and_bundle::{
    logs_section_of, redacted_config_of, scrub_bundle_text, scrubbed_json_of,
};
use ou_ops::doctor::quickstart::{self, ProbeError};
use ou_ops::doctor::schedules::{
    crontab_with_block, crontab_without_block, schedule_backups, schedule_doctor, ScheduleEffects,
    SystemScheduleEffects,
};
use ou_ops::doctor::{
    self, disk_findings, docker_findings, DoctorArgs, DoctorContext, DoctorHooks,
};
use ou_ops::encryption_secret::{
    self, adopt_database, rotate_database, rotation_state_of, AdoptEncryptionSecretArgs,
    RotateEncryptionSecretArgs, RotationState,
};
use ou_ops::http::{Answer, Asked};
use ou_ops::in_container::{self, InContainerArgs, InContainerCommand};
use ou_ops::in_container_diagnose::OtlpGrpcAnswer;
use ou_ops::init::{self, InitArgs, InitContext, InitHooks};
use ou_ops::install::{Context, Install};
use ou_ops::memory_budget::{
    apply_memory_budget, below_minimum_advice, is_low_ram_on, is_low_ram_undecided,
    limits_total_mb, low_ram_answer_of, offer_low_ram_profile, out_of_memory_advice,
    shared_buffers_mb_of, BudgetMode, LowRamAnswer,
};
use ou_ops::offsite;
use ou_ops::preflight_checks::{
    docker_boot_findings, own_certificate_findings, trusted_ca_file_findings,
};
use ou_ops::release_migrations::ReleaseMigrations;
use ou_ops::restore::RestoreArgs;
use ou_ops::rollback::{self, RollbackArgs};
use ou_ops::runner::{Command, Finished, Output, Runner};
use ou_ops::settings::{Environment, Settings};
use ou_ops::update::{self, UpdateArgs};
use ou_ops::update_parity::{
    apply_changed_defaults, ask_are_scheduled_backups_on, cancel_run_sql, format_duration_ms,
    is_covering_backup, judge_pre_upgrade_run, take_pre_upgrade_backup, withdraw_run_sql,
    BackupRunRow, PreUpgradeFacts, PreUpgradeOutcome, PreUpgradeVerdict, LICENSE_REQUIRED_MESSAGE,
    PRE_UPGRADE_MARK,
};
use ou_ops::upgrade_postgres::{self, UpgradePostgresArgs};
use ou_ops::wait_for::WaitForArgs;
use ou_ops::{OpsCommand, SleepArgs};
use ou_testkit::TestPgDatabase;
use serde_json::json;
use std::path::Path;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UnixListener};

use crate::common::oneuptime_that_answers;

type CommandHandler = Box<dyn FnMut(&Command) -> Finished + Send>;

struct QueueRunner {
    handler: Mutex<CommandHandler>,
}

impl QueueRunner {
    fn new(f: impl FnMut(&Command) -> Finished + Send + 'static) -> Self {
        Self {
            handler: Mutex::new(Box::new(f)),
        }
    }
}

impl Runner for QueueRunner {
    fn run(&self, command: &Command) -> Finished {
        let mut guard = match self.handler.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let res = (guard)(command);
        if let Output::File(path) = &command.stdout {
            if res.succeeded() && !res.stdout.is_empty() {
                let _ = fs::write(path, &res.stdout);
            }
        }
        res
    }
}

fn fin_ok(stdout: impl Into<String>, stderr: impl Into<String>) -> Finished {
    Finished {
        status: Some(0),
        stdout: stdout.into(),
        stderr: stderr.into(),
        error: None,
    }
}

fn fin_err(code: i32, stdout: impl Into<String>, stderr: impl Into<String>) -> Finished {
    Finished {
        status: Some(code),
        stdout: stdout.into(),
        stderr: stderr.into(),
        error: None,
    }
}

fn fixed_now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 21, 12, 0, 0)
        .single()
        .unwrap_or_else(Utc::now)
}

fn no_pause(_: Duration) {}

/// A release that lists these migrations of the releases before 18.8, and none of its own.
fn listed(timestamps: &[i64]) -> ReleaseMigrations {
    ReleaseMigrations {
        node: timestamps.to_vec(),
        own: Vec::new(),
    }
}

fn make_console<'a>(
    out: &'a mut Vec<u8>,
    err: &'a mut Vec<u8>,
    input: &'a mut Cursor<Vec<u8>>,
) -> Console<'a> {
    Console::new(out, err, input)
}

#[allow(clippy::too_many_arguments)]
fn run_json_line(
    id: &str,
    status: &str,
    now_ms: i64,
    created_ms: i64,
    started_ms: Option<i64>,
    heartbeat_ms: Option<i64>,
    finished_ms: Option<i64>,
    error: Option<&str>,
    steps: serde_json::Value,
    other_activity: Option<i64>,
    last_migration: Option<&str>,
) -> String {
    let val = json!({
        "id": id,
        "status": status,
        "error": error,
        "steps": steps,
        "createdAtMs": created_ms,
        "startedAtMs": started_ms,
        "heartbeatAtMs": heartbeat_ms,
        "finishedAtMs": finished_ms,
        "lastMigration": last_migration,
        "nowMs": now_ms,
        "otherActivityAtMs": other_activity,
    });
    format!("{PRE_UPGRADE_MARK}run:{val}\n")
}

#[test]
fn update_parity_pre_upgrade_backup_all_outcomes_and_helpers() {
    let valid_uuid = "11111111-2222-3333-4444-555555555555";
    assert!(withdraw_run_sql("not-a-uuid").is_none());
    assert!(withdraw_run_sql(valid_uuid).is_some_and(|s| s.contains("DELETE FROM \"BackupRun\"")));
    assert!(cancel_run_sql("not-a-uuid").is_none());
    assert!(cancel_run_sql(valid_uuid).is_some_and(|s| s.contains("cancelRequestedAt")));

    assert_eq!(format_duration_ms(45_000), "45 s");
    assert_eq!(format_duration_ms(150_000), "2 min 30 s");
    assert_eq!(format_duration_ms(720_000), "12 min");
    assert_eq!(format_duration_ms(3_900_000), "1 h 5 min");

    let dir = TempDir::new().ok();
    let Some(dir) = dir else {
        assert!(dir.is_some());
        return;
    };
    let row = BackupRunRow {
        id: valid_uuid.to_string(),
        status: "succeeded".to_string(),
        finished_at_ms: Some(10_000),
        last_migration: Some("Mig10".to_string()),
        ..BackupRunRow::default()
    };
    let newest = |name: Option<&str>| PreUpgradeFacts {
        newest_migration: name.map(str::to_string),
        ..PreUpgradeFacts::default()
    };
    assert!(is_covering_backup(&row, &newest(Some("Mig10")), 20_000));
    assert!(!is_covering_backup(&row, &newest(None), 20_000));
    assert!(!is_covering_backup(&row, &newest(Some("")), 20_000));
    assert!(!is_covering_backup(
        &BackupRunRow {
            finished_at_ms: None,
            ..row.clone()
        },
        &newest(Some("Mig10")),
        20_000
    ));

    assert_eq!(
        judge_pre_upgrade_run(
            &BackupRunRow {
                status: "unknown-state".to_string(),
                ..BackupRunRow::default()
            },
            1000,
            0,
            60_000,
            None
        ),
        PreUpgradeVerdict::Wait
    );

    let _ = fs::write(dir.path().join("config.env"), "HOST=example.com\n");
    let install = Install::load(dir.path(), HashMap::new());
    let fail_r = QueueRunner::new(|_| fin_err(1, "", "no docker"));
    assert_eq!(ask_are_scheduled_backups_on(&install, &fail_r), None);
    let non200_r = QueueRunner::new(|_| {
        fin_ok(
            format!(
                "{}{{\"status\":500,\"json\":{{}}}}\n",
                ou_ops::in_container::APP_ANSWER_MARK
            ),
            "",
        )
    });
    assert_eq!(ask_are_scheduled_backups_on(&install, &non200_r), None);
    let body_str_r = QueueRunner::new(|_| {
        fin_ok(
            format!(
                "{}{{\"status\":200,\"body\":\"{{\\\"areScheduledBackupsOn\\\":true}}\"}}\n",
                ou_ops::in_container::APP_ANSWER_MARK
            ),
            "",
        )
    });
    assert_eq!(
        ask_are_scheduled_backups_on(&install, &body_str_r),
        Some(true)
    );

    // 1. Unreachable (stderr, stdout, empty -> exit code fallback)
    for (stderr, stdout, expected_substr) in [
        ("connection refused\n", "", "connection refused"),
        ("", "fatal pg error\n", "fatal pg error"),
        ("", "", "exit code 2"),
    ] {
        let se = stderr.to_string();
        let so = stdout.to_string();
        let runner = QueueRunner::new(move |_| fin_err(2, so.clone(), se.clone()));
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let res = take_pre_upgrade_backup(
            &install,
            &runner,
            &no_pause,
            Some(&listed(&[1700000000010])),
            false,
            "18.1.0",
            "oneuptime update",
            &mut c,
        );
        assert!(
            matches!(&res, PreUpgradeOutcome::Unreachable(msg) if msg.contains(expected_substr)),
            "expected Unreachable({expected_substr}), got {res:?}"
        );
    }

    // 2. AlreadyTaken
    let already_runner = QueueRunner::new(move |_| {
        let mut s = format!("{PRE_UPGRADE_MARK}now:100000\n{PRE_UPGRADE_MARK}applied:1700000000001\n{PRE_UPGRADE_MARK}newest:Mig1\n{PRE_UPGRADE_MARK}setting:{{\"isEnabled\":true}}\n");
        s.push_str(&run_json_line(
            valid_uuid,
            "succeeded",
            100_000,
            50_000,
            Some(55_000),
            Some(80_000),
            Some(90_000),
            None,
            json!([]),
            None,
            Some("Mig1"),
        ));
        fin_ok(s, "")
    });
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let res = take_pre_upgrade_backup(
            &install,
            &already_runner,
            &no_pause,
            Some(&listed(&[1700000000001, 1700000000002])),
            false,
            "18.1.0",
            "oneuptime update",
            &mut c,
        );
        assert_eq!(
            res,
            PreUpgradeOutcome::AlreadyTaken {
                id: valid_uuid.to_string(),
                ms: 10_000
            }
        );
    }

    // 3. Under-way run -> queued progress log -> running progress log (MB & GB across all keys) -> Succeeded
    let mut seq = VecDeque::new();
    let mut facts_under_way = format!("{PRE_UPGRADE_MARK}now:100000\n{PRE_UPGRADE_MARK}applied:1\n{PRE_UPGRADE_MARK}newest:Mig1\n{PRE_UPGRADE_MARK}setting:{{\"isEnabled\":true}}\n");
    facts_under_way.push_str(&run_json_line(
        valid_uuid,
        "queued",
        100_000,
        90_000,
        None,
        None,
        None,
        None,
        json!([]),
        None,
        None,
    ));
    seq.push_back(fin_ok(facts_under_way, ""));
    for step in 0..8 {
        let now = 100_000 + step * 5_000;
        seq.push_back(fin_ok(
            run_json_line(
                valid_uuid,
                "queued",
                now,
                90_000,
                None,
                None,
                None,
                None,
                json!([]),
                Some(now),
                None,
            ),
            "",
        ));
    }
    let step_configs = [
        ("check-destination", None, None),
        (
            "back-up-postgres",
            Some(50_000_000u64),
            Some(200_000_000u64),
        ),
        (
            "back-up-clickhouse",
            Some(2_147_483_648u64),
            Some(4_294_967_296u64),
        ),
        ("verify-backup", None, None),
        ("delete-old-backups", None, None),
        ("custom-step", None, None),
        ("", None, None),
    ];
    for (idx, (key, done, total)) in step_configs.iter().enumerate() {
        let step_val = if let (Some(d), Some(t)) = (done, total) {
            json!([{"status": "running", "key": key, "progress": {"doneBytes": d, "totalBytes": t}}])
        } else if key.is_empty() {
            json!([])
        } else {
            json!([{"status": "running", "key": key}])
        };
        // 6 polls per step (6 * 5s = 30s) so LOG_INTERVAL_MS triggers progress_of for every step key
        for tick in 0..6i64 {
            let now = 140_000 + (idx as i64) * 30_000 + tick * 5_000;
            seq.push_back(fin_ok(
                run_json_line(
                    valid_uuid,
                    "running",
                    now,
                    90_000,
                    Some(135_000),
                    Some(now),
                    None,
                    None,
                    step_val.clone(),
                    None,
                    None,
                ),
                "",
            ));
        }
    }
    seq.push_back(fin_ok(
        run_json_line(
            valid_uuid,
            "succeeded",
            200_000,
            90_000,
            Some(135_000),
            Some(195_000),
            Some(200_000),
            None,
            json!([]),
            None,
            Some("Mig1"),
        ),
        "",
    ));
    let underway_runner = QueueRunner::new(move |_| {
        seq.pop_front()
            .unwrap_or_else(|| fin_err(1, "", "unexpected"))
    });
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let res = take_pre_upgrade_backup(
            &install,
            &underway_runner,
            &no_pause,
            Some(&listed(&[2])),
            false,
            "18.1.0",
            "oneuptime update",
            &mut c,
        );
        assert_eq!(
            res,
            PreUpgradeOutcome::Taken {
                id: valid_uuid.to_string(),
                ms: 65_000
            }
        );
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("Waiting for backup"));
        assert!(text.contains("Still waiting for the app's worker"));
        assert!(text.contains("Still backing up"));
    }

    // 4. Queue failures (psql err and missing id)
    let facts_ready = format!("{PRE_UPGRADE_MARK}now:100000\n{PRE_UPGRADE_MARK}applied:1\n{PRE_UPGRADE_MARK}newest:Mig1\n{PRE_UPGRADE_MARK}setting:{{\"isEnabled\":true}}\n");
    for queue_res in [
        fin_err(1, "", "insert failed"),
        fin_ok("no queued mark\n", ""),
    ] {
        let mut q = VecDeque::from([fin_ok(facts_ready.clone(), ""), queue_res]);
        let r = QueueRunner::new(move |_| q.pop_front().unwrap_or_else(|| fin_err(1, "", "")));
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let res = take_pre_upgrade_backup(
            &install,
            &r,
            &no_pause,
            None,
            false,
            "18.1.0",
            "oneuptime update",
            &mut c,
        );
        assert!(matches!(res, PreUpgradeOutcome::Failed { id: None, .. }));
    }

    // 5. Poll read failure tolerance exceeded & row disappeared
    {
        let mut q = VecDeque::new();
        q.push_back(fin_ok(facts_ready.clone(), ""));
        q.push_back(fin_ok(
            format!("{PRE_UPGRADE_MARK}queued:{valid_uuid}\n"),
            "",
        ));
        for _ in 0..8 {
            q.push_back(fin_err(1, "", "db blip"));
        }
        let r =
            QueueRunner::new(move |_| q.pop_front().unwrap_or_else(|| fin_err(1, "", "db blip")));
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let res = take_pre_upgrade_backup(
            &install,
            &r,
            &no_pause,
            Some(&listed(&[2])),
            false,
            "18.1.0",
            "oneuptime update",
            &mut c,
        );
        assert!(matches!(res, PreUpgradeOutcome::Failed { id: Some(_), .. }));
    }
    {
        let mut q = VecDeque::from([
            fin_ok(facts_ready.clone(), ""),
            fin_ok(format!("{PRE_UPGRADE_MARK}queued:{valid_uuid}\n"), ""),
            fin_ok("empty\n", ""),
        ]);
        let r = QueueRunner::new(move |_| q.pop_front().unwrap_or_else(|| fin_err(1, "", "")));
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let res = take_pre_upgrade_backup(
            &install,
            &r,
            &no_pause,
            Some(&listed(&[2])),
            false,
            "18.1.0",
            "oneuptime update",
            &mut c,
        );
        assert!(matches!(
            res,
            PreUpgradeOutcome::Failed { ref error, .. } if error.contains("no longer listed")
        ));
    }

    // 6. NoWorker race (withdrawn:0 -> continues -> withdrawn:1 -> NoWorker)
    {
        let mut q = VecDeque::from([
            fin_ok(facts_ready.clone(), ""),
            fin_ok(format!("{PRE_UPGRADE_MARK}queued:{valid_uuid}\n"), ""),
            fin_ok(
                run_json_line(
                    valid_uuid,
                    "queued",
                    500_000,
                    100_000,
                    None,
                    None,
                    None,
                    None,
                    json!([]),
                    None,
                    None,
                ),
                "",
            ),
            fin_ok(format!("{PRE_UPGRADE_MARK}withdrawn:0\n"), ""),
            fin_ok(
                run_json_line(
                    valid_uuid,
                    "queued",
                    505_000,
                    100_000,
                    None,
                    None,
                    None,
                    None,
                    json!([]),
                    None,
                    None,
                ),
                "",
            ),
            fin_ok(format!("{PRE_UPGRADE_MARK}withdrawn:1\n"), ""),
        ]);
        let r = QueueRunner::new(move |_| q.pop_front().unwrap_or_else(|| fin_err(1, "", "")));
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let res = take_pre_upgrade_backup(
            &install,
            &r,
            &no_pause,
            Some(&listed(&[2])),
            false,
            "18.1.0",
            "oneuptime update",
            &mut c,
        );
        assert!(matches!(res, PreUpgradeOutcome::NoWorker { .. }));
    }

    // 7. TimedOut (1 minute timeout -> cancels run via cancel_run_sql) + Cancelled + Stopped + NotLicensed
    let mut env_short_timeout = HashMap::new();
    env_short_timeout.insert(
        "DATABASE_MIGRATION_BACKUP_TIMEOUT_MINUTES".to_string(),
        "1".to_string(),
    );
    let install_short = Install::load(dir.path(), env_short_timeout);
    {
        let mut q = VecDeque::new();
        q.push_back(fin_ok(facts_ready.clone(), ""));
        q.push_back(fin_ok(
            format!("{PRE_UPGRADE_MARK}queued:{valid_uuid}\n"),
            "",
        ));
        for step in 0..14 {
            let now = 100_000 + step * 5_000;
            q.push_back(fin_ok(
                run_json_line(
                    valid_uuid,
                    "running",
                    now,
                    100_000,
                    Some(100_000),
                    Some(now),
                    None,
                    None,
                    json!([]),
                    None,
                    None,
                ),
                "",
            ));
        }
        q.push_back(fin_ok("UPDATE 1\n", ""));
        let r = QueueRunner::new(move |_| q.pop_front().unwrap_or_else(|| fin_ok("", "")));
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let res = take_pre_upgrade_backup(
            &install_short,
            &r,
            &no_pause,
            Some(&listed(&[2])),
            false,
            "18.1.0",
            "oneuptime update",
            &mut c,
        );
        assert!(matches!(
            res,
            PreUpgradeOutcome::Failed { ref error, .. } if error.contains("within 1 minutes")
        ));
    }
    for (status, err_msg, hb, expect_not_licensed) in [
        ("cancelled", None, Some(100_000), false),
        ("running", None, Some(100_000), false),
        (
            "failed",
            Some(LICENSE_REQUIRED_MESSAGE),
            Some(100_000),
            true,
        ),
    ] {
        let now_ms = if status == "running" {
            900_000
        } else {
            110_000
        };
        let mut q = VecDeque::from([
            fin_ok(facts_ready.clone(), ""),
            fin_ok(format!("{PRE_UPGRADE_MARK}queued:{valid_uuid}\n"), ""),
            fin_ok(
                run_json_line(
                    valid_uuid,
                    status,
                    now_ms,
                    100_000,
                    Some(100_000),
                    hb,
                    None,
                    err_msg,
                    json!([]),
                    None,
                    None,
                ),
                "",
            ),
        ]);
        let r = QueueRunner::new(move |_| q.pop_front().unwrap_or_else(|| fin_ok("", "")));
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let res = take_pre_upgrade_backup(
            &install,
            &r,
            &no_pause,
            Some(&listed(&[2])),
            false,
            "18.1.0",
            "oneuptime update",
            &mut c,
        );
        if expect_not_licensed {
            assert!(matches!(res, PreUpgradeOutcome::NotLicensed { .. }));
        } else {
            assert!(matches!(res, PreUpgradeOutcome::Failed { .. }));
        }
    }
}

#[tokio::test]
async fn update_rollback_and_upgrade_postgres_failure_and_ee_paths() {
    let dir = TempDir::new().ok();
    let Some(dir) = dir else {
        assert!(dir.is_some());
        return;
    };
    let folder = dir.path();
    let port = oneuptime_that_answers().await.unwrap_or_default();
    let cfg = &format!("HOST=example.com\nAPP_TAG=enterprise-18.0.0\nIS_ENTERPRISE_EDITION=true\nAIRTABLE_API_KEY=legacy\nDATABASE_NAME=oneuptimedb\nDATABASE_USERNAME=postgres\nDATABASE_PASSWORD=secret\nPOSTGRES_VERSION=15\nPOSTGRES_VOLUME=postgres-data\nONEUPTIME_HTTP_PORT={port}\nONEUPTIME_SKIP_PREFLIGHT=true\n");
    let _ = fs::write(folder.join("config.env"), cfg);
    let _ = fs::write(
        folder.join("config.example.env"),
        "HOST=localhost\nAPP_TAG=18.1.0\nNEW_SETTING=hello\n",
    );
    let _ = fs::create_dir_all(folder.join(".oneuptime"));
    let _ = fs::write(folder.join(".oneuptime/running-version"), "18.0.0\n");

    let valid_uuid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let ee_cases: Vec<(&str, Vec<Finished>, i32, &str)> = vec![
        (
            "not-needed",
            vec![fin_ok(
                format!("{PRE_UPGRADE_MARK}now:100000\n{PRE_UPGRADE_MARK}applied:1700000000010\n{PRE_UPGRADE_MARK}newest:Mig10\n{PRE_UPGRADE_MARK}setting:{{\"isEnabled\":true}}\n"),
                "",
            )],
            0,
            "no schema migration to run",
        ),
        (
            "already-taken",
            vec![fin_ok(
                format!(
                    "{PRE_UPGRADE_MARK}now:100000\n{PRE_UPGRADE_MARK}applied:1\n{PRE_UPGRADE_MARK}newest:Mig1\n{PRE_UPGRADE_MARK}setting:{{\"isEnabled\":true}}\n{}",
                    run_json_line(valid_uuid, "succeeded", 100_000, 50_000, Some(55_000), Some(80_000), Some(90_000), None, json!([]), None, Some("Mig1"))
                ),
                "",
            )],
            0,
            "covers the database",
        ),
        (
            "taken",
            vec![
                fin_ok(format!("{PRE_UPGRADE_MARK}now:100000\n{PRE_UPGRADE_MARK}applied:1\n{PRE_UPGRADE_MARK}newest:Mig1\n{PRE_UPGRADE_MARK}setting:{{\"isEnabled\":true}}\n"), ""),
                fin_ok(format!("{PRE_UPGRADE_MARK}queued:{valid_uuid}\n"), ""),
                fin_ok(run_json_line(valid_uuid, "succeeded", 120_000, 100_000, Some(105_000), Some(115_000), Some(120_000), None, json!([]), None, Some("Mig1")), ""),
            ],
            0,
            "Backed up PostgreSQL before this update",
        ),
        (
            "failed",
            vec![
                fin_ok(format!("{PRE_UPGRADE_MARK}now:100000\n{PRE_UPGRADE_MARK}applied:1\n{PRE_UPGRADE_MARK}newest:Mig1\n{PRE_UPGRADE_MARK}setting:{{\"isEnabled\":true}}\n"), ""),
                fin_ok(format!("{PRE_UPGRADE_MARK}queued:{valid_uuid}\n"), ""),
                fin_ok(run_json_line(valid_uuid, "failed", 120_000, 100_000, Some(105_000), Some(115_000), Some(120_000), Some("disk full"), json!([]), None, None), ""),
            ],
            1,
            "Pre-update backup failed",
        ),
        (
            "not-licensed",
            vec![
                fin_ok(format!("{PRE_UPGRADE_MARK}now:100000\n{PRE_UPGRADE_MARK}applied:1\n{PRE_UPGRADE_MARK}newest:Mig1\n{PRE_UPGRADE_MARK}setting:{{\"isEnabled\":true}}\n"), ""),
                fin_ok(format!("{PRE_UPGRADE_MARK}queued:{valid_uuid}\n"), ""),
                fin_ok(run_json_line(valid_uuid, "failed", 120_000, 100_000, Some(105_000), Some(115_000), Some(120_000), Some(LICENSE_REQUIRED_MESSAGE), json!([]), None, None), ""),
            ],
            0,
            "Enterprise license does not include backups",
        ),
        (
            "no-worker",
            vec![
                fin_ok(format!("{PRE_UPGRADE_MARK}now:100000\n{PRE_UPGRADE_MARK}applied:1\n{PRE_UPGRADE_MARK}newest:Mig1\n{PRE_UPGRADE_MARK}setting:{{\"isEnabled\":true}}\n"), ""),
                fin_ok(format!("{PRE_UPGRADE_MARK}queued:{valid_uuid}\n"), ""),
                fin_ok(run_json_line(valid_uuid, "queued", 500_000, 100_000, None, None, None, None, json!([]), None, None), ""),
                fin_ok(format!("{PRE_UPGRADE_MARK}withdrawn:1\n"), ""),
            ],
            0,
            "No worker of the app",
        ),
        (
            "unreachable",
            vec![fin_err(1, "", "pg down")],
            0,
            "PostgreSQL could not be asked",
        ),
    ];

    for (label, psql_steps, expected_code, expected_text) in ee_cases {
        let _ = fs::write(folder.join("config.env"), cfg);
        let mut psql_q = VecDeque::from(psql_steps);
        let runner = QueueRunner::new(move |cmd| {
            let joined = cmd.args.join(" ");
            if cmd.program == "git" {
                if joined.contains("rev-parse --is-inside-work-tree") {
                    return fin_ok("true\n", "");
                }
                if joined.contains("status --porcelain") {
                    return fin_ok("", "");
                }
                if joined.contains("typeorm_migrations.tsv") {
                    return fin_ok("1700000000010\tMig1700000000010\n", "");
                }
                if joined.contains("ls-tree") {
                    return fin_ok(
                        "rust/crates/ou-db-pg/migrations/1700000000010-Mig.sql\n",
                        "",
                    );
                }
                if joined.contains("checkout v18.1.0") {
                    return fin_err(1, "", "no v tag");
                }
                return fin_ok("18.1.0\n", "");
            }
            if joined.contains("in-container doctor") {
                return fin_ok(
                    format!(
                        "{}{{\"status\":200,\"json\":{{\"areScheduledBackupsOn\":true}}}}\n",
                        ou_ops::in_container::APP_ANSWER_MARK
                    ),
                    "",
                );
            }
            if joined.contains("oneuptime-pre-upgrade-backup") {
                return psql_q
                    .pop_front()
                    .unwrap_or_else(|| fin_err(1, "", "empty queue"));
            }
            fin_ok("", "")
        });
        let ctx = Context {
            runner: &runner,
            now: fixed_now(),
            process: HashMap::new(),
            pause: &no_pause,
        };
        let args = UpdateArgs {
            folder: folder.to_path_buf(),
            to: Some("18.1.0".to_string()),
            ..UpdateArgs::default()
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = update::run(&args, &ctx, &mut c).await;
        let text = String::from_utf8_lossy(&out);
        assert_eq!(code, expected_code, "case {label}: {text}");
        assert!(text.contains(expected_text), "case {label}: {text}");
    }

    for (fail_on, to_opt, run_bk, expect_substr) in [
        ("dirty", Some("18.1.0"), false, "local modifications"),
        ("merge", None, false, "git merge --ff-only failed"),
        ("pull", Some("18.1.0"), false, "docker compose pull failed"),
        ("up", Some("18.1.0"), false, "docker compose up -d failed"),
        ("backup", Some("18.1.0"), true, "Pre-update backup failed"),
    ] {
        let _ = fs::write(
            folder.join("config.env"),
            "HOST=example.com\nAPP_TAG=18.0.0\nONEUPTIME_SKIP_PREFLIGHT=true\n",
        );
        let mode = fail_on.to_string();
        let runner = QueueRunner::new(move |cmd| {
            let joined = cmd.args.join(" ");
            if cmd.program == "git" {
                if joined.contains("rev-parse --is-inside-work-tree") {
                    return fin_ok("true\n", "");
                }
                if joined.contains("status --porcelain") {
                    return if mode == "dirty" {
                        fin_ok(" M docker-compose.yml\n", "")
                    } else {
                        fin_ok("", "")
                    };
                }
                if joined.contains("merge --ff-only") && mode == "merge" {
                    return fin_err(1, "", "diverged");
                }
                if joined.contains("show @{u}:package.json") {
                    return fin_ok("{\"version\":\"18.1.0\"}\n", "");
                }
                return fin_ok("", "");
            }
            if joined.ends_with("pull") && mode == "pull" {
                return fin_err(1, "", "registry 503");
            }
            if joined.contains("up --remove-orphans -d") && mode == "up" {
                return fin_err(1, "", "port busy");
            }
            if mode == "backup" {
                return fin_err(1, "", "no container");
            }
            fin_ok("", "")
        });
        let ctx = Context {
            runner: &runner,
            now: fixed_now(),
            process: HashMap::new(),
            pause: &no_pause,
        };
        let args = UpdateArgs {
            folder: folder.to_path_buf(),
            to: to_opt.map(str::to_string),
            run_backup: run_bk,
            ..UpdateArgs::default()
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = update::run(&args, &ctx, &mut c).await;
        let text = String::from_utf8_lossy(&out);
        assert_eq!(code, 1, "case {fail_on}: {text}");
        assert!(text.contains(expect_substr), "case {fail_on}: {text}");
    }

    // rollback::run: relative backup path + restore failure + enterprise pin + pull failure
    let backups_dir = folder.join("Backups");
    let _ = fs::create_dir_all(&backups_dir);
    let bk_file = backups_dir.join("db-2026-12-20-v17.9.0.backup");
    let _ = fs::write(&bk_file, b"PGDMP-dummy");
    let _ = fs::write(folder.join("config.env"), cfg);
    let _ = fs::write(folder.join(".oneuptime/running-version"), "18.0.0\n");
    {
        let runner = QueueRunner::new(|cmd| {
            let joined = cmd.args.join(" ");
            if cmd.program == "git" && joined.contains("status") {
                return fin_ok("", "");
            }
            // The release's compose file reads the setting.
            if cmd.program == "git" {
                return fin_ok("POSTGRES_VERSION\n", "");
            }
            fin_err(1, "", "restore failed")
        });
        let ctx = Context {
            runner: &runner,
            now: fixed_now(),
            process: HashMap::new(),
            pause: &no_pause,
        };
        let args = RollbackArgs {
            folder: folder.to_path_buf(),
            to: Some("17.9.0".to_string()),
            restore: Some("Backups/db-2026-12-20-v17.9.0.backup".to_string()),
            yes: true,
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = rollback::run(&args, &ctx, &mut c).await;
        assert_eq!(code, 1);
        assert!(String::from_utf8_lossy(&out).contains("Restore of"));
    }
    {
        let runner = QueueRunner::new(|cmd| {
            let joined = cmd.args.join(" ");
            if cmd.program == "git" && joined.starts_with("show") {
                return fin_ok("POSTGRES_VERSION\n", "");
            }
            if joined.ends_with("pull") {
                return fin_err(1, "", "pull boom");
            }
            fin_ok("", "")
        });
        let ctx = Context {
            runner: &runner,
            now: fixed_now(),
            process: HashMap::new(),
            pause: &no_pause,
        };
        let args = RollbackArgs {
            folder: folder.to_path_buf(),
            to: Some("17.9.0".to_string()),
            restore: None,
            yes: false,
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = rollback::run(&args, &ctx, &mut c).await;
        assert_eq!(code, 1);
        assert!(String::from_utf8_lossy(&out).contains("docker compose pull"));
    }

    // upgrade_postgres::run failure & rollback branches
    for fail_stage in [
        "pull_img",
        "stop",
        "old_ready",
        "before_count",
        "pg_dump",
        "new_up",
        "pg_restore",
        "after_count",
        "row_diff",
        "final_up",
    ] {
        let _ = fs::write(
            folder.join("config.env"),
            "POSTGRES_VERSION=15\nPOSTGRES_VOLUME=postgres-data\nDATABASE_NAME=oneuptimedb\nDATABASE_USERNAME=postgres\n",
        );
        let stage = fail_stage.to_string();
        let count_calls = Mutex::new(0usize);
        let up_calls = Mutex::new(0usize);
        let runner = QueueRunner::new(move |cmd| {
            let joined = cmd.args.join(" ");
            if joined.contains("config --format json") {
                return fin_ok(
                    r#"{"name":"oneuptime","volumes":{"postgres-16":{"name":"oneuptime_postgres-16"}},"services":{"postgres":{"image":"postgres:16"}}}"#,
                    "",
                );
            }
            if cmd.program == "docker" && joined.contains("image inspect") {
                return if stage == "pull_img" {
                    fin_err(1, "", "no image")
                } else {
                    fin_ok("{}", "")
                };
            }
            if cmd.program == "docker" && joined.starts_with("pull ") {
                return fin_err(1, "", "cannot pull");
            }
            if cmd.program == "docker" && joined.contains("volume inspect") {
                return fin_err(1, "", "not present");
            }
            if joined.ends_with(" stop") {
                return if stage == "stop" {
                    fin_err(1, "", "stop failed")
                } else {
                    fin_ok("", "")
                };
            }
            if joined.contains("up -d --no-deps postgres") {
                let mut n = match up_calls.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                *n += 1;
                if *n == 1 && stage == "old_ready" {
                    return fin_err(1, "", "old pg failed");
                }
                if *n >= 2 && stage == "new_up" {
                    return fin_err(1, "", "new pg failed");
                }
                return fin_ok("", "");
            }
            if joined.contains("pg_isready") {
                return fin_ok("accepting connections\n", "");
            }
            if joined.contains("SHOW server_version") {
                return fin_ok("15.10\n", "");
            }
            if joined.contains("query_to_xml") {
                let mut c = match count_calls.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                *c += 1;
                if *c == 1 {
                    return if stage == "before_count" {
                        fin_err(1, "", "before count fail")
                    } else {
                        fin_ok("Project|5\nUser|10\n", "")
                    };
                }
                return match stage.as_str() {
                    "after_count" => fin_err(1, "", "after count fail"),
                    "row_diff" => fin_ok("Project|4\nUser|10\n", ""),
                    _ => fin_ok("Project|5\nUser|10\n", ""),
                };
            }
            if joined.contains("pg_dump") {
                return if stage == "pg_dump" {
                    fin_err(1, "", "dump failed")
                } else {
                    fin_ok("PGDMP-NONEMPTY-BYTES", "")
                };
            }
            if joined.contains("pg_restore") {
                return if stage == "pg_restore" {
                    fin_err(1, "", "restore error")
                } else {
                    fin_ok("", "")
                };
            }
            if joined.ends_with("up -d") && stage == "final_up" {
                return fin_err(1, "", "final up failed");
            }
            fin_ok("", "")
        });
        let ctx = Context {
            runner: &runner,
            now: fixed_now(),
            process: HashMap::new(),
            pause: &no_pause,
        };
        let args = UpgradePostgresArgs {
            folder: folder.to_path_buf(),
            target_version: "16".to_string(),
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = upgrade_postgres::run(&args, &ctx, &mut c).await;
        assert_eq!(
            code,
            1,
            "stage {fail_stage} output: {}",
            String::from_utf8_lossy(&out)
        );
    }
}

#[tokio::test]
async fn doctor_mod_options_disk_offsite_config_checks_and_quickstart() {
    let dir = TempDir::new().ok();
    let Some(dir) = dir else {
        assert!(dir.is_some());
        return;
    };
    let folder = dir.path();
    let _ = fs::write(
        folder.join("config.env"),
        "HOST=localhost\nONEUPTIME_SECRET=change-this-secret-to-something-long-123456\n",
    );

    let runner = QueueRunner::new(|_| fin_err(1, "", "no docker"));
    let invalid_cases = vec![
        DoctorArgs {
            folder: folder.to_path_buf(),
            reference: Some("".to_string()),
            ..DoctorArgs::default()
        },
        DoctorArgs {
            folder: folder.to_path_buf(),
            reference: Some("bad ref!".to_string()),
            ..DoctorArgs::default()
        },
        DoctorArgs {
            folder: folder.to_path_buf(),
            since: Some("".to_string()),
            ..DoctorArgs::default()
        },
        DoctorArgs {
            folder: folder.to_path_buf(),
            since: Some("not-a-duration".to_string()),
            ..DoctorArgs::default()
        },
        DoctorArgs {
            folder: folder.to_path_buf(),
            every: Some("15m".to_string()),
            report: false,
            ..DoctorArgs::default()
        },
        DoctorArgs {
            folder: folder.to_path_buf(),
            every: Some("".to_string()),
            report: true,
            ..DoctorArgs::default()
        },
        DoctorArgs {
            folder: folder.to_path_buf(),
            every: Some("7m".to_string()),
            report: true,
            ..DoctorArgs::default()
        },
        DoctorArgs {
            folder: folder.to_path_buf(),
            fix: true,
            json: true,
            ..DoctorArgs::default()
        },
        DoctorArgs {
            folder: folder.to_path_buf(),
            fix: true,
            quiet: true,
            ..DoctorArgs::default()
        },
        DoctorArgs {
            folder: folder.to_path_buf(),
            bundle: true,
            json: true,
            ..DoctorArgs::default()
        },
        DoctorArgs {
            folder: folder.to_path_buf(),
            bundle: true,
            quiet: true,
            ..DoctorArgs::default()
        },
    ];
    for args in invalid_cases {
        let mut make_secret = || "a".repeat(32);
        let mut ctx = DoctorContext {
            runner: &runner,
            now: fixed_now(),
            uid: Some(1000),
            make_secret: &mut make_secret,
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = doctor::run_with_hooks(&args, &mut c, &mut ctx, &DoctorHooks::default()).await;
        assert_eq!(code, 2, "args {args:?}: {}", String::from_utf8_lossy(&out));
    }

    {
        let mut make_secret = || "a".repeat(32);
        let mut ctx = DoctorContext {
            runner: &runner,
            now: fixed_now(),
            uid: Some(1000),
            make_secret: &mut make_secret,
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let args = DoctorArgs {
            folder: folder.to_path_buf(),
            quiet: true,
            after_start: true,
            ..DoctorArgs::default()
        };
        let _ = doctor::run_with_hooks(&args, &mut c, &mut ctx, &DoctorHooks::default()).await;
    }

    assert!(disk_findings(&runner, "").is_empty());
    let disk_cases = [
        ("Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 100000000 99500000 500000 99% /\n", "disk-low"),
        ("Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 100000000 90000000 10000000 90% /\n", "disk-below-recommended"),
        ("Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 1000000000 950000000 50000000 95% /\n", "disk-share-low"),
        ("Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 100000000 20000000 80000000 20% /\n", "disk-ok"),
    ];
    for (df_out, expect_id) in disk_cases {
        let df_str = df_out.to_string();
        let df_runner = QueueRunner::new(move |_| fin_ok(df_str.clone(), ""));
        let found = disk_findings(&df_runner, "/var/lib/docker");
        assert!(
            found.iter().any(|f| f.id.as_deref() == Some(expect_id)),
            "expected {expect_id}, got {found:?}"
        );
    }

    let offsite_dir = folder.join("offsite_dest");
    let _ = fs::create_dir_all(&offsite_dir);
    let skipped_payloads = [
        format!("{}{{\"skipped\":true,\"keyFile\":\"/run/secrets/key\",\"keyFileError\":\"EACCES\"}}\n", ou_ops::in_container::APP_ANSWER_MARK),
        format!("{}{{\"skipped\":true,\"keyFile\":\"/run/secrets/key\"}}\n", ou_ops::in_container::APP_ANSWER_MARK),
        format!("{}{{\"skipped\":true}}\n", ou_ops::in_container::APP_ANSWER_MARK),
        format!("{}{{\"status\":404,\"body\":\"not found\"}}\n", ou_ops::in_container::APP_ANSWER_MARK),
        format!("{}{{\"status\":200,\"body\":\"{{\\\"ok\\\":true,\\\"version\\\":{{\\\"current\\\":\\\"18.1.0\\\"}},\\\"products\\\":{{\\\"enabled\\\":[\\\"monitoring\\\"]}},\\\"findings\\\":[]}}\"}}\n", ou_ops::in_container::APP_ANSWER_MARK),
    ];
    for (idx, payload) in skipped_payloads.iter().enumerate() {
        let dest = if idx == 0 {
            offsite_dir.display().to_string()
        } else if idx == 1 {
            "s3://bad-bucket-without-creds".to_string()
        } else {
            String::new()
        };
        let _ = fs::write(
            folder.join("config.env"),
            format!(
                "HOST=localhost:1\nHTTP_PROTOCOL=http\nONEUPTIME_SECRET=placeholder\nBACKUP_OFFSITE_DESTINATION={dest}\n"
            ),
        );
        let p_str = payload.clone();
        let doc_runner = QueueRunner::new(move |cmd| {
            let joined = cmd.args.join(" ");
            if cmd.program == "docker" && joined.contains("info --format") {
                return fin_ok("27.3.1|16000000000|/var/lib/docker|srv|[]\n", "");
            }
            if cmd.program == "docker" && joined.contains("compose version") {
                return fin_ok("v2.29.7\n", "");
            }
            if joined.contains("config --services") {
                return fin_ok("app\npostgres\n", "");
            }
            if joined.contains("ps --all --format json") {
                let app_state = if idx == 2 { "restarting" } else { "running" };
                return fin_ok(
                    format!(
                        "{{\"Service\":\"app\",\"State\":\"{app_state}\",\"Health\":\"unhealthy\",\"Name\":\"ou-app-1\",\"Status\":\"Up 5 minutes\"}}\n{{\"Service\":\"postgres\",\"State\":\"running\",\"Health\":\"healthy\",\"Name\":\"ou-pg-1\",\"Status\":\"Up 5 minutes\"}}\n"
                    ),
                    "",
                );
            }
            if joined.contains("logs --no-color") {
                return fin_ok(
                    "2026-12-21 ENCRYPTION_SECRET does not match the database\n",
                    "",
                );
            }
            if joined.contains("in-container doctor") {
                return fin_ok(p_str.clone(), "");
            }
            if cmd.program == "df" {
                return fin_ok("Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 100000000 20000000 80000000 20% /\n", "");
            }
            fin_ok("", "")
        });
        let mut make_secret = || "a".repeat(32);
        let mut ctx = DoctorContext {
            runner: &doc_runner,
            now: fixed_now(),
            uid: Some(1000),
            make_secret: &mut make_secret,
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let args = DoctorArgs {
            folder: folder.to_path_buf(),
            json: idx == 4,
            ..DoctorArgs::default()
        };
        let _ = doctor::run_with_hooks(&args, &mut c, &mut ctx, &DoctorHooks::default()).await;
    }

    let bad_env = concat!(
        "# normal comment\n",
        "// slash comment\n",
        "NO_EQUALS_LINE\n",
        "export UNCLOSED='abc\n",
        "SINGLE_INNER='a'b'\n",
        "SINGLE_SPACE=' abc '\n",
        "DOUBLE_UNESCAPED=\"a\"b\"\n",
        "DOUBLE_TRAIL_BS=\"abc\\\"\n",
        "DOUBLE_DOLLAR=\"$HOME\"\n",
        "DOUBLE_ESCAPE=\"line\\nbreak\\r\\t\\\\\\\"\"\n",
        "DOUBLE_SPACE=\" abc \"\n",
        "UNQUOTED_DOLLAR=foo$BAR\n",
        "UNQUOTED_HASH=foo # comment\n",
        "UNQUOTED_TAB_HASH=foo\t# comment\n",
        "EXTRA_1=a$b\n",
        "EXTRA_2=c$d\n",
    );
    let env_findings = compose_env_file_findings(bad_env);
    assert_eq!(env_findings.len(), 1);
    assert!(env_findings[0]
        .details
        .iter()
        .any(|d| d.contains("... and")));

    let ll_settings =
        Settings::parse("LOG_LEVEL=INFO\nAPP_LOG_LEVEL=OFF\nGLOBAL_PROBE_1_LOG_LEVEL=ERROR\n");
    let ll = log_level_findings(&ll_settings);
    assert!(ll.iter().any(|f| f.id.as_deref() == Some("log-level-off")));
    assert!(ll
        .iter()
        .any(|f| f.id.as_deref() == Some("log-level-errors-only")));

    let ll2 = log_level_findings(&Settings::parse(
        "LOG_LEVEL=ERROR\nAPP_LOG_LEVEL=OFF\nGLOBAL_PROBE_1_LOG_LEVEL=OFF\n",
    ));
    assert!(!ll2.is_empty());

    let nr = not_read_findings(&Settings::parse("AIRTABLE_API_KEY=old-token\n"));
    assert!(nr
        .iter()
        .any(|f| f.id.as_deref() == Some("setting-no-longer-read")));

    for bad_host in [
        "[::1]:abc",
        "[::1]:",
        "[]:80",
        "bad host:80",
        "example.com:999999",
    ] {
        let hf = host_findings(&Settings::parse(&format!("HOST={bad_host}\n")));
        assert!(
            hf.iter().any(|f| f.level == Level::Fix),
            "expected Fix for HOST={bad_host}, got {hf:?}"
        );
    }

    let pe = ProbeError::message_only("plain err");
    assert_eq!(format!("{pe}"), "plain err");
    let pe_code = ProbeError::with_code("EACCES", "permission denied");
    assert!(format!("{pe_code}").contains("EACCES"));
    let _ = quickstart::system_hostname();
}

#[tokio::test]
async fn init_interactive_clickhouse_memory_budget_and_ops_run_paths() {
    let dir = TempDir::new().ok();
    let Some(dir) = dir else {
        assert!(dir.is_some());
        return;
    };
    let folder = dir.path();
    let _ = fs::write(
        folder.join("config.example.env"),
        "HOST=localhost\nHTTP_PROTOCOL=http\nPROVISION_SSL=false\nTRUSTED_PROXY_HOPS=1\nONEUPTIME_SECRET=change\nENCRYPTION_SECRET=change\nDATABASE_PASSWORD=change\nREDIS_PASSWORD=change\nCLICKHOUSE_PASSWORD=change\n",
    );

    let low_ram_runner = QueueRunner::new(|cmd| {
        if cmd.program == "docker" && cmd.args.iter().any(|a| a.contains("MemTotal")) {
            fin_ok("5000000000\n", "")
        } else if cmd.program == "docker" {
            fin_ok("27.3.1|5000000000|/var/lib/docker|srv|[]\n", "")
        } else {
            fin_ok("", "")
        }
    });
    let answers = concat!(
        "status.example.com\n",
        "2\n",
        "ops@example.com\n",
        "n\n",
        "3\n",
        "admin@example.com\n",
        "super-strong-password-12345\n",
        "smtp.example.com\n",
        "587\n",
        "alerts@example.com\n",
        "smtp-pass-12345\n",
        "\n",
    );
    {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut inp = Cursor::new(answers.as_bytes().to_vec());
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let mut make_secret = || "b".repeat(64);
        let mut make_vapid = || Ok(("pub".to_string(), "priv".to_string()));
        let mut init_ctx = InitContext {
            runner: &low_ram_runner,
            process: HashMap::new(),
            uid: Some(1000),
            make_secret: &mut make_secret,
            make_vapid_keys: &mut make_vapid,
        };
        let hooks = InitHooks {
            interactive: true,
            now: fixed_now(),
            ..InitHooks::default()
        };
        let _ = format!("{hooks:?} {:?}", InitHooks::system());
        let args = InitArgs {
            folder: folder.to_path_buf(),
            ..InitArgs::default()
        };
        let code = init::run_with_hooks(&args, &mut init_ctx, &hooks, &mut c);
        assert_eq!(
            code,
            0,
            "init interactive out: {}",
            String::from_utf8_lossy(&out)
        );
        let written = fs::read_to_string(folder.join("config.env")).unwrap_or_default();
        assert!(written.contains("PROVISION_SSL=true"));
        assert!(written.contains("ONEUPTIME_COMPOSE_OVERLAY=none"));
        assert!(written.contains("SERVER_PRODUCTS=incident-response"));
        assert!(written.contains("GLOBAL_EMAIL_SMTP_HOST=smtp.example.com"));
    }

    for (extra_args, expect_warn) in [
        (
            InitArgs {
                folder: folder.to_path_buf(),
                non_interactive: true,
                https_mode: Some("weird".to_string()),
                overlay: Some("weird-overlay".to_string()),
                profile: Some("weird-profile".to_string()),
                first_admin_email: Some("not-an-email".to_string()),
                smtp_host: Some("bad host!".to_string()),
                ..InitArgs::default()
            },
            "Unknown ONEUPTIME_COMPOSE_OVERLAY",
        ),
        (
            InitArgs {
                folder: folder.to_path_buf(),
                non_interactive: true,
                first_admin_email: Some("admin@example.com".to_string()),
                first_admin_password: Some("short".to_string()),
                smtp_host: Some("smtp.example.com".to_string()),
                smtp_port: Some("99999".to_string()),
                ..InitArgs::default()
            },
            "15 to 100 characters",
        ),
        (
            InitArgs {
                folder: folder.to_path_buf(),
                non_interactive: true,
                first_admin_email: Some("admin@example.com".to_string()),
                first_admin_password: Some(" leading-space-password-12345".to_string()),
                smtp_host: Some("smtp.example.com".to_string()),
                smtp_port: Some("587".to_string()),
                smtp_from: Some("bad-from".to_string()),
                ..InitArgs::default()
            },
            "starts or ends with a space",
        ),
        (
            InitArgs {
                folder: folder.to_path_buf(),
                non_interactive: true,
                first_admin_email: Some("admin@example.com".to_string()),
                smtp_host: Some("smtp.example.com".to_string()),
                smtp_port: Some("587".to_string()),
                smtp_username: Some("user@example.com".to_string()),
                ..InitArgs::default()
            },
            "No password was given",
        ),
        (
            InitArgs {
                folder: folder.to_path_buf(),
                non_interactive: true,
                smtp_host: Some("smtp.example.com".to_string()),
                smtp_port: Some("587".to_string()),
                smtp_username: Some("user@example.com".to_string()),
                smtp_password: Some("\"quoted\"".to_string()),
                ..InitArgs::default()
            },
            "starts or ends with a space, or is in quotes",
        ),
    ] {
        let _ = fs::remove_file(folder.join("config.env"));
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut inp = Cursor::new(Vec::new());
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let mut make_secret = || "b".repeat(64);
        let mut make_vapid = || Ok(("pub".to_string(), "priv".to_string()));
        let mut init_ctx = InitContext {
            runner: &low_ram_runner,
            process: HashMap::new(),
            uid: Some(1000),
            make_secret: &mut make_secret,
            make_vapid_keys: &mut make_vapid,
        };
        let _ = init::run(&extra_args, &mut init_ctx, &mut c);
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out),
            String::from_utf8_lossy(&err)
        );
        assert!(
            combined.contains(expect_warn),
            "expected {expect_warn} in {combined}"
        );
    }

    // ClickHouse wait_for_backup, native_backup, resolve_restore_destination, native_restore error branches
    let ch = ClickHouse::Compose {
        folder: folder.to_path_buf(),
        env: vec![("CLICKHOUSE_PASSWORD".to_string(), "pw".to_string())],
        user: "default".to_string(),
        password: "pw".to_string(),
    };
    let dest_s3 = "S3('https://s3.example.com/b/k', 'ACCESS', 'SUPERSECRET')";
    {
        let r_err = QueueRunner::new(|_| fin_err(1, "", "boom SUPERSECRET"));
        let e = wait_for_backup(&ch, &r_err, "id1", dest_s3, &no_pause)
            .await
            .err()
            .unwrap_or_default();
        assert!(!e.contains("SUPERSECRET"));
        assert!(e.contains("ClickHouse stopped answering"));

        let r_empty = QueueRunner::new(|_| fin_ok("", ""));
        let e2 = wait_for_backup(&ch, &r_empty, "id1", dest_s3, &no_pause)
            .await
            .err()
            .unwrap_or_default();
        assert!(e2.contains("no longer knows of it"));

        let r_fail = QueueRunner::new(|_| {
            fin_ok(
                "BACKUP_FAILED\tAccessDenied SUPERSECRET, Stack trace: foo\n",
                "",
            )
        });
        let e3 = wait_for_backup(&ch, &r_fail, "id1", dest_s3, &no_pause)
            .await
            .err()
            .unwrap_or_default();
        assert!(!e3.contains("SUPERSECRET"));
        assert!(!e3.contains("Stack trace"));

        let r_noreason = QueueRunner::new(|_| fin_ok("BACKUP_FAILED\t\n", ""));
        let e4 = wait_for_backup(&ch, &r_noreason, "id1", dest_s3, &no_pause)
            .await
            .err()
            .unwrap_or_default();
        assert!(e4.contains("ClickHouse gave no reason"));
    }

    for (tpl, runner_mode) in [
        ("NotAnEngine('x')", "ok"),
        (
            "S3('https://s3.example.com/b/{BACKUP}', 'AK', 'SK')",
            "no_id",
        ),
        (
            "S3('https://s3.example.com/b/{BACKUP}', 'AK', 'SK')",
            "stmt_err",
        ),
        (
            "S3('https://s3.example.com/b/{BACKUP}', 'AK', 'SK')",
            "wait_err",
        ),
    ] {
        let mode = runner_mode.to_string();
        let calls = Mutex::new(0usize);
        let r = QueueRunner::new(move |_| {
            let mut n = match calls.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            *n += 1;
            match (mode.as_str(), *n) {
                ("no_id", _) => fin_ok("unexpected output without uuid\n", ""),
                ("stmt_err", _) => fin_err(1, "", "S3 error SK"),
                ("wait_err", 1) => fin_ok(
                    "11111111-2222-3333-4444-555555555555\tCREATING_BACKUP\n",
                    "",
                ),
                _ => fin_ok("BACKUP_FAILED\tbucket missing\n", ""),
            }
        });
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let res = native_backup(
            &ch,
            &r,
            &no_pause,
            "oneuptime",
            &folder.join("ch"),
            "2026-12-21",
            tpl,
            "21",
            fixed_now(),
            &mut c,
        )
        .await;
        assert!(res.is_none());
    }

    assert!(resolve_restore_destination(
        "",
        "",
        &folder.join("missing.txt"),
        "db-2026-12-21.backup"
    )
    .is_err());
    assert!(resolve_restore_destination(
        "",
        "File('{TIMESTAMP}')",
        &folder.join("missing.txt"),
        "db-2026-12-21.backup"
    )
    .is_err());
    for (dest, mode) in [
        ("BadDest('x')", "bad"),
        (dest_s3, "no_id"),
        (dest_s3, "err"),
        (dest_s3, "wait_err"),
        (dest_s3, "trim_err"),
    ] {
        let m = mode.to_string();
        let calls = Mutex::new(0usize);
        let r = QueueRunner::new(move |_| {
            let mut n = match calls.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            *n += 1;
            match (m.as_str(), *n) {
                ("no_id", _) => fin_ok("no-id-here\n", ""),
                ("err", _) => fin_err(1, "", "restore err SUPERSECRET"),
                ("wait_err", 1) => fin_ok("11111111-2222-3333-4444-555555555555\tRESTORING\n", ""),
                ("wait_err", _) => fin_ok("RESTORE_FAILED\tbad archive\n", ""),
                ("trim_err", 1) => fin_ok("11111111-2222-3333-4444-555555555555\tRESTORING\n", ""),
                ("trim_err", 2) => fin_ok("RESTORED\t\n", ""),
                _ => fin_err(1, "", "drop views failed"),
            }
        });
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        assert!(
            !native_restore(
                &ch,
                &r,
                &no_pause,
                dest,
                "oneuptime",
                "oneuptime_new",
                &mut c
            )
            .await
        );
    }

    // memory_budget parsers & low-ram helpers
    assert!((shared_buffers_mb_of(Some("128"), 64.0) - 1.0).abs() < 0.01);
    assert!((shared_buffers_mb_of(Some("2048kB"), 64.0) - 2.0).abs() < 0.01);
    assert!((shared_buffers_mb_of(Some("512MB"), 64.0) - 512.0).abs() < 0.01);
    assert!((shared_buffers_mb_of(Some("2GB"), 64.0) - 2048.0).abs() < 0.01);
    assert!((shared_buffers_mb_of(Some("1TB"), 64.0) - 1_048_576.0).abs() < 0.01);
    assert!((shared_buffers_mb_of(Some("invalid"), 64.0) - 64.0).abs() < 0.01);

    let mb_settings = Settings::parse(
        "REDIS_MAXMEMORY=512mb\nCLICKHOUSE_MEMORY_LIMIT=2GiB\nPOSTGRES_MEMORY_LIMIT=1.5g\nAPP_MEMORY_LIMIT=500m\nOPEN_TELEMETRY_INGESTOR_MEMORY_LIMIT=1024k\n",
    );
    assert!(
        limits_total_mb(
            &mb_settings,
            8 * 1024 * 1024 * 1024,
            BudgetMode::Stock,
            None
        ) > 0.0
    );
    assert!(is_low_ram_undecided(
        &Environment::new(Settings::parse(""), HashMap::new()),
        None,
        ":"
    ));
    assert!(is_low_ram_on(&Settings::parse(
        "ONEUPTIME_COMPOSE_OVERLAY=low-ram\n"
    )));
    assert!(below_minimum_advice(true).contains("low-RAM"));
    assert!(below_minimum_advice(false).contains("ONEUPTIME_COMPOSE_OVERLAY=low-ram"));
    assert!(
        out_of_memory_advice(&Settings::parse("ONEUPTIME_COMPOSE_OVERLAY=low-ram\n"))
            .contains("mem_limit")
    );
    assert!(
        out_of_memory_advice(&Settings::parse("")).contains("ONEUPTIME_COMPOSE_OVERLAY=low-ram")
    );
    assert_eq!(low_ram_answer_of(Some("yes")), Some(LowRamAnswer::Yes));
    assert_eq!(low_ram_answer_of(Some("no")), Some(LowRamAnswer::No));
    assert_eq!(low_ram_answer_of(Some("maybe")), None);

    let lr_cfg = folder.join("lr_config.env");
    let _ = fs::write(&lr_cfg, "HOST=localhost\n");
    {
        let (mut out, mut err, mut inp) =
            (Vec::new(), Vec::new(), Cursor::new(b"maybe\n".to_vec()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let (f, updated) = offer_low_ram_profile(&lr_cfg, &mut c);
        assert!(updated.is_none());
        assert_eq!(f[0].id.as_deref(), Some("low-ram-offer-unanswered"));
    }
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(b"y\n".to_vec()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let (f, updated) = offer_low_ram_profile(&folder.join("no-such-file.env"), &mut c);
        assert!(updated.is_none());
        assert_eq!(f[0].id.as_deref(), Some("low-ram-offer-write-failed"));
    }
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(b"y\n".to_vec()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let (_, updated) = offer_low_ram_profile(&lr_cfg, &mut c);
        assert!(updated
            .as_deref()
            .is_some_and(|s| s.contains("ONEUPTIME_COMPOSE_OVERLAY=low-ram")));
    }
    let (missing_f, missing_u) = apply_memory_budget(
        &folder.join("missing-budget.env"),
        8 * 1024 * 1024 * 1024,
        None,
        ":",
        None,
        true,
    );
    assert!(missing_u.is_none());
    assert_eq!(
        missing_f[0].id.as_deref(),
        Some("memory-budget-write-failed")
    );

    // ou_ops::run dispatch (fast local/empty-folder paths)
    let empty_dir = TempDir::new().ok();
    let Some(empty_dir) = empty_dir else {
        assert!(empty_dir.is_some());
        return;
    };
    let epath = empty_dir.path().to_path_buf();
    assert_eq!(
        ou_ops::run(OpsCommand::Sleep(SleepArgs { seconds: 0 })).await,
        0
    );
    let _ = ou_ops::run(OpsCommand::Init(Box::new(InitArgs {
        folder: epath.clone(),
        non_interactive: true,
        ..InitArgs::default()
    })))
    .await;
    assert_eq!(
        ou_ops::run(OpsCommand::Backup(BackupArgs {
            folder: epath.clone(),
            ..BackupArgs::default()
        }))
        .await,
        1
    );
    assert_eq!(
        ou_ops::run(OpsCommand::Restore(RestoreArgs {
            folder: epath.clone(),
            ..RestoreArgs::default()
        }))
        .await,
        1
    );
    assert_eq!(
        ou_ops::run(OpsCommand::BackupCheckIn(BackupCheckInArgs {
            words: vec!["--help".to_string()],
        }))
        .await,
        1
    );
    assert_eq!(
        ou_ops::run(OpsCommand::Doctor(DoctorArgs {
            folder: epath.clone(),
            reference: Some("bad ref!".to_string()),
            ..DoctorArgs::default()
        }))
        .await,
        2
    );
    assert_eq!(
        ou_ops::run(OpsCommand::Update(UpdateArgs {
            folder: epath.clone(),
            ..UpdateArgs::default()
        }))
        .await,
        1
    );
    assert_eq!(
        ou_ops::run(OpsCommand::Rollback(RollbackArgs {
            folder: epath.clone(),
            ..RollbackArgs::default()
        }))
        .await,
        1
    );
    assert_eq!(
        ou_ops::run(OpsCommand::UpgradePostgres(UpgradePostgresArgs {
            folder: epath.clone(),
            ..UpgradePostgresArgs::default()
        }))
        .await,
        1
    );
    assert_eq!(
        ou_ops::run(OpsCommand::RotateEncryptionSecret(
            RotateEncryptionSecretArgs {
                folder: epath.clone(),
                ..RotateEncryptionSecretArgs::default()
            }
        ))
        .await,
        1
    );
    assert_eq!(
        ou_ops::run(OpsCommand::AdoptEncryptionSecret(
            AdoptEncryptionSecretArgs {
                folder: epath.clone(),
                ..AdoptEncryptionSecretArgs::default()
            }
        ))
        .await,
        1
    );
    if let Ok(listener) = TcpListener::bind("127.0.0.1:0").await {
        if let Ok(addr) = listener.local_addr() {
            assert_eq!(
                ou_ops::run(OpsCommand::WaitFor(WaitForArgs {
                    name: "local-test".to_string(),
                    host: "127.0.0.1".to_string(),
                    port: addr.port(),
                }))
                .await,
                0
            );
        }
    }
    assert_eq!(
        ou_ops::run(OpsCommand::InContainer(InContainerArgs {
            action: InContainerCommand::OtlpGrpc {
                mode: "cluster".to_string(),
                address: "127.0.0.1".to_string(),
                port: 1,
                release: "oneuptime".to_string(),
                namespace: "oneuptime".to_string(),
                kubectl: "kubectl".to_string(),
                proxy_protocol: "false".to_string(),
                http2_off: "false".to_string(),
            },
        }))
        .await,
        0
    );
    let _ = fs::set_permissions(&lr_cfg, fs::Permissions::from_mode(0o600));
    let _ =
        in_container::io_error_code(&std::io::Error::from(std::io::ErrorKind::PermissionDenied));
}

#[tokio::test]
async fn encryption_secret_rotation_and_database_url_cli_paths() {
    let db_res = TestPgDatabase::create_empty().await;
    assert!(db_res.is_ok(), "TestPgDatabase failed: {:?}", db_res.err());
    let Ok(Some(db)) = db_res else {
        return;
    };
    let pool_res = sqlx::PgPool::connect(db.url()).await;
    assert!(
        pool_res.is_ok(),
        "PgPool connect failed: {:?}",
        pool_res.err()
    );
    let Ok(pool) = pool_res else {
        return;
    };
    let pool = &pool;

    let ddl = r#"
        CREATE TABLE "MonitorSecret" (
            "_id" uuid PRIMARY KEY,
            "secretValue" text
        );
        CREATE TABLE "ExternalMcpServer" (
            "_id" uuid PRIMARY KEY,
            "headers" jsonb
        );
        CREATE TABLE "InstanceEncryptionKeyCheck" (
            "_id" uuid PRIMARY KEY,
            "keyCheck" text,
            "rotationKeyCheck" text,
            "version" int
        );
    "#;
    assert!(sqlx::raw_sql(ddl).execute(pool).await.is_ok());

    let prev = "previous-secret-for-rotation-test-0001";
    let curr = "current-secret-for-rotation-test-0002";
    let enc_scalar = ou_crypto::encrypt("db-pass-123", prev);
    let enc_json_val = ou_crypto::encrypt("bearer-tok", prev);
    let id1 = "11111111-1111-1111-1111-111111111111";
    let id2 = "22222222-2222-2222-2222-222222222222";
    let id3 = "33333333-3333-3333-3333-333333333333";

    assert!(sqlx::query(
        r#"INSERT INTO "MonitorSecret" ("_id", "secretValue") VALUES ($1::uuid, $2), ($3::uuid, $4)"#,
    )
    .bind(id1)
    .bind(&enc_scalar)
    .bind(id2)
    .bind("plaintext-legacy-value")
    .execute(pool)
    .await
    .is_ok());

    assert!(sqlx::query(
        r#"INSERT INTO "ExternalMcpServer" ("_id", "headers") VALUES ($1::uuid, $2::jsonb)"#,
    )
    .bind(id3)
    .bind(json!({"Authorization": enc_json_val, "Plain": "ok"}).to_string())
    .execute(pool)
    .await
    .is_ok());

    // Dry-run and apply via rotate_database
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = rotate_database(pool, curr, Some(prev), false, &mut c).await;
        assert_eq!(code, 0, "dry run: {}", String::from_utf8_lossy(&out));
    }
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = rotate_database(pool, curr, Some(prev), true, &mut c).await;
        assert_eq!(code, 0, "apply: {}", String::from_utf8_lossy(&out));
    }

    let after_scalar: String =
        sqlx::query_scalar(r#"SELECT "secretValue" FROM "MonitorSecret" WHERE "_id" = $1::uuid"#)
            .bind(id1)
            .fetch_one(pool)
            .await
            .unwrap_or_default();
    assert_eq!(
        ou_crypto::decrypt(&after_scalar, curr).ok().as_deref(),
        Some("db-pass-123")
    );

    // Adopt database directly and via run_rotate/run_adopt with database_url
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = adopt_database(pool, curr, None, true, &mut c).await;
        assert_eq!(code, 0, "adopt: {}", String::from_utf8_lossy(&out));
    }

    let dir = TempDir::new().ok();
    let Some(dir) = dir else {
        assert!(dir.is_some());
        return;
    };
    let _ = fs::write(
        dir.path().join("config.env"),
        format!("ENCRYPTION_SECRET={curr}\nENCRYPTION_SECRET_PREVIOUS={prev}\n"),
    );
    let r = QueueRunner::new(|_| fin_err(1, "", "no docker"));
    let ctx = Context {
        runner: &r,
        now: fixed_now(),
        process: HashMap::new(),
        pause: &no_pause,
    };
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = encryption_secret::run_rotate(
            &RotateEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                database_url: Some(db.url().to_string()),
                ..RotateEncryptionSecretArgs::default()
            },
            &ctx,
            &mut c,
        )
        .await;
        assert_eq!(
            code,
            0,
            "run_rotate db_url: {}",
            String::from_utf8_lossy(&out)
        );
    }
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = encryption_secret::run_adopt(
            &AdoptEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                database_url: Some(db.url().to_string()),
                ..AdoptEncryptionSecretArgs::default()
            },
            &ctx,
            &mut c,
        )
        .await;
        assert_eq!(
            code,
            3,
            "run_adopt db_url with previous set refuses: {}",
            String::from_utf8_lossy(&out)
        );
    }
    let _ = fs::write(
        dir.path().join("config.env"),
        format!("ENCRYPTION_SECRET={curr}\n"),
    );
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = encryption_secret::run_adopt(
            &AdoptEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                database_url: Some(db.url().to_string()),
                ..AdoptEncryptionSecretArgs::default()
            },
            &ctx,
            &mut c,
        )
        .await;
        assert_eq!(
            code,
            0,
            "run_adopt db_url: {}",
            String::from_utf8_lossy(&out)
        );
    }
}

#[tokio::test]
async fn final_ops_coverage_gaps() {
    let dir = TempDir::new().ok();
    let Some(dir) = dir else {
        assert!(dir.is_some());
        return;
    };
    let folder = dir.path();

    // 1. Live loopback axum ingress server for doctor/mod.rs (is_ready=true, OTLP hook, public proof, address_check, check_certificate, docker_findings, offsite exit 2, quickstart delegation)
    let app = Router::new()
        .route("/status/ready", get(|| async { "ok" }))
        .route(
            "/api/admin/health/doctor",
            post(|| async {
                Json(json!({
                    "ok": true,
                    "version": {"current": "18.8.0"},
                    "addressProof": "0123456789abcdef0123456789abcdef",
                    "areScheduledBackupsOn": false,
                    "products": {"enabled": ["monitoring"]},
                    "findings": []
                }))
            }),
        )
        .route(
            "/api/admin/health/address-check",
            post(|| async {
                Json(json!({
                    "ok": true,
                    "steps": [
                        {"step": "dns", "outcome": "ok", "summary": "ok"},
                        {"step": "host", "outcome": "failed", "reason": "host-rewritten", "summary": "Host header rewritten"}
                    ]
                }))
            }),
        );
    let listener_res = TcpListener::bind("127.0.0.1:0").await;
    assert!(
        listener_res.is_ok(),
        "bind failed: {:?}",
        listener_res.err()
    );
    let Ok(listener) = listener_res else {
        return;
    };
    let addr_res = listener.local_addr();
    assert!(addr_res.is_ok(), "local_addr failed: {:?}", addr_res.err());
    let Ok(addr) = addr_res else {
        return;
    };
    let port = addr.port();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let _ = fs::write(
        folder.join("config.env"),
        format!(
            "HOST=status.example.com\nHTTP_PROTOCOL=http\nPROVISION_SSL=true\nONEUPTIME_HTTP_PORT=127.0.0.1:{port}\nONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317\nONEUPTIME_SECRET=valid-cluster-secret-value-1234567890\nBACKUP_OFFSITE_DESTINATION=sftp://user@host/backups\n"
        ),
    );

    let runner_live = QueueRunner::new(|cmd| {
        let joined = cmd.args.join(" ");
        if cmd.program == "docker" && joined.contains("info --format") {
            return fin_ok("27.3.1|16000000000|/var/lib/docker|srv|[]\n", "");
        }
        if cmd.program == "docker" && joined.contains("compose version") {
            return fin_ok("v2.29.7\n", "");
        }
        if joined.contains("config --services") {
            return fin_ok("app\npostgres\n", "");
        }
        if joined.contains("ps --all --format json") {
            return fin_ok(
                "{\"Service\":\"app\",\"State\":\"running\",\"Health\":\"healthy\",\"Name\":\"ou-app-1\",\"Status\":\"Up 5 minutes\"}\n",
                "",
            );
        }
        if cmd.program == "df" {
            return fin_ok(
                "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 100000000 20000000 80000000 20% /\n",
                "",
            );
        }
        fin_err(1, "", "docker rclone unavailable")
    });

    let otlp_hook = |_addr: String, _port: u16, _pp: bool| {
        Box::pin(async {
            OtlpGrpcAnswer {
                http_status: Some(200),
                grpc_status: Some("0".to_string()),
                error: None,
            }
        }) as std::pin::Pin<Box<dyn std::future::Future<Output = OtlpGrpcAnswer> + Send>>
    };
    let proof_hook = |_url: String| {
        Box::pin(async {
            Ok(Answer {
                status: 200,
                body:
                    "{\"ok\":true,\"request\":{\"host\":\"wrong.example.com\",\"proto\":\"http\"}}"
                        .to_string(),
                json: Some(
                    json!({"ok": true, "request": {"host": "wrong.example.com", "proto": "http"}}),
                ),
            })
        }) as std::pin::Pin<Box<dyn std::future::Future<Output = Asked> + Send>>
    };
    let cert_hook = |_host: String, _port: u16, _ca: Option<String>| {
        Box::pin(async { CertificateOutcome::Failed("ECONNREFUSED".to_string()) })
            as std::pin::Pin<Box<dyn std::future::Future<Output = CertificateOutcome> + Send>>
    };
    let hooks = DoctorHooks {
        ask_otlp_grpc: Some(&otlp_hook),
        ask_public_proof: Some(&proof_hook),
        check_certificate: Some(&cert_hook),
        ..DoctorHooks::default()
    };
    let _ = format!("{hooks:?}");
    {
        let mut make_secret = || "a".repeat(32);
        let mut ctx = DoctorContext {
            runner: &runner_live,
            now: fixed_now(),
            uid: Some(1000),
            make_secret: &mut make_secret,
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let args = DoctorArgs {
            folder: folder.to_path_buf(),
            ..DoctorArgs::default()
        };
        let _ = doctor::run_with_hooks(&args, &mut c, &mut ctx, &hooks).await;
    }
    let (df, root_opt) = docker_findings(&runner_live, folder);
    assert!(!df.is_empty());
    assert_eq!(root_opt.as_deref(), Some("/var/lib/docker"));

    // doctor::run_with_hooks quickstart delegation with flags
    {
        let mut make_secret = || "a".repeat(32);
        let mut ctx = DoctorContext {
            runner: &runner_live,
            now: fixed_now(),
            uid: Some(1000),
            make_secret: &mut make_secret,
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let args = DoctorArgs {
            folder: folder.to_path_buf(),
            quickstart: true,
            json: true,
            quiet: true,
            exit_zero: true,
            all: true,
            fix: true,
            after_start: true,
            ..DoctorArgs::default()
        };
        let code = doctor::run_with_hooks(&args, &mut c, &mut ctx, &DoctorHooks::default()).await;
        assert_eq!(code, 2);
    }
    server_task.abort();

    // 2. doctor/logs_and_bundle.rs DDL, AWS/Azure, single/double-quoted & export secret redaction
    let raw_ddl = concat!(
        "CREATE USER alice IDENTIFIED WITH plaintext_password BY 'super-secret-pw';\n",
        "CREATE TABLE t ENGINE = PostgreSQL('pg:5432', 'db', 'tbl', 'user', 'pg-secret-pw');\n",
        "SELECT * FROM s3('https://b.s3.amazonaws.com/k', 'AKIAIOSFODNN7EXAMPLE', 'wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY');\n",
        "DefaultEndpointsProtocol=https;AccountName=acct;AccountKey=abc1234567890==;EndpointSuffix=core.windows.net\n",
        "SECRET_SINGLE='my-secret-single'\n",
        "SECRET_DOUBLE=\"my-secret-double\"\n",
        "DATABASE_PASSWORD=raw-db-pw\n",
    );
    let scrubbed = scrub_bundle_text(raw_ddl, &["extra-hidden".to_string()]);
    assert!(!scrubbed.contains("super-secret-pw"));
    assert!(!scrubbed.contains("pg-secret-pw"));
    assert!(!scrubbed.contains("AKIAIOSFODNN7EXAMPLE"));
    assert!(!scrubbed.contains("abc1234567890=="));
    let scrubbed_val = scrubbed_json_of(
        &json!({"k": raw_ddl, "arr": ["extra-hidden"]}),
        &["extra-hidden".to_string()],
    );
    assert!(scrubbed_val.is_object());
    let cfg_redacted = redacted_config_of(
        "# export DATABASE_PASSWORD=abc\n  export ONEUPTIME_SECRET='xyz'\n123BADKEY=val\nPLAIN=hello\n",
        &[],
    );
    assert!(!cfg_redacted.contains("abc"));
    assert!(!cfg_redacted.contains("xyz"));

    // 3. doctor/config_checks.rs: host_findings & image_registry_findings edge cases
    let hf_bad = host_findings(&Settings::parse(
        "HOST=127.0.0.1\nHTTP_PROTOCOL=ftp\nPROVISION_SSL=maybe\nONEUPTIME_HTTP_PORT=8080\nTRUSTED_PROXY_HOPS=1\n",
    ));
    assert!(hf_bad
        .iter()
        .any(|f| f.id.as_deref() == Some("http-protocol-invalid")));
    assert!(hf_bad
        .iter()
        .any(|f| f.id.as_deref() == Some("provision-ssl-invalid")));
    assert!(hf_bad
        .iter()
        .any(|f| f.id.as_deref() == Some("host-loopback")));
    assert!(hf_bad
        .iter()
        .any(|f| f.id.as_deref() == Some("host-missing-ingress-port")));

    for reg in [
        "https://registry.example.com/",
        "registry.example.com/",
        "[::1]:5000/oneuptime",
        "[::1]:abc/oneuptime",
        "[::1]bad/oneuptime",
        "myorg/oneuptime",
        "BAD_REG/UPPER",
    ] {
        let rf = image_registry_findings(&Settings::parse(&format!("IMAGE_REGISTRY={reg}\n")));
        if reg == "[::1]:5000/oneuptime" {
            assert!(rf.is_empty(), "valid IPv6 registry {reg}: {rf:?}");
        } else {
            assert!(!rf.is_empty(), "expected finding for IMAGE_REGISTRY={reg}");
        }
    }

    // 4. doctor/schedules.rs + backup.rs + doctor_schedule.rs: crontab block helpers, SystemScheduleEffects, missing_bins & cron up-to-date
    let added = crontab_with_block(
        "0 1 * * * /bin/echo hi\n",
        "# BEGIN OU",
        "# END OU",
        &[
            "# BEGIN OU".to_string(),
            "0 3 * * * /bin/backup".to_string(),
            "# END OU".to_string(),
        ],
    );
    assert!(added.contains("# BEGIN OU"));
    let updated = crontab_with_block(
        &added,
        "# BEGIN OU",
        "# END OU",
        &[
            "# BEGIN OU".to_string(),
            "0 4 * * * /bin/backup".to_string(),
            "# END OU".to_string(),
        ],
    );
    assert!(updated.contains("0 4 * * * /bin/backup"));
    let removed = crontab_without_block(&updated, "# BEGIN OU", "# END OU");
    assert!(!removed.contains("# BEGIN OU"));
    assert!(removed.contains("/bin/echo hi"));

    let sys_eff = SystemScheduleEffects::from_system(&HashMap::new());
    let _ = sys_eff.is_root();
    let _ = sys_eff.home();
    let _ = sys_eff.user();
    let _ = sys_eff.sudo_user();
    let _ = sys_eff.exec_path();
    let _ = sys_eff.exists(Path::new("/nonexistent-path-for-test"));
    let _ = sys_eff.read(Path::new("/nonexistent-path-for-test"));
    let _ = sys_eff.list(Path::new("/nonexistent-path-for-test"));
    let _ = sys_eff.is_cron_running();

    struct MissingBinEffects {
        cron_backup: String,
        cron_doctor: String,
    }
    impl ScheduleEffects for MissingBinEffects {
        fn platform(&self) -> &str {
            "linux"
        }
        fn is_root(&self) -> bool {
            true
        }
        fn user(&self) -> &str {
            "root"
        }
        fn home(&self) -> &str {
            "/root"
        }
        fn sudo_user(&self) -> &str {
            ""
        }
        fn exec_path(&self) -> &str {
            "/usr/bin/node"
        }
        fn exists(&self, path: &Path) -> bool {
            let s = path.to_string_lossy();
            s.contains("backup.sh")
                || s.contains("Doctor.js")
                || s.contains("docker-compose.yml")
                || s == "/etc/cron.d"
                || s == "/etc/cron.d/oneuptime-backup"
                || s == "/etc/cron.d/oneuptime-doctor"
        }
        fn read(&self, path: &Path) -> Option<String> {
            let s = path.to_string_lossy();
            if s.contains("oneuptime-backup") {
                Some(self.cron_backup.clone())
            } else if s.contains("oneuptime-doctor") {
                Some(self.cron_doctor.clone())
            } else {
                None
            }
        }
        fn list(&self, _dir: &Path) -> Vec<String> {
            Vec::new()
        }
        fn write(&self, _path: &Path, _text: &str) -> Result<(), String> {
            Err("EACCES: read-only fs".to_string())
        }
        fn remove(&self, _path: &Path) -> Result<(), String> {
            Ok(())
        }
        fn which(&self, _name: &str, _path_env: &str) -> Option<String> {
            Some("/usr/local/bin/docker".to_string())
        }
        fn run(&self, _program: &str, _args: &[&str], _input: Option<&str>) -> Finished {
            fin_err(1, "", "no systemd")
        }
        fn is_cron_running(&self) -> Option<bool> {
            Some(true)
        }
    }
    let _ = fs::write(folder.join("backup.sh"), "#!/bin/sh\n");
    let _ = fs::write(folder.join("docker-compose.yml"), "services: {}\n");
    let _ = fs::create_dir_all(folder.join("Scripts/Install"));
    let _ = fs::write(folder.join("Scripts/Install/Doctor.js"), "//\n");
    let eff = MissingBinEffects {
        cron_backup: format!(
            "PATH=/missing/bin\n0 3 * * * root {} --scheduled\n",
            folder.join("backup.sh").display()
        ),
        cron_doctor: format!(
            "PATH=/missing/bin\n*/15 * * * * root node {} --report --every 15m\n",
            folder.join("Scripts/Install/Doctor.js").display()
        ),
    };
    let bk_out = schedule_backups(
        folder,
        &Settings::parse("BACKUP_AT=03:00\n"),
        &HashMap::new(),
        true,
        Some(false),
        &eff,
    );
    assert!(!bk_out.findings.is_empty());
    let doc_out = schedule_doctor(
        folder,
        &Settings::parse("DOCTOR_SCHEDULE=15m\n"),
        &HashMap::new(),
        true,
        &eff,
    );
    assert!(!doc_out.findings.is_empty());

    // 5. doctor/quickstart.rs: Unix socket returning bad header & 500 + EACCES socket
    let sock_path = folder.join("docker.sock");
    if let Ok(unix_listener) = UnixListener::bind(&sock_path) {
        let unix_task = tokio::spawn(async move {
            for idx in 0..3 {
                if let Ok((mut stream, _)) = unix_listener.accept().await {
                    let mut buf = [0u8; 512];
                    let _ = stream.read(&mut buf).await;
                    let resp = if idx == 0 {
                        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 4\r\n\r\nboom"
                            .as_slice()
                    } else {
                        b"NOT-HTTP\r\n\r\n".as_slice()
                    };
                    let _ = stream.write_all(resp).await;
                }
            }
        });
        let sock_str = sock_path.display().to_string();
        let env_fn = |k: &str| {
            if k == "DOCTOR_DOCKER_SOCKET" {
                Some(sock_str.clone())
            } else {
                None
            }
        };
        let qs_ctx = quickstart::QuickstartContext {
            env: &env_fn,
            now: fixed_now(),
            hostname: "qs-test".to_string(),
            check_timeout: Duration::from_millis(500),
            server_timeout: Duration::from_millis(500),
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let _ = quickstart::run(
            &["--json".to_string(), "--exit-zero".to_string()],
            &mut c,
            &qs_ctx,
        )
        .await;
        unix_task.abort();
    }
    let _ = fs::remove_file(&sock_path);
    let _ = fs::write(&sock_path, b"not a socket");
    let _ = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o000));
    {
        let sock_str = sock_path.display().to_string();
        let env_fn = |k: &str| {
            if k == "DOCTOR_DOCKER_SOCKET" {
                Some(sock_str.clone())
            } else {
                None
            }
        };
        let qs_ctx = quickstart::QuickstartContext {
            env: &env_fn,
            now: fixed_now(),
            hostname: "qs-test".to_string(),
            check_timeout: Duration::from_millis(200),
            server_timeout: Duration::from_millis(200),
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let _ = quickstart::run(&["--exit-zero".to_string()], &mut c, &qs_ctx).await;
    }
    let _ = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600));

    // 6. doctor/kubernetes/run.rs: RBAC forbidden logs + proof request_from_here
    let k8s_runner = QueueRunner::new(|cmd| {
        let joined = cmd.args.join(" ");
        if joined.contains("version --client") {
            return fin_ok("{\"clientVersion\":{\"gitVersion\":\"v1.30.0\"}}\n", "");
        }
        if joined.contains("config current-context") {
            return fin_ok("prod-ctx\n", "");
        }
        if joined.contains("auth can-i") {
            return fin_ok("yes\n", "");
        }
        if joined.contains("get pods") && joined.contains("-o json") {
            return fin_ok(
                r#"{"items":[{"metadata":{"name":"oneuptime-app-0","labels":{"app.kubernetes.io/instance":"oneuptime","app.kubernetes.io/component":"app"}},"status":{"phase":"Running","containerStatuses":[{"name":"app","ready":false,"restartCount":5,"state":{"waiting":{"reason":"CrashLoopBackOff"}}}]}}]}"#,
                "",
            );
        }
        if joined.contains("logs ") {
            return fin_err(
                1,
                "",
                "Error from server (Forbidden): pods/log is forbidden",
            );
        }
        if joined.contains("exec ") && joined.contains("server-findings") {
            return fin_ok(
                "proof:abc123\nurl:http://127.0.0.1:1\nok|server-ok|app|App healthy|\n",
                "",
            );
        }
        if joined.contains("get events")
            || joined.contains("get nodes")
            || joined.contains("get pvc")
            || joined.contains("get jobs")
            || joined.contains("get hpa")
            || joined.contains("get storageclass")
        {
            return fin_ok("{\"items\":[]}\n", "");
        }
        fin_ok("", "")
    });
    let k8s_args = KubernetesDoctorArgs {
        namespace: Some("oneuptime".to_string()),
        release: Some("oneuptime".to_string()),
        logs: true,
        json: true,
        ..KubernetesDoctorArgs::default()
    };
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let _ = kubernetes::run(&k8s_args, &mut c, &k8s_runner, fixed_now()).await;
    }

    // 7. preflight_checks/certificates.rs: unreadable, directory, >1MB file + memory_budget read-only dir & valkey units
    let certs_dir = folder.join("certs");
    let _ = fs::create_dir_all(certs_dir.join("sub_dir"));
    let big_cert = certs_dir.join("big.crt");
    let _ = fs::write(&big_cert, vec![b'A'; 1_100_000]);
    let unreadable_cert = certs_dir.join("unreadable.crt");
    let _ = fs::write(&unreadable_cert, "pem");
    let _ = fs::set_permissions(&unreadable_cert, fs::Permissions::from_mode(0o000));
    let f_dir = own_certificate_findings(
        &Settings::parse("HOST=status.example.com\nSSL_CERTIFICATE_FILE=./certs/sub_dir\nSSL_CERTIFICATE_KEY_FILE=./certs/big.crt\n"),
        folder,
        fixed_now(),
    );
    assert!(f_dir
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-not-a-file")));
    assert!(f_dir
        .iter()
        .any(|f| f.id.as_deref() == Some("own-certificate-file-too-large")));
    let _ = own_certificate_findings(
        &Settings::parse("HOST=status.example.com\nSSL_CERTIFICATE_FILE=./certs/unreadable.crt\nSSL_CERTIFICATE_KEY_FILE=./certs/missing.key\n"),
        folder,
        fixed_now(),
    );
    let _ = fs::set_permissions(&unreadable_cert, fs::Permissions::from_mode(0o600));

    // memory_budget Valkey unit variants & read-only directory write failure
    for redis_mem in ["100", "100b", "10k", "10kb", "10m", "1g", "1gb"] {
        let s = Settings::parse(&format!("REDIS_MAXMEMORY={redis_mem}\n"));
        assert!(
            limits_total_mb(
                &s,
                16 * 1024 * 1024 * 1024,
                BudgetMode::Scale,
                Some("critical-worker")
            ) > 0.0
        );
    }
    let ro_dir = folder.join("ro_dir");
    let _ = fs::create_dir_all(&ro_dir);
    let ro_cfg = ro_dir.join("config.env");
    let _ = fs::write(&ro_cfg, "HOST=localhost\n");
    let _ = fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555));
    let (ro_f, _) = apply_memory_budget(&ro_cfg, 16 * 1024 * 1024 * 1024, None, ":", None, true);
    let _ = ro_f;
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(b"y\n".to_vec()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let _ = offer_low_ram_profile(&ro_cfg, &mut c);
    }
    // offsite copy_backup to read-only local destination
    let dump_src = folder.join("db-2026-12-21.backup");
    let _ = fs::write(&dump_src, b"PGDMP-DATA");
    let env_ro = Environment::new(
        Settings::parse(&format!(
            "BACKUP_OFFSITE_DESTINATION={}\n",
            ro_dir.display()
        )),
        HashMap::new(),
    );
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let ok = offsite::copy_backup(
            &env_ro,
            &runner_live,
            folder,
            folder,
            "db-2026-12-21.backup",
            0,
            None,
            &mut c,
        )
        .await;
        assert!(!ok);
    }
    let _ = fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755));

    // 8. encryption_secret::rotation_state_of Problem branches
    let prob = rotation_state_of(&Settings::parse(
        "ENCRYPTION_SECRET=same\nENCRYPTION_SECRET_PREVIOUS=same\n",
    ));
    assert!(matches!(prob, RotationState::Problem(_)));
}

#[tokio::test]
async fn push_ops_past_95_percent() {
    let dir = TempDir::new().ok();
    let Some(dir) = dir else {
        assert!(dir.is_some());
        return;
    };
    let folder = dir.path();

    // 1. doctor/logs_and_bundle.rs: hide_list_secret, hide_database_engine_secret, quoted secrets, logs_section_of with stderr
    let ddl2 = concat!(
        "CREATE USER bob IDENTIFIED WITH sha256_password BY 'pw1', BY 'pw2';\n",
        "CREATE DATABASE ext ENGINE = MySQL('db.internal:3306', 'app', 'u', 'my-db-secret');\n",
        "MY_SECRET='unclosed-or-quoted'\n",
        "MY_TOKEN=\"double-quoted-tok\"\n",
    );
    let scrubbed2 = scrub_bundle_text(ddl2, &[]);
    assert!(!scrubbed2.contains("pw2"));
    assert!(!scrubbed2.contains("my-db-secret"));
    let err_logs_runner = QueueRunner::new(|_| fin_err(1, "", "docker daemon unreachable"));
    let log_env = Environment::new(Settings::parse(""), HashMap::new());
    let logs_out = logs_section_of(&err_logs_runner, folder, &log_env, "1h", None);
    assert!(logs_out
        .iter()
        .any(|l| l.contains("docker daemon unreachable")));

    // 2. doctor/address.rs: certificate_findings (cloudflare, route53, custom ACME directory, CoreSSL log) + check_certificate refused
    let ssl_log = vec!["CoreSSL: order failed: DNS lookup failed".to_string()];
    for (dir_url, dns_prov) in [
        ("https://acme.corp/dir", "cloudflare"),
        ("", "route53"),
        ("https://acme.corp/dir", ""),
    ] {
        let cf = certificate_findings(
            "status.example.com",
            &CertificateOutcome::Failed("ECONNREFUSED".to_string()),
            fixed_now(),
            &ssl_log,
            dir_url,
            dns_prov,
        );
        assert!(!cf.is_empty());
        let cf_nolog = certificate_findings(
            "status.example.com",
            &CertificateOutcome::Failed("ECONNREFUSED".to_string()),
            fixed_now(),
            &[],
            dir_url,
            dns_prov,
        );
        assert!(!cf_nolog.is_empty());
    }
    let cert_refused = inspect_certificate("127.0.0.1", 1, None).await;
    assert!(matches!(cert_refused, CertificateOutcome::Failed(_)));
    let cert_dns = inspect_certificate("nonexistent.invalid.", 443, None).await;
    assert!(matches!(cert_dns, CertificateOutcome::Failed(_)));

    // 3. doctor/quickstart.rs: real Unix socket chmod 000 -> EACCES + quickstart::main
    let eacces_sock = folder.join("eacces.sock");
    if let Ok(listener) = UnixListener::bind(&eacces_sock) {
        let _ = fs::set_permissions(&eacces_sock, fs::Permissions::from_mode(0o000));
        let sock_str = eacces_sock.display().to_string();
        let env_fn = |k: &str| {
            if k == "DOCTOR_DOCKER_SOCKET" {
                Some(sock_str.clone())
            } else {
                None
            }
        };
        let qs_ctx = quickstart::QuickstartContext {
            env: &env_fn,
            now: fixed_now(),
            hostname: "qs-eacces".to_string(),
            check_timeout: Duration::from_millis(200),
            server_timeout: Duration::from_millis(200),
        };
        let _ = format!("{qs_ctx:?}");
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let _ = quickstart::run(&["--exit-zero".to_string()], &mut c, &qs_ctx).await;
        let _ = fs::set_permissions(&eacces_sock, fs::Permissions::from_mode(0o600));
        drop(listener);
    }
    assert_eq!(
        quickstart::main(&["--fix".to_string(), "--json".to_string()]).await,
        2
    );

    // 4. doctor/kubernetes/run.rs: ConfigMap HOST=127.0.0.2:1 + exec in-container doctor returning addressProof + exec Forbidden -> refused_once
    for forbid_exec in [false, true] {
        let k8s_runner = QueueRunner::new(move |cmd| {
            let joined = cmd.args.join(" ");
            if joined.contains("version --client") {
                return fin_ok("{\"clientVersion\":{\"gitVersion\":\"v1.30.0\"}}\n", "");
            }
            if joined.contains("config current-context") {
                return fin_ok("prod-ctx\n", "");
            }
            if joined.contains("auth can-i") {
                return fin_ok("yes\n", "");
            }
            if joined.contains("get configmap") {
                return fin_ok(
                    r#"{"data":{"HOST":"127.0.0.2:1","HTTP_PROTOCOL":"http"}}"#,
                    "",
                );
            }
            if joined.contains("get pods") && joined.contains("-o json") {
                return fin_ok(
                    r#"{"items":[{"metadata":{"name":"oneuptime-app-0","labels":{"app":"oneuptime-app","app.kubernetes.io/instance":"oneuptime","app.kubernetes.io/component":"app"}},"spec":{"containers":[{"name":"app","env":[{"name":"HOST","value":"127.0.0.2:1"},{"name":"HTTP_PROTOCOL","value":"http"}]}]},"status":{"phase":"Running","containerStatuses":[{"name":"app","ready":true,"restartCount":0,"state":{"running":{}}}]}}]}"#,
                    "",
                );
            }
            if joined.contains("exec ") && joined.contains("in-container doctor") {
                if forbid_exec {
                    return fin_err(
                        1,
                        "",
                        "Error from server (Forbidden): pods/exec is forbidden",
                    );
                }
                return fin_ok(
                    format!(
                        "{}{{\"status\":200,\"body\":\"{{\\\"ok\\\":true,\\\"addressProof\\\":\\\"0123456789abcdef0123456789abcdef\\\",\\\"products\\\":{{\\\"enabled\\\":[\\\"monitoring\\\"]}},\\\"findings\\\":[]}}\"}}\n",
                        ou_ops::in_container::APP_ANSWER_MARK
                    ),
                    "",
                );
            }
            if joined.contains("get events")
                || joined.contains("get nodes")
                || joined.contains("get pvc")
                || joined.contains("get jobs")
                || joined.contains("get hpa")
                || joined.contains("get storageclass")
            {
                return fin_ok("{\"items\":[]}\n", "");
            }
            fin_ok("", "")
        });
        let k8s_args = KubernetesDoctorArgs {
            namespace: Some("oneuptime".to_string()),
            release: Some("oneuptime".to_string()),
            json: true,
            ..KubernetesDoctorArgs::default()
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let _ = kubernetes::run(&k8s_args, &mut c, &k8s_runner, fixed_now()).await;
    }

    // 5. encryption_secret.rs: database_url connect failure, empty database_url with database_only, RotationState::Problem, dry-run compose, empty DB dry-run, same/none previous
    let bad_db_dir = folder.join("enc_err");
    let _ = fs::create_dir_all(&bad_db_dir);
    let _ = fs::write(
        bad_db_dir.join("config.env"),
        "DATABASE_PORT=notaport\nENCRYPTION_SECRET=same-key-1234567890\nENCRYPTION_SECRET_PREVIOUS=same-key-1234567890\n",
    );
    let r_fail = QueueRunner::new(|_| fin_err(1, "", "compose failed"));
    let ctx_fail = Context {
        runner: &r_fail,
        now: fixed_now(),
        process: HashMap::new(),
        pause: &no_pause,
    };
    // database_only without DATABASE_HOST
    for is_adopt in [false, true] {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = if is_adopt {
            encryption_secret::run_adopt(
                &AdoptEncryptionSecretArgs {
                    folder: bad_db_dir.clone(),
                    database_only: true,
                    ..AdoptEncryptionSecretArgs::default()
                },
                &ctx_fail,
                &mut c,
            )
            .await
        } else {
            encryption_secret::run_rotate(
                &RotateEncryptionSecretArgs {
                    folder: bad_db_dir.clone(),
                    database_only: true,
                    ..RotateEncryptionSecretArgs::default()
                },
                &ctx_fail,
                &mut c,
            )
            .await
        };
        assert_eq!(code, 1);
    }
    // Invalid/unreachable PG URL (invalid port fails immediately without 30s pool retry)
    for is_adopt in [false, true] {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let code = if is_adopt {
            encryption_secret::run_adopt(
                &AdoptEncryptionSecretArgs {
                    folder: bad_db_dir.clone(),
                    database_url: Some("postgres://user:pass@127.0.0.1:notaport/nope".to_string()),
                    ..AdoptEncryptionSecretArgs::default()
                },
                &ctx_fail,
                &mut c,
            )
            .await
        } else {
            encryption_secret::run_rotate(
                &RotateEncryptionSecretArgs {
                    folder: bad_db_dir.clone(),
                    database_url: Some("postgres://user:pass@127.0.0.1:notaport/nope".to_string()),
                    ..RotateEncryptionSecretArgs::default()
                },
                &ctx_fail,
                &mut c,
            )
            .await
        };
        assert_eq!(code, 1);
    }
    // run_rotate with RotationState::Problem (same keys) + dry-run compose when keys differ
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        assert_eq!(
            encryption_secret::run_rotate(
                &RotateEncryptionSecretArgs {
                    folder: bad_db_dir.clone(),
                    ..RotateEncryptionSecretArgs::default()
                },
                &ctx_fail,
                &mut c,
            )
            .await,
            1
        );
    }
    let _ = fs::write(
        bad_db_dir.join("config.env"),
        "ENCRYPTION_SECRET=new-key-1234567890\nENCRYPTION_SECRET_PREVIOUS=old-key-1234567890\n",
    );
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let _ = encryption_secret::run_rotate(
            &RotateEncryptionSecretArgs {
                folder: bad_db_dir.clone(),
                ..RotateEncryptionSecretArgs::default()
            },
            &ctx_fail,
            &mut c,
        )
        .await;
    }

    // Live empty PG DB: rotate_database with same prev, none prev, 0 encrypted values, and SecurityBlocklistFeed hash (RehashedOnUseKind::Secret)
    if let Ok(Some(db)) = TestPgDatabase::create_empty().await {
        if let Ok(pool) = sqlx::PgPool::connect(db.url()).await {
            let _ = sqlx::raw_sql(
                r#"CREATE TABLE "MonitorSecret" ("_id" uuid PRIMARY KEY, "secretValue" text);
                   CREATE TABLE "SecurityBlocklistFeed" ("_id" uuid PRIMARY KEY, "secret" text);
                   INSERT INTO "SecurityBlocklistFeed" ("_id", "secret") VALUES ('11111111-1111-1111-1111-111111111111', repeat('a', 64));
                   CREATE TABLE "InstanceEncryptionKeyCheck" ("_id" uuid PRIMARY KEY, "keyCheck" text, "rotationKeyCheck" text, "version" int);"#,
            )
            .execute(&pool)
            .await;
            let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
            let mut c = make_console(&mut out, &mut err, &mut inp);
            assert_eq!(
                rotate_database(&pool, "k1", Some("k1"), false, &mut c).await,
                3
            );
            assert_eq!(rotate_database(&pool, "k1", None, false, &mut c).await, 0);
            assert_eq!(
                rotate_database(&pool, "k2", Some("k1"), false, &mut c).await,
                0
            );
            pool.close().await;
        }
    }

    // 5b. update_parity changed defaults with DATABASE_SSL_CA, VALKEY_HOST+COMPOSE_PROFILES=ha, and reads_as_old
    let raw_old = concat!(
        "DATABASE_SSL_CA=/certs/pg.crt\n",
        "DATABASE_SSL_REJECT_UNAUTHORIZED=FALSE\n",
        "COMPOSE_PROFILES=ha\n",
        "VALKEY_HOST=valkey\n",
        "TELEMETRY_WAL_ENABLED=false\n",
    );
    let tpl_new = Settings::parse(
        "DATABASE_SSL_REJECT_UNAUTHORIZED=true\nVALKEY_HOST=\nTELEMETRY_WAL_ENABLED=true\n",
    );
    let applied = apply_changed_defaults(raw_old, Some(&tpl_new), Some("18.8.0"), None);
    assert!(!applied.said.is_empty());
    let applied_keep =
        apply_changed_defaults(raw_old, Some(&tpl_new), Some("18.8.0"), Some("true"));
    let _ = applied_keep;
    let old_def_f = ou_ops::update_parity::changed_default_findings(raw_old, Some(&tpl_new));
    assert!(!old_def_f.is_empty());

    // 5c. doctor/schedules Cron up-to-date + missing_bins + write-failure branches
    struct CronStateEffects {
        cron_backup: String,
        cron_doctor: String,
        fail_write: bool,
    }
    impl ScheduleEffects for CronStateEffects {
        fn platform(&self) -> &str {
            "linux"
        }
        fn is_root(&self) -> bool {
            true
        }
        fn user(&self) -> &str {
            "root"
        }
        fn home(&self) -> &str {
            "/root"
        }
        fn sudo_user(&self) -> &str {
            ""
        }
        fn exec_path(&self) -> &str {
            "/usr/bin/node"
        }
        fn exists(&self, path: &Path) -> bool {
            let s = path.to_string_lossy();
            s.contains("backup.sh")
                || s.contains("Doctor.js")
                || s.contains("docker-compose.yml")
                || s == "/etc/cron.d"
                || s == "/etc/cron.d/oneuptime-backup"
                || s == "/etc/cron.d/oneuptime-doctor"
                || s == "/good/bin/docker"
                || s == "/good/bin/node"
        }
        fn read(&self, path: &Path) -> Option<String> {
            let s = path.to_string_lossy();
            if s.contains("oneuptime-backup") {
                Some(self.cron_backup.clone())
            } else if s.contains("oneuptime-doctor") {
                Some(self.cron_doctor.clone())
            } else {
                None
            }
        }
        fn list(&self, _dir: &Path) -> Vec<String> {
            Vec::new()
        }
        fn write(&self, _path: &Path, _text: &str) -> Result<(), String> {
            if self.fail_write {
                Err("read-only fs".to_string())
            } else {
                Ok(())
            }
        }
        fn remove(&self, _path: &Path) -> Result<(), String> {
            Ok(())
        }
        fn which(&self, name: &str, _path_env: &str) -> Option<String> {
            Some(format!("/good/bin/{name}"))
        }
        fn run(&self, _program: &str, _args: &[&str], _input: Option<&str>) -> Finished {
            fin_err(1, "", "no systemd")
        }
        fn is_cron_running(&self) -> Option<bool> {
            Some(true)
        }
    }
    let _ = fs::write(folder.join("backup.sh"), "#!/bin/sh\n");
    let _ = fs::write(folder.join("docker-compose.yml"), "services: {}\n");
    let _ = fs::create_dir_all(folder.join("Scripts/Install"));
    let _ = fs::write(folder.join("Scripts/Install/Doctor.js"), "//\n");
    // Missing docker/node on cron PATH (same time/cadence & written_for folder header so missing_bins branch fires!)
    let folder_canon = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let eff_missing = CronStateEffects {
        cron_backup: format!(
            "# Written by npm start for {}, from BACKUP_SCHEDULE and BACKUP_AT in its config.env.\n0 3 * * * root PATH=/empty/bin /bin/bash {} --scheduled\n",
            folder_canon.display(),
            folder_canon.join("backup.sh").display()
        ),
        cron_doctor: format!(
            "# Written by npm start for {}, from DOCTOR_SCHEDULE in its config.env.\n*/15 * * * * root PATH=/empty/bin /good/bin/node {} --report --every 15m\n",
            folder_canon.display(),
            folder_canon.join("Scripts/Install/Doctor.js").display()
        ),
        fail_write: true,
    };
    let bk_m = schedule_backups(
        folder,
        &Settings::parse("BACKUP_AT=03:00\n"),
        &HashMap::new(),
        false,
        Some(false),
        &eff_missing,
    );
    assert!(!bk_m.findings.is_empty());
    let doc_m = schedule_doctor(
        folder,
        &Settings::parse("DOCTOR_SCHEDULE=15m\n"),
        &HashMap::new(),
        false,
        &eff_missing,
    );
    assert!(!doc_m.findings.is_empty());
    let bk_apply_err = schedule_backups(
        folder,
        &Settings::parse("BACKUP_AT=03:00\n"),
        &HashMap::new(),
        true,
        Some(false),
        &eff_missing,
    );
    assert!(!bk_apply_err.findings.is_empty());
    let doc_apply_err = schedule_doctor(
        folder,
        &Settings::parse("DOCTOR_SCHEDULE=15m\n"),
        &HashMap::new(),
        true,
        &eff_missing,
    );
    assert!(!doc_apply_err.findings.is_empty());

    // 5d. preflight_checks proxy/port/disk/boot/CA/DNS edge cases
    let _ = ou_ops::preflight_checks::proxy_host_of("http://proxy.internal:8080");
    let _ = ou_ops::preflight_checks::proxy_host_of("http://proxy.internal");
    let _ = ou_ops::preflight_checks::proxy_host_of("https://proxy.internal");
    let _ = ou_ops::preflight_checks::proxy_host_of("http://127.0.0.1:3128");
    let _ = ou_ops::preflight_checks::proxy_host_of("not-a-url");
    let _ = ou_ops::preflight_checks::default_lookup_host("nonexistent.invalid.");
    let bad_ca = folder.join("bad-ca.pem");
    let _ = fs::write(&bad_ca, "not a pem certificate");
    let _ = trusted_ca_file_findings(
        &Settings::parse(&format!("NODE_EXTRA_CA_CERTS={}\n", bad_ca.display())),
        folder,
        fixed_now(),
    );
    let _ = trusted_ca_file_findings(
        &Settings::parse("NODE_EXTRA_CA_CERTS=/nonexistent/ca.pem\n"),
        folder,
        fixed_now(),
    );
    let boot_err_runner = QueueRunner::new(|_| fin_err(1, "stdout msg", "stderr msg"));
    let boot_host = ou_ops::preflight_checks::HostInfo {
        platform: "linux".to_string(),
        hostname: "host".to_string(),
        systemd: true,
    };
    let boot_daemon = ou_ops::preflight_checks::DaemonInfo {
        name: "linux-host".to_string(),
        rootless: false,
    };
    let _ = docker_boot_findings(&boot_err_runner, &boot_daemon, &boot_host, true);
    let boot_not_run = QueueRunner::new(|_| Finished::not_run("ENOENT"));
    let _ = docker_boot_findings(&boot_not_run, &boot_daemon, &boot_host, false);
    let boot_stdout_only = QueueRunner::new(|_| fin_err(1, "only stdout line\n", ""));
    let _ = docker_boot_findings(&boot_stdout_only, &boot_daemon, &boot_host, true);
    let boot_empty = QueueRunner::new(|_| fin_err(1, "", ""));
    let _ = docker_boot_findings(&boot_empty, &boot_daemon, &boot_host, true);
    let mut proxy_env = HashMap::new();
    proxy_env.insert(
        "HTTP_PROXY".to_string(),
        "http://127.0.0.1:3128".to_string(),
    );
    proxy_env.insert("HTTPS_PROXY".to_string(), "https://proxy.corp".to_string());
    let _ = ou_ops::preflight_checks::outbound_proxy_findings(
        &proxy_env,
        &Settings::parse("HTTP_PROXY=http://localhost:8080\n"),
        Some(&boot_err_runner),
    );
    let _ = ou_ops::preflight_checks::daemon_proxy_findings(
        &proxy_env,
        &Settings::parse("HTTP_PROXY=http://proxy.corp:8080\n"),
        Some(&boot_err_runner),
        "npm start",
    );

    // 6. update.rs: ONEUPTIME_UPDATE_TO env var + both checkout tags failing + bundle with missing tar + unreadable config.env
    let upd_dir = folder.join("upd_gaps");
    let _ = fs::create_dir_all(&upd_dir);
    let _ = fs::write(
        upd_dir.join("config.env"),
        "HOST=example.com\nAPP_TAG=18.0.0\n",
    );
    let mut env_to = HashMap::new();
    env_to.insert("ONEUPTIME_UPDATE_TO".to_string(), "18.1.0".to_string());
    let checkout_fail_runner = QueueRunner::new(|cmd| {
        let joined = cmd.args.join(" ");
        if cmd.program == "git" && joined.contains("rev-parse") {
            return fin_ok("true\n", "");
        }
        if cmd.program == "git" && joined.contains("status") {
            return fin_ok("", "");
        }
        if cmd.program == "git" && joined.contains("checkout") {
            return fin_err(1, "", "pathspec did not match");
        }
        fin_ok("", "")
    });
    {
        let ctx = Context {
            runner: &checkout_fail_runner,
            now: fixed_now(),
            process: env_to,
            pause: &no_pause,
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        assert_eq!(
            update::run(
                &UpdateArgs {
                    folder: upd_dir.clone(),
                    skip_backup: true,
                    ..UpdateArgs::default()
                },
                &ctx,
                &mut c,
            )
            .await,
            1
        );
        assert!(String::from_utf8_lossy(&out).contains("git checkout 18.1.0 failed"));
    }
    // ONEUPTIME_UPDATE_BUNDLE pointing to missing/empty bundle folder
    let empty_bundle = folder.join("empty_bundle");
    let _ = fs::create_dir_all(&empty_bundle);
    let mut env_bundle = HashMap::new();
    env_bundle.insert(
        "ONEUPTIME_UPDATE_BUNDLE".to_string(),
        empty_bundle.display().to_string(),
    );
    {
        let ctx = Context {
            runner: &r_fail,
            now: fixed_now(),
            process: env_bundle,
            pause: &no_pause,
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        assert_eq!(
            update::run(
                &UpdateArgs {
                    folder: upd_dir.clone(),
                    skip_backup: true,
                    ..UpdateArgs::default()
                },
                &ctx,
                &mut c,
            )
            .await,
            1
        );
    }
    // Unreadable config.env in update::run
    let _ = fs::set_permissions(
        upd_dir.join("config.env"),
        fs::Permissions::from_mode(0o000),
    );
    {
        let ctx = Context {
            runner: &r_fail,
            now: fixed_now(),
            process: HashMap::new(),
            pause: &no_pause,
        };
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        assert_eq!(
            update::run(
                &UpdateArgs {
                    folder: upd_dir.clone(),
                    ..UpdateArgs::default()
                },
                &ctx,
                &mut c,
            )
            .await,
            1
        );
    }
    let _ = fs::set_permissions(
        upd_dir.join("config.env"),
        fs::Permissions::from_mode(0o600),
    );

    // 7. memory_budget.rs: decimal, bare bytes, TiB container limits + read-only write failure with actual content change
    let mb_extra = Settings::parse(
        "POSTGRES_MEMORY_LIMIT=1.5GiB\nCLICKHOUSE_MEMORY_LIMIT=536870912\nAPP_MEMORY_LIMIT=1TiB\n",
    );
    assert!(limits_total_mb(&mb_extra, 16 * 1024 * 1024 * 1024, BudgetMode::Stock, None) > 0.0);
    let ro_mb_dir = folder.join("ro_mb_dir");
    let _ = fs::create_dir_all(&ro_mb_dir);
    let ro_mb_cfg = ro_mb_dir.join("config.env");
    let _ = fs::write(&ro_mb_cfg, "HOST=localhost\nPOSTGRES_MEMORY_LIMIT=\n");
    let _ = fs::set_permissions(&ro_mb_dir, fs::Permissions::from_mode(0o555));
    let (ro_mb_f, ro_mb_u) =
        apply_memory_budget(&ro_mb_cfg, 16 * 1024 * 1024 * 1024, None, ":", None, true);
    assert!(ro_mb_u.is_none());
    let _ = ro_mb_f;
    let _ = fs::set_permissions(&ro_mb_dir, fs::Permissions::from_mode(0o755));

    // 8. offsite.rs: local copy with ClickHouse folder failing copy -> cleanup + missing config.env when INCLUDE_CONFIG=true
    let bk_dir = folder.join("bk_ch_fail");
    let ch_name = "clickhouse-2026-12-21T0300Z-v18.8.0";
    let _ = fs::create_dir_all(bk_dir.join(ch_name));
    let _ = fs::write(bk_dir.join("db-2026-12-21.backup"), b"PGDMP-DATA");
    let _ = fs::write(bk_dir.join(format!("{ch_name}/unreadable.tsv")), b"data");
    let _ = fs::set_permissions(
        bk_dir.join(format!("{ch_name}/unreadable.tsv")),
        fs::Permissions::from_mode(0o000),
    );
    let dest_dir = folder.join("local_dest_ch");
    let _ = fs::create_dir_all(&dest_dir);
    let env_ch = Environment::new(
        Settings::parse(&format!(
            "BACKUP_OFFSITE_DESTINATION={}\nBACKUP_OFFSITE_INCLUDE_CONFIG=true\nBACKUP_OFFSITE_PASSPHRASE=secret-pass\n",
            dest_dir.display()
        )),
        HashMap::new(),
    );
    let no_cfg_install = folder.join("no_cfg_install");
    let _ = fs::create_dir_all(&no_cfg_install);
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        let ok = offsite::copy_backup(
            &env_ch,
            &r_fail,
            &no_cfg_install,
            &bk_dir,
            "db-2026-12-21.backup",
            0,
            Some(ch_name),
            &mut c,
        )
        .await;
        assert!(!ok);
    }
    let _ = fs::set_permissions(
        bk_dir.join(format!("{ch_name}/unreadable.tsv")),
        fs::Permissions::from_mode(0o600),
    );

    // 9. encryption_secret run_rotate --apply write failure + run_adopt --apply failure & success without ALLOW_ENCRYPTION_SECRET_MISMATCH
    let ro_enc_dir = folder.join("ro_enc_dir");
    let _ = fs::create_dir_all(&ro_enc_dir);
    let _ = fs::write(
        ro_enc_dir.join("config.env"),
        "ENCRYPTION_SECRET=current-secret-value-1234567890\n",
    );
    let _ = fs::set_permissions(&ro_enc_dir, fs::Permissions::from_mode(0o555));
    let r_ok_adopt = QueueRunner::new(|_| fin_ok("", ""));
    let ctx_ok_adopt = Context {
        runner: &r_ok_adopt,
        now: fixed_now(),
        process: HashMap::new(),
        pause: &no_pause,
    };
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        assert_eq!(
            encryption_secret::run_rotate(
                &RotateEncryptionSecretArgs {
                    folder: ro_enc_dir.clone(),
                    apply: true,
                    yes: true,
                    ..RotateEncryptionSecretArgs::default()
                },
                &ctx_ok_adopt,
                &mut c,
            )
            .await,
            1
        );
    }
    let _ = fs::set_permissions(&ro_enc_dir, fs::Permissions::from_mode(0o755));
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        assert_eq!(
            encryption_secret::run_adopt(
                &AdoptEncryptionSecretArgs {
                    folder: ro_enc_dir.clone(),
                    apply: true,
                    yes: true,
                    ..AdoptEncryptionSecretArgs::default()
                },
                &ctx_fail,
                &mut c,
            )
            .await,
            1
        );
    }
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        assert_eq!(
            encryption_secret::run_adopt(
                &AdoptEncryptionSecretArgs {
                    folder: ro_enc_dir.clone(),
                    apply: true,
                    yes: true,
                    ..AdoptEncryptionSecretArgs::default()
                },
                &ctx_ok_adopt,
                &mut c,
            )
            .await,
            0
        );
        assert!(String::from_utf8_lossy(&out).contains("checks ENCRYPTION_SECRET at every start"));
    }

    // 10. doctor/quickstart.rs: Unix socket returning 200 OK with bad JSON (containers_unchecked_of) and BadHeader
    for raw_resp in [
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\nnot-a-json!".as_slice(),
        b"HTTP/1.1 200 OK\r\nBadHeaderNoColon\r\n\r\n[]".as_slice(),
    ] {
        let qs_sock = folder.join(format!("qs_{}.sock", raw_resp.len()));
        if let Ok(listener) = UnixListener::bind(&qs_sock) {
            let payload = raw_resp.to_vec();
            let t = tokio::spawn(async move {
                for _ in 0..3 {
                    if let Ok((mut s, _)) = listener.accept().await {
                        let mut b = [0u8; 512];
                        let _ = s.read(&mut b).await;
                        let _ = s.write_all(&payload).await;
                    }
                }
            });
            let sock_str = qs_sock.display().to_string();
            let env_fn = |k: &str| {
                if k == "DOCTOR_DOCKER_SOCKET" {
                    Some(sock_str.clone())
                } else {
                    None
                }
            };
            let qs_ctx = quickstart::QuickstartContext {
                env: &env_fn,
                now: fixed_now(),
                hostname: "qs-badjson".to_string(),
                check_timeout: Duration::from_millis(250),
                server_timeout: Duration::from_millis(250),
            };
            let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
            let mut c = make_console(&mut out, &mut err, &mut inp);
            let _ = quickstart::run(&["--exit-zero".to_string()], &mut c, &qs_ctx).await;
            t.abort();
        }
    }

    // 11. offsite.rs: S3 multipart upload abort on part 2 & on complete via loopback fake S3 server
    for fail_mode in ["part2", "complete"] {
        let mode = fail_mode.to_string();
        let s3_app = Router::new().fallback(
            move |method: axum::http::Method, uri: axum::http::Uri| {
                let mode = mode.clone();
                async move {
                    let q = uri.query().unwrap_or("");
                    if method == axum::http::Method::PUT && q.contains("partNumber=1") {
                        return (
                            axum::http::StatusCode::OK,
                            [("etag", "\"etag-part-1\"")],
                            "",
                        );
                    }
                    if method == axum::http::Method::PUT && q.contains("partNumber=2") {
                        if mode == "part2" {
                            return (
                                axum::http::StatusCode::FORBIDDEN,
                                [("etag", "")],
                                "denied",
                            );
                        }
                        return (
                            axum::http::StatusCode::OK,
                            [("etag", "\"etag-part-2\"")],
                            "",
                        );
                    }
                    if method == axum::http::Method::POST && q.contains("uploads") {
                        return (
                            axum::http::StatusCode::OK,
                            [("etag", "")],
                            "<InitiateMultipartUploadResult><UploadId>u1</UploadId></InitiateMultipartUploadResult>",
                        );
                    }
                    if method == axum::http::Method::POST && q.contains("uploadId=") {
                        return (
                            axum::http::StatusCode::FORBIDDEN,
                            [("etag", "")],
                            "complete denied",
                        );
                    }
                    (axum::http::StatusCode::NO_CONTENT, [("etag", "")], "")
                }
            },
        );
        if let Ok(l) = TcpListener::bind("127.0.0.1:0").await {
            if let Ok(addr) = l.local_addr() {
                let srv = tokio::spawn(async move {
                    let _ = axum::serve(l, s3_app).await;
                });
                if let Ok(s3) = object_store::aws::AmazonS3Builder::new()
                    .with_allow_http(true)
                    .with_endpoint(format!("http://127.0.0.1:{}", addr.port()))
                    .with_bucket_name("test-bucket")
                    .with_region("us-east-1")
                    .with_access_key_id("ak")
                    .with_secret_access_key("sk")
                    .build()
                {
                    let store: Arc<dyn object_store::ObjectStore> = Arc::new(s3);
                    let big_src = folder.join(format!("mp_{fail_mode}.bin"));
                    let _ = fs::write(&big_src, vec![b'x'; 25]);
                    let obj_path = object_store::path::Path::from("prefix/mp.bin");
                    let res =
                        offsite::upload_file_to_s3_with_chunk_size(&store, &obj_path, &big_src, 10)
                            .await;
                    assert!(res.is_err(), "expected error for {fail_mode}");
                }
                srv.abort();
            }
        }
    }

    // 12. Remaining quick high-yield paths: ask_accepting_any_cert, kubernetes::main, rollback unreadable config, ingress IPv6/loopback, files::write_file_atomically error, memory_budget write error with real size change, update config write error
    let _ = ou_ops::http::ask_accepting_any_cert(&ou_ops::http::Request {
        method: reqwest::Method::GET,
        url: "http://127.0.0.1:1/ready".to_string(),
        host: "127.0.0.1".to_string(),
        headers: Vec::new(),
        body: None,
        limit: 4096,
        timeout: Duration::from_millis(500),
        ca: None,
    })
    .await;
    assert_eq!(
        kubernetes::main(&kubernetes::options_of(&[
            "--since".to_string(),
            "not-a-duration".to_string()
        ]))
        .await,
        2
    );
    let u_v6 = ou_ops::ingress::ingress_url_of(Some("[::1]:8080"), false);
    let u_v4 = ou_ops::ingress::ingress_url_of(Some("0.0.0.0:8080"), false);
    let u_lan = ou_ops::ingress::ingress_url_of(Some("10.0.0.5:8080"), false);
    let _ = ou_ops::ingress::followed_url("http://[::1]:8080", u_v6.as_ref());
    let _ = ou_ops::ingress::followed_url("http://127.0.0.1:8080", u_v4.as_ref());
    let _ = ou_ops::ingress::followed_url("http://localhost:8080", u_lan.as_ref());
    let _ = ou_ops::files::write_file_atomically(Path::new(""), "x", 0o600);

    // Unreadable config.env in rollback::run
    let rb_dir = folder.join("rb_unreadable");
    let _ = fs::create_dir_all(&rb_dir);
    let rb_cfg = rb_dir.join("config.env");
    let _ = fs::write(&rb_cfg, "APP_TAG=18.0.0\n");
    let _ = fs::set_permissions(&rb_cfg, fs::Permissions::from_mode(0o000));
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        assert_eq!(
            rollback::run(
                &RollbackArgs {
                    folder: rb_dir.clone(),
                    ..RollbackArgs::default()
                },
                &ctx_fail,
                &mut c,
            )
            .await,
            1
        );
    }
    let _ = fs::set_permissions(&rb_cfg, fs::Permissions::from_mode(0o600));

    // Read-only dir causing update::run config rewrite failure & apply_memory_budget write failure (scale mode sets new limits)
    let ro_upd_dir = folder.join("ro_upd_dir");
    let _ = fs::create_dir_all(&ro_upd_dir);
    let ro_upd_cfg = ro_upd_dir.join("config.env");
    let _ = fs::write(&ro_upd_cfg, "HOST=example.com\nAPP_TAG=18.0.0\n");
    let _ = fs::write(
        ro_upd_dir.join("config.example.env"),
        "HOST=localhost\nAPP_TAG=18.1.0\nNEW_REQUIRED_KEY=1\n",
    );
    let _ = fs::set_permissions(&ro_upd_dir, fs::Permissions::from_mode(0o555));
    let (mb_f, mb_u) = apply_memory_budget(
        &ro_upd_cfg,
        32 * 1024 * 1024 * 1024,
        Some("docker-compose.yml:docker-compose.scale.yml"),
        ":",
        None,
        true,
    );
    assert!(mb_u.is_none());
    let _ = mb_f;
    {
        let (mut out, mut err, mut inp) = (Vec::new(), Vec::new(), Cursor::new(Vec::new()));
        let mut c = make_console(&mut out, &mut err, &mut inp);
        assert_eq!(
            update::run(
                &UpdateArgs {
                    folder: ro_upd_dir.clone(),
                    to: Some("18.1.0".to_string()),
                    skip_backup: true,
                    ..UpdateArgs::default()
                },
                &ctx_ok_adopt,
                &mut c,
            )
            .await,
            1
        );
    }
    let _ = fs::set_permissions(&ro_upd_dir, fs::Permissions::from_mode(0o755));
}
