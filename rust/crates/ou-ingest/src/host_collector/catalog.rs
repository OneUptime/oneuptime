//! The OpenTelemetry Collector components a config OneUptime sends to hosts may use
//! (Node's `HostCollectorComponentCatalog`).
//!
//! A Collector Config runs on every host it applies to, so it is held to what a host
//! collector is for: reading the host and the services on it, shaping that data, and
//! sending it to this OneUptime. Each kind of component is an allowlist, so a component a
//! new collector release adds is refused until someone has looked at it. Left out: every
//! exporter but otlphttp to this OneUptime (and debug and nop); components that run
//! programs, create other receivers or read cloud or cluster credentials off the host; the
//! full prometheus receiver; extensions that open debugging ports or authenticate with
//! files, and the opamp extension, which the supervisor adds itself; processors that serve
//! data over a port of their own.
//!
//! Names are the collector's types: release 0.161.0 renamed many (hostmetrics became
//! host_metrics) and still accepts the old names. Both spellings of an allowed component
//! are allowed; the first name of each entry is 0.161.0's.

/// A section of components in a collector config.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComponentKind {
    /// `receivers`
    Receiver,
    /// `processors`
    Processor,
    /// `exporters`
    Exporter,
    /// `extensions`
    Extension,
    /// `connectors`
    Connector,
}

impl ComponentKind {
    /// Every kind, in the order the policy checks them.
    pub const ALL: [ComponentKind; 5] = [
        ComponentKind::Receiver,
        ComponentKind::Processor,
        ComponentKind::Exporter,
        ComponentKind::Extension,
        ComponentKind::Connector,
    ];

    /// The section's name in a config.
    pub fn section(self) -> &'static str {
        match self {
            Self::Receiver => "receivers",
            Self::Processor => "processors",
            Self::Exporter => "exporters",
            Self::Extension => "extensions",
            Self::Connector => "connectors",
        }
    }

    /// The kind a section names.
    pub fn from_section(section: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.section() == section)
    }

    /// The word for one component of this kind, in messages.
    pub fn word(self) -> &'static str {
        match self {
            Self::Receiver => "receiver",
            Self::Processor => "processor",
            Self::Exporter => "exporter",
            Self::Extension => "extension",
            Self::Connector => "connector",
        }
    }

    fn catalog(self) -> &'static [&'static [&'static str]] {
        match self {
            Self::Receiver => RECEIVERS,
            Self::Processor => PROCESSORS,
            Self::Exporter => EXPORTERS,
            Self::Extension => EXTENSIONS,
            Self::Connector => CONNECTORS,
        }
    }
}

const RECEIVERS: &[&[&str]] = &[
    // The host itself.
    &["host_metrics", "hostmetrics"],
    &["file_log", "filelog"],
    &["journald"],
    &["systemd"],
    &["windows_event_log", "windowseventlog"],
    &["windows_service", "windowsservice"],
    &["windows_perf_counters", "windowsperfcounters"],
    &["macos_unified_logging", "macosunifiedlogging"],
    &["iis"],
    &["active_directory_ds"],
    &["file_stats", "filestats"],
    &["docker_stats"],
    &["podman_stats"],
    // What applications and devices send to the collector on this host.
    &["otlp"],
    &["syslog"],
    &["tcp_log", "tcplog"],
    &["udp_log", "udplog"],
    &["statsd"],
    &["fluent_forward", "fluentforward"],
    &["zipkin"],
    &["jaeger"],
    // Services on or near the host, read over their own protocols.
    &["prometheus_simple"],
    &["postgresql"],
    &["mysql"],
    &["sqlserver"],
    &["oracledb"],
    &["mongodb"],
    &["redis"],
    &["memcached"],
    &["rabbitmq"],
    &["elasticsearch"],
    &["couchdb"],
    &["riak"],
    &["aerospike"],
    &["zookeeper"],
    &["kafka_metrics", "kafkametrics"],
    &["nginx"],
    &["apache"],
    &["apache_spark", "apachespark"],
    &["flink_metrics", "flinkmetrics"],
    &["haproxy"],
    &["expvar"],
    &["saphana"],
    &["splunk_enterprise", "splunkenterprise"],
    &["vcenter"],
    &["nsxt"],
    &["purefa"],
    &["purefb"],
    &["snmp"],
    &["ntp"],
    &["chrony"],
    // Checks the host runs against what it can reach.
    &["http_check", "httpcheck"],
    &["tcp_check", "tcpcheck"],
    &["tls_check", "tlscheck"],
    &["icmp_check", "icmpcheckreceiver"],
    &["ssh_check", "sshcheck"],
    &["nop"],
];

const PROCESSORS: &[&[&str]] = &[
    &["batch"],
    &["memory_limiter"],
    &["resource"],
    &["resource_detection", "resourcedetection"],
    &["attributes"],
    &["filter"],
    &["transform"],
    &["redaction"],
    &["probabilistic_sampler"],
    &["tail_sampling"],
    &["groupbyattrs"],
    &["groupbytrace"],
    &["cumulative_to_delta", "cumulativetodelta"],
    &["delta_to_cumulative", "deltatocumulative"],
    &["delta_to_rate", "deltatorate"],
    &["metrics_transform", "metricstransform"],
    &["metricsgeneration"],
    &["metric_start_time", "metricstarttime"],
    &["interval"],
    &["log_dedup", "logdedup"],
    &["span"],
    &["span_pruning", "spanpruning"],
    &["schema"],
    &["cardinality_guardian"],
    &["unroll"],
];

const EXPORTERS: &[&[&str]] = &[&["otlp_http", "otlphttp"], &["debug"], &["nop"]];

const EXTENSIONS: &[&[&str]] = &[&["health_check"], &["file_storage"]];

const CONNECTORS: &[&[&str]] = &[
    &["count"],
    &["exceptions"],
    &["forward"],
    &["routing"],
    &["round_robin", "roundrobin"],
    &["failover"],
    &["span_metrics", "spanmetrics"],
    &["service_graph", "servicegraph"],
    &["signal_to_metrics", "signaltometrics"],
    &["sum"],
    &["metrics_as_logs", "metricsaslogs"],
];

/// The 0.161.0 type an allowed component name stands for (`host_metrics` for
/// `hostmetrics`), or `None` when the name is not allowed in this kind
/// (`getAllowedComponentType`).
pub fn allowed_component_type(kind: ComponentKind, component_type: &str) -> Option<&'static str> {
    kind.catalog()
        .iter()
        .find(|names| names.contains(&component_type))
        .and_then(|names| names.first().copied())
}

/// Settings of an allowed component (by its 0.161.0 type) that would let a config run a
/// program or reach outside what the component is for (`FORBIDDEN_COMPONENT_SETTINGS`).
pub fn forbidden_component_settings(component_type: &str) -> &'static [&'static str] {
    match component_type {
        // journalctl_path runs any program; root_path chroots it.
        "journald" => &["journalctl_path", "root_path"],
        // A directory of its own choosing would let a config write anywhere.
        "file_storage" => &["directory"],
        _ => &[],
    }
}

/// TLS files: used for the handshake, never sent (`FILE_SETTINGS_ALLOWED`).
pub const FILE_SETTINGS_ALLOWED: [&str; 4] = ["ca_file", "cert_file", "key_file", "client_ca_file"];

/// Whether a setting names a file whose contents the component reads and sends to the
/// address it talks to (`isForbiddenFileSetting`).
pub fn is_forbidden_file_setting(key: &str) -> bool {
    if FILE_SETTINGS_ALLOWED.contains(&key) {
        return false;
    }
    key.ends_with("_file")
        || key.ends_with("_files")
        || key == "file_sd_configs"
        || key == "http_sd_configs"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every allowed component of a kind, by its 0.161.0 name.
    fn allowed_component_names(kind: ComponentKind) -> Vec<&'static str> {
        kind.catalog()
            .iter()
            .filter_map(|names| names.first().copied())
            .collect()
    }

    #[test]
    fn both_spellings_of_an_allowed_component_stand_for_its_new_name() {
        assert_eq!(
            allowed_component_type(ComponentKind::Receiver, "hostmetrics"),
            Some("host_metrics")
        );
        assert_eq!(
            allowed_component_type(ComponentKind::Receiver, "host_metrics"),
            Some("host_metrics")
        );
        assert_eq!(
            allowed_component_type(ComponentKind::Exporter, "otlphttp"),
            Some("otlp_http")
        );
        assert_eq!(
            allowed_component_type(ComponentKind::Connector, "roundrobin"),
            Some("round_robin")
        );
    }

    #[test]
    fn components_that_reach_further_than_the_host_are_not_allowed() {
        for (kind, name) in [
            (ComponentKind::Receiver, "receiver_creator"),
            (ComponentKind::Receiver, "prometheus"),
            (ComponentKind::Receiver, "sql_query"),
            (ComponentKind::Receiver, "k8s_cluster"),
            (ComponentKind::Exporter, "otlp"),
            (ComponentKind::Exporter, "file"),
            (ComponentKind::Exporter, "kafka"),
            (ComponentKind::Extension, "opamp"),
            (ComponentKind::Extension, "pprof"),
            (ComponentKind::Extension, "basicauth"),
            (ComponentKind::Processor, "remotetap"),
            (ComponentKind::Processor, "k8s_attributes"),
            // A name is allowed in its own kind only.
            (ComponentKind::Processor, "otlp"),
        ] {
            assert_eq!(allowed_component_type(kind, name), None, "{name}");
        }
    }

    #[test]
    fn file_settings_are_refused_but_tls_files() {
        for key in [
            "password_file",
            "bearer_token_file",
            "file_sd_configs",
            "http_sd_configs",
            "token_files",
        ] {
            assert!(is_forbidden_file_setting(key), "{key}");
        }
        for key in [
            "ca_file",
            "cert_file",
            "key_file",
            "client_ca_file",
            "include",
            "file",
        ] {
            assert!(!is_forbidden_file_setting(key), "{key}");
        }
        assert_eq!(
            forbidden_component_settings("journald"),
            &["journalctl_path", "root_path"]
        );
        assert!(forbidden_component_settings("filelog").is_empty());
    }

    #[test]
    fn the_names_listed_are_the_new_ones() {
        let receivers = allowed_component_names(ComponentKind::Receiver);
        assert!(receivers.contains(&"host_metrics"));
        assert!(!receivers.contains(&"hostmetrics"));
        assert_eq!(
            allowed_component_names(ComponentKind::Exporter),
            vec!["otlp_http", "debug", "nop"]
        );
    }
}
