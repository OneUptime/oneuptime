use std::collections::BTreeMap;

use ou_telemetry::correlation::{
    canonicalize_entity_value, entity_key, escape_identity_token, extract_resource_entity_keys,
    key_for_database_endpoint, key_for_message_queue, key_for_openstack_resource,
    resolve_cloud_monitored_resource, CloudMonitoredResources, CloudMonitoringSource,
    DatabaseCallEntityKeys, EntityType, MessagingEntityKeys, OpenStackTraceEntityKeys,
};
use ou_telemetry::otlp_codec::{MetricItemV3, ScalarEntityKeys, SpanItemV3};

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
        attribute_keys: Vec::new(),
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
        attribute_keys: Vec::new(),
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
    let res = attrs(&[
        ("service.name", "orders-api"),
        ("host.name", "node-01"),
        ("k8s.cluster.name", "prod-us-east"),
        ("k8s.namespace.name", "payments"),
        ("k8s.pod.name", "orders-7d8f"),
        ("k8s.node.name", "ip-10-0-1-9"),
        ("container.id", "deadbeef1234"),
    ]);
    let (keys, scalars) = extract_resource_entity_keys("proj-1", &res);
    assert_eq!(keys.len(), 7);
    assert_eq!(scalars.service_entity_key.len(), 16);
    assert_eq!(scalars.host_entity_key.len(), 16);
    assert_eq!(scalars.k8s_pod_entity_key.len(), 16);
    assert_eq!(scalars.k8s_node_entity_key.len(), 16);
    assert_eq!(scalars.k8s_cluster_entity_key.len(), 16);
    assert_eq!(scalars.container_entity_key.len(), 16);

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

    // 1. Producer span with Kafka topic
    let mut span = blank_span(
        "SPAN_KIND_PRODUCER",
        attrs(&[
            ("messaging.system", "kafka"),
            ("messaging.destination.name", "orders.events"),
            ("server.address", "kafka-0.prod"),
        ]),
    );
    assert!(mq.append_to_span(&mut span));
    assert_eq!(
        span.entity_keys[0],
        key_for_message_queue("proj-1", "kafka", "orders.events", None)
    );

    // 2. SERVER span ignored
    let mut srv = blank_span(
        "SPAN_KIND_SERVER",
        attrs(&[
            ("messaging.system", "kafka"),
            ("messaging.destination.name", "orders.events"),
        ]),
    );
    assert!(!mq.append_to_span(&mut srv));

    // 3. Azure Service Bus with namespace scope and curated metric
    let mut az_metric = blank_metric(
        "messaging.client.operation.duration",
        attrs(&[
            ("messaging.system", "servicebus"),
            ("messaging.destination.name", "invoices"),
            (
                "azure.servicebus.namespace",
                "corp-sb.servicebus.windows.net",
            ),
        ]),
    );
    assert!(MessagingEntityKeys::is_messaging_metric(
        &az_metric.name,
        &az_metric.attributes
    ));
    assert!(mq.append_to_metric(&mut az_metric));
    assert_eq!(
        az_metric.entity_keys[0],
        key_for_message_queue(
            "proj-1",
            "servicebus",
            "invoices",
            Some("corp-sb.servicebus.windows.net")
        )
    );

    // 4. Broker metric (kafka.consumer.*) without messaging.system infers kafka
    let mut broker_m = blank_metric(
        "kafka.consumer.lag",
        attrs(&[("topic", "payments-v2"), ("server.address", "broker-1")]),
    );
    assert!(mq.append_to_metric(&mut broker_m));
    assert_eq!(broker_m.entity_keys.len(), 1);

    // 5. SQS queue name from AWS URL
    let mut sqs_m = blank_metric(
        "aws.sqs.approximate_number_of_messages_visible",
        attrs(&[(
            "url",
            "https://sqs.us-east-1.amazonaws.com/123456789012/jobs-queue",
        )]),
    );
    assert!(mq.append_to_metric(&mut sqs_m));
    assert_eq!(sqs_m.entity_keys.len(), 1);

    // 6. Temporary / redacted destinations skipped
    assert_eq!(
        mq.resolve_key(
            Some("messaging.client.sent"),
            &attrs(&[
                ("messaging.system", "rabbitmq"),
                ("messaging.destination.temporary", "true"),
                ("messaging.destination.name", "amq.gen-123"),
            ]),
        ),
        None
    );
    assert_eq!(
        mq.resolve_key(
            Some("messaging.client.sent"),
            &attrs(&[
                ("messaging.system", "nats"),
                ("messaging.destination.name", "[REDACTED]"),
            ]),
        ),
        None
    );
    // Unrelated metric ignored
    assert!(!MessagingEntityKeys::is_messaging_metric(
        "cpu.usage",
        &BTreeMap::new()
    ));
}

#[test]
fn openstack_trace_entity_keys() {
    let mut os = OpenStackTraceEntityKeys::new("proj-1");

    // Without openstack.cloud.name -> 0 keys
    let mut plain = blank_span(
        "SPAN_KIND_INTERNAL",
        attrs(&[("openstack.project.id", "p1")]),
    );
    assert_eq!(os.append_to_span(&mut plain), 0);

    // Full OpenStack resource hierarchy
    let mut span = blank_span(
        "SPAN_KIND_SERVER",
        attrs(&[
            ("openstack.cloud.name", "prod-dc1"),
            ("openstack.project.id", "tenant-1"),
            ("openstack.instance.id", "vm-100"),
            ("openstack.host.name", "compute-04"),
            ("openstack.volume.id", "vol-55"),
            ("openstack.network.id", "net-12"),
            ("openstack.loadbalancer.id", "lb-9"),
        ]),
    );
    let added = os.append_to_span(&mut span);
    assert!(added >= 2);
    assert!(span.entity_keys.contains(&key_for_openstack_resource(
        "proj-1", "prod-dc1", "instance", "vm-100"
    )));
    // Second call adds 0 (deduped)
    assert_eq!(os.append_to_span(&mut span), 0);
}

#[test]
fn cloud_monitored_resources_aws_azure_gcp() -> TestResult {
    let mut collector = CloudMonitoredResources::new();

    // AWS CloudWatch
    let aws_m = blank_metric(
        "aws.ec2.cpu_utilization",
        attrs(&[
            ("cloud.provider", "aws"),
            ("cloud.account.id", "123456789012"),
            ("cloud.region", "us-east-1"),
            ("aws.cloudwatch.namespace", "AWS/EC2"),
            ("InstanceId", "i-0abc123"),
        ]),
    );
    let aws_r = resolve_cloud_monitored_resource(&aws_m.name, &aws_m.attributes)
        .ok_or("expected aws resource")?;
    assert_eq!(aws_r.source, CloudMonitoringSource::AwsCloudWatch);
    assert_eq!(aws_r.resource_id, "InstanceId=i-0abc123");
    assert!(collector.observe_metric(&aws_m));
    assert!(collector.observe_metric(&aws_m)); // already recorded, deduped in map

    // Azure Monitor
    let az_m = blank_metric(
        "azure.vm.percentage_cpu",
        attrs(&[
            ("azure.subscription_id", "sub-1"),
            ("azure.resource_id", "/subscriptions/sub-1/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm1"),
            ("location", "eastus"),
        ]),
    );
    let az_r = resolve_cloud_monitored_resource(&az_m.name, &az_m.attributes)
        .ok_or("expected azure resource")?;
    assert_eq!(az_r.source, CloudMonitoringSource::AzureMonitor);
    assert!(collector.observe_metric(&az_m));

    // GCP Cloud Monitoring
    let gcp_m = blank_metric(
        "gcp.compute.instance.cpu.utilization",
        attrs(&[
            ("resource.cloud.provider", "gcp"),
            ("resource.gcp.project_id", "my-gcp-proj"),
            ("resource.gcp.resource_type", "gce_instance"),
            ("resource.gcp.gce.instance.id", "99887766"),
            ("resource.cloud.availability_zone", "us-central1-a"),
        ]),
    );
    let gcp_r = resolve_cloud_monitored_resource(&gcp_m.name, &gcp_m.attributes)
        .ok_or("expected gcp resource")?;
    assert_eq!(gcp_r.source, CloudMonitoringSource::GoogleCloudMonitoring);
    assert_eq!(gcp_r.resource_id, "99887766");
    assert!(collector.observe_metric(&gcp_m));

    // Unknown / non-cloud metric returns None
    let local_m = blank_metric("app.requests", attrs(&[("env", "dev")]));
    assert!(resolve_cloud_monitored_resource(&local_m.name, &local_m.attributes).is_none());
    assert!(!collector.observe_metric(&local_m));

    assert_eq!(collector.resources().len(), 3);
    Ok(())
}

#[test]
fn correlation_edge_cases_memo_cache_cloud_dimensions_and_brokers() -> TestResult {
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

    // 3. MessagingEntityKeys: rabbitmq, gcp.pubsub, azure.servicebus, azure.eventhub, az.namespace,
    //    memo cache hit, span/metric dedup, non-resolvable span/metric
    let mut mq = MessagingEntityKeys::new("proj-1");
    for (mname, extra) in [
        ("rabbitmq.messages.published", ("queue", "emails")),
        ("gcp.pubsub.messages.acked", ("topic", "events")),
        ("azure.servicebus.messages.active", ("queue", "orders")),
        ("azure.eventhub.incoming.messages", ("topic", "telemetry")),
    ] {
        let mut m = blank_metric(mname, attrs(&[extra]));
        assert!(mq.append_to_metric(&mut m));
        assert!(!mq.append_to_metric(&mut m)); // deduped
    }
    let eh_attrs = attrs(&[
        ("az.namespace", "Microsoft.EventHub"),
        ("messaging.destination", "clickstream"),
        (
            "messaging.azure.namespace",
            "corp-eh.servicebus.windows.net",
        ),
    ]);
    let ek1 = mq
        .resolve_key(None, &eh_attrs)
        .ok_or("expected eventhub key")?;
    let ek2 = mq
        .resolve_key(None, &eh_attrs)
        .ok_or("expected eventhub memo")?;
    assert_eq!(ek1, ek2);

    let mut sp_mq = blank_span("SPAN_KIND_CONSUMER", eh_attrs);
    assert!(mq.append_to_span(&mut sp_mq));
    assert!(!mq.append_to_span(&mut sp_mq)); // deduped
    let mut sp_mq_empty = blank_span("SPAN_KIND_PRODUCER", BTreeMap::new());
    assert!(!mq.append_to_span(&mut sp_mq_empty));
    let mut m_mq_empty = blank_metric("kafka.consumer.lag", BTreeMap::new());
    assert!(!mq.append_to_metric(&mut m_mq_empty));
    assert_eq!(mq.resolve_key(Some("other.metric"), &BTreeMap::new()), None);

    // 4. OpenStack: scrubbed attribute skipped
    let mut os = OpenStackTraceEntityKeys::new("proj-1");
    let mut os_scrub = blank_span(
        "SPAN_KIND_INTERNAL",
        attrs(&[
            ("openstack.cloud.name", "prod"),
            ("openstack.instance.id", "[REDACTED]"),
        ]),
    );
    assert_eq!(os.append_to_span(&mut os_scrub), 0); // scrubbed instance skipped!

    // 5. CloudMonitoredResources: AWS `aws.cloudwatch.dimension.*` (including multiple sorted dims & scrubbed skip),
    //    AWS empty dims -> None, Azure scrubbed ARM ID -> None, GCP scrubbed ID -> None, GCP missing ID -> None
    let aws_dim = attrs(&[
        ("resource.service.namespace", "AWS/RDS"),
        ("aws.cloudwatch.dimension.DBInstanceIdentifier", "prod-db-1"),
        ("aws.cloudwatch.dimension.EngineName", "postgres"),
        ("aws.cloudwatch.dimension.Ignored", "[REDACTED]"),
        ("resource.cloud.account.id", "111122223333"),
        ("resource.cloud.region", "eu-west-1"),
    ]);
    let r = resolve_cloud_monitored_resource("aws.rds.cpu", &aws_dim)
        .ok_or("expected aws dim resource")?;
    assert_eq!(r.account_id.as_deref(), Some("111122223333"));
    assert_eq!(r.region.as_deref(), Some("eu-west-1"));
    assert!(r.resource_id.contains(','));

    // Resource entity keys without k8s.cluster.name (pod & node standalone)
    let (k_standalone, sc_standalone) = extract_resource_entity_keys(
        "proj-1",
        &attrs(&[("k8s.node.name", "n1"), ("k8s.pod.name", "p1")]),
    );
    assert_eq!(k_standalone.len(), 2);
    assert!(!sc_standalone.k8s_node_entity_key.is_empty());
    assert!(!sc_standalone.k8s_pod_entity_key.is_empty());

    assert!(resolve_cloud_monitored_resource(
        "aws.ec2.cpu",
        &attrs(&[("aws.cloudwatch.namespace", "AWS/EC2")])
    )
    .is_none());
    assert!(resolve_cloud_monitored_resource(
        "azure.vm.cpu",
        &attrs(&[("azure.resource_id", "/subscriptions/sub/[REDACTED]")])
    )
    .is_none());
    assert!(resolve_cloud_monitored_resource(
        "gcp.compute.cpu",
        &attrs(&[("resource.gcp.gce.instance.id", "[REDACTED]")])
    )
    .is_none());
    assert!(resolve_cloud_monitored_resource(
        "gcp.compute.cpu",
        &attrs(&[("resource.cloud.provider", "gcp")])
    )
    .is_none());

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
            mq.resolve_key(None, &mq_attrs),
            Some(key_for_message_queue("proj-1", "kafka", &topic, None))
        );
        let id = format!("vm-{i}");
        let mut span = blank_span(
            "SPAN_KIND_CLIENT",
            attrs(&[
                ("openstack.cloud.name", "east"),
                ("openstack.instance.id", &id),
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

#[test]
fn messaging_systems_take_nodes_canonical_names() {
    // MessagingSystem.ts normalizeMessagingSystem: an alias maps to its
    // descriptor's system - "aws.sns" with a dot, "aws_sqs" with an
    // underscore - and a name no descriptor knows is kept as it came.
    let mut mq = MessagingEntityKeys::new("proj-1");
    for (raw, system) in [
        ("sns", "aws.sns"),
        ("AWS_SNS", "aws.sns"),
        ("amazonsns", "aws.sns"),
        ("amazonsqs", "aws_sqs"),
        ("aws.sqs", "aws_sqs"),
        ("google_pubsub", "gcp_pubsub"),
        ("azure.servicebus", "servicebus"),
        ("azure.eventhubs", "eventhubs"),
        ("microsoft.eventgrid", "eventgrid"),
        ("artemis", "activemq"),
        ("apache_pulsar", "pulsar"),
        ("jetstream", "nats"),
        ("amqp", "amqp"),
        ("ibmmq", "ibmmq"),
    ] {
        let key = mq.resolve_key(
            None,
            &attrs(&[
                ("messaging.system", raw),
                ("messaging.destination.name", "orders"),
            ]),
        );
        assert_eq!(
            key,
            Some(key_for_message_queue("proj-1", system, "orders", None)),
            "{raw}"
        );
    }
}

/*
 * resolve_cloud_monitored_resource is not Node's CloudMonitoredResource.ts
 * (which reads `azuremonitor.resource_id`, `Namespace` and `Dimensions.*`):
 * these pin the Rust resolver's own reading until it is ported.
 */
#[test]
fn rust_cloud_resolver_reads_bare_arm_ids_regions_and_scrubbed_dimensions() -> TestResult {
    let res = resolve_cloud_monitored_resource(
        "cpu",
        &attrs(&[
            (
                "azure.resource_id",
                "/subscriptions/sub-1/resourceGroups/rg-1",
            ),
            ("resource.cloud.region", "westeurope"),
        ]),
    )
    .ok_or("no resource for an ARM id")?;
    assert_eq!(res.resource_type, "azure.resource");
    assert_eq!(res.region.as_deref(), Some("westeurope"));
    assert_eq!(res.account_id.as_deref(), Some("sub-1"));

    // A scrubbed or loopback candidate dimension names no resource.
    for value in ["[REDACTED]", "localhost"] {
        assert_eq!(
            resolve_cloud_monitored_resource(
                "cpu",
                &attrs(&[
                    ("aws.cloudwatch.namespace", "AWS/EC2"),
                    ("InstanceId", value)
                ]),
            ),
            None
        );
    }
    Ok(())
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
    assert!(pve_keys.contains(&entity_key(
        "proj-1",
        EntityType::ProxmoxGuest,
        &proxmox_attrs
    )));

    let vmware_attrs = attrs(&[
        ("vmware.vcenter.name", "vc-1"),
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

    let swarm_attrs = attrs(&[
        ("docker.swarm.cluster.name", "sw-1"),
        ("docker.swarm.node.id", "node-9"),
        ("docker.swarm.service.id", "svc-7"),
    ]);
    let (swarm_keys, _) = extract_resource_entity_keys("proj-1", &swarm_attrs);
    assert_eq!(swarm_keys.len(), 3);

    let extra_attrs = attrs(&[
        ("storage.array.name", "netapp-01"),
        ("xcp_ng.pool.id", "pool-abc"),
        ("k8s.cluster.name", "k8s-1"),
        ("k8s.namespace.name", "billing"),
        ("k8s.deployment.name", "api-deploy"),
        ("openstack.cloud.name", "os-west"),
        ("openstack.hypervisor.hostname", "hv-01"),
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
            ("openstack.hypervisor.hostname", "hv-01")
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
    assert!(extra_keys.contains(&entity_key(
        "proj-1",
        EntityType::DatabaseServer,
        &attrs(&[("oneuptime.database.server.id", "db-srv-1")])
    )));
}
