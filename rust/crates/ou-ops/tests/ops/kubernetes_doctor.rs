//! Comprehensive tests for `doctor/kubernetes/{mod,findings,run}.rs`.

use std::cell::RefCell;
use std::net::Ipv4Addr;
use std::sync::Arc;

use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use chrono::{Duration, TimeZone, Utc};
use ou_ops::doctor::kubernetes::{
    address_from_here_findings, app_answer_of, app_server_findings, chart_findings_of,
    request_from_here, run, AddressAnswer, AppAnswer, KubernetesDoctorArgs, OptionProblem,
};
use ou_ops::doctor::server::ServerWords;
use ou_ops::http::Answer;
use ou_ops::in_container::APP_ANSWER_MARK;
use ou_ops::runner::{Command, Finished, Runner};
use rcgen::{CertificateParams, KeyPair, SanType};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::json;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::common::{closed_port, serve, Terminal, TestResult};

struct KubeMock {
    rules: Vec<(String, Finished)>,
    seen: RefCell<Vec<String>>,
}

impl KubeMock {
    fn new(rules: Vec<(&str, Finished)>) -> Self {
        Self {
            rules: rules.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            seen: RefCell::new(Vec::new()),
        }
    }
}

impl Runner for KubeMock {
    fn run(&self, command: &Command) -> Finished {
        let shown = command.shown();
        self.seen.borrow_mut().push(shown.clone());
        for (needle, res) in &self.rules {
            if shown.contains(needle.as_str()) {
                return res.clone();
            }
        }
        Finished::exited(0, "{\"items\":[]}")
    }
}

fn base_args() -> KubernetesDoctorArgs {
    KubernetesDoctorArgs {
        namespace: Some("ou".to_string()),
        release: Some("ou".to_string()),
        context: Some("prod".to_string()),
        ..KubernetesDoctorArgs::default()
    }
}

fn ok_json(v: &serde_json::Value) -> Finished {
    Finished::exited(0, &v.to_string())
}

fn err_stderr(msg: &str) -> Finished {
    Finished {
        stderr: msg.to_string(),
        ..Finished::exited(1, "")
    }
}

#[tokio::test]
async fn kubernetes_doctor_preflight_options_namespace_discovery_and_rbac_stops() -> TestResult {
    let now = Utc
        .with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
        .single()
        .unwrap_or_default();

    // 1. Invalid --since and explicit OptionProblem
    let mut bad_since = base_args();
    bad_since.since = "nonsense".to_string();
    let mut t = Terminal::default();
    assert_eq!(
        run(&bad_since, &mut t.console(), &KubeMock::new(vec![]), now).await,
        2
    );
    assert!(t.said().contains("--since nonsense is not a time"));

    let mut with_problem = base_args();
    with_problem.problem = Some(OptionProblem {
        problem: "bad flag".to_string(),
        fix: None,
    });
    let mut t = Terminal::default();
    assert_eq!(
        run(&with_problem, &mut t.console(), &KubeMock::new(vec![]), now).await,
        2
    );
    assert!(t.said().contains("bad flag"));

    // 2. kubectl missing & kubectl broken
    let r_missing = KubeMock::new(vec![("version --client", Finished::not_run("not-found"))]);
    let mut t = Terminal::default();
    assert_eq!(
        run(&base_args(), &mut t.console(), &r_missing, now).await,
        2
    );
    assert!(t.said().contains("kubectl is not on PATH"));

    let r_broken = KubeMock::new(vec![(
        "version --client",
        err_stderr(
            "W1212 12:00:00 klog line\nDefaulted container foo\nWarning: old\nbroken binary",
        ),
    )]);
    let mut t = Terminal::default();
    assert_eq!(run(&base_args(), &mut t.console(), &r_broken, now).await, 2);
    assert!(t.said().contains("broken binary"));

    // 3. Missing context & credentials refused
    let r_no_ctx = KubeMock::new(vec![
        ("version --client", Finished::exited(0, "{}")),
        (
            "/version",
            err_stderr("error: context \"prod\" does not exist"),
        ),
    ]);
    let mut t = Terminal::default();
    assert_eq!(run(&base_args(), &mut t.console(), &r_no_ctx, now).await, 2);
    assert!(t.said().contains("has no context named prod"));

    let r_unauth = KubeMock::new(vec![
        ("version --client", Finished::exited(0, "{}")),
        (
            "/version",
            err_stderr("error: You must be logged in to the server (Unauthorized)"),
        ),
    ]);
    let mut t = Terminal::default();
    assert_eq!(run(&base_args(), &mut t.console(), &r_unauth, now).await, 2);
    assert!(t.said().contains("did not accept your credentials"));

    // 4. Namespace discovery: ambiguous across 2 namespaces
    let no_ns = KubernetesDoctorArgs::default();
    let r_ambig = KubeMock::new(vec![
        ("version --client", Finished::exited(0, "{}")),
        ("current-context", Finished::exited(0, "prod\n")),
        ("/version", Finished::exited(0, "{}")),
        (
            "get pods -A",
            ok_json(&json!({
                "items": [
                    {"metadata": {"name": "a", "namespace": "ns-a"}},
                    {"metadata": {"name": "b", "namespace": "ns-b"}}
                ]
            })),
        ),
    ]);
    let mut t = Terminal::default();
    assert_eq!(run(&no_ns, &mut t.console(), &r_ambig, now).await, 2);
    assert!(t.said().contains("more than one namespace (ns-a, ns-b)"));

    // 5. Namespace discovery: -A refused -> falls back to minify -> none found -> namespace-not-found
    let r_not_found = KubeMock::new(vec![
        ("version --client", Finished::exited(0, "{}")),
        ("current-context", Finished::exited(0, "prod\n")),
        ("/version", Finished::exited(0, "{}")),
        (
            "get pods -A",
            err_stderr("Error from server (Forbidden): pods"),
        ),
        ("config view --minify", Finished::exited(0, "staging")),
        ("-n staging get pods", ok_json(&json!({"items": []}))),
    ]);
    let mut t = Terminal::default();
    assert_eq!(run(&no_ns, &mut t.console(), &r_not_found, now).await, 2);
    assert!(t.said().contains("Could not find the namespace"));

    // 6. Namespace discovery via minify fallback succeeds, then list pods refused -> access-pods-refused
    let r_no_pods_perm = KubeMock::new(vec![
        ("version --client", Finished::exited(0, "{}")),
        ("current-context", Finished::exited(0, "prod\n")),
        ("/version", Finished::exited(0, "{}")),
        ("get pods -A", err_stderr("Error from server (Forbidden)")),
        ("config view --minify", Finished::exited(0, "staging")),
        (
            "-n staging get pods -l appname=oneuptime",
            ok_json(
                &json!({"items": [{"metadata": {"name": "ou-app-1", "namespace": "staging"}}]}),
            ),
        ),
        ("auth can-i list pods", Finished::exited(1, "no\n")),
    ]);
    let mut t = Terminal::default();
    assert_eq!(run(&no_ns, &mut t.console(), &r_no_pods_perm, now).await, 2);
    assert!(t
        .said()
        .contains("does not let you list pods in namespace staging"));

    // 7. get pods fails -> pods-unchecked; RBAC no on exec/logs/events/pvc + Forbidden on jobs/hpa/service
    let r_refusals = KubeMock::new(vec![
        ("version --client", Finished::exited(0, "{}")),
        ("/version", Finished::exited(0, "{}")),
        ("auth can-i list pods", Finished::exited(0, "yes\n")),
        (
            "auth can-i create pods --subresource=exec",
            Finished::exited(1, "no\n"),
        ),
        (
            "auth can-i get pods --subresource=log",
            Finished::exited(1, "no\n"),
        ),
        ("auth can-i list events", Finished::exited(1, "no\n")),
        (
            "auth can-i list persistentvolumeclaims",
            Finished::exited(1, "no\n"),
        ),
        ("get pods -o json", err_stderr("server timeout")),
        (
            "get jobs",
            err_stderr("Error from server (Forbidden): jobs"),
        ),
        ("get hpa", err_stderr("Error from server (Forbidden): hpa")),
        ("get configmap", err_stderr("NotFound")),
        (
            "get service",
            err_stderr("Error from server (Forbidden): service"),
        ),
    ]);
    let mut args = base_args();
    args.json = true;
    let mut t = Terminal::default();
    let code = run(&args, &mut t.console(), &r_refusals, now).await;
    assert_eq!(code, 2);
    let report: serde_json::Value = serde_json::from_str(&t.said())?;
    let ids: Vec<&str> = report["skipped"]
        .as_array()
        .map(|a| a.iter().filter_map(|f| f["id"].as_str()).collect())
        .unwrap_or_default();
    assert!(ids.contains(&"pods-unchecked"), "{ids:?}");
    assert!(ids.contains(&"access-exec-refused"), "{ids:?}");
    assert!(ids.contains(&"access-logs-refused"), "{ids:?}");
    assert!(ids.contains(&"access-events-refused"), "{ids:?}");
    assert!(ids.contains(&"access-volumes-refused"), "{ids:?}");
    assert!(ids.contains(&"access-jobs-refused"), "{ids:?}");
    assert!(ids.contains(&"access-autoscalers-refused"), "{ids:?}");
    assert!(ids.contains(&"access-services-refused"), "{ids:?}");

    // 8. Empty pods -> pods-missing & app-pod-missing & non-Forbidden errors on jobs/pvc/hpa/service
    let r_empty = KubeMock::new(vec![
        ("version --client", Finished::exited(0, "{}")),
        ("/version", Finished::exited(0, "{}")),
        ("auth can-i", Finished::exited(0, "yes\n")),
        ("get pods -o json", ok_json(&json!({"items": []}))),
        ("get jobs", err_stderr("jobs timeout")),
        ("get pvc", err_stderr("pvc timeout")),
        ("get hpa", err_stderr("hpa timeout")),
        ("get configmap", err_stderr("NotFound")),
        ("get service", err_stderr("service timeout")),
    ]);
    let mut t = Terminal::default();
    assert_eq!(run(&base_args(), &mut t.console(), &r_empty, now).await, 1);
    assert!(t.said().contains("No pods found with label"));
    assert!(t.said().contains("No app pod is running"));
    Ok(())
}

#[tokio::test]
async fn kubernetes_doctor_pod_signals_nodes_migrate_pvc_hpa_chart_and_logs() -> TestResult {
    let now = Utc
        .with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
        .single()
        .unwrap_or_default();
    let recent_iso = (now - Duration::minutes(3)).to_rfc3339();
    let old_iso = (now - Duration::hours(2)).to_rfc3339();

    let pods = json!({
        "items": [
            // Pending unscheduled pod
            {
                "metadata": {"name": "ou-pending-1", "labels": {"appname": "oneuptime", "app": "ou-worker"}},
                "status": {"phase": "Pending"}
            },
            // Init container crashing + app container ImagePullBackOff + CreateContainerConfigError + OOMKilled + restarting
            {
                "metadata": {"name": "ou-broken-1", "labels": {"appname": "oneuptime", "app": "ou-broken"}},
                "spec": {"nodeName": "node-1"},
                "status": {
                    "phase": "Running",
                    "initContainerStatuses": [
                        {
                            "name": "wait-pg",
                            "restartCount": 4,
                            "state": {"waiting": {"reason": "CrashLoopBackOff"}},
                            "lastState": {
                                "terminated": {
                                    "reason": "Error",
                                    "exitCode": 1,
                                    "finishedAt": recent_iso,
                                    "message": "connection refused to postgres"
                                }
                            }
                        }
                    ],
                    "containerStatuses": [
                        {
                            "name": "pull-fail",
                            "restartCount": 0,
                            "state": {"waiting": {"reason": "ImagePullBackOff", "message": "manifest unknown"}}
                        },
                        {
                            "name": "cfg-fail",
                            "restartCount": 0,
                            "state": {"waiting": {"reason": "CreateContainerConfigError", "message": "secret missing"}}
                        },
                        {
                            "name": "oom-c",
                            "restartCount": 2,
                            "state": {"running": {}},
                            "lastState": {
                                "terminated": {"reason": "OOMKilled", "exitCode": 137, "finishedAt": recent_iso}
                            }
                        },
                        {
                            "name": "flaky-c",
                            "restartCount": 1,
                            "state": {"running": {}},
                            "lastState": {
                                "terminated": {"reason": "Error", "exitCode": 2, "finishedAt": recent_iso}
                            }
                        },
                        {
                            "name": "old-restarts",
                            "restartCount": 5,
                            "state": {"running": {}},
                            "lastState": {
                                "terminated": {"reason": "Error", "exitCode": 1, "finishedAt": old_iso}
                            }
                        },
                        {
                            "name": "crash-c",
                            "restartCount": 3,
                            "state": {"waiting": {"reason": "CrashLoopBackOff"}},
                            "lastState": {
                                "terminated": {"reason": "Error", "exitCode": 1, "finishedAt": recent_iso}
                            }
                        }
                    ]
                }
            },
            // Running pod NotReady > 120s
            {
                "metadata": {"name": "ou-notready-1", "labels": {"appname": "oneuptime", "app": "ou-probe"}},
                "spec": {"nodeName": "node-2"},
                "status": {
                    "phase": "Running",
                    "conditions": [{"type": "Ready", "status": "False", "lastTransitionTime": old_iso}],
                    "containerStatuses": [{"name": "probe", "restartCount": 0, "state": {"running": {}}}]
                }
            },
            // Healthy app pod + CNPG & ClickHouse operator pods
            {
                "metadata": {"name": "ou-app-1", "labels": {"appname": "oneuptime", "app": "ou-app"}},
                "spec": {
                    "nodeName": "node-1",
                    "containers": [{
                        "name": "ou-app",
                        "env": [
                            {"name": "HOST", "value": "localhost"},
                            {"name": "HTTP_PROTOCOL", "value": "https"}
                        ]
                    }]
                },
                "status": {
                    "phase": "Running",
                    "conditions": [{"type": "Ready", "status": "True"}],
                    "containerStatuses": [
                        {"name": "ou-app", "restartCount": 1, "state": {"running": {}}},
                        {"name": "sidecar", "restartCount": 0, "state": {"running": {}}}
                    ]
                }
            },
            {
                "metadata": {"name": "ou-pg-1", "labels": {"cnpg.io/cluster": "ou-postgresql-cnpg"}},
                "spec": {"nodeName": "node-1"},
                "status": {"phase": "Running", "containerStatuses": [{"name": "pg", "restartCount": 0, "state": {"running": {}}}]}
            },
            {
                "metadata": {"name": "ou-ch-1", "labels": {"clickhouse.altinity.com/chi": "ou-clickhouse-altinity"}},
                "spec": {"nodeName": "node-1"},
                "status": {"phase": "Running", "containerStatuses": [{"name": "ch", "restartCount": 0, "state": {"running": {}}}]}
            },
            // 4 evicted pods -> triggers "; and 1 more"
            {"metadata": {"name": "ev-1"}, "status": {"phase": "Failed", "reason": "Evicted", "message": "disk pressure"}},
            {"metadata": {"name": "ev-2"}, "status": {"phase": "Failed", "reason": "Evicted", "message": ""}},
            {"metadata": {"name": "ev-3"}, "status": {"phase": "Failed", "reason": "Evicted", "message": "mem"}},
            {"metadata": {"name": "ev-4"}, "status": {"phase": "Failed", "reason": "Evicted", "message": "mem"}}
        ]
    });

    let events = json!({
        "items": [
            {
                "involvedObject": {"kind": "Pod", "name": "ou-pending-1"},
                "reason": "FailedScheduling",
                "eventTime": recent_iso,
                "message": "0/2 nodes available: insufficient memory"
            },
            {
                "involvedObject": {"kind": "Pod", "name": "ou-pending-1"},
                "reason": "FailedMount",
                "lastTimestamp": recent_iso,
                "message": "Unable to attach or mount volumes"
            },
            {
                "involvedObject": {"kind": "Pod", "name": "ou-app-1"},
                "reason": "FailedAttachVolume",
                "lastTimestamp": recent_iso,
                "message": "Multi-Attach error"
            },
            {
                "involvedObject": {"kind": "Pod", "name": "ou-notready-1"},
                "reason": "Unhealthy",
                "lastTimestamp": recent_iso,
                "message": "Readiness probe failed: HTTP 503"
            },
            {
                "involvedObject": {"kind": "PersistentVolumeClaim", "name": "pvc-with-class"},
                "reason": "ProvisioningFailed",
                "lastTimestamp": recent_iso,
                "message": "quota exceeded"
            }
        ]
    });

    let nodes = json!({
        "items": [
            {
                "metadata": {"name": "node-1"},
                "status": {
                    "conditions": [
                        {"type": "Ready", "status": "True"},
                        {"type": "MemoryPressure", "status": "True", "message": "low mem"},
                        {"type": "DiskPressure", "status": "True", "message": "low disk"},
                        {"type": "PIDPressure", "status": "True", "message": "too many pids"}
                    ]
                }
            },
            {
                "metadata": {"name": "node-2"},
                "status": {
                    "conditions": [
                        {"type": "Ready", "status": "False", "reason": "KubeletNotReady", "message": "PLEG unhealthy"}
                    ]
                }
            },
            {
                "metadata": {"name": "unused-node"},
                "status": {"conditions": [{"type": "Ready", "status": "False"}]}
            }
        ]
    });

    let jobs = json!({
        "items": [
            {
                "metadata": {
                    "name": "ou-migrate-1",
                    "creationTimestamp": recent_iso,
                    "annotations": {"helm.sh/hook": "pre-upgrade"}
                },
                "status": {
                    "failed": 2,
                    "conditions": [{"type": "Failed", "status": "True", "reason": "DeadlineExceeded"}]
                }
            }
        ]
    });

    let pvcs = json!({
        "items": [
            {"metadata": {"name": "pvc-no-class"}, "spec": {}, "status": {"phase": "Pending"}},
            {"metadata": {"name": "pvc-with-class"}, "spec": {"storageClassName": "gp3"}, "status": {"phase": "Pending"}},
            {"metadata": {"name": "pvc-bound"}, "spec": {}, "status": {"phase": "Bound"}}
        ]
    });
    let storage_classes = json!({"items": [{"metadata": {"name": "gp3"}}]});
    let hpas = json!({
        "items": [
            {"metadata": {"name": "ou-app-hpa"}, "spec": {"maxReplicas": 5}, "status": {"currentReplicas": 5}}
        ]
    });
    let chart_cm = json!({
        "data": {
            "findings.txt": "fix|old-db|Old database image|Upgrade PG\nwarn||Minor warning|\n"
        }
    });
    let app_answer_line = format!(
        "{APP_ANSWER_MARK}{}",
        json!({
            "status": 200,
            "body": json!({
                "findings": [
                    {"id": "chart-configuration-old-db", "level": "fix", "title": "Chart", "sentence": "Dup"},
                    {"id": "db-slow", "level": "warn", "title": "Postgres", "sentence": "Slow query."}
                ],
                "products": {"switchedOff": [{"title": "Logs"}], "unknownNames": ["bogus"]},
                "checked": ["postgres", "queue-workers"],
                "version": {"current": "18.8.0", "latest": true}
            })
            .to_string()
        })
    );

    let r = KubeMock::new(vec![
        ("version --client", Finished::exited(0, "{}")),
        ("/version", Finished::exited(0, "{}")),
        ("auth can-i", Finished::exited(0, "yes\n")),
        ("get pods -o json", ok_json(&pods)),
        ("get events -o json", ok_json(&events)),
        ("get nodes -o json", ok_json(&nodes)),
        ("get jobs", ok_json(&jobs)),
        ("logs job/ou-migrate-1", Finished::exited(0, "ERROR: migration failed on step 3\n")),
        ("get pvc -o json", ok_json(&pvcs)),
        ("get storageclass -o json", ok_json(&storage_classes)),
        ("get hpa -o json", ok_json(&hpas)),
        ("get configmap ou-chart-findings", ok_json(&chart_cm)),
        ("in-container doctor", Finished::exited(0, &app_answer_line)),
        ("get service ou-nginx", err_stderr("Error from server (NotFound): services \"ou-nginx\" not found")),
        (
            "logs ou-broken-1 -c wait-pg --previous",
            Finished::exited(0, "at Foo.bar (/app/index.js:10:5)\nERROR: ECONNREFUSED 10.0.0.1:5432\n"),
        ),
        (
            "logs ou-broken-1 -c crash-c --previous",
            err_stderr("previous terminated container not found"),
        ),
        (
            "logs ou-app-1 -c ou-app --timestamps",
            Finished::exited(
                0,
                "2026-12-12T11:55:00.123456Z {\"level\":\"error\",\"reference\":\"req-1\",\"message\":\"DB timeout\"}\n\
                 2026-12-12T11:56:00Z ERROR plain error without fraction\n\
                 badts ERROR plain error with odd timestamp\n\
                 2026-12-12T11:57:00Z     at stackFrame (/src/a.js:1:1)\n",
            ),
        ),
        (
            "logs ou-app-1 -c sidecar --timestamps",
            err_stderr("container sidecar error"),
        ),
        ("logs ", Finished::exited(0, "")),
    ]);

    let mut args = base_args();
    args.logs = true;
    args.all = true;
    let mut t = Terminal::default();
    let code = run(&args, &mut t.console(), &r, now).await;
    assert_eq!(code, 1);
    let out = t.said();
    for expected in [
        "Pods are Pending and not scheduled",
        "wait-pg is in CrashLoopBackOff",
        "cannot pull its image (ImagePullBackOff)",
        "could not be created (CreateContainerConfigError)",
        "OOMKilled, its memory limit is too low",
        "flaky-c restarted once",
        "old-restarts restarted 5 times",
        "ou-notready-1 is Running but not Ready",
        "4 pods were evicted",
        "FailedMount",
        "FailedAttachVolume",
        "MemoryPressure",
        "DiskPressure",
        "PIDPressure",
        "NotReady",
        "The migrate Job ou-migrate-1 failed (DeadlineExceeded)",
        "PersistentVolumeClaim pvc-no-class is Pending",
        "PersistentVolumeClaim pvc-with-class is Pending",
        "HorizontalPodAutoscalers pinned at maxReplicas",
        "Old database image",
        "Errors logged",
        "DB timeout",
        "Could not read the log of ou-app-1/sidecar",
        "The Kubernetes guide has more:",
    ] {
        assert!(out.contains(expected), "missing {expected:?} in:\n{out}");
    }

    // Unknown --component triggers logs-component-unknown
    let mut comp_args = base_args();
    comp_args.component = Some("nonexistent".to_string());
    let mut t2 = Terminal::default();
    let _ = run(&comp_args, &mut t2.console(), &r, now).await;
    assert!(t2
        .said()
        .contains("No OneUptime pod is of component nonexistent"));

    // Migrate job variants: complete, slow, retrying (with major-skip refusal), running; plus 0 storage classes
    for (job_json, log_text, expected) in [
        (
            json!({"items": [{"metadata": {"name": "mig-ok", "creationTimestamp": old_iso}, "status": {"completionTime": recent_iso, "conditions": [{"type": "Complete", "status": "True"}]}}]}),
            "",
            "applied its release's migrations",
        ),
        (
            json!({"items": [{"metadata": {"name": "mig-slow", "creationTimestamp": old_iso}, "status": {"startTime": old_iso, "failed": 1}}]}),
            "still migrating large table",
            "has run for",
        ),
        (
            json!({"items": [{"metadata": {"name": "mig-retry", "creationTimestamp": recent_iso}, "status": {"startTime": recent_iso, "failed": 1}}]}),
            "cannot jump directly from major version 17 to 19 (upgrade through 18 first)",
            "trying its migrations again",
        ),
        (
            json!({"items": [{"metadata": {"name": "mig-run", "creationTimestamp": recent_iso}, "status": {"startTime": recent_iso}}]}),
            "",
            "the new release's pods wait for its migrations",
        ),
    ] {
        let r_job = KubeMock::new(vec![
            ("version --client", Finished::exited(0, "{}")),
            ("/version", Finished::exited(0, "{}")),
            ("auth can-i", Finished::exited(0, "yes\n")),
            ("get pods -o json", ok_json(&json!({"items": []}))),
            ("get jobs", ok_json(&job_json)),
            ("logs job/", Finished::exited(0, log_text)),
            (
                "get pvc -o json",
                ok_json(
                    &json!({"items": [{"metadata": {"name": "p1"}, "spec": {}, "status": {"phase": "Pending"}}]}),
                ),
            ),
            ("get storageclass -o json", ok_json(&json!({"items": []}))),
            ("get configmap", err_stderr("NotFound")),
            ("get service", err_stderr("NotFound")),
        ]);
        let mut a = base_args();
        a.all = true;
        let mut tm = Terminal::default();
        let _ = run(&a, &mut tm.console(), &r_job, now).await;
        assert!(
            tm.said().contains(expected),
            "missing {expected:?} in:\n{}",
            tm.said()
        );
    }
    Ok(())
}

#[tokio::test]
async fn kubernetes_doctor_app_answers_exec_failures_chart_and_address_from_here() -> TestResult {
    // chart_findings_of empty -> chart-configuration-ok
    let ok_chart = chart_findings_of("");
    assert_eq!(ok_chart[0].id.as_deref(), Some("chart-configuration-ok"));

    // app_answer_of & app_server_findings across Skipped / Failed / Answered
    let words = ServerWords::kubernetes("ou", "ou", "kubectl", "oneuptime doctor --kubernetes");
    assert_eq!(app_answer_of(&Finished::not_run("err")), None);
    let skipped_err = app_answer_of(&Finished::exited(
        0,
        &format!("{APP_ANSWER_MARK}{{\"skipped\":true,\"keyFile\":\"/sec/k\",\"keyFileError\":\"EACCES\"}}"),
    ));
    assert!(matches!(skipped_err, Some(AppAnswer::Skipped { .. })));
    if let Some(ans) = skipped_err {
        let f = app_server_findings(&ans, None, &words);
        assert_eq!(f[0].id.as_deref(), Some("server-key-file-unreadable"));
    }
    let skipped_placeholder = app_answer_of(&Finished::exited(
        0,
        &format!("{APP_ANSWER_MARK}{{\"skipped\":true,\"keyFile\":\"/sec/k\"}}"),
    ));
    if let Some(ans) = skipped_placeholder {
        let f = app_server_findings(&ans, None, &words);
        assert_eq!(f[0].id.as_deref(), Some("server-key-placeholder"));
        assert!(f[0].message.contains("/sec/k"));
    }
    let skipped_no_file = AppAnswer::Skipped {
        key_file: None,
        key_file_error: None,
    };
    assert_eq!(
        app_server_findings(&skipped_no_file, None, &words)[0]
            .id
            .as_deref(),
        Some("server-key-placeholder")
    );
    let refused_with_file = AppAnswer::Answered {
        answer: Answer {
            status: 401,
            body: String::new(),
            json: None,
        },
        key_file: Some("/sec/k".to_string()),
    };
    assert!(app_server_findings(&refused_with_file, None, &words)[0]
        .message
        .contains("/sec/k"));
    let failed_ans = app_answer_of(&Finished::exited(
        0,
        &format!("{APP_ANSWER_MARK}{{\"error\":\"ECONNREFUSED\"}}"),
    ));
    if let Some(ans) = failed_ans {
        assert_eq!(
            app_server_findings(&ans, None, &words)[0].id.as_deref(),
            Some("server-not-answering")
        );
    }

    // address_from_here_findings: all status & error branches
    assert_eq!(
        address_from_here_findings(
            "https://a.example",
            "a.example",
            None,
            &AddressAnswer::Status(200)
        )[0]
        .id
        .as_deref(),
        Some("address-answers-from-here")
    );
    assert_eq!(
        address_from_here_findings(
            "http://a.example",
            "a.example",
            Some("proof"),
            &AddressAnswer::Status(200)
        )[0]
        .id
        .as_deref(),
        Some("address-reaches-from-here")
    );
    assert_eq!(
        address_from_here_findings(
            "http://a.example",
            "a.example",
            Some("proof"),
            &AddressAnswer::Status(502)
        )[0]
        .id
        .as_deref(),
        Some("address-not-this-oneuptime-from-here")
    );
    for (code, expected_id) in [
        ("ENOTFOUND", "host-does-not-resolve-from-here"),
        ("ECONNREFUSED", "address-refused-from-here"),
        ("ETIMEDOUT", "address-timed-out-from-here"),
        ("CERT_HAS_EXPIRED", "certificate-refused-from-here"),
        ("OTHER", "address-unreachable-from-here"),
    ] {
        let f = address_from_here_findings(
            "https://a.example",
            "a.example",
            None,
            &AddressAnswer::Failed {
                code: code.to_string(),
                message: "detail".to_string(),
            },
        );
        assert_eq!(f[0].id.as_deref(), Some(expected_id));
    }

    // request_from_here against real loopback HTTP, dead port, and self-signed TLS server
    let http_addr = serve(Router::new().route("/", get(|| async { StatusCode::OK }))).await?;
    assert_eq!(
        request_from_here(&format!("http://{http_addr}/")).await,
        AddressAnswer::Status(200)
    );
    let dead = closed_port().await?;
    assert!(matches!(
        request_from_here(&format!("http://127.0.0.1:{dead}/")).await,
        AddressAnswer::Failed { ref code, .. } if code == "ECONNREFUSED"
    ));

    // Self-signed TLS server -> certificate problem code
    let mut params = CertificateParams::default();
    params.subject_alt_names = vec![SanType::IpAddress(std::net::IpAddr::V4(
        Ipv4Addr::LOCALHOST,
    ))];
    let key = KeyPair::generate()?;
    let cert = params.self_signed(&key)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let server_config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert.der().to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        )?;
    let acceptor = TlsAcceptor::from(Arc::new(server_config));
    let tls_listener = TcpListener::bind("127.0.0.1:0").await?;
    let tls_addr = tls_listener.local_addr()?;
    let tls_task = tokio::spawn(async move {
        if let Ok((stream, _)) = tls_listener.accept().await {
            let _ = acceptor.accept(stream).await;
        }
    });
    let tls_ans = request_from_here(&format!("https://{tls_addr}/")).await;
    tls_task.abort();
    assert!(
        matches!(tls_ans, AddressAnswer::Failed { .. }),
        "{tls_ans:?}"
    );

    // Exercise app_exec_failure_of branches + exec timeout + Forbidden + quiet mode through run()
    let now = Utc
        .with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
        .single()
        .unwrap_or_default();
    let app_pod_unready = json!({
        "items": [{
            "metadata": {"name": "ou-app-1", "labels": {"appname": "oneuptime", "app": "ou-app"}},
            "spec": {"nodeName": "node-9", "containers": [{"name": "ou-app", "env": []}]},
            "status": {
                "phase": "Running",
                "conditions": [{"type": "Ready", "status": "False"}],
                "containerStatuses": [{"name": "ou-app", "restartCount": 0, "state": {"waiting": {"reason": "CrashLoopBackOff"}}}]
            }
        }]
    });
    for (exec_res, expected) in [
        (
            err_stderr(
                "error dialing backend: dial tcp 10.0.0.9:10250: connect: connection refused",
            ),
            "API server could not reach the Kubernetes node",
        ),
        (
            err_stderr("container not found (\"ou-app\")"),
            "whose app container is not running",
        ),
        (
            err_stderr("command terminated with exit code 127"),
            "whose app container is in CrashLoopBackOff",
        ),
        (
            Finished::timed_out("", ""),
            "did not answer its own health check",
        ),
        (
            err_stderr("Error from server (Forbidden): pods/exec"),
            "does not let you exec into pods",
        ),
    ] {
        let r = KubeMock::new(vec![
            ("version --client", Finished::exited(0, "{}")),
            ("/version", Finished::exited(0, "{}")),
            ("auth can-i", Finished::exited(0, "yes\n")),
            ("get pods -o json", ok_json(&app_pod_unready)),
            ("get nodes -o json", err_stderr("nodes forbidden")),
            ("in-container doctor", exec_res),
            ("get configmap", err_stderr("NotFound")),
            ("get service", err_stderr("NotFound")),
        ]);
        let mut t = Terminal::default();
        let _ = run(&base_args(), &mut t.console(), &r, now).await;
        assert!(
            t.said().contains(expected),
            "missing {expected:?} in:\n{}",
            t.said()
        );
    }

    // Quiet mode test (exits 1 when pods are missing and prints only non-ok findings/summary)
    let r_ok = KubeMock::new(vec![
        ("version --client", Finished::exited(0, "{}")),
        ("/version", Finished::exited(0, "{}")),
        ("auth can-i", Finished::exited(0, "yes\n")),
        ("get pods -o json", ok_json(&json!({"items": []}))),
        ("get configmap", err_stderr("NotFound")),
        ("get service", err_stderr("NotFound")),
    ]);
    let mut q_args = base_args();
    q_args.quiet = true;
    let mut t = Terminal::default();
    let q_code = run(&q_args, &mut t.console(), &r_ok, now).await;
    assert_eq!(q_code, 1);
    assert!(!t.said().contains("Checking OneUptime on Kubernetes:"));
    Ok(())
}
