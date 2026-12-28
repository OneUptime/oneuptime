//! Comprehensive tests for `memory_budget.rs`, `rollback.rs`, `upgrade_postgres.rs`,
//! `update.rs`, `update_parity.rs`, and `encryption_secret/{mod,rotation}.rs`.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use ou_ops::encryption_secret::{
    adopt_database, rotate_database, run_adopt, run_rotate, AdoptEncryptionSecretArgs,
    RotateEncryptionSecretArgs,
};
use ou_ops::memory_budget::{
    apply_memory_budget, below_minimum_advice, budget_findings, is_low_ram_on,
    is_low_ram_undecided, low_ram_answer_of, low_ram_answered_contents, offer_low_ram_profile,
    out_of_memory_advice, size_memory_budget, BudgetMode, LowRamAnswer,
};
use ou_ops::rollback::{run as run_rollback, RollbackArgs};
use ou_ops::runner::{Command, Finished, Runner};
use ou_ops::settings::{Environment, Settings};
use ou_ops::update::{run as run_update, UpdateArgs};
use ou_ops::upgrade_postgres::{
    major_of, row_count_differences, row_counts_of, run as run_upgrade_postgres,
    uses_bundled_postgres, UpgradePostgresArgs,
};
use ou_testkit::{execute_admin, TestPgDatabase};
use serde_json::json;

use crate::common::{oneuptime_that_answers, FakeRunner, Terminal, TestResult};
use crate::world::context;

struct PatternRunner(Vec<(String, Finished)>);

impl PatternRunner {
    fn new(rules: Vec<(&str, Finished)>) -> Self {
        Self(rules.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }
}

impl Runner for PatternRunner {
    fn run(&self, command: &Command) -> Finished {
        let shown = command.shown();
        for (needle, res) in &self.0 {
            if shown.contains(needle.as_str()) {
                return res.clone();
            }
        }
        Finished::exited(0, "")
    }
}

#[test]
fn memory_budget_covers_sizing_emptying_over_limit_held_and_low_ram_offer() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cfg = dir.path().join("config.env");

    // 1. apply_memory_budget: low-ram override skipped, missing file warns
    assert!(apply_memory_budget(
        &cfg,
        8 * 1024 * 1024 * 1024,
        Some("docker-compose.yml:docker-compose.low-ram.yml"),
        ":",
        None,
        true,
    )
    .0
    .is_empty());
    let (miss_f, _) = apply_memory_budget(&cfg, 8 * 1024 * 1024 * 1024, None, ":", None, true);
    assert_eq!(miss_f[0].id.as_deref(), Some("memory-budget-write-failed"));

    // 2. Standard 8 GB sizing + heap emptying + held probe-1 limit (GLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY)
    fs::write(
        &cfg,
        "APP_NODE_MAX_HEAP_MB=4096\nGLOBAL_PROBE_1_SYNTHETIC_MONITOR_MAX_CONCURRENCY=4\nONEUPTIME_MEMORY_BUDGET_BYTES=8589934592\n",
    )?;
    let (f8, updated) = apply_memory_budget(&cfg, 8 * 1024 * 1024 * 1024, None, ":", None, true);
    assert!(updated.is_some());
    assert!(f8
        .iter()
        .any(|f| f.id.as_deref() == Some("memory-budget-sized")));
    assert!(f8
        .iter()
        .any(|f| f.id.as_deref() == Some("memory-budget-probe-limit-held")));

    // 3. Resize when RAM moves from 8 GB -> 12 GB, then empty when >= 16 GB (moved & unmoved)
    let (f12, _) = apply_memory_budget(&cfg, 12 * 1024 * 1024 * 1024, None, ":", None, true);
    assert!(f12.iter().any(|f| f.message.contains("sized them again")));

    let (f32, _) = apply_memory_budget(&cfg, 32 * 1024 * 1024 * 1024, None, ":", None, true);
    assert!(f32
        .iter()
        .any(|f| f.id.as_deref() == Some("memory-budget-emptied")));

    // 4. Below-recommended (<50%) & over-budget (above recommended, crowded scale replicas, scale < 16GB)
    let raw_low = "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=100000000\nVALKEY_MAX_MEMORY=50mb\n";
    let sized_low = size_memory_budget(raw_low, 8 * 1024 * 1024 * 1024, BudgetMode::Stock, None);
    let f_low = budget_findings(
        &sized_low,
        8 * 1024 * 1024 * 1024,
        BudgetMode::Stock,
        &Settings::parse(&sized_low.contents),
        None,
        true,
    );
    assert!(f_low
        .iter()
        .any(|f| f.id.as_deref() == Some("memory-budget-below-recommended")));

    let raw_over = "CLICKHOUSE_MAX_SERVER_MEMORY_USAGE=20000000000\nVALKEY_MAX_MEMORY=10gb\nGLOBAL_PROBE_1_MEMORY_LIMIT=1g\n";
    let sized_over = size_memory_budget(raw_over, 8 * 1024 * 1024 * 1024, BudgetMode::Stock, None);
    let f_over = budget_findings(
        &sized_over,
        8 * 1024 * 1024 * 1024,
        BudgetMode::Stock,
        &Settings::parse(&sized_over.contents),
        None,
        true,
    );
    assert!(f_over
        .iter()
        .any(|f| f.id.as_deref() == Some("memory-budget-over-limit")));

    // Scale mode with crowded replicas & scale mode on <16 GB
    let raw_crowded = "WORKER_REPLICAS=40\n";
    let sized_crowd = size_memory_budget(
        raw_crowded,
        16 * 1024 * 1024 * 1024,
        BudgetMode::Scale,
        Some("worker"),
    );
    let f_crowd = budget_findings(
        &sized_crowd,
        16 * 1024 * 1024 * 1024,
        BudgetMode::Scale,
        &Settings::parse(&sized_crowd.contents),
        Some("worker"),
        true,
    );
    assert!(f_crowd
        .iter()
        .any(|f| f.id.as_deref() == Some("memory-budget-over-limit")
            && f.message.contains("WORKER_REPLICAS=40")));

    let sized_scale_small = size_memory_budget("", 4 * 1024 * 1024 * 1024, BudgetMode::Scale, None);
    let f_scale_small = budget_findings(
        &sized_scale_small,
        4 * 1024 * 1024 * 1024,
        BudgetMode::Scale,
        &Settings::parse(&sized_scale_small.contents),
        None,
        true,
    );
    assert!(f_scale_small
        .iter()
        .any(|f| f.message.contains("scale overlay is for servers of 16 GB")));

    // 5. Low-RAM profile helpers & interactive offer
    let env_empty = Environment::new(Settings::parse(""), HashMap::new());
    assert!(is_low_ram_undecided(&env_empty, None, ":"));
    assert!(!is_low_ram_on(&Settings::parse("")));
    assert!(is_low_ram_on(&Settings::parse(
        "ONEUPTIME_COMPOSE_OVERLAY=low-ram\n"
    )));
    assert!(below_minimum_advice(true).contains("without telemetry"));
    assert!(below_minimum_advice(false).contains("ONEUPTIME_COMPOSE_OVERLAY=low-ram"));
    assert!(
        out_of_memory_advice(&Settings::parse("ONEUPTIME_COMPOSE_OVERLAY=low-ram\n"))
            .contains("mem_limit")
    );
    assert!(out_of_memory_advice(&Settings::parse("")).contains("turn on the low-RAM profile"));

    assert_eq!(low_ram_answer_of(Some("")), Some(LowRamAnswer::Yes));
    assert_eq!(low_ram_answer_of(Some("yes")), Some(LowRamAnswer::Yes));
    assert_eq!(low_ram_answer_of(Some("no")), Some(LowRamAnswer::No));
    assert_eq!(low_ram_answer_of(Some("maybe")), None);
    assert_eq!(low_ram_answer_of(None), None);

    let (yes_custom, _) =
        low_ram_answered_contents("SERVER_PRODUCTS=monitors\n", LowRamAnswer::Yes);
    assert!(yes_custom.contains("SERVER_PRODUCTS=monitors"));
    let (no_cfg, _) = low_ram_answered_contents("", LowRamAnswer::No);
    assert!(no_cfg.contains("ONEUPTIME_COMPOSE_OVERLAY=none"));

    // Interactive offer_low_ram_profile: EOF, invalid answer, missing file, Yes (keeping custom products), No
    let mut t_eof = Terminal::answering("");
    assert_eq!(
        offer_low_ram_profile(&cfg, &mut t_eof.console()).0[0]
            .id
            .as_deref(),
        Some("low-ram-offer-unanswered")
    );
    let mut t_bad = Terminal::answering("maybe\n");
    assert_eq!(
        offer_low_ram_profile(&cfg, &mut t_bad.console()).0[0]
            .id
            .as_deref(),
        Some("low-ram-offer-unanswered")
    );
    let mut t_miss = Terminal::answering("y\n");
    assert_eq!(
        offer_low_ram_profile(&dir.path().join("missing.env"), &mut t_miss.console()).0[0]
            .id
            .as_deref(),
        Some("low-ram-offer-write-failed")
    );

    fs::write(&cfg, "SERVER_PRODUCTS=monitors\n")?;
    let mut t_yes = Terminal::answering("y\n");
    let (fy, _) = offer_low_ram_profile(&cfg, &mut t_yes.console());
    assert!(fy[0]
        .message
        .contains("SERVER_PRODUCTS=monitors stays as you set it"));
    let mut t_no = Terminal::answering("n\n");
    let (fn_res, _) = offer_low_ram_profile(&cfg, &mut t_no.console());
    assert!(fn_res[0].message.contains("ONEUPTIME_COMPOSE_OVERLAY=none"));
    Ok(())
}

#[tokio::test]
async fn rollback_covers_all_guards_restore_checkout_pinning_and_errors() -> TestResult {
    let dir = tempfile::tempdir()?;
    let args = RollbackArgs {
        folder: dir.path().to_path_buf(),
        ..RollbackArgs::default()
    };

    // 1. Missing config.env
    let mut t = Terminal::default();
    assert_eq!(
        run_rollback(
            &args,
            &context(&FakeRunner::default(), &[]),
            &mut t.console()
        )
        .await,
        1
    );
    assert!(t.said().contains("There is no config.env"));

    // Create config.env
    let port = oneuptime_that_answers().await?;
    fs::write(
        dir.path().join("config.env"),
        format!("APP_TAG=enterprise-18.8.0\nONEUPTIME_HTTP_PORT={port}\nONEUPTIME_SKIP_PREFLIGHT=true\n"),
    )?;

    // 2. Unknown running version
    let r_nover = PatternRunner::new(vec![("docker ", Finished::exited(1, ""))]);
    let mut t = Terminal::default();
    assert_eq!(
        run_rollback(&args, &context(&r_nover, &[]), &mut t.console()).await,
        1
    );
    assert!(t.said().contains("Could not tell which release"));

    // Seed running version via .oneuptime/running-version AND docker inspect
    fs::create_dir_all(dir.path().join(".oneuptime"))?;
    fs::write(dir.path().join(".oneuptime/running-version"), "18.8.0\n")?;
    let running_rules = |extra: Vec<(&str, Finished)>| {
        let mut rules = vec![
            ("ps --all --quiet app", Finished::exited(0, "cid1\n")),
            (
                "docker inspect",
                Finished::exited(
                    0,
                    &json!([{"State": {"Running": true}, "Config": {"Env": ["APP_VERSION=18.8.0"]}}])
                        .to_string(),
                ),
            ),
        ];
        rules.extend(extra);
        PatternRunner::new(rules)
    };

    // 3. Bad --to, missing --restore, unversioned --restore, mismatched --restore, no previous version, same/newer version
    let r_base = running_rules(vec![]);
    let mut t = Terminal::default();
    assert_eq!(
        run_rollback(
            &RollbackArgs {
                folder: dir.path().to_path_buf(),
                to: Some("nope".to_string()),
                ..RollbackArgs::default()
            },
            &context(&r_base, &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.said().contains("names no release"));

    let mut t = Terminal::default();
    assert_eq!(
        run_rollback(
            &RollbackArgs {
                folder: dir.path().to_path_buf(),
                restore: Some("missing.backup".to_string()),
                ..RollbackArgs::default()
            },
            &context(&r_base, &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.said().contains("is no backup"));

    let backups = dir.path().join("Backups");
    fs::create_dir(&backups)?;
    fs::write(backups.join("plain.backup"), "PGDMP")?;
    let mut t = Terminal::default();
    assert_eq!(
        run_rollback(
            &RollbackArgs {
                folder: dir.path().to_path_buf(),
                restore: Some("plain.backup".to_string()),
                ..RollbackArgs::default()
            },
            &context(&r_base, &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.said().contains("does not say which release"));

    fs::write(backups.join("db-2026-12-01T0200Z-v18.6.0.backup"), "PGDMP")?;
    let mut t = Terminal::default();
    assert_eq!(
        run_rollback(
            &RollbackArgs {
                folder: dir.path().to_path_buf(),
                to: Some("18.7.0".to_string()),
                restore: Some("db-2026-12-01T0200Z-v18.6.0.backup".to_string()),
                yes: true,
            },
            &context(&r_base, &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.said().contains("not 18.7.0"));

    // No previous version
    let mut t = Terminal::default();
    assert_eq!(
        run_rollback(&args, &context(&r_base, &[]), &mut t.console()).await,
        1
    );
    assert!(t
        .said()
        .contains("Nothing here says which release ran before"));

    // Same version & newer version
    for (ver, expected) in [("18.8.0", "runs here already"), ("18.9.0", "is newer than")] {
        let mut t = Terminal::default();
        assert_eq!(
            run_rollback(
                &RollbackArgs {
                    folder: dir.path().to_path_buf(),
                    to: Some(ver.to_string()),
                    ..RollbackArgs::default()
                },
                &context(&r_base, &[]),
                &mut t.console(),
            )
            .await,
            1
        );
        assert!(t.said().contains(expected));
    }

    // Not a git checkout & dirty checkout
    let r_nogit = running_rules(vec![("rev-parse", Finished::exited(1, ""))]);
    let mut t = Terminal::default();
    assert_eq!(
        run_rollback(
            &RollbackArgs {
                folder: dir.path().to_path_buf(),
                to: Some("18.7.0".to_string()),
                ..RollbackArgs::default()
            },
            &context(&r_nogit, &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.said().contains("not a git checkout"));

    let r_dirty = running_rules(vec![(
        "status --porcelain",
        Finished::exited(0, " M docker-compose.yml\n"),
    )]);
    let mut t = Terminal::default();
    assert_eq!(
        run_rollback(
            &RollbackArgs {
                folder: dir.path().to_path_buf(),
                to: Some("18.7.0".to_string()),
                ..RollbackArgs::default()
            },
            &context(&r_dirty, &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.said().contains("Files changed in this folder"));

    // git checkout fails both v18.7.0 and 18.7.0, then pull fails, then up fails, then success with enterprise tag
    let r_co_fail = running_rules(vec![(
        "checkout",
        Finished {
            stderr: "pathspec did not match".to_string(),
            ..Finished::exited(1, "")
        },
    )]);
    let mut t = Terminal::default();
    assert_eq!(
        run_rollback(
            &RollbackArgs {
                folder: dir.path().to_path_buf(),
                to: Some("18.7.0".to_string()),
                ..RollbackArgs::default()
            },
            &context(&r_co_fail, &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.said().contains("git checkout 18.7.0 failed"));

    let r_pull_fail = running_rules(vec![
        ("checkout v18.7.0", Finished::exited(1, "")),
        (" pull", Finished::exited(1, "")),
    ]);
    let mut t = Terminal::default();
    assert_eq!(
        run_rollback(
            &RollbackArgs {
                folder: dir.path().to_path_buf(),
                to: Some("18.7.0".to_string()),
                ..RollbackArgs::default()
            },
            &context(&r_pull_fail, &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.said().contains("docker compose pull for 18.7.0 failed"));

    let r_up_fail = running_rules(vec![(" up ", Finished::exited(1, ""))]);
    let mut t = Terminal::default();
    assert_eq!(
        run_rollback(
            &RollbackArgs {
                folder: dir.path().to_path_buf(),
                to: Some("18.7.0".to_string()),
                ..RollbackArgs::default()
            },
            &context(&r_up_fail, &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t
        .said()
        .contains("The release did not start as it should (exit 1)"));

    let mut t = Terminal::default();
    assert_eq!(
        run_rollback(
            &RollbackArgs {
                folder: dir.path().to_path_buf(),
                to: Some("18.7.0".to_string()),
                ..RollbackArgs::default()
            },
            &context(&r_base, &[]),
            &mut t.console(),
        )
        .await,
        0
    );
    assert!(
        fs::read_to_string(dir.path().join("config.env"))?.contains("APP_TAG=enterprise-18.7.0")
    );
    Ok(())
}

#[tokio::test]
async fn upgrade_postgres_and_update_cover_preflight_and_error_paths() -> TestResult {
    // 1. upgrade_postgres pure helpers & preflight/error branches
    assert_eq!(major_of("15.10"), Some(15));
    assert_eq!(major_of("abc"), None);
    assert!(uses_bundled_postgres(&Settings::parse("")));
    assert!(uses_bundled_postgres(&Settings::parse(
        "DATABASE_HOST=pgbouncer\n"
    )));
    assert!(!uses_bundled_postgres(&Settings::parse(
        "DATABASE_HOST=pgbouncer\nPGBOUNCER_BACKEND_HOST=rds.aws\n"
    )));
    assert!(!uses_bundled_postgres(&Settings::parse(
        "DATABASE_HOST=rds.aws\n"
    )));

    let before = row_counts_of("public.a|10\npublic.b|5\n");
    let mut after = BTreeMap::new();
    after.insert("public.a".to_string(), 9);
    after.insert("public.c".to_string(), 1);
    let diffs = row_count_differences(&before, &after);
    assert_eq!(diffs.len(), 3);

    let dir = tempfile::tempdir()?;
    let up_args = UpgradePostgresArgs {
        folder: dir.path().to_path_buf(),
        ..UpgradePostgresArgs::default()
    };
    let mut t = Terminal::default();
    assert_eq!(
        run_upgrade_postgres(
            &up_args,
            &context(&FakeRunner::default(), &[]),
            &mut t.console()
        )
        .await,
        1
    );
    assert!(t.said().contains("There is no config.env"));

    // Invalid target version, external DB, invalid POSTGRES_VERSION, already >= 17
    fs::write(dir.path().join("config.env"), "DATABASE_HOST=rds.aws\n")?;
    let mut t = Terminal::default();
    assert_eq!(
        run_upgrade_postgres(
            &UpgradePostgresArgs {
                folder: dir.path().to_path_buf(),
                target_version: "bad".to_string(),
            },
            &context(&FakeRunner::default(), &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    let mut t = Terminal::default();
    assert_eq!(
        run_upgrade_postgres(
            &up_args,
            &context(&FakeRunner::default(), &[]),
            &mut t.console()
        )
        .await,
        1
    );
    assert!(t.said().contains("a PostgreSQL of your own"));

    fs::write(dir.path().join("config.env"), "POSTGRES_VERSION=bad\n")?;
    let mut t = Terminal::default();
    assert_eq!(
        run_upgrade_postgres(
            &up_args,
            &context(&FakeRunner::default(), &[]),
            &mut t.console()
        )
        .await,
        1
    );

    fs::write(dir.path().join("config.env"), "POSTGRES_VERSION=17\n")?;
    let mut t = Terminal::default();
    assert_eq!(
        run_upgrade_postgres(
            &up_args,
            &context(&FakeRunner::default(), &[]),
            &mut t.console()
        )
        .await,
        0
    );
    assert!(t.said().contains("nothing to move"));

    // Compose config fail, missing volume, existing volume, image pull fail
    fs::write(dir.path().join("config.env"), "POSTGRES_VERSION=15\n")?;
    let r_bad_cfg = PatternRunner::new(vec![(
        "config --format json",
        Finished::exited(1, "bad compose"),
    )]);
    let mut t = Terminal::default();
    assert_eq!(
        run_upgrade_postgres(&up_args, &context(&r_bad_cfg, &[]), &mut t.console()).await,
        1
    );

    let r_no_vol = PatternRunner::new(vec![(
        "config --format json",
        Finished::exited(
            0,
            &json!({"name": "ou", "volumes": {"postgres": {}}}).to_string(),
        ),
    )]);
    let mut t = Terminal::default();
    assert_eq!(
        run_upgrade_postgres(&up_args, &context(&r_no_vol, &[]), &mut t.console()).await,
        1
    );
    assert!(t.said().contains("declare no postgres-17 volume"));

    let compose_ok = json!({
        "name": "ou",
        "volumes": {"postgres-17": {"name": "ou_postgres-17"}},
        "services": {"postgres": {"image": "postgres:17"}}
    })
    .to_string();
    let r_exists = PatternRunner::new(vec![
        ("config --format json", Finished::exited(0, &compose_ok)),
        ("volume inspect", Finished::exited(0, "[]")),
    ]);
    let mut t = Terminal::default();
    assert_eq!(
        run_upgrade_postgres(&up_args, &context(&r_exists, &[]), &mut t.console()).await,
        1
    );
    assert!(t.said().contains("is there already"));

    let r_pull_fail = PatternRunner::new(vec![
        ("config --format json", Finished::exited(0, &compose_ok)),
        ("volume inspect", Finished::exited(1, "")),
        ("image inspect", Finished::exited(1, "")),
        ("docker pull", Finished::exited(1, "network error")),
    ]);
    let mut t = Terminal::default();
    assert_eq!(
        run_upgrade_postgres(&up_args, &context(&r_pull_fail, &[]), &mut t.console()).await,
        1
    );
    assert!(t
        .said()
        .contains("Docker could not pull postgres:17: network error."));

    // 2. update.rs: missing config.env, git fetch fail, downgrade blocked, major jump blocked, breaking changes declined, dirty checkout, pull/up fail, success with bundle & config merge
    let up_dir = tempfile::tempdir()?;
    let mut t = Terminal::default();
    assert_eq!(
        run_update(
            &UpdateArgs {
                folder: up_dir.path().to_path_buf(),
                ..UpdateArgs::default()
            },
            &context(&FakeRunner::default(), &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.said().contains("There is no config.env"));

    let port = oneuptime_that_answers().await?;
    fs::write(
        up_dir.path().join("config.env"),
        format!("IS_ENTERPRISE_EDITION=true\nAPP_TAG=release\nAIRTABLE_API_KEY=old\nONEUPTIME_HTTP_PORT={port}\nONEUPTIME_SKIP_PREFLIGHT=true\n"),
    )?;
    fs::write(
        up_dir.path().join("config.example.env"),
        "APP_TAG=release\nNEW_SETTING_ADDED=hello\n",
    )?;
    fs::create_dir_all(up_dir.path().join(".oneuptime"))?;
    fs::write(up_dir.path().join(".oneuptime/running-version"), "17.5.0\n")?;
    let r_running_17 = |extra: Vec<(&str, Finished)>| {
        let mut rules = vec![
            ("ps --all --quiet app", Finished::exited(0, "cid1\n")),
            (
                "docker inspect",
                Finished::exited(
                    0,
                    &json!([{"State": {"Running": true}, "Config": {"Env": ["APP_VERSION=17.5.0"]}}])
                        .to_string(),
                ),
            ),
        ];
        rules.extend(extra);
        PatternRunner::new(rules)
    };

    // Git fetch fails
    let r_fetch = r_running_17(vec![(
        "fetch --tags",
        Finished {
            stderr: "offline".to_string(),
            ..Finished::exited(1, "")
        },
    )]);
    let mut t = Terminal::default();
    assert_eq!(
        run_update(
            &UpdateArgs {
                folder: up_dir.path().to_path_buf(),
                ..UpdateArgs::default()
            },
            &context(&r_fetch, &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.said().contains("Could not fetch updates from git"));

    // Downgrade blocked & major jump blocked
    let r_ok = r_running_17(vec![]);
    let mut t = Terminal::default();
    assert_eq!(
        run_update(
            &UpdateArgs {
                folder: up_dir.path().to_path_buf(),
                to: Some("17.4.0".to_string()),
                ..UpdateArgs::default()
            },
            &context(&r_ok, &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.said().contains("rollback, not an update"));

    let mut t = Terminal::default();
    assert_eq!(
        run_update(
            &UpdateArgs {
                folder: up_dir.path().to_path_buf(),
                to: Some("19.0.0".to_string()),
                ..UpdateArgs::default()
            },
            &context(&r_ok, &[]),
            &mut t.console(),
        )
        .await,
        1
    );

    // Breaking changes ledger declined interactively -> stops before backup/pull
    let ledger = json!({
        "through": "18.0.0",
        "releases": [
            {"version": "18.0.0", "breakingChanges": ["Breaking change item"]}
        ]
    })
    .to_string();
    let r_bc = r_running_17(vec![(
        "breaking-changes.json",
        Finished::exited(0, &ledger),
    )]);
    let mut t_no = Terminal::answering("n\n");
    assert_eq!(
        run_update(
            &UpdateArgs {
                folder: up_dir.path().to_path_buf(),
                to: Some("18.0.0".to_string()),
                ..UpdateArgs::default()
            },
            &context(&r_bc, &[]),
            &mut t_no.console(),
        )
        .await,
        1
    );

    // Dirty git checkout stops update
    let r_dirty = r_running_17(vec![
        ("breaking-changes.json", Finished::exited(1, "")),
        (
            "status --porcelain",
            Finished::exited(0, " M docker-compose.yml\n"),
        ),
    ]);
    let mut t = Terminal::default();
    assert_eq!(
        run_update(
            &UpdateArgs {
                folder: up_dir.path().to_path_buf(),
                to: Some("18.0.0".to_string()),
                ..UpdateArgs::default()
            },
            &context(&r_dirty, &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.said().contains("local modifications"));

    // Successful update merging config.example.env + pinning enterprise tag + bundle image load failure
    let bundle_dir = up_dir.path().join("bundle");
    fs::create_dir(&bundle_dir)?;
    fs::write(bundle_dir.join("version.txt"), "18.0.0\n")?;
    fs::write(bundle_dir.join("images.tar"), "fake-tar")?;
    let r_bundle_fail = r_running_17(vec![
        ("breaking-changes.json", Finished::exited(1, "")),
        ("docker load", Finished::exited(1, "bad tar")),
    ]);
    let mut t = Terminal::default();
    assert_eq!(
        run_update(
            &UpdateArgs {
                folder: up_dir.path().to_path_buf(),
                bundle: Some(bundle_dir.clone()),
                keep_old_defaults: true,
                ..UpdateArgs::default()
            },
            &context(&r_bundle_fail, &[]),
            &mut t.console(),
        )
        .await,
        1
    );

    let r_bundle_ok = r_running_17(vec![("breaking-changes.json", Finished::exited(1, ""))]);
    let mut t = Terminal::default();
    assert_eq!(
        run_update(
            &UpdateArgs {
                folder: up_dir.path().to_path_buf(),
                to: Some("18.0.0".to_string()),
                bundle: Some(bundle_dir),
                ..UpdateArgs::default()
            },
            &context(&r_bundle_ok, &[]),
            &mut t.console(),
        )
        .await,
        0
    );
    assert!(t.said().contains("OneUptime update complete (18.0.0)"));
    Ok(())
}

#[tokio::test]
async fn encryption_secret_compose_orchestration_and_live_pg_edge_cases() -> TestResult {
    let dir = tempfile::tempdir()?;

    // 1. Compose orchestration error paths for run_rotate & run_adopt
    let mut t = Terminal::default();
    assert_eq!(
        run_rotate(
            &RotateEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                ..RotateEncryptionSecretArgs::default()
            },
            &context(&FakeRunner::default(), &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.warned().contains("There is no config.env"));

    let mut t = Terminal::default();
    assert_eq!(
        run_adopt(
            &AdoptEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                ..AdoptEncryptionSecretArgs::default()
            },
            &context(&FakeRunner::default(), &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.warned().contains("There is no config.env"));

    // ENCRYPTION_SECRET_FILE blocks compose --apply auto-rotation
    fs::write(
        dir.path().join("config.env"),
        "ENCRYPTION_SECRET_FILE=/etc/ou/enc.key\n",
    )?;
    let mut t = Terminal::default();
    assert_eq!(
        run_rotate(
            &RotateEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                apply: true,
                yes: true,
                ..RotateEncryptionSecretArgs::default()
            },
            &context(&FakeRunner::default(), &[]),
            &mut t.console(),
        )
        .await,
        1
    );
    assert!(t.warned().contains("ENCRYPTION_SECRET_FILE"));

    // Dry run failed / interactive confirmation rejected / compose up failed / apply failed / prev_key_file notice
    fs::write(
        dir.path().join("config.env"),
        "ENCRYPTION_SECRET=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n",
    )?;
    let r_dry_fail =
        PatternRunner::new(vec![("rotate-encryption-secret", Finished::exited(2, ""))]);
    let mut t = Terminal::default();
    assert_eq!(
        run_rotate(
            &RotateEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                apply: true,
                yes: true,
                ..RotateEncryptionSecretArgs::default()
            },
            &context(&r_dry_fail, &[]),
            &mut t.console(),
        )
        .await,
        2
    );

    let r_ok = PatternRunner::new(vec![]);
    let mut t_no = Terminal::answering("cancel\n");
    assert_eq!(
        run_rotate(
            &RotateEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                apply: true,
                yes: false,
                ..RotateEncryptionSecretArgs::default()
            },
            &context(&r_ok, &[]),
            &mut t_no.console(),
        )
        .await,
        1
    );
    assert!(t_no.warned().contains("was not rotated"));

    // Both keys already present -> carry on, test up fail, apply fail, and success with PREVIOUS_FILE_SETTING
    fs::write(
        dir.path().join("config.env"),
        "ENCRYPTION_SECRET=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\nENCRYPTION_SECRET_PREVIOUS_FILE=/etc/ou/prev.key\n",
    )?;
    let r_up_fail = PatternRunner::new(vec![(" up ", Finished::exited(3, ""))]);
    let mut t = Terminal::default();
    assert_eq!(
        run_rotate(
            &RotateEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                apply: true,
                yes: true,
                ..RotateEncryptionSecretArgs::default()
            },
            &context(&r_up_fail, &[]),
            &mut t.console(),
        )
        .await,
        3
    );

    let r_app_fail = PatternRunner::new(vec![("--apply", Finished::exited(4, ""))]);
    let mut t = Terminal::default();
    assert_eq!(
        run_rotate(
            &RotateEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                apply: true,
                yes: true,
                ..RotateEncryptionSecretArgs::default()
            },
            &context(&r_app_fail, &[]),
            &mut t.console(),
        )
        .await,
        4
    );

    let mut t = Terminal::default();
    assert_eq!(
        run_rotate(
            &RotateEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                apply: true,
                yes: true,
                ..RotateEncryptionSecretArgs::default()
            },
            &context(&r_ok, &[]),
            &mut t.console(),
        )
        .await,
        0
    );
    assert!(t.said().contains("ENCRYPTION_SECRET_PREVIOUS_FILE"));

    // run_adopt dry-run fail, dry-run ok, confirm rejected, apply fail, apply ok with ALLOW_SETTING
    fs::write(
        dir.path().join("config.env"),
        "ENCRYPTION_SECRET=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\nALLOW_ENCRYPTION_SECRET_MISMATCH=true\n",
    )?;
    let r_ad_fail = PatternRunner::new(vec![("adopt-encryption-secret", Finished::exited(2, ""))]);
    let mut t = Terminal::default();
    assert_eq!(
        run_adopt(
            &AdoptEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                apply: false,
                yes: false,
                ..AdoptEncryptionSecretArgs::default()
            },
            &context(&r_ad_fail, &[]),
            &mut t.console(),
        )
        .await,
        2
    );

    let mut t = Terminal::default();
    assert_eq!(
        run_adopt(
            &AdoptEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                apply: false,
                yes: false,
                ..AdoptEncryptionSecretArgs::default()
            },
            &context(&r_ok, &[]),
            &mut t.console(),
        )
        .await,
        0
    );

    let mut t_rej = Terminal::answering("no\n");
    assert_eq!(
        run_adopt(
            &AdoptEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                apply: true,
                yes: false,
                ..AdoptEncryptionSecretArgs::default()
            },
            &context(&r_ok, &[]),
            &mut t_rej.console(),
        )
        .await,
        1
    );

    let mut t_ok = Terminal::default();
    assert_eq!(
        run_adopt(
            &AdoptEncryptionSecretArgs {
                folder: dir.path().to_path_buf(),
                apply: true,
                yes: true,
                ..AdoptEncryptionSecretArgs::default()
            },
            &context(&r_ok, &[]),
            &mut t_ok.console(),
        )
        .await,
        0
    );
    assert!(t_ok
        .said()
        .contains("Take ALLOW_ENCRYPTION_SECRET_MISMATCH out"));

    // 2. Live PostgreSQL edge cases: legacy database with no InstanceEncryptionKeyCheck + JSON column + unreadable ciphertext
    let Some(db) = TestPgDatabase::create_empty().await? else {
        return Ok(());
    };
    let old_key = "11111111111111111111111111111111";
    let new_key = "22222222222222222222222222222222";
    let wrong_key = "33333333333333333333333333333333";
    let enc_old = ou_crypto::encrypt("secret-token-value", old_key);
    let enc_wrong = ou_crypto::encrypt("other-key-value", wrong_key);
    let enc_json = json!({
        "nested": [{"token": enc_old}, {"bad": enc_wrong}, {"plain": "ok"}]
    })
    .to_string();

    // Create two real tables from schema-ir: MonitorSecret (scalar) + Monitor (JSON column `monitorSteps`)
    execute_admin(
        db.url(),
        &format!(
            r#"
            CREATE TABLE "MonitorSecret" ("_id" uuid PRIMARY KEY, "name" text, "projectId" text, "secretValue" text);
            INSERT INTO "MonitorSecret" VALUES
                ('00000000-0000-0000-0000-000000000001', 'API Secret', 'p1', '{enc_old}'),
                ('00000000-0000-0000-0000-000000000002', 'Broken Secret', 'p1', '{enc_wrong}');
            CREATE TABLE "ExternalMcpServer" ("_id" uuid PRIMARY KEY, "name" text, "projectId" text, "headers" jsonb);
            INSERT INTO "ExternalMcpServer" VALUES ('00000000-0000-0000-0000-000000000003', 'MCP', 'p1', '{enc_json}'::jsonb);
            "#
        ),
    )
    .await?;

    let pool = sqlx::PgPool::connect(db.url()).await?;

    // Legacy DB with wrong key -> refused (exit 3)
    let mut t_refuse = Terminal::default();
    assert_eq!(
        rotate_database(
            &pool,
            new_key,
            Some("44444444444444444444444444444444"),
            false,
            &mut t_refuse.console()
        )
        .await,
        3
    );
    assert!(t_refuse
        .said()
        .contains("None of them decrypts with ENCRYPTION_SECRET_PREVIOUS"));

    // Legacy DB with valid old_key -> dry-run reports encrypted values + unreadable warning, apply rotates both scalar & JSON!
    let mut t_dry = Terminal::default();
    assert_eq!(
        rotate_database(&pool, new_key, Some(old_key), false, &mut t_dry.console()).await,
        0
    );
    assert!(t_dry.said().contains("decrypts with neither key"));

    // Create InstanceEncryptionKeyCheck before apply so rotation updates the key check cleanly too
    execute_admin(
        db.url(),
        r#"CREATE TABLE "InstanceEncryptionKeyCheck" ("_id" uuid PRIMARY KEY, "keyCheck" text, "rotationKeyCheck" text, "version" int);"#,
    )
    .await?;

    let mut t_apply = Terminal::default();
    assert_eq!(
        rotate_database(&pool, new_key, Some(old_key), true, &mut t_apply.console()).await,
        0,
        "{}{}",
        t_apply.said(),
        t_apply.warned()
    );
    assert!(t_apply.said().contains("MonitorSecret:"));
    assert!(t_apply.said().contains("ExternalMcpServer:"));

    // Verify adopt_database refusal while previous key set (exit 3) + apply listing unreadable rows
    let mut t_ad_ref = Terminal::default();
    assert_eq!(
        adopt_database(
            &pool,
            new_key,
            Some(old_key),
            false,
            &mut t_ad_ref.console()
        )
        .await,
        3
    );
    let mut t_ad = Terminal::default();
    assert_eq!(
        adopt_database(&pool, new_key, None, true, &mut t_ad.console()).await,
        0,
        "{}{}",
        t_ad.said(),
        t_ad.warned()
    );
    assert!(t_ad.said().contains("MonitorSecret"), "{}", t_ad.said());

    pool.close().await;
    let _ = Path::new(".");
    Ok(())
}

/// A new key encrypts again what the server keeps in tables of its own, in no model: the signing
/// secrets of playbooks' webhooks (#18751). One that neither key decrypts is listed by its table.
#[tokio::test]
async fn a_new_key_encrypts_the_signing_secrets_of_playbooks_again() -> TestResult {
    let Some(db) = TestPgDatabase::create_empty().await? else {
        return Ok(());
    };
    let old_key = "11111111111111111111111111111111";
    let new_key = "22222222222222222222222222222222";
    let secret = "0a".repeat(32);
    let readable = ou_crypto::encrypt(&secret, old_key);
    let unreadable = ou_crypto::encrypt(&secret, "33333333333333333333333333333333");
    let table =
        include_str!("../../../ou-db-pg/migrations/1809358440000-AddPlaybookWebhookSecrets.sql");
    execute_admin(
        db.url(),
        &format!(
            r#"
            CREATE TABLE "SecurityPlaybook" ("_id" uuid PRIMARY KEY);
            CREATE TABLE "InstanceEncryptionKeyCheck" ("_id" uuid PRIMARY KEY, "keyCheck" text, "rotationKeyCheck" text, "version" int);
            {table}
            INSERT INTO "SecurityPlaybook" VALUES ('00000000-0000-0000-0000-00000000000a');
            INSERT INTO "ou_playbook_webhook_secrets" ("_id", "playbook_id", "step_id", "secret") VALUES
                ('00000000-0000-0000-0000-000000000001', '00000000-0000-0000-0000-00000000000a', 'hook', '{readable}'),
                ('00000000-0000-0000-0000-000000000002', '00000000-0000-0000-0000-00000000000a', 'lost', '{unreadable}');
            "#
        ),
    )
    .await?;

    let pool = sqlx::PgPool::connect(db.url()).await?;
    let mut rotated = Terminal::default();
    assert_eq!(
        rotate_database(&pool, new_key, Some(old_key), true, &mut rotated.console()).await,
        0,
        "{}{}",
        rotated.said(),
        rotated.warned()
    );
    let kept: Vec<String> = sqlx::query_scalar(
        r#"SELECT "secret" FROM "ou_playbook_webhook_secrets" ORDER BY "step_id""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(kept.len(), 2);
    assert_eq!(
        ou_crypto::read_stored_value(&kept[0], new_key, None),
        Some(secret)
    );
    assert_eq!(kept[1], unreadable);

    let mut adopted = Terminal::default();
    assert_eq!(
        adopt_database(&pool, new_key, None, true, &mut adopted.console()).await,
        0,
        "{}{}",
        adopted.said(),
        adopted.warned()
    );
    assert!(
        adopted.said().contains("ou_playbook_webhook_secrets"),
        "{}",
        adopted.said()
    );
    pool.close().await;
    Ok(())
}
