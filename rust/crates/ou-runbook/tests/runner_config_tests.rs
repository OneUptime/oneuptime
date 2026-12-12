//! The Runner's settings read from its environment, against Node's
//! `packages/Runner/Config.ts`.

use ou_config::EnvSource;
use ou_runbook::{resolve_effective_capabilities, RunnerCapabilitySet, RunnerConfig};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn config(vars: &[(&str, &str)]) -> Result<RunnerConfig, Box<dyn std::error::Error>> {
    let mut env = EnvSource::new();
    for (name, value) in vars {
        env.set(*name, *value);
    }
    Ok(RunnerConfig::from_env(&env)?)
}

#[test]
fn a_capability_is_turned_off_by_every_spelling_node_reads_as_off() -> TestResult {
    let all = RunnerCapabilitySet {
        can_run_runbooks: true,
        can_run_code_fix_tasks: true,
        can_run_ai_commands: true,
    };
    for off in ["false", "0", "no", "off", " Off ", "OFF"] {
        let cfg = config(&[
            ("ONEUPTIME_RUNNER_ENABLE_RUNBOOKS", off),
            ("ONEUPTIME_RUNNER_ENABLE_CODE_FIXES", off),
            ("ONEUPTIME_RUNNER_ENABLE_AI_COMMANDS", off),
        ])?;
        let effective =
            resolve_effective_capabilities(Some(all), cfg.local_overrides, false, false);
        assert!(!effective.can_run_runbooks, "{off:?}");
        assert!(!effective.can_run_code_fix_tasks, "{off:?}");
        assert!(!effective.can_run_ai_commands, "{off:?}");
        assert!(!cfg.takes_code_fixes(), "{off:?}");
    }
    // Any other value leaves the capability as the server grants it: an
    // override only ever turns one off.
    for other in ["true", "1", "yes", "on", "disabled", "  "] {
        let cfg = config(&[
            ("ONEUPTIME_RUNNER_ENABLE_RUNBOOKS", other),
            ("ONEUPTIME_RUNNER_ENABLE_CODE_FIXES", other),
            ("ONEUPTIME_RUNNER_ENABLE_AI_COMMANDS", other),
        ])?;
        assert_eq!(
            resolve_effective_capabilities(Some(all), cfg.local_overrides, false, false),
            all,
            "{other:?}"
        );
        assert!(cfg.takes_code_fixes(), "{other:?}");
    }
    Ok(())
}

#[test]
fn an_interval_below_its_minimum_falls_back_to_its_default_as_in_node() -> TestResult {
    let read = |value: &str| -> Result<(u64, u64, u64, usize), Box<dyn std::error::Error>> {
        let cfg = config(&[
            ("ONEUPTIME_RUNNER_POLL_INTERVAL_MS", value),
            ("ONEUPTIME_RUNNER_HEARTBEAT_INTERVAL_MS", value),
            ("ONEUPTIME_RUNNER_JOB_HEARTBEAT_INTERVAL_MS", value),
            ("ONEUPTIME_RUNNER_CONCURRENCY", value),
        ])?;
        Ok((
            cfg.poll_interval_ms,
            cfg.heartbeat_interval_ms,
            cfg.job_heartbeat_interval_ms,
            cfg.concurrency,
        ))
    };
    // Node's minimums: poll 1_000, heartbeat 5_000, job heartbeat 1_000,
    // concurrency 1; below one, the default (5_000, 60_000, 10_000, 1).
    assert_eq!(read("0")?, (5_000, 60_000, 10_000, 1));
    assert_eq!(read("500")?, (5_000, 60_000, 10_000, 500));
    assert_eq!(read("999")?, (5_000, 60_000, 10_000, 999));
    assert_eq!(read("1000")?, (1_000, 60_000, 1_000, 1_000));
    assert_eq!(read("4999")?, (4_999, 60_000, 4_999, 4_999));
    assert_eq!(read("5000")?, (5_000, 5_000, 5_000, 5_000));
    assert_eq!(read("-2000")?, (5_000, 60_000, 10_000, 1));
    // Read as JavaScript's parseInt reads it: the leading whole number.
    assert_eq!(read("7500ms")?, (7_500, 7_500, 7_500, 7_500));
    assert_eq!(read("+6000.9")?, (6_000, 6_000, 6_000, 6_000));
    assert_eq!(read(" \t8000 ")?, (8_000, 8_000, 8_000, 8_000));
    assert_eq!(read("1e4")?, (5_000, 60_000, 10_000, 1));
    for nothing in ["", "   ", "soon", "-", "ms500"] {
        assert_eq!(read(nothing)?, (5_000, 60_000, 10_000, 1), "{nothing:?}");
    }
    Ok(())
}
