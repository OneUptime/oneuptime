//! What the agent says as it starts, in its log and on `/status`.

use super::*;

/// What the agent that `env` sets up runs with.
fn context(env: EnvSource) -> Result<CollectorContext, Box<dyn std::error::Error>> {
    let config = AgentRuntimeConfig::from_env(vec![CollectorKind::K8sAi], &env)?;
    let otlp = OtlpExporter::new(OtlpExporterConfig::new("http://127.0.0.1:1", ""))?;
    Ok(CollectorContext {
        config: Arc::new(config),
        env: Arc::new(env),
        otlp: Arc::new(otlp),
        health: Arc::new(HealthState::new("test")),
        http: build_http_client(None, Duration::from_secs(2), true)?,
    })
}

/// What `/status` says as soon as `holds` is true of it.
async fn status_when(
    health: &HealthState,
    holds: impl Fn(&Value) -> bool,
) -> Result<Value, Box<dyn std::error::Error>> {
    let mut status = Value::Null;
    for _ in 0..1_000 {
        status = serde_json::to_value(health.snapshot())?;
        if holds(&status) {
            return Ok(status);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Err(format!("still {status}").into())
}

/// A OneUptime that takes the agent and its heartbeats, and has no work for it.
async fn one_uptime() -> Result<String, Box<dyn std::error::Error>> {
    let mut app = Router::new();
    for (path, answer) in [
        (
            "/register",
            json!({ "agentId": "agent-1", "agentKey": "secret-1", "clusterId": "cluster-1" }),
        ),
        ("/heartbeat", json!({ "status": "ok" })),
        ("/claim-next-job", json!({ "job": null })),
        ("/disconnect", json!({ "status": "ok" })),
    ] {
        let answers = post(move || async move { axum::Json(answer) });
        app = app.route(&format!("{K8S_AI_INGEST_PATH}{path}"), answers);
    }
    Ok(format!("http://{}", serve(app).await?))
}

#[tokio::test]
async fn an_agent_without_its_settings_stays_up_and_says_what_to_set() -> TestResult {
    const NO_ADDRESS: &str =
        "ONEUPTIME_URL is not set. Set oneuptime.url on the Kubernetes agent chart.";
    const NO_KEY: &str = "ONEUPTIME_INGESTION_KEY (or legacy ONEUPTIME_API_KEY) is not set. Set oneuptime.ingestionKey on the Kubernetes agent chart (the same telemetry ingestion key the collector uses).";
    const NO_CLUSTER: &str = "ONEUPTIME_KUBERNETES_CLUSTER_NAME is not set. Set clusterName on the Kubernetes agent chart.";
    let no_url = |shown: &str| {
        format!("ONEUPTIME_URL=\"{shown}\" is not an http(s) URL. Set oneuptime.url on the Kubernetes agent chart to your OneUptime address, e.g. https://oneuptime.com.")
    };
    for (url, key, cluster, problems) in [
        (
            "",
            "",
            "",
            vec![
                NO_ADDRESS.to_string(),
                NO_KEY.to_string(),
                NO_CLUSTER.to_string(),
            ],
        ),
        (
            "https://oneuptime.example.com",
            "   ",
            "\t",
            vec![NO_KEY.to_string(), NO_CLUSTER.to_string()],
        ),
        (
            "ftp://me:secret@oneuptime.example.com",
            "key-1",
            "prod-eu",
            vec![no_url("ftp://oneuptime.example.com")],
        ),
        (
            "oneuptime.example.com",
            "key-1",
            "prod-eu",
            vec![no_url("oneuptime.example.com")],
        ),
    ] {
        let logs = LogCapture::start()?;
        let ctx = context(EnvSource::from_pairs([
            ("ONEUPTIME_URL", url),
            ("ONEUPTIME_API_KEY", key),
            ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", cluster),
        ]))?;
        let health = Arc::clone(&ctx.health);
        let (stop, stopped) = watch::channel(false);
        let agent = tokio::spawn(async move { K8sAiCollector::new().run(ctx, stopped).await });

        let status = status_when(&health, |status| status["phase"] == "misconfigured").await?;

        assert!(!agent.is_finished());
        assert_eq!(status["healthy"], true, "{status}");
        assert_eq!(status["registered"], false, "{status}");
        assert_eq!(status["configProblems"], json!(problems), "{status}");
        let served = Some(cluster.trim()).filter(|name| !name.is_empty());
        assert_eq!(status["clusterName"], json!(served), "{status}");
        stop.send(true)?;
        joined(agent).await??;
        let log = logs.text()?;
        let stays = "The Kubernetes AI agent cannot start until the settings above are fixed. It stays up (so the chart's rollout does not fail) but does nothing.";
        for said in problems.iter().map(String::as_str).chain([stays]) {
            assert!(log.contains(said), "{said}: {log}");
        }
        assert!(!log.contains("secret") && !log.contains("key-1"), "{log}");
    }
    Ok(())
}

#[tokio::test]
async fn the_log_and_the_status_say_what_an_agent_that_runs_may_change() -> TestResult {
    // One the chart runs with fixes in two namespaces, and one that nobody set up for a cluster.
    let by_chart = [
        ("KUBERNETES_SERVICE_HOST", "10.96.0.1"),
        ("KUBERNETES_SERVICE_PORT", "443"),
        ("ONEUPTIME_KUBERNETES_AGENT_CHART_VERSION", "18.8.0"),
        ("ONEUPTIME_KUBECTL_ALLOW_WRITES", "true"),
        ("ONEUPTIME_KUBECTL_WRITE_NAMESPACES", "web,api"),
        ("ONEUPTIME_AI_INVESTIGATION", "true"),
        ("ONEUPTIME_AI_FIXES", "automatic"),
    ];
    let by_hand = [("ONEUPTIME_KUBECTL_ALLOW_WRITES", "yes")];
    for (is_pod, settings, says, said) in [
        (
            true,
            &by_chart[..],
            json!({
                "inCluster": true,
                "allowWrites": true,
                "allowNodeOperations": false,
                "writeNamespaces": ["web", "api"],
                "podNamespace": "oneuptime-agent",
                "kubectlVersion": "v1.37.4",
                "aiInvestigation": true,
                "aiFixes": "automatic",
                "aiSettingsConfigured": true
            }),
            &[
                "chart_version=\"18.8.0\"",
                "Cluster access in_cluster=true writes=web,api node_operations=false pod_namespace=\"oneuptime-agent\" kubectl=\"v1.37.4\"",
                "What OneUptime AI may do on this cluster investigation=\"on\" fixes=\"automatic\" set_by=the chart (aiAgent.investigation, aiAgent.fixes)",
            ][..],
        ),
        (
            false,
            &by_hand[..],
            json!({
                "inCluster": false,
                "allowWrites": false,
                "allowNodeOperations": false,
                "writeNamespaces": [],
                "podNamespace": null,
                "kubectlVersion": null,
                "aiInvestigation": true,
                "aiFixes": "off",
                "aiSettingsConfigured": false
            }),
            &[
                "ONEUPTIME_KUBECTL_ALLOW_WRITES=\"yes\" is not \"true\" or \"false\", so kubectl writes stay off. Set it to \"true\" to allow them.",
                "Cluster access in_cluster=false writes=off (read-only) node_operations=false",
                "so the settings chosen on this cluster's AI agent page are kept",
                "This agent is not running as a pod with a mounted ServiceAccount token",
                "kubectl was not found on PATH; every kubectl command will fail.",
            ][..],
        ),
    ] {
        let logs = LogCapture::start()?;
        let dir = tempdir()?;
        let account = ServiceAccountPaths {
            token: dir.path().join("token"),
            ca: dir.path().join("ca.crt"),
            namespace: dir.path().join("namespace"),
        };
        let mut kubectl = "/nowhere/kubectl".to_string();
        if is_pod {
            fs::write(&account.token, "token-1")?;
            fs::write(&account.namespace, "oneuptime-agent")?;
            kubectl = kubectl_of_version_1_37_4(dir.path())?;
        }
        let url = one_uptime().await?;
        let of_every_agent = [
            ("ONEUPTIME_URL", url.as_str()),
            ("ONEUPTIME_API_KEY", "key-1"),
            ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "prod-eu"),
        ];
        let ctx = context(EnvSource::from_pairs(
            of_every_agent.into_iter().chain(settings.iter().copied()),
        ))?;
        let health = Arc::clone(&ctx.health);
        let often = Duration::from_millis(20);
        let agent = K8sAiCollector::new().with_test_overrides(often, often, account, kubectl);
        let (stop, stopped) = watch::channel(false);
        let agent = tokio::spawn(async move { agent.run(ctx, stopped).await });

        let status = status_when(&health, |status| status["lastHeartbeatAt"].is_string()).await?;

        stop.send(true)?;
        joined(agent).await??;
        for (name, expected) in [
            ("phase", json!("connected")),
            ("registered", json!(true)),
            ("agentId", json!("agent-1")),
            ("clusterName", json!("prod-eu")),
            ("configProblems", json!([])),
            ("lastError", Value::Null),
        ] {
            assert_eq!(status[name], expected, "{name}: {status}");
        }
        assert!(status["lastRegisteredAt"].is_string(), "{status}");
        for (name, expected) in says.as_object().ok_or("no fields")? {
            assert_eq!(status[name], *expected, "{name}: {status}");
        }
        let log = logs.text()?;
        let starts = format!("Starting the Kubernetes AI agent cluster=\"prod-eu\" oneuptime_url={url}");
        for said in said.iter().copied().chain([starts.as_str()]) {
            assert!(log.contains(said), "{said}: {log}");
        }
        assert_eq!(log.contains(" WARN "), !is_pod, "{log}");
        for secret in ["secret-1", "key-1", "token-1"] {
            assert!(!log.contains(secret) && !status.to_string().contains(secret));
        }
    }
    Ok(())
}

#[test]
fn a_switch_that_says_neither_true_nor_false_is_named() {
    let warnings = |writes: &str, node_operations: &str| -> Vec<String> {
        let env = EnvSource::from_pairs([
            (ALLOW_WRITES_ENV, writes),
            (ALLOW_NODE_OPERATIONS_ENV, node_operations),
        ]);
        switch_warnings(&env).collect()
    };
    assert_eq!(
        warnings("yes", "enabled"),
        [
            "ONEUPTIME_KUBECTL_ALLOW_WRITES=\"yes\" is not \"true\" or \"false\", so kubectl writes stay off. Set it to \"true\" to allow them.",
            "ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS=\"enabled\" is not \"true\" or \"false\", so node operations stay off. Set it to \"true\" to allow them.",
        ]
    );
    assert_eq!(warnings(" TRUE ", "false"), Vec::<String>::new());
    assert_eq!(warnings("", " "), Vec::<String>::new());
}
