import { formatReaderFigure } from "Common/Types/DateLanguage";
import {
  getGlobalTranslator,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { formatCompactDuration } from "../../../Utils/Milliseconds";
import OneUptimeDate from "Common/Types/Date";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import KubernetesResourceModel from "Common/Models/DatabaseModels/KubernetesResource";
import ObjectID from "Common/Types/ObjectID";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import GreaterThanOrEqual from "Common/Types/BaseDatabase/GreaterThanOrEqual";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import URL from "Common/Types/API/URL";
import API from "Common/UI/Utils/API/API";
import { APP_API_URL } from "Common/UI/Config";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import { JSONObject } from "Common/Types/JSON";
import {
  KubernetesHealthAssessment,
  KubernetesHealthText,
  assessKubernetesResource,
} from "Common/Types/Kubernetes/KubernetesHealth";
import { StorageUsage } from "Common/Utils/Storage/StorageUsage";

// The kinds the cluster's rules give a status of their own.
const KINDS_WITH_HEALTH_RULES: ReadonlySet<string> = new Set<string>([
  "Pod",
  "Node",
  "Namespace",
  "Deployment",
  "StatefulSet",
  "DaemonSet",
  "Job",
  "CronJob",
  "PersistentVolumeClaim",
  "PersistentVolume",
  "HorizontalPodAutoscaler",
  "DeploymentConfig",
]);

/*
 * A status word of the cluster's rules in English, its values filled in:
 * what a list's filter and sort read, while its cell draws the word in the
 * reader's language (ResourceTable's statusText).
 */
export function kubernetesHealthTextInEnglish(
  text: KubernetesHealthText,
): string {
  let filled: string =
    text.plural && text.plural.count === 1 ? text.plural.one : text.text;
  const values: Record<string, string> = {
    ...(text.values || {}),
    ...(text.plural ? { count: String(text.plural.count) } : {}),
  };
  for (const key of Object.keys(values)) {
    filled = filled.split(`{{${key}}}`).join(values[key] || "");
  }
  return filled;
}

/*
 * Why a row of a Kubernetes list reads as it does, under its status (the
 * shared table's statusReasons): a crash-looping pod's "Last restart:
 * OOMKilled", a failed pod's "Error, exit code 1" - so a list says what is
 * wrong without opening the part (#9537). Only for what needs attention,
 * and never the status's own word again ("CrashLoopBackOff" under
 * "CrashLoopBackOff").
 */
export function getKubernetesListStatusReasons(
  assessment: KubernetesHealthAssessment,
): Array<KubernetesHealthText> {
  if (!assessment.severity) {
    return [];
  }
  const statusWords: string = kubernetesHealthTextInEnglish(assessment.status);
  return assessment.reasons.filter((reason: KubernetesHealthText): boolean => {
    return kubernetesHealthTextInEnglish(reason) !== statusWords;
  });
}

export interface PodMetricAggregate {
  cpuPercent: number;
  memoryBytes: number;
  memoryPercent: number;
}

export interface KubernetesResource {
  name: string;
  namespace: string;
  cpuUtilization: number | null;
  memoryUsageBytes: number | null;
  memoryLimitBytes: number | null;
  /*
   * Memory usage as a percent of a denominator, used by the aggregate
   * list views (Deployments / Namespaces / ...) where memory is a
   * summed "% of node allocatable" coming off the server — parallel to
   * cpuUtilization. Pod/Node/Container lists leave this undefined and
   * render from memoryUsageBytes + memoryLimitBytes instead.
   */
  memoryUtilization?: number | null;
  status: string;
  // The status's colour, from the cluster's rules (ResourceTable).
  statusTone?: "positive" | "warning" | "danger" | "neutral" | undefined;
  // The status as the cluster's rules word it, translated where drawn.
  statusText?:
    | { text: string; values?: Record<string, string> | undefined }
    | undefined;
  // Why, under the status, for what needs attention (ResourceTable).
  statusReasons?: Array<KubernetesHealthText> | undefined;
  age: string;
  additionalAttributes: Record<string, string>;
  /*
   * A claim's used and free, or a node's root disk's, for the Used and Free
   * columns (ResourceTable).
   */
  storageUsage?:
    | { usage: StorageUsage | null; noUsageText?: string | undefined }
    | undefined;
  // A node's image filesystem, when it is a disk of its own (ResourceTable).
  secondaryStorageUsage?:
    | { usage: StorageUsage | null; noUsageText?: string | undefined }
    | undefined;
}

export interface KubernetesTopPods {
  // The pods using the most CPU, as a share of their node's allocatable CPU.
  byCpu: Array<KubernetesResource>;
  // The pods using the most memory, in bytes.
  byMemory: Array<KubernetesResource>;
}

export default class KubernetesResourceUtils {
  /*
   * The cluster overview's Top pods (#12428): the `count` pods using the
   * most CPU and the `count` using the most memory, read off the pods'
   * snapshot rows as the Pods list reads them (fetchInventoryResources):
   * latestCpuPercent, already a share of the pod's node allocatable CPU,
   * latestMemoryBytes and latestMemoryPercent, fresh within
   * METRIC_STALE_MS. Two reads of `count` rows, ordered and cut on the
   * server.
   *
   * Before, the overview read every pod's per-minute CPU and memory for an
   * hour from the metrics, each row with its series' whole attribute map,
   * up to 10,000 rows a read (5 to 15 MB on a cluster of a few hundred
   * pods), on load and every 30 seconds, to show ten rows.
   */
  public static async fetchTopPods(options: {
    kubernetesClusterId: ObjectID;
    count: number;
  }): Promise<KubernetesTopPods> {
    const freshSince: Date = OneUptimeDate.addRemoveSeconds(
      OneUptimeDate.getCurrentDate(),
      -KubernetesResourceUtils.METRIC_STALE_MS / 1000,
    );

    const readTop: (
      column: "latestCpuPercent" | "latestMemoryBytes",
    ) => Promise<Array<KubernetesResource>> = async (
      column: "latestCpuPercent" | "latestMemoryBytes",
    ): Promise<Array<KubernetesResource>> => {
      const result: ListResult<KubernetesResourceModel> =
        await ModelAPI.getList<KubernetesResourceModel>({
          modelType: KubernetesResourceModel,
          query: {
            kubernetesClusterId: options.kubernetesClusterId,
            kind: "Pod",
            metricsUpdatedAt: new GreaterThanOrEqual<Date>(freshSince),
            [column]: new NotNull(),
          },
          select: {
            name: true,
            namespaceKey: true,
            latestCpuPercent: true,
            latestMemoryBytes: true,
            latestMemoryPercent: true,
          },
          skip: 0,
          limit: options.count,
          sort: {
            [column]: SortOrder.Descending,
          },
        });

      return result.data.map(
        (row: KubernetesResourceModel): KubernetesResource => {
          return {
            name: row.name || "",
            namespace: row.namespaceKey || "",
            cpuUtilization: KubernetesResourceUtils.toNumberOrNull(
              row.latestCpuPercent,
            ),
            memoryUsageBytes: KubernetesResourceUtils.toNumberOrNull(
              row.latestMemoryBytes,
            ),
            memoryLimitBytes: null,
            memoryUtilization: KubernetesResourceUtils.toNumberOrNull(
              row.latestMemoryPercent,
            ),
            status: "",
            age: "",
            additionalAttributes: {},
          };
        },
      );
    };

    const [byCpu, byMemory]: [
      Array<KubernetesResource>,
      Array<KubernetesResource>,
    ] = await Promise.all([
      readTop("latestCpuPercent"),
      readTop("latestMemoryBytes"),
    ]);

    return { byCpu, byMemory };
  }

  // A snapshot number: decimal and bigint columns come back as text.
  private static toNumberOrNull(value: unknown): number | null {
    if (value === null || value === undefined || value === "") {
      return null;
    }

    const parsed: number = Number(value);

    return Number.isFinite(parsed) ? parsed : null;
  }

  /*
   * An object's age, as kubectl's AGE column says it: "12s", "5m", "3h",
   * "2d", "4mo" in English, the reader's short units and digits in their
   * language ("5 Min.", "۴ ماه"; #8455).
   */
  public static formatAge(
    creationTimestamp: string | undefined,
    translator: Translator = getGlobalTranslator(),
  ): string {
    if (!creationTimestamp) {
      return "N/A";
    }
    const created: Date = new Date(creationTimestamp);
    const now: Date = new Date();
    const diffMs: number = now.getTime() - created.getTime();
    const diffSec: number = Math.floor(diffMs / 1000);

    if (diffSec < 60) {
      return formatCompactDuration(translator, { seconds: diffSec });
    }
    const diffMin: number = Math.floor(diffSec / 60);
    if (diffMin < 60) {
      return formatCompactDuration(translator, { minutes: diffMin });
    }
    const diffHours: number = Math.floor(diffMin / 60);
    if (diffHours < 24) {
      return formatCompactDuration(translator, { hours: diffHours });
    }
    const diffDays: number = Math.floor(diffHours / 24);
    if (diffDays < 30) {
      return formatCompactDuration(translator, { days: diffDays });
    }
    const diffMonths: number = Math.floor(diffDays / 30);
    return formatCompactDuration(translator, { months: diffMonths });
  }

  /*
   * When something happened, as a reader says it: "an hour ago", in their
   * language - never the ISO string Kubernetes stores.
   */
  public static formatTimeAgo(timestamp: string | undefined): string {
    const date: Date | null = KubernetesResourceUtils.toDate(timestamp);
    return date ? OneUptimeDate.fromNow(date) : "N/A";
  }

  // A moment to line up with logs: "Nov 01 2026, 17:49", in the reader's zone.
  public static formatTimestamp(timestamp: string | undefined): string {
    const date: Date | null = KubernetesResourceUtils.toDate(timestamp);
    return date
      ? OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(date)
      : "N/A";
  }

  private static toDate(timestamp: string | undefined): Date | null {
    if (!timestamp) {
      return null;
    }
    const date: Date = new Date(timestamp);
    return Number.isFinite(date.getTime()) ? date : null;
  }

  /*
   * A pod's or a node's CPU and memory in the reader's digits ("۱۲٫۵٪",
   * "12,5 %"; issue #7106). English reads as it always has.
   */
  public static formatCpuValue(value: number | null): string {
    if (value === null || value === undefined) {
      return "N/A";
    }
    return formatReaderFigure(value, { decimals: 1, isPercent: true });
  }

  public static formatMemoryValue(bytes: number | null): string {
    if (bytes === null || bytes === undefined) {
      return "N/A";
    }

    // The number in the reader's digits, the unit as written: "۱۲٫۵ MB".
    if (bytes < 1024) {
      return `${formatReaderFigure(bytes, {
        decimals: 1,
        dropTrailingZeros: true,
      })}\u00A0B`;
    }

    if (bytes < 1024 * 1024) {
      return `${formatReaderFigure(bytes / 1024, { decimals: 1 })}\u00A0KB`;
    }

    if (bytes < 1024 * 1024 * 1024) {
      return `${formatReaderFigure(bytes / (1024 * 1024), { decimals: 1 })}\u00A0MB`;
    }

    return `${formatReaderFigure(bytes / (1024 * 1024 * 1024), {
      decimals: 2,
    })}\u00A0GB`;
  }

  /**
   * Parse a Kubernetes memory quantity string into bytes. Binary
   * suffixes (Ki/Mi/Gi/Ti/Pi) use 1024; decimal suffixes (K/M/G/T/P)
   * use 1000; a bare number is taken as bytes. Returns 0 for empty or
   * unparseable input. Used both for Pod container limits ("512Mi")
   * and Node allocatable memory ("32847696Ki").
   */
  public static parseK8sMemoryToBytes(
    memory: string | null | undefined,
  ): number {
    if (!memory) {
      return 0;
    }
    const value: number = parseFloat(memory);
    if (isNaN(value)) {
      return 0;
    }
    /*
     * Binary (IEC) suffixes — these end in "i", so they never collide
     * with the single-letter decimal suffixes below.
     */
    if (memory.endsWith("Ki")) {
      return value * 1024;
    }
    if (memory.endsWith("Mi")) {
      return value * 1024 * 1024;
    }
    if (memory.endsWith("Gi")) {
      return value * 1024 * 1024 * 1024;
    }
    if (memory.endsWith("Ti")) {
      return value * 1024 * 1024 * 1024 * 1024;
    }
    if (memory.endsWith("Pi")) {
      return value * 1024 * 1024 * 1024 * 1024 * 1024;
    }
    // Decimal (SI) suffixes.
    if (memory.endsWith("K")) {
      return value * 1000;
    }
    if (memory.endsWith("M")) {
      return value * 1000 * 1000;
    }
    if (memory.endsWith("G")) {
      return value * 1000 * 1000 * 1000;
    }
    if (memory.endsWith("T")) {
      return value * 1000 * 1000 * 1000 * 1000;
    }
    if (memory.endsWith("P")) {
      return value * 1000 * 1000 * 1000 * 1000 * 1000;
    }
    return value;
  }

  public static formatBytesForChart(value: number): string {
    if (value === null || value === undefined) {
      return "N/A";
    }

    const absValue: number = Math.abs(value);

    if (absValue < 1024) {
      return `${value.toFixed(0)}\u00A0B`;
    }

    if (absValue < 1024 * 1024) {
      return `${(value / 1024).toFixed(1)}\u00A0KB`;
    }

    if (absValue < 1024 * 1024 * 1024) {
      return `${(value / (1024 * 1024)).toFixed(1)}\u00A0MB`;
    }

    return `${(value / (1024 * 1024 * 1024)).toFixed(2)}\u00A0GB`;
  }

  public static formatBytesPerSecForChart(value: number): string {
    if (value === null || value === undefined) {
      return "N/A";
    }

    const absValue: number = Math.abs(value);

    if (absValue < 1024) {
      return `${value.toFixed(0)}\u00A0B/s`;
    }

    if (absValue < 1024 * 1024) {
      return `${(value / 1024).toFixed(1)}\u00A0KB/s`;
    }

    if (absValue < 1024 * 1024 * 1024) {
      return `${(value / (1024 * 1024)).toFixed(1)}\u00A0MB/s`;
    }

    return `${(value / (1024 * 1024 * 1024)).toFixed(2)}\u00A0GB/s`;
  }

  /*
   * Latest CPU/memory points older than this are treated as "no
   * data" by the list view so the bar chart doesn't lie about a
   * resource that's actually fallen off the metric stream.
   * Matches the cleanup worker's stale-resource cutoff.
   */
  public static readonly METRIC_STALE_MS: number = 15 * 60 * 1000;

  /**
   * Fetch the list of Kubernetes resources of a given kind from the
   * Postgres inventory table (KubernetesResource).
   *
   * This is the authoritative source for "what exists in the cluster
   * right now" — populated by the k8sobjects snapshot stream. Use
   * this for list views so the page matches the sidebar badge.
   *
   * Latest CPU and memory values are read directly off the same row
   * (latestCpuPercent / latestMemoryBytes), populated by the metric
   * ingest path. No ClickHouse round-trip needed.
   *
   * Pass `selectFullSpec: true` for pages that need spec/status
   * JSONB (e.g. Pods uses it to surface container count + waiting
   * reason). The default is a slim select.
   */
  public static async fetchInventoryResources(options: {
    kubernetesClusterId: ObjectID;
    kind: string;
    selectFullSpec?: boolean;
    /*
     * The latest disk reading: a claim's volume, or a node's root and image
     * filesystems (latestVolume* and latestImageFs* columns, and when they
     * were measured), for the Used and Free columns (KubernetesVolumeUsage,
     * KubernetesNodeDisk) and for the status, which says a nearly full disk
     * as the cluster's Needs attention does.
     */
    selectVolumeUsage?: boolean;
    transform?: (
      resource: KubernetesResource,
      row: KubernetesResourceModel,
    ) => void;
  }): Promise<Array<KubernetesResource>> {
    const select: Record<string, boolean> = {
      name: true,
      namespaceKey: true,
      phase: true,
      isReady: true,
      // What the cluster's rules read for the status (KubernetesHealth).
      hasMemoryPressure: true,
      hasDiskPressure: true,
      hasPidPressure: true,
      lastSeenAt: true,
      ownerReferences: true,
      resourceCreationTimestamp: true,
      latestCpuPercent: true,
      latestMemoryBytes: true,
      metricsUpdatedAt: true,
    };
    if (options.selectFullSpec) {
      select["spec"] = true;
      select["status"] = true;
    }
    if (options.selectVolumeUsage) {
      select["latestVolumeCapacityBytes"] = true;
      select["latestVolumeAvailableBytes"] = true;
      select["latestVolumeInodes"] = true;
      select["latestVolumeInodesFree"] = true;
      select["latestVolumeMeasuredAt"] = true;
      select["latestVolumeUsedBaselineBytes"] = true;
      select["latestVolumeUsedBaselineAt"] = true;
      select["latestImageFsCapacityBytes"] = true;
      select["latestImageFsAvailableBytes"] = true;
    }

    const result: ListResult<KubernetesResourceModel> =
      await ModelAPI.getList<KubernetesResourceModel>({
        modelType: KubernetesResourceModel,
        query: {
          kubernetesClusterId: options.kubernetesClusterId,
          kind: options.kind,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        select: select,
        sort: {
          namespaceKey: SortOrder.Ascending,
          name: SortOrder.Ascending,
        },
      });

    const now: number = Date.now();
    return result.data.map(
      (row: KubernetesResourceModel): KubernetesResource => {
        const statusObj: Record<string, unknown> =
          (row.status as unknown as Record<string, unknown>) || {};

        /*
         * The status the cluster's rules give it (KubernetesHealth) - the
         * word the Overview's Needs attention, its page's hero and the
         * Topology say - with its colour. Without its spec and status the
         * rules have little to read, so a list that does not select them
         * falls back to the snapshot's phase.
         */
        let displayStatus: string = "";
        let statusText: KubernetesResource["statusText"] = undefined;
        let statusTone: KubernetesResource["statusTone"] = undefined;
        let statusReasons: Array<KubernetesHealthText> = [];
        if (
          KINDS_WITH_HEALTH_RULES.has(options.kind) &&
          (options.selectFullSpec || options.kind === "Node")
        ) {
          const assessment: KubernetesHealthAssessment =
            assessKubernetesResource({
              kind: options.kind,
              namespaceKey: row.namespaceKey,
              name: row.name,
              phase: row.phase,
              isReady: row.isReady,
              hasMemoryPressure: row.hasMemoryPressure,
              hasDiskPressure: row.hasDiskPressure,
              hasPidPressure: row.hasPidPressure,
              ownerReferences: row.ownerReferences,
              spec: row.spec,
              status: row.status,
              lastSeenAt: row.lastSeenAt,
              resourceCreationTimestamp: row.resourceCreationTimestamp,
              // Its disk, when the list read it: "Nearly full", "Disk almost full".
              latestVolumeCapacityBytes: row.latestVolumeCapacityBytes,
              latestVolumeAvailableBytes: row.latestVolumeAvailableBytes,
              latestVolumeInodes: row.latestVolumeInodes,
              latestVolumeInodesFree: row.latestVolumeInodesFree,
              latestVolumeMeasuredAt: row.latestVolumeMeasuredAt,
              latestVolumeUsedBaselineBytes: row.latestVolumeUsedBaselineBytes,
              latestVolumeUsedBaselineAt: row.latestVolumeUsedBaselineAt,
              latestImageFsCapacityBytes: row.latestImageFsCapacityBytes,
              latestImageFsAvailableBytes: row.latestImageFsAvailableBytes,
              metricsUpdatedAt: row.metricsUpdatedAt,
            });
          displayStatus = kubernetesHealthTextInEnglish(assessment.status);
          statusText = assessment.status.values
            ? { text: assessment.status.text, values: assessment.status.values }
            : { text: assessment.status.text };
          statusTone = assessment.tone;
          statusReasons = getKubernetesListStatusReasons(assessment);
        } else if (options.kind === "Pod") {
          displayStatus = row.phase || "";
        } else {
          const phaseVal: unknown = statusObj["phase"];
          if (typeof phaseVal === "string") {
            displayStatus = phaseVal;
          }
        }

        const creationTsIso: string | undefined = row.resourceCreationTimestamp
          ? OneUptimeDate.toString(row.resourceCreationTimestamp)
          : undefined;

        // Stale-cutoff metric reads: render N/A rather than stale numbers.
        let cpu: number | null = null;
        let mem: number | null = null;
        if (row.metricsUpdatedAt) {
          const ageMs: number =
            now - new Date(row.metricsUpdatedAt as Date).getTime();
          if (ageMs <= KubernetesResourceUtils.METRIC_STALE_MS) {
            if (
              row.latestCpuPercent !== null &&
              row.latestCpuPercent !== undefined
            ) {
              cpu = Number(row.latestCpuPercent);
            }
            if (
              row.latestMemoryBytes !== null &&
              row.latestMemoryBytes !== undefined
            ) {
              mem = Number(row.latestMemoryBytes);
            }
          }
        }

        const resource: KubernetesResource = {
          name: row.name || "",
          namespace: row.namespaceKey || "",
          cpuUtilization: cpu,
          memoryUsageBytes: mem,
          memoryLimitBytes: null,
          status: displayStatus,
          age: KubernetesResourceUtils.formatAge(creationTsIso),
          additionalAttributes: {},
        };
        if (statusText) {
          resource.statusText = statusText;
        }
        if (statusTone) {
          resource.statusTone = statusTone;
        }
        if (statusReasons.length > 0) {
          resource.statusReasons = statusReasons;
        }

        if (options.transform) {
          try {
            options.transform(resource, row);
          } catch {
            // transform is best-effort enrichment; don't drop the row.
          }
        }

        return resource;
      },
    );
  }

  /**
   * Build a per-node "allocatable memory (bytes)" lookup for a cluster
   * from the Node inventory rows' status JSONB, keyed by node name
   * (which matches a Pod's spec.nodeName / resource.k8s.node.name).
   *
   * This is the fallback denominator for a Pod's memory% when the Pod
   * declares no memory limit of its own, mirroring how CPU% is taken
   * against node allocatable CPU. Best-effort: returns an empty map on
   * failure or when nodes don't report allocatable/capacity memory.
   */
  public static async fetchNodeAllocatableMemory(
    kubernetesClusterId: ObjectID,
  ): Promise<Map<string, number>> {
    const map: Map<string, number> = new Map();
    try {
      const result: ListResult<KubernetesResourceModel> =
        await ModelAPI.getList<KubernetesResourceModel>({
          modelType: KubernetesResourceModel,
          query: {
            kubernetesClusterId: kubernetesClusterId,
            kind: "Node",
          },
          skip: 0,
          limit: LIMIT_PER_PROJECT,
          select: {
            name: true,
            status: true,
          },
          sort: {
            name: SortOrder.Ascending,
          },
        });

      for (const row of result.data) {
        const status: Record<string, unknown> =
          (row.status as unknown as Record<string, unknown>) || {};
        const allocatable: Record<string, unknown> =
          (status["allocatable"] as Record<string, unknown>) || {};
        const capacity: Record<string, unknown> =
          (status["capacity"] as Record<string, unknown>) || {};
        // Prefer allocatable (schedulable) memory; fall back to capacity.
        const memString: string =
          (allocatable["memory"] as string) ||
          (capacity["memory"] as string) ||
          "";
        const bytes: number =
          KubernetesResourceUtils.parseK8sMemoryToBytes(memString);
        if (row.name && bytes > 0) {
          map.set(row.name, bytes);
        }
      }
    } catch {
      // Allocatable memory is a best-effort fallback; empty map is fine.
    }
    return map;
  }

  /**
   * Fetch the per-namespace CPU/memory aggregates for the cluster.
   * Server-side computed from KubernetesResource snapshot rows
   * (kind=Pod) where metricsUpdatedAt is fresh. Drops the prior
   * ClickHouse `groupBy attributes` round-trip from the Namespaces
   * list view.
   */
  public static async fetchPodMetricsByNamespace(
    kubernetesClusterId: ObjectID,
  ): Promise<Map<string, PodMetricAggregate>> {
    const url: URL = URL.fromString(APP_API_URL.toString())
      .addRoute("/kubernetes-resource/latest-pod-metrics-by-namespace/")
      .addRoute(kubernetesClusterId.toString());
    const result: HTTPResponse<JSONObject> | HTTPErrorResponse = await API.post(
      {
        url,
        data: {},
        headers: { ...ModelAPI.getCommonHeaders() },
      },
    );
    return KubernetesResourceUtils.parseAggregatesResponse(result);
  }

  /**
   * Fetch CPU/memory aggregates of a given owner kind's pods (e.g.
   * "Deployment"), keyed `<namespace>/<name>` - so two same-named
   * workloads of two namespaces each read their own pods. Powers the
   * corresponding list views.
   */
  public static async fetchPodMetricsByOwner(
    kubernetesClusterId: ObjectID,
    ownerKind: string,
  ): Promise<Map<string, PodMetricAggregate>> {
    const url: URL = URL.fromString(APP_API_URL.toString())
      .addRoute("/kubernetes-resource/latest-pod-metrics-by-owner/")
      .addRoute(kubernetesClusterId.toString())
      .addRoute(`/${encodeURIComponent(ownerKind)}`);
    const result: HTTPResponse<JSONObject> | HTTPErrorResponse = await API.post(
      {
        url,
        data: {},
        headers: { ...ModelAPI.getCommonHeaders() },
      },
    );
    return KubernetesResourceUtils.parseAggregatesResponse(result);
  }

  private static parseAggregatesResponse(
    result: HTTPResponse<JSONObject> | HTTPErrorResponse,
  ): Map<string, PodMetricAggregate> {
    const out: Map<string, PodMetricAggregate> = new Map();
    if (result instanceof HTTPErrorResponse) {
      return out;
    }
    const aggregates: Record<string, unknown> =
      (result.data?.["aggregates"] as Record<string, unknown>) || {};
    for (const key of Object.keys(aggregates)) {
      const v: Record<string, unknown> = (aggregates[key] || {}) as Record<
        string,
        unknown
      >;
      const cpu: number =
        typeof v["cpuPercent"] === "number"
          ? (v["cpuPercent"] as number)
          : parseInt((v["cpuPercent"] as string) || "0", 10) || 0;
      const memRaw: unknown = v["memoryBytes"];
      const mem: number =
        typeof memRaw === "number"
          ? memRaw
          : parseInt((memRaw as string) || "0", 10) || 0;
      const memPctRaw: unknown = v["memoryPercent"];
      const memPct: number =
        typeof memPctRaw === "number"
          ? memPctRaw
          : parseFloat((memPctRaw as string) || "0") || 0;
      out.set(key, {
        cpuPercent: cpu,
        memoryBytes: mem,
        memoryPercent: memPct,
      });
    }
    return out;
  }

  /**
   * Apply pre-aggregated CPU/memory values onto the list resources:
   * a workload's by its namespace and name, a namespace's by its name
   * (and a workload's by its name alone from a server that sent no
   * namespace). Used by Namespace/Deployment/etc. list views.
   */
  public static applyAggregateMetrics(options: {
    resources: Array<KubernetesResource>;
    aggregates: Map<string, PodMetricAggregate>;
  }): void {
    for (const resource of options.resources) {
      const agg: PodMetricAggregate | undefined =
        options.aggregates.get(`${resource.namespace}/${resource.name}`) ||
        options.aggregates.get(resource.name);
      if (!agg) {
        continue;
      }
      resource.cpuUtilization = agg.cpuPercent;
      resource.memoryUsageBytes = agg.memoryBytes;
      resource.memoryUtilization = agg.memoryPercent;
    }
  }
}
