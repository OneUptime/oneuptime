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

#[test]
fn kubectl_switches_are_read_by_node_names_and_rules() -> TestResult {
    let posture = |vars: &[(&str, &str)]| -> Result<_, Box<dyn std::error::Error>> {
        Ok(config(vars)?.kubectl_posture)
    };
    // Unset: an ordinary Runner allows writes and node operations (its
    // credential's RBAC bounds them); a kubernetes-agent Runner, whose
    // chart always sets them, refuses both.
    let ordinary = posture(&[])?;
    assert!(ordinary.allow_writes && ordinary.allow_node_operations);
    let agent = posture(&[("ONEUPTIME_KUBERNETES_AGENT_MODE", "true")])?;
    assert!(!agent.allow_writes && !agent.allow_node_operations);
    let blank = posture(&[
        ("ONEUPTIME_KUBERNETES_AGENT_MODE", "true"),
        ("ONEUPTIME_KUBECTL_ALLOW_WRITES", "  "),
    ])?;
    assert!(!blank.allow_writes);

    // Set: only "true" allows, whatever else it says.
    for (value, allows) in [
        ("true", true),
        (" TRUE ", true),
        ("yes", false),
        ("1", false),
        ("on", false),
        ("false", false),
        ("readonly", false),
    ] {
        for agent_mode in ["true", "false"] {
            let set = posture(&[
                ("ONEUPTIME_KUBERNETES_AGENT_MODE", agent_mode),
                ("ONEUPTIME_KUBECTL_ALLOW_WRITES", value),
                ("ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS", value),
            ])?;
            assert_eq!(set.allow_writes, allows, "{value:?}");
            assert_eq!(set.allow_node_operations, allows, "{value:?}");
        }
    }

    let scoped = posture(&[
        (
            "ONEUPTIME_KUBECTL_WRITE_NAMESPACES",
            " Payments, checkout,payments ,,",
        ),
        ("ONEUPTIME_RUNNER_POD_NAMESPACE", " OneUptime "),
    ])?;
    assert_eq!(scoped.write_namespaces, vec!["payments", "checkout"]);
    assert_eq!(scoped.runner_pod_namespace.as_deref(), Some("oneuptime"));
    assert_eq!(
        posture(&[("ONEUPTIME_RUNNER_POD_NAMESPACE", "  ")])?.runner_pod_namespace,
        None
    );

    // Names Node does not read change nothing.
    let unprefixed = posture(&[
        ("ONEUPTIME_KUBERNETES_AGENT_MODE", "true"),
        ("KUBECTL_ALLOW_WRITES", "true"),
        ("KUBECTL_ALLOW_NODE_OPERATIONS", "true"),
        ("KUBECTL_WRITE_NAMESPACES", "payments"),
        ("RUNNER_POD_NAMESPACE", "oneuptime"),
    ])?;
    assert!(!unprefixed.allow_writes && !unprefixed.allow_node_operations);
    assert!(unprefixed.write_namespaces.is_empty());
    assert_eq!(unprefixed.runner_pod_namespace, None);
    Ok(())
}

const RUNNER_ID: (&str, &str) = (
    "ONEUPTIME_RUNNER_ID",
    "22222222-2222-2222-2222-222222222222",
);
const RUNNER_KEY: (&str, &str) = ("ONEUPTIME_RUNNER_KEY", "runner-key");

#[test]
fn a_runner_without_a_usable_id_and_key_does_not_start() -> TestResult {
    assert!(config(&[RUNNER_ID, RUNNER_KEY])?.validate_for_run().is_ok());
    for (vars, reason) in [
        (vec![RUNNER_KEY], "ONEUPTIME_RUNNER_ID is required to run"),
        (
            vec![("ONEUPTIME_RUNNER_ID", "runner-1"), RUNNER_KEY],
            "ONEUPTIME_RUNNER_ID `runner-1` is not a valid UUID",
        ),
        (vec![RUNNER_ID], "ONEUPTIME_RUNNER_KEY is required to run"),
    ] {
        let refused = config(&vars)?.validate_for_run();
        assert!(
            refused.is_err_and(|err| err.to_string().contains(reason)),
            "{reason}"
        );
    }
    let mut empty_key = config(&[RUNNER_ID])?;
    empty_key.runner_key = Some(String::new());
    assert!(empty_key.validate_for_run().is_err());
    Ok(())
}

#[test]
fn a_global_runner_runs_code_fixes_only_in_an_isolated_sandbox() -> TestResult {
    let global = config(&[
        ("ONEUPTIME_RUNNER_IS_GLOBAL", "true"),
        ("ONEUPTIME_RUNNER_SANDBOX_MODE", "gvisor"),
    ])?
    .sandbox_config();
    assert!(global.require_isolated_sandbox);
    assert_eq!(global.mode, ou_runbook::SandboxRuntimeMode::GVisor);
    assert!(!config(&[])?.sandbox_config().require_isolated_sandbox);
    Ok(())
}

#[test]
fn rust_only_switches_are_on_only_when_they_say_so() -> TestResult {
    for (value, on) in [
        ("true", true),
        ("1", true),
        ("YES", true),
        ("false", false),
        ("0", false),
        ("no", false),
        ("maybe", false),
    ] {
        assert_eq!(
            config(&[("ONEUPTIME_RUNNER_IS_GLOBAL", value)])?.is_global_runner,
            on,
            "{value}"
        );
    }
    Ok(())
}

#[test]
fn a_kubernetes_agent_runner_has_no_code_fix_queue_to_ask_about() -> TestResult {
    let agent = ou_runbook::RunnerRuntime::from_config(config(&[
        RUNNER_ID,
        RUNNER_KEY,
        ("ONEUPTIME_KUBERNETES_AGENT_MODE", "true"),
    ])?)?;
    assert!(agent.metrics().code_fix_client.is_none());
    let ordinary = ou_runbook::RunnerRuntime::from_config(config(&[RUNNER_ID, RUNNER_KEY])?)?;
    assert!(ordinary.metrics().code_fix_client.is_some());
    Ok(())
}

#[test]
fn the_kubernetes_agents_runner_is_known_by_the_variables_its_chart_sets() -> TestResult {
    // Node's IS_KUBERNETES_AGENT_MODE: the chart gives its Runner the
    // cluster's name and an ingestion key.
    let agent = config(&[
        ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "prod-eks"),
        ("ONEUPTIME_INGESTION_KEY", "ingestion-key-for-a-test"),
    ])?;
    assert!(agent.is_kubernetes_agent_mode);
    assert_eq!(agent.cluster_identifier.as_deref(), Some("prod-eks"));
    // Its kubectl switches then refuse until the chart sets them.
    assert!(!agent.kubectl_posture.allow_writes);
    // A cluster's name alone, or a key alone, is no Kubernetes agent.
    for vars in [
        [
            ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "prod-eks"),
            ("OTHER", ""),
        ],
        [
            ("ONEUPTIME_INGESTION_KEY", "ingestion-key-for-a-test"),
            ("OTHER", ""),
        ],
    ] {
        assert!(!config(&vars)?.is_kubernetes_agent_mode, "{vars:?}");
    }
    // The Rust-only switch turns the mode on, never off.
    let switched_off = config(&[
        ("ONEUPTIME_KUBERNETES_AGENT_MODE", "false"),
        ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "prod-eks"),
        ("ONEUPTIME_INGESTION_KEY", "ingestion-key-for-a-test"),
    ])?;
    assert!(switched_off.is_kubernetes_agent_mode);
    Ok(())
}
