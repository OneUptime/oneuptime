use std::collections::BTreeMap;

use ou_telemetry::correlation::{
    canonicalize_entity_value, entity_key, escape_identity_token, key_for_database_endpoint,
    key_for_message_queue, key_for_openstack_resource, DatabaseCallEntityKeys, EntityType,
    MessagingEntityKeys, OpenStackTraceEntityKeys,
};
use ou_telemetry::otlp_codec::{MetricItemV3, ScalarEntityKeys, SentAttributes, SpanItemV3};
use ou_telemetry::resource_entities::extract_resource_entity_keys;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn attrs(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn blank_span(kind: &str, a: BTreeMap<String, String>) -> SpanItemV3 {
    SpanItemV3 {
        id: "id-1".to_string(),
        created_at: "2026-01-01 00:00:00".to_string(),
        project_id: "proj-1".to_string(),
        primary_entity_id: "ent-1".to_string(),
        primary_entity_type: Some("service".to_string()),
        start_time: "2026-01-01 00:00:00.000000000".to_string(),
        start_time_unix_nano: 1,
        end_time: "2026-01-01 00:00:01.000000000".to_string(),
        end_time_unix_nano: 2,
        duration_unix_nano: 1,
        trace_id: "a".repeat(32),
        span_id: "b".repeat(16),
        session_id: String::new(),
        parent_span_id: None,
        trace_state: None,
        name: Some("op".to_string()),
        kind: Some(kind.to_string()),
        is_root_span: true,
        is_entry_span: true,
        status_code: Some(0),
        status_message: None,
        has_exception: false,
        attributes: a,
        sent: SentAttributes::default(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        events: Vec::new(),
        links: Vec::new(),
        retention_date: "2026-01-16 00:00:00".to_string(),
        is_llm_span: false,
        llm_system: None,
        llm_operation: None,
        llm_request_model: None,
        llm_response_model: None,
        llm_agent_name: None,
        llm_tool_name: None,
        llm_input_tokens: 0,
        llm_output_tokens: 0,
        llm_total_tokens: 0,
        llm_cost: 0.0,
        llm_conversation_id: String::new(),
        llm_user_id: None,
        llm_user_email: None,
        llm_team: None,
        llm_call_kind: String::new(),
        llm_issues: Vec::new(),
        llm_failed_without_status: false,
        llm_user_message_preview: String::new(),
    }
}

fn blank_metric(name: &str, a: BTreeMap<String, String>) -> MetricItemV3 {
    MetricItemV3 {
        id: "m-1".to_string(),
        created_at: "2026-01-01 00:00:00".to_string(),
        project_id: "proj-1".to_string(),
        primary_entity_id: "ent-1".to_string(),
        primary_entity_type: Some("service".to_string()),
        time: "2026-01-01 00:00:00.000000000".to_string(),
        time_unix_nano: 1,
        start_time: None,
        start_time_unix_nano: None,
        name: name.to_string(),
        metric_point_type: Some("Sum".to_string()),
        aggregation_temporality: None,
        is_monotonic: None,
        value: Some(1.0),
        count: None,
        sum: None,
        min: None,
        max: None,
        bucket_counts: Vec::new(),
        explicit_bounds: Vec::new(),
        scale: None,
        zero_count: None,
        positive_offset: None,
        positive_bucket_counts: Vec::new(),
        negative_offset: None,
        negative_bucket_counts: Vec::new(),
        summary_values: Vec::new(),
        summary_quantiles: Vec::new(),
        trace_id: None,
        span_id: None,
        monitor_step_id: String::new(),
        attributes: a,
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        retention_date: "2026-01-16 00:00:00".to_string(),
    }
}

#[test]
fn canonical_entity_key_escaping_sorting_and_hash_length() {
    assert_eq!(canonicalize_entity_value("  Prod-API  "), "prod-api");
    assert_eq!(escape_identity_token(r"a\b|c=d"), r"a\\b\|c\=d");

    // Key order independence and case insensitivity
    let k1 = entity_key(
        "proj-1",
        EntityType::Service,
        &attrs(&[("env", "Prod"), ("name", "Checkout")]),
    );
    let k2 = entity_key(
        "proj-1",
        EntityType::Service,
        &attrs(&[("name", "  checkout "), ("env", "prod")]),
    );
    assert_eq!(k1, k2);
    assert_eq!(k1.len(), 16);
    assert!(k1.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));

    // Escaping prevents delimiter collision
    let c1 = entity_key("p", EntityType::Service, &attrs(&[("a", "x|b=y")]));
    let c2 = entity_key("p", EntityType::Service, &attrs(&[("a", "x"), ("b", "y")]));
    assert_ne!(c1, c2);

    // Every EntityType has a non-empty string representation
    for et in [
        EntityType::Service,
        EntityType::Host,
        EntityType::Container,
        EntityType::KubernetesCluster,
        EntityType::KubernetesNamespace,
        EntityType::KubernetesNode,
        EntityType::KubernetesPod,
        EntityType::KubernetesDeployment,
        EntityType::DatabaseServer,
        EntityType::MessageQueue,
        EntityType::OpenStackCloud,
        EntityType::OpenStackResource,
        EntityType::CloudResource,
    ] {
        assert!(!et.as_str().is_empty());
    }
}

#[test]
fn extract_resource_entity_keys_populates_all_six_scalar_columns() {
    let in_a_pod = [
        ("service.name", "orders-api"),
        ("host.name", "node-01"),
        ("k8s.cluster.name", "prod-us-east"),
        ("k8s.namespace.name", "payments"),
        ("k8s.pod.name", "orders-7d8f"),
        ("k8s.node.name", "ip-10-0-1-9"),
        ("container.id", "deadbeef1234"),
    ];
    let (keys, scalars) = extract_resource_entity_keys("proj-1", &attrs(&in_a_pod));
    // The host's name is the pod's: it is no host (#17981).
    assert_eq!(keys.len(), 6);
    assert_eq!(scalars.host_entity_key, "");
    assert_eq!(scalars.service_entity_key.len(), 16);
    assert_eq!(scalars.k8s_pod_entity_key.len(), 16);
    assert_eq!(scalars.k8s_node_entity_key.len(), 16);
    assert_eq!(scalars.k8s_cluster_entity_key.len(), 16);
    assert_eq!(scalars.container_entity_key.len(), 16);
    let (keys, scalars) = extract_resource_entity_keys("proj-1", &attrs(&in_a_pod[..2]));
    assert_eq!(keys.len(), 2);
    assert_eq!(scalars.host_entity_key.len(), 16);

    // OpenStack cloud key extracted from resource attributes
    let res2 = attrs(&[("openstack.cloud.name", "dc-west")]);
    let (keys2, _) = extract_resource_entity_keys("proj-1", &res2);
    assert_eq!(keys2.len(), 1);
}

#[test]
fn database_call_entity_keys_spans_and_metrics() -> TestResult {
    let mut db = DatabaseCallEntityKeys::new("proj-1");

    // 1. CLIENT span with db.system.name + server.address (default port inferred)
    let mut span = blank_span(
        "SPAN_KIND_CLIENT",
        attrs(&[
            ("db.system.name", "postgresql"),
            ("server.address", "pg-primary.internal"),
            ("db.namespace", "billing"),
        ]),
    );
    assert!(db.append_to_span(&mut span));
    assert_eq!(span.entity_keys.len(), 1);
    let expected = key_for_database_endpoint("proj-1", "pg-primary.internal", Some(5432), None);
    assert_eq!(span.entity_keys[0], expected);
    // Idempotent append (does not duplicate)
    assert!(!db.append_to_span(&mut span));

    // 2. SERVER span ignored
    let mut srv_span = blank_span(
        "SPAN_KIND_SERVER",
        attrs(&[("db.system.name", "postgresql"), ("server.address", "pg-1")]),
    );
    assert!(!db.append_to_span(&mut srv_span));

    // 3. Loopback & scrubbed addresses skipped
    assert_eq!(
        db.resolve_key(&attrs(&[
            ("db.system", "mysql"),
            ("server.address", "localhost")
        ])),
        None
    );
    assert_eq!(
        db.resolve_key(&attrs(&[
            ("db.system", "mysql"),
            ("server.address", "[REDACTED]")
        ])),
        None
    );

    // 4. db.client.* metric with k8s cluster qualification and explicit port
    let mut metric = blank_metric(
        "db.client.operation.duration",
        attrs(&[
            ("db.system", "redis"),
            ("net.peer.name", "redis.cache.svc.cluster.local"),
            ("server.port", "6380"),
            ("resource.k8s.cluster.name", "prod-k8s"),
        ]),
    );
    assert!(db.append_to_metric(&mut metric));
    assert_eq!(
        metric.entity_keys[0],
        key_for_database_endpoint(
            "proj-1",
            "redis.cache.svc.cluster.local",
            Some(6380),
            Some("prod-k8s")
        )
    );

    // 5. Non-db.client.* metric ignored
    let mut other_m = blank_metric(
        "http.server.duration",
        attrs(&[("db.system", "redis"), ("server.address", "redis-1")]),
    );
    assert!(!db.append_to_metric(&mut other_m));

    // 6. Default port coverage for common DB engines
    for sys in [
        "mysql",
        "mariadb",
        "mongodb",
        "redis",
        "valkey",
        "mssql",
        "clickhouse",
        "cassandra",
        "elasticsearch",
        "oracle",
        "custom-db",
    ] {
        let k = db.resolve_key(&attrs(&[
            ("db.system", sys),
            ("server.address", "db.local"),
        ]));
        assert!(k.is_some());
    }

    Ok(())
}

/// What Node's resolver (`resolveDatabaseCallTarget`) made of each call, with the resource
/// that sent it: the key is that of the database's one endpoint, however its callers write
/// its address.
#[test]
fn a_call_is_keyed_by_the_database_node_s_resolver_finds() {
    let mut db = DatabaseCallEntityKeys::new("proj-1");
    let in_the_shop_namespace = [
        ("resource.k8s.namespace.name", "Shop"),
        ("resource.k8s.cluster.name", " Prod-EU "),
        ("resource.k8s.pod.name", "web-0"),
    ];

    // A Kubernetes service's short name is its full name in the caller's namespace and
    // cluster.
    let mut short = in_the_shop_namespace.to_vec();
    short.extend([
        ("db.system", "postgresql"),
        ("net.peer.name", "pg"),
        ("net.peer.port", "5432"),
    ]);
    let full_name = key_for_database_endpoint(
        "proj-1",
        "pg.shop.svc.cluster.local",
        Some(5432),
        Some("prod-eu"),
    );
    assert_eq!(db.resolve_key(&attrs(&short)), Some(full_name.clone()));
    let mut written_out = in_the_shop_namespace.to_vec();
    written_out.extend([
        ("db.system.name", "postgresql"),
        ("server.address", "pg.shop.svc.cluster.local"),
    ]);
    assert_eq!(db.resolve_key(&attrs(&written_out)), Some(full_name));

    // The same short name from another namespace is another database.
    let mut elsewhere = short.clone();
    elsewhere[0] = ("resource.k8s.namespace.name", "billing");
    assert_eq!(
        db.resolve_key(&attrs(&elsewhere)),
        Some(key_for_database_endpoint(
            "proj-1",
            "pg.billing.svc.cluster.local",
            Some(5432),
            Some("prod-eu")
        ))
    );

    // A SQL Server named instance is its own server, with no port.
    assert_eq!(
        db.resolve_key(&attrs(&[
            ("db.system", "mssql"),
            ("server.address", "sql.example.com"),
            ("db.mssql.instance_name", "INST"),
        ])),
        Some(key_for_database_endpoint(
            "proj-1",
            "sql.example.com\\inst",
            None,
            None
        ))
    );

    // An empty server.address gives way to the peer's address; a private address is the
    // caller's cluster's.
    assert_eq!(
        db.resolve_key(&attrs(&[
            ("resource.k8s.cluster.name", "prod-eu"),
            ("db.system", "postgresql"),
            ("server.address", ""),
            ("network.peer.address", "10.0.0.5"),
            ("network.peer.port", "40123"),
        ])),
        Some(key_for_database_endpoint(
            "proj-1",
            "10.0.0.5",
            Some(40123),
            Some("prod-eu")
        ))
    );

    // A client's localhost is its own machine, which says no database, whoever calls.
    for caller in [
        vec![],
        vec![
            ("resource.os.type", "linux"),
            ("resource.host.name", "web-1"),
        ],
    ] {
        let mut local = caller.clone();
        local.extend([("db.system", "redis"), ("server.address", "localhost")]);
        assert_eq!(db.resolve_key(&attrs(&local)), None);
    }

    // A row that names no engine is not read further.
    assert_eq!(
        db.resolve_key(&attrs(&[("server.address", "db.example.com")])),
        None
    );
}

#[test]
fn messaging_entity_keys_spans_and_metrics() {
    let mut mq = MessagingEntityKeys::new("proj-1");

    // 1. A producer span of a Kafka topic.
    let mut span = blank_span(
        "SPAN_KIND_PRODUCER",
        attrs(&[
            ("messaging.system", "kafka"),
            ("messaging.destination.name", "Orders.Events"),
            ("server.address", "kafka-0.prod"),
        ]),
    );
    assert!(mq.append_to_span(&mut span));
    assert_eq!(
        span.entity_keys,
        vec![key_for_message_queue(
            "proj-1",
            "kafka",
            "orders.events",
            None
        )]
    );
    assert!(!mq.append_to_span(&mut span)); // deduped

    // 2. A messaging operation is never served.
    let mut srv = blank_span(
        "SPAN_KIND_SERVER",
        attrs(&[
            ("messaging.system", "kafka"),
            ("messaging.destination.name", "orders.events"),
        ]),
    );
    assert!(!mq.append_to_span(&mut srv));

    // 3. A Service Bus client metric, keyed with its namespace.
    let mut az_metric = blank_metric(
        "messaging.client.operation.duration",
        attrs(&[
            ("messaging.system", "servicebus"),
            ("messaging.destination.name", "invoices"),
            ("server.address", "corp-sb.servicebus.windows.net"),
        ]),
    );
    assert!(MessagingEntityKeys::is_messaging_metric(
        &az_metric.name,
        &az_metric.attributes
    ));
    assert!(mq.append_to_metric(&mut az_metric));
    assert_eq!(
        az_metric.entity_keys,
        vec![key_for_message_queue(
            "proj-1",
            "servicebus",
            "invoices",
            Some("corp-sb")
        )]
    );

    // 4. A broker's curated metric names its queue without messaging.system.
    let mut broker = blank_metric(
        "rabbitmq.message.current",
        attrs(&[
            ("resource.rabbitmq.queue.name", "emails"),
            ("state", "ready"),
        ]),
    );
    assert!(mq.append_to_metric(&mut broker));
    assert_eq!(
        broker.entity_keys,
        vec![key_for_message_queue("proj-1", "rabbitmq", "emails", None)]
    );

    // 5. A temporary or scrubbed destination is no queue.
    assert_eq!(
        mq.metric_key(
            "messaging.client.sent.messages",
            &attrs(&[
                ("messaging.system", "rabbitmq"),
                ("messaging.destination.temporary", "true"),
                ("messaging.destination.name", "amq.gen-123"),
            ]),
        ),
        None
    );
    assert_eq!(
        mq.span_key(
            &attrs(&[
                ("messaging.system", "nats"),
                ("messaging.destination.name", "[REDACTED]"),
            ]),
            Some("SPAN_KIND_PRODUCER"),
        ),
        None
    );
    // A metric that is no messaging metric is not read.
    assert!(!MessagingEntityKeys::is_messaging_metric(
        "cpu.usage",
        &BTreeMap::new()
    ));
    assert!(MessagingEntityKeys::is_messaging_metric_name(
        " Kafka.Consumer_Group.Lag_Sum "
    ));
}

/// What Node's ingest stamped, for its own fixtures (`ou-message-queues`' parity fixture).
const NODE_MESSAGING: &str =
    include_str!("../../../ou-message-queues/tests/fixtures/node_messaging.json");

/// A fixture's attributes as this ingest keeps them: every value as text.
fn stored_attributes(attributes: &serde_json::Value) -> BTreeMap<String, String> {
    attributes
        .as_object()
        .map(|attributes| {
            attributes
                .iter()
                .map(|(key, value)| {
                    let text = match value {
                        serde_json::Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    (key.clone(), text)
                })
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn messaging_keys_are_the_keys_node_s_ingest_stamped() -> Result<(), Box<dyn std::error::Error>> {
    let node: serde_json::Value = serde_json::from_str(NODE_MESSAGING)?;
    let ingest = &node["ingest"];
    let project = ingest["projectId"].as_str().ok_or("a project")?;
    let mut mq = MessagingEntityKeys::new(project);
    let spans = node["spans"].as_array().ok_or("spans")?;
    let span_keys = ingest["spans"].as_array().ok_or("span keys")?;
    assert_eq!(spans.len(), span_keys.len());
    for (fixture, expected) in spans.iter().zip(span_keys) {
        let attributes = stored_attributes(&fixture["attributes"]);
        let kind = fixture["kind"].as_str();
        assert_eq!(
            serde_json::json!(mq.span_key(&attributes, kind)),
            *expected,
            "{}",
            fixture["name"]
        );
    }
    let metrics = node["metrics"].as_array().ok_or("metrics")?;
    let metric_keys = ingest["metrics"].as_array().ok_or("metric keys")?;
    assert_eq!(metrics.len(), metric_keys.len());
    for (fixture, expected) in metrics.iter().zip(metric_keys) {
        let attributes = stored_attributes(&fixture["attributes"]);
        let name = fixture["metricName"].as_str().unwrap_or_default();
        assert_eq!(
            serde_json::json!(mq.metric_key(name, &attributes)),
            *expected,
            "{}",
            fixture["name"]
        );
    }
    for case in ingest["metricNames"].as_array().ok_or("names")? {
        let name = case["name"].as_str().unwrap_or_default();
        assert_eq!(
            serde_json::json!(MessagingEntityKeys::is_messaging_metric_name(name)),
            case["isMessagingMetricName"],
            "{name:?}"
        );
        assert_eq!(
            serde_json::json!(MessagingEntityKeys::is_messaging_metric(
                name,
                &attrs(&[("messaging.system", "kafka")])
            )),
            case["withSystem"],
            "{name:?}"
        );
        assert_eq!(
            serde_json::json!(MessagingEntityKeys::is_messaging_metric(
                name,
                &attrs(&[("messaging.system", "")])
            )),
            case["withBlankSystem"],
            "{name:?}"
        );
    }
    Ok(())
}

#[test]
fn openstack_trace_entity_keys() {
    let mut os = OpenStackTraceEntityKeys::new("proj-1");

    // Only the resource says which cloud a span is of, and one that says none has no key.
    let mut plain = blank_span(
        "SPAN_KIND_INTERNAL",
        attrs(&[
            ("openstack.cloud.name", "prod-dc1"),
            ("openstack.project_id", "p1"),
        ]),
    );
    assert_eq!(os.append_to_span(&mut plain), 0);

    // Each kind of part, under the attribute that the span names it by.
    let parts = [
        ("Instance", "openstack.instance_id"),
        ("Volume", "openstack.volume_id"),
        ("Snapshot", "openstack.snapshot_id"),
        ("Backup", "openstack.backup_id"),
        ("Network", "openstack.network_id"),
        ("Subnet", "openstack.subnet_id"),
        ("Router", "openstack.router_id"),
        ("FloatingIp", "openstack.floating_ip_id"),
        ("Image", "openstack.image_id"),
        ("Project", "openstack.project_id"),
    ];
    let mut named = attrs(&[
        ("resource.openstack.cloud.name", "prod-dc1"),
        ("openstack.request_id", "req-1"),
    ]);
    for (kind, attribute) in parts {
        named.insert(attribute.to_string(), format!("the-{kind}"));
    }
    let mut span = blank_span("SPAN_KIND_SERVER", named);
    assert_eq!(os.append_to_span(&mut span), parts.len());
    let keys: Vec<String> = parts
        .iter()
        .map(|(kind, _)| {
            key_for_openstack_resource("proj-1", "prod-dc1", kind, &format!("the-{kind}"))
        })
        .collect();
    assert_eq!(span.entity_keys, keys);
    // Second call adds 0 (deduped)
    assert_eq!(os.append_to_span(&mut span), 0);
}

#[test]
fn correlation_edge_cases_memo_cache_and_brokers() -> TestResult {
    // 1. Resource entity keys with service.namespace + dedup
    let res = attrs(&[
        ("service.name", "billing"),
        ("service.namespace", "finance"),
    ]);
    let (keys, sc) = extract_resource_entity_keys("proj-1", &res);
    assert_eq!(keys.len(), 1);
    assert!(!sc.service_entity_key.is_empty());

    // 2. DatabaseCallEntityKeys: memcached default port, memo cache hit, metric dedup,
    //    non-resolvable span/metric. `db.server.address` is none of the addresses Node's
    //    resolver reads (`DATABASE_ADDRESS_ATTRIBUTES`), so it alone names no database.
    let mut db = DatabaseCallEntityKeys::new("proj-1");
    assert_eq!(
        db.resolve_key(&attrs(&[
            ("db.system", "memcached"),
            ("db.server.address", "mc-01.internal"),
        ])),
        None
    );
    let mc_attrs = attrs(&[
        ("db.system", "memcached"),
        ("server.address", "mc-01.internal"),
    ]);
    let k1 = db.resolve_key(&mc_attrs).ok_or("expected memcached key")?;
    let k2 = db.resolve_key(&mc_attrs).ok_or("expected memo hit")?;
    assert_eq!(k1, k2);

    let mut m_mc = blank_metric("db.client.connections.usage", mc_attrs);
    assert!(db.append_to_metric(&mut m_mc));
    assert!(!db.append_to_metric(&mut m_mc)); // deduped

    let mut m_empty = blank_metric("db.client.connections.usage", BTreeMap::new());
    assert!(!db.append_to_metric(&mut m_empty));
    let mut sp_empty = blank_span("SPAN_KIND_CLIENT", BTreeMap::new());
    assert!(!db.append_to_span(&mut sp_empty));

    // 3. MessagingEntityKeys: broker metrics of several systems, memo hits, span and metric
    //    dedup, rows that name no queue
    let mut mq = MessagingEntityKeys::new("proj-1");
    for (mname, extra) in [
        (
            "rabbitmq.message.published",
            ("resource.rabbitmq.queue.name", "emails"),
        ),
        ("kafka.consumer_group.lag_sum", ("topic", "events")),
    ] {
        let mut m = blank_metric(mname, attrs(&[extra]));
        assert!(mq.append_to_metric(&mut m), "{mname}");
        assert!(!mq.append_to_metric(&mut m)); // deduped
    }
    let eh_attrs = attrs(&[
        ("az.namespace", "Microsoft.EventHub"),
        ("message_bus.destination", "clickstream"),
        ("peer.address", "corp-eh.servicebus.windows.net"),
    ]);
    let ek1 = mq
        .span_key(&eh_attrs, Some("SPAN_KIND_CONSUMER"))
        .ok_or("expected eventhub key")?;
    let ek2 = mq
        .span_key(&eh_attrs, Some("SPAN_KIND_CONSUMER"))
        .ok_or("expected eventhub memo")?;
    assert_eq!(ek1, ek2);

    let mut sp_mq = blank_span("SPAN_KIND_CONSUMER", eh_attrs);
    assert!(mq.append_to_span(&mut sp_mq));
    assert!(!mq.append_to_span(&mut sp_mq)); // deduped
    let mut sp_mq_empty = blank_span("SPAN_KIND_PRODUCER", BTreeMap::new());
    assert!(!mq.append_to_span(&mut sp_mq_empty));
    let mut m_mq_empty = blank_metric("kafka.consumer.lag", BTreeMap::new());
    assert!(!mq.append_to_metric(&mut m_mq_empty));
    assert_eq!(mq.metric_key("other.metric", &BTreeMap::new()), None);

    // 4. OpenStack: scrubbed attribute skipped
    let mut os = OpenStackTraceEntityKeys::new("proj-1");
    let mut os_scrub = blank_span(
        "SPAN_KIND_INTERNAL",
        attrs(&[
            ("resource.openstack.cloud.name", "prod"),
            ("openstack.instance_id", "[REDACTED]"),
        ]),
    );
    assert_eq!(os.append_to_span(&mut os_scrub), 0); // scrubbed instance skipped!

    // Resource entity keys without k8s.cluster.name (pod & node standalone)
    let (k_standalone, sc_standalone) = extract_resource_entity_keys(
        "proj-1",
        &attrs(&[("k8s.node.name", "n1"), ("k8s.pod.name", "p1")]),
    );
    assert_eq!(k_standalone.len(), 2);
    assert!(!sc_standalone.k8s_node_entity_key.is_empty());
    assert!(!sc_standalone.k8s_pod_entity_key.is_empty());

    Ok(())
}

#[test]
fn resolvers_keep_resolving_once_their_memo_is_full() {
    // Node's MESSAGING_ENTITY_KEY_MAX_MEMO_ENTRIES and its database and
    // OpenStack counterparts: past 10,000 entries a row is resolved
    // without being memoized, to the same key.
    let mut db = DatabaseCallEntityKeys::new("proj-1");
    let mut mq = MessagingEntityKeys::new("proj-1");
    let mut os = OpenStackTraceEntityKeys::new("proj-1");
    for i in 0..10_001 {
        let host = format!("db-{i}.example.com");
        let db_attrs = attrs(&[("db.system", "postgresql"), ("server.address", &host)]);
        assert_eq!(
            db.resolve_key(&db_attrs),
            Some(key_for_database_endpoint("proj-1", &host, Some(5432), None))
        );
        let topic = format!("orders-{i}");
        let mq_attrs = attrs(&[
            ("messaging.system", "kafka"),
            ("messaging.destination.name", &topic),
        ]);
        assert_eq!(
            mq.span_key(&mq_attrs, Some("SPAN_KIND_PRODUCER")),
            Some(key_for_message_queue("proj-1", "kafka", &topic, None))
        );
        let id = format!("vm-{i}");
        let mut span = blank_span(
            "SPAN_KIND_CLIENT",
            attrs(&[
                ("resource.openstack.cloud.name", "east"),
                ("openstack.instance_id", &id),
            ]),
        );
        assert_eq!(os.append_to_span(&mut span), 1);
        assert_eq!(
            span.entity_keys,
            vec![key_for_openstack_resource(
                "proj-1", "east", "instance", &id
            )]
        );
    }
    // A database call naming no server address has no endpoint (Node: null).
    assert_eq!(db.resolve_key(&attrs(&[("db.system", "postgresql")])), None);
}

/// Each row has a copy of the names in its resource's attributes, and is let go once it is stored.
/// What is remembered of the rows lasts as long as their request: it is little, also when the
/// names are long. Their keys are the same.
#[cfg(target_os = "linux")]
#[test]
fn long_names_are_not_remembered_for_each_row() -> TestResult {
    let long = "n".repeat(256 * 1024);
    let mut db = DatabaseCallEntityKeys::new("proj-1");
    let mut mq = MessagingEntityKeys::new("proj-1");
    let mut os = OpenStackTraceEntityKeys::new("proj-1");
    ou_testkit::forget_most_memory()?;
    let before = ou_testkit::most_memory_kb()?;
    for i in 0..150 {
        let host = format!("db-{i}.example.com");
        let key = db.resolve_key(&attrs(&[
            ("db.system", "postgresql"),
            ("server.address", &host),
            ("resource.host.name", &long),
        ]));
        let expected = key_for_database_endpoint("proj-1", &host, Some(5432), None);
        assert_eq!(key, Some(expected));

        let group = format!("{long}-{i}");
        let sent = attrs(&[
            ("messaging.system", "kafka"),
            ("messaging.destination.name", "orders"),
            ("messaging.consumer.group.name", &group),
        ]);
        let expected = Some(key_for_message_queue("proj-1", "kafka", "orders", None));
        assert_eq!(mq.span_key(&sent, Some("SPAN_KIND_PRODUCER")), expected);
        let of_metric = mq.metric_key("messaging.client.sent.messages", &sent);
        assert_eq!(of_metric, expected);

        let (instance, volume) = (format!("vm-{i}"), format!("disk-{i}"));
        let of_a_cloud = attrs(&[
            ("resource.openstack.cloud.name", &long),
            ("openstack.instance_id", &instance),
            ("openstack.volume_id", &volume),
        ]);
        let mut span = blank_span("SPAN_KIND_CLIENT", of_a_cloud);
        assert_eq!(os.append_to_span(&mut span), 2);
        let expected = [("Instance", instance), ("Volume", volume)]
            .map(|(kind, id)| key_for_openstack_resource("proj-1", &long, kind, &id));
        assert_eq!(span.entity_keys, expected);
    }
    let more = ou_testkit::most_memory_kb()? - before;
    assert!(more < 32 * 1024, "{more} kB");
    Ok(())
}

#[test]
fn messaging_systems_take_nodes_canonical_names() {
    // MessagingSystem.ts: an alias maps to its descriptor's system - "aws.sns" with a dot,
    // "aws_sqs" with an underscore - a queue is keyed on its system's identity family (an
    // Artemis queue's on "jms", which its JMS clients say), a Pulsar topic by its full name,
    // and a name no descriptor knows is kept as it came. Node's answers for each spelling are
    // in the queue crate's fixture.
    let mut mq = MessagingEntityKeys::new("proj-1");
    for (raw, system, destination) in [
        ("sns", "aws.sns", "orders"),
        ("amazonsqs", "aws_sqs", "orders"),
        ("aws.sqs", "aws_sqs", "orders"),
        ("google_pubsub", "gcp_pubsub", "orders"),
        ("azure.servicebus", "servicebus", "orders"),
        ("azure.eventhubs", "eventhubs", "orders"),
        ("artemis", "jms", "orders"),
        (
            "apache_pulsar",
            "pulsar",
            "persistent://public/default/orders",
        ),
        ("jetstream", "nats", "orders"),
        ("ibmmq", "ibmmq", "orders"),
    ] {
        let key = mq.span_key(
            &attrs(&[
                ("messaging.system", raw),
                ("messaging.destination.name", "orders"),
            ]),
            Some("SPAN_KIND_PRODUCER"),
        );
        assert_eq!(
            key,
            Some(key_for_message_queue("proj-1", system, destination, None)),
            "{raw}"
        );
    }
}

#[test]
fn extract_resource_entity_keys_handles_ceph_proxmox_vmware_swarm_storage_xcpng_k8s_and_db_server()
{
    let ceph_attrs = attrs(&[("ceph.cluster.name", "e2e-ceph-cluster")]);
    let (ceph_keys, _) = extract_resource_entity_keys("proj-1", &ceph_attrs);
    assert_eq!(
        ceph_keys,
        vec![entity_key("proj-1", EntityType::CephCluster, &ceph_attrs)]
    );

    let proxmox_attrs = attrs(&[
        ("proxmox.cluster.name", "pve-prod"),
        ("proxmox.node.name", "pve-node-1"),
        ("proxmox.guest.vmid", "105"),
    ]);
    let (pve_keys, _) = extract_resource_entity_keys("proj-1", &proxmox_attrs);
    assert!(pve_keys.contains(&entity_key(
        "proj-1",
        EntityType::ProxmoxCluster,
        &attrs(&[("proxmox.cluster.name", "pve-prod")])
    )));
    assert!(pve_keys.contains(&entity_key(
        "proj-1",
        EntityType::ProxmoxNode,
        &attrs(&[
            ("proxmox.cluster.name", "pve-prod"),
            ("proxmox.node.name", "pve-node-1")
        ])
    )));
    // A guest is the same one on whichever node it runs (#17981).
    assert!(pve_keys.contains(&entity_key(
        "proj-1",
        EntityType::ProxmoxGuest,
        &attrs(&[
            ("proxmox.cluster.name", "pve-prod"),
            ("proxmox.guest.vmid", "105")
        ])
    )));

    let vmware_attrs = attrs(&[
        ("vmware.vcenter.name", "vc-1"),
        ("vcenter.datacenter.name", "dc-1"),
        ("vcenter.cluster.name", "cl-1"),
        ("vcenter.host.name", "esx-1"),
        ("vcenter.vm.id", "vm-42"),
        ("vcenter.datastore.name", "ds-ssd"),
    ]);
    let (vm_keys, _) = extract_resource_entity_keys("proj-1", &vmware_attrs);
    assert_eq!(vm_keys.len(), 5);
    assert!(vm_keys.contains(&entity_key(
        "proj-1",
        EntityType::VMwareVCenter,
        &attrs(&[("vmware.vcenter.name", "vc-1")])
    )));
    assert!(vm_keys.contains(&entity_key(
        "proj-1",
        EntityType::VMwareVirtualMachine,
        &attrs(&[("vmware.vcenter.name", "vc-1"), ("vcenter.vm.id", "vm-42")])
    )));
    // vCenter keeps two clusters of one name apart by their datacenters (#17981).
    assert!(vm_keys.contains(&entity_key(
        "proj-1",
        EntityType::VMwareCluster,
        &attrs(&[
            ("vmware.vcenter.name", "vc-1"),
            ("vcenter.datacenter.name", "dc-1"),
            ("vcenter.cluster.name", "cl-1")
        ])
    )));

    let swarm_attrs = attrs(&[
        ("docker.swarm.cluster.name", "sw-1"),
        ("docker.swarm.node.id", "node-9"),
        ("docker.swarm.service.id", "svc-7"),
    ]);
    // The nodes and services of a Swarm are items of its inventory, not of telemetry (#17981).
    let (swarm_keys, _) = extract_resource_entity_keys("proj-1", &swarm_attrs);
    assert_eq!(
        swarm_keys,
        vec![entity_key(
            "proj-1",
            EntityType::DockerSwarmCluster,
            &attrs(&[("docker.swarm.cluster.name", "sw-1")])
        )]
    );

    let extra_attrs = attrs(&[
        ("storage.array.name", "netapp-01"),
        ("xcp_ng.pool.id", "pool-abc"),
        ("k8s.cluster.name", "k8s-1"),
        ("k8s.namespace.name", "billing"),
        ("k8s.deployment.name", "api-deploy"),
        ("openstack.cloud.name", "os-west"),
        ("openstack.hypervisor.name", "hv-01"),
        ("openstack.instance.id", "inst-99"),
        ("oneuptime.database.server.id", "db-srv-1"),
    ]);
    let (extra_keys, _) = extract_resource_entity_keys("proj-1", &extra_attrs);
    assert!(extra_keys.contains(&entity_key(
        "proj-1",
        EntityType::StorageArray,
        &attrs(&[("storage.array.name", "netapp-01")])
    )));
    assert!(extra_keys.contains(&entity_key(
        "proj-1",
        EntityType::XcpNgPool,
        &attrs(&[("xcp_ng.pool.id", "pool-abc")])
    )));
    assert!(extra_keys.contains(&entity_key(
        "proj-1",
        EntityType::KubernetesDeployment,
        &attrs(&[
            ("k8s.cluster.name", "k8s-1"),
            ("k8s.namespace.name", "billing"),
            ("k8s.deployment.name", "api-deploy")
        ])
    )));
    assert!(extra_keys.contains(&entity_key(
        "proj-1",
        EntityType::OpenStackHypervisor,
        &attrs(&[
            ("openstack.cloud.name", "os-west"),
            ("openstack.hypervisor.name", "hv-01")
        ])
    )));
    assert!(extra_keys.contains(&entity_key(
        "proj-1",
        EntityType::OpenStackInstance,
        &attrs(&[
            ("openstack.cloud.name", "os-west"),
            ("openstack.instance.id", "inst-99")
        ])
    )));
    // A database's row is keyed by the row discovery found for the resource, never by the
    // id it says: it is no entity the attributes name.
    let row_key = entity_key(
        "proj-1",
        EntityType::DatabaseServer,
        &attrs(&[("oneuptime.database.server.id", "db-srv-1")]),
    );
    assert!(!extra_keys.contains(&row_key));
    assert_eq!(
        ou_telemetry::correlation::key_for_database_server_row("proj-1", "db-srv-1"),
        row_key
    );
}
