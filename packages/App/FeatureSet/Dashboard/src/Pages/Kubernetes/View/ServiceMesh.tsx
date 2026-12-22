import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import EmbeddedMetricCard from "../../../Components/Metrics/EmbeddedMetricCard";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import Tabs from "Common/UI/Components/Tabs/Tabs";
import { Tab } from "Common/UI/Components/Tabs/Tab";
import React, {
  FunctionComponent,
  ReactElement,
  useCallback,
  useEffect,
  useState,
} from "react";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import KubernetesResourceUtils from "../Utils/KubernetesResourceUtils";
import { TimeRangeZoomScope } from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import EmbeddedMetricCardGroup, {
  EmbeddedMetricCardGroupEmptyStateProps,
} from "../../../Components/Metrics/EmbeddedMetricCardGroup";
import KubernetesMetricsSetupEmptyState from "../../../Components/Kubernetes/KubernetesMetricsSetupEmptyState";
import { KubernetesMetricsSource } from "../Utils/KubernetesMetricsSetup";
import { chartWordsInReadersLanguage } from "../../../Components/Metrics/Utils/ChartWordsInReadersLanguage";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import {
  ClusterMetricRead,
  getClusterMetricRead,
} from "../Utils/KubernetesClusterMetricRead";

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Query builder helper
 * ──────────────────────────────────────────────────────────────────────────────
 */

interface MetricQuerySpec {
  variable: string;
  title: string;
  description: string;
  legend: string;
  legendUnit: string;
  metricName: string;
  aggregation: AggregationType;
  // Datapoint filters of the chart's own, beside the cluster's.
  attributes?: Record<string, unknown> | undefined;
  yAxisFormatter?: (value: number) => string;
}

function buildQuery(
  spec: MetricQuerySpec,
  clusterIdentifier: string,
): MetricQueryConfigData {
  const read: ClusterMetricRead = getClusterMetricRead({
    metricName: spec.metricName,
    aggregation: spec.aggregation,
    legend: spec.legend,
  });

  return {
    metricAliasData: {
      metricVariable: spec.variable,
      title: spec.title,
      description: spec.description,
      legend: spec.legend,
      legendUnit: spec.legendUnit,
    },
    metricQueryData: {
      filterData: {
        metricName: read.metricName,
        attributes: {
          "resource.k8s.cluster.name": clusterIdentifier,
          ...(spec.attributes || {}),
        },
        aggegationType: read.aggregation,
        aggregateBy: {},
      },
      // What the chart draws, by the kind of metric it reads (#12713).
      ...read.grouping,
    },
    ...read.drawing,
    yAxisValueFormatter: spec.yAxisFormatter,
  };
}

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Section title helper — icon + text card heading
 * ──────────────────────────────────────────────────────────────────────────────
 */

function getSectionTitle(icon: IconProp, title: string): ReactElement {
  return (
    <div className="flex items-center gap-2">
      <Icon icon={icon} className="h-5 w-5 text-gray-500" />
      <span>{title}</span>
    </div>
  );
}

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Istio metric specs
 * ──────────────────────────────────────────────────────────────────────────────
 */

function getIstioTrafficQueries(cluster: string): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "istio_requests_total",
        title: "Request Rate",
        description:
          "Total request throughput across all Envoy sidecars in the mesh.",
        legend: "Requests",
        legendUnit: "req/s",
        metricName: "istio_requests_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "istio_request_duration",
        title: "Request Duration",
        description:
          "Average request latency through the mesh. High values indicate service or network slowness.",
        legend: "Duration",
        legendUnit: "ms",
        metricName: "istio_request_duration_milliseconds_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "istio_request_bytes",
        title: "Request Size",
        description: "Size of HTTP request bodies flowing through the mesh.",
        legend: "Size",
        legendUnit: "",
        metricName: "istio_request_bytes_sum",
        aggregation: AggregationType.Sum,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "istio_response_bytes",
        title: "Response Size",
        description: "Size of HTTP response bodies flowing through the mesh.",
        legend: "Size",
        legendUnit: "",
        metricName: "istio_response_bytes_sum",
        aggregation: AggregationType.Sum,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "istio_tcp_sent_bytes",
        title: "TCP Bytes Sent",
        description:
          "Total bytes sent over TCP connections in the mesh. Includes all L4 traffic.",
        legend: "Sent",
        legendUnit: "",
        metricName: "istio_tcp_sent_bytes_total",
        aggregation: AggregationType.Sum,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "istio_tcp_received_bytes",
        title: "TCP Bytes Received",
        description: "Total bytes received over TCP connections in the mesh.",
        legend: "Received",
        legendUnit: "",
        metricName: "istio_tcp_received_bytes_total",
        aggregation: AggregationType.Sum,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "istio_tcp_connections_opened",
        title: "TCP Connections Opened",
        description:
          "Number of new TCP connections opened. Spikes may indicate connection churn.",
        legend: "Opened",
        legendUnit: "",
        metricName: "istio_tcp_connections_opened_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "istio_tcp_connections_closed",
        title: "TCP Connections Closed",
        description:
          "Number of TCP connections closed. Compare with opened to detect leaks.",
        legend: "Closed",
        legendUnit: "",
        metricName: "istio_tcp_connections_closed_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
  ];
}

function getIstioPilotQueries(cluster: string): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "pilot_xds_pushes",
        title: "xDS Config Pushes",
        description:
          "Number of xDS configuration pushes to Envoy sidecars. High rates mean frequent config changes.",
        legend: "Pushes",
        legendUnit: "",
        metricName: "pilot_xds_pushes",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "pilot_xds_push_errors",
        title: "xDS Push Errors",
        description:
          "Configuration push failures to sidecars. Non-zero values indicate connectivity or config issues.",
        legend: "Errors",
        legendUnit: "",
        metricName: "pilot_total_xds_internal_errors",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "pilot_proxy_convergence",
        title: "Proxy Convergence Time",
        description:
          "Time for configuration changes to propagate to all Envoy proxies.",
        legend: "Duration",
        legendUnit: "seconds",
        metricName: "pilot_proxy_convergence_time_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "pilot_xds_connected",
        title: "Connected Proxies",
        description:
          "Number of Envoy proxies currently connected to Pilot (istiod).",
        legend: "Proxies",
        legendUnit: "",
        metricName: "pilot_xds",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "pilot_conflict_inbound",
        title: "Inbound Listener Conflicts",
        description:
          "Number of inbound listener conflicts. Indicates overlapping port configurations.",
        legend: "Conflicts",
        legendUnit: "",
        metricName: "pilot_conflict_inbound_listener",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "pilot_conflict_outbound",
        title: "Outbound Listener Conflicts",
        description: "Number of outbound listener conflicts between services.",
        legend: "Conflicts",
        legendUnit: "",
        metricName: "pilot_conflict_outbound_listener_tcp_over_current_tcp",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
  ];
}

function getEnvoyQueries(cluster: string): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "envoy_cluster_upstream_cx_total",
        title: "Upstream Connections",
        description:
          "Total upstream connections initiated by Envoy proxies to backend services.",
        legend: "Connections",
        legendUnit: "",
        metricName: "envoy_cluster_upstream_cx_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "envoy_cluster_upstream_cx_active",
        title: "Active Upstream Connections",
        description:
          "Currently active upstream connections. Shows real-time connection pool utilization.",
        legend: "Active",
        legendUnit: "",
        metricName: "envoy_cluster_upstream_cx_active",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "envoy_cluster_upstream_rq_timeout",
        title: "Upstream Request Timeouts",
        description:
          "Requests that timed out waiting for an upstream response. Indicates slow or unresponsive services.",
        legend: "Timeouts",
        legendUnit: "",
        metricName: "envoy_cluster_upstream_rq_timeout",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "envoy_cluster_upstream_rq_retry",
        title: "Upstream Retries",
        description:
          "Number of request retries to upstream services. High retries indicate flaky backends.",
        legend: "Retries",
        legendUnit: "",
        metricName: "envoy_cluster_upstream_rq_retry",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "envoy_cluster_upstream_cx_connect_fail",
        title: "Connection Failures",
        description:
          "Failed upstream connection attempts. Indicates network or service availability issues.",
        legend: "Failures",
        legendUnit: "",
        metricName: "envoy_cluster_upstream_cx_connect_fail",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
  ];
}

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Linkerd metric specs
 * ──────────────────────────────────────────────────────────────────────────────
 */

function getLinkerdTrafficQueries(
  cluster: string,
): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "linkerd_request_total",
        title: "Request Rate",
        description:
          "Total request throughput across all Linkerd proxy sidecars.",
        legend: "Requests",
        legendUnit: "req/s",
        metricName: "request_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "linkerd_response_latency",
        title: "Response Latency",
        description:
          "End-to-end response latency measured at the Linkerd proxy.",
        legend: "Latency",
        legendUnit: "ms",
        metricName: "response_latency_ms_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "linkerd_tcp_open_connections",
        title: "Open TCP Connections",
        description:
          "Number of currently open TCP connections managed by Linkerd proxies.",
        legend: "Connections",
        legendUnit: "",
        metricName: "tcp_open_connections",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "linkerd_tcp_read_bytes",
        title: "TCP Read Bytes",
        description:
          "Total bytes read from TCP connections by Linkerd proxies.",
        legend: "Read",
        legendUnit: "",
        metricName: "tcp_read_bytes_total",
        aggregation: AggregationType.Sum,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "linkerd_tcp_write_bytes",
        title: "TCP Write Bytes",
        description:
          "Total bytes written to TCP connections by Linkerd proxies.",
        legend: "Written",
        legendUnit: "",
        metricName: "tcp_write_bytes_total",
        aggregation: AggregationType.Sum,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "linkerd_tcp_open_total",
        title: "TCP Connections Opened",
        description:
          "Total TCP connections opened over time by Linkerd proxies.",
        legend: "Opened",
        legendUnit: "",
        metricName: "tcp_open_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "linkerd_tcp_close_total",
        title: "TCP Connections Closed",
        description:
          "Total TCP connections closed. Compare with opened to detect leaks.",
        legend: "Closed",
        legendUnit: "",
        metricName: "tcp_close_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
  ];
}

function getLinkerdControlPlaneQueries(
  cluster: string,
): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "linkerd_identity_certs_issued",
        title: "mTLS Certificates Issued",
        description:
          "Number of mTLS identity certificates issued by the Linkerd identity service.",
        legend: "Certificates",
        legendUnit: "",
        metricName: "identity_cert_rotation_count",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "linkerd_destination_gets",
        title: "Destination Lookups",
        description:
          "Service discovery lookups to the destination controller. Shows mesh routing activity.",
        legend: "Lookups",
        legendUnit: "",
        metricName: "destination_get_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "linkerd_proxy_injector",
        title: "Proxy Injections",
        description:
          "Number of proxy sidecar injections performed by the webhook.",
        legend: "Injections",
        legendUnit: "",
        metricName: "proxy_injector_injection_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
  ];
}

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Cilium metric specs
 * ──────────────────────────────────────────────────────────────────────────────
 */

function getCiliumDataPlaneQueries(
  cluster: string,
): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "cilium_forward_count",
        title: "Forwarded Packets",
        description:
          "Total packets forwarded by Cilium datapath (eBPF). Core throughput indicator.",
        legend: "Forwarded",
        legendUnit: "pkt/s",
        metricName: "cilium_forward_count_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "cilium_forward_bytes",
        title: "Forwarded Bytes",
        description: "Total bytes forwarded through the Cilium datapath.",
        legend: "Bytes",
        legendUnit: "",
        metricName: "cilium_forward_bytes_total",
        aggregation: AggregationType.Sum,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "cilium_drop_count",
        title: "Dropped Packets",
        description:
          "Packets dropped by Cilium, by reason (policy denied, invalid, etc.). Non-zero needs attention.",
        legend: "Dropped",
        legendUnit: "",
        metricName: "cilium_drop_count_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "cilium_drop_bytes",
        title: "Dropped Bytes",
        description: "Total bytes dropped by Cilium datapath.",
        legend: "Bytes",
        legendUnit: "",
        metricName: "cilium_drop_bytes_total",
        aggregation: AggregationType.Sum,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "cilium_policy_verdict",
        title: "Policy Verdicts",
        description:
          "Network policy enforcement decisions (forwarded, denied, dropped).",
        legend: "Verdicts",
        legendUnit: "",
        metricName: "cilium_policy_l4_filter_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "cilium_endpoint_count",
        title: "Managed Endpoints",
        description:
          "Number of endpoints (pods) managed by Cilium on each node.",
        legend: "Endpoints",
        legendUnit: "",
        metricName: "cilium_endpoint_count",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "cilium_endpoint_regenerations",
        title: "Endpoint Regenerations",
        description:
          "BPF program regenerations for endpoints. Triggered by policy or identity changes.",
        legend: "Regenerations",
        legendUnit: "",
        metricName: "cilium_endpoint_regenerations_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "cilium_endpoint_regeneration_time",
        title: "Regeneration Duration",
        description:
          "Time to regenerate BPF programs. High values impact pod readiness.",
        legend: "Duration",
        legendUnit: "seconds",
        metricName: "cilium_endpoint_regeneration_time_stats_seconds_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
  ];
}

function getCiliumControlPlaneQueries(
  cluster: string,
): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "cilium_identity_count",
        title: "Security Identities",
        description:
          "Number of unique security identities allocated. Each identity represents a set of labels.",
        legend: "Identities",
        legendUnit: "",
        metricName: "cilium_identity_count",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "cilium_policy_count",
        title: "Policy Rules",
        description:
          "Number of network policy rules loaded into the BPF datapath.",
        legend: "Rules",
        legendUnit: "",
        metricName: "cilium_policy_count",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "cilium_policy_import_errors",
        title: "Policy Import Errors",
        description:
          "Errors importing network policies. Non-zero values indicate misconfigured policies.",
        legend: "Errors",
        legendUnit: "",
        metricName: "cilium_policy_import_errors_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "cilium_bpf_map_ops",
        title: "BPF Map Operations",
        description:
          "eBPF map operations (lookup, update, delete). Shows datapath activity.",
        legend: "Operations",
        legendUnit: "",
        metricName: "cilium_bpf_map_ops_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "cilium_ipam_available",
        title: "Available IPs (IPAM)",
        description:
          "Number of available IP addresses in the IPAM pool. Low values may prevent pod scheduling.",
        legend: "Available",
        legendUnit: "",
        metricName: "cilium_ip_addresses",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "cilium_errors_warnings",
        title: "Agent Errors",
        description:
          "Cilium agent errors and warnings. Monitors overall agent health.",
        legend: "Errors",
        legendUnit: "",
        metricName: "cilium_errors_warnings_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
  ];
}

function getCiliumHubbleQueries(cluster: string): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "hubble_flows_processed",
        title: "Flows Processed",
        description:
          "Total network flows observed and processed by Hubble. Core observability throughput.",
        legend: "Flows",
        legendUnit: "flow/s",
        metricName: "hubble_flows_processed_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "hubble_tcp_flags",
        title: "TCP Flags",
        description:
          "TCP flag distribution (SYN, FIN, RST). Useful for detecting connection issues.",
        legend: "Flags",
        legendUnit: "",
        metricName: "hubble_tcp_flags_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "hubble_dns_queries",
        title: "DNS Queries Observed",
        description:
          "DNS queries observed by Hubble. Provides L7 visibility into DNS traffic.",
        legend: "Queries",
        legendUnit: "",
        metricName: "hubble_dns_queries_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "hubble_dns_responses",
        title: "DNS Responses Observed",
        description: "DNS responses observed by Hubble, by response code.",
        legend: "Responses",
        legendUnit: "",
        metricName: "hubble_dns_responses_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "hubble_drop_total",
        title: "Dropped Flows",
        description:
          "Flows dropped as observed by Hubble. Correlates with Cilium drop reasons.",
        legend: "Dropped",
        legendUnit: "",
        metricName: "hubble_drop_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
  ];
}

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Tabs: one per mesh, each a few cards of charts
 * ──────────────────────────────────────────────────────────────────────────────
 */

interface ServiceMeshCard {
  icon: IconProp;
  title: string;
  description: string;
  getQueries: (cluster: string) => Array<MetricQueryConfigData>;
  /*
   * Metrics the agent does not collect even with the mesh's scrape on (it
   * reads the sidecars, not the control plane). The card explains that in
   * place of its charts when they are empty, next to cards that have data.
   */
  notCollected?: KubernetesMetricsSource | undefined;
}

interface ServiceMeshTab {
  name: string;
  // Which kubernetes-agent values collect this mesh's metrics, if any.
  source: KubernetesMetricsSource;
  cards: Array<ServiceMeshCard>;
}

const SERVICE_MESH_TABS: Array<ServiceMeshTab> = [
  {
    name: "Cilium",
    source: KubernetesMetricsSource.Cilium,
    cards: [
      {
        icon: IconProp.ArrowCircleRight,
        title: "Data Plane — eBPF",
        description:
          "Packet forwarding, drops, and policy enforcement at the eBPF datapath layer. Covers throughput, endpoint management, and BPF program regeneration.",
        getQueries: getCiliumDataPlaneQueries,
      },
      {
        icon: IconProp.Settings,
        title: "Control Plane — Agent",
        description:
          "Cilium agent managing security identities, network policies, BPF maps, and IPAM. Monitors policy health, identity allocation, and agent errors.",
        getQueries: getCiliumControlPlaneQueries,
      },
      {
        icon: IconProp.Eye,
        title: "Hubble — Observability",
        description:
          "Hubble network flow observability layer. Tracks flow processing throughput, DNS visibility, TCP connection flags, and dropped flows.",
        getQueries: getCiliumHubbleQueries,
      },
    ],
  },
  {
    name: "Istio",
    source: KubernetesMetricsSource.Istio,
    cards: [
      {
        icon: IconProp.ArrowCircleRight,
        title: "Data Plane — Traffic",
        description:
          "HTTP and TCP traffic flowing through Envoy sidecar proxies. Covers request throughput, latency, payload sizes, and connection lifecycle.",
        getQueries: getIstioTrafficQueries,
      },
      {
        icon: IconProp.Settings,
        title: "Control Plane — Pilot (istiod)",
        description:
          "Istio Pilot manages xDS configuration distribution to all Envoy proxies. Monitors push throughput, errors, convergence time, and listener conflicts.",
        getQueries: getIstioPilotQueries,
        notCollected: KubernetesMetricsSource.Istiod,
      },
      {
        icon: IconProp.Globe,
        title: "Envoy Proxy",
        description:
          "Low-level Envoy sidecar proxy metrics. Tracks upstream connection pools, request timeouts, retries, and connection failures.",
        getQueries: getEnvoyQueries,
      },
    ],
  },
  {
    name: "Linkerd",
    source: KubernetesMetricsSource.Linkerd,
    cards: [
      {
        icon: IconProp.ArrowCircleRight,
        title: "Data Plane — Traffic",
        description:
          "Request throughput, response latency, and TCP connection metrics from Linkerd proxy sidecars.",
        getQueries: getLinkerdTrafficQueries,
      },
      {
        icon: IconProp.Settings,
        title: "Control Plane",
        description:
          "Linkerd control plane components: identity (mTLS certificate issuance), destination (service discovery), and proxy injector (sidecar injection).",
        getQueries: getLinkerdControlPlaneQueries,
        notCollected: KubernetesMetricsSource.LinkerdControlPlane,
      },
    ],
  },
];

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Main component
 * ──────────────────────────────────────────────────────────────────────────────
 */

const KubernetesClusterServiceMesh: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);

  const [cluster, setCluster] = useState<KubernetesCluster | null>(null);
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");

  const [timeRange, setTimeRange] = useState<RangeStartAndEndDateTime>({
    range: TimeRange.PAST_ONE_HOUR,
  });

  const [startAndEndDate, setStartAndEndDate] = useState<InBetween<Date>>(
    RangeStartAndEndDateTimeUtil.getStartAndEndDate({
      range: TimeRange.PAST_ONE_HOUR,
    }),
  );

  const handleTimeRangeChange: (
    newTimeRange: RangeStartAndEndDateTime,
  ) => void = useCallback((newTimeRange: RangeStartAndEndDateTime): void => {
    setTimeRange(newTimeRange);
    setStartAndEndDate(
      RangeStartAndEndDateTimeUtil.getStartAndEndDate(newTimeRange),
    );
  }, []);

  const fetchCluster: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    try {
      const item: KubernetesCluster | null = await ModelAPI.getItem({
        modelType: KubernetesCluster,
        id: modelId,
        select: {
          clusterIdentifier: true,
        },
      });
      setCluster(item);
    } catch (err) {
      setError(API.getFriendlyMessage(err));
    }
    setIsLoading(false);
  };

  useEffect(() => {
    fetchCluster().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!cluster) {
    return <ErrorMessage message="Cluster not found." />;
  }

  const clusterIdentifier: string = cluster.clusterIdentifier || "";

  /*
   * Checking again resolves the page's range afresh, so "Past 1 hour" takes
   * in the minutes since the agent was upgraded.
   */
  const resolveTimeRangeAgain: () => void = (): void => {
    handleTimeRangeChange(timeRange);
  };

  /*
   * The card a group draws in place of its empty charts: the cards' own
   * heading and the page's range, with the setup hint for `source` in its
   * body. Its header Refresh already resolves the range again, so it only
   * asks the group to reload past the cache; Check again does both.
   */
  const renderSetupHint: (args: {
    title: ReactElement;
    description?: string | undefined;
    source: KubernetesMetricsSource;
    group: EmbeddedMetricCardGroupEmptyStateProps;
  }) => ReactElement = (args: {
    title: ReactElement;
    description?: string | undefined;
    source: KubernetesMetricsSource;
    group: EmbeddedMetricCardGroupEmptyStateProps;
  }): ReactElement => {
    return (
      <EmbeddedMetricCard
        title={args.title}
        description={args.description}
        timeRange={timeRange}
        onTimeRangeChange={handleTimeRangeChange}
        startAndEndDate={startAndEndDate}
        onRefresh={args.group.checkAgain}
      >
        <KubernetesMetricsSetupEmptyState
          source={args.source}
          clusterName={clusterIdentifier}
          isChecking={args.group.isChecking}
          onCheckAgain={() => {
            resolveTimeRangeAgain();
            args.group.checkAgain();
          }}
        />
      </EmbeddedMetricCard>
    );
  };

  /*
   * A mesh's tab says how its metrics are collected only once every one of
   * its cards has loaded and found nothing (EmbeddedMetricCardGroup): once,
   * in place of the cards, never above charts that have data. Keyed by tab,
   * so a tab never shows the state of the tab before it.
   */
  const tabs: Array<Tab> = SERVICE_MESH_TABS.map((tab: ServiceMeshTab): Tab => {
    return {
      name: tab.name,
      children: (
        <EmbeddedMetricCardGroup
          key={tab.name}
          dataTestId={`service-mesh-${tab.source}`}
          renderEmptyState={(
            group: EmbeddedMetricCardGroupEmptyStateProps,
          ): ReactElement => {
            return renderSetupHint({
              title: getSectionTitle(IconProp.FlowDiagram, tab.name),
              source: tab.source,
              group: group,
            });
          }}
        >
          {tab.cards.map((card: ServiceMeshCard): ReactElement => {
            const metricCard: ReactElement = (
              <EmbeddedMetricCard
                key={card.title}
                title={getSectionTitle(card.icon, card.title)}
                description={card.description}
                queryConfigs={chartWordsInReadersLanguage(
                  card.getQueries(clusterIdentifier),
                  translator,
                )}
                timeRange={timeRange}
                onTimeRangeChange={handleTimeRangeChange}
                startAndEndDate={startAndEndDate}
              />
            );

            const notCollected: KubernetesMetricsSource | undefined =
              card.notCollected;

            if (!notCollected) {
              return metricCard;
            }

            /*
             * A group of its own inside the tab's: it explains this card
             * while the tab's other cards have data, and counts as one of
             * the tab's cards otherwise.
             */
            return (
              <EmbeddedMetricCardGroup
                key={card.title}
                dataTestId={`service-mesh-${notCollected}`}
                renderEmptyState={(
                  group: EmbeddedMetricCardGroupEmptyStateProps,
                ): ReactElement => {
                  return renderSetupHint({
                    title: getSectionTitle(card.icon, card.title),
                    description: card.description,
                    source: notCollected,
                    group: group,
                  });
                }}
              >
                {metricCard}
              </EmbeddedMetricCardGroup>
            );
          })}
        </EmbeddedMetricCardGroup>
      ),
    };
  });

  /*
   * Issue #4105: every card reads the page's range, so a drag on any chart
   * narrows every card - on every tab, since the range lives here and
   * outlives a tab switch - and a double-click on any of them (or Reset
   * zoom beside any card's picker) puts the range back.
   */
  return (
    <TimeRangeZoomScope
      timeRange={timeRange}
      onTimeRangeChange={handleTimeRangeChange}
    >
      {/* Tabbed content: Cilium | Istio | Linkerd */}
      <Tabs label="Service Mesh" tabs={tabs} onTabChange={() => {}} />
    </TimeRangeZoomScope>
  );
};

export default KubernetesClusterServiceMesh;
