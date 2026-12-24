use super::*;
use crate::app_metrics::{Metric, MetricKind};
use ou_config::EnvSource;

fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
        .collect()
}

#[test]
fn headers_are_read_as_oneuptime_and_the_standard_write_them() {
    // OneUptime's: ';' between headers, each split at its first '=', values as written.
    let read = read_otlp_headers(Some(
        "x-oneuptime-token=abc==; Authorization=Basic dXNlcjpwYXNz=;",
    ));
    assert_eq!(
        read.headers,
        headers(&[
            ("x-oneuptime-token", "abc=="),
            ("Authorization", "Basic dXNlcjpwYXNz="),
        ])
    );
    assert_eq!((read.written, read.unreadable.len()), (2, 0));
    // The standard's: ',' between headers, values percent-decoded.
    let read = read_otlp_headers(Some("x-a=1,x-b=hello%20world"));
    assert_eq!(
        read.headers,
        headers(&[("x-a", "1"), ("x-b", "hello world")])
    );
    // One header whose value holds a ',' that is not a header stays one header.
    let read = read_otlp_headers(Some("x-list=a,b"));
    assert_eq!(read.headers, headers(&[("x-list", "a,b")]));
    // none: send without a header.
    let read = read_otlp_headers(Some(" None "));
    assert!(read.without_headers && read.headers.is_empty());
    assert_eq!(read_otlp_headers(None), OtlpHeaders::default());
}

#[test]
fn a_header_that_cannot_be_sent_is_named_by_its_place_never_by_what_it_holds() {
    let read = read_otlp_headers(Some("x-ok=1;secret-token;bad name=v;x-empty=;x-pad===;=v"));
    assert_eq!(read.headers, headers(&[("x-ok", "1")]));
    assert_eq!(
        read.unreadable,
        vec![
            (2, UnreadableHeader::NoEqualsSign),
            (3, UnreadableHeader::NameNotAllowed),
            (4, UnreadableHeader::NoValue),
            (5, UnreadableHeader::OnlyEqualsSigns),
            (6, UnreadableHeader::NoName),
        ]
    );
    let said = describe_unreadable_otlp_headers(&read).unwrap_or_default();
    assert!(
        said.contains("cannot read headers 2, 3, 4, 5 and 6 of 6"),
        "{said}"
    );
    assert!(
        !said.contains("secret-token") && !said.contains("bad name"),
        "{said}"
    );
    let one = read_otlp_headers(Some("x-ok=1;token"));
    let said = describe_unreadable_otlp_headers(&one).unwrap_or_default();
    assert!(
        said.contains("cannot read header 2 of 2, so it does not send it."),
        "{said}"
    );
    assert!(describe_unreadable_otlp_headers(&read_otlp_headers(Some("x=1"))).is_none());
}

#[test]
fn the_standard_s_own_variable_is_read_as_opentelemetry_reads_it() {
    assert_eq!(
        read_standard_otlp_headers(Some("api-key=a%2Cb ; metadata, x-b = 2 ,broken")),
        headers(&[("api-key", "a,b"), ("x-b", "2")])
    );
    assert!(read_standard_otlp_headers(None).is_empty());
}

#[test]
fn the_prometheus_port_is_a_port_or_nothing_and_says_why() {
    assert_eq!(read_prometheus_port(None), Ok(None));
    assert_eq!(read_prometheus_port(Some("  ")), Ok(None));
    assert_eq!(read_prometheus_port(Some("9464")), Ok(Some(9464)));
    for wrong in ["0", "65536", "94a", "-1", "9464.0"] {
        let said = read_prometheus_port(Some(wrong)).err().unwrap_or_default();
        assert!(
            said.contains("is not a port from 1 to 65535"),
            "{wrong}: {said}"
        );
    }
    let taken = std::io::Error::from(std::io::ErrorKind::AddrInUse);
    assert!(describe_serve_failure(9464, &taken).contains("another process already listens"));
}

#[test]
fn intervals_are_bounded_as_node_bounds_them() {
    let read = |raw: Option<&str>| read_bounded_ms(raw, 60_000, 1_000, 600_000);
    assert_eq!(read(None), Duration::from_secs(60));
    assert_eq!(read(Some("15000")), Duration::from_secs(15));
    assert_eq!(read(Some("10")), Duration::from_secs(1));
    assert_eq!(read(Some("9999999")), Duration::from_secs(600));
    assert_eq!(read(Some("soon")), Duration::from_secs(60));
    assert_eq!(read(Some("-5")), Duration::from_secs(60));
}

static SENT_COUNT: Metric = Metric {
    name: "test.own_telemetry.count",
    kind: MetricKind::Counter,
    unit: "1",
    description: "A test counter.",
    attributes: &["outcome"],
    bounds: &[],
};
static SENT_DURATION: Metric = Metric {
    name: "test.own_telemetry.duration",
    kind: MetricKind::Histogram,
    unit: "ms",
    description: "A test histogram.",
    attributes: &[],
    bounds: &[10.0, 100.0],
};

fn sent(metrics: &[Value], name: &str) -> Option<Value> {
    metrics
        .iter()
        .find(|metric| metric["name"] == name)
        .cloned()
}

#[test]
fn deltas_say_what_happened_since_the_last_send() {
    let mut delta = DeltaTemporality::default();
    SENT_COUNT.add(3.0, &[("outcome", "ok")]);
    SENT_DURATION.record(5.0, &[]);
    let first = delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "1000");
    let count = sent(&first, "test.own_telemetry.count").unwrap_or_default();
    assert_eq!(count["sum"]["aggregationTemporality"], 1);
    assert_eq!(count["sum"]["dataPoints"][0]["asDouble"], 3.0);

    SENT_COUNT.add(2.0, &[("outcome", "ok")]);
    SENT_DURATION.record(50.0, &[]);
    let second = delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "2000");
    let count = sent(&second, "test.own_telemetry.count").unwrap_or_default();
    assert_eq!(count["sum"]["dataPoints"][0]["asDouble"], 2.0);
    assert_eq!(count["sum"]["dataPoints"][0]["startTimeUnixNano"], "1000");
    let duration = sent(&second, "test.own_telemetry.duration").unwrap_or_default();
    let point = &duration["histogram"]["dataPoints"][0];
    assert_eq!(duration["histogram"]["aggregationTemporality"], 1);
    assert_eq!(point["count"], "1");
    assert_eq!(point["sum"], 50.0);
    assert_eq!(point["bucketCounts"], json!(["0", "1", "0"]));
    assert!(point.get("min").is_none() && point.get("max").is_none());

    // Nothing new: nothing sent of them.
    let third = delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "3000");
    assert!(sent(&third, "test.own_telemetry.count").is_none());
    assert!(sent(&third, "test.own_telemetry.duration").is_none());
}

#[test]
fn an_up_down_counter_stays_a_running_total() {
    static ACTIVE: Metric = Metric {
        name: "test.own_telemetry.active",
        kind: MetricKind::UpDownCounter,
        unit: "1",
        description: "A test up-down counter.",
        attributes: &[],
        bounds: &[],
    };
    let mut delta = DeltaTemporality::default();
    ACTIVE.add(3.0, &[]);
    delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "1000");
    ACTIVE.add(-1.0, &[]);
    let second = delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "2000");
    let active = sent(&second, "test.own_telemetry.active").unwrap_or_default();
    assert_eq!(active["sum"]["aggregationTemporality"], 2);
    assert_eq!(active["sum"]["isMonotonic"], false);
    assert_eq!(active["sum"]["dataPoints"][0]["asDouble"], 2.0);
}

#[test]
fn a_request_holds_the_resource_and_every_metric_recorded() {
    SENT_COUNT.add(1.0, &[("outcome", "request")]);
    let request = otlp_metrics_request(
        &[("service.name", "api"), ("service.version", "18.8.0")],
        "oneuptime",
        SystemTime::now(),
    );
    let resource = &request["resourceMetrics"][0];
    assert_eq!(
        resource["resource"]["attributes"][0],
        json!({ "key": "service.name", "value": { "stringValue": "api" } })
    );
    assert_eq!(resource["scopeMetrics"][0]["scope"]["name"], "oneuptime");
    let metrics = resource["scopeMetrics"][0]["metrics"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(sent(&metrics, "test.own_telemetry.count").is_some());
}

#[test]
fn per_signal_headers_and_missing_signal_warnings_match_node() {
    let own = read_otlp_headers(Some("x-oneuptime-token=own-key; x-shared=own"));
    let resolved = resolve_otlp_signal_headers(
        &own,
        Some("x-shared=common, x-common=1"),
        Some("x-shared=sig, x-sig=2"),
    );
    assert_eq!(
        resolved,
        headers(&[
            ("x-common", "1"),
            ("x-oneuptime-token", "own-key"),
            ("x-shared", "own"),
            ("x-sig", "2"),
        ])
    );
    assert!(exports_otlp_signal(&own, &resolved));

    let none_headers = read_otlp_headers(Some("none"));
    assert!(exports_otlp_signal(&none_headers, &BTreeMap::new()));

    let empty = read_otlp_headers(None);
    assert!(!exports_otlp_signal(&empty, &BTreeMap::new()));

    assert_eq!(describe_signals_exported_without_a_header(&[]), None);
    assert_eq!(
        describe_signals_exported_without_a_header(&OTLP_SIGNALS).as_deref(),
        Some(NOTHING_EXPORTED_WITHOUT_A_HEADER)
    );
    let partial =
        describe_signals_exported_without_a_header(&[OtlpSignal::Traces, OtlpSignal::Logs])
            .unwrap_or_default();
    assert!(
        partial.contains("none of its own traces or logs"),
        "{partial}"
    );
    assert!(
        partial.contains("OTEL_EXPORTER_OTLP_METRICS_HEADERS"),
        "{partial}"
    );
    assert!(
        partial.contains("OTEL_EXPORTER_OTLP_TRACES_HEADERS and OTEL_EXPORTER_OTLP_LOGS_HEADERS"),
        "{partial}"
    );
}

#[test]
fn kubernetes_and_service_resource_attributes_match_node() {
    assert_eq!(
        deployment_name_from_pod_name("oneuptime-probe-6d4f8b9c7d-x2k9p").as_deref(),
        Some("oneuptime-probe")
    );
    assert_eq!(deployment_name_from_pod_name("oneuptime-probe-0"), None);

    let host_attrs = service_resource_attributes(
        "probe",
        "18.8.0",
        Some("production"),
        "probe-vm-1",
        &|_| None,
        &|| None,
    );
    assert!(host_attrs.contains(&OtlpResourceAttribute::string("host.name", "probe-vm-1")));
    assert!(host_attrs.contains(&OtlpResourceAttribute::string("service.name", "probe")));
    assert!(host_attrs.contains(&OtlpResourceAttribute::string(
        "deployment.environment",
        "production"
    )));
    assert!(host_attrs.contains(&OtlpResourceAttribute::string(
        "deployment.environment.name",
        "production"
    )));

    let k8s_attrs = service_resource_attributes(
        "probe",
        "18.8.0",
        Some("production"),
        "oneuptime-probe-6d4f8b9c7d-x2k9p",
        &|k| match k {
            "KUBERNETES_SERVICE_HOST" => Some("10.96.0.1".to_string()),
            "NODE_NAME" => Some("worker-node-3".to_string()),
            "POD_UID" => Some("uid-123".to_string()),
            "K8S_CLUSTER_NAME" => Some("prod-east".to_string()),
            _ => None,
        },
        &|| Some("oneuptime-ns\n".to_string()),
    );
    assert!(!k8s_attrs.iter().any(|a| a.key == "host.name"));
    assert!(k8s_attrs.contains(&OtlpResourceAttribute::string(
        "k8s.pod.name",
        "oneuptime-probe-6d4f8b9c7d-x2k9p"
    )));
    assert!(k8s_attrs.contains(&OtlpResourceAttribute::string(
        "k8s.namespace.name",
        "oneuptime-ns"
    )));
    assert!(k8s_attrs.contains(&OtlpResourceAttribute::string(
        "k8s.deployment.name",
        "oneuptime-probe"
    )));
    assert!(k8s_attrs.contains(&OtlpResourceAttribute::string(
        "k8s.node.name",
        "worker-node-3"
    )));
    assert!(k8s_attrs.contains(&OtlpResourceAttribute::string("k8s.pod.uid", "uid-123")));
    assert!(k8s_attrs.contains(&OtlpResourceAttribute::string(
        "k8s.cluster.name",
        "prod-east"
    )));

    let marked = mark_as_self_telemetry(&host_attrs);
    assert!(marked.contains(&OtlpResourceAttribute::bool("oneuptime.self", true)));
}

#[test]
fn self_monitoring_endpoint_answer_and_failure_rate_limit_match_node() {
    for (input, expected) in [
        (
            "https://oneuptime.example.com",
            "https://oneuptime.example.com/otlp",
        ),
        (
            "https://oneuptime.example.com/",
            "https://oneuptime.example.com/otlp",
        ),
        (
            "https://oneuptime.example.com/probe-ingest",
            "https://oneuptime.example.com/otlp",
        ),
        (
            "https://oneuptime.example.com/probe-ingest/",
            "https://oneuptime.example.com/otlp",
        ),
        (
            "https://example.com/oneuptime/probe-ingest",
            "https://example.com/oneuptime/otlp",
        ),
    ] {
        assert_eq!(probe_self_monitoring_endpoint(input), expected);
    }

    assert_eq!(
        read_self_monitoring_from_answer(&json!({
            "selfMonitoring": { "ingestionKey": "  the-key  " }
        }))
        .as_deref(),
        Some("the-key")
    );
    for empty in [
        json!({}),
        json!({ "selfMonitoring": null }),
        json!({ "selfMonitoring": "the-key" }),
        json!({ "selfMonitoring": { "ingestionKey": "   " } }),
    ] {
        assert_eq!(read_self_monitoring_from_answer(&empty), None);
    }

    let target = SelfMonitoringTarget {
        endpoint: "https://oneuptime.example.com/otlp/".to_string(),
        ingestion_key: "secret-key".to_string(),
    };
    assert_eq!(
        target.signal_url(OtlpSignal::Traces),
        "https://oneuptime.example.com/otlp/v1/traces"
    );
    assert_eq!(
        target.headers(),
        headers(&[
            ("x-oneuptime-self-telemetry", "true"),
            ("x-oneuptime-token", "secret-key"),
        ])
    );
    assert!(!format!("{target:?}").contains("secret-key"));

    let reporter = SelfMonitoringFailureReporter::default();
    let t0 = Instant::now();
    let first = reporter
        .record_at(OtlpSignal::Logs, "HTTP 401", t0)
        .unwrap_or_default();
    assert!(first.contains("could not send its own logs"), "{first}");
    // Suppressed within 10 minutes for the same signal, independent per signal.
    assert!(reporter
        .record_at(OtlpSignal::Logs, "HTTP 401", t0 + Duration::from_secs(60))
        .is_none());
    assert!(reporter
        .record_at(
            OtlpSignal::Metrics,
            "HTTP 401",
            t0 + Duration::from_secs(60)
        )
        .is_some());
    assert!(reporter
        .record_at(
            OtlpSignal::Logs,
            "HTTP 503",
            t0 + SELF_MONITORING_FAILURE_REPORT_INTERVAL
        )
        .is_some());
}

#[test]
fn profiling_config_derives_pyroscope_url_and_token_from_otlp_settings() {
    assert_eq!(
        profiling_server_address(Some("https://oneuptime.example.com/otlp/")).as_deref(),
        Some("https://oneuptime.example.com/pyroscope")
    );
    assert_eq!(
        profiling_server_address(Some("https://oneuptime.example.com/")).as_deref(),
        Some("https://oneuptime.example.com/pyroscope")
    );
    assert_eq!(profiling_server_address(Some("   ")), None);

    let own = read_otlp_headers(Some("X-OneUptime-Token=from-own==;x-other=1")).headers;
    let std_h = read_standard_otlp_headers(Some("x-oneuptime-token=from-std"));
    let cfg = ProfilingConfig::build(
        true,
        Some("https://oneuptime.example.com/otlp"),
        &own,
        &std_h,
    );
    assert_eq!(
        cfg.server_address.as_deref(),
        Some("https://oneuptime.example.com/pyroscope")
    );
    assert_eq!(cfg.auth_token.as_deref(), Some("from-own=="));
    assert!(!format!("{cfg:?}").contains("from-own=="));

    let fallback = ProfilingConfig::build(
        true,
        Some("https://oneuptime.example.com/otlp"),
        &BTreeMap::new(),
        &std_h,
    );
    assert_eq!(fallback.auth_token.as_deref(), Some("from-std"));
}

/// What each sampler of OpenTelemetry's sends of a request without a caller's trace, of one whose
/// caller sends its trace, and of one whose caller does not.
#[test]
fn opentelemetrys_sampler_decides_which_traces_are_sent() {
    // Under a half by its id, and not.
    let (low, high) = ("0".repeat(31) + "1", "f".repeat(8) + &"0".repeat(24));
    let sampler = |pairs: &[(&str, &str)]| {
        let mut warnings = Vec::new();
        let sampler =
            TracesSampler::from_env(&EnvSource::from_pairs(pairs.iter().copied()), &mut warnings);
        (sampler, warnings)
    };
    for (name, share, sent) in [
        ("always_on", None, [true; 6]),
        ("always_off", None, [false; 6]),
        ("traceidratio", None, [true; 6]),
        (
            "traceidratio",
            Some("0.5"),
            [true, false, true, false, true, false],
        ),
        (
            "parentbased_always_on",
            None,
            [true, true, true, true, false, false],
        ),
        (
            " ParentBased_Always_Off ",
            None,
            [false, false, true, true, false, false],
        ),
        (
            "parentbased_traceidratio",
            Some("0.5"),
            [true, false, true, true, false, false],
        ),
    ] {
        let mut set = vec![("OTEL_TRACES_SAMPLER", name)];
        set.extend(share.map(|share| ("OTEL_TRACES_SAMPLER_ARG", share)));
        let (sampler, warnings) = sampler(&set);
        assert!(warnings.is_empty(), "{name}: {warnings:?}");
        let answers = [None, Some(true), Some(false)].map(|callers| {
            [&low, &high].map(|id| sampler.is_some_and(|sampler| sampler.sends(id, callers)))
        });
        assert_eq!(answers.concat(), sent, "{name} {share:?}");
    }

    assert_eq!(sampler(&[]), (None, Vec::new()));
    // A share that is none sends all, and a sampler OneUptime has not leaves it to the shares.
    let (all, warnings) = sampler(&[
        ("OTEL_TRACES_SAMPLER", "traceidratio"),
        ("OTEL_TRACES_SAMPLER_ARG", "some"),
    ]);
    assert_eq!(all.map(TracesSampler::ratio), Some(1.0));
    assert_eq!(warnings[0].key, "OTEL_TRACES_SAMPLER_ARG");
    let (none, warnings) = sampler(&[("OTEL_TRACES_SAMPLER", "jaeger_remote")]);
    assert_eq!(none, None);
    assert_eq!(warnings[0].key, "OTEL_TRACES_SAMPLER");
}

/// With a sampler the two shares are not used, and neither is what a job goes back to.
#[test]
fn a_sampler_decides_in_place_of_oneuptimes_two_shares() {
    let collector = OwnTelemetryCollector::new();
    let sampler = |name: &str| {
        let env = EnvSource::from_pairs([("OTEL_TRACES_SAMPLER", name)]);
        TracesSampler::from_env(&env, &mut Vec::new())
    };
    let sent = || {
        tracing::subscriber::with_default(collector.tee_subscriber(Dispatch::none()), || {
            drop(tracing::info_span!("a.request"));
            drop(tracing::info_span!("an.ingest", otel.is_ingest = true));
            let not_sent = format!("00-{}-{}-00", "a".repeat(32), "b".repeat(16));
            drop(tracing::info_span!("a.job", otel.link = not_sent));
            drop(tracing::info_span!("a.model", otel.always_kept = true));
        });
        collector.drain_spans(10).len()
    };

    collector.configure_with_ingest_ratio(false, true, false, 0.0, 0.0);
    // The call of a model, whatever the shares.
    assert_eq!(sent(), 1);
    collector.set_traces_sampler(sampler("always_on"));
    assert_eq!(sent(), 4);

    collector.configure_with_ingest_ratio(false, true, false, 1.0, 1.0);
    collector.set_traces_sampler(sampler("always_off"));
    assert_eq!(sent(), 0);
    collector.set_traces_sampler(None);
    assert_eq!(sent(), 3);
}

#[test]
fn collector_captures_spans_logs_trace_context_and_info_floor_without_loops() {
    let collector = OwnTelemetryCollector::new();
    let sub = collector.tee_subscriber(Dispatch::none());

    // Inactive: captures nothing.
    tracing::subscriber::with_default(sub.clone(), || {
        let _g = tracing::info_span!("ignored.span").entered();
        tracing::info!("ignored log");
    });
    assert_eq!(collector.pending_logs(), 0);
    assert_eq!(collector.pending_spans(), 0);

    // Self-monitoring mode: INFO+ only, traces enabled.
    collector.configure(true, true, true, 1.0);
    tracing::subscriber::with_default(sub.clone(), || {
        let outer = tracing::info_span!("probe.monitor.check", monitor_type = "Ping");
        let _og = outer.entered();
        tracing::debug!("debug line dropped in self-monitoring");
        tracing::info!("info line kept");
        tracing::warn!(target: OWN_TELEMETRY_INTERNAL_TARGET, "internal export warning never re-queued");
        {
            let inner = tracing::info_span!("probe.ping.attempt", attempt = 1_u64);
            let _ig = inner.entered();
            tracing::error!("ping failed");
        }
    });

    let logs = collector.drain_logs(100);
    assert_eq!(logs.len(), 2, "expected INFO + ERROR only: {logs:?}");
    assert_eq!(logs[0].severity_text, "INFO");
    assert_eq!(logs[0].body, "info line kept");
    assert!(logs[0].trace_id.is_some());
    assert_eq!(logs[1].severity_text, "ERROR");
    assert_eq!(logs[1].body, "ping failed");

    let spans = collector.drain_spans(100);
    assert_eq!(spans.len(), 2, "expected inner + outer spans: {spans:?}");
    let inner = &spans[0];
    let outer = &spans[1];
    assert_eq!(inner.name, "probe.ping.attempt");
    assert_eq!(outer.name, "probe.monitor.check");
    assert_eq!(inner.trace_id, outer.trace_id);
    assert_eq!(
        inner.parent_span_id.as_deref(),
        Some(outer.span_id.as_str())
    );
    assert_eq!(
        inner.status,
        OtlpSpanStatus::Error("ping failed".to_string())
    );
    assert_eq!(logs[1].trace_id.as_deref(), Some(inner.trace_id.as_str()));
    assert_eq!(logs[1].span_id.as_deref(), Some(inner.span_id.as_str()));

    // Serializes valid OTLP/JSON payloads with self-telemetry resource attribute.
    let resource =
        mark_as_self_telemetry(&[OtlpResourceAttribute::string("service.name", "probe")]);
    let logs_req = otlp_logs_request(&resource, "ou-probe", Some("18.8.0"), &logs);
    assert_eq!(
        logs_req["resourceLogs"][0]["resource"]["attributes"][1],
        json!({ "key": "oneuptime.self", "value": { "boolValue": true } })
    );
    assert_eq!(
        logs_req["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0]["severityNumber"],
        9
    );
    let spans_req = otlp_spans_request(&resource, "ou-probe", Some("18.8.0"), &spans);
    assert_eq!(
        spans_req["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["status"]["code"],
        2
    );
}

#[test]
fn traceparent_sampling_propagation_hosts_and_log_queue_full_match_node() {
    let parsed = parse_traceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01");
    assert_eq!(
        parsed,
        Some(TraceParent {
            trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".to_string(),
            parent_span_id: "00f067aa0ba902b7".to_string(),
            sampled: true,
        })
    );
    assert_eq!(
        format_traceparent(
            "4bf92f3577b34da6a3ce929d0e0e4736",
            "00f067aa0ba902b7",
            false
        ),
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00"
    );
    // Reject all-zero ids and version ff.
    assert!(parse_traceparent("00-00000000000000000000000000000000-00f067aa0ba902b7-01").is_none());
    assert!(parse_traceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01").is_none());
    assert!(parse_traceparent("ff-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01").is_none());

    // Deterministic TraceIdRatioBasedSampler XOR check.
    assert!(is_trace_id_under_ratio(
        "ffffffffffffffffffffffffffffffff",
        1.0
    ));
    assert!(!is_trace_id_under_ratio(
        "00000000000000000000000000000001",
        0.0
    ));
    assert!(is_trace_id_under_ratio(
        "00000000000000000000000000000001",
        0.5
    ));

    assert!(!should_trace_incoming_request("OPTIONS", "/api/monitor"));
    assert!(!should_trace_incoming_request("HEAD", "/api/monitor"));
    assert!(!should_trace_incoming_request("GET", "/status/ready"));
    assert!(!should_trace_incoming_request("GET", "/metrics"));
    assert!(!should_trace_incoming_request("GET", "/assets/app.js"));
    assert!(should_trace_incoming_request("POST", "/api/monitor"));
    assert!(is_ingest_request_path("/otlp/v1/logs"));
    assert!(is_ingest_request_path("/probe-ingest/alive"));
    assert!(!is_ingest_request_path("/api/incident"));

    let env_map: HashMap<&str, &str> = HashMap::from([
        ("ONEUPTIME_URL", "https://status.example.com:8443/app"),
        ("SERVER_APP_HOSTNAME", "app.internal:3002"),
        ("HOST", "localhost"),
        (
            TRACE_PROPAGATION_HOSTS_SETTING,
            "extra.internal, 127.0.0.1, ::1, worker.internal:4000",
        ),
        ("OTEL_BLRP_MAX_QUEUE_SIZE", "4096"),
        ("OTEL_BLRP_MAX_EXPORT_BATCH_SIZE", "512"),
        ("OTEL_BLRP_SCHEDULE_DELAY", "2500"),
        ("OTEL_BLRP_EXPORT_TIMEOUT", "15000"),
    ]);
    let hosts = resolve_trace_propagation_hosts(&|k| env_map.get(k).map(|v| (*v).to_string()));
    assert!(hosts.contains("status.example.com"));
    assert!(hosts.contains("app.internal"));
    assert!(hosts.contains("extra.internal"));
    assert!(hosts.contains("worker.internal"));
    assert!(!hosts.contains("localhost"));
    assert!(!hosts.contains("127.0.0.1"));
    assert!(!hosts.contains("::1"));
    configure_trace_propagation_hosts(hosts);
    assert!(is_trace_propagation_host("https://app.internal:3002/api"));
    assert!(!is_trace_propagation_host(
        "https://customer.example.org/hook"
    ));

    let limits = LogExportLimits::from_env(&|k| env_map.get(k).map(|v| (*v).to_string()));
    assert_eq!(limits.max_queue_size, 4096);
    assert_eq!(limits.max_export_batch_size, 512);
    assert_eq!(limits.scheduled_delay, Duration::from_millis(2500));
    assert_eq!(limits.export_timeout, Duration::from_millis(15000));

    // Queue-full drop increments otel.sdk.processor.log.processed{error.type="queue_full"}.
    let collector = OwnTelemetryCollector::new();
    collector.set_log_queue_capacity(2);
    let qf_before = app_metrics::health::LOG_PROCESSED.sum_of(&[("error.type", "queue_full")]);
    for i in 0..3 {
        collector.push_log(OtlpLogRecord {
            time_unix_nano: "1".to_string(),
            severity_number: 9,
            severity_text: "INFO",
            body: format!("msg-{i}"),
            attributes: Vec::new(),
            trace_id: None,
            span_id: None,
        });
    }
    assert_eq!(collector.pending_logs(), 2);
    assert_eq!(
        app_metrics::health::LOG_PROCESSED.sum_of(&[("error.type", "queue_full")]),
        qf_before + 1.0
    );

    // Entering a span exposes current_traceparent and propagates to internal hosts only.
    collector.configure(false, true, false, 1.0);
    let sub = collector.tee_subscriber(Dispatch::none());
    tracing::subscriber::with_default(sub, || {
        let span = tracing::info_span!(
            "http.server.request",
            "otel.span_kind" = "server",
            "otel.parent_trace_id" = "4bf92f3577b34da6a3ce929d0e0e4736",
            "otel.parent_span_id" = "00f067aa0ba902b7",
            "otel.parent_sampled" = true,
        );
        let _entered = span.entered();
        let tp = traceparent_for_outbound_url("http://app.internal:3002/api/test");
        assert!(tp.as_deref().is_some_and(|v| v
            .starts_with("00-4bf92f3577b34da6a3ce929d0e0e4736-")
            && v.ends_with("-01")));
        assert!(traceparent_for_outbound_url("https://customer.example.org/hook").is_none());
    });
    let spans = collector.drain_spans(10);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].kind, 2);
    assert_eq!(spans[0].trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(spans[0].parent_span_id.as_deref(), Some("00f067aa0ba902b7"));
}
