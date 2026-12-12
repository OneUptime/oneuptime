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
