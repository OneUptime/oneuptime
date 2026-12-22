import ObjectID from "../ObjectID";
import MonitorStep from "./MonitorStep";
import MonitorCriteria from "./MonitorCriteria";
import MonitorCriteriaInstance from "./MonitorCriteriaInstance";
import {
  AdditionalCriteriaFilterSpec,
  STOPPED_REPORTING_METRIC_ALIAS,
  buildHealthyCriteriaInstance,
  buildStoppedReportingCriteriaInstances,
  buildUnhealthyCriteriaInstance,
} from "./Recommendation/RecommendationCriteriaBuilder";
import FilterCondition from "../Filter/FilterCondition";
import { FilterType, EvaluateOverTimeType } from "./CriteriaFilter";
import MonitorStepKubernetesMonitor, {
  KubernetesResourceScope,
  KubernetesWorkloadKind,
} from "./MonitorStepKubernetesMonitor";
import RollingTime from "../RollingTime/RollingTime";
import MetricsAggregationType from "../Metrics/MetricsAggregationType";
import { KubernetesCostMetric } from "../Kubernetes/KubernetesCostMetrics";
import {
  KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS,
  KUBERNETES_STORAGE_USAGE_THRESHOLDS,
} from "../Kubernetes/KubernetesStorageHealth";

export type KubernetesAlertTemplateCategory =
  | "Availability"
  | "Workload"
  | "Node"
  | "ControlPlane"
  | "Storage"
  | "Scheduling"
  | "Cost";

export type KubernetesAlertTemplateSeverity = "Critical" | "Warning";

export interface KubernetesAlertTemplateArgs {
  clusterIdentifier: string;
  onlineMonitorStatusId: ObjectID;
  offlineMonitorStatusId: ObjectID;
  defaultIncidentSeverityId: ObjectID;
  defaultAlertSeverityId: ObjectID;
  monitorName: string;
}

export interface KubernetesAlertTemplate {
  id: string;
  name: string;
  /*
   * One plain sentence: when the template fires, with its threshold and
   * window, without metric names. The picker and a resource's
   * Recommendations list show it on the card; `description` (how it is
   * computed, and its caveats) is shown once a template is picked.
   */
  summary: string;
  description: string;
  category: KubernetesAlertTemplateCategory;
  severity: KubernetesAlertTemplateSeverity;
  /*
   * The kind of workload the template watches, when it watches one: its
   * metrics carry only that kind's name. The form's Workload Kind starts
   * on it, so a Workload Name is read as that kind's - a Job's name for
   * Job Failures, not a Deployment's; an HPA's for HPA Saturated at Max
   * Replicas. Unset when the template watches no one kind; the Workload
   * Kind then starts on Deployment.
   */
  workloadKind?: KubernetesWorkloadKind | undefined;
  getMonitorStep: (args: KubernetesAlertTemplateArgs) => MonitorStep;
}

export function buildKubernetesMonitorStep(args: {
  kubernetesMonitor: MonitorStepKubernetesMonitor;
  offlineCriteriaInstance: MonitorCriteriaInstance;
  onlineCriteriaInstance: MonitorCriteriaInstance;
}): MonitorStep {
  const monitorStep: MonitorStep = new MonitorStep();

  const monitorCriteria: MonitorCriteria = new MonitorCriteria();

  monitorCriteria.data = {
    monitorCriteriaInstanceArray: [
      args.offlineCriteriaInstance,
      args.onlineCriteriaInstance,
    ],
  };

  monitorStep.data = {
    id: ObjectID.generate().toString(),
    monitorDestination: undefined,
    doNotFollowRedirects: undefined,
    monitorDestinationPort: undefined,
    monitorCriteria: monitorCriteria,
    requestType: "GET" as any,
    requestHeaders: undefined,
    requestBody: undefined,
    customCode: undefined,
    screenSizeTypes: undefined,
    browserTypes: undefined,
    retryCountOnError: undefined,
    logMonitor: undefined,
    traceMonitor: undefined,
    metricMonitor: undefined,
    exceptionMonitor: undefined,
    snmpMonitor: undefined,
    dnsMonitor: undefined,
    domainMonitor: undefined,
    externalStatusPageMonitor: undefined,
    kubernetesMonitor: args.kubernetesMonitor,
  };

  return monitorStep;
}

export function buildOfflineCriteriaInstance(args: {
  offlineMonitorStatusId: ObjectID;
  incidentSeverityId: ObjectID;
  alertSeverityId: ObjectID;
  monitorName: string;
  metricAlias: string;
  filterType: FilterType;
  value: number;
  incidentTitle?: string;
  incidentDescription?: string;
  criteriaName?: string;
  criteriaDescription?: string;
  metricAggregationType?: EvaluateOverTimeType | undefined;
  /*
   * Comparisons combined with the primary one per `filterCondition`. On a
   * grouped monitor they are combined WITHIN a series
   * (MonitorCriteriaEvaluator.collectPerSeriesMatches), so `All` means
   * "this container restarted AND this same container is mostly not
   * ready".
   */
  additionalFilters?: Array<AdditionalCriteriaFilterSpec> | undefined;
  filterCondition?: FilterCondition | undefined;
}): MonitorCriteriaInstance {
  return buildUnhealthyCriteriaInstance({
    ...args,
    resourceNoun: "Kubernetes resource",
  });
}

export function buildOnlineCriteriaInstance(args: {
  onlineMonitorStatusId: ObjectID;
  metricAlias: string;
  filterType: FilterType;
  value: number;
  recoveryValue?: number | undefined;
  marginFraction?: number | undefined;
  isBinaryMetric?: boolean | undefined;
  metricAggregationType?: EvaluateOverTimeType | undefined;
  // Left on the builder default (Any): any one of them clears the alert.
  additionalFilters?: Array<AdditionalCriteriaFilterSpec> | undefined;
  filterCondition?: FilterCondition | undefined;
}): MonitorCriteriaInstance {
  return buildHealthyCriteriaInstance(args);
}

/**
 * Build a single-query monitor config.
 *
 * `groupByAttributeKeys` makes the monitor PER-SERIES: the worker splits
 * the metric by those attributes and every group is evaluated — and paged —
 * on its own, so a cluster of 200 pods raises one incident per unhealthy
 * pod rather than one incident for the whole cluster that then dedupes
 * every later pod away. Omitting it keeps the monitor whole-cluster.
 *
 * Group by an object's own name whenever the metric is genuinely
 * PER-OBJECT (per node, per pod, per deployment, ...). Leave it off for
 * cluster-scalar signals — etcd leadership, API server throttling,
 * scheduler backlog — where there is exactly one value for the cluster
 * and splitting it would invent series that do not exist.
 *
 * Pass MORE than one key when the object's identity genuinely needs
 * them, and the group-by set is what the alert can name afterwards. A
 * bare pod name is not an identity — pod names are unique only within a
 * namespace — and, more practically, an alert that says
 * "Pod: checkout-7d9f-2xk" without the namespace sends the engineer to
 * `kubectl` with a guess. The series labels are stored on the alert and
 * rendered into its title and description (SeriesLabelDisplay), so every
 * key added here is one more thing the on-call engineer does not have to
 * go and look up.
 *
 * The keys are the ClickHouse-stored attribute names, which carry the
 * `resource.` prefix for OTel resource attributes (see
 * OtelMetricsIngestService — resource attributes are stamped with
 * `prefixKeysWithString: "resource"`). So node grouping is
 * `resource.k8s.node.name`, not the bare `k8s.node.name`; the bare key
 * matches nothing and collapses the whole fleet into one mislabeled
 * series that still renders and still alerts.
 */
export function buildKubernetesMonitorConfig(args: {
  clusterIdentifier: string;
  metricName: string;
  metricAlias: string;
  resourceScope: KubernetesResourceScope;
  rollingTime: RollingTime;
  aggregationType: MetricsAggregationType;
  attributes?: Record<string, string>;
  groupByAttributeKeys?: Array<string> | undefined;
  /*
   * Native-to-display unit for this query. MetricResultUnitConverter
   * (invoked on the monitor path in MonitorTelemetryMonitor, before the
   * criteria are compared) rescales the query's values from the unit
   * OpenTelemetry reported into this one, and MetricUnitUtil puts UCUM
   * "1" — OTel's dimensionless marker for a 0-1 fraction — in the percent
   * family with `toCanonical: 100`.
   *
   * So declaring "%" on a receiver-emitted 0-1 ratio lets the criteria
   * below stay written in percent, and is a no-op if that metric ever
   * arrives already scaled as "%" (the converter short-circuits when the
   * native and display units match).
   */
  legendUnit?: string | undefined;
}): MonitorStepKubernetesMonitor {
  return {
    clusterIdentifier: args.clusterIdentifier,
    resourceScope: args.resourceScope,
    resourceFilters: {},
    metricViewConfig: {
      queryConfigs: [
        {
          metricAliasData: {
            metricVariable: args.metricAlias,
            title: args.metricAlias,
            description: args.metricAlias,
            legend: args.metricAlias,
            legendUnit: args.legendUnit,
          },
          metricQueryData: {
            filterData: {
              metricName: args.metricName,
              attributes: args.attributes || {},
              aggegationType: args.aggregationType,
              aggregateBy: {},
            },
            ...(args.groupByAttributeKeys &&
            args.groupByAttributeKeys.length > 0
              ? { groupByAttributeKeys: args.groupByAttributeKeys }
              : {}),
          },
        },
      ],
      formulaConfigs: [],
    },
    rollingTime: args.rollingTime,
  };
}

/**
 * Build a per-series ratio monitor: `(numerator / denominator) * 100`,
 * grouped by one or more OpenTelemetry attributes so one incident fires
 * per group (e.g. per node, or per namespace+pod).
 *
 * Used for saturation metrics that aren't emitted as a single ready-made
 * series — e.g. node request utilization (summed pod requests ÷ node
 * allocatable) and node usage utilization (node usage ÷ node allocatable),
 * neither of which the kubeletstats receiver exposes as a percentage.
 *
 * Aggregation (`aggregationType`, default `Sum`) — the per-series worker
 * buckets raw rows by (group, minute) and applies this aggregation to
 * EVERY row in the bucket, i.e. across both the grouped entities AND the
 * scrapes in that minute. Pick it based on the numerator:
 *
 *   - `Sum` when the numerator must be totalled across multiple series per
 *     group (e.g. summing every container's request on a node). The scrape
 *     multiple then has to cancel, so numerator and denominator must ride
 *     the SAME receiver/scrape — true for the request-utilization
 *     templates, where both metrics come from `k8s_cluster`:
 *     `(Σrequests × scrapes) / (allocatable × scrapes)`.
 *
 *   - `Avg` when the numerator is already ONE series per group (e.g.
 *     `k8s.node.cpu.usage`). Avg yields the representative per-minute value
 *     independent of scrape count, so it stays correct even when numerator
 *     and denominator come from DIFFERENT receivers on independent scrape
 *     cycles (node usage is from the kubeletstats DaemonSet; allocatable is
 *     from the `k8s_cluster` Deployment). `Sum` there would only cancel if
 *     both reported the same row count every minute — fragile across
 *     restarts / missed scrapes / minute-boundary jitter.
 *
 * The group-by keys are the ClickHouse-stored attribute names, which
 * carry the `resource.` prefix for OTel resource attributes (see
 * OtelMetricsIngestService — resource attributes are stamped with
 * `prefixKeysWithString: "resource"`). So node grouping is
 * `resource.k8s.node.name`, not the bare `k8s.node.name`.
 *
 * CHOOSING THE KEYS IS NOT FREE HERE, and the constraint is different
 * from the single-query builder. The two queries are joined by series
 * FINGERPRINT — `buildSeriesBreakdown` buckets each query's rows by the
 * hash of this exact key set — so a key that only ONE side carries
 * splits the two into fingerprints that never meet, the formula
 * evaluates against an empty operand, and the monitor silently stops
 * alerting. Not "alerts less precisely": stops. So only add a key both
 * metrics are GUARANTEED to carry, from their receivers themselves
 * rather than from best-effort enrichment:
 *
 *   - `k8s.namespace.name` is safe for pod/container/workload ratios:
 *     kubeletstats stamps it on pod metrics and the k8s_cluster receiver
 *     stamps it on container and workload metrics, both directly.
 *
 *   - `k8s.node.name` is NOT safe on a pod ratio whose denominator is a
 *     k8s_cluster metric. kubeletstats always has it (the receiver, plus
 *     the DaemonSet's `resource` processor stamping NODE_NAME); on the
 *     k8s_cluster side it can only arrive via the k8sattributes
 *     processor, which is best-effort and depends on pod association
 *     still resolving. A single-query template over a kubeletstats
 *     metric has no join to break and may group by it freely.
 */
export function buildKubernetesRatioMonitorConfig(args: {
  clusterIdentifier: string;
  numeratorMetricName: string;
  denominatorMetricName: string;
  groupByAttributeKeys: Array<string>;
  numeratorAlias: string;
  denominatorAlias: string;
  resultAlias: string;
  resultLegend: string;
  resourceScope: KubernetesResourceScope;
  rollingTime: RollingTime;
  aggregationType?: MetricsAggregationType | undefined;
  /*
   * Override the default `(numerator / denominator) * 100` when the
   * percentage the template needs is not a plain ratio of the two
   * operands. Node filesystem usage is the case this exists for: the
   * only companion series this repo ingests is
   * `k8s.node.filesystem.available`, so the denominator has to be built
   * as `usage + available` — the same way `df` computes Use%, and the
   * same way the cluster dashboard already computes node fill. Reference
   * the operand ALIASES, not the metric names.
   */
  formula?: string | undefined;
  /*
   * The formula result's display unit. Defaults to "%", which is right for
   * every ratio. A `formula` that is not a percentage — the deployment
   * replica shortfall is `desired - available`, a pod count — passes ""
   * so the alert reads "2", not "2%". Display only: the unit converter
   * rescales query results, never a formula's.
   */
  resultLegendUnit?: string | undefined;
  /*
   * An attribute both queries must match - the same on each, so the two
   * sides still join by fingerprint. PVC Almost Full reads only the volumes
   * the agent says a claim backs (k8s.volume.type persistentVolumeClaim):
   * every other volume of a pod - a configMap, a token - names no claim,
   * and would otherwise fold into one group with no claim's name.
   */
  attributes?: Record<string, string> | undefined;
}): MonitorStepKubernetesMonitor {
  const aggregationType: MetricsAggregationType =
    args.aggregationType || MetricsAggregationType.Sum;

  const buildQueryConfig: (alias: string, metricName: string) => any = (
    alias: string,
    metricName: string,
  ): any => {
    return {
      metricAliasData: {
        metricVariable: alias,
        title: alias,
        description: alias,
        legend: alias,
        legendUnit: undefined,
      },
      metricQueryData: {
        filterData: {
          metricName: metricName,
          attributes: { ...(args.attributes || {}) },
          aggegationType: aggregationType,
          aggregateBy: {},
        },
        groupByAttributeKeys: args.groupByAttributeKeys,
      },
    };
  };

  return {
    clusterIdentifier: args.clusterIdentifier,
    resourceScope: args.resourceScope,
    resourceFilters: {},
    metricViewConfig: {
      queryConfigs: [
        buildQueryConfig(args.numeratorAlias, args.numeratorMetricName),
        buildQueryConfig(args.denominatorAlias, args.denominatorMetricName),
      ],
      formulaConfigs: [
        {
          metricAliasData: {
            metricVariable: args.resultAlias,
            title: args.resultLegend,
            description: args.resultLegend,
            legend: args.resultLegend,
            legendUnit: args.resultLegendUnit ?? "%",
          },
          metricFormulaData: {
            metricFormula:
              args.formula ||
              `(${args.numeratorAlias} / ${args.denominatorAlias}) * 100`,
          },
        },
      ],
    },
    rollingTime: args.rollingTime,
  };
}

export interface KubernetesQuerySpec {
  alias: string;
  metricName: string;
  aggregationType: MetricsAggregationType;
  /*
   * What the query is called in an alert's root cause and on its chart
   * ("The sum of Container Restarts ..."). The alias when unset.
   */
  title?: string | undefined;
}

export interface KubernetesFormulaSpec {
  alias: string;
  legend: string;
  // References the query ALIASES, as in buildKubernetesRatioMonitorConfig.
  formula: string;
  // Display only, as a ratio's `resultLegendUnit`; "" for a count.
  legendUnit: string;
}

/**
 * Several queries over the SAME object, and the formulas over them that the
 * criteria compare: a count next to the gauge that qualifies it
 * (CrashLoopBackOff: the restarts the agent sends with each sample, and
 * readiness), a titled count of its own (Job Failures: the failed pods the
 * agent sends with each sample), or two derived values that must both hold
 * (an HPA at its ceiling AND above its floor).
 *
 * Every query carries the same group-by key set, which is what lines the
 * series up (see buildKubernetesRatioMonitorConfig: a key only one query
 * carries splits the fingerprints and the formula silently evaluates
 * against an empty operand), so pass only keys every metric's receiver
 * stamps itself.
 *
 * A counter's growth is NOT taken here. The monitor path has no cross-bucket
 * rate, so a Max and a Min query over a lifetime counter and a formula
 * subtracting them (buildDockerDeltaMonitorConfig) see only its growth
 * between two samples of the SAME minute: at the agent's 30-second
 * collection interval, about half of the real increments. The Kubernetes
 * templates that count restarts or failures read the increase the agent
 * sends with every sample instead (the chart's restarts-increase and
 * job-failures-increase processors), summed over the window.
 */
export function buildKubernetesMultiQueryMonitorConfig(args: {
  clusterIdentifier: string;
  queries: Array<KubernetesQuerySpec>;
  formulas: Array<KubernetesFormulaSpec>;
  groupByAttributeKeys: Array<string>;
  resourceScope: KubernetesResourceScope;
  rollingTime: RollingTime;
}): MonitorStepKubernetesMonitor {
  return {
    clusterIdentifier: args.clusterIdentifier,
    resourceScope: args.resourceScope,
    resourceFilters: {},
    metricViewConfig: {
      queryConfigs: args.queries.map((query: KubernetesQuerySpec) => {
        const title: string = query.title || query.alias;

        return {
          metricAliasData: {
            metricVariable: query.alias,
            title: title,
            description: title,
            legend: title,
            // Unset, so MetricResultUnitConverter passes the raw value through.
            legendUnit: undefined,
          },
          metricQueryData: {
            filterData: {
              metricName: query.metricName,
              attributes: {},
              aggegationType: query.aggregationType,
              aggregateBy: {},
            },
            groupByAttributeKeys: args.groupByAttributeKeys,
          },
        };
      }),
      formulaConfigs: args.formulas.map((formula: KubernetesFormulaSpec) => {
        return {
          metricAliasData: {
            metricVariable: formula.alias,
            title: formula.legend,
            description: formula.legend,
            legend: formula.legend,
            legendUnit: formula.legendUnit,
          },
          metricFormulaData: {
            metricFormula: formula.formula,
          },
        };
      }),
    },
    rollingTime: args.rollingTime,
  };
}

// --- Template Definitions ---

const clusterStoppedReportingTemplate: KubernetesAlertTemplate = {
  id: "k8s-cluster-stopped-reporting",
  name: "Cluster Stopped Reporting",
  summary: "The cluster's agent sends no data for 10 minutes.",
  // See etcdNoLeaderTemplate for why no backticks.
  description:
    "Alert when the cluster's agent sends no data for ten minutes: the agent was uninstalled or keeps crashing, its API key was revoked, it lost its route to OneUptime, or the cluster's API server stopped answering it. Reads k8s.node.condition_ready, which the agent's cluster receiver reports for every node every 30 seconds while it runs. Without this, every other template simply stops being evaluated when the data stops.",
  category: "Availability",
  severity: "Critical",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = STOPPED_REPORTING_METRIC_ALIAS;

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        /*
         * The heartbeat. The k8s_cluster receiver (the agent's Deployment,
         * configmap-deployment.yaml, collection_interval 30s) reports the
         * Ready condition of EVERY node on every scrape whatever its value
         * (True 1, False 0, Unknown -1), and a cluster always has a node,
         * so this series is never empty while the agent runs. Ungrouped
         * and counted: the whole cluster is one series, and only a window
         * with no row at all is the breach.
         */
        metricName: "k8s.node.condition_ready",
        metricAlias,
        resourceScope: KubernetesResourceScope.Cluster,
        rollingTime: RollingTime.Past10Minutes,
        aggregationType: MetricsAggregationType.Count,
      }),
      ...buildStoppedReportingCriteriaInstances({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        resourceNoun: "Kubernetes cluster",
        incidentTitle: `[K8s] Cluster Stopped Reporting - ${args.monitorName}`,
        incidentDescription: `OneUptime has received no data from this cluster's agent for ten minutes, so the cluster's other monitors have nothing to evaluate either. Check, in order: whether the agent's pods are running and what their logs say (\`kubectl get pods\` in the namespace the agent was installed in), whether its API key is still valid, and whether the cluster can reach OneUptime. The incident resolves on its own once data arrives again.`,
        criteriaName: "Cluster Stopped Reporting - No data for 10 minutes",
        criteriaDescription:
          "Triggers when the cluster's agent sends no node readiness data for the whole ten-minute window.",
      }),
    });
  },
};

/*
 * The id stays "k8s-crashloopbackoff": it is the stable key the
 * recommendation catalog and the already-created-monitor diff match on.
 *
 * It used to read the growth of k8s.container.restarts (the container
 * status' restartCount) between two samples of the same minute: a Max and
 * a Min query per minute and a formula subtracting them. At the agent's
 * 30-second interval a restart between the last sample of one minute and
 * the first of the next was never counted - about half of a crash loop,
 * so a loop restarting every few minutes could go unseen for a whole
 * window, and a single restart had even odds - and a pod recreated under
 * the same name (a StatefulSet's) read its old count against the new
 * one's 0 as that many restarts in one minute. The alerting path cannot
 * difference values across minutes (no rate or delta in AggregationType or
 * EvaluateOverTimeType, and formulas are evaluated point by point), so the
 * agent does it: its metrics/restarts-increase pipeline sends
 * k8s.container.restarts.increase with every sample, the restarts since
 * its previous sample of the same pod and container, however far back
 * that was (HelmChart/Public/kubernetes-agent/templates/
 * configmap-deployment.yaml, transform/restarts-increase). Summed per
 * minute and over the window, that is every restart in the window. The
 * k8s_cluster receiver reports every container of every pod at each
 * interval, a container waiting in its back-off included, so a crash loop
 * is sampled between its runs too.
 *
 * A cluster whose agent predates k8s.container.restarts.increase sends
 * nothing the restart query reads, so the template never fires there, and
 * the docs tell it to upgrade the agent. That is also why monitors made
 * from the old query are left as they are rather than rewritten to this
 * one: against an older agent the rewrite would stop alerting.
 */
const crashLoopBackOffTemplate: KubernetesAlertTemplate = {
  id: "k8s-crashloopbackoff",
  name: "CrashLoopBackOff Detection",
  summary:
    "A container restarts more than once within 15 minutes and is mostly not ready.",
  /*
   * No backticks in here. `template.description` is rendered as raw JSX
   * text on the recommendation card
   * (KubernetesTemplatePicker.tsx renders `{template.description}` inside a
   * <p>, not markdown), so a code span would show up as literal backticks.
   */
  description:
    "Alert when a container restarts more than once within fifteen minutes and was ready for less than half of them: the kubelet keeps restarting a container that keeps crashing, with a growing back-off, and it is not ready in between. Requiring at least two restarts prevents a single one-off restart from paging as a crash loop, while still catching loops at the kubelet's 5-minute back-off cap. Reads k8s.container.restarts.increase, the restarts since the agent's previous sample of the container, so every restart counts however far apart the samples are, and the average of k8s.container.ready. A recreated pod starts a new count and is not a restart. An older Kubernetes agent does not send the increase: upgrade the agent first. One incident per container.",
  category: "Workload",
  severity: "Critical",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "container_restarts";
    const readyAlias: string = "container_ready";

    return buildKubernetesMonitorStep({
      /*
       * NOT the restart count itself. `k8s.container.restarts` is the
       * container status' restartCount, a lifetime total for the pod: a
       * long-lived pod that crashed six times over a month opened a
       * Critical incident at once and held it until the pod was replaced,
       * while a container crash-looping right now with only its third
       * restart did not fire at all.
       *
       * A current-state signal would be better - kube-state-metrics'
       * kube_pod_container_status_waiting_reason{reason="CrashLoopBackOff"}
       * or the receiver's k8s.container.status.reason - but the agent
       * collects neither by default (kubeStateMetrics.enabled is false,
       * and the k8s_cluster receiver runs with its default metrics).
       *
       * So the template reads what the agent always sends: the restarts it
       * sends with each sample, summed over the window - a container
       * restarting now - qualified by k8s.container.ready, so a one-off
       * restart (an OOM kill, a node drain's replacement) of a container
       * that came straight back and stayed ready does not page as a crash
       * loop. A crash-looping container sits in its back-off, not ready,
       * between restarts.
       */
      kubernetesMonitor: buildKubernetesMultiQueryMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        queries: [
          {
            alias: metricAlias,
            title: "Container Restarts",
            metricName: "k8s.container.restarts.increase",
            /*
             * Sum WITHIN each container's series: the restarts in each
             * minute. A minute with no sample of the container has no row,
             * not a zero, and the increase a later sample sends still
             * counts its restarts.
             */
            aggregationType: MetricsAggregationType.Sum,
          },
          {
            alias: readyAlias,
            metricName: "k8s.container.ready",
            // The share of the minute's samples that were ready.
            aggregationType: MetricsAggregationType.Avg,
          },
        ],
        formulas: [],
        /*
         * Per container: a crash-looping container must page on its own
         * rather than dedupe behind whichever one in the cluster crashed
         * first. Both metrics come from the k8s_cluster receiver, which
         * stamps all three keys itself (the restarts pipeline takes only
         * container.id off), so the queries line up.
         *
         * Both also carry the pod's workload names, from the same
         * k8sattributes in the agent's metrics pipeline: the restarts
         * pipeline hands the increase to it once it is made. So a Workload
         * scope (a Deployment's name, say) filters both queries alike, and
         * the alert names the workload its container belongs to. An agent
         * from before that sends the increase without them, and a scoped
         * monitor reads no restart from it.
         */
        groupByAttributeKeys: [
          "resource.k8s.namespace.name",
          "resource.k8s.pod.name",
          "resource.k8s.container.name",
        ],
        resourceScope: KubernetesResourceScope.Cluster,
        /*
         * Fifteen minutes: a crash loop's back-off doubles from 10 seconds
         * to its 5-minute cap, so even a loop at the cap restarts three
         * times in the window, and every one of them is counted. A longer
         * window would hold more of them, but every query reads at most
         * 10,000 rows (LIMIT_PER_PROJECT): 15 minutes of 30-second samples
         * covers about 330 containers.
         */
        rollingTime: RollingTime.Past15Minutes,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        /*
         * More than 1 restart (at least 2) in 15 minutes: a single restart
         * (one-off OOMKill, slow startup, or a restart right before pod
         * deletion) is not a crash loop, whereas even a loop at the kubelet's
         * 5-minute back-off cap restarts 2-3 times in 15 minutes.
         */
        value: 1,
        /*
         * Sum, not the sustained AllValues default: each sample is ONE
         * MINUTE'S restarts and most minutes of a crash loop have none, so
         * "every minute breached" is unreachable. The window total is the
         * count.
         */
        metricAggregationType: EvaluateOverTimeType.Sum,
        filterCondition: FilterCondition.All,
        additionalFilters: [
          {
            /*
             * Ready for less than half the window. The same container,
             * because both filters are evaluated per series. Average also
             * checks freshness (MetricMonitorCriteria), so a deleted pod
             * whose series stopped reporting cannot fire minutes later as
             * its earlier healthy buckets age off the window.
             */
            metricAlias: readyAlias,
            filterType: FilterType.LessThan,
            value: 0.5,
            metricAggregationType: EvaluateOverTimeType.Average,
          },
        ],
        incidentTitle: `[K8s] CrashLoopBackOff Detected - ${args.monitorName}`,
        /*
         * No bare angle-bracket placeholders in here. Incident.description
         * is a Markdown column, and the subscriber path runs it through
         * Markdown.convertToPlainText, which strips a tag-shaped <pod> as
         * HTML — so outside backticks it would silently vanish from every
         * SMS. Inside a code span it is safe: `<pod>` is held back before
         * tags are stripped and reaches the SMS intact.
         *
         * This template is GROUPED (namespace + pod + container), so it does
         * NOT send the reader to the root cause for identity: a grouped
         * alert's rootCause is only the compare line
         * (MonitorCriteriaEvaluator.collectPerSeriesMatches). The identity
         * lives in the block SeriesContextEnricher appends to the
         * description.
         */
        incidentDescription: `A container restarted more than once within the last fifteen minutes and was ready for less than half of them — the signature of a CrashLoopBackOff: the kubelet keeps restarting a container that keeps crashing, waiting longer each time. The alert clears once the container stops restarting for fifteen minutes or stays ready. Common causes: a crash on startup, a missing config map or secret, an OOMKill against the container's memory limit, or a failing liveness probe. The affected namespace, pod and container are named under "Affected resource" below, with the kubectl commands to inspect them — including the previous instance's logs — under "Start here".`,
        criteriaName: "CrashLoopBackOff - Restarts in 15 min > 1, Ready < 50%",
        criteriaDescription:
          "Triggers when a container restarts more than once within the monitoring window, counted from the restarts the agent sends with each sample, and the container was ready for less than half of it.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: 1,
        /*
         * Clear once 0 restarts remain in the 15-minute window (an integer
         * threshold rather than the 10% dead band's 0.9), or once readiness
         * stays at or above 55%.
         */
        recoveryValue: 0,
        // Must match the unhealthy side: a sum of per-minute restarts.
        metricAggregationType: EvaluateOverTimeType.Sum,
        /*
         * Either clears it: no restart in the window, or a container ready
         * for most of it (with the shared dead band, 55%).
         */
        additionalFilters: [
          {
            metricAlias: readyAlias,
            filterType: FilterType.GreaterThanOrEqualTo,
            value: 0.5,
            metricAggregationType: EvaluateOverTimeType.Average,
          },
        ],
      }),
    });
  },
};

const podPendingTemplate: KubernetesAlertTemplate = {
  id: "k8s-pod-pending",
  name: "Pod Stuck in Pending",
  summary: "A pod stays in Pending for 15 minutes instead of starting.",
  description:
    "Alert when pods remain in Pending phase, indicating scheduling or resource issues.",
  category: "Scheduling",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "min_pod_phase";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        metricName: "k8s.pod.phase",
        metricAlias,
        resourceScope: KubernetesResourceScope.Cluster,
        /*
         * 15 minutes, with the sustained (AllValues) default: a pod that
         * is Pending for a few seconds while it is scheduled is normal on
         * any cluster doing deployments. "Stuck" means every per-minute
         * bucket in the window still found a pod waiting.
         */
        rollingTime: RollingTime.Past15Minutes,
        /*
         * `k8s.pod.phase` encodes the phase in the VALUE, not in a label.
         * The `k8s_cluster` receiver emits one gauge per pod per scrape,
         * numbered in the order KubernetesMetricCatalog names them:
         * 1 = Pending, 2 = Running, 3 = Succeeded, 4 = Failed,
         * 5 = Unknown. The numeric mapping comes from the receiver itself;
         * the catalog names the phases but carries no codes.
         *
         * This template used to carry
         * `attributes: { "resource.k8s.pod.phase": "Pending" }` — an
         * attribute nothing produces. The `k8s_cluster` receiver does not
         * stamp it, the agent's `k8sattributes` processor extracts only
         * name/uid/namespace/node/workload/container keys
         * (configmap-deployment.yaml), and nothing in the ingest path
         * synthesises it. The worker copies this map straight into the
         * ClickHouse predicate (MonitorTelemetryMonitor.monitorKubernetes),
         * so the query matched zero rows: the monitor never fired, never
         * resolved, and never reported that it was watching nothing.
         *
         * Pending is the LOWEST phase code, so the cluster-wide Min is
         * exactly 1 when at least one pod is Pending, and >= 2 otherwise.
         * Min also avoids the trap the previous `Sum` walked into, which
         * Common/Types/Dashboard/DashboardTemplates.ts documents: a
         * per-resource gauge re-emitted on every scrape sums to
         * (pods x scrapes). k8s-node-not-ready reads its
         * `k8s.node.condition_ready` the same way (Min per node), with a
         * `< 1` because that metric has two bad values.
         */
        aggregationType: MetricsAggregationType.Min,
        /*
         * Deliberately NOT grouped, unlike the other pod-level templates.
         *
         * This is a cluster-wide statement about scheduling capacity
         * ("somebody is stuck waiting") rather than about any one pod's
         * health — the same signal as k8s-scheduler-backlog, seen from
         * the pod side.
         *
         * Grouping it by `resource.k8s.pod.name` would fan out per pod
         * name, and pending pod names are ephemeral: a stuck rollout burns
         * a new replicaset-hash-suffixed name per attempt, so every retry
         * would open a fresh incident and resolve it again the moment the
         * name changed. That is an alert storm keyed on an identity that
         * does not persist, which is the opposite of what per-series
         * grouping is for (durable entities: nodes, deployments, jobs).
         */
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.EqualTo,
        value: 1,
        incidentTitle: `[K8s] Pods Stuck in Pending - ${args.monitorName}`,
        /*
         * Deliberately self-sufficient: it does NOT say "see the affected
         * resources below". The shared Kubernetes breakdown renderer sorts
         * affected resources by descending metric value ("worst first"),
         * which for a phase code puts Unknown(5)/Failed(4)/Succeeded(3)
         * pods above the Pending(1) one this alert is about, so the table
         * cannot be relied on to name the stuck pod until that renderer
         * learns a per-metric sort direction.
         */
        incidentDescription: `At least one pod has been in Pending phase in every sample of the last 15 minutes and cannot be scheduled. This typically indicates insufficient CPU/memory on the nodes, node affinity or taint restrictions, an unbound PersistentVolumeClaim, or an exceeded ResourceQuota. Run \`kubectl get pods --all-namespaces --field-selector=status.phase=Pending\` and \`kubectl describe\` one of them to see the scheduler's reason.`,
        criteriaName: "Pods Pending - Phase = Pending (1)",
        criteriaDescription:
          "Triggers when the lowest pod phase code in the cluster is 1 (Pending) for every sample in the monitoring window.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        /*
         * NotEqualTo rather than GreaterThan: getRecoveryThreshold gives
         * no dead band to an equality comparison, so the recovery value
         * stays exactly 1. `GreaterThan` would complement back to
         * LessThanOrEqualTo and derive a 1.1 recovery threshold — a
         * fractional edge on a metric whose values are an enum.
         */
        filterType: FilterType.NotEqualTo,
        value: 1,
      }),
    });
  },
};

const nodeNotReadyTemplate: KubernetesAlertTemplate = {
  id: "k8s-node-not-ready",
  name: "Node Not Ready",
  summary: "A node reports NotReady, or stops reporting its status.",
  description:
    "Alert when a node's Ready condition is not True: NotReady (the kubelet reports a problem) or Unknown (the kubelet stopped reporting, which is what a node that crashed, lost power or lost its network looks like). k8s.node.condition_ready is 1 for Ready, 0 for NotReady and -1 for Unknown.",
  category: "Node",
  severity: "Critical",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "node_ready";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        metricName: "k8s.node.condition_ready",
        metricAlias,
        resourceScope: KubernetesResourceScope.Node,
        rollingTime: RollingTime.Past5Minutes,
        aggregationType: MetricsAggregationType.Min,
        /*
         * Per node: one incident per NotReady node. Ungrouped, the Min
         * across the fleet drops below 1 as soon as ANY node is down, and
         * the second node to fail dedupes behind the first one's incident.
         */
        groupByAttributeKeys: ["resource.k8s.node.name"],
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        /*
         * `< 1`, NOT `= 0`. The k8s_cluster receiver maps the Ready
         * condition's status to a number: True 1, False 0, Unknown -1
         * (k8sclusterreceiver's nodeConditionValues). A node that goes
         * down - crashed, powered off, partitioned - does not report
         * False: its kubelet stops posting status, and after the node
         * monitor grace period the node controller sets Ready to
         * Unknown. `= 0` therefore never matched the outage this template
         * exists for; it only caught a kubelet that was alive enough to
         * say it was unhealthy. Every value below 1 is "not Ready".
         */
        filterType: FilterType.LessThan,
        value: 1,
        incidentTitle: `[K8s] Node Not Ready - ${args.monitorName}`,
        incidentDescription: `A Kubernetes node is not Ready: it reports NotReady, or its kubelet has stopped reporting and the node's Ready condition is Unknown, which is how a node that crashed, lost power or lost its network looks. This is a critical condition that affects all pods scheduled on this node. The affected node is named under "Affected resource" below; use the kubectl commands under "Start here" to read its conditions and list what it is still hosting.`,
        criteriaName: "Node Not Ready - Ready Condition < 1",
        criteriaDescription:
          "Triggers when a node's Ready condition stays below 1 (0 = NotReady, -1 = Unknown) for every sample in the monitoring window.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.GreaterThanOrEqualTo,
        value: 1,
        /*
         * Ready is exactly 1, so the shared 10% dead band (recover at
         * `>= 1.1`) could never be reached.
         */
        isBinaryMetric: true,
      }),
    });
  },
};

/*
 * A node the kubelet says is short of memory, disk or process IDs: what a
 * node's own page and the Overview's Needs attention flag
 * (KubernetesHealth), and what Node Not Ready cannot see - the node is
 * Ready, and evicting pods to stay that way. The kubelet sets the
 * condition when an eviction threshold is crossed, taints the node so the
 * scheduler places nothing new there, and holds the condition for its
 * evictionPressureTransitionPeriod (five minutes by default) after the
 * signal clears, so a passing spike already lasts five minutes.
 */
const nodePressureTemplate: KubernetesAlertTemplate = {
  id: "k8s-node-pressure",
  name: "Node Under Pressure",
  summary: "A node reports memory, disk or PID pressure for 10 minutes.",
  description:
    "Alert when a node reports MemoryPressure, DiskPressure or PIDPressure for ten minutes: the kubelet is short of memory, disk space or process IDs, evicts pods to get them back, and taints the node so nothing new is scheduled on it. Reads k8s.node.condition_memory_pressure, k8s.node.condition_disk_pressure and k8s.node.condition_pid_pressure, which the agent's cluster receiver reports for every node: 1 when the condition is True, 0 when False, -1 when Unknown. Computed per node as their sum, so any one of them fires it. A node that stopped reporting reads Unknown on all three and is left to Node Not Ready.",
  category: "Node",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "node_pressure_conditions";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMultiQueryMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        queries: [
          {
            alias: "memory_pressure",
            title: "Memory Pressure",
            metricName: "k8s.node.condition_memory_pressure",
            /*
             * Max within the minute: a sample under pressure makes the
             * minute one. ONE series per node on all three, from the same
             * k8s_cluster scrape.
             */
            aggregationType: MetricsAggregationType.Max,
          },
          {
            alias: "disk_pressure",
            title: "Disk Pressure",
            metricName: "k8s.node.condition_disk_pressure",
            aggregationType: MetricsAggregationType.Max,
          },
          {
            alias: "pid_pressure",
            title: "PID Pressure",
            metricName: "k8s.node.condition_pid_pressure",
            aggregationType: MetricsAggregationType.Max,
          },
        ],
        formulas: [
          {
            alias: metricAlias,
            legend: "Node Pressure Conditions",
            /*
             * How many of the three are True. Unknown is -1, which is what
             * the node controller sets on EVERY condition of a node whose
             * kubelet stopped posting status, so such a node sums to -3 and
             * stays quiet here: Node Not Ready is the alert for it.
             */
            formula: "memory_pressure + disk_pressure + pid_pressure",
            legendUnit: "",
          },
        ],
        /*
         * Per node, as Node Not Ready: one incident per node under pressure.
         * The k8s_cluster receiver stamps the node's name on its node
         * metrics itself, so the three queries line up.
         */
        groupByAttributeKeys: ["resource.k8s.node.name"],
        resourceScope: KubernetesResourceScope.Node,
        /*
         * Ten minutes, the window kube-prometheus' KubeNodePressure waits
         * too: past the kubelet's own five-minute hold, so it is pressure
         * that keeps coming back, not one spike.
         */
        rollingTime: RollingTime.Past10Minutes,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 0,
        incidentTitle: `[K8s] Node Under Pressure - ${args.monitorName}`,
        incidentDescription: `A Kubernetes node has reported memory, disk or PID pressure for ten minutes. The kubelet is short of memory, disk space or process IDs on the node: it evicts pods to get them back, and the node is tainted so that no new pod is scheduled on it. Look for what is using it - a pod with no memory limit, logs or images filling the disk, a process that keeps forking - and free it or move it. The affected node is named under "Affected resource" below; use the kubectl commands under "Start here" to read its conditions and list the pods it is hosting.`,
        criteriaName: "Node Under Pressure - Pressure Conditions > 0",
        criteriaDescription:
          "Triggers when a node reports MemoryPressure, DiskPressure or PIDPressure as True in every sample of a ten-minute window.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: 0,
      }),
    });
  },
};

const highCpuTemplate: KubernetesAlertTemplate = {
  id: "k8s-high-cpu",
  name: "High Node CPU Utilization",
  summary: "A node uses more than 90% of its allocatable CPU.",
  description:
    "Alert when a node's average CPU usage exceeds 90% of its allocatable CPU. Computed per node as k8s.node.cpu.usage ÷ k8s.node.allocatable_cpu × 100 — both are cores, so this is a true percentage (the raw k8s.node.cpu.utilization metric is a misnamed cores gauge, not a percent).",
  category: "Node",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "node_cpu_utilization";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesRatioMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        numeratorMetricName: "k8s.node.cpu.usage",
        denominatorMetricName: "k8s.node.allocatable_cpu",
        groupByAttributeKeys: ["resource.k8s.node.name"],
        numeratorAlias: "used_cpu",
        denominatorAlias: "alloc_cpu",
        resultAlias: metricAlias,
        resultLegend: "Node CPU Utilization (%)",
        resourceScope: KubernetesResourceScope.Node,
        rollingTime: RollingTime.Past5Minutes,
        /*
         * Single series per node from two DIFFERENT receivers (usage =
         * kubeletstats, allocatable = k8s_cluster) — Avg keeps the per-minute
         * ratio correct regardless of each receiver's scrape count. See
         * buildKubernetesRatioMonitorConfig.
         */
        aggregationType: MetricsAggregationType.Avg,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 90,
        incidentTitle: `[K8s] High CPU Utilization (>90%) - ${args.monitorName}`,
        incidentDescription: `A node's average CPU usage has exceeded 90% of its allocatable CPU. Sustained high CPU usage can cause pod throttling, increased latency, and potential node instability. The affected node is named under "Affected resource" below; use the kubectl commands under "Start here" to list the pods on it and find the top CPU consumers.`,
        criteriaName: "High CPU - Utilization > 90%",
        criteriaDescription:
          "Triggers when a node's average CPU usage exceeds 90% of its allocatable CPU over the monitoring window.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: 90,
      }),
    });
  },
};

const highMemoryTemplate: KubernetesAlertTemplate = {
  id: "k8s-high-memory",
  name: "High Node Memory Utilization",
  summary: "A node uses more than 85% of its allocatable memory.",
  description:
    "Alert when a node's average memory working set exceeds 85% of its allocatable memory. Computed per node as k8s.node.memory.working_set ÷ k8s.node.allocatable_memory × 100 — both are bytes, so this is a true percentage. The working set is the memory the kubelet counts when it evicts pods; k8s.node.memory.usage also counts page cache the kernel can reclaim, so a node full of cache would read near 100% without being under pressure.",
  category: "Node",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "node_memory_utilization";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesRatioMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        /*
         * The WORKING SET, not `k8s.node.memory.usage`. kubeletstats'
         * usage is the cgroup's total, page cache included; the working
         * set is usage minus inactive file pages - the figure the kubelet
         * compares against its eviction thresholds and that `kubectl top
         * node` prints. A node whose memory is mostly reclaimable cache
         * read near 100% on `usage` while nothing was under pressure. Both
         * are default kubeletstats node metrics, from the same scrape.
         */
        numeratorMetricName: "k8s.node.memory.working_set",
        denominatorMetricName: "k8s.node.allocatable_memory",
        groupByAttributeKeys: ["resource.k8s.node.name"],
        numeratorAlias: "used_mem",
        denominatorAlias: "alloc_mem",
        resultAlias: metricAlias,
        resultLegend: "Node Memory Utilization (%)",
        resourceScope: KubernetesResourceScope.Node,
        rollingTime: RollingTime.Past5Minutes,
        /*
         * Single series per node from two DIFFERENT receivers (usage =
         * kubeletstats, allocatable = k8s_cluster) — Avg keeps the per-minute
         * ratio correct regardless of each receiver's scrape count. See
         * buildKubernetesRatioMonitorConfig.
         */
        aggregationType: MetricsAggregationType.Avg,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 85,
        incidentTitle: `[K8s] High Memory Utilization (>85%) - ${args.monitorName}`,
        incidentDescription: `A node's average memory working set has exceeded 85% of its allocatable memory. The working set leaves out page cache the kernel can reclaim, so this is memory in use: past the kubelet's eviction threshold it starts evicting pods, and the kernel OOM-kills containers. The affected node is named under "Affected resource" below; use the kubectl commands under "Start here" to list the pods on it and find the top memory consumers.`,
        criteriaName: "High Memory - Working Set > 85%",
        criteriaDescription:
          "Triggers when a node's average memory working set exceeds 85% of its allocatable memory over the monitoring window.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: 85,
      }),
    });
  },
};

const deploymentReplicaMismatchTemplate: KubernetesAlertTemplate = {
  id: "k8s-deployment-replica-mismatch",
  name: "Deployment Replica Mismatch",
  summary: "A deployment runs fewer replicas than desired for 15 minutes.",
  description:
    "Alert when a deployment has fewer available replicas than desired for fifteen minutes. Computed per deployment as k8s.deployment.desired - k8s.deployment.available, the two replica counts the agent's k8s_cluster receiver reports — it has no unavailable-replicas series.",
  category: "Workload",
  severity: "Warning",
  workloadKind: "deployment",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "replica_shortfall";

    return buildKubernetesMonitorStep({
      /*
       * A formula, because there is nothing to read directly. The
       * k8s_cluster receiver the agent chart runs (collector 0.161.0; the
       * chart renames none of its metrics) reports a Deployment as
       * `k8s.deployment.desired` (spec.replicas) and
       * `k8s.deployment.available` (status.availableReplicas) — there is no
       * `k8s.deployment.unavailable_replicas`, which is what this template
       * used to query, so it could never fire.
       *
       * `desired - available` is also the better signal than the status
       * field's unavailableReplicas: that one counts surge pods, so a
       * healthy rollout whose old pods are all still serving reads as
       * "unavailable"; this reads 0 (or below — surge makes available
       * exceed desired) until the deployment is actually short of capacity.
       */
      kubernetesMonitor: buildKubernetesRatioMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        numeratorMetricName: "k8s.deployment.desired",
        denominatorMetricName: "k8s.deployment.available",
        /*
         * Per deployment: a stuck rollout is a property of one Deployment
         * object, and the incident copy already names the deployment. The
         * k8s_cluster receiver stamps both keys on both metrics itself (not
         * via best-effort enrichment), which is what the formula's
         * fingerprint join needs.
         */
        groupByAttributeKeys: [
          "resource.k8s.namespace.name",
          "resource.k8s.deployment.name",
        ],
        numeratorAlias: "desired_replicas",
        denominatorAlias: "available_replicas",
        resultAlias: metricAlias,
        resultLegend: "Deployment Replica Shortfall",
        formula: "desired_replicas - available_replicas",
        // A pod count, not a percentage.
        resultLegendUnit: "",
        resourceScope: KubernetesResourceScope.Workload,
        /*
         * 15 minutes, not 5. With the sustained (AllValues) default, the
         * window IS the "how long has this been stuck" knob: every
         * per-minute bucket in it must report a shortfall. A rollout whose
         * new pods are slow to pass readiness keeps available below desired
         * for its duration, and a ten-replica deployment with
         * maxUnavailable 25% and real readiness probes routinely takes
         * longer than five minutes — so a five-minute window would page
         * once per deploy for a condition that is the deploy working.
         */
        rollingTime: RollingTime.Past15Minutes,
        /*
         * ONE series per deployment on both sides, from the same
         * k8s_cluster scrape, so Avg is the per-minute count whatever the
         * scrape rate. Sum would multiply the shortfall by the number of
         * scrapes in the minute.
         */
        aggregationType: MetricsAggregationType.Avg,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 0,
        incidentTitle: `[K8s] Deployment Replica Mismatch - ${args.monitorName}`,
        incidentDescription: `A Kubernetes deployment has had fewer available replicas than it desires for fifteen minutes. This may indicate a failed rollout, image pull errors, insufficient resources, or pod crash loops. The affected namespace and deployment are named under "Affected resource" below, with the rollout-status command under "Start here".`,
        criteriaName: "Replica Mismatch - Desired > Available for 15 minutes",
        criteriaDescription:
          "Triggers when a deployment's desired replica count exceeds its available replica count in every sample of a fifteen-minute window — long enough that a normal rolling update has completed and the rollout is genuinely stuck.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        /*
         * `<= 0`, not `= 0`: a surge rollout makes available exceed
         * desired, and a negative shortfall is healthy too.
         */
        filterType: FilterType.LessThanOrEqualTo,
        value: 0,
      }),
    });
  },
};

/*
 * The StatefulSet's counterpart of the deployment's shortfall, read the way
 * its own page reads it (KubernetesHealth): ready pods against
 * spec.replicas. The k8s_cluster receiver reports a StatefulSet as
 * k8s.statefulset.desired_pods (spec.replicas), .ready_pods
 * (status.readyReplicas), .current_pods and .updated_pods - no available
 * count - and readiness is what a StatefulSet waits on: with the default
 * OrderedReady policy pod N+1 is not created until pod N is ready, so one
 * pod that cannot start holds back every pod after it.
 */
const statefulSetReplicaMismatchTemplate: KubernetesAlertTemplate = {
  id: "k8s-statefulset-replica-mismatch",
  name: "StatefulSet Replica Mismatch",
  summary:
    "A StatefulSet has fewer ready replicas than desired for 15 minutes.",
  description:
    "Alert when a StatefulSet has fewer ready pods than desired for fifteen minutes. Computed per StatefulSet as k8s.statefulset.desired_pods - k8s.statefulset.ready_pods, the two pod counts the agent's k8s_cluster receiver reports. A StatefulSet starts and replaces its pods one at a time, each after the one before it is ready, so a single pod that cannot start - a volume claim that cannot bind, an image that cannot be pulled, a crash on startup - holds back every pod after it.",
  category: "Workload",
  severity: "Warning",
  workloadKind: "statefulset",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "statefulset_replica_shortfall";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesRatioMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        numeratorMetricName: "k8s.statefulset.desired_pods",
        denominatorMetricName: "k8s.statefulset.ready_pods",
        /*
         * Per StatefulSet, as the deployment's: the receiver stamps both
         * keys on both metrics itself, which the formula's join needs.
         */
        groupByAttributeKeys: [
          "resource.k8s.namespace.name",
          "resource.k8s.statefulset.name",
        ],
        numeratorAlias: "desired_pods",
        denominatorAlias: "ready_pods",
        resultAlias: metricAlias,
        resultLegend: "StatefulSet Replica Shortfall",
        formula: "desired_pods - ready_pods",
        // A pod count, not a percentage.
        resultLegendUnit: "",
        resourceScope: KubernetesResourceScope.Workload,
        /*
         * 15 minutes, as the deployment's: an update replaces the pods one
         * at a time, each not ready until its probes pass, and that is the
         * update working.
         */
        rollingTime: RollingTime.Past15Minutes,
        // ONE series per StatefulSet on both sides: the per-minute count.
        aggregationType: MetricsAggregationType.Avg,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 0,
        incidentTitle: `[K8s] StatefulSet Replica Mismatch - ${args.monitorName}`,
        incidentDescription: `A Kubernetes StatefulSet has had fewer ready pods than it desires for fifteen minutes. A StatefulSet starts its pods one at a time, each after the one before it is ready, so one pod that cannot start holds back the rest: look for a persistent volume claim that cannot bind, an image that cannot be pulled, or a pod that crashes on startup. The affected namespace and StatefulSet are named under "Affected resource" below, with the rollout-status command under "Start here".`,
        criteriaName: "Replica Mismatch - Desired > Ready for 15 minutes",
        criteriaDescription:
          "Triggers when a StatefulSet's desired pod count exceeds its ready pod count in every sample of a fifteen-minute window.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: 0,
      }),
    });
  },
};

/*
 * The id stays "k8s-job-failures": it is the stable key the recommendation
 * catalog and the already-created-monitor diff match on.
 *
 * It used to read the growth of k8s.job.failed_pods (the Job's
 * status.failed) between two samples of the same minute: a Max and a Min
 * query per minute and a formula subtracting them, summed over the window.
 * At the agent's 30-second interval a failure between the last sample of
 * one minute and the first of the next was never counted - about half of
 * them, so a Job that failed once had even odds of going unseen - and a Job
 * recreated under the same name (a Helm hook's, a migration Job a deploy
 * replaces) read the old Job's count against the new one's 0 as that many
 * failures in one minute. The alerting path cannot difference values across
 * minutes, so the agent does it: the cluster collector's
 * transform/job-failures-increase sends k8s.job.failed_pods.increase with
 * every sample, the failures since its previous sample of the same Job (by
 * UID), however far back that was (HelmChart/Public/kubernetes-agent/
 * templates/configmap-deployment.yaml). Summed per minute and over the
 * window, that is every failure in it. The k8s_cluster receiver reports
 * every Job at each interval until the Job is deleted, so a failing Job is
 * sampled between its retries.
 *
 * What it cannot see: the failures before the agent's first sample of a Job
 * are that Job's starting point, not an increase - the agent cannot tell a
 * new Job's first failures from an old Job's history - so a Job that fails
 * within its first half-minute and never retries goes unseen.
 *
 * A cluster whose agent predates k8s.job.failed_pods.increase sends nothing
 * this query reads, so the template never fires there, and the docs tell it
 * to upgrade the agent. That is also why monitors made from the old query
 * are left as they are rather than rewritten to this one: against an older
 * agent the rewrite would stop alerting.
 */
const jobFailuresTemplate: KubernetesAlertTemplate = {
  id: "k8s-job-failures",
  name: "Job Failures",
  summary: "A pod of a job fails within 15 minutes.",
  // See crashLoopBackOffTemplate for why no backticks.
  description:
    "Alert when a pod of a Kubernetes Job fails, and clear fifteen minutes after the last failure: a Job that retried and succeeded stops alerting on its own. Reads k8s.job.failed_pods.increase, the Job's failed pods since the agent's previous sample of it, so every failure counts however far apart the samples are. A Job recreated under the same name starts a new count. Failures before the agent's first sample of a Job, in its first half-minute, are not counted. An older Kubernetes agent does not send the increase: upgrade the agent first. One incident per Job.",
  category: "Workload",
  severity: "Warning",
  workloadKind: "job",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "failed_pods";

    return buildKubernetesMonitorStep({
      /*
       * NOT the failed-pod count itself. `k8s.job.failed_pods` is the Job's
       * status.failed, which only grows for the life of the Job object: a
       * Job that failed once and succeeded on its retry kept "> 0" - and
       * the alert open - until the Job was deleted, and a CronJob keeps
       * its last failed Job (failedJobsHistoryLimit) indefinitely. The
       * failures the agent sends with each sample, summed over the window,
       * are "a pod failed recently", which clears on its own.
       */
      kubernetesMonitor: buildKubernetesMultiQueryMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        queries: [
          {
            alias: metricAlias,
            title: "Failed Job Pods",
            metricName: "k8s.job.failed_pods.increase",
            /*
             * Sum WITHIN each Job's series: the failures in each minute.
             * A minute with no sample of the Job has no row, not a zero,
             * and the increase a later sample sends still counts its
             * failures.
             */
            aggregationType: MetricsAggregationType.Sum,
          },
        ],
        formulas: [],
        /*
         * Per Job object — one failing Job must not hide the next one.
         * Jobs are short-lived: when a Job is cleaned up its series stops
         * arriving and the per-series pass auto-resolves that Job's alert
         * by absence, which is the behaviour we want here. A Job recreated
         * under the same name is the same series: its first sample sends
         * nothing, its failures after that count.
         *
         * The increase is a copy on the Job's own resource, so it carries
         * what k8s.job.failed_pods carries: the Job's name, UID and
         * namespace. A Workload scope of kind Job filters on that name; the
         * pods a Job retries with never reach its resource, so a retry is
         * the same series. The receiver puts no CronJob on a Job's
         * metrics: a CronJob's runs are Jobs of their own.
         */
        groupByAttributeKeys: [
          "resource.k8s.namespace.name",
          "resource.k8s.job.name",
        ],
        resourceScope: KubernetesResourceScope.Workload,
        /*
         * Fifteen minutes: a Job that exhausts the default backoffLimit of
         * 6 fails seven pods over about ten minutes (back-off 10 s, 20 s,
         * 40 s ... capped at 6 minutes), all inside one window.
         */
        rollingTime: RollingTime.Past15Minutes,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 0,
        /*
         * Sum: each sample is one minute's failures, and the window total
         * is the number of pod failures in it.
         */
        metricAggregationType: EvaluateOverTimeType.Sum,
        incidentTitle: `[K8s] Job Failure Detected - ${args.monitorName}`,
        incidentDescription: `A pod of a Kubernetes Job failed within the last fifteen minutes, so the Job's workload is failing. If the Job retries and succeeds, or nothing fails for fifteen minutes, the alert clears on its own. The affected namespace and job are named under "Affected resource" below, with the describe command under "Start here"; the failed pod's logs say why it exited.`,
        criteriaName: "Job Failures - Failed Pods in 15 min > 0",
        criteriaDescription:
          "Triggers when a pod of a Job fails within the monitoring window, counted from the failed pods the agent sends with each sample.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: 0,
        // Must match the unhealthy side: a sum of per-minute failures.
        metricAggregationType: EvaluateOverTimeType.Sum,
      }),
    });
  },
};

const etcdNoLeaderTemplate: KubernetesAlertTemplate = {
  id: "k8s-etcd-no-leader",
  name: "etcd No Leader",
  summary:
    "etcd has no leader. Needs control plane metrics, so not on EKS, GKE or AKS.",
  /*
   * The requirement leads, deliberately: the card truncates long
   * descriptions, and a user who one-clicks this on a managed cluster gets
   * a monitor that is never Met and gives no indication it is inert.
   *
   * No backticks — KubernetesTemplatePicker renders this as raw JSX text,
   * so a code span would show up as literal backticks on the card.
   */
  description:
    "Requires the agent's control-plane scrape (controlPlane.enabled); managed clusters (EKS / GKE / AKS) do not expose etcd's metrics endpoint at all, so on those this monitor will never receive a data point. Alert immediately when etcd has no leader elected — a critical cluster health issue.",
  category: "ControlPlane",
  severity: "Critical",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "etcd_has_leader";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        metricName: "etcd_server_has_leader",
        metricAlias,
        resourceScope: KubernetesResourceScope.Cluster,
        rollingTime: RollingTime.Past1Minute,
        aggregationType: MetricsAggregationType.Min,
        /*
         * Ungrouped: leadership is a property of the etcd cluster as a
         * whole, not of any one object. "No leader" is one cluster-scalar
         * fact and belongs in one incident.
         */
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.EqualTo,
        value: 0,
        incidentTitle: `[K8s] CRITICAL: etcd No Leader - ${args.monitorName}`,
        incidentDescription: `The etcd cluster has no elected leader. This is a critical cluster health issue that can cause the Kubernetes API server to become unavailable. All cluster operations (scheduling, deployments, service discovery) will be affected.`,
        criteriaName: "etcd No Leader - Has Leader = 0",
        criteriaDescription:
          "Triggers immediately when etcd reports no elected leader.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 0,
      }),
    });
  },
};

const apiServerThrottlingTemplate: KubernetesAlertTemplate = {
  id: "k8s-apiserver-throttling",
  name: "API Server Request Saturation",
  summary:
    "The API server holds 200 or more requests at once. Needs control plane metrics.",
  description:
    "Alert when the Kubernetes API server holds 200 or more concurrent in-flight requests for the whole window — the state in which it starts rejecting requests with 429. Requires the agent's control-plane scrape: set controlPlane.enabled=true (which scrapes the in-cluster API server at kubernetes.default.svc:443 by default, or point controlPlane.apiServer.endpoints at your API server address).",
  category: "ControlPlane",
  severity: "Critical",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "inflight_requests";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        /*
         * A GAUGE, deliberately.
         *
         * This template used to Sum `apiserver_dropped_requests_total`, a
         * cumulative Prometheus counter. The agent scrapes the API
         * server's /metrics raw (configmap-deployment.yaml, job_name:
         * kube-apiserver, no metric_relabel_configs) and nothing in the
         * shipped pipeline converts counters to deltas: there is no
         * cumulativetodelta processor in the chart,
         * OtelMetricsIngestService records `aggregationTemporality` /
         * `isMonotonic` but never differences the value, and neither
         * AggregationType nor CompareCriteria.reduceWindow has a Rate or
         * Delta member. So every sample was the process's lifetime total.
         * One throttled request at any point since the API server last
         * started pinned the monitor Offline, and the "= 0" recovery could
         * never be met again.
         *
         * `apiserver_current_inflight_requests` is the gauge the cluster's
         * own control-plane dashboard already charts for this signal
         * (App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/
         * ControlPlane.tsx: "Current number of in-flight requests being
         * processed. High counts indicate API server saturation."). It is
         * emitted per request_kind (mutating / readOnly).
         */
        metricName: "apiserver_current_inflight_requests",
        metricAlias,
        resourceScope: KubernetesResourceScope.Cluster,
        rollingTime: RollingTime.Past5Minutes,
        /*
         * Max across the two request_kind series: saturation of either
         * queue is the condition, and the two have different ceilings.
         *
         * Ungrouped: this is the control plane's aggregate concurrency.
         * Splitting it would need a per-apiserver-instance identity that
         * this metric does not carry in the shipped agent config.
         */
        aggregationType: MetricsAggregationType.Max,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        /*
         * GreaterThanOrEqualTo, not GreaterThan.
         *
         * This gauge counts ADMITTED concurrency, so it is bounded above by
         * the API server's own admission limit — it saturates AT the limit
         * rather than climbing past it. 200 is the default
         * --max-mutating-requests-inflight exactly, so a strict "> 200"
         * would ask the mutating queue to exceed its own ceiling and the
         * one series this number describes would never fire at all. ">="
         * catches a mutating queue pinned at its limit (actively rejecting
         * with 429) and a readOnly queue at half of its default 400
         * ceiling.
         *
         * The number is a heuristic tied to the upstream defaults, not a
         * derived fact; the incident description tells the operator to
         * retune it against their own flags.
         */
        filterType: FilterType.GreaterThanOrEqualTo,
        value: 200,
        incidentTitle: `[K8s] CRITICAL: API Server Request Saturation - ${args.monitorName}`,
        incidentDescription: `The Kubernetes API server has held 200 or more concurrent in-flight requests for every sample in the monitoring window. The API server admits a bounded number of concurrent requests (--max-requests-inflight, default 400; --max-mutating-requests-inflight, default 200) and rejects the rest with 429, so sustained pressure here is the state immediately preceding cluster-wide API throttling. Common causes: a controller or client hot-looping on LIST, an operator with no resync backoff, or an undersized control plane. If your cluster runs different in-flight limits, retune this threshold to match them.`,
        criteriaName: "API Server Saturation - In-Flight Requests >= 200",
        criteriaDescription:
          "Triggers when the API server's in-flight request count stays at or above 200 for every sample in the monitoring window.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        /*
         * Complement of the firing comparison. The builder derives the
         * actual recovery threshold as a 10% dead band inside 200, i.e.
         * "< 180", so a control plane parked at the limit cannot toggle the
         * monitor on consecutive evaluations.
         */
        filterType: FilterType.LessThan,
        value: 200,
      }),
    });
  },
};

const schedulerBacklogTemplate: KubernetesAlertTemplate = {
  id: "k8s-scheduler-backlog",
  name: "Scheduler Backlog",
  summary:
    "Pods wait in the scheduler's queue for 5 minutes. Needs control plane metrics.",
  // See etcdNoLeaderTemplate for why the requirement leads and why no backticks.
  description:
    "Requires the agent's control-plane scrape (controlPlane.enabled); managed clusters (EKS / GKE / AKS) do not expose the scheduler's metrics endpoint at all, so on those this monitor will never receive a data point. Alert when the scheduler's pending-pod queue is non-empty in every sample of a five-minute window.",
  category: "Scheduling",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "pending_pods";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        metricName: "scheduler_pending_pods",
        metricAlias,
        resourceScope: KubernetesResourceScope.Cluster,
        rollingTime: RollingTime.Past5Minutes,
        aggregationType: MetricsAggregationType.Avg,
        /*
         * Ungrouped: a scheduler queue depth is one number for the
         * cluster. There is no per-object series to split it into.
         */
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 0,
        incidentTitle: `[K8s] Scheduler Backlog - ${args.monitorName}`,
        incidentDescription: `The Kubernetes scheduler has a backlog of pods waiting to be scheduled. This indicates the scheduler is unable to find suitable nodes for pending pods, possibly due to resource constraints or scheduling conflicts.`,
        criteriaName: "Scheduler Backlog - Pending Pods > 0",
        criteriaDescription:
          "Triggers when there are pods waiting to be scheduled for more than 5 minutes.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.EqualTo,
        value: 0,
      }),
    });
  },
};

/*
 * The line a claim is almost out of space at, where PVC Almost Full fires:
 * the critical line the claims list draws its bar red at, and the cluster's
 * Needs attention lists a claim as critical at (KubernetesStorageHealth), so
 * the alert and the pages never disagree.
 */
const CLAIM_ALMOST_FULL_PERCENT: number =
  KUBERNETES_STORAGE_USAGE_THRESHOLDS.criticalPercent;

/*
 * The line a disk that holds a node's container images is almost full at,
 * where High Node Disk Usage and Node Image Disk Almost Full fire (#10057):
 * 85%, where the kubelet's defaults start on it, deleting unused images
 * (imageGCHighThresholdPercent) and evicting pods once less than 15% is free
 * (imagefs.available<15%). On most nodes that disk is the root filesystem,
 * so at the claims' 90% the alert came 5 points after the kubelet had begun
 * evicting pods, and a disk the kubelet holds at 85% by evicting them might
 * never reach 90% at all. The Nodes list draws the bar of such a disk red at
 * the same line (KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS); High Node Disk
 * Usage cannot tell from its query whether a root filesystem holds the
 * images, so it fires at 85% on every node, 5 points early on a node whose
 * images have a disk of their own, whose root filesystem the kubelet evicts
 * pods by at 90%.
 */
const NODE_DISK_ALMOST_FULL_PERCENT: number =
  KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS.criticalPercent;

/*
 * Where the two node disk templates recover: back at the nearly-full line,
 * 80%, which is where the kubelet's image garbage collection brings a disk
 * down to (imageGCLowThresholdPercent). The shared dead band, a tenth below
 * 85%, would hold the incident open on a disk the kubelet had cleaned up.
 */
const NODE_DISK_RECOVERED_PERCENT: number =
  KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS.warningPercent;

const highDiskUsageTemplate: KubernetesAlertTemplate = {
  id: "k8s-high-disk-usage",
  name: "High Node Disk Usage",
  summary: `A node's filesystem is more than ${NODE_DISK_ALMOST_FULL_PERCENT}% full.`,
  description: `Alert when a node's root filesystem is more than ${NODE_DISK_ALMOST_FULL_PERCENT}% full. Computed per node as (k8s.node.filesystem.capacity - k8s.node.filesystem.available) / k8s.node.filesystem.capacity x 100 — all bytes from the same kubeletstats node scrape. That is the kubelet's own reading, and the Nodes list and the cluster's Needs attention read a node's disk the same way. On most nodes the root filesystem also holds the container images, and by default the kubelet starts deleting unused images and evicting pods from it once it is ${NODE_DISK_ALMOST_FULL_PERCENT}% full (imagefs.available<15%), so a disk above that for five minutes is one it could not clean up. A node that keeps its images on a disk of its own has that disk watched by Node Image Disk Almost Full, and its kubelet evicts pods by its root filesystem from 90% (nodefs.available<10%): this fires 5 points before that there.`,
  category: "Storage",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "disk_usage";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesRatioMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        /*
         * `k8s.node.filesystem.*` are BYTES (KubernetesMetricCatalog
         * declares `unit: "bytes"`, and nothing converts them — the query
         * configs carry no `legendUnit`, so MetricResultUnitConverter
         * passes the raw value through). This template once handed
         * `k8s.node.filesystem.usage` straight to a `> 90` comparison, so
         * every node in every cluster breached on its first evaluation and
         * the healthy criterion — "90 bytes or less used" — was
         * unreachable: a permanently red monitor with an unresolvable
         * incident.
         *
         * Used is everything that is not available, as the kubelet reads
         * nodefs.available against the filesystem's capacity for its
         * evictions, and as the claims list and PVC Almost Full read a
         * claim: a filesystem's reserved blocks count as used, since
         * nothing can write to them. It used to read
         * usage / (usage + available), df's Use%, which leaves them out
         * and read 89.5% on an ext4 node the kubelet was already
         * evicting from.
         */
        numeratorMetricName: "k8s.node.filesystem.available",
        denominatorMetricName: "k8s.node.filesystem.capacity",
        groupByAttributeKeys: ["resource.k8s.node.name"],
        numeratorAlias: "free_disk",
        denominatorAlias: "capacity_disk",
        resultAlias: metricAlias,
        resultLegend: "Node Disk Usage (%)",
        formula: `((capacity_disk - free_disk) / capacity_disk) * 100`,
        resourceScope: KubernetesResourceScope.Node,
        rollingTime: RollingTime.Past5Minutes,
        /*
         * ONE series per node on BOTH sides, from the SAME kubeletstats
         * node scrape, so Avg gives the representative per-minute value
         * independent of scrape count. See
         * buildKubernetesRatioMonitorConfig.
         */
        aggregationType: MetricsAggregationType.Avg,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: NODE_DISK_ALMOST_FULL_PERCENT,
        incidentTitle: `[K8s] High Disk Usage (>${NODE_DISK_ALMOST_FULL_PERCENT}%) - ${args.monitorName}`,
        incidentDescription: `A node's root filesystem is more than ${NODE_DISK_ALMOST_FULL_PERCENT}% full, sustained across the whole monitoring window. When this disk also holds the node's container images, as on most nodes, the kubelet is deleting unused images and evicting pods once less than 15% is free (DiskPressure); on a node whose images have a disk of their own it starts at 10% free. New container images stop pulling, and the node can go NotReady. Free space on it (unused images, old logs, pods' emptyDir volumes) or give it a bigger disk. The affected node is named under "Affected resource" below, with the kubectl commands to inspect it under "Start here".`,
        criteriaName: `High Disk - Usage > ${NODE_DISK_ALMOST_FULL_PERCENT}%`,
        criteriaDescription: `Triggers when a node's used bytes exceed ${NODE_DISK_ALMOST_FULL_PERCENT}% of its root filesystem's capacity for every sample in the monitoring window.`,
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: NODE_DISK_ALMOST_FULL_PERCENT,
        recoveryValue: NODE_DISK_RECOVERED_PERCENT,
      }),
    });
  },
};

/*
 * A node's image disk filling up (#9843): the disk it keeps its container
 * images on. The kubelet garbage-collects images, and evicts pods, when that
 * filesystem runs low (imagefs.available), and High Node Disk Usage watches
 * the root filesystem only.
 *
 * The kubeletstats receiver exports the node's root filesystem alone: its
 * node stats leave `Runtime.ImageFs` as a TODO (collector 0.165.0), and no
 * metric for it is named upstream yet. So this reads what the kubelet reports
 * as every running container's root filesystem (container.filesystem.*): the
 * filesystem the container's writable layer lives on, which is the image
 * filesystem on the usual layouts (a dedicated disk for /var/lib/containerd)
 * - the same reading the Nodes list's Image Disk column is made from. The
 * description says plainly where it is another disk, or none.
 */
const nodeImageDiskAlmostFullTemplate: KubernetesAlertTemplate = {
  id: "k8s-node-image-disk-almost-full",
  name: "Node Image Disk Almost Full",
  summary: `A node's image disk is more than ${NODE_DISK_ALMOST_FULL_PERCENT}% full.`,
  description: `Alert when the disk a node keeps its container images on is more than ${NODE_DISK_ALMOST_FULL_PERCENT}% full. By default the kubelet deletes unused images once it is 85% full and evicts pods when less than 15% of it is free (imagefs.available<15%), so a disk that stays above ${NODE_DISK_ALMOST_FULL_PERCENT}% for five minutes is one it could not clean up: the node reports DiskPressure, takes no new pods and is evicting the ones it runs. Computed per node as (container.filesystem.capacity - container.filesystem.available) / container.filesystem.capacity x 100. The agent's collector does not report the node's image filesystem itself, so this reads the disk the kubelet reports each running container's own files on, which is the image disk on the usual layouts. It reads another disk, or none, in three cases: on a node that keeps its images on its root filesystem, as most nodes do, it reads that root filesystem, which High Node Disk Usage watches too, so both fire; with the kubelet's split image filesystem (KubeletSeparateDiskGC: images on one disk, containers' own files on another) it reads the disk the containers write to, not the images' disk; and a node running no container reports nothing. The Nodes list shows an Image Disk column, and a cluster's recommendations offer this template, once some node keeps its images on a disk of its own; kubectl get --raw /api/v1/nodes/<node>/proxy/stats/summary shows the kubelet's own reading of it (node.runtime.imageFs).`,
  category: "Storage",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "image_disk_usage";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesRatioMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        /*
         * Bytes, as High Node Disk Usage's are, and read the same way: used
         * is everything that is not available, as the kubelet reads
         * imagefs.available against the filesystem's capacity.
         */
        numeratorMetricName: "container.filesystem.available",
        denominatorMetricName: "container.filesystem.capacity",
        /*
         * Per node: each container series carries its node's name (the
         * agent's resource processor stamps it on everything the node
         * collector sends), and one disk fills one node at a time.
         */
        groupByAttributeKeys: ["resource.k8s.node.name"],
        numeratorAlias: "free_image_disk",
        denominatorAlias: "capacity_image_disk",
        resultAlias: metricAlias,
        resultLegend: "Node Image Disk Usage (%)",
        formula: `((capacity_image_disk - free_image_disk) / capacity_image_disk) * 100`,
        resourceScope: KubernetesResourceScope.Node,
        rollingTime: RollingTime.Past5Minutes,
        /*
         * One series per running container on BOTH sides, from the same
         * kubeletstats container scrape, every one of a node the same
         * filesystem: Avg is that filesystem's value whatever the number of
         * containers and scrapes, as PVC Almost Full's is a claim's.
         */
        aggregationType: MetricsAggregationType.Avg,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: NODE_DISK_ALMOST_FULL_PERCENT,
        incidentTitle: `[K8s] Node Image Disk Almost Full (>${NODE_DISK_ALMOST_FULL_PERCENT}%) - ${args.monitorName}`,
        incidentDescription: `The disk a node keeps its container images on is more than ${NODE_DISK_ALMOST_FULL_PERCENT}% full, sustained across the whole monitoring window. The kubelet deletes unused images from 85% full and evicts pods once less than 15% is free (DiskPressure), so a disk this full is one it could not clean up: the node takes no new pods and is evicting the ones it runs. Free space on it (images no pod uses, containers writing large files to their own filesystem instead of a volume) or give the node a bigger image disk. On a node that keeps its images on its root filesystem this is the disk High Node Disk Usage watches. The affected node is named under "Affected resource" below, with the kubectl commands to inspect it under "Start here".`,
        criteriaName: `Image Disk Almost Full - Usage > ${NODE_DISK_ALMOST_FULL_PERCENT}%`,
        criteriaDescription: `Triggers when the used bytes of the disk a node keeps its container images on exceed ${NODE_DISK_ALMOST_FULL_PERCENT}% of its capacity for every sample in the monitoring window.`,
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: NODE_DISK_ALMOST_FULL_PERCENT,
        recoveryValue: NODE_DISK_RECOVERED_PERCENT,
      }),
    });
  },
};

/*
 * A persistent volume claim filling up (#9539): what its row on the claims
 * list draws in red. A database that runs out of disk stops taking writes,
 * and the volume was otherwise watched by nothing - its size was all
 * OneUptime showed.
 */
const pvcAlmostFullTemplate: KubernetesAlertTemplate = {
  id: "k8s-pvc-almost-full",
  name: "PVC Almost Full",
  summary: `A persistent volume claim is more than ${CLAIM_ALMOST_FULL_PERCENT}% full.`,
  description: `Alert when a persistent volume claim's filesystem is more than ${CLAIM_ALMOST_FULL_PERCENT}% full for five minutes, one alert per claim. Computed per claim as (k8s.volume.capacity - k8s.volume.available) / k8s.volume.capacity x 100, from the volume stats the kubelet reports and the agent names by claim (k8s.persistentvolumeclaim.name; a generic ephemeral volume's claim is named at ingest). The kubelet measures a claim only while a running pod mounts it, a raw block device reports nothing, and an agent older than the one that names each volume's claim, or one with kubeletstats.volumeMetrics.enabled set to false, sends nothing for this monitor to read.`,
  category: "Storage",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "pvc_usage";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesRatioMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        numeratorMetricName: "k8s.volume.available",
        denominatorMetricName: "k8s.volume.capacity",
        /*
         * Per claim, in its namespace: claim names repeat across
         * namespaces, and the alert names the one to grow or clean up. The
         * kubeletstats receiver stamps both keys itself on both metrics, from
         * the pod's spec (extra_metadata_labels k8s.volume.type), so the
         * formula's fingerprint join holds.
         */
        groupByAttributeKeys: [
          "resource.k8s.namespace.name",
          "resource.k8s.persistentvolumeclaim.name",
        ],
        attributes: {
          "resource.k8s.volume.type": "persistentVolumeClaim",
        },
        numeratorAlias: "free_bytes",
        denominatorAlias: "capacity_bytes",
        resultAlias: metricAlias,
        resultLegend: "PVC Usage (%)",
        /*
         * Used is everything that is not available, as df's Avail and the
         * claims list read it: 100% means nothing more can be written.
         */
        formula: "((capacity_bytes - free_bytes) / capacity_bytes) * 100",
        resourceScope: KubernetesResourceScope.Namespace,
        rollingTime: RollingTime.Past5Minutes,
        /*
         * Both from the same kubeletstats volume scrape, one series per pod
         * that mounts the claim, every one the same filesystem: Avg is that
         * filesystem's value whatever the number of pods and scrapes.
         */
        aggregationType: MetricsAggregationType.Avg,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: CLAIM_ALMOST_FULL_PERCENT,
        incidentTitle: `[K8s] PVC Almost Full (>${CLAIM_ALMOST_FULL_PERCENT}%) - ${args.monitorName}`,
        incidentDescription: `A persistent volume claim's filesystem is more than ${CLAIM_ALMOST_FULL_PERCENT}% full. When it fills, the workload writing to it fails: a database stops taking writes, a queue stops accepting messages. Free space on it (delete old data, logs or snapshots), or expand the claim if its storage class allows volume expansion. The claim and its namespace are named under "Affected resource" below.`,
        criteriaName: `PVC Almost Full - Usage > ${CLAIM_ALMOST_FULL_PERCENT}%`,
        criteriaDescription: `Triggers when a claim's used bytes exceed ${CLAIM_ALMOST_FULL_PERCENT}% of its capacity for every sample in the monitoring window.`,
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: CLAIM_ALMOST_FULL_PERCENT,
      }),
    });
  },
};

/*
 * The nodes a DaemonSet should run on that have no ready pod of it: what
 * the DaemonSet's own page says ("Ready on 4 of 5 nodes", KubernetesHealth),
 * and what DaemonSet Misscheduled Nodes - pods on nodes they should NOT be
 * on - never measured. A log shipper, a CNI or CSI plugin missing from a
 * node fails silently: nothing on the node errors, it just stops shipping,
 * networking or mounting.
 */
const daemonSetPodsNotReadyTemplate: KubernetesAlertTemplate = {
  id: "k8s-daemonset-pods-not-ready",
  name: "DaemonSet Pods Not Ready",
  summary: "A DaemonSet has nodes without a ready pod of it for 15 minutes.",
  description:
    "Alert when a DaemonSet has fewer ready pods than nodes it should run on, for fifteen minutes: on some node its pod is missing, cannot start, or is not ready. Computed per DaemonSet as k8s.daemonset.desired_scheduled_nodes - k8s.daemonset.ready_nodes, which the agent's k8s_cluster receiver reports. A node that is down leaves its daemon pods not ready too, so this fires next to Node Not Ready for each DaemonSet on it. A rolling update across many nodes that takes longer than fifteen minutes reads as a shortfall the whole time: lengthen the Time Range on a large cluster.",
  category: "Workload",
  severity: "Warning",
  workloadKind: "daemonset",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "daemonset_ready_shortfall";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesRatioMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        numeratorMetricName: "k8s.daemonset.desired_scheduled_nodes",
        denominatorMetricName: "k8s.daemonset.ready_nodes",
        // Per DaemonSet object, as DaemonSet Misscheduled Nodes.
        groupByAttributeKeys: [
          "resource.k8s.namespace.name",
          "resource.k8s.daemonset.name",
        ],
        numeratorAlias: "desired_nodes",
        denominatorAlias: "ready_nodes",
        resultAlias: metricAlias,
        resultLegend: "DaemonSet Nodes Without a Ready Pod",
        formula: "desired_nodes - ready_nodes",
        // A node count, not a percentage.
        resultLegendUnit: "",
        resourceScope: KubernetesResourceScope.Workload,
        /*
         * 15 minutes, as the replica mismatches: a rolling update replaces
         * one node's pod at a time (maxUnavailable 1 by default).
         */
        rollingTime: RollingTime.Past15Minutes,
        // ONE series per DaemonSet on both sides: the per-minute count.
        aggregationType: MetricsAggregationType.Avg,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 0,
        incidentTitle: `[K8s] DaemonSet Pods Not Ready - ${args.monitorName}`,
        incidentDescription: `A Kubernetes DaemonSet has had nodes without a ready pod of it for fifteen minutes: on those nodes its pod is missing, cannot start, or is not ready, so whatever it runs there - a log shipper, a network or storage plugin, a node agent - is not running. Common causes: the pod cannot be pulled or keeps crashing, it does not tolerate a taint on a new node, the node has no room for its requests, or the node itself is down. The affected namespace and DaemonSet are named under "Affected resource" below, with the describe command under "Start here".`,
        criteriaName:
          "DaemonSet Pods Not Ready - Desired > Ready for 15 minutes",
        criteriaDescription:
          "Triggers when a DaemonSet's count of nodes that should run its pod exceeds its count of nodes with a ready pod in every sample of a fifteen-minute window.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: 0,
      }),
    });
  },
};

const daemonSetUnavailableTemplate: KubernetesAlertTemplate = {
  /*
   * The `id` still says "unavailable" and deliberately stays that way: it
   * is the stable key the recommendation catalog and the
   * already-created-monitor diff match on
   * (MonitorRecommendationCatalog.buildRecommendationId), so renaming it
   * would orphan every monitor a user already created from this card.
   * Everything the user actually READS now says what the metric measures:
   * KubernetesMetricCatalog defines `k8s.daemonset.misscheduled_nodes` as
   * "nodes running a daemon pod that should not be running one", which is
   * the opposite of "nodes missing the daemon pod".
   */
  id: "k8s-daemonset-unavailable",
  name: "DaemonSet Misscheduled Nodes",
  summary: "A DaemonSet runs pods on nodes it no longer selects.",
  description:
    "Alert when a DaemonSet is running daemon pods on nodes that no longer match its node selector, affinity or taint tolerations. k8s.daemonset.misscheduled_nodes counts nodes that ARE running the pod but should NOT be — it is not the count of nodes that are missing the pod.",
  category: "Workload",
  severity: "Warning",
  workloadKind: "daemonset",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "misscheduled_nodes";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        metricName: "k8s.daemonset.misscheduled_nodes",
        metricAlias,
        resourceScope: KubernetesResourceScope.Workload,
        rollingTime: RollingTime.Past5Minutes,
        aggregationType: MetricsAggregationType.Max,
        /*
         * Per DaemonSet object: the incident names the DaemonSet, so each
         * one has to own its own alert instead of dedupeing behind
         * whichever DaemonSet in the cluster misscheduled first.
         */
        groupByAttributeKeys: [
          "resource.k8s.namespace.name",
          "resource.k8s.daemonset.name",
        ],
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 0,
        incidentTitle: `[K8s] DaemonSet Misscheduled Nodes - ${args.monitorName}`,
        incidentDescription: `A DaemonSet has daemon pods running on nodes that should not be running them, sustained across the monitoring window. This is usually a stale node selector, affinity rule or taint toleration left behind after a node pool change — the pods were scheduled under the old rules and have not been evicted. It is NOT the same as a DaemonSet missing from nodes that need it. The affected namespace and DaemonSet are named under "Affected resource" below, with the describe command under "Start here"; compare its spec against the current node labels and taints.`,
        criteriaName: "DaemonSet Misscheduled Nodes > 0",
        criteriaDescription:
          "Triggers when a DaemonSet reports at least one misscheduled node for every sample in the monitoring window.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.EqualTo,
        value: 0,
      }),
    });
  },
};

const nodeCpuRequestUtilizationTemplate: KubernetesAlertTemplate = {
  id: "k8s-node-cpu-request-utilization",
  name: "High Node CPU Request Commitment",
  summary: "Pods on a node request more than 90% of its CPU.",
  description:
    "Alert when a node's committed CPU requests exceed 90% of its allocatable CPU. Derived per node from summed container CPU requests over node allocatable CPU — both collected by default via the k8s_cluster receiver. A near-full node can't schedule new pods even if actual CPU usage is low.",
  category: "Node",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "node_cpu_request_utilization";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesRatioMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        numeratorMetricName: "k8s.container.cpu_request",
        denominatorMetricName: "k8s.node.allocatable_cpu",
        groupByAttributeKeys: ["resource.k8s.node.name"],
        numeratorAlias: "req_cpu",
        denominatorAlias: "alloc_cpu",
        resultAlias: metricAlias,
        resultLegend: "Node CPU Request Utilization (%)",
        resourceScope: KubernetesResourceScope.Node,
        rollingTime: RollingTime.Past5Minutes,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 90,
        incidentTitle: `[K8s] High Node CPU Request Commitment (>90%) - ${args.monitorName}`,
        incidentDescription: `A node's committed CPU requests have exceeded 90% of its allocatable CPU. The node is nearly full from a scheduling standpoint and may be unable to place new pods, even if current CPU usage is low. The affected node is named under "Affected resource" below; use the kubectl commands under "Start here" to list the pods it hosts and their CPU requests.`,
        criteriaName: "High CPU Request Commitment - Utilization > 90%",
        criteriaDescription:
          "Triggers when any node's summed container CPU requests exceed 90% of its allocatable CPU.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: 90,
      }),
    });
  },
};

const nodeMemoryRequestUtilizationTemplate: KubernetesAlertTemplate = {
  id: "k8s-node-memory-request-utilization",
  name: "High Node Memory Request Commitment",
  summary: "Pods on a node request more than 90% of its memory.",
  description:
    "Alert when a node's committed memory requests exceed 90% of its allocatable memory. Derived per node from summed container memory requests over node allocatable memory — both collected by default via the k8s_cluster receiver. A near-full node can't schedule new pods even if actual memory usage is low.",
  category: "Node",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "node_memory_request_utilization";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesRatioMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        numeratorMetricName: "k8s.container.memory_request",
        denominatorMetricName: "k8s.node.allocatable_memory",
        groupByAttributeKeys: ["resource.k8s.node.name"],
        numeratorAlias: "req_mem",
        denominatorAlias: "alloc_mem",
        resultAlias: metricAlias,
        resultLegend: "Node Memory Request Utilization (%)",
        resourceScope: KubernetesResourceScope.Node,
        rollingTime: RollingTime.Past5Minutes,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 90,
        incidentTitle: `[K8s] High Node Memory Request Commitment (>90%) - ${args.monitorName}`,
        incidentDescription: `A node's committed memory requests have exceeded 90% of its allocatable memory. The node is nearly full from a scheduling standpoint and may be unable to place new pods, even if current memory usage is low. The affected node is named under "Affected resource" below; use the kubectl commands under "Start here" to list the pods it hosts and their memory requests.`,
        criteriaName: "High Memory Request Commitment - Utilization > 90%",
        criteriaDescription:
          "Triggers when any node's summed container memory requests exceed 90% of its allocatable memory.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: 90,
      }),
    });
  },
};

/*
 * --- Autoscaling / limit-saturation templates ---
 *
 * These three close the detection gap for the classic "under-resourced
 * workload behind an autoscaler" failure: limits are set too low, so the
 * containers sit pinned against them (OOMKilled on memory, CFS-throttled
 * on CPU), the resulting latency/restarts drive the HPA up, and the HPA
 * fills the cluster until nodes go NotReady.
 *
 * The node-side templates above catch the END of that chain (high node
 * CPU/memory, NotReady, pending pods) — by which point the RCA is several
 * hops from the cause. These catch the START: the HPA running out of
 * headroom, and the containers pinned at their own limits.
 *
 * All three are grouped by the ClickHouse-stored `resource.`-prefixed
 * attribute. The HPA one is a ratio (there is no ready-made
 * current/max series); the two pod-limit ones read the kubeletstats
 * receiver's own `k8s.pod.*_limit_utilization` family directly, which is
 * enabled by default in the shipped chart and — unlike a hand-built ratio
 * against `k8s.container.*_limit` — divides by the SUM of a pod's
 * container limits rather than their mean.
 */

const hpaAtMaxReplicasTemplate: KubernetesAlertTemplate = {
  id: "k8s-hpa-at-max-replicas",
  name: "HPA Saturated at Max Replicas",
  summary:
    "An autoscaler has scaled up to 90% or more of its maximum replicas.",
  description:
    "Alert when a HorizontalPodAutoscaler has scaled above its minReplicas and runs at 90% or more of its maxReplicas. Computed per HPA as k8s.hpa.current_replicas ÷ k8s.hpa.max_replicas × 100, while k8s.hpa.current_replicas is above k8s.hpa.min_replicas — an HPA whose floor is already within 10% of its ceiling sits there at idle, and is not saturated. An HPA at its ceiling has no headroom left: load it cannot absorb by scaling turns straight into latency and errors, and a workload that reaches the ceiling and stays there is usually under-resourced per pod rather than genuinely at capacity.",
  category: "Workload",
  severity: "Critical",
  /*
   * Its metrics carry the HPA's own name, not the name of what it scales
   * (KUBERNETES_HPA_KIND), so a Workload Name is read as the HPA's.
   */
  workloadKind: "hpa",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "hpa_replica_saturation";
    const aboveMinAlias: string = "hpa_replicas_above_min";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMultiQueryMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        /*
         * ONE series per HPA on every query (they are the same object's
         * status/spec fields, from the same k8s_cluster scrape), so Avg
         * gives the representative per-minute value independent of scrape
         * count. See buildKubernetesRatioMonitorConfig.
         */
        queries: [
          {
            alias: "current_replicas",
            metricName: "k8s.hpa.current_replicas",
            aggregationType: MetricsAggregationType.Avg,
          },
          {
            alias: "max_replicas",
            metricName: "k8s.hpa.max_replicas",
            aggregationType: MetricsAggregationType.Avg,
          },
          {
            alias: "min_replicas",
            metricName: "k8s.hpa.min_replicas",
            aggregationType: MetricsAggregationType.Avg,
          },
        ],
        formulas: [
          {
            alias: metricAlias,
            legend: "HPA Replica Saturation (%)",
            formula: "(current_replicas / max_replicas) * 100",
            legendUnit: "%",
          },
          {
            /*
             * How far the HPA has scaled above its floor. An HPA with
             * minReplicas 9 and maxReplicas 10 is at 90% of its ceiling
             * while idle, and the ratio alone paged on it forever; with
             * minReplicas = maxReplicas it cannot scale at all. Requiring
             * current > min keeps both out: the HPA must have scaled up
             * to get there.
             */
            alias: aboveMinAlias,
            legend: "HPA Replicas Above Minimum",
            formula: "current_replicas - min_replicas",
            legendUnit: "",
          },
        ],
        groupByAttributeKeys: [
          "resource.k8s.namespace.name",
          "resource.k8s.hpa.name",
        ],
        resourceScope: KubernetesResourceScope.Workload,
        rollingTime: RollingTime.Past5Minutes,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThanOrEqualTo,
        value: 90,
        // Both must hold for the SAME HPA (evaluated per series).
        filterCondition: FilterCondition.All,
        additionalFilters: [
          {
            metricAlias: aboveMinAlias,
            filterType: FilterType.GreaterThan,
            value: 0,
          },
        ],
        incidentTitle: `[K8s] HPA Saturated at Max Replicas (>=90%) - ${args.monitorName}`,
        incidentDescription: `A HorizontalPodAutoscaler has scaled up to 90% or more of its maxReplicas and has effectively no scaling headroom left. Any further load cannot be absorbed by scaling out, so it will surface as latency and errors instead. Check whether the workload is genuinely at capacity or whether its per-pod CPU/memory limits are set too low — an under-resourced pod gets throttled or OOMKilled, which inflates the metric the HPA scales on and drives it to the ceiling. The affected namespace and HorizontalPodAutoscaler are named under "Affected resource" below, with the describe command under "Start here" for its target and current-vs-max replicas.`,
        criteriaName:
          "HPA Saturation - Current/Max Replicas >= 90%, above minReplicas",
        criteriaDescription:
          "Triggers when an HPA's current replica count stays at 90% or more of its maxReplicas, and above its minReplicas, for every sample in the monitoring window. An HPA that sits at its floor never fires, however close the floor is to the ceiling.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThan,
        value: 90,
        /*
         * Either clears it (the builder default, Any): it scaled back below
         * the dead band, or back down to its floor.
         */
        additionalFilters: [
          {
            metricAlias: aboveMinAlias,
            filterType: FilterType.LessThanOrEqualTo,
            value: 0,
          },
        ],
      }),
    });
  },
};

const podMemoryLimitSaturationTemplate: KubernetesAlertTemplate = {
  id: "k8s-pod-memory-limit-saturation",
  name: "Pod Memory Saturating Container Limit",
  summary: "A pod uses more than 90% of its memory limit.",
  description:
    "Alert when a pod is using more than 90% of its container memory limit, read straight from the kubeletstats receiver's own k8s.pod.memory_limit_utilization — which divides the pod's usage by the SUM of its containers' limits, so a pod with a sidecar is measured correctly. Note the kubelet's pod memory figure includes reclaimable page cache, so a file-heavy workload can sit high here without ever being OOMKilled: treat this as approaching the limit, not about to be killed.",
  category: "Workload",
  severity: "Critical",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "pod_memory_limit_saturation";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        /*
         * The agent enables this family by DEFAULT:
         * HelmChart/Public/kubernetes-agent/templates/configmap-daemonset.yaml
         * ("Saturation metrics — CPU/memory as a percentage of pod
         * limit/request") turns on k8s.pod.memory_limit_utilization inside
         * the existing kubeletstats receiver, gated on
         * `kubeletstats.utilizationMetrics.enabled`, which values.yaml sets
         * to `true`. No extra scrape.
         *
         * It replaces a cross-receiver ratio of `k8s.pod.memory.usage`
         * (kubeletstats, one series per POD) over
         * `k8s.container.memory_limit` (k8s_cluster, one series per
         * CONTAINER), which this template's own comment conceded took the
         * MEAN container limit for a multi-container pod — so any pod with
         * a sidecar over-reported its saturation by roughly its container
         * count — and which joined its two halves by series fingerprint
         * across two independent scrape cycles, a join that fails silently
         * rather than loudly.
         */
        metricName: "k8s.pod.memory_limit_utilization",
        metricAlias,
        /*
         * kubeletstats reports this family with UCUM unit "1" (a 0-1
         * fraction). Declaring "%" here makes MetricResultUnitConverter
         * scale it to 0-100 before the threshold below is compared, and
         * costs nothing if a collector ever reports it as "%" already.
         */
        legendUnit: "%",
        resourceScope: KubernetesResourceScope.Pod,
        rollingTime: RollingTime.Past5Minutes,
        /*
         * ONE series per pod, so Max is "the worst sample in this minute"
         * rather than a mean that hides a spike against the limit.
         */
        aggregationType: MetricsAggregationType.Max,
        groupByAttributeKeys: [
          "resource.k8s.namespace.name",
          "resource.k8s.pod.name",
        ],
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 90,
        incidentTitle: `[K8s] Pod Memory Saturating Container Limit (>90%) - ${args.monitorName}`,
        incidentDescription: `A pod is using more than 90% of its container memory limit, sustained across the monitoring window. The kubelet's pod memory figure includes page cache the kernel reclaims under pressure, so this is "approaching the limit" rather than a guarantee that an OOMKill is imminent — but a pod that stays here is either under-limited for its real working set or leaking, and it is the cause-side signal for the CrashLoopBackOff and restart storms that follow. The affected namespace and pod are named under "Affected resource" below, with the kubectl commands to read its limits and current usage under "Start here".`,
        criteriaName: "Pod Memory Saturation - Usage/Limit > 90%",
        criteriaDescription:
          "Triggers when any pod's memory usage exceeds 90% of its container memory limit.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: 90,
      }),
    });
  },
};

const podCpuLimitSaturationTemplate: KubernetesAlertTemplate = {
  id: "k8s-pod-cpu-limit-saturation",
  name: "Pod CPU Saturating Container Limit",
  summary: "A pod uses more than 90% of its CPU limit, so it is throttled.",
  description:
    "Alert when a pod is using more than 90% of its container CPU limit — the point at which the kernel's CFS quota starts throttling it. Read from the kubeletstats receiver's own k8s.pod.cpu_limit_utilization, which divides the pod's CPU by the SUM of its containers' limits, so a pod with a sidecar is not measured against the mean of its containers' limits. A throttled pod gets slower, not louder — behind an HPA that reads CPU, throttling drives the replica count up while every pod stays equally starved.",
  category: "Workload",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "pod_cpu_limit_saturation";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        // See the memory template above for why this replaces the ratio.
        metricName: "k8s.pod.cpu_limit_utilization",
        metricAlias,
        legendUnit: "%",
        resourceScope: KubernetesResourceScope.Pod,
        rollingTime: RollingTime.Past5Minutes,
        aggregationType: MetricsAggregationType.Max,
        groupByAttributeKeys: [
          "resource.k8s.namespace.name",
          "resource.k8s.pod.name",
        ],
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: 90,
        incidentTitle: `[K8s] Pod CPU Saturating Container Limit (>90%) - ${args.monitorName}`,
        incidentDescription: `A pod's CPU usage has exceeded 90% of its configured container CPU limit and is being throttled by the kernel's CFS quota. Throttling is silent — the pod does not crash, it just gets slower, so this usually surfaces as request latency rather than as an error. If the workload sits behind a CPU-based HorizontalPodAutoscaler, throttling also inflates the metric the HPA scales on, so the autoscaler adds replicas that are each equally starved. Check whether the CPU limit is set too low for the workload rather than adding replicas.`,
        criteriaName: "Pod CPU Saturation - Usage/Limit > 90%",
        criteriaDescription:
          "Triggers when any pod's CPU usage exceeds 90% of its container CPU limit.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: 90,
      }),
    });
  },
};

/*
 * --- Cost templates (#9548) ---
 *
 * They read the metrics OneUptime writes from the cost agent's hourly
 * allocations (Common/Types/Kubernetes/KubernetesCostMetrics): one point per
 * hour, stamped at the hour's start and written about an hour after it
 * closes. So each watches the past day, a window of 24 points, and sums
 * them - a day's cost is the sum of its hours. The newest hour or two are
 * still on their way when the window is read, so "the past day" is about 22
 * hours of cost; a budget is set with that in mind.
 *
 * The two budgets are absolute, like Database Size Above Budget: 100 a day
 * for the cluster and 20 for a namespace, in the cluster's currency (USD
 * unless the agent says otherwise) - a starting point to set to your own.
 * The idle share is relative, and its 40% is where the Costs page's Idle %
 * tile turns red.
 *
 * Cost monitoring is on by default in the agent, except on the gke-autopilot
 * and eks-fargate presets: there, or with cost.enabled=false, these
 * templates find no data.
 */
export const KUBERNETES_CLUSTER_DAILY_COST_BUDGET: number = 100;
export const KUBERNETES_NAMESPACE_DAILY_COST_BUDGET: number = 20;
export const KUBERNETES_IDLE_COST_SHARE_THRESHOLD: number = 40;

const clusterDailyCostTemplate: KubernetesAlertTemplate = {
  id: "k8s-cluster-daily-cost",
  name: "Cluster Daily Cost Over Budget",
  summary: `The cluster costs more than ${KUBERNETES_CLUSTER_DAILY_COST_BUDGET} a day: a starting budget to set to your own.`,
  description: `Alert when what the cluster cost over the past day passes a budget, ${KUBERNETES_CLUSTER_DAILY_COST_BUDGET} in the cluster's currency (USD unless the cost agent says otherwise) until you set your own. Sums oneuptime.kubernetes.cost.total, what each hour cost, idle capacity included, as the cluster's cost engine priced it. An hour's cost arrives about an hour after it closes, so the window holds about the last 22 hours. Needs the Kubernetes agent's cost monitoring (off by default; enable with cost.enabled=true, cost.enabled=auto, or profile=full; stays off on gke-autopilot and eks-fargate under auto).`,
  category: "Cost",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "cluster_cost";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMultiQueryMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        queries: [
          {
            alias: metricAlias,
            title: "Cluster Cost",
            metricName: KubernetesCostMetric.Total,
            // Each point is one hour's cost: added up, not averaged.
            aggregationType: MetricsAggregationType.Sum,
          },
        ],
        formulas: [],
        // One series, the cluster's, which the alert then names.
        groupByAttributeKeys: ["resource.k8s.cluster.name"],
        resourceScope: KubernetesResourceScope.Cluster,
        rollingTime: RollingTime.Past1Hours,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: KUBERNETES_CLUSTER_DAILY_COST_BUDGET,
        // A day's cost is the sum of its hours.
        metricAggregationType: EvaluateOverTimeType.Sum,
        incidentTitle: `[K8s] Cluster Daily Cost Over Budget (>${KUBERNETES_CLUSTER_DAILY_COST_BUDGET} a day) - ${args.monitorName}`,
        incidentDescription: `What the cluster cost over the past day has passed its budget. Open the cluster's Costs page for what drove it - the namespaces and workloads that cost the most, how much was idle capacity, and the Right-Sizing card's requests to shrink. A deliberate scale-up only needs a new budget.`,
        criteriaName: `Cluster Daily Cost - Past Day > ${KUBERNETES_CLUSTER_DAILY_COST_BUDGET}`,
        criteriaDescription:
          "Triggers when the cluster's cost summed over the past day passes the budget.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: KUBERNETES_CLUSTER_DAILY_COST_BUDGET,
        // Must match the unhealthy side: a sum of hourly costs.
        metricAggregationType: EvaluateOverTimeType.Sum,
      }),
    });
  },
};

const namespaceDailyCostTemplate: KubernetesAlertTemplate = {
  id: "k8s-namespace-daily-cost",
  name: "Namespace Daily Cost Over Budget",
  summary: `A namespace costs more than ${KUBERNETES_NAMESPACE_DAILY_COST_BUDGET} a day: a starting budget to set to your own.`,
  description: `Alert when what a namespace cost over the past day passes a budget, ${KUBERNETES_NAMESPACE_DAILY_COST_BUDGET} in the cluster's currency (USD unless the cost agent says otherwise) until you set your own. Sums oneuptime.kubernetes.cost.workload, what each workload cost each hour, per namespace: idle capacity is never charged to one. An hour's cost arrives about an hour after it closes, so the window holds about the last 22 hours. One incident per namespace; a Namespace scope watches only the one you name. Needs the Kubernetes agent's cost monitoring (off by default; enable with cost.enabled=true, cost.enabled=auto, or profile=full; stays off on gke-autopilot and eks-fargate under auto).`,
  category: "Cost",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "namespace_cost";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMultiQueryMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        queries: [
          {
            alias: metricAlias,
            title: "Namespace Cost",
            metricName: KubernetesCostMetric.Workload,
            /*
             * Sum WITHIN each namespace: its workloads' costs in the hour,
             * which the criteria then add up over the day.
             */
            aggregationType: MetricsAggregationType.Sum,
          },
        ],
        formulas: [],
        // Per namespace: one over budget must not hide the next.
        groupByAttributeKeys: ["resource.k8s.namespace.name"],
        resourceScope: KubernetesResourceScope.Namespace,
        rollingTime: RollingTime.Past1Hours,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: KUBERNETES_NAMESPACE_DAILY_COST_BUDGET,
        metricAggregationType: EvaluateOverTimeType.Sum,
        incidentTitle: `[K8s] Namespace Daily Cost Over Budget (>${KUBERNETES_NAMESPACE_DAILY_COST_BUDGET} a day) - ${args.monitorName}`,
        incidentDescription: `What a namespace cost over the past day has passed its budget. The namespace is named under "Affected resource" below. Its row on the cluster's Costs page splits the cost into CPU, memory and storage, and Spend by Workload shows which of its workloads drove it; the Right-Sizing card lists the requests to shrink.`,
        criteriaName: `Namespace Daily Cost - Past Day > ${KUBERNETES_NAMESPACE_DAILY_COST_BUDGET}`,
        criteriaDescription:
          "Triggers when a namespace's cost summed over the past day passes the budget.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: KUBERNETES_NAMESPACE_DAILY_COST_BUDGET,
        metricAggregationType: EvaluateOverTimeType.Sum,
      }),
    });
  },
};

const highIdleCostTemplate: KubernetesAlertTemplate = {
  id: "k8s-high-idle-cost",
  name: "High Idle Spend",
  summary: `More than ${KUBERNETES_IDLE_COST_SHARE_THRESHOLD}% of what the cluster cost over the past day was idle capacity.`,
  description: `Alert when more than ${KUBERNETES_IDLE_COST_SHARE_THRESHOLD}% of the cluster's cost over the past day paid for capacity no workload used. Divides oneuptime.kubernetes.cost.idle, node capacity nothing requested or used plus cost the engine could not allocate, by oneuptime.kubernetes.cost.total, hour by hour, and averages the hours. ${KUBERNETES_IDLE_COST_SHARE_THRESHOLD}% is where the Costs page's Idle % turns red. Fewer or smaller nodes, or a cluster autoscaler that scales down, bring it down. Needs the Kubernetes agent's cost monitoring (off by default; enable with cost.enabled=true, cost.enabled=auto, or profile=full; stays off on gke-autopilot and eks-fargate under auto).`,
  category: "Cost",
  severity: "Warning",
  getMonitorStep: (args: KubernetesAlertTemplateArgs): MonitorStep => {
    const metricAlias: string = "idle_cost_share";

    return buildKubernetesMonitorStep({
      kubernetesMonitor: buildKubernetesMultiQueryMonitorConfig({
        clusterIdentifier: args.clusterIdentifier,
        queries: [
          {
            alias: "idle_cost",
            title: "Idle Cost",
            metricName: KubernetesCostMetric.Idle,
            aggregationType: MetricsAggregationType.Sum,
          },
          {
            alias: "cluster_cost",
            title: "Cluster Cost",
            metricName: KubernetesCostMetric.Total,
            aggregationType: MetricsAggregationType.Sum,
          },
        ],
        formulas: [
          {
            alias: metricAlias,
            legend: "Idle Share",
            formula: "(idle_cost / cluster_cost) * 100",
            legendUnit: "%",
          },
        ],
        /*
         * Both metrics are written with the cluster's name, in the same
         * window, so the two halves of the share meet on it.
         */
        groupByAttributeKeys: ["resource.k8s.cluster.name"],
        resourceScope: KubernetesResourceScope.Cluster,
        rollingTime: RollingTime.Past1Hours,
      }),
      offlineCriteriaInstance: buildOfflineCriteriaInstance({
        offlineMonitorStatusId: args.offlineMonitorStatusId,
        incidentSeverityId: args.defaultIncidentSeverityId,
        alertSeverityId: args.defaultAlertSeverityId,
        monitorName: args.monitorName,
        metricAlias,
        filterType: FilterType.GreaterThan,
        value: KUBERNETES_IDLE_COST_SHARE_THRESHOLD,
        // The share of each hour, averaged over the day.
        metricAggregationType: EvaluateOverTimeType.Average,
        incidentTitle: `[K8s] High Idle Spend (>${KUBERNETES_IDLE_COST_SHARE_THRESHOLD}%) - ${args.monitorName}`,
        incidentDescription: `More than ${KUBERNETES_IDLE_COST_SHARE_THRESHOLD}% of what the cluster cost over the past day paid for node capacity that no workload requested or used. Look at the cluster's Nodes page for nodes with little scheduled on them, check that a cluster autoscaler can scale down, and right-size node pools whose machines are larger than the pods on them need.`,
        criteriaName: `High Idle Spend - Idle Share > ${KUBERNETES_IDLE_COST_SHARE_THRESHOLD}%`,
        criteriaDescription:
          "Triggers when idle capacity is more than the threshold's share of the cluster's cost over the past day.",
      }),
      onlineCriteriaInstance: buildOnlineCriteriaInstance({
        onlineMonitorStatusId: args.onlineMonitorStatusId,
        metricAlias,
        filterType: FilterType.LessThanOrEqualTo,
        value: KUBERNETES_IDLE_COST_SHARE_THRESHOLD,
        metricAggregationType: EvaluateOverTimeType.Average,
      }),
    });
  },
};

export function getAllKubernetesAlertTemplates(): Array<KubernetesAlertTemplate> {
  return [
    clusterStoppedReportingTemplate,
    crashLoopBackOffTemplate,
    podPendingTemplate,
    nodeNotReadyTemplate,
    nodePressureTemplate,
    highCpuTemplate,
    highMemoryTemplate,
    deploymentReplicaMismatchTemplate,
    statefulSetReplicaMismatchTemplate,
    jobFailuresTemplate,
    etcdNoLeaderTemplate,
    apiServerThrottlingTemplate,
    schedulerBacklogTemplate,
    highDiskUsageTemplate,
    nodeImageDiskAlmostFullTemplate,
    pvcAlmostFullTemplate,
    daemonSetPodsNotReadyTemplate,
    daemonSetUnavailableTemplate,
    nodeCpuRequestUtilizationTemplate,
    nodeMemoryRequestUtilizationTemplate,
    hpaAtMaxReplicasTemplate,
    podMemoryLimitSaturationTemplate,
    podCpuLimitSaturationTemplate,
    clusterDailyCostTemplate,
    namespaceDailyCostTemplate,
    highIdleCostTemplate,
  ];
}

export function getKubernetesAlertTemplatesByCategory(
  category: KubernetesAlertTemplateCategory,
): Array<KubernetesAlertTemplate> {
  return getAllKubernetesAlertTemplates().filter(
    (template: KubernetesAlertTemplate) => {
      return template.category === category;
    },
  );
}

export function getKubernetesAlertTemplateById(
  id: string,
): KubernetesAlertTemplate | undefined {
  return getAllKubernetesAlertTemplates().find(
    (template: KubernetesAlertTemplate) => {
      return template.id === id;
    },
  );
}

/*
 * The template a NEW Kubernetes monitor starts on: the cluster going silent.
 * It is the one template that still speaks when every other one has stopped
 * being evaluated, and it has no threshold to tune.
 */
export function getKubernetesDefaultAlertTemplateId(): string {
  return clusterStoppedReportingTemplate.id;
}
