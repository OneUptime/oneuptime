import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import EmbeddedMetricCard from "../../../Components/Metrics/EmbeddedMetricCard";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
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
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import KubernetesResourceUtils from "../Utils/KubernetesResourceUtils";
import { chartWordsInReadersLanguage } from "../../../Components/Metrics/Utils/ChartWordsInReadersLanguage";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import { TimeRangeZoomScope } from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import EmbeddedMetricCardGroup, {
  EmbeddedMetricCardGroupEmptyStateProps,
} from "../../../Components/Metrics/EmbeddedMetricCardGroup";
import KubernetesMetricsSetupEmptyState from "../../../Components/Kubernetes/KubernetesMetricsSetupEmptyState";
import { KubernetesMetricsSource } from "../Utils/KubernetesMetricsSetup";
import {
  ClusterMetricRead,
  getClusterMetricRead,
} from "../Utils/KubernetesClusterMetricRead";
import Includes from "Common/Types/BaseDatabase/Includes";

// The status codes of the API server's 5xx answers (`code` on apiserver_request_total).
const API_SERVER_5XX_CODES: Array<string> = ["500", "501", "502", "503", "504"];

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

function getSectionTitle(
  icon: IconProp,
  title: string,
  translator: Translator,
): ReactElement {
  /*
   * A card translates a title it is handed as words, not one inside an
   * element: the words are looked up here.
   */
  return (
    <div className="flex items-center gap-2">
      <Icon icon={icon} className="h-5 w-5 text-gray-500" />
      <span>{translator.translateText(title) || title}</span>
    </div>
  );
}

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Metric specs: etcd
 * ──────────────────────────────────────────────────────────────────────────────
 */

function getEtcdQueries(cluster: string): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "etcd_db_size",
        title: "Database Size",
        description: "Total size of the etcd MVCC database on disk.",
        legend: "DB Size",
        legendUnit: "",
        metricName: "etcd_mvcc_db_total_size_in_bytes",
        aggregation: AggregationType.Avg,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "etcd_db_size_in_use",
        title: "Database Size In Use",
        description:
          "Actual used size of the etcd database (after compaction).",
        legend: "In Use",
        legendUnit: "",
        metricName: "etcd_mvcc_db_total_size_in_use_in_bytes",
        aggregation: AggregationType.Avg,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "etcd_keys_total",
        title: "Total Keys",
        description: "Total number of keys stored in etcd.",
        legend: "Keys",
        legendUnit: "",
        metricName: "etcd_debugging_mvcc_keys_total",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "etcd_leader_changes",
        title: "Leader Changes",
        description:
          "Number of leader changes seen. Frequent changes indicate instability.",
        legend: "Changes",
        legendUnit: "",
        metricName: "etcd_server_leader_changes_seen_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "etcd_proposals_failed",
        title: "Failed Proposals",
        description: "Total number of failed raft proposals.",
        legend: "Failed",
        legendUnit: "",
        metricName: "etcd_server_proposals_failed_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "etcd_disk_wal_fsync",
        title: "WAL Fsync Duration",
        description:
          "Latency of WAL fsync operations. High values cause slow commits.",
        legend: "Duration",
        legendUnit: "seconds",
        metricName: "etcd_disk_wal_fsync_duration_seconds_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "etcd_disk_backend_commit",
        title: "Backend Commit Duration",
        description: "Latency of backend commit operations.",
        legend: "Duration",
        legendUnit: "seconds",
        metricName: "etcd_disk_backend_commit_duration_seconds_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "etcd_network_peer_sent",
        title: "Network Peer Sent Bytes",
        description: "Total bytes sent to peers. Shows replication traffic.",
        legend: "Sent",
        legendUnit: "",
        metricName: "etcd_network_peer_sent_bytes_total",
        aggregation: AggregationType.Sum,
        yAxisFormatter: KubernetesResourceUtils.formatBytesForChart,
      },
      cluster,
    ),
  ];
}

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Metric specs: API Server
 * ──────────────────────────────────────────────────────────────────────────────
 */

function getApiServerQueries(cluster: string): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "apiserver_requests",
        title: "Request Rate",
        description: "Total API server requests.",
        legend: "Requests",
        legendUnit: "req/s",
        metricName: "apiserver_request_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "apiserver_latency",
        title: "Request Latency",
        description: "Average API server request duration.",
        legend: "Latency",
        legendUnit: "seconds",
        metricName: "apiserver_request_duration_seconds_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "apiserver_errors",
        title: "Request Errors (5xx)",
        description:
          "API server 5xx error count. Non-zero values need investigation.",
        legend: "Errors",
        legendUnit: "",
        metricName: "apiserver_request_total",
        aggregation: AggregationType.Sum,
        // Its 5xx answers only: unfiltered, it drew every request (#12713).
        attributes: { code: new Includes(API_SERVER_5XX_CODES) },
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "apiserver_inflight_requests",
        title: "In-Flight Requests",
        description:
          "Current number of in-flight requests being processed. High counts indicate API server saturation.",
        legend: "Requests",
        legendUnit: "",
        metricName: "apiserver_current_inflight_requests",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "apiserver_audit_events",
        title: "Audit Events",
        description:
          "Number of audit events processed. Monitors audit pipeline throughput.",
        legend: "Events",
        legendUnit: "",
        metricName: "apiserver_audit_event_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "apiserver_tls_handshake_errors",
        title: "TLS Handshake Errors",
        description:
          "Number of TLS handshake errors. Indicates certificate or connectivity issues.",
        legend: "Errors",
        legendUnit: "",
        metricName: "apiserver_tls_handshake_errors_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
  ];
}

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Metric specs: Scheduler
 * ──────────────────────────────────────────────────────────────────────────────
 */

function getSchedulerQueries(cluster: string): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "scheduler_pending",
        title: "Pending Pods",
        description:
          "Number of pods waiting to be scheduled. Sustained values indicate scheduling pressure.",
        legend: "Pending Pods",
        legendUnit: "",
        metricName: "scheduler_pending_pods",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "scheduler_latency",
        title: "Scheduling Latency",
        description:
          "End-to-end scheduling duration from pod creation to binding.",
        legend: "Latency",
        legendUnit: "seconds",
        metricName: "scheduler_e2e_scheduling_duration_seconds_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "scheduler_attempts",
        title: "Scheduling Attempts",
        description:
          "Number of scheduling attempts by result (scheduled, unschedulable, error).",
        legend: "Attempts",
        legendUnit: "",
        metricName: "scheduler_schedule_attempts_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "scheduler_preemptions",
        title: "Preemption Attempts",
        description:
          "Number of preemption attempts to free resources for higher-priority pods.",
        legend: "Preemptions",
        legendUnit: "",
        metricName: "scheduler_preemption_attempts_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "scheduler_queue_duration",
        title: "Queue Wait Duration",
        description:
          "Time pods spend in the scheduling queue before being scheduled.",
        legend: "Duration",
        legendUnit: "seconds",
        metricName: "scheduler_scheduling_attempt_duration_seconds_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
  ];
}

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Metric specs: Controller Manager
 * ──────────────────────────────────────────────────────────────────────────────
 */

function getControllerManagerQueries(
  cluster: string,
): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "controller_queue_depth",
        title: "Work Queue Depth",
        description:
          "Current depth of controller work queues. High values mean controllers are falling behind.",
        legend: "Queue Depth",
        legendUnit: "",
        metricName: "workqueue_depth",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "controller_queue_latency",
        title: "Queue Latency",
        description:
          "Time items spend waiting in the work queue before processing.",
        legend: "Latency",
        legendUnit: "seconds",
        metricName: "workqueue_queue_duration_seconds_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "controller_work_duration",
        title: "Work Duration",
        description: "Time spent processing a single work queue item.",
        legend: "Duration",
        legendUnit: "seconds",
        metricName: "workqueue_work_duration_seconds_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "controller_retries",
        title: "Retries",
        description:
          "Number of work queue item retries. Frequent retries indicate reconciliation failures.",
        legend: "Retries",
        legendUnit: "",
        metricName: "workqueue_retries_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "controller_adds",
        title: "Queue Additions",
        description: "Rate of items being added to work queues.",
        legend: "Adds",
        legendUnit: "",
        metricName: "workqueue_adds_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
  ];
}

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Metric specs: CoreDNS
 * ──────────────────────────────────────────────────────────────────────────────
 */

function getCoreDnsQueries(cluster: string): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "coredns_requests",
        title: "DNS Requests",
        description: "Total DNS queries received by CoreDNS.",
        legend: "Requests",
        legendUnit: "req/s",
        metricName: "coredns_dns_requests_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "coredns_responses",
        title: "DNS Responses",
        description:
          "Total DNS responses sent, broken down by response code (NOERROR, NXDOMAIN, SERVFAIL, etc.).",
        legend: "Responses",
        legendUnit: "resp/s",
        metricName: "coredns_dns_responses_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "coredns_request_duration",
        title: "Request Duration",
        description:
          "DNS request processing time. High latency affects all service-to-service communication.",
        legend: "Duration",
        legendUnit: "seconds",
        metricName: "coredns_dns_request_duration_seconds_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "coredns_cache_hits",
        title: "Cache Hits",
        description:
          "DNS cache hit count. Higher is better — reduces upstream lookups.",
        legend: "Hits",
        legendUnit: "",
        metricName: "coredns_cache_hits_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "coredns_cache_misses",
        title: "Cache Misses",
        description:
          "DNS cache miss count. High misses cause more upstream queries and higher latency.",
        legend: "Misses",
        legendUnit: "",
        metricName: "coredns_cache_misses_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "coredns_cache_size",
        title: "Cache Size",
        description: "Current number of entries in the DNS cache.",
        legend: "Entries",
        legendUnit: "",
        metricName: "coredns_cache_entries",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "coredns_panics",
        title: "Panics",
        description:
          "Number of CoreDNS panics. Any non-zero value is a critical issue.",
        legend: "Panics",
        legendUnit: "",
        metricName: "coredns_panics_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "coredns_forward_requests",
        title: "Forward Requests",
        description:
          "DNS queries forwarded to upstream resolvers (external DNS).",
        legend: "Forwarded",
        legendUnit: "",
        metricName: "coredns_forward_requests_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "coredns_forward_errors",
        title: "Forward Errors",
        description:
          "Errors when forwarding DNS queries upstream. Indicates upstream DNS problems.",
        legend: "Errors",
        legendUnit: "",
        metricName: "coredns_forward_responses_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
  ];
}

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Metric specs: kube-proxy
 * ──────────────────────────────────────────────────────────────────────────────
 */

function getKubeProxyQueries(cluster: string): Array<MetricQueryConfigData> {
  return [
    buildQuery(
      {
        variable: "kubeproxy_sync_rules_duration",
        title: "Sync Proxy Rules Duration",
        description:
          "Time taken to sync iptables/IPVS proxy rules. High latency means slow network rule updates.",
        legend: "Duration",
        legendUnit: "seconds",
        metricName: "kubeproxy_sync_proxy_rules_duration_seconds_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "kubeproxy_sync_rules_count",
        title: "Sync Proxy Rules Count",
        description: "Number of proxy rule sync operations performed.",
        legend: "Syncs",
        legendUnit: "",
        metricName: "kubeproxy_sync_proxy_rules_duration_seconds_count",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "kubeproxy_network_programming_duration",
        title: "Network Programming Duration",
        description:
          "End-to-end time from API server event to network rules being applied. Critical for service endpoint updates.",
        legend: "Duration",
        legendUnit: "seconds",
        metricName: "kubeproxy_network_programming_duration_seconds_sum",
        aggregation: AggregationType.Avg,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "kubeproxy_sync_rules_last_timestamp",
        title: "Last Sync Timestamp",
        description:
          "Timestamp of the last successful proxy rules sync. Stale values indicate kube-proxy issues.",
        legend: "Timestamp",
        legendUnit: "",
        metricName: "kubeproxy_sync_proxy_rules_last_timestamp_seconds",
        aggregation: AggregationType.Max,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "kubeproxy_service_changes",
        title: "Service Changes",
        description: "Number of service change events processed by kube-proxy.",
        legend: "Changes",
        legendUnit: "",
        metricName: "kubeproxy_sync_proxy_rules_service_changes_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
    buildQuery(
      {
        variable: "kubeproxy_endpoint_changes",
        title: "Endpoint Changes",
        description:
          "Number of endpoint change events processed. Spikes correlate with deployments or scaling.",
        legend: "Changes",
        legendUnit: "",
        metricName: "kubeproxy_sync_proxy_rules_endpoint_changes_total",
        aggregation: AggregationType.Sum,
      },
      cluster,
    ),
  ];
}

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Tabs: one card of charts per control plane component
 * ──────────────────────────────────────────────────────────────────────────────
 */

interface ControlPlaneTab {
  name: string;
  icon: IconProp;
  description: string;
  // Which kubernetes-agent values collect this tab's metrics.
  source: KubernetesMetricsSource;
  getQueries: (cluster: string) => Array<MetricQueryConfigData>;
}

const CONTROL_PLANE_TABS: Array<ControlPlaneTab> = [
  {
    name: "etcd",
    icon: IconProp.Database,
    description:
      "Distributed key-value store backing all cluster state. Monitors database size, disk I/O latency, leader stability, and replication health.",
    source: KubernetesMetricsSource.Etcd,
    getQueries: getEtcdQueries,
  },
  {
    name: "API Server",
    icon: IconProp.Globe,
    description:
      "Central management entity that validates and serves all REST operations. Tracks request throughput, latency, error rates, and connection health.",
    source: KubernetesMetricsSource.ApiServer,
    getQueries: getApiServerQueries,
  },
  {
    name: "Scheduler",
    icon: IconProp.AdjustmentHorizontal,
    description:
      "Assigns pods to nodes based on resource requirements, affinity, and constraints. Monitors scheduling throughput, queue pressure, and preemption activity.",
    source: KubernetesMetricsSource.Scheduler,
    getQueries: getSchedulerQueries,
  },
  {
    name: "Controller Manager",
    icon: IconProp.Settings,
    description:
      "Runs core control loops that reconcile cluster state. Tracks work queue depth, processing latency, retries, and throughput across all controllers.",
    source: KubernetesMetricsSource.ControllerManager,
    getQueries: getControllerManagerQueries,
  },
  {
    name: "CoreDNS",
    icon: IconProp.Globe,
    description:
      "Cluster DNS server handling all in-cluster name resolution. Monitors query throughput, latency, cache efficiency, forwarding, and errors.",
    source: KubernetesMetricsSource.CoreDns,
    getQueries: getCoreDnsQueries,
  },
  {
    name: "kube-proxy",
    icon: IconProp.Signal,
    description:
      "Network proxy on each node maintaining iptables/IPVS rules for Service routing. Monitors rule sync latency, network programming time, and change events.",
    source: KubernetesMetricsSource.KubeProxy,
    getQueries: getKubeProxyQueries,
  },
];

/*
 * ──────────────────────────────────────────────────────────────────────────────
 * Main component
 * ──────────────────────────────────────────────────────────────────────────────
 */

const KubernetesClusterControlPlane: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const modelId: ObjectID = Navigation.getLastParamAsObjectID(1);
  const translator: Translator = useTranslator();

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
          provider: true,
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
          clusterProvider={cluster.provider}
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
   * Each tab says how its metrics are collected only once its charts have
   * loaded and found nothing (EmbeddedMetricCardGroup), in place of the
   * charts and with the card's own heading and range. A cluster that sends
   * the metrics never sees it. Keyed by tab, so a tab never shows the state
   * of the tab before it.
   */
  const tabs: Array<Tab> = CONTROL_PLANE_TABS.map(
    (tab: ControlPlaneTab): Tab => {
      return {
        name: tab.name,
        children: (
          <EmbeddedMetricCardGroup
            key={tab.name}
            dataTestId={`control-plane-${tab.source}`}
            renderEmptyState={(
              group: EmbeddedMetricCardGroupEmptyStateProps,
            ): ReactElement => {
              return renderSetupHint({
                title: getSectionTitle(tab.icon, tab.name, translator),
                description: tab.description,
                source: tab.source,
                group: group,
              });
            }}
          >
            <EmbeddedMetricCard
              title={getSectionTitle(tab.icon, tab.name, translator)}
              isTitleTranslated={true}
              description={tab.description}
              queryConfigs={chartWordsInReadersLanguage(
                tab.getQueries(clusterIdentifier),
                translator,
              )}
              timeRange={timeRange}
              onTimeRangeChange={handleTimeRangeChange}
              startAndEndDate={startAndEndDate}
            />
          </EmbeddedMetricCardGroup>
        ),
      };
    },
  );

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
      <Tabs label="Control Plane" tabs={tabs} onTabChange={() => {}} />
    </TimeRangeZoomScope>
  );
};

export default KubernetesClusterControlPlane;
