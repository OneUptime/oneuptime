import {
  KubernetesAlertTemplate,
  KubernetesAlertTemplateArgs,
  getAllKubernetesAlertTemplates,
  getKubernetesAlertTemplateById,
} from "../../../Types/Monitor/KubernetesAlertTemplates";
import {
  KubernetesMetricDefinition,
  getKubernetesMetricByMetricName,
} from "../../../Types/Monitor/KubernetesMetricCatalog";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import { hasRecoveryDeadBand } from "./Utils/RecommendationCriteriaAssertions";
import { AGENT_EMITTED_METRIC_NAMES } from "./Utils/KubernetesAgentEmittedMetrics";
import MonitorStepKubernetesMonitor, {
  KubernetesResourceScope,
  MonitorStepKubernetesMonitorUtil,
} from "../../../Types/Monitor/MonitorStepKubernetesMonitor";
import MetricsAggregationType from "../../../Types/Metrics/MetricsAggregationType";
import {
  EvaluateOverTimeType,
  FilterType,
} from "../../../Types/Monitor/CriteriaFilter";
import RollingTime from "../../../Types/RollingTime/RollingTime";
import ObjectID from "../../../Types/ObjectID";
import {
  SamplesByAlias,
  evaluateTemplateCriteria,
} from "./Utils/TemplateCriteriaEvaluation";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import * as fs from "fs";
import * as path from "path";
import {
  KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS,
  KUBERNETES_STORAGE_USAGE_THRESHOLDS,
} from "../../../Types/Kubernetes/KubernetesStorageHealth";
import { DEFAULT_STORAGE_USAGE_THRESHOLDS } from "../../../Utils/Storage/StorageUsage";
import { getRecoveryThreshold } from "../../../Types/Monitor/Recommendation/RecommendationCriteriaBuilder";

/*
 * How the Kubernetes agent's chart names its renamed collector components
 * (#9930): by a variable its collector templates declare from
 * kubernetes-agent.componentType (_helpers.tpl), which is each component's
 * type as the agent's collector knows it: cumulative_to_delta and
 * k8s_attributes on the collector the chart pins, cumulativetodelta and
 * k8sattributes before their renames. The chart's own tests pin both names.
 */
const CUMULATIVE_TO_DELTA: string = "{{ $cumulativeToDelta }}";
const K8S_ATTRIBUTES: string = "{{ $k8sAttributes }}";

/*
 * These tests lock in the subtle, easy-to-regress decisions in the
 * per-series ratio alert templates (node request/usage utilization, plus
 * the autoscaling and container-limit saturation templates):
 *
 *   1. Group-by uses the ClickHouse-stored `resource.`-prefixed attribute
 *      name (`resource.k8s.node.name`), not the bare `k8s.node.name`.
 *      OneUptime stamps OTel resource attributes with a `resource.` prefix
 *      at ingest, so the bare key would match nothing and collapse every
 *      node into one mislabeled series. The key SET differs per template —
 *      the HPA template groups per namespace+HPA and the pod-limit
 *      templates per namespace+pod — so each case carries its own
 *      expected set, and both queries must carry exactly that set or the
 *      formula's fingerprint join silently finds nothing.
 *
 *      Namespace is in those sets because a Kubernetes object name is
 *      unique only within a namespace, and because the set is also what
 *      the resulting alert can NAME (see SeriesLabelDisplay). Node is
 *      deliberately NOT: kubeletstats always carries it but the
 *      k8s_cluster side only gets it from the best-effort k8sattributes
 *      processor, and a key only one side carries breaks the join.
 *
 *   2. The aggregation differs by numerator shape:
 *        - Request utilization sums MANY container series per node, and both
 *          metrics come from the same `k8s_cluster` scrape, so `Sum` on both
 *          sides totals the containers and the scrape multiple cancels.
 *        - Usage utilization has ONE series per node, and numerator
 *          (kubeletstats) and denominator (k8s_cluster) come from different
 *          receivers, so `Avg` on both sides gives the correct per-minute
 *          ratio regardless of each receiver's scrape count.
 *        - The HPA saturation ratio is `Avg` (one series per HPA on both
 *          sides). The two POD-LIMIT saturation templates are no longer
 *          ratios at all — they read the kubeletstats receiver's own
 *          `k8s.pod.*_limit_utilization` family, which divides by the SUM
 *          of a pod's container limits instead of the mean a hand-built
 *          ratio against `k8s.container.*_limit` produced. They are
 *          covered by SINGLE_QUERY_SATURATION below.
 *
 *   3. The criteria reference the FORMULA alias (the computed percentage),
 *      not a raw query alias.
 *
 *   4. The unhealthy and healthy criteria PARTITION the value range — no
 *      gap (a value that matches neither leaves the monitor stuck in its
 *      previous status) and no overlap (a value that matches both makes the
 *      resulting status depend on evaluation order).
 */

interface RatioTemplateCase {
  id: string;
  numerator: string;
  denominator: string;
  numAlias: string;
  denAlias: string;
  resultAlias: string;
  aggregation: MetricsAggregationType;
  threshold: number;
  /*
   * The full group-by key SET, in order. Both queries must carry exactly
   * this, or the two halves of the ratio hash to fingerprints that never
   * meet and the formula silently evaluates against an empty operand.
   */
  groupBy: Array<string>;
  /*
   * Only set when the template overrides the builder's default
   * `(num / den) * 100`. Node disk usage is the one case: kubeletstats
   * gives no node capacity series this repo ingests, so the percentage
   * is `used / (used + available)`.
   */
  formula?: string | undefined;
  /*
   * Only set where a template recovers at a line of its own rather than the
   * shared dead band: the node disk templates recover at 80%, where the
   * kubelet's image garbage collection brings a disk down to (#10057).
   */
  recoveryValue?: number | undefined;
}

const RATIO_TEMPLATES: Array<RatioTemplateCase> = [
  // Request utilization — Sum/Sum (numerator totals many containers per node).
  {
    id: "k8s-node-cpu-request-utilization",
    numerator: "k8s.container.cpu_request",
    denominator: "k8s.node.allocatable_cpu",
    numAlias: "req_cpu",
    denAlias: "alloc_cpu",
    resultAlias: "node_cpu_request_utilization",
    aggregation: MetricsAggregationType.Sum,
    threshold: 90,
    groupBy: ["resource.k8s.node.name"],
  },
  {
    id: "k8s-node-memory-request-utilization",
    numerator: "k8s.container.memory_request",
    denominator: "k8s.node.allocatable_memory",
    numAlias: "req_mem",
    denAlias: "alloc_mem",
    resultAlias: "node_memory_request_utilization",
    aggregation: MetricsAggregationType.Sum,
    threshold: 90,
    groupBy: ["resource.k8s.node.name"],
  },
  /*
   * Node disk fill — Avg/Avg, with a formula of its own. Bytes compared to
   * 90 once fired on every node forever; the percentage is the node's root
   * filesystem's used share of its capacity, from the same kubeletstats node
   * scrape - the kubelet's own reading for its evictions (nodefs.available),
   * and how the Nodes list and Needs attention read a node's disk (#9645).
   */
  {
    id: "k8s-high-disk-usage",
    numerator: "k8s.node.filesystem.available",
    denominator: "k8s.node.filesystem.capacity",
    numAlias: "free_disk",
    denAlias: "capacity_disk",
    resultAlias: "disk_usage",
    aggregation: MetricsAggregationType.Avg,
    // Where the kubelet starts evicting pods from a disk that holds the images (#10057).
    threshold: 85,
    groupBy: ["resource.k8s.node.name"],
    formula: "((capacity_disk - free_disk) / capacity_disk) * 100",
    recoveryValue: 80,
  },
  /*
   * A node's image disk fill (#9843) — Avg/Avg, one series per running
   * container, every one of a node the same filesystem (the one its
   * writable layer lives on), from the same kubeletstats container scrape.
   * Used is capacity minus available, as the root filesystem's.
   */
  {
    id: "k8s-node-image-disk-almost-full",
    numerator: "container.filesystem.available",
    denominator: "container.filesystem.capacity",
    numAlias: "free_image_disk",
    denAlias: "capacity_image_disk",
    resultAlias: "image_disk_usage",
    aggregation: MetricsAggregationType.Avg,
    threshold: 85,
    groupBy: ["resource.k8s.node.name"],
    formula:
      "((capacity_image_disk - free_image_disk) / capacity_image_disk) * 100",
    recoveryValue: 80,
  },
  /*
   * A claim's fill — Avg/Avg, one series per pod that mounts the claim,
   * every one the same filesystem, from the same kubeletstats volume scrape.
   * Used is capacity minus available, as the claims list reads it.
   */
  {
    id: "k8s-pvc-almost-full",
    numerator: "k8s.volume.available",
    denominator: "k8s.volume.capacity",
    numAlias: "free_bytes",
    denAlias: "capacity_bytes",
    resultAlias: "pvc_usage",
    aggregation: MetricsAggregationType.Avg,
    threshold: 90,
    groupBy: [
      "resource.k8s.namespace.name",
      "resource.k8s.persistentvolumeclaim.name",
    ],
    formula: "((capacity_bytes - free_bytes) / capacity_bytes) * 100",
  },
  // Usage utilization — Avg/Avg (one series per node, cross-receiver).
  {
    id: "k8s-high-cpu",
    numerator: "k8s.node.cpu.usage",
    denominator: "k8s.node.allocatable_cpu",
    numAlias: "used_cpu",
    denAlias: "alloc_cpu",
    resultAlias: "node_cpu_utilization",
    aggregation: MetricsAggregationType.Avg,
    threshold: 90,
    groupBy: ["resource.k8s.node.name"],
  },
  {
    id: "k8s-high-memory",
    /*
     * The working set, not `k8s.node.memory.usage`: usage counts page cache
     * the kernel reclaims, so a node full of cache read near 100%.
     */
    numerator: "k8s.node.memory.working_set",
    denominator: "k8s.node.allocatable_memory",
    numAlias: "used_mem",
    denAlias: "alloc_mem",
    resultAlias: "node_memory_utilization",
    aggregation: MetricsAggregationType.Avg,
    threshold: 85,
    groupBy: ["resource.k8s.node.name"],
  },
  /*
   * The HPA saturation template used to be here as a plain ratio. It is a
   * three-query monitor now (current, max AND min replicas), so an HPA that
   * idles at a floor within 10% of its ceiling does not page - see the
   * "HPA Saturated at Max Replicas" suite below.
   */
];

/*
 * The two container-limit saturation templates, which read the
 * kubeletstats receiver's OWN saturation family instead of rebuilding it.
 *
 * They were ratios of `k8s.pod.<x>.usage` (kubeletstats, one series per
 * POD) over `k8s.container.<x>_limit` (k8s_cluster, one series per
 * CONTAINER) joined by series fingerprint across two independent scrape
 * cycles. That had two defects this table exists to keep fixed:
 *
 *   - `Avg` over a per-container denominator takes the MEAN container
 *     limit, not their sum, so every pod with a sidecar over-reported its
 *     saturation by roughly its container count.
 *   - a cross-receiver fingerprint join fails SILENTLY: the formula
 *     evaluates against an empty operand and the monitor simply stops
 *     alerting.
 */
interface SingleQuerySaturationCase {
  id: string;
  metricName: string;
  metricAlias: string;
  aggregation: MetricsAggregationType;
  threshold: number;
  groupBy: Array<string>;
}

const SINGLE_QUERY_SATURATION: Array<SingleQuerySaturationCase> = [
  {
    id: "k8s-pod-memory-limit-saturation",
    metricName: "k8s.pod.memory_limit_utilization",
    metricAlias: "pod_memory_limit_saturation",
    aggregation: MetricsAggregationType.Max,
    threshold: 90,
    groupBy: ["resource.k8s.namespace.name", "resource.k8s.pod.name"],
  },
  {
    id: "k8s-pod-cpu-limit-saturation",
    metricName: "k8s.pod.cpu_limit_utilization",
    metricAlias: "pod_cpu_limit_saturation",
    aggregation: MetricsAggregationType.Max,
    threshold: 90,
    groupBy: ["resource.k8s.namespace.name", "resource.k8s.pod.name"],
  },
];

function buildArgs(): KubernetesAlertTemplateArgs {
  return {
    clusterIdentifier: "prod-cluster",
    onlineMonitorStatusId: ObjectID.generate(),
    offlineMonitorStatusId: ObjectID.generate(),
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
    monitorName: "Test Monitor",
  };
}

function getKubernetesMonitor(step: MonitorStep): MonitorStepKubernetesMonitor {
  const kubernetesMonitor: MonitorStepKubernetesMonitor | undefined =
    step.data?.kubernetesMonitor;
  if (!kubernetesMonitor) {
    throw new Error("kubernetesMonitor missing from monitor step");
  }
  return kubernetesMonitor;
}

describe("KubernetesAlertTemplates - per-series ratio templates", () => {
  test("all ratio templates are registered", () => {
    const ids: Array<string> = getAllKubernetesAlertTemplates().map(
      (t: KubernetesAlertTemplate) => {
        return t.id;
      },
    );
    for (const tc of RATIO_TEMPLATES) {
      expect(ids).toContain(tc.id);
    }
  });

  test.each(RATIO_TEMPLATES)(
    "$id is a ($aggregation/$aggregation) ratio keyed on $groupBy",
    (tc: RatioTemplateCase) => {
      const template: KubernetesAlertTemplate | undefined =
        getKubernetesAlertTemplateById(tc.id);
      expect(template).toBeDefined();

      const step: MonitorStep = template!.getMonitorStep(buildArgs());
      const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(step);

      const queryConfigs: Array<any> = monitor.metricViewConfig
        .queryConfigs as Array<any>;
      const formulaConfigs: Array<any> = monitor.metricViewConfig
        .formulaConfigs as Array<any>;

      // Two queries (numerator + denominator) and one formula.
      expect(queryConfigs).toHaveLength(2);
      expect(formulaConfigs).toHaveLength(1);

      const [numerator, denominator] = queryConfigs;

      // Metric names.
      expect(numerator.metricQueryData.filterData.metricName).toBe(
        tc.numerator,
      );
      expect(denominator.metricQueryData.filterData.metricName).toBe(
        tc.denominator,
      );

      /*
       * Decision (2): both sides use the same aggregation — Sum for request
       * utilization (totals containers, cancels scrape factor) or Avg for
       * usage utilization (one series per node, cross-receiver).
       */
      expect(numerator.metricQueryData.filterData.aggegationType).toBe(
        tc.aggregation,
      );
      expect(denominator.metricQueryData.filterData.aggegationType).toBe(
        tc.aggregation,
      );

      /*
       * Decision (1): group by the resource-prefixed attribute on BOTH
       * queries so the per-series fingerprints line up for the formula join.
       */
      expect(numerator.metricQueryData.groupByAttributeKeys).toEqual(
        tc.groupBy,
      );
      expect(denominator.metricQueryData.groupByAttributeKeys).toEqual(
        tc.groupBy,
      );

      for (const key of tc.groupBy) {
        // The `resource.` prefix is load-bearing — a bare OTel key matches nothing.
        expect(key.startsWith("resource.")).toBe(true);
      }

      // Formula divides numerator by denominator and scales to a percentage.
      expect(formulaConfigs[0].metricFormulaData.metricFormula).toBe(
        tc.formula || `(${tc.numAlias} / ${tc.denAlias}) * 100`,
      );

      /*
       * Decision (3): the criteria must reference the FORMULA alias (not a
       * raw query), so the threshold is evaluated against the computed
       * percentage.
       */
      const offlineFilters: Array<any> = step.data?.monitorCriteria.data
        ?.monitorCriteriaInstanceArray?.[0]?.data?.filters as Array<any>;
      expect(offlineFilters[0].metricMonitorOptions.metricAlias).toBe(
        tc.resultAlias,
      );
      expect(offlineFilters[0].value).toBe(tc.threshold);
    },
  );

  /*
   * Decision (4): unhealthy and healthy must be exact complements at the
   * same threshold. Both halves are hand-written per template, so the
   * failure mode is a strict/non-strict slip — pairing `> 90` with
   * `< 90` leaves exactly 90 matching neither criterion (the monitor
   * silently holds its previous status), and pairing `>= 90` with
   * `<= 90` makes 90 match both (status depends on evaluation order).
   */
  const COMPLEMENT_OF: Record<string, string> = {
    [FilterType.GreaterThan]: FilterType.LessThanOrEqualTo,
    [FilterType.GreaterThanOrEqualTo]: FilterType.LessThan,
  };

  test.each(RATIO_TEMPLATES)(
    "$id unhealthy/healthy criteria leave a recovery dead band around $threshold",
    (tc: RatioTemplateCase) => {
      const template: KubernetesAlertTemplate | undefined =
        getKubernetesAlertTemplateById(tc.id);
      const step: MonitorStep = template!.getMonitorStep(buildArgs());

      const instances: Array<any> = step.data?.monitorCriteria.data
        ?.monitorCriteriaInstanceArray as Array<any>;
      const [offline, online] = instances;

      const offlineFilter: any = offline.data.filters[0];
      const onlineFilter: any = online.data.filters[0];

      // Same metric; the comparison direction AND the threshold differ.
      expect(onlineFilter.metricMonitorOptions.metricAlias).toBe(
        tc.resultAlias,
      );
      /*
       * The healthy criteria recovers at a threshold strictly INSIDE the
       * firing one, so a metric hovering at the boundary cannot satisfy
       * both on consecutive evaluations. This assertion used to be
       * `expect(onlineFilter.value).toBe(tc.threshold)` — the two criteria
       * exactly partitioned the range, which is the flapping configuration
       * this suite existed to lock in.
       */
      if (tc.recoveryValue === undefined) {
        expect(
          hasRecoveryDeadBand(
            {
              filterType: offlineFilter.filterType,
              value: offlineFilter.value as number,
            },
            {
              filterType: onlineFilter.filterType,
              value: onlineFilter.value as number,
            },
          ),
        ).toBe(true);
      } else {
        // A line of its own, still strictly inside the firing one.
        expect(onlineFilter.value).toBe(tc.recoveryValue);
        expect(tc.recoveryValue).toBeLessThan(offlineFilter.value as number);
      }

      expect(COMPLEMENT_OF[offlineFilter.filterType]).toBe(
        onlineFilter.filterType,
      );

      // The unhealthy criterion is the one that opens incidents/alerts.
      expect(offline.data.createIncidents).toBe(true);
      expect(offline.data.createAlerts).toBe(true);
      expect(online.data.createIncidents).toBe(false);
      expect(online.data.createAlerts).toBe(false);
    },
  );
});

/*
 * The three saturation templates exist to catch the CAUSE of the
 * "under-resourced workload behind an autoscaler" failure — limits too
 * low, HPA driven to its ceiling, cluster filled — rather than its
 * downstream symptoms (node pressure, pending pods, NotReady), which the
 * older node-side templates already cover. These assertions pin the
 * properties that make them useful for that: they must be discoverable in
 * the picker under a category, and severity must reflect that memory
 * saturation ends in an OOMKill while CPU saturation only throttles.
 */
describe("KubernetesAlertTemplates - autoscaling & limit saturation", () => {
  const SATURATION_TEMPLATES: Array<{
    id: string;
    category: string;
    severity: string;
  }> = [
    {
      id: "k8s-hpa-at-max-replicas",
      category: "Workload",
      severity: "Critical",
    },
    {
      id: "k8s-pod-memory-limit-saturation",
      category: "Workload",
      // Crossing a memory limit is an immediate kill, not a slowdown.
      severity: "Critical",
    },
    {
      id: "k8s-pod-cpu-limit-saturation",
      category: "Workload",
      // CFS throttling degrades latency; it never kills the container.
      severity: "Warning",
    },
  ];

  test.each(SATURATION_TEMPLATES)(
    "$id is registered as a $severity $category template",
    (tc: { id: string; category: string; severity: string }) => {
      const template: KubernetesAlertTemplate | undefined =
        getKubernetesAlertTemplateById(tc.id);

      expect(template).toBeDefined();
      expect(template!.category).toBe(tc.category);
      expect(template!.severity).toBe(tc.severity);
      expect(template!.name.length).toBeGreaterThan(0);
      expect(template!.description.length).toBeGreaterThan(0);
    },
  );

  test("every template id is unique", () => {
    const ids: Array<string> = getAllKubernetesAlertTemplates().map(
      (t: KubernetesAlertTemplate) => {
        return t.id;
      },
    );

    expect(new Set(ids).size).toBe(ids.length);
  });

  test.each(SINGLE_QUERY_SATURATION)(
    "$id reads the receiver's own saturation metric, not a hand-built ratio",
    (tc: SingleQuerySaturationCase) => {
      const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(
        getStep(tc.id),
      );

      const queryConfigs: Array<any> = monitor.metricViewConfig
        .queryConfigs as Array<any>;
      const formulaConfigs: Array<any> = monitor.metricViewConfig
        .formulaConfigs as Array<any>;

      /*
       * ONE query and NO formula. A second query here means someone
       * reintroduced the cross-receiver ratio, whose fingerprint join
       * fails silently and whose Avg denominator is the MEAN of a pod's
       * container limits rather than their sum.
       */
      expect(queryConfigs).toHaveLength(1);
      expect(formulaConfigs).toHaveLength(0);

      const [query] = queryConfigs;

      expect(query.metricQueryData.filterData.metricName).toBe(tc.metricName);
      expect(query.metricQueryData.filterData.aggegationType).toBe(
        tc.aggregation,
      );
      expect(query.metricQueryData.groupByAttributeKeys).toEqual(tc.groupBy);

      /*
       * THE assertion that keeps this template alerting at all.
       *
       * kubeletstats reports the `*_limit_utilization` family with UCUM
       * unit "1" — a 0-1 fraction. MetricUnitUtil puts "1" in the percent
       * family with `toCanonical: 100`, and MetricResultUnitConverter
       * (invoked on the monitor path before the criteria are compared)
       * only rescales when the alias declares a display unit. Drop this
       * "%" and the values stay in [0, 1], the "> 90" threshold below is
       * never reachable, and the monitor goes SILENT rather than loud.
       */
      expect(query.metricAliasData.legendUnit).toBe("%");

      const [offline, online] = getCriteriaInstances(tc.id);
      const offlineFilter: any = offline.data.filters[0];
      const onlineFilter: any = online.data.filters[0];

      // The criteria compare the query alias — there is no formula alias now.
      expect(offlineFilter.metricMonitorOptions.metricAlias).toBe(
        tc.metricAlias,
      );
      expect(onlineFilter.metricMonitorOptions.metricAlias).toBe(
        tc.metricAlias,
      );
      expect(offlineFilter.value).toBe(tc.threshold);

      /*
       * Dead-band coverage these two ids used to get from RATIO_TEMPLATES.
       * Removing them from that table must not quietly drop it.
       */
      expect(
        hasRecoveryDeadBand(
          {
            filterType: offlineFilter.filterType,
            value: offlineFilter.value as number,
          },
          {
            filterType: onlineFilter.filterType,
            value: onlineFilter.value as number,
          },
        ),
      ).toBe(true);
    },
  );

  test("the memory saturation alert does not promise an OOMKill the metric cannot support", () => {
    /*
     * `k8s.pod.memory_limit_utilization` divides the kubelet's pod memory
     * figure, which INCLUDES reclaimable page cache, by the pod's limit.
     * The kubelet's kill decision is on working set, so a file-heavy
     * workload can sit at 95% here indefinitely without ever being
     * OOMKilled. The old copy asserted the opposite as a certainty.
     */
    const description: string = getIncidentDescription(
      "k8s-pod-memory-limit-saturation",
    );

    expect(description).not.toContain(
      "OOMKills a container the moment it crosses its limit",
    );
    expect(description).not.toContain("immediately preceding a restart");
  });
});

/*
 * ---------------------------------------------------------------------
 * Regression guards for template/metric mismatches.
 *
 * Every test below is named for a specific shipped defect. Each one fails
 * if that defect is reintroduced, not merely if a value changes.
 * ---------------------------------------------------------------------
 */

function getStep(id: string): MonitorStep {
  const template: KubernetesAlertTemplate | undefined =
    getKubernetesAlertTemplateById(id);

  if (!template) {
    throw new Error(`Kubernetes alert template ${id} is not registered`);
  }

  return template.getMonitorStep(buildArgs());
}

function getCriteriaInstances(id: string): Array<any> {
  return getStep(id).data?.monitorCriteria.data
    ?.monitorCriteriaInstanceArray as Array<any>;
}

function getIncidentDescription(id: string): string {
  const [offline] = getCriteriaInstances(id);

  return offline.data.incidents[0].description as string;
}

function getQueryConfigs(id: string): Array<any> {
  return getKubernetesMonitor(getStep(id)).metricViewConfig
    .queryConfigs as Array<any>;
}

describe("KubernetesAlertTemplates - metric/criteria agreement", () => {
  /*
   * BUG: k8s-high-disk-usage handed `k8s.node.filesystem.usage` — declared
   * `unit: "bytes"` in KubernetesMetricCatalog, and never converted, since
   * the query carried no legendUnit — straight to a `> 90` comparison. So
   * "more than 90 BYTES used" was true for every node on its very first
   * evaluation, and the healthy criterion ("90 bytes or less") was
   * unreachable: a permanently red monitor with an incident that could
   * never resolve.
   */
  test("k8s-high-disk-usage never compares raw bytes to a percentage threshold", () => {
    const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(
      getStep("k8s-high-disk-usage"),
    );

    const queryConfigs: Array<any> = monitor.metricViewConfig
      .queryConfigs as Array<any>;
    const formulaConfigs: Array<any> = monitor.metricViewConfig
      .formulaConfigs as Array<any>;

    // A percentage has to be COMPUTED — there is no ready-made series.
    expect(queryConfigs).toHaveLength(2);
    expect(formulaConfigs).toHaveLength(1);

    /*
     * Used is the root filesystem's capacity less what is still available,
     * as the kubelet reads nodefs.available for its evictions, and as the
     * Nodes list, the node's page and Needs attention read it (#9645): a
     * filesystem's reserved blocks count as used. It used to be df's Use%,
     * usage / (usage + available), which read 89.5% on an ext4 node the
     * kubelet was already evicting from.
     */
    expect(formulaConfigs[0].metricFormulaData.metricFormula).toBe(
      "((capacity_disk - free_disk) / capacity_disk) * 100",
    );
    expect(formulaConfigs[0].metricAliasData.legendUnit).toBe("%");

    const [offline, online] = getCriteriaInstances("k8s-high-disk-usage");

    /*
     * The threshold must be compared against the FORMULA's alias. Pointing
     * it at a raw query alias is exactly how the bytes-vs-90 comparison
     * happened.
     */
    for (const filter of [offline.data.filters[0], online.data.filters[0]]) {
      expect(filter.metricMonitorOptions.metricAlias).toBe("disk_usage");
      expect(
        queryConfigs.map((q: any) => {
          return q.metricAliasData.metricVariable;
        }),
      ).not.toContain(filter.metricMonitorOptions.metricAlias);
    }
  });

  /*
   * BUG: k8s-pod-pending filtered on `attributes: { "resource.k8s.pod.phase":
   * "Pending" }`. Nothing emits that attribute — not the k8s_cluster
   * receiver, not the agent's k8sattributes processor, not the ingest path
   * — and the worker copies the map verbatim into the ClickHouse
   * predicate. The query matched ZERO rows forever: the monitor never
   * fired, never resolved, and never reported that it was watching
   * nothing.
   */
  describe("k8s-pod-pending", () => {
    test("carries no attribute filter", () => {
      const [query] = getQueryConfigs("k8s-pod-pending");

      expect(query.metricQueryData.filterData.attributes).toEqual({});
    });

    test("selects the Pending phase by VALUE, not by a label that does not exist", () => {
      /*
       * `k8s.pod.phase` encodes the phase in the value: 1 = Pending,
       * 2 = Running, 3 = Succeeded, 4 = Failed, 5 = Unknown.
       */
      const [offline, online] = getCriteriaInstances("k8s-pod-pending");
      const offlineFilter: any = offline.data.filters[0];
      const onlineFilter: any = online.data.filters[0];

      expect(offlineFilter.metricMonitorOptions.metricAlias).toBe(
        "min_pod_phase",
      );
      expect(offlineFilter.filterType).toBe(FilterType.EqualTo);
      expect(offlineFilter.value).toBe(1);

      /*
       * NotEqualTo, not GreaterThan. An equality comparison gets NO
       * recovery dead band (getRecoveryThreshold returns undefined), so
       * the recovery value stays exactly 1. GreaterThan would complement
       * to LessThanOrEqualTo and derive 1.1 — a fractional edge on a
       * metric whose values are an enum.
       */
      expect(onlineFilter.metricMonitorOptions.metricAlias).toBe(
        "min_pod_phase",
      );
      expect(onlineFilter.filterType).toBe(FilterType.NotEqualTo);
      expect(onlineFilter.value).toBe(1);
    });

    test("aggregates with Min, not Sum", () => {
      /*
       * Pending is the LOWEST phase code, so a cluster-wide Min is exactly
       * 1 when at least one pod is Pending. `Sum` also walked into the
       * trap DashboardTemplates.ts documents: a per-resource gauge
       * re-emitted every scrape sums to (pods x scrapes).
       */
      const [query] = getQueryConfigs("k8s-pod-pending");

      expect(query.metricQueryData.filterData.aggegationType).toBe(
        MetricsAggregationType.Min,
      );
      expect(query.metricQueryData.filterData.metricName).toBe("k8s.pod.phase");
    });
  });

  /*
   * BUG: k8s-apiserver-throttling summed `apiserver_dropped_requests_total`,
   * a cumulative Prometheus counter, against `> 0`. Nothing in the shipped
   * pipeline converts counters to deltas (no cumulativetodelta processor,
   * no Rate/Delta member on AggregationType or on
   * CompareCriteria.reduceWindow), so every sample was the API server's
   * LIFETIME total. One throttled request since the process started pinned
   * the monitor Offline forever.
   */
  test("k8s-apiserver-throttling does not alert on a cumulative counter", () => {
    const [query] = getQueryConfigs("k8s-apiserver-throttling");
    const metricName: string = query.metricQueryData.filterData
      .metricName as string;

    expect(metricName).toBe("apiserver_current_inflight_requests");
    expect(metricName.endsWith("_total")).toBe(false);
    expect(query.metricQueryData.filterData.aggegationType).toBe(
      MetricsAggregationType.Max,
    );

    const [offline, online] = getCriteriaInstances("k8s-apiserver-throttling");
    const offlineFilter: any = offline.data.filters[0];
    const onlineFilter: any = online.data.filters[0];

    /*
     * GreaterThanOrEqualTo, not GreaterThan. This gauge counts ADMITTED
     * concurrency, so it is bounded above by the API server's own
     * admission limit and saturates AT it. 200 is the default
     * --max-mutating-requests-inflight exactly, so "> 200" would ask the
     * mutating queue to exceed its own ceiling and never fire.
     */
    expect(offlineFilter.filterType).toBe(FilterType.GreaterThanOrEqualTo);
    expect(offlineFilter.value).toBe(200);
    expect(onlineFilter.filterType).toBe(FilterType.LessThan);
    // 10% dead band inside the firing threshold.
    expect(onlineFilter.value).toBe(180);
  });

  /*
   * Generalisation of the counter bug above: nothing in the query path can
   * differentiate a monotonic counter, so a `_total` series compared
   * against a fixed threshold can never satisfy its own recovery
   * criterion. If a future template needs one, it needs a Rate/Delta
   * aggregation first.
   */
  test("no template thresholds a cumulative `_total` counter", () => {
    for (const template of getAllKubernetesAlertTemplates()) {
      for (const query of getQueryConfigs(template.id)) {
        const metricName: string = query.metricQueryData.filterData
          .metricName as string;

        expect(`${template.id}:${metricName}`).not.toMatch(/_total$/);
      }
    }
  });

  /*
   * BUG: every template's query attributes are copied verbatim into the
   * ClickHouse predicate, so an attribute key nothing stamps silently
   * reduces the query to zero rows. No template needs one today; a future
   * one must add its key here deliberately, having checked the agent
   * actually emits it.
   */
  test("no template filters on an attribute the agent does not stamp", () => {
    const ALLOWED_ATTRIBUTE_KEYS: Set<string> = new Set<string>([
      /*
       * PVC Almost Full reads only the volumes a claim backs. The agent's
       * kubeletstats receiver stamps k8s.volume.type on every volume from
       * the pod's spec (extra_metadata_labels, the chart's
       * tests/volume-claim-usage_test.yaml), and with no k8s_api_config it
       * is persistentVolumeClaim for every claim's volume, never the
       * disk's type.
       */
      "resource.k8s.volume.type",
    ]);

    for (const template of getAllKubernetesAlertTemplates()) {
      for (const query of getQueryConfigs(template.id)) {
        const attributes: Record<string, string> =
          query.metricQueryData.filterData.attributes || {};

        for (const key of Object.keys(attributes)) {
          expect(`${template.id} filters on ${key}`).toBe(
            ALLOWED_ATTRIBUTE_KEYS.has(key)
              ? `${template.id} filters on ${key}`
              : "an attribute key on the allowlist",
          );
        }
      }
    }
  });

  /*
   * BUG: k8s-crashloopbackoff's criteria copy said restarts "exceeds 5 in
   * the monitoring window". `k8s.container.restarts` is
   * containerStatus.restartCount — monotonic for the pod object's life —
   * and `Max` over a monotonic series is just the counter, so no per-window
   * count is computed anywhere.
   *
   * Then it read the counter's growth between two samples of the SAME
   * minute (a Max and a Min query, subtracted), and missed every restart
   * between two minutes' samples. It now sums
   * k8s.container.restarts.increase, the restarts since the agent's
   * previous sample of the container, which the agent sends with every
   * sample (the chart's metrics/restarts-increase pipeline).
   */
  test("k8s-crashloopbackoff sums the restarts the agent sends with each sample, never the lifetime count", () => {
    const [offline, online] = getCriteriaInstances("k8s-crashloopbackoff");
    const queries: Array<any> = getQueryConfigs("k8s-crashloopbackoff");
    const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(
      getStep("k8s-crashloopbackoff"),
    );

    expect(
      queries.map((query: any) => {
        return [
          query.metricAliasData.metricVariable,
          query.metricQueryData.filterData.metricName,
          query.metricQueryData.filterData.aggegationType,
        ];
      }),
    ).toEqual([
      [
        "container_restarts",
        "k8s.container.restarts.increase",
        MetricsAggregationType.Sum,
      ],
      ["container_ready", "k8s.container.ready", MetricsAggregationType.Avg],
    ]);
    // No formula: the criteria compare the restarts query itself.
    expect(monitor.metricViewConfig.formulaConfigs).toEqual([]);
    // What the root cause and the chart call it.
    expect(queries[0].metricAliasData.title).toBe("Container Restarts");
    expect(queries[0].metricAliasData.legend).toBe("Container Restarts");
    // A count: no unit to convert from or to.
    expect(queries[0].metricAliasData.legendUnit).toBeUndefined();

    // Both criteria compare the restarts and the readiness, nothing else.
    for (const instance of [offline, online]) {
      expect(
        (instance.data.filters as Array<any>).map((filter: any) => {
          return filter.metricMonitorOptions.metricAlias;
        }),
      ).toEqual(["container_restarts", "container_ready"]);
    }

    expect(offline.data.description).not.toContain("cumulative");
    expect(offline.data.description).not.toContain("same minute");
    expect(offline.data.description).toContain(
      "counted from the restarts the agent sends with each sample",
    );
  });

  test("no Kubernetes template reads the lifetime restart count, which only ever grows", () => {
    for (const template of getAllKubernetesAlertTemplates()) {
      for (const query of getQueryConfigs(template.id)) {
        expect({
          template: template.id,
          metric: query.metricQueryData.filterData.metricName,
        }).not.toEqual({
          template: template.id,
          metric: "k8s.container.restarts",
        });
      }
    }
  });

  test("k8s-crashloopbackoff says what it reads, that every restart counts, and that an older agent sends none of it", () => {
    const template: KubernetesAlertTemplate = getKubernetesAlertTemplateById(
      "k8s-crashloopbackoff",
    )!;

    expect(template.description).toContain("k8s.container.restarts.increase");
    expect(template.description).toContain("every restart counts");
    expect(template.description).toContain(
      "A recreated pod starts a new count and is not a restart.",
    );
    expect(template.description).toContain(
      "An older Kubernetes agent does not send the increase: upgrade the agent first.",
    );
    // The limits of the per-minute delta it no longer has.
    expect(template.description).not.toContain("same minute");
    expect(template.description).not.toContain("can go unseen");
    expect(template.summary).toBe(
      "A container restarts more than once within 15 minutes and is mostly not ready.",
    );
  });

  test("k8s-crashloopbackoff reads the metric the agent's cluster collector makes, from the count it keeps sending", () => {
    const config: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../../HelmChart/Public/kubernetes-agent/templates/configmap-deployment.yaml",
      ),
      "utf8",
    );

    expect(config).toContain(
      '- set(name, "k8s.container.restarts.increase") where name == "k8s.container.restarts"',
    );
    expect(config).toContain("- 'name != \"k8s.container.restarts\"'");
    expect(config).toContain('- delete_key(attributes, "container.id")');
    expect(config).toContain(`  ${CUMULATIVE_TO_DELTA}/restarts-increase:\n`);
    expect(config).toContain("        metrics/restarts-increase:\n");
    expect(config).toContain(
      `            - ${CUMULATIVE_TO_DELTA}/restarts-increase\n`,
    );
  });

  /*
   * A Workload scope puts the workload's name on EVERY query of the step
   * (MonitorTelemetryMonitor.monitorKubernetes), so a query whose metric
   * does not carry it reads nothing. The increase used to leave the
   * restarts pipeline straight for the exporter, without the workload
   * names k8sattributes gives the cluster's other container metrics: a
   * crash loop scoped to its Deployment never fired. It is now handed to
   * the metrics pipeline, which runs the same k8sattributes on it as on
   * k8s.container.ready.
   */
  test("k8s-crashloopbackoff's two metrics get the pod's workload names from the same k8sattributes, so a Workload scope filters both alike", () => {
    const config: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../../HelmChart/Public/kubernetes-agent/templates/configmap-deployment.yaml",
      ),
      "utf8",
    );
    const pipelines: string = config.substring(
      config.indexOf("      pipelines:\n"),
    );
    const metricsPipeline: string = pipelines.substring(
      pipelines.indexOf("        metrics:\n"),
      pipelines.indexOf("        logs:\n"),
    );
    const restartsPipeline: string = pipelines.substring(
      pipelines.indexOf("        metrics/restarts-increase:\n"),
    );

    /*
     * k8s.container.ready arrives from k8s_cluster, the increase from the
     * restarts pipeline; the metrics pipeline enriches both.
     */
    expect(metricsPipeline).toContain(
      "          receivers:\n            - k8s_cluster\n",
    );
    expect(metricsPipeline).toContain(
      "            - forward/restarts-increase\n",
    );
    expect(metricsPipeline).toContain(`            - ${K8S_ATTRIBUTES}\n`);
    expect(restartsPipeline).toContain(
      `            - ${CUMULATIVE_TO_DELTA}/restarts-increase\n          exporters:\n            - forward/restarts-increase\n`,
    );

    /*
     * Neither query filters on an attribute of its own: the scope's is the
     * only one, and both metrics carry it.
     */
    const queries: Array<any> = getQueryConfigs("k8s-crashloopbackoff");
    expect(
      queries.map((query: any) => {
        return [
          query.metricQueryData.filterData.metricName,
          query.metricQueryData.filterData.attributes,
        ];
      }),
    ).toEqual([
      ["k8s.container.restarts.increase", {}],
      ["k8s.container.ready", {}],
    ]);
    // Scoped by default to the whole cluster; the scope is the user's.
    expect(getKubernetesMonitor(getStep("k8s-crashloopbackoff"))).toEqual(
      expect.objectContaining({
        resourceScope: "Cluster",
        resourceFilters: {},
      }),
    );
  });

  test("k8s-job-failures reads a copy on the Job's own resource, which carries the Job's name a Workload scope of kind Job filters on", () => {
    const config: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../../HelmChart/Public/kubernetes-agent/templates/configmap-deployment.yaml",
      ),
      "utf8",
    );

    // copy_metric puts the copy under the count's own resource and scope.
    expect(config).toContain(
      '- copy_metric(name="k8s.job.failed_pods.increase", description="Pods of the Job that failed since the agent\'s previous sample of it.") where name == "k8s.job.failed_pods"',
    );
    // Made before anything adds to the resource, so both get the same.
    const processors: string = config.substring(
      config.indexOf("      pipelines:\n        metrics:\n"),
    );
    expect(
      processors.indexOf("- transform/job-failures-increase\n"),
    ).toBeLessThan(processors.indexOf(`- ${K8S_ATTRIBUTES}\n`));
    expect(
      processors.indexOf("- transform/job-failures-increase\n"),
    ).toBeLessThan(processors.indexOf("- resource\n"));

    const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(
      getStep("k8s-job-failures"),
    );
    expect(monitor.resourceScope).toBe("Workload");
    const [query] = getQueryConfigs("k8s-job-failures");
    expect(query.metricQueryData.filterData.attributes).toEqual({});
    // The name a Job scope filters on is the one the template groups by.
    expect(query.metricQueryData.groupByAttributeKeys).toContain(
      MonitorStepKubernetesMonitorUtil.getWorkloadNameAttributeKey({
        workloadType: "job",
        workloadName: "nightly-export",
      }),
    );
  });

  /*
   * BUG: k8s-daemonset-unavailable queries
   * `k8s.daemonset.misscheduled_nodes` — which KubernetesMetricCatalog
   * defines as "nodes running a daemon pod that should NOT be running one"
   * — while its name, alias, description, incident title and criteria name
   * all said "unavailable", i.e. the opposite condition. An engineer paged
   * for a stale node selector went looking for a missing DaemonSet.
   *
   * The `id` deliberately keeps the old word: it is the stable key the
   * recommendation diff matches on.
   */
  test("the DaemonSet template's copy matches the metric it queries", () => {
    const template: KubernetesAlertTemplate | undefined =
      getKubernetesAlertTemplateById("k8s-daemonset-unavailable");
    const [query] = getQueryConfigs("k8s-daemonset-unavailable");
    const [offline] = getCriteriaInstances("k8s-daemonset-unavailable");

    expect(query.metricQueryData.filterData.metricName).toBe(
      "k8s.daemonset.misscheduled_nodes",
    );

    for (const text of [
      template!.name,
      template!.description,
      offline.data.incidents[0].title as string,
      offline.data.name as string,
    ]) {
      expect(text.toLowerCase()).not.toContain("unavailable");
    }

    // And the alias no longer misnames the value either.
    expect(query.metricAliasData.metricVariable).toBe("misscheduled_nodes");
    expect(offline.data.filters[0].metricMonitorOptions.metricAlias).toBe(
      "misscheduled_nodes",
    );
  });

  /*
   * BUG: the three control-plane templates are offered in the picker but
   * collect nothing on a default agent install — the chart's prometheus
   * receiver and all three scrape jobs are wrapped in
   * `{{- if .Values.controlPlane.enabled }}`, and values.yaml ships
   * `controlPlane: { enabled: false }`. A one-click monitor that is never
   * Met, with no indication it is inert.
   */
  test("every ControlPlane template says it needs the control-plane scrape", () => {
    const controlPlaneTemplates: Array<KubernetesAlertTemplate> =
      getAllKubernetesAlertTemplates().filter((t: KubernetesAlertTemplate) => {
        return t.category === "ControlPlane";
      });

    expect(controlPlaneTemplates.length).toBeGreaterThan(0);

    for (const template of controlPlaneTemplates) {
      expect(template.description).toContain("controlPlane.enabled");
    }
  });

  /*
   * The recommendation card renders `template.description` as raw JSX
   * text, not markdown (KubernetesTemplatePicker), so a code span would
   * show up as literal backticks.
   */
  test("no template description uses markdown code spans", () => {
    for (const template of getAllKubernetesAlertTemplates()) {
      expect(`${template.id}: ${template.description}`).not.toContain("`");
    }
  });
});

/*
 * The rolling window is load-bearing now that the FIRE side defaults to
 * EvaluateOverTimeType.AllValues: every per-minute bucket in the window
 * must breach, so the window IS the "how long has this been true" knob.
 * Nothing else guards these, and shortening one silently reintroduces the
 * page-on-every-deploy behaviour.
 */
describe("KubernetesAlertTemplates - deliberate rolling windows", () => {
  const ROLLING_WINDOWS: Array<{
    id: string;
    window: RollingTime;
    why: string;
  }> = [
    {
      id: "k8s-deployment-replica-mismatch",
      window: RollingTime.Past15Minutes,
      why: "must outlast a normal rolling update, or it pages once per deploy",
    },
    {
      id: "k8s-pod-pending",
      window: RollingTime.Past15Minutes,
      why: "must outlast normal scheduling; a few seconds Pending is not stuck",
    },
    {
      id: "k8s-etcd-no-leader",
      window: RollingTime.Past1Minute,
      why: "a single lost leader is itself the incident",
    },
    {
      id: "k8s-statefulset-replica-mismatch",
      window: RollingTime.Past15Minutes,
      why: "an update replaces its pods one at a time, each briefly not ready",
    },
    {
      id: "k8s-daemonset-pods-not-ready",
      window: RollingTime.Past15Minutes,
      why: "a rolling update replaces one node's pod at a time",
    },
    {
      id: "k8s-node-pressure",
      window: RollingTime.Past10Minutes,
      why: "it must outlast the kubelet's own five-minute hold on a pressure that passed",
    },
  ];

  test.each(ROLLING_WINDOWS)(
    "$id watches $window because $why",
    (tc: { id: string; window: RollingTime; why: string }) => {
      expect(getKubernetesMonitor(getStep(tc.id)).rollingTime).toBe(tc.window);
    },
  );
});

/*
 * BUG: eleven incident descriptions said "Check the root cause for the
 * specific <thing>". On a GROUPED monitor that is false. A per-series
 * match's rootCause is nothing but the concatenated compare lines
 * (MonitorCriteriaEvaluator.collectPerSeriesMatches sets
 * `rootCause: rootCauseLines.join("\n")`); the RICH root cause carrying the
 * pod/node/container table is only written to the SCALAR response, which
 * is used when there is NO series match. The identity the sentence
 * promised is in the alert one field lower, under the "Affected resource"
 * and "Start here" headings SeriesContextEnricher appends to the
 * description — so the reader was being sent to the wrong row of the
 * email.
 */
describe("KubernetesAlertTemplates - grouped alerts point at the right field", () => {
  function isGrouped(id: string): boolean {
    return getQueryConfigs(id).some((query: any) => {
      return (query.metricQueryData.groupByAttributeKeys || []).length > 0;
    });
  }

  test("at least one template is grouped (guards the guard)", () => {
    expect(
      getAllKubernetesAlertTemplates().filter((t: KubernetesAlertTemplate) => {
        return isGrouped(t.id);
      }).length,
    ).toBeGreaterThan(5);
  });

  test("no grouped template sends the reader to the root cause for identity", () => {
    for (const template of getAllKubernetesAlertTemplates()) {
      if (!isGrouped(template.id)) {
        continue;
      }

      for (const instance of getCriteriaInstances(template.id)) {
        for (const alert of instance.data?.alerts || []) {
          expect(`${template.id}: ${alert.description}`).not.toMatch(
            /root cause/i,
          );
        }
        for (const incident of instance.data?.incidents || []) {
          expect(`${template.id}: ${incident.description}`).not.toMatch(
            /root cause/i,
          );
        }
      }
    }
  });
});

/*
 * BUG: a k8s-high-memory incident email listed each node with a value of
 * `257760964608` — bytes of `k8s.node.allocatable_memory`, with no unit.
 * The "Affected Resources" list takes its unit (and friendly name) from
 * KubernetesMetricCatalog by metric name, and that metric — like seven
 * others the templates query — had no catalog entry, so the value went
 * out bare.
 *
 * Enumerated over every template and every query, so a template added or
 * rewired later against a metric the catalog does not know fails here
 * rather than in an on-call engineer's inbox.
 */
describe("KubernetesAlertTemplates - references only catalog metrics", () => {
  /*
   * k8s.node.cpu.usage (the High Node CPU Utilization numerator) is not a
   * metric the kubeletstats receiver emits by default at 0.96.0 — see
   * Utils/KubernetesAgentEmittedMetrics — so the catalog, which only
   * offers what the agent sends, deliberately leaves it out. The template
   * querying it is a separate defect; until it is fixed it is the one
   * exception here.
   */
  const NOT_EMITTED_BY_THE_PINNED_AGENT: ReadonlySet<string> = new Set<string>([
    "k8s.node.cpu.usage",
  ]);

  function getMetricNames(template: KubernetesAlertTemplate): Array<string> {
    return (
      getKubernetesMonitor(template.getMonitorStep(buildArgs()))
        .metricViewConfig.queryConfigs as Array<any>
    ).map((query: any) => {
      return query.metricQueryData.filterData.metricName as string;
    });
  }

  test("every template queries at least one metric (guards the guard)", () => {
    for (const template of getAllKubernetesAlertTemplates()) {
      expect(getMetricNames(template).length).toBeGreaterThan(0);
    }
  });

  test.each(
    getAllKubernetesAlertTemplates().map((t: KubernetesAlertTemplate) => {
      return [t.id, t];
    }),
  )("%s references only catalog metrics", (_id: unknown, template: unknown) => {
    for (const metricName of getMetricNames(
      template as KubernetesAlertTemplate,
    )) {
      if (NOT_EMITTED_BY_THE_PINNED_AGENT.has(metricName)) {
        continue;
      }

      const entry: KubernetesMetricDefinition | undefined =
        getKubernetesMetricByMetricName(metricName);

      expect({ metricName, inCatalog: entry !== undefined }).toEqual({
        metricName,
        inCatalog: true,
      });
    }
  });

  test("the metrics that were missing now resolve, with a unit", () => {
    const expectedUnits: Record<string, string> = {
      "k8s.node.allocatable_memory": "bytes",
      "k8s.node.allocatable_cpu": "cores",
      "k8s.pod.memory_limit_utilization": "ratio",
      "k8s.pod.cpu_limit_utilization": "ratio",
      // A 0/1 flag: no dimension to print, deliberately.
      etcd_server_has_leader: "",
      apiserver_current_inflight_requests: "count",
      scheduler_pending_pods: "count",
    };

    for (const [metricName, unit] of Object.entries(expectedUnits)) {
      expect(getKubernetesMetricByMetricName(metricName)?.unit).toBe(unit);
    }
  });
});

/*
 * BUG: k8s-deployment-replica-mismatch queried
 * `k8s.deployment.unavailable_replicas`. The agent's k8s_cluster receiver
 * has no such series — it reports a Deployment as `k8s.deployment.desired`
 * and `k8s.deployment.available` — and the chart renames nothing, so the
 * query matched zero rows and the monitor could never fire. The shortfall
 * is now computed per deployment as desired - available.
 */
describe("KubernetesAlertTemplates - deployment replica mismatch", () => {
  const ID: string = "k8s-deployment-replica-mismatch";

  test("queries only metrics the shipped agent emits", () => {
    const queryConfigs: Array<any> = getQueryConfigs(ID);

    expect(queryConfigs.length).toBeGreaterThan(0);

    for (const query of queryConfigs) {
      const metricName: string = query.metricQueryData.filterData.metricName;

      expect(
        `${metricName} emitted: ${AGENT_EMITTED_METRIC_NAMES.has(metricName)}`,
      ).toBe(`${metricName} emitted: true`);
    }
  });

  test("computes desired - available, per namespace + deployment, on both queries", () => {
    const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(
      getStep(ID),
    );
    const queryConfigs: Array<any> = monitor.metricViewConfig
      .queryConfigs as Array<any>;
    const formulaConfigs: Array<any> = monitor.metricViewConfig
      .formulaConfigs as Array<any>;

    expect(queryConfigs).toHaveLength(2);
    expect(formulaConfigs).toHaveLength(1);

    const [desired, available] = queryConfigs;

    expect(desired.metricQueryData.filterData.metricName).toBe(
      "k8s.deployment.desired",
    );
    expect(desired.metricAliasData.metricVariable).toBe("desired_replicas");
    expect(available.metricQueryData.filterData.metricName).toBe(
      "k8s.deployment.available",
    );
    expect(available.metricAliasData.metricVariable).toBe("available_replicas");

    expect(formulaConfigs[0].metricFormulaData.metricFormula).toBe(
      "desired_replicas - available_replicas",
    );
    // A pod count. "%" would render a shortfall of 2 replicas as "2%".
    expect(formulaConfigs[0].metricAliasData.legendUnit).toBe("");

    for (const query of queryConfigs) {
      /*
       * Both sides carry exactly this key set, or the formula's
       * fingerprint join finds nothing and the monitor goes silent.
       */
      expect(query.metricQueryData.groupByAttributeKeys).toEqual([
        "resource.k8s.namespace.name",
        "resource.k8s.deployment.name",
      ]);
      /*
       * One series per deployment per side, from one scrape: Avg is the
       * per-minute count. Sum would scale the shortfall by scrape count.
       */
      expect(query.metricQueryData.filterData.aggegationType).toBe(
        MetricsAggregationType.Avg,
      );
      // An attribute filter nothing stamps would match zero rows.
      expect(query.metricQueryData.filterData.attributes).toEqual({});
    }
  });

  test("fires on any shortfall and recovers at or below zero", () => {
    const [offline, online] = getCriteriaInstances(ID);
    const offlineFilter: any = offline.data.filters[0];
    const onlineFilter: any = online.data.filters[0];

    // Both compare the FORMULA, never a raw operand.
    expect(offlineFilter.metricMonitorOptions.metricAlias).toBe(
      "replica_shortfall",
    );
    expect(onlineFilter.metricMonitorOptions.metricAlias).toBe(
      "replica_shortfall",
    );

    expect(offlineFilter.filterType).toBe(FilterType.GreaterThan);
    expect(offlineFilter.value).toBe(0);

    /*
     * `<= 0`, not `= 0`: a surge rollout makes available exceed desired,
     * and a negative shortfall that matched neither criteria would leave
     * the monitor stuck in whatever status it last had.
     */
    expect(onlineFilter.filterType).toBe(FilterType.LessThanOrEqualTo);
    expect(onlineFilter.value).toBe(0);

    expect(offline.data.createIncidents).toBe(true);
    expect(online.data.createIncidents).toBe(false);
  });

  test("names no metric the receiver does not have", () => {
    const template: KubernetesAlertTemplate | undefined =
      getKubernetesAlertTemplateById(ID);
    const [offline] = getCriteriaInstances(ID);

    for (const text of [
      template!.description,
      offline.data.name as string,
      offline.data.description as string,
      offline.data.incidents[0].description as string,
    ]) {
      expect(text).not.toContain("unavailable_replicas");
    }

    expect(template!.description).toContain("k8s.deployment.desired");
    expect(template!.description).toContain("k8s.deployment.available");
  });

  /*
   * The same bug, generalised: every query of every template must read a
   * series the agent actually sends, whichever receiver or scrape it comes
   * from. That covers node, pod and container metrics, including the
   * kubeletstats ones that are off upstream and on only because the chart
   * enables them (see the high node CPU block below), and the undotted
   * names from the chart's Prometheus scrapes — control plane, cAdvisor,
   * kube-state-metrics, cost engine.
   */
  test("no template queries a metric the agent does not emit", () => {
    for (const template of getAllKubernetesAlertTemplates()) {
      for (const query of getQueryConfigs(template.id)) {
        const metricName: string = query.metricQueryData.filterData.metricName;

        expect(`${template.id}: ${metricName}`).toBe(
          AGENT_EMITTED_METRIC_NAMES.has(metricName)
            ? `${template.id}: ${metricName}`
            : "a metric the agent emits",
        );
      }
    }
  });
});

/*
 * BUG: k8s-high-cpu divides `k8s.node.cpu.usage` by
 * `k8s.node.allocatable_cpu`. The kubeletstats receiver in the collector the
 * agent chart shipped (0.96.0) defines `k8s.node.cpu.usage` but leaves it
 * `enabled: false`, and the chart only switched on the
 * *_limit/_request_utilization family, so the numerator never arrived: the
 * formula had no operand and the monitor could never fire. The chart now
 * enables it unconditionally (HelmChart/Public/kubernetes-agent/tests/
 * kubeletstats-cpu-usage_test.yaml pins that), and these tests pin the
 * template to the names the agent sends.
 */
describe("KubernetesAlertTemplates - high node CPU", () => {
  const ID: string = "k8s-high-cpu";

  test("queries only metrics the shipped agent emits", () => {
    const queryConfigs: Array<any> = getQueryConfigs(ID);

    expect(queryConfigs.length).toBeGreaterThan(0);

    for (const query of queryConfigs) {
      const metricName: string = query.metricQueryData.filterData.metricName;

      expect(
        `${metricName} emitted: ${AGENT_EMITTED_METRIC_NAMES.has(metricName)}`,
      ).toBe(`${metricName} emitted: true`);
    }
  });

  test("divides node CPU usage by node allocatable CPU, both in cores", () => {
    const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(
      getStep(ID),
    );
    const queryConfigs: Array<any> = monitor.metricViewConfig
      .queryConfigs as Array<any>;
    const formulaConfigs: Array<any> = monitor.metricViewConfig
      .formulaConfigs as Array<any>;

    /*
     * Not `k8s.node.cpu.utilization`, although the receiver sends it by
     * default with the same value (cores, despite the name). It is
     * deprecated upstream in favour of `k8s.node.cpu.usage`, and later
     * collectors switch it off and then drop it, so reading it would put
     * this monitor back where it started on the next collector bump.
     */
    expect(
      queryConfigs.map((query: any) => {
        return query.metricQueryData.filterData.metricName;
      }),
    ).toEqual(["k8s.node.cpu.usage", "k8s.node.allocatable_cpu"]);
    expect(
      queryConfigs.map((query: any) => {
        return query.metricAliasData.metricVariable;
      }),
    ).toEqual(["used_cpu", "alloc_cpu"]);

    expect(formulaConfigs).toHaveLength(1);
    expect(formulaConfigs[0].metricFormulaData.metricFormula).toBe(
      "(used_cpu / alloc_cpu) * 100",
    );
  });
});

/*
 * The audit's Kubernetes findings, each run through the real metric
 * evaluator (MetricMonitorCriteria) with one series' per-minute samples.
 */
function evaluate(
  id: string,
  samplesByAlias: SamplesByAlias,
): Promise<{ breached: boolean; healthy: boolean }> {
  const step: MonitorStep = getStep(id);
  const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(step);
  const windowMinutes: Record<string, number> = {
    [RollingTime.Past5Minutes]: 5,
    [RollingTime.Past10Minutes]: 10,
    [RollingTime.Past15Minutes]: 15,
  };

  return evaluateTemplateCriteria({
    step,
    viewConfig: monitor.metricViewConfig,
    samplesByAlias,
    windowMinutes: windowMinutes[monitor.rollingTime] as number,
  });
}

describe("KubernetesAlertTemplates - Node Not Ready catches a node that went down", () => {
  /*
   * Regression: the template fired on `= 0`. The k8s_cluster receiver maps
   * Ready to True 1, False 0, Unknown -1, and a node that crashes or loses
   * its network stops posting status: the node controller sets Ready to
   * Unknown. `= 0` never matched that.
   */
  test("fires on Unknown (-1), the value a node that went down reports", async () => {
    expect(
      await evaluate("k8s-node-not-ready", {
        node_ready: [-1, -1, -1, -1, -1],
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("fires on NotReady (0) as before", async () => {
    expect(
      await evaluate("k8s-node-not-ready", { node_ready: [0, 0, 0, 0, 0] }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("recovers at exactly Ready (1), with no unreachable dead band", async () => {
    expect(
      await evaluate("k8s-node-not-ready", { node_ready: [1, 1, 1, 1, 1] }),
    ).toEqual({ breached: false, healthy: true });

    const [, online] = getCriteriaInstances("k8s-node-not-ready");
    expect(online.data.filters[0].filterType).toBe(
      FilterType.GreaterThanOrEqualTo,
    );
    expect(online.data.filters[0].value).toBe(1);
  });

  test("a node that flaps back to Ready inside the window does not fire", async () => {
    expect(
      await evaluate("k8s-node-not-ready", { node_ready: [-1, -1, 1, -1, -1] }),
    ).toEqual({ breached: false, healthy: false });
  });

  test("the catalog says what -1 means", () => {
    expect(
      getKubernetesMetricByMetricName("k8s.node.condition_ready")!.description,
    ).toContain("-1 = Unknown");
  });
});

describe("KubernetesAlertTemplates - CrashLoopBackOff reads what is happening now", () => {
  /*
   * One value a minute per alias: the restarts the agent sent in that
   * minute (k8s.container.restarts.increase, summed), and the share of the
   * minute's samples the container was ready.
   */
  const READY_ALL_WINDOW: Array<number> = Array(15).fill(1);
  const NOT_READY_ALL_WINDOW: Array<number> = Array(15).fill(0);
  const NO_RESTARTS: Array<number> = Array(15).fill(0);

  test("a long-lived container with old restarts does not fire (it used to page at once, forever)", async () => {
    // Its lifetime count is never read: every sample sends 0 more.
    expect(
      await evaluate("k8s-crashloopbackoff", {
        container_restarts: NO_RESTARTS,
        container_ready: READY_ALL_WINDOW,
      }),
    ).toEqual({ breached: false, healthy: true });
  });

  test("a container crash-looping now fires at its third restart (it used to wait for the sixth)", async () => {
    // Restarts 1, 2 and 3 of a new loop, each in a minute of its own.
    const restarts: Array<number> = [
      0, 0, 1, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0,
    ];

    expect(
      await evaluate("k8s-crashloopbackoff", {
        container_restarts: restarts,
        container_ready: NOT_READY_ALL_WINDOW,
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("does not fire on a single one-off restart even if the container stays not ready", async () => {
    /*
     * A single restart is not a crash loop (e.g. a lone OOMKill or a restart
     * right before pod deletion). Requiring > 1 restart (>= 2) prevents one-off
     * restarts from paging while still catching loops at the 5-minute backoff cap.
     */
    const restarts: Array<number> = [...NO_RESTARTS];
    restarts[7] = 1;

    expect(
      await evaluate("k8s-crashloopbackoff", {
        container_restarts: restarts,
        container_ready: NOT_READY_ALL_WINDOW,
      }),
    ).toEqual({ breached: false, healthy: false });
  });

  test("fires on two or more restarts of a container that stays not ready", async () => {
    const restarts: Array<number> = [...NO_RESTARTS];
    restarts[3] = 1;
    restarts[10] = 1;

    expect(
      await evaluate("k8s-crashloopbackoff", {
        container_restarts: restarts,
        container_ready: NOT_READY_ALL_WINDOW,
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("a container sampled minutes apart fires: each sample brings every restart since the last one", async () => {
    // Three minutes of the window hold a sample; between them, 2, 1 and 3 restarts.
    expect(
      await evaluate("k8s-crashloopbackoff", {
        container_restarts: [2, 1, 3],
        container_ready: [0, 0, 0],
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("a one-off restart of a container that came straight back and stayed ready does not page", async () => {
    const restarts: Array<number> = [...NO_RESTARTS];
    restarts[3] = 1;
    const ready: Array<number> = [...READY_ALL_WINDOW];
    ready[3] = 0.5;

    expect(
      await evaluate("k8s-crashloopbackoff", {
        container_restarts: restarts,
        container_ready: ready,
      }),
    ).toEqual({ breached: false, healthy: true });
  });

  test("clears when the container stops restarting", async () => {
    expect(
      await evaluate("k8s-crashloopbackoff", {
        container_restarts: NO_RESTARTS,
        container_ready: NOT_READY_ALL_WINDOW,
      }),
    ).toEqual({ breached: false, healthy: true });
  });

  test("whatever the readiness, a window with no restart never fires and always clears", async () => {
    const random: SeededRandom = seededRandom(1407);

    for (let draw: number = 0; draw < 50; draw++) {
      const ready: Array<number> = Array.from({ length: 15 }, (): number => {
        return random(2);
      });

      expect({
        ready,
        verdict: await evaluate("k8s-crashloopbackoff", {
          container_restarts: NO_RESTARTS,
          container_ready: ready,
        }),
      }).toEqual({ ready, verdict: { breached: false, healthy: true } });
    }
  });

  test("more than one restart in the window fires while the container is mostly not ready, and none while it is mostly ready or restarted only once", async () => {
    const random: SeededRandom = seededRandom(5_452);

    for (let draw: number = 0; draw < 60; draw++) {
      const restarts: Array<number> = [...NO_RESTARTS];
      const restartCount: number = 1 + random(6);

      for (let index: number = 0; index < restartCount; index++) {
        const minute: number = random(15);
        restarts[minute] = (restarts[minute] as number) + 1;
      }

      // Ready in fewer than half the minutes, or in more than 55% of them.
      const readyMinutes: number = draw % 2 === 0 ? random(7) : 9 + random(7);
      const ready: Array<number> = Array.from(
        { length: 15 },
        (_: unknown, minute: number): number => {
          return minute < readyMinutes ? 1 : 0;
        },
      );
      const mostlyNotReady: boolean = readyMinutes < 7.5;

      expect({
        restarts,
        readyMinutes,
        verdict: await evaluate("k8s-crashloopbackoff", {
          container_restarts: restarts,
          container_ready: ready,
        }),
      }).toEqual({
        restarts,
        readyMinutes,
        verdict: !mostlyNotReady
          ? { breached: false, healthy: true }
          : restartCount > 1
            ? { breached: true, healthy: false }
            : { breached: false, healthy: false },
      });
    }
  });
});

describe("KubernetesAlertTemplates - High Node Memory reads the working set", () => {
  test("divides the working set, not usage with page cache, by allocatable memory", () => {
    const queries: Array<any> = getQueryConfigs("k8s-high-memory");

    expect(
      queries.map((query: any) => {
        return query.metricQueryData.filterData.metricName;
      }),
    ).toEqual(["k8s.node.memory.working_set", "k8s.node.allocatable_memory"]);
    expect(AGENT_EMITTED_METRIC_NAMES).toContain("k8s.node.memory.working_set");
    expect(
      getKubernetesMetricByMetricName("k8s.node.memory.working_set"),
    ).toBeDefined();
  });

  test("a node whose memory is mostly reclaimable cache does not fire", async () => {
    // 60 of 64 GiB "used", 40 of it cache: the working set is 20 GiB.
    const gib: number = 1024 * 1024 * 1024;

    expect(
      await evaluate("k8s-high-memory", {
        used_mem: Array(5).fill(20 * gib),
        alloc_mem: Array(5).fill(64 * gib),
      }),
    ).toEqual({ breached: false, healthy: true });
    expect(
      await evaluate("k8s-high-memory", {
        used_mem: Array(5).fill(60 * gib),
        alloc_mem: Array(5).fill(64 * gib),
      }),
    ).toEqual({ breached: true, healthy: false });
  });
});

describe("KubernetesAlertTemplates - Job Failures clear on their own", () => {
  /*
   * One value a minute: the failed pods the agent sent in that minute
   * (k8s.job.failed_pods.increase, summed per Job).
   */
  const NO_FAILURES: Array<number> = Array(15).fill(0);

  test("a Job that failed once and then succeeded on its retry stops alerting", async () => {
    // Its status.failed stays at 1 for the life of the Job; every sample sends 0 more.
    expect(
      await evaluate("k8s-job-failures", { failed_pods: NO_FAILURES }),
    ).toEqual({ breached: false, healthy: true });
  });

  test("a Job whose pods fail in the window fires", async () => {
    // Three failures, each in a minute of its own.
    expect(
      await evaluate("k8s-job-failures", {
        failed_pods: [0, 0, 1, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0],
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("fires on a single failure, wherever it fell between two samples", async () => {
    /*
     * The per-minute delta saw a single failure only when it fell between
     * two samples of the same minute: even odds. The increase a sample
     * sends counts it wherever it fell.
     */
    const failures: Array<number> = [...NO_FAILURES];
    failures[9] = 1;

    expect(
      await evaluate("k8s-job-failures", { failed_pods: failures }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("a Job sampled minutes apart fires: each sample brings every failure since the last one", async () => {
    // Three minutes of the window hold a sample; between them, 2, 0 and 1 failures.
    expect(
      await evaluate("k8s-job-failures", { failed_pods: [2, 0, 1] }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("whatever the Job's failures, it fires on any in the window and clears on none", async () => {
    const random: SeededRandom = seededRandom(5_460);

    for (let draw: number = 0; draw < 60; draw++) {
      const failures: Array<number> = [...NO_FAILURES];
      const failureCount: number = draw % 3 === 0 ? 0 : 1 + random(7);

      for (let index: number = 0; index < failureCount; index++) {
        const minute: number = random(15);
        failures[minute] = (failures[minute] as number) + 1;
      }

      expect({
        failures,
        verdict: await evaluate("k8s-job-failures", { failed_pods: failures }),
      }).toEqual({
        failures,
        verdict:
          failureCount > 0
            ? { breached: true, healthy: false }
            : { breached: false, healthy: true },
      });
    }
  });

  test("sums the failed pods the agent sends with each sample, never the lifetime count", () => {
    const [offline, online] = getCriteriaInstances("k8s-job-failures");
    const queries: Array<any> = getQueryConfigs("k8s-job-failures");
    const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(
      getStep("k8s-job-failures"),
    );

    expect(
      queries.map((query: any) => {
        return [
          query.metricAliasData.metricVariable,
          query.metricQueryData.filterData.metricName,
          query.metricQueryData.filterData.aggegationType,
          query.metricQueryData.groupByAttributeKeys,
        ];
      }),
    ).toEqual([
      [
        "failed_pods",
        "k8s.job.failed_pods.increase",
        MetricsAggregationType.Sum,
        ["resource.k8s.namespace.name", "resource.k8s.job.name"],
      ],
    ]);
    // No formula: the criteria compare the failures query itself.
    expect(monitor.metricViewConfig.formulaConfigs).toEqual([]);
    // What the root cause and the chart call it.
    expect(queries[0].metricAliasData.title).toBe("Failed Job Pods");
    expect(queries[0].metricAliasData.legend).toBe("Failed Job Pods");
    // A count: no unit to convert from or to.
    expect(queries[0].metricAliasData.legendUnit).toBeUndefined();
    expect(monitor.rollingTime).toBe(RollingTime.Past15Minutes);

    for (const instance of [offline, online]) {
      expect(
        (instance.data.filters as Array<any>).map((filter: any) => {
          return [
            filter.metricMonitorOptions.metricAlias,
            filter.metricMonitorOptions.metricAggregationType,
          ];
        }),
      ).toEqual([["failed_pods", EvaluateOverTimeType.Sum]]);
    }

    expect(offline.data.description).not.toContain("same minute");
    expect(offline.data.description).not.toContain("lower bound");
    expect(offline.data.description).toContain(
      "counted from the failed pods the agent sends with each sample",
    );
  });

  test("no Kubernetes template reads the lifetime failed-pod count, which only ever grows", () => {
    for (const template of getAllKubernetesAlertTemplates()) {
      for (const query of getQueryConfigs(template.id)) {
        expect({
          template: template.id,
          metric: query.metricQueryData.filterData.metricName,
        }).not.toEqual({
          template: template.id,
          metric: "k8s.job.failed_pods",
        });
      }
    }
  });

  test("says what it reads, that every failure counts, what it cannot see, and that an older agent sends none of it", () => {
    const template: KubernetesAlertTemplate =
      getKubernetesAlertTemplateById("k8s-job-failures")!;

    expect(template.name).toBe("Job Failures");
    expect(template.description).toContain("k8s.job.failed_pods.increase");
    expect(template.description).toContain("every failure counts");
    expect(template.description).toContain(
      "A Job recreated under the same name starts a new count.",
    );
    expect(template.description).toContain(
      "Failures before the agent's first sample of a Job, in its first half-minute, are not counted.",
    );
    expect(template.description).toContain(
      "An older Kubernetes agent does not send the increase: upgrade the agent first.",
    );
    // Rendered as text on the recommendation card, so no code spans.
    expect(template.description).not.toContain("`");
    // The limits of the per-minute delta it no longer has.
    expect(template.description).not.toContain("same minute");
    expect(template.description).not.toContain("can go unseen");
    expect(template.summary).toBe("A pod of a job fails within 15 minutes.");
  });

  test("reads the metric the agent's cluster collector makes, from the count it keeps sending", () => {
    const config: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../../HelmChart/Public/kubernetes-agent/templates/configmap-deployment.yaml",
      ),
      "utf8",
    );

    expect(config).toContain(
      '- copy_metric(name="k8s.job.failed_pods.increase", description="Pods of the Job that failed since the agent\'s previous sample of it.") where name == "k8s.job.failed_pods"',
    );
    expect(config).toContain(
      '- convert_gauge_to_sum("cumulative", true) where name == "k8s.job.failed_pods.increase"',
    );
    expect(config).toContain(
      `  ${CUMULATIVE_TO_DELTA}/job-failures-increase:\n        include:\n          metrics:\n            - k8s.job.failed_pods.increase\n          match_type: strict\n        initial_value: drop\n`,
    );
    expect(config).toContain(
      `            - transform/job-failures-increase\n            - ${CUMULATIVE_TO_DELTA}/job-failures-increase\n`,
    );
    expect(AGENT_EMITTED_METRIC_NAMES).toContain(
      "k8s.job.failed_pods.increase",
    );
    expect(AGENT_EMITTED_METRIC_NAMES).toContain("k8s.job.failed_pods");
  });
});

/*
 * The three alerts the cluster's own pages already flag (KubernetesHealth)
 * and no template watched: a StatefulSet short of ready pods, a DaemonSet
 * with nodes that have no ready pod of it, and a node under memory, disk or
 * PID pressure.
 */
describe("KubernetesAlertTemplates - what the cluster's pages flag, as alerts", () => {
  test("StatefulSet Replica Mismatch computes desired - ready, per namespace + StatefulSet, on both queries", () => {
    const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(
      getStep("k8s-statefulset-replica-mismatch"),
    );

    expect(
      (monitor.metricViewConfig.queryConfigs as Array<any>).map(
        (query: any) => {
          return [
            query.metricAliasData.metricVariable,
            query.metricQueryData.filterData.metricName,
            query.metricQueryData.filterData.aggegationType,
            query.metricQueryData.groupByAttributeKeys,
          ];
        },
      ),
    ).toEqual(
      [
        ["desired_pods", "k8s.statefulset.desired_pods"],
        ["ready_pods", "k8s.statefulset.ready_pods"],
      ].map(([alias, metricName]: Array<string>) => {
        return [
          alias,
          metricName,
          MetricsAggregationType.Avg,
          ["resource.k8s.namespace.name", "resource.k8s.statefulset.name"],
        ];
      }),
    );
    expect(
      (monitor.metricViewConfig.formulaConfigs as Array<any>).map(
        (formula: any) => {
          return [
            formula.metricAliasData.metricVariable,
            formula.metricFormulaData.metricFormula,
            formula.metricAliasData.legendUnit,
          ];
        },
      ),
    ).toEqual([
      ["statefulset_replica_shortfall", "desired_pods - ready_pods", ""],
    ]);
    expect(monitor.resourceScope).toBe(KubernetesResourceScope.Workload);
    expect(monitor.rollingTime).toBe(RollingTime.Past15Minutes);
  });

  test("StatefulSet Replica Mismatch fires on a shortfall held for the window, and recovers at or below zero", async () => {
    const id: string = "k8s-statefulset-replica-mismatch";

    expect(
      await evaluate(id, {
        desired_pods: Array(15).fill(3),
        ready_pods: Array(15).fill(2),
      }),
    ).toEqual({ breached: true, healthy: false });
    expect(
      await evaluate(id, {
        desired_pods: Array(15).fill(3),
        ready_pods: Array(15).fill(3),
      }),
    ).toEqual({ breached: false, healthy: true });
    // An update that brought a pod back inside the window: no page.
    expect(
      await evaluate(id, {
        desired_pods: Array(15).fill(3),
        ready_pods: [...Array(14).fill(2), 3],
      }),
    ).toEqual({ breached: false, healthy: false });
  });

  test("DaemonSet Pods Not Ready computes desired - ready nodes, per namespace + DaemonSet", async () => {
    const id: string = "k8s-daemonset-pods-not-ready";
    const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(
      getStep(id),
    );

    expect(
      (monitor.metricViewConfig.queryConfigs as Array<any>).map(
        (query: any) => {
          return [
            query.metricAliasData.metricVariable,
            query.metricQueryData.filterData.metricName,
            query.metricQueryData.groupByAttributeKeys,
          ];
        },
      ),
    ).toEqual([
      [
        "desired_nodes",
        "k8s.daemonset.desired_scheduled_nodes",
        ["resource.k8s.namespace.name", "resource.k8s.daemonset.name"],
      ],
      [
        "ready_nodes",
        "k8s.daemonset.ready_nodes",
        ["resource.k8s.namespace.name", "resource.k8s.daemonset.name"],
      ],
    ]);
    expect(
      (monitor.metricViewConfig.formulaConfigs as Array<any>)[0]
        .metricFormulaData.metricFormula,
    ).toBe("desired_nodes - ready_nodes");
    expect(monitor.rollingTime).toBe(RollingTime.Past15Minutes);

    expect(
      await evaluate(id, {
        desired_nodes: Array(15).fill(5),
        ready_nodes: Array(15).fill(4),
      }),
    ).toEqual({ breached: true, healthy: false });
    expect(
      await evaluate(id, {
        desired_nodes: Array(15).fill(5),
        ready_nodes: Array(15).fill(5),
      }),
    ).toEqual({ breached: false, healthy: true });
  });

  test("DaemonSet Pods Not Ready is not DaemonSet Misscheduled Nodes: each says what it measures", () => {
    const notReady: KubernetesAlertTemplate = getKubernetesAlertTemplateById(
      "k8s-daemonset-pods-not-ready",
    )!;
    const misscheduled: KubernetesAlertTemplate =
      getKubernetesAlertTemplateById("k8s-daemonset-unavailable")!;

    expect(notReady.name).toBe("DaemonSet Pods Not Ready");
    expect(notReady.description).toContain(
      "k8s.daemonset.desired_scheduled_nodes - k8s.daemonset.ready_nodes",
    );
    // What it fires next to, and what a long rollout reads as.
    expect(notReady.description).toContain("Node Not Ready");
    expect(notReady.description).toContain("lengthen the Time Range");
    expect(misscheduled.name).toBe("DaemonSet Misscheduled Nodes");
  });

  test("Node Under Pressure sums the three pressure conditions, per node", () => {
    const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(
      getStep("k8s-node-pressure"),
    );

    expect(
      (monitor.metricViewConfig.queryConfigs as Array<any>).map(
        (query: any) => {
          return [
            query.metricAliasData.metricVariable,
            query.metricQueryData.filterData.metricName,
            query.metricQueryData.filterData.aggegationType,
            query.metricQueryData.groupByAttributeKeys,
          ];
        },
      ),
    ).toEqual(
      [
        ["memory_pressure", "k8s.node.condition_memory_pressure"],
        ["disk_pressure", "k8s.node.condition_disk_pressure"],
        ["pid_pressure", "k8s.node.condition_pid_pressure"],
      ].map(([alias, metricName]: Array<string>) => {
        return [
          alias,
          metricName,
          MetricsAggregationType.Max,
          ["resource.k8s.node.name"],
        ];
      }),
    );
    expect(
      (monitor.metricViewConfig.formulaConfigs as Array<any>).map(
        (formula: any) => {
          return [
            formula.metricAliasData.metricVariable,
            formula.metricFormulaData.metricFormula,
          ];
        },
      ),
    ).toEqual([
      [
        "node_pressure_conditions",
        "memory_pressure + disk_pressure + pid_pressure",
      ],
    ]);
    expect(monitor.resourceScope).toBe(KubernetesResourceScope.Node);
    expect(monitor.rollingTime).toBe(RollingTime.Past10Minutes);
  });

  test("Node Under Pressure fires on any one pressure held for ten minutes", async () => {
    const id: string = "k8s-node-pressure";
    const none: Array<number> = Array(10).fill(0);
    const all: Array<number> = Array(10).fill(1);

    for (const pressured of [
      "memory_pressure",
      "disk_pressure",
      "pid_pressure",
    ]) {
      const samples: SamplesByAlias = {
        memory_pressure: none,
        disk_pressure: none,
        pid_pressure: none,
      };
      samples[pressured] = all;

      expect({ pressured, ...(await evaluate(id, samples)) }).toEqual({
        pressured,
        breached: true,
        healthy: false,
      });
    }

    expect(
      await evaluate(id, {
        memory_pressure: none,
        disk_pressure: none,
        pid_pressure: none,
      }),
    ).toEqual({ breached: false, healthy: true });
  });

  test("Node Under Pressure leaves a node that stopped reporting to Node Not Ready", async () => {
    const unknown: Array<number> = Array(10).fill(-1);

    expect(
      await evaluate("k8s-node-pressure", {
        memory_pressure: unknown,
        disk_pressure: unknown,
        pid_pressure: unknown,
      }),
    ).toEqual({ breached: false, healthy: true });
    expect(
      await evaluate("k8s-node-not-ready", {
        node_ready: Array(5).fill(-1),
      }),
    ).toEqual({ breached: true, healthy: false });
  });

  test("a pressure that cleared inside the window does not fire", async () => {
    expect(
      await evaluate("k8s-node-pressure", {
        memory_pressure: [...Array(9).fill(1), 0],
        disk_pressure: Array(10).fill(0),
        pid_pressure: Array(10).fill(0),
      }),
    ).toEqual({ breached: false, healthy: false });
  });

  test("the agent reports every condition these read, and the catalog says what the values mean", () => {
    for (const metricName of [
      "k8s.statefulset.desired_pods",
      "k8s.statefulset.ready_pods",
      "k8s.daemonset.desired_scheduled_nodes",
      "k8s.daemonset.ready_nodes",
      "k8s.node.condition_memory_pressure",
      "k8s.node.condition_disk_pressure",
      "k8s.node.condition_pid_pressure",
    ]) {
      expect(AGENT_EMITTED_METRIC_NAMES).toContain(metricName);
      expect(getKubernetesMetricByMetricName(metricName)?.unit).toBe("count");
    }

    const config: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../../HelmChart/Public/kubernetes-agent/templates/configmap-deployment.yaml",
      ),
      "utf8",
    );
    expect(config).toContain(
      "node_conditions_to_report:\n          - Ready\n          - MemoryPressure\n          - DiskPressure\n          - PIDPressure\n",
    );

    for (const metricName of [
      "k8s.node.condition_memory_pressure",
      "k8s.node.condition_disk_pressure",
      "k8s.node.condition_pid_pressure",
    ]) {
      const description: string =
        getKubernetesMetricByMetricName(metricName)!.description;
      expect(description).toContain("1 = True");
      expect(description).toContain("-1 = Unknown");
      // True is the bad state: any sample under pressure.
      expect(
        getKubernetesMetricByMetricName(metricName)!.defaultAggregation,
      ).toBe(MetricsAggregationType.Max);
    }
  });

  test("a Kubernetes object's page offers the templates that watch it, and every one exists", () => {
    const facts: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesPartFacts.ts",
      ),
      "utf8",
    );
    const block: string = facts.slice(
      facts.indexOf("export const KUBERNETES_PART_ALERT_TEMPLATE_IDS"),
    );
    const ids: Array<string> = Array.from(
      block.slice(0, block.indexOf("};")).matchAll(/"(k8s-[a-z0-9-]+)"/g),
    ).map((match: RegExpMatchArray): string => {
      return match[1] as string;
    });

    expect(ids).toEqual(
      expect.arrayContaining([
        "k8s-statefulset-replica-mismatch",
        "k8s-daemonset-pods-not-ready",
        "k8s-node-pressure",
      ]),
    );
    for (const id of ids) {
      expect({
        id,
        exists: Boolean(getKubernetesAlertTemplateById(id)),
      }).toEqual({ id, exists: true });
    }
  });
});

describe("KubernetesAlertTemplates - HPA Saturated at Max Replicas", () => {
  function hpa(data: {
    current: number;
    min: number;
    max: number;
  }): SamplesByAlias {
    return {
      current_replicas: Array(5).fill(data.current),
      max_replicas: Array(5).fill(data.max),
      min_replicas: Array(5).fill(data.min),
    };
  }

  test("an HPA idling at a floor within 10% of its ceiling does not fire (it used to, forever)", async () => {
    expect(
      await evaluate(
        "k8s-hpa-at-max-replicas",
        hpa({ current: 9, min: 9, max: 10 }),
      ),
    ).toEqual({ breached: false, healthy: true });
  });

  test("an HPA that cannot scale (min = max) does not fire", async () => {
    expect(
      await evaluate(
        "k8s-hpa-at-max-replicas",
        hpa({ current: 4, min: 4, max: 4 }),
      ),
    ).toEqual({ breached: false, healthy: true });
  });

  test("an HPA that scaled up to its ceiling fires", async () => {
    expect(
      await evaluate(
        "k8s-hpa-at-max-replicas",
        hpa({ current: 10, min: 2, max: 10 }),
      ),
    ).toEqual({ breached: true, healthy: false });
    expect(
      await evaluate(
        "k8s-hpa-at-max-replicas",
        hpa({ current: 10, min: 9, max: 10 }),
      ),
    ).toEqual({ breached: true, healthy: false });
  });

  test("an HPA with headroom left does not fire", async () => {
    expect(
      await evaluate(
        "k8s-hpa-at-max-replicas",
        hpa({ current: 5, min: 2, max: 10 }),
      ),
    ).toEqual({ breached: false, healthy: true });
  });

  test("reads current, max and min replicas of the same HPA", () => {
    expect(
      getQueryConfigs("k8s-hpa-at-max-replicas").map((query: any) => {
        return [
          query.metricQueryData.filterData.metricName,
          query.metricQueryData.groupByAttributeKeys,
        ];
      }),
    ).toEqual(
      [
        "k8s.hpa.current_replicas",
        "k8s.hpa.max_replicas",
        "k8s.hpa.min_replicas",
      ].map((metricName: string) => {
        return [
          metricName,
          ["resource.k8s.namespace.name", "resource.k8s.hpa.name"],
        ];
      }),
    );
  });
});

/*
 * A persistent volume claim filling up (#9539): the claims list's red bar,
 * as a monitor. Its data is the kubeletstats volume group the agent names by
 * claim; every other volume of a pod (a configMap, a token) names none.
 */
describe("KubernetesAlertTemplates - PVC Almost Full", () => {
  const gib: number = 1024 * 1024 * 1024;

  function claim(usedGiB: number, capacityGiB: number = 50): SamplesByAlias {
    return {
      free_bytes: Array(5).fill((capacityGiB - usedGiB) * gib),
      capacity_bytes: Array(5).fill(capacityGiB * gib),
    };
  }

  test("is a Storage warning the picker and the cluster's recommendations offer", () => {
    const template: KubernetesAlertTemplate | undefined =
      getKubernetesAlertTemplateById("k8s-pvc-almost-full");

    expect(template?.category).toBe("Storage");
    expect(template?.severity).toBe("Warning");
    expect(template?.summary).toBe(
      "A persistent volume claim is more than 90% full.",
    );
  });

  test("reads only the volumes a claim backs, on both sides of the ratio", () => {
    for (const query of getQueryConfigs("k8s-pvc-almost-full")) {
      expect(query.metricQueryData.filterData.attributes).toEqual({
        "resource.k8s.volume.type": "persistentVolumeClaim",
      });
      expect(AGENT_EMITTED_METRIC_NAMES).toContain(
        query.metricQueryData.filterData.metricName,
      );
    }
  });

  test("a claim more than 90% full fires, and one with room does not", async () => {
    expect(await evaluate("k8s-pvc-almost-full", claim(46))).toEqual({
      breached: true,
      healthy: false,
    });
    expect(await evaluate("k8s-pvc-almost-full", claim(25))).toEqual({
      breached: false,
      healthy: true,
    });
  });

  test("weighs a claim by its own size: 4 GiB free is plenty on 40 GiB and nothing on 5000", async () => {
    expect(await evaluate("k8s-pvc-almost-full", claim(4996, 5000))).toEqual({
      breached: true,
      healthy: false,
    });
    expect(await evaluate("k8s-pvc-almost-full", claim(30, 40))).toEqual({
      breached: false,
      healthy: true,
    });
  });

  test("says what it needs: a mounted claim, a filesystem, and an agent that names claims", () => {
    const description: string = getKubernetesAlertTemplateById(
      "k8s-pvc-almost-full",
    )!.description;

    expect(description).toContain("running pod mounts it");
    expect(description).toContain("raw block device");
    expect(description).toContain("kubeletstats.volumeMetrics.enabled");
  });

  test("tells the on-call engineer what to do about it", () => {
    const incident: string = getIncidentDescription("k8s-pvc-almost-full");

    expect(incident).toContain("expand the claim");
    expect(incident).toContain('"Affected resource"');
  });
});

/*
 * The storage templates fire where the pages draw a disk red and the
 * cluster's Needs attention lists it as critical (#9643, #9645): the lines
 * KubernetesStorageHealth reads from StorageUsage. A template that kept a
 * number of its own would drift the day a line moved. A claim's line is 90%;
 * a disk that holds a node's container images is almost full at 85%, where
 * the kubelet starts deleting images and evicting pods from it (#10057).
 */
describe("KubernetesAlertTemplates - the storage templates fire at the pages' lines", () => {
  test("PVC Almost Full fires above the claims list's critical line and recovers below it, past the shared dead band", () => {
    const line: number = KUBERNETES_STORAGE_USAGE_THRESHOLDS.criticalPercent;
    const [offline, online] = getCriteriaInstances("k8s-pvc-almost-full");

    expect(offline.data.filters[0].filterType).toBe(FilterType.GreaterThan);
    expect(offline.data.filters[0].value).toBe(line);
    expect(online.data.filters[0].filterType).toBe(
      FilterType.LessThanOrEqualTo,
    );
    // The firing line's own dead band, as every template's recovery.
    expect(online.data.filters[0].value).toBe(
      getRecoveryThreshold({
        filterType: FilterType.GreaterThan,
        value: line,
      }),
    );

    const template: KubernetesAlertTemplate = getKubernetesAlertTemplateById(
      "k8s-pvc-almost-full",
    )!;
    expect(template.summary).toContain(`${line}%`);
    expect(template.description).toContain(`${line}%`);
    expect(offline.data.incidents[0].title).toContain(`(>${line}%)`);
  });

  test.each(["k8s-high-disk-usage", "k8s-node-image-disk-almost-full"])(
    "%s fires above the image disk's critical line and recovers at its nearly-full line, where image garbage collection brings a disk down to",
    (id: string) => {
      const line: number =
        KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS.criticalPercent;
      const [offline, online] = getCriteriaInstances(id);

      expect(offline.data.filters[0].filterType).toBe(FilterType.GreaterThan);
      expect(offline.data.filters[0].value).toBe(line);
      expect(online.data.filters[0].filterType).toBe(
        FilterType.LessThanOrEqualTo,
      );
      expect(online.data.filters[0].value).toBe(
        KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS.warningPercent,
      );
      /*
       * The shared dead band would wait for 76.5%, under the 80% the
       * kubelet cleans a disk down to: an incident that never resolved.
       */
      expect(
        getRecoveryThreshold({
          filterType: FilterType.GreaterThan,
          value: line,
        }),
      ).toBeLessThan(online.data.filters[0].value);

      const template: KubernetesAlertTemplate =
        getKubernetesAlertTemplateById(id)!;
      expect(template.summary).toContain(`${line}%`);
      expect(template.description).toContain(`${line}%`);
      expect(offline.data.incidents[0].title).toContain(`(>${line}%)`);
    },
  );

  test("a claim's line is the claims list's: almost out of space at 90% used", () => {
    expect(KUBERNETES_STORAGE_USAGE_THRESHOLDS).toBe(
      DEFAULT_STORAGE_USAGE_THRESHOLDS,
    );
    expect(KUBERNETES_STORAGE_USAGE_THRESHOLDS.criticalPercent).toBe(90);
  });

  test("a disk that holds the images is almost full at the kubelet's 85%, nearly full at the same 80%", () => {
    expect(KUBERNETES_IMAGE_DISK_USAGE_THRESHOLDS).toEqual({
      warningPercent: 80,
      criticalPercent: 85,
    });
  });

  test("High Node Disk Usage reads the node's root filesystem as the kubelet does", () => {
    const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(
      getStep("k8s-high-disk-usage"),
    );
    const metricNames: Array<string> = (
      monitor.metricViewConfig.queryConfigs as Array<any>
    ).map((query: any): string => {
      return query.metricQueryData.filterData.metricName;
    });

    expect(metricNames).toEqual([
      "k8s.node.filesystem.available",
      "k8s.node.filesystem.capacity",
    ]);
    // Both come with the agent's node group by default.
    for (const name of metricNames) {
      expect(AGENT_EMITTED_METRIC_NAMES.has(name)).toBe(true);
    }
  });

  test("High Node Disk Usage says where the kubelet's line is on a disk that also holds the images, and which template watches an image disk of its own", () => {
    const template: KubernetesAlertTemplate = getKubernetesAlertTemplateById(
      "k8s-high-disk-usage",
    )!;

    expect(template.description).toContain("imagefs.available<15%");
    expect(template.description).toContain("nodefs.available<10%");
    expect(template.description).toContain(
      "On most nodes the root filesystem also holds the container images, and by default the kubelet starts deleting unused images and evicting pods from it once it is 85% full",
    );
    expect(template.description).toContain("Node Image Disk Almost Full");
    // Where its query cannot tell, it says it fires early.
    expect(template.description).toContain(
      "its kubelet evicts pods by its root filesystem from 90% (nodefs.available<10%): this fires 5 points before that there",
    );
    // The kubelet's lines are no longer said to be this monitor's.
    expect(template.description).not.toContain("which is this monitor's line");
    expect(getIncidentDescription("k8s-high-disk-usage")).toContain(
      "the kubelet is deleting unused images and evicting pods once less than 15% is free (DiskPressure); on a node whose images have a disk of their own it starts at 10% free",
    );
  });
});

/*
 * A node's image disk filling up (#9843). The kubeletstats receiver exports
 * no image filesystem of the node's own (collector 0.165.0), so the template
 * reads what the kubelet reports as each running container's root
 * filesystem, as the Nodes list's Image Disk column does, and says plainly
 * where that is another disk, or none.
 */
describe("KubernetesAlertTemplates - Node Image Disk Almost Full", () => {
  const ID: string = "k8s-node-image-disk-almost-full";
  const gib: number = 1024 * 1024 * 1024;

  function imageDisk(
    usedGiB: number,
    capacityGiB: number = 100,
  ): SamplesByAlias {
    return {
      free_image_disk: Array(5).fill((capacityGiB - usedGiB) * gib),
      capacity_image_disk: Array(5).fill(capacityGiB * gib),
    };
  }

  /*
   * The cluster's recommendations offer it only where some node has an image
   * disk of its own (#10056): KubernetesImageDiskRecommendation.test.ts.
   */
  test("is a Storage warning the picker offers next to High Node Disk Usage", () => {
    const template: KubernetesAlertTemplate | undefined =
      getKubernetesAlertTemplateById(ID);

    expect(template?.name).toBe("Node Image Disk Almost Full");
    expect(template?.category).toBe("Storage");
    expect(template?.severity).toBe("Warning");
    expect(template?.summary).toBe(
      "A node's image disk is more than 85% full.",
    );

    const ids: Array<string> = getAllKubernetesAlertTemplates().map(
      (candidate: KubernetesAlertTemplate): string => {
        return candidate.id;
      },
    );
    expect(ids.indexOf(ID)).toBe(ids.indexOf("k8s-high-disk-usage") + 1);
  });

  test("reads the containers' filesystems, which the agent sends by default, per node and with no filter", () => {
    const monitor: MonitorStepKubernetesMonitor = getKubernetesMonitor(
      getStep(ID),
    );
    const queries: Array<any> = monitor.metricViewConfig
      .queryConfigs as Array<any>;

    expect(
      queries.map((query: any): string => {
        return query.metricQueryData.filterData.metricName;
      }),
    ).toEqual([
      "container.filesystem.available",
      "container.filesystem.capacity",
    ]);
    for (const query of queries) {
      const metricName: string = query.metricQueryData.filterData.metricName;
      expect(AGENT_EMITTED_METRIC_NAMES.has(metricName)).toBe(true);
      expect(getKubernetesMetricByMetricName(metricName)?.unit).toBe("bytes");
      // Every container of the node: no attribute singles one out.
      expect(query.metricQueryData.filterData.attributes || {}).toEqual({});
    }
    expect(monitor.resourceScope).toBe(KubernetesResourceScope.Node);
    expect(monitor.rollingTime).toBe(RollingTime.Past5Minutes);
  });

  test("an image disk more than 85% full fires, and one with room does not", async () => {
    expect(await evaluate(ID, imageDisk(87))).toEqual({
      breached: true,
      healthy: false,
    });
    expect(await evaluate(ID, imageDisk(95))).toEqual({
      breached: true,
      healthy: false,
    });
    expect(await evaluate(ID, imageDisk(50))).toEqual({
      breached: false,
      healthy: true,
    });
  });

  test("at exactly 85% it does not fire, and it recovers once back at 80%", async () => {
    expect((await evaluate(ID, imageDisk(85))).breached).toBe(false);
    // Between the recovery line and the firing one, neither: no flapping.
    expect(await evaluate(ID, imageDisk(83))).toEqual({
      breached: false,
      healthy: false,
    });
    expect((await evaluate(ID, imageDisk(80))).healthy).toBe(true);
  });

  test("a disk the kubelet's image garbage collection brings back to 80% recovers: the incident does not stay open", async () => {
    // imageGCHighThresholdPercent 85 cleans down to imageGCLowThresholdPercent 80.
    expect(await evaluate(ID, imageDisk(80))).toEqual({
      breached: false,
      healthy: true,
    });
    expect((await evaluate(ID, imageDisk(79))).healthy).toBe(true);
  });

  test("the kubelet's image garbage collection band, 80% to 85%, is not an alert on its own", async () => {
    for (const used of [80, 83, 85]) {
      expect((await evaluate(ID, imageDisk(used))).breached).toBe(false);
    }
  });

  test("fires on a disk the kubelet holds just above 85% by evicting pods, which never reaches 90%", async () => {
    expect((await evaluate(ID, imageDisk(86))).breached).toBe(true);
  });

  test("weighs a disk by its own size: 20 GiB free is plenty on 100 GiB and nothing on 500", async () => {
    expect((await evaluate(ID, imageDisk(480, 500))).breached).toBe(true);
    expect((await evaluate(ID, imageDisk(80, 100))).breached).toBe(false);
  });

  test("one minute over the line is not five", async () => {
    const samples: SamplesByAlias = {
      free_image_disk: [50, 50, 50, 50, 5].map((free: number): number => {
        return free * gib;
      }),
      capacity_image_disk: Array(5).fill(100 * gib),
    };

    expect((await evaluate(ID, samples)).breached).toBe(false);
  });

  test("says what the kubelet does as the disk fills, at its default lines", () => {
    const description: string = getKubernetesAlertTemplateById(ID)!.description;

    expect(description).toContain("deletes unused images once it is 85% full");
    expect(description).toContain("imagefs.available<15%");
    expect(description).toContain(
      "a disk that stays above 85% for five minutes is one it could not clean up",
    );
    // DiskPressure taints the node: what the on-call engineer sees first.
    expect(description).toContain(
      "the node reports DiskPressure, takes no new pods and is evicting the ones it runs",
    );
    expect(getIncidentDescription(ID)).toContain(
      "the node takes no new pods and is evicting the ones it runs",
    );
  });

  test("says plainly where its reading is another disk, or none", () => {
    const description: string = getKubernetesAlertTemplateById(ID)!.description;

    expect(description).toContain(
      "(container.filesystem.capacity - container.filesystem.available) / container.filesystem.capacity x 100",
    );
    expect(description).toContain(
      "The agent's collector does not report the node's image filesystem itself",
    );
    // Images on the root filesystem: the root disk, which the other template watches.
    expect(description).toContain(
      "on a node that keeps its images on its root filesystem, as most nodes do, it reads that root filesystem, which High Node Disk Usage watches too, so both fire",
    );
    // The kubelet's split image filesystem: the containers' disk, not the images'.
    expect(description).toContain("KubeletSeparateDiskGC");
    expect(description).toContain(
      "it reads the disk the containers write to, not the images' disk",
    );
    // Nothing to read without a container.
    expect(description).toContain(
      "a node running no container reports nothing",
    );
    // And where to see the real thing.
    expect(description).toContain("Image Disk column");
    expect(description).toContain(
      "kubectl get --raw /api/v1/nodes/<node>/proxy/stats/summary",
    );
    expect(description).toContain("node.runtime.imageFs");
  });

  test("tells the on-call engineer what to do about it", () => {
    const incident: string = getIncidentDescription(ID);

    expect(incident).toContain("images no pod uses");
    expect(incident).toContain("bigger image disk");
    expect(incident).toContain("High Node Disk Usage");
    expect(incident).toContain('"Affected resource"');
    expect(incident).toContain('"Start here"');

    const [offline] = getCriteriaInstances(ID);
    expect(offline.data.incidents[0].title).toBe(
      "[K8s] Node Image Disk Almost Full (>85%) - Test Monitor",
    );
    expect(offline.data.alerts[0].title).toBe(
      "[K8s] Node Image Disk Almost Full (>85%) - Test Monitor",
    );
  });
});
