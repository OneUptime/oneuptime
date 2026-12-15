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

    // Trimmed as JavaScript trims (a byte-order mark is space, U+0085 is
    // not) and lower-cased as it lower-cases: Node's answers for the same
    // values.
    let trimmed = posture(&[
        (
            "ONEUPTIME_KUBECTL_WRITE_NAMESPACES",
            "\u{feff}Payments, checkout\u{85},,payments ,\u{a0}Shop\u{a0}",
        ),
        (
            "ONEUPTIME_RUNNER_POD_NAMESPACE",
            "\u{feff}OneUptime-Agent\u{2028}",
        ),
        ("ONEUPTIME_KUBECTL_ALLOW_WRITES", "\u{feff}TRUE\u{a0}"),
        ("ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS", "true\u{85}"),
    ])?;
    assert_eq!(
        trimmed.write_namespaces,
        vec!["payments", "checkout\u{85}", "shop"]
    );
    assert_eq!(
        trimmed.runner_pod_namespace.as_deref(),
        Some("oneuptime-agent")
    );
    assert!(trimmed.allow_writes);
    assert!(!trimmed.allow_node_operations);
    assert_eq!(
        trimmed.allow_writes_setting.as_deref(),
        Some("\u{feff}TRUE\u{a0}")
    );
    let next_line = posture(&[
        ("ONEUPTIME_RUNNER_POD_NAMESPACE", "\u{85}"),
        ("ONEUPTIME_KUBECTL_ALLOW_WRITES", "\u{85}"),
        ("ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS", " \u{feff} "),
    ])?;
    assert_eq!(next_line.runner_pod_namespace.as_deref(), Some("\u{85}"));
    assert!(!next_line.allow_writes);
    assert!(next_line.allow_node_operations);
    assert_eq!(
        next_line.allow_node_operations_setting.as_deref(),
        Some(" \u{feff} ")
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

const ONEUPTIME_URL: (&str, &str) = ("ONEUPTIME_URL", "http://127.0.0.1:9");

/// What Node's Runner/Config.ts says as it refuses to start (recorded from
/// Node's code).
const NODE_NO_URL: &str = "ONEUPTIME_URL is not set";
const NODE_SHARED_RUNNER: &str = "ONEUPTIME_RUNNER_SHARED is set, but OneUptime no longer runs a shared Runner: its global Runners take AI code fixes now (the global-runner service of Docker Compose, the globalRunner deployment of the Helm chart). Remove this Runner from your deployment - with Docker Compose, npm run update (or docker compose up -d --remove-orphans) removes the old runner service.";
const NODE_NO_ID: &str = "ONEUPTIME_RUNNER_ID is not set. Create a Runner in your OneUptime dashboard (Runbooks > Runners) and copy its id and key into this container. (The Kubernetes agent's in-cluster Runner instead sets ONEUPTIME_INGESTION_KEY and ONEUPTIME_KUBERNETES_CLUSTER_NAME.)";
const NODE_NO_KEY: &str = "ONEUPTIME_RUNNER_KEY is not set. Create a Runner in your OneUptime dashboard (Runbooks > Runners) and copy its id and key into this container.";

#[test]
fn a_runner_starts_and_refuses_to_on_nodes_settings_in_its_words() -> TestResult {
    let cluster = ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "prod-eks");
    let ingestion_key = ("ONEUPTIME_INGESTION_KEY", "ingestion-key-for-a-test");
    let refusal = |vars: &[(&str, &str)]| -> Result<Option<String>, Box<dyn std::error::Error>> {
        Ok(config(vars)?
            .validate_for_run()
            .err()
            .map(|err| err.reason().to_string()))
    };
    for (vars, refused) in [
        (vec![ONEUPTIME_URL, RUNNER_ID, RUNNER_KEY], None),
        (vec![RUNNER_ID, RUNNER_KEY], Some(NODE_NO_URL)),
        (
            vec![("ONEUPTIME_URL", ""), RUNNER_ID, RUNNER_KEY],
            Some(NODE_NO_URL),
        ),
        (
            vec![
                ONEUPTIME_URL,
                RUNNER_ID,
                RUNNER_KEY,
                ("ONEUPTIME_RUNNER_SHARED", "true"),
            ],
            Some(NODE_SHARED_RUNNER),
        ),
        (
            vec![
                ONEUPTIME_URL,
                RUNNER_ID,
                RUNNER_KEY,
                ("ONEUPTIME_RUNNER_SHARED", " TRUE "),
            ],
            Some(NODE_SHARED_RUNNER),
        ),
        (
            vec![RUNNER_ID, RUNNER_KEY, ("ONEUPTIME_RUNNER_SHARED", "true")],
            Some(NODE_NO_URL),
        ),
        (vec![ONEUPTIME_URL, RUNNER_KEY], Some(NODE_NO_ID)),
        (vec![ONEUPTIME_URL, RUNNER_ID], Some(NODE_NO_KEY)),
        (vec![ONEUPTIME_URL], Some(NODE_NO_ID)),
        (vec![ONEUPTIME_URL, RUNNER_KEY, cluster], Some(NODE_NO_ID)),
        // With an id, a cluster's name and an ingestion key make no
        // Kubernetes agent: an ordinary Runner, as in Node.
        (
            vec![ONEUPTIME_URL, RUNNER_ID, RUNNER_KEY, cluster, ingestion_key],
            None,
        ),
    ] {
        assert_eq!(refusal(&vars)?.as_deref(), refused, "{vars:?}");
    }
    for spelling in ["yes", "1", "false"] {
        let vars = [
            ONEUPTIME_URL,
            RUNNER_ID,
            RUNNER_KEY,
            ("ONEUPTIME_RUNNER_SHARED", spelling),
        ];
        assert_eq!(refusal(&vars)?, None, "{spelling}");
    }
    assert!(
        !config(&[ONEUPTIME_URL, RUNNER_ID, RUNNER_KEY, cluster, ingestion_key])?
            .is_kubernetes_agent_mode
    );

    // Deprecated kubernetes-agent chart (14.0.2–14.0.8) settings are accepted
    // with a deprecation warning and resolve to `RunnerRegistrationMode::KubernetesAgent`.
    assert_eq!(refusal(&[ONEUPTIME_URL, cluster, ingestion_key])?, None);
    let legacy_k8s_cfg = config(&[ONEUPTIME_URL, cluster, ingestion_key])?;
    assert!(legacy_k8s_cfg.is_kubernetes_agent_mode);
    assert!(
        legacy_k8s_cfg
            .warnings
            .iter()
            .any(|w| w == ou_runbook::KUBERNETES_AGENT_REGISTRATION_DEPRECATED_WARNING),
        "expected deprecation warning in {:?}",
        legacy_k8s_cfg.warnings
    );
    assert_eq!(
        legacy_k8s_cfg.validate_registration()?,
        ou_runbook::RunnerRegistrationMode::KubernetesAgent {
            cluster_name: "prod-eks".to_string(),
            ingestion_key: "ingestion-key-for-a-test".to_string(),
        }
    );

    // An id Node would send as it is, which the server cannot know.
    assert_eq!(
        refusal(&[
            ONEUPTIME_URL,
            ("ONEUPTIME_RUNNER_ID", "runner-1"),
            RUNNER_KEY
        ])?
        .as_deref(),
        Some("ONEUPTIME_RUNNER_ID `runner-1` is not a valid UUID")
    );
    let mut empty_key = config(&[ONEUPTIME_URL, RUNNER_ID])?;
    empty_key.runner_key = Some(String::new());
    assert!(empty_key.validate_for_run().is_err());
    Ok(())
}

/// `PORT` as Node's `parseNumberEnvVar` reads it, and its warning when it
/// keeps the default (recorded from Node's code).
const NODE_PORTS: &[(&str, u16, Option<&str>)] = &[
    ("3877", 3877, None),
    (" 3877 ", 3877, None),
    ("0", 3875, Some("Invalid environment variable PORT=\"0\" (must be at least 1). Falling back to default 3875.")),
    ("65535", 65535, None),
    ("65536", 3875, Some("Invalid environment variable PORT=\"65536\" (must be at most 65535). Falling back to default 3875.")),
    ("3877.0", 3877, None),
    ("3877.5", 3875, Some("Invalid environment variable PORT=\"3877.5\" (expected a whole number). Falling back to default 3875.")),
    ("0x10", 16, None),
    ("1e3", 1000, None),
    ("abc", 3875, Some("Invalid environment variable PORT=\"abc\" (expected a whole number). Falling back to default 3875.")),
    ("", 3875, None),
    ("  ", 3875, None),
    ("+3877", 3877, None),
    ("-1", 3875, Some("Invalid environment variable PORT=\"-1\" (must be at least 1). Falling back to default 3875.")),
    ("Infinity", 3875, Some("Invalid environment variable PORT=\"Infinity\" (expected a whole number). Falling back to default 3875.")),
    ("3877abc", 3875, Some("Invalid environment variable PORT=\"3877abc\" (expected a whole number). Falling back to default 3875.")),
    (".5e4", 5000, None),
    ("0b11", 3, None),
    ("0o17", 15, None),
    ("-0x10", 3875, Some("Invalid environment variable PORT=\"-0x10\" (expected a whole number). Falling back to default 3875.")),
    ("1_000", 3875, Some("Invalid environment variable PORT=\"1_000\" (expected a whole number). Falling back to default 3875.")),
    ("\u{a0}3877\u{a0}", 3877, None),
    ("9007199254740993", 3875, Some("Invalid environment variable PORT=\"9007199254740993\" (expected a whole number). Falling back to default 3875.")),
    ("0x", 3875, Some("Invalid environment variable PORT=\"0x\" (expected a whole number). Falling back to default 3875.")),
    ("0xZZ", 3875, Some("Invalid environment variable PORT=\"0xZZ\" (expected a whole number). Falling back to default 3875.")),
    ("-Infinity", 3875, Some("Invalid environment variable PORT=\"-Infinity\" (expected a whole number). Falling back to default 3875.")),
    ("+Infinity", 3875, Some("Invalid environment variable PORT=\"+Infinity\" (expected a whole number). Falling back to default 3875.")),
    ("inf", 3875, Some("Invalid environment variable PORT=\"inf\" (expected a whole number). Falling back to default 3875.")),
    ("NaN", 3875, Some("Invalid environment variable PORT=\"NaN\" (expected a whole number). Falling back to default 3875.")),
    ("3877.", 3877, None),
    ("1E3", 1000, None),
    ("0X1f", 31, None),
];

#[test]
fn the_port_is_read_as_node_reads_it() -> TestResult {
    for (raw, port, warning) in NODE_PORTS {
        let cfg = config(&[("PORT", raw)])?;
        assert_eq!(cfg.metrics_port, *port, "{raw:?}");
        assert_eq!(
            cfg.warnings,
            warning.iter().map(|w| w.to_string()).collect::<Vec<_>>(),
            "{raw:?}"
        );
    }
    assert_eq!(config(&[])?.metrics_port, 3875);
    Ok(())
}

#[test]
fn a_sandbox_mode_node_does_not_know_is_host_mode_and_said_so() -> TestResult {
    let bogus = config(&[("ONEUPTIME_RUNNER_SANDBOX_MODE", " Bogus ")])?;
    assert_eq!(bogus.sandbox_mode, ou_runbook::SandboxRuntimeMode::Host);
    assert_eq!(
        bogus.warnings,
        vec!["ONEUPTIME_RUNNER_SANDBOX_MODE=\"Bogus\" is not a recognised sandbox mode; falling back to un-sandboxed host mode (refused on Global Runners). Valid values: host, docker, podman, gvisor, kata."]
    );
    let docker = config(&[("ONEUPTIME_RUNNER_SANDBOX_MODE", " Docker ")])?;
    assert_eq!(docker.sandbox_mode, ou_runbook::SandboxRuntimeMode::Docker);
    assert!(docker.warnings.is_empty());
    let blank = config(&[("ONEUPTIME_RUNNER_SANDBOX_MODE", "  ")])?;
    assert_eq!(blank.sandbox_mode, ou_runbook::SandboxRuntimeMode::Host);
    assert!(blank.warnings.is_empty());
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
fn a_runner_takes_code_fixes_unless_kubernetes_agent_or_disabled_locally() -> TestResult {
    // Ordinary Runners run the PollCodeFixWork loop and wire a CodeFixBackendClient
    // for KEDA queue-depth scraping unless turned off locally or in kubernetes-agent mode.
    for vars in [
        vec![ONEUPTIME_URL, RUNNER_ID, RUNNER_KEY],
        vec![
            ONEUPTIME_URL,
            RUNNER_ID,
            RUNNER_KEY,
            ("ONEUPTIME_RUNNER_ENABLE_CODE_FIXES", "true"),
        ],
    ] {
        let cfg = config(&vars)?;
        assert!(cfg.takes_code_fixes(), "{vars:?}");
        let runtime = ou_runbook::RunnerRuntime::from_config(cfg)?;
        assert!(runtime.metrics().code_fix_client.is_some(), "{vars:?}");
    }

    for vars in [
        vec![
            ONEUPTIME_URL,
            RUNNER_ID,
            RUNNER_KEY,
            ("ONEUPTIME_RUNNER_ENABLE_CODE_FIXES", "false"),
        ],
        vec![
            ONEUPTIME_URL,
            RUNNER_ID,
            RUNNER_KEY,
            ("ONEUPTIME_KUBERNETES_AGENT_MODE", "true"),
        ],
    ] {
        let cfg = config(&vars)?;
        assert!(!cfg.takes_code_fixes(), "{vars:?}");
        let runtime = ou_runbook::RunnerRuntime::from_config(cfg)?;
        assert!(runtime.metrics().code_fix_client.is_none(), "{vars:?}");
    }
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

#[test]
fn the_runners_temporary_directory_is_where_nodes_os_tmpdir_finds_it() -> TestResult {
    // Node's os.tmpdir() for each environment: TMPDIR, then TMP, then TEMP,
    // the first set and not empty, else /tmp. (A trailing "/" makes no
    // difference to a path.)
    for (vars, temp_dir) in [
        (vec![], "/tmp"),
        (vec![("TMPDIR", "/a/b/")], "/a/b"),
        (vec![("TMPDIR", ""), ("TMP", "/t/")], "/t"),
        (vec![("TMP", "/t")], "/t"),
        (vec![("TEMP", "/e")], "/e"),
        (vec![("TMP", ""), ("TEMP", "/e2")], "/e2"),
        (vec![("TMPDIR", " /sp ")], " /sp "),
        (
            vec![("TMPDIR", "/first"), ("TMP", "/second"), ("TEMP", "/third")],
            "/first",
        ),
    ] {
        assert_eq!(
            config(&vars)?.temp_dir,
            std::path::PathBuf::from(temp_dir),
            "{vars:?}"
        );
    }
    Ok(())
}

/// `LOG_LEVEL` as Node's `readLogLevel` reads it, and its warning when it
/// logs at INFO instead (recorded from Node's code).
const NODE_LOG_LEVELS: &[(Option<&str>, &str, Option<&str>)] = &[
    (None, "INFO", None),
    (Some(""), "INFO", None),
    (Some("  "), "INFO", None),
    (Some("debug"), "DEBUG", None),
    (Some("Info"), "INFO", None),
    (Some(" WARN "), "WARN", None),
    (Some("warning"), "WARN", None),
    (Some("Warning"), "WARN", None),
    (Some("error"), "ERROR", None),
    (Some("off"), "OFF", None),
    (Some("OFF "), "OFF", None),
    (Some("trace"), "INFO", Some("Invalid environment variable LOG_LEVEL=\"trace\" (expected one of DEBUG, INFO, WARN, ERROR, OFF, in any case). Logging at INFO instead.")),
    (Some("verbose"), "INFO", Some("Invalid environment variable LOG_LEVEL=\"verbose\" (expected one of DEBUG, INFO, WARN, ERROR, OFF, in any case). Logging at INFO instead.")),
    (Some("\u{a0}debug\u{a0}"), "DEBUG", None),
    (Some("\u{131}nfo"), "INFO", None),
    (Some("information"), "INFO", Some("Invalid environment variable LOG_LEVEL=\"information\" (expected one of DEBUG, INFO, WARN, ERROR, OFF, in any case). Logging at INFO instead.")),
    (Some("2"), "INFO", Some("Invalid environment variable LOG_LEVEL=\"2\" (expected one of DEBUG, INFO, WARN, ERROR, OFF, in any case). Logging at INFO instead.")),
];

/// `LOG_FORMAT` as Node's `readLogFormat` reads it: JSON or not, and its
/// warning when it logs text instead (recorded from Node's code).
const NODE_LOG_FORMATS: &[(Option<&str>, bool, Option<&str>)] = &[
    (None, false, None),
    (Some(""), false, None),
    (Some("text"), false, None),
    (Some(" JSON "), true, None),
    (Some("Json"), true, None),
    (Some("logfmt"), false, Some("Invalid environment variable LOG_FORMAT=\"logfmt\" (expected one of text, json, in any case). Logging as text instead.")),
    (Some("pretty"), false, Some("Invalid environment variable LOG_FORMAT=\"pretty\" (expected one of text, json, in any case). Logging as text instead.")),
    (Some("\u{a0}json"), true, None),
];

#[test]
fn the_log_level_and_format_are_read_as_node_reads_them() -> TestResult {
    use tracing::level_filters::LevelFilter;
    for (raw, level, warning) in NODE_LOG_LEVELS {
        let cfg = config(
            &raw.map(|raw| ("LOG_LEVEL", raw))
                .into_iter()
                .collect::<Vec<_>>(),
        )?;
        assert_eq!(cfg.log_level, *level, "{raw:?}");
        assert_eq!(
            cfg.warnings.first().map(String::as_str),
            *warning,
            "{raw:?}"
        );
    }
    for (raw, json, warning) in NODE_LOG_FORMATS {
        let cfg = config(
            &raw.map(|raw| ("LOG_FORMAT", raw))
                .into_iter()
                .collect::<Vec<_>>(),
        )?;
        assert_eq!(cfg.json_logs, *json, "{raw:?}");
        assert_eq!(
            cfg.warnings.first().map(String::as_str),
            *warning,
            "{raw:?}"
        );
    }
    for (level, filter) in [
        ("DEBUG", LevelFilter::DEBUG),
        ("INFO", LevelFilter::INFO),
        ("WARN", LevelFilter::WARN),
        ("ERROR", LevelFilter::ERROR),
        ("OFF", LevelFilter::OFF),
    ] {
        assert_eq!(config(&[("LOG_LEVEL", level)])?.log_level_filter(), filter);
    }
    Ok(())
}

/// `GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS` as Node's GracefulShutdown reads
/// it, and its warning when it keeps the default (recorded from Node's
/// code).
const NODE_SHUTDOWN_TIMEOUTS: &[(Option<&str>, u64, Option<&str>)] = &[
    (None, 45000, None),
    (Some(""), 45000, None),
    (Some("  "), 45000, None),
    (Some("25000"), 25000, None),
    (Some(" 25000 "), 25000, None),
    (Some("4999"), 5000, None),
    (Some("5000"), 5000, None),
    (Some("300000"), 300000, None),
    (Some("300001"), 300000, None),
    (Some("-1"), 45000, Some("GracefulShutdown: invalid GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS=\"-1\" (expected integer milliseconds). Using default 45000ms.")),
    (Some("+25000"), 45000, Some("GracefulShutdown: invalid GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS=\"+25000\" (expected integer milliseconds). Using default 45000ms.")),
    (Some("25000ms"), 45000, Some("GracefulShutdown: invalid GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS=\"25000ms\" (expected integer milliseconds). Using default 45000ms.")),
    (Some("2.5e4"), 45000, Some("GracefulShutdown: invalid GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS=\"2.5e4\" (expected integer milliseconds). Using default 45000ms.")),
    (Some("0"), 5000, None),
    (Some("99999999999999999999"), 45000, Some("GracefulShutdown: invalid GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS=\"99999999999999999999\". Using default 45000ms.")),
    (Some("\u{a0}25000"), 25000, None),
    (Some("\u{661}\u{662}\u{663}\u{664}\u{665}"), 45000, Some("GracefulShutdown: invalid GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS=\"\u{661}\u{662}\u{663}\u{664}\u{665}\" (expected integer milliseconds). Using default 45000ms.")),
];

#[test]
fn the_time_to_stop_is_read_as_node_reads_it() -> TestResult {
    for (raw, ms, warning) in NODE_SHUTDOWN_TIMEOUTS {
        let vars: Vec<_> = raw
            .map(|raw| ("GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS", raw))
            .into_iter()
            .collect();
        let cfg = config(&vars)?;
        assert_eq!(cfg.shutdown_overall_timeout_ms, *ms, "{raw:?}");
        assert_eq!(
            cfg.warnings.first().map(String::as_str),
            *warning,
            "{raw:?}"
        );
    }
    Ok(())
}
