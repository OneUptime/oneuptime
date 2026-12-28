import PageComponentProps from "../../PageComponentProps";
import TableSkeleton from "Common/UI/Components/Skeleton/TableSkeleton";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import ProxmoxCluster from "Common/Models/DatabaseModels/ProxmoxCluster";
import ProxmoxResourceModel from "Common/Models/DatabaseModels/ProxmoxResource";
import CephCluster from "Common/Models/DatabaseModels/CephCluster";
import FieldType from "Common/UI/Components/Types/FieldType";
import ResourceRecordDetailsCard from "../../../Components/TelemetryResource/ResourceRecordDetailsCard";
import AgentVersion from "../../../Components/AgentVersion/AgentVersion";
import { AgentKind } from "../../../Components/AgentVersion/AgentKind";
import InfoTooltip from "Common/UI/Components/Tooltip/InfoTooltip";
import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";
import Link from "Common/UI/Components/Link/Link";
import Card from "Common/UI/Components/Card/Card";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import ResourceConnectionGuideCard from "../../../Components/ResourceConnection/ResourceConnectionGuideCard";
import { getProxmoxClusterConnectionGuide } from "../../../Components/ResourceConnection/ResourceConnectionGuides";
import { getConfiguredOneUptimeUrl } from "../../../Components/SetupGuide/ConfiguredOneUptimeUrl";
import ResourceAiAgentStatusSummaryCard from "../../../Components/ResourceAiAgent/ResourceAiAgentStatusSummaryCard";
import { getResourceAiAgentDescriptor } from "../../../Components/ResourceAiAgent/ResourceAiAgentDescriptors";
import AiResourceType from "Common/Types/ResourceAiAgent/AiResourceType";
import Route from "Common/Types/API/Route";
import ResourceActivityCards from "../../../Components/ResourceActivity/ResourceActivityCards";
import React, {
  Fragment,
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import PageSkeleton from "Common/UI/Components/Page/PageSkeleton";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
import OneUptimeDate from "Common/Types/Date";
import DirectionArrow from "Common/UI/Components/DirectionArrow/DirectionArrow";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import IconProp from "Common/Types/Icon/IconProp";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import Metric from "Common/Models/AnalyticsModels/Metric";
import ProjectUtil from "Common/UI/Utils/Project";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import AggregatedModel from "Common/Types/BaseDatabase/AggregatedModel";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import AggregateBy from "Common/Types/BaseDatabase/AggregateBy";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import LineChartElement from "Common/UI/Components/Charts/Line/LineChart";
import { withTranslatedSeriesNames } from "Common/UI/Components/Charts/Utils/SeriesNames";
import ChartCurve from "Common/UI/Components/Charts/Types/ChartCurve";
import XAxisType from "Common/UI/Components/Charts/Types/XAxis/XAxisType";
import YAxisType from "Common/UI/Components/Charts/Types/YAxis/YAxisType";
import {
  XAxis as ChartXAxis,
  XAxisAggregateType,
} from "Common/UI/Components/Charts/Types/XAxis/XAxis";
import YAxis, {
  ValueAxisPrecision,
  YAxisPrecision,
} from "Common/UI/Components/Charts/Types/YAxis/YAxis";
import SeriesPoint from "Common/UI/Components/Charts/Types/SeriesPoints";
import AutoRefreshControl from "../../../Components/TelemetryResource/AutoRefreshControl";
import useAutoRefresh from "../../../Components/TelemetryResource/useAutoRefresh";
import ResourceHeroDescription from "../../../Components/TelemetryResource/ResourceHeroDescription";
import {
  RESOURCE_HERO_CONTROLS_CLASS_NAME,
  RESOURCE_HERO_CONTROLS_TEST_ID,
  RESOURCE_HERO_IDENTITY_CLASS_NAME,
  RESOURCE_HERO_IDENTITY_TEST_ID,
  RESOURCE_HERO_TOP_ROW_CLASS_NAME,
  RESOURCE_HERO_TOP_ROW_TEST_ID,
} from "../../../Components/TelemetryResource/ResourceHeroLayout";
import { getResourceConnectionLabel } from "../../../Components/TelemetryResource/ResourceHeroStatus";
import ResourceHealthPill, {
  ResourceHealthDialogWords,
} from "../../../Components/ResourcePart/ResourceHealthPill";
import TelemetryTimeRangePicker from "Common/UI/Components/TelemetryViewer/components/TelemetryTimeRangePicker";
import { TimeRangeZoomScope } from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import TimeRangeZoomHint from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomHint";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import ValueFormatter from "Common/Utils/ValueFormatter";
import {
  formatReaderFigure,
  getDateDisplayLanguage,
} from "Common/Types/DateLanguage";
import {
  computeCounterRate,
  makeSeriesKeyFromAttributes,
  CounterRatePoint,
} from "../../../Utils/CounterRateUtils";
import GoldenMetricTile, {
  tileColorClasses,
} from "../../../Components/Infrastructure/GoldenMetricTile";
import {
  fetchProxmoxInventoryRows,
  formatBytes,
  routeParamFromExternalId,
  displayNameForResource,
  METRIC_STALE_MS,
} from "../Utils/ProxmoxResourceUtils";
import {
  PROXMOX_STORAGE_NEAR_FULL_PERCENT,
  ProxmoxPartKind,
  ProxmoxProblem,
  getProxmoxAttentionItems,
  getProxmoxClusterHealth,
  getProxmoxProblemItems,
  isProxmoxTemplate,
} from "../Utils/ProxmoxHealth";
import ResourceAttentionPill, {
  ComponentProps as ResourceAttentionPillProps,
} from "../../../Components/ResourcePart/ResourceAttentionPill";
import {
  ProxmoxGuestSummary,
  summarizeProxmoxGuests,
} from "../Utils/ProxmoxPartFacts";
import {
  ProxmoxClusterConnection,
  getProxmoxClusterConnection,
} from "../Utils/ProxmoxClusterConnection";
import {
  ResourceAttentionItem,
  ResourceHealth,
  getResourceAttentionTone,
} from "../../../Components/ResourcePart/ResourceAttention";
import NeedsAttentionCard from "../../../Components/ResourcePart/NeedsAttentionCard";
import ProxmoxNodesCard from "../../../Components/Proxmox/ProxmoxNodesCard";
import ProxmoxBackupsCard from "../../../Components/Proxmox/ProxmoxBackupsCard";
import { PROXMOX_METRIC_DESCRIPTIONS } from "../../../Components/MetricDescriptions/ProxmoxMetricDescriptions";
import useTranslator from "Common/UI/Utils/UseTranslator";
import useResizableColumns, {
  ResizableColumns,
} from "Common/UI/Components/Table/ColumnResize/useResizableColumns";
import ResizableHeaderCell from "Common/UI/Components/Table/ColumnResize/ResizableHeaderCell";
import { ColumnWidthKind } from "Common/UI/Components/Table/ColumnResize/ColumnWidths";
import {
  PluralTemplate,
  toLabelTerm,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import {
  formatCompactDuration,
  formatCompactDurationAgo,
} from "../../../Utils/Milliseconds";
import TableEmptyValue, {
  getValueOrQuietDash,
} from "Common/UI/Components/Table/TableEmptyValue";
import EmptyValue, {
  EMPTY_VALUE_MARK,
} from "Common/UI/Components/Detail/EmptyValue";

// What a Degraded or Unhealthy cluster's pill opens (ResourceHealthPill).
export const PROXMOX_HEALTH_WORDS: ResourceHealthDialogWords = {
  degradedTitle: translationKey("Why this cluster is Degraded"),
  unhealthyTitle: translationKey("Why this cluster is Unhealthy"),
};

/*
 * What "8/10 guests running" and the Guests tile open while a guest that
 * should run does not (#9729): which, and why - stopped though it starts
 * on boot, or HA gave up on it - with its node and what holds it.
 */
export const PROXMOX_GUESTS_STOPPED: PluralTemplate = {
  one: "{{count}} should be running",
  other: "{{count}} should be running",
};
export const PROXMOX_GUESTS_STOPPED_TITLE: PluralTemplate = {
  one: "{{count}} guest should be running",
  other: "{{count}} guests should be running",
};
export const PROXMOX_GUESTS_HINT: string = translationKey(
  "Show which guests and why",
);
export const PROXMOX_GUESTS_STOPPED_DESCRIPTION: string = translationKey(
  "Guests that start on boot, or that HA keeps running, and are not running. A guest someone stopped and left off is not one.",
);
export const PROXMOX_NO_GUEST_STOPPED: string = translationKey(
  "Every guest that should be running is running now.",
);

/*
 * The pill after the guests count, or none while every guest that should
 * run does: red while HA has given up on one, amber while they are only
 * stopped.
 */
export function getProxmoxGuestsStoppedPill(data: {
  testId: string;
  items: Array<ResourceAttentionItem>;
  translator: Translator;
}): ResourceAttentionPillProps | undefined {
  if (data.items.length === 0) {
    return undefined;
  }
  return {
    testId: data.testId,
    label: data.translator.translatePlural(
      PROXMOX_GUESTS_STOPPED,
      data.items.length,
    ),
    tone: getResourceAttentionTone(data.items),
    hint: PROXMOX_GUESTS_HINT,
    dialog: {
      title: data.translator.translatePlural(
        PROXMOX_GUESTS_STOPPED_TITLE,
        data.items.length,
      ),
      description: PROXMOX_GUESTS_STOPPED_DESCRIPTION,
      items: data.items,
      emptyMessage: PROXMOX_NO_GUEST_STOPPED,
      // Every row is a guest.
      showKind: false,
    },
  };
}

interface GoldenStats {
  cpuPercent: number | null;
  memoryPercent: number | null;
  memoryUsedBytes: number | null;
  memorySizeBytes: number | null;
  networkInBytesPerSec: number | null;
  networkOutBytesPerSec: number | null;
}

interface TopGuestRow {
  externalId: string;
  name: string;
  cpuPercent: number | null;
  memoryBytes: number | null;
  memoryPercent: number | null;
}

interface InventorySummary {
  /*
   * The inventory itself: what needs attention (ProxmoxHealth), the Nodes
   * card and the Backups card read it.
   */
  rows: Array<ProxmoxResourceModel>;
  nodesOnline: number;
  nodesTotal: number;
  // Guests that can run: templates never do, so they are counted apart.
  guestsRunning: number;
  guestsTotal: number;
  templatesTotal: number;
  storageCount: number;
  worstStoragePercent: number | null;
  worstStorageName: string;
  haStateCounts: Record<string, number>;
  topGuestsByCpu: Array<TopGuestRow>;
  topGuestsByMemory: Array<TopGuestRow>;
  /*
   * WI-24 backup-job coverage, derived from ProxmoxResource.backedUp
   * (tri-state: unset until the cluster reports the backup-info
   * series). guestsWithBackupInfo === 0 ⇒ coverage unknown — render
   * "—", never "all covered".
   */
  guestsWithBackupInfo: number;
  guestsNotBackedUp: number;
  /* vmid → guest identity, for joining replication `guest` labels. */
  guestsByVmid: Record<string, { name: string; externalId: string }>;
}

/*
 * WI-25 replication health — one row per pve_replication_info series
 * (node-level `replication` collector, default-on). All values are the
 * latest sample in the recent window.
 */
interface ReplicationJob {
  jobId: string;
  guestVmid: string;
  source: string;
  target: string;
  lastSyncTimestampSeconds: number | null;
  durationSeconds: number | null;
  failedSyncs: number | null;
}

const formatPercent: (value: number | null) => string = (
  value: number | null,
): string => {
  if (value === null || !isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }
  return `${value.toFixed(1)}%`;
};

const TILE_WINDOW_MINUTES: number = 5;

/*
 * WI-25: replication gauges are scraped every 30s — a 30-minute lookback
 * is plenty to catch the latest sample of every series while keeping
 * the card "current" (an agent that has been dark longer than this
 * hides the card rather than showing stale sync ages).
 */
const REPLICATION_WINDOW_MINUTES: number = 30;

/*
 * The attributes the overview tells the exporter's series apart by, and all
 * it reads of them (#12428): the server groups by these alone. Every
 * pve_* series is told by its `id` (node/pve1, storage/pve1/local, ...);
 * a replication job's info series also carries the guest and the nodes it
 * copies between.
 */
const PROXMOX_ID_SERIES_KEYS: Array<string> = ["id"];
const REPLICATION_INFO_SERIES_KEYS: Array<string> = [
  "id",
  "guest",
  "source",
  "target",
];

/*
 * Fixed, documented staleness thresholds for "last sync age" — the job
 * schedule itself is not exported by pve-exporter, so these cannot be
 * schedule-aware (most replication jobs run every 15 minutes).
 */
const REPLICATION_SYNC_WARN_SECONDS: number = 60 * 60; // 1 h → amber
const REPLICATION_SYNC_DANGER_SECONDS: number = 6 * 60 * 60; // 6 h → red

const DEFAULT_TIME_RANGE: RangeStartAndEndDateTime = {
  range: TimeRange.PAST_THIRTY_MINS,
};

const REFRESH_STORAGE_KEY: string = "proxmox-overview-auto-refresh-interval";

// The replication card's columns, in order.
interface ReplicationColumn {
  id: string;
  heading: string;
  description?: string;
  kind: ColumnWidthKind;
}

const REPLICATION_COLUMNS: Array<ReplicationColumn> = [
  { id: "job", heading: "Job", kind: ColumnWidthKind.Name },
  { id: "guest", heading: "Guest", kind: ColumnWidthKind.Text },
  {
    id: "sourceTarget",
    heading: "Source → Target",
    kind: ColumnWidthKind.Text,
  },
  {
    id: "lastSync",
    heading: "Last Sync",
    description: PROXMOX_METRIC_DESCRIPTIONS.replicationLastSync,
    kind: ColumnWidthKind.Whole,
  },
  {
    id: "duration",
    heading: "Duration",
    description: PROXMOX_METRIC_DESCRIPTIONS.replicationDuration,
    kind: ColumnWidthKind.Whole,
  },
  {
    id: "failedSyncs",
    heading: "Failed Syncs",
    description: PROXMOX_METRIC_DESCRIPTIONS.replicationFailedSyncs,
    kind: ColumnWidthKind.Whole,
  },
];

const ProxmoxClusterOverview: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const tx: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();

  /*
   * The replication jobs' columns as wide as a person makes them (Common's
   * Table/ColumnResize): a job, a guest and its nodes give way, a time or
   * a count never.
   */
  const replicationColumns: ResizableColumns = useResizableColumns({
    tableKey: "proxmox-replication-table",
    columns: REPLICATION_COLUMNS.map(
      (
        column: ReplicationColumn,
        index: number,
      ): { id: string; cellNumber: number } => {
        return { id: column.id, cellNumber: index + 1 };
      },
    ),
  });

  const [cluster, setCluster] = useState<ProxmoxCluster | null>(null);
  /*
   * Per-section loaders so the page paints as soon as cluster metadata
   * arrives, then each section swaps its spinner for real data as its
   * request resolves. `isLoading` only gates the page shell; the
   * section loaders gate their respective independent fetches (no
   * Promise.all — the slowest request must not hold back the others).
   */
  const [isLoading, setIsLoading] = useState<boolean>(true);
  const [error, setError] = useState<string>("");
  const [isInventoryLoading, setIsInventoryLoading] = useState<boolean>(true);
  const [inventoryError, setInventoryError] = useState<string>("");
  const [inventory, setInventory] = useState<InventorySummary | null>(null);

  /*
   * WI-25: null = no pve_replication_info series in the recent window
   * (or the fetch failed) — the card stays hidden, an honest zero
   * state for clusters without storage replication.
   */
  const [replicationJobs, setReplicationJobs] =
    useState<Array<ReplicationJob> | null>(null);

  /*
   * WI-28: the CephCluster manually linked via cephClusterId on the
   * Settings page. null = not linked / fetch failed → card hidden.
   */
  const [linkedCephCluster, setLinkedCephCluster] =
    useState<CephCluster | null>(null);

  // Golden metrics state — independent of the inventory summary.
  const [goldenStats, setGoldenStats] = useState<GoldenStats | null>(null);
  const [isGoldenLoading, setIsGoldenLoading] = useState<boolean>(true);
  const [goldenError, setGoldenError] = useState<string>("");
  const [cpuSeries, setCpuSeries] = useState<Array<SeriesPoint>>([]);
  const [memorySeries, setMemorySeries] = useState<Array<SeriesPoint>>([]);
  const [storageSeries, setStorageSeries] = useState<Array<SeriesPoint>>([]);
  const [networkSeries, setNetworkSeries] = useState<Array<SeriesPoint>>([]);
  const [chartWindow, setChartWindow] = useState<{
    start: Date;
    end: Date;
  } | null>(null);
  const [timeRange, setTimeRange] =
    useState<RangeStartAndEndDateTime>(DEFAULT_TIME_RANGE);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [lastRefreshedAt, setLastRefreshedAt] = useState<Date | null>(null);
  /*
   * Toggled on every auto and manual refresh, so the details card re-reads
   * Last Seen and Agent Version along with the rest of the page.
   */
  const [detailsRefresher, setDetailsRefresher] = useState<boolean>(false);

  /*
   * Inventory-derived summary: what needs attention (ProxmoxHealth), the
   * HA chips, the Nodes and Backups cards and the top-5 guests all come
   * from the ProxmoxResource table (instant; no ClickHouse).
   */
  const loadInventory: PromiseVoidFunction = async (): Promise<void> => {
    setInventoryError("");
    try {
      const rows: Array<ProxmoxResourceModel> = await fetchProxmoxInventoryRows(
        {
          proxmoxClusterId: modelId,
        },
      );

      const now: number = Date.now();

      let nodesOnline: number = 0;
      let nodesTotal: number = 0;
      let storageCount: number = 0;
      let worstStoragePercent: number | null = null;
      let worstStorageName: string = "";
      const haStateCounts: Record<string, number> = {};
      const guests: Array<TopGuestRow> = [];
      let guestsWithBackupInfo: number = 0;
      let guestsNotBackedUp: number = 0;
      const guestsByVmid: Record<string, { name: string; externalId: string }> =
        {};

      for (const row of rows) {
        const name: string = displayNameForResource(row);
        const externalId: string = row.externalId || "";

        if (row.haState) {
          haStateCounts[row.haState] = (haStateCounts[row.haState] || 0) + 1;
        }

        if (row.kind === "Node") {
          nodesTotal++;
          if (row.isUp) {
            nodesOnline++;
          }
        } else if (row.kind === "Guest") {
          if (row.vmid !== null && row.vmid !== undefined) {
            guestsByVmid[String(row.vmid)] = { name, externalId };
          }

          // A template never runs: no backup coverage, no usage to rank.
          if (isProxmoxTemplate(row)) {
            continue;
          }

          /*
           * WI-24 backup-job coverage. backedUp is tri-state: unset
           * means the cluster has not reported the backup-info
           * series — excluded from both counters so the tile renders
           * "unknown" instead of "all covered".
           */
          if (row.isBackedUp !== null && row.isBackedUp !== undefined) {
            guestsWithBackupInfo++;
            if (row.isBackedUp === false) {
              guestsNotBackedUp++;
            }
          }

          // Top-N source: stale metric values render as no-data.
          let cpu: number | null = null;
          let mem: number | null = null;
          if (row.metricsUpdatedAt) {
            const ageMs: number =
              now - new Date(row.metricsUpdatedAt as Date).getTime();
            if (ageMs <= METRIC_STALE_MS) {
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
          guests.push({
            externalId,
            name,
            cpuPercent: cpu,
            memoryBytes: mem,
            memoryPercent:
              row.latestMemoryPercent !== null &&
              row.latestMemoryPercent !== undefined
                ? Number(row.latestMemoryPercent)
                : null,
          });
        } else if (row.kind === "Storage") {
          storageCount++;
          const used: number | null =
            row.latestDiskBytes !== null && row.latestDiskBytes !== undefined
              ? Number(row.latestDiskBytes)
              : null;
          const total: number | null =
            row.maxDiskBytes !== null && row.maxDiskBytes !== undefined
              ? Number(row.maxDiskBytes)
              : null;
          if (used !== null && total !== null && total > 0) {
            const pct: number = (used / total) * 100;
            if (worstStoragePercent === null || pct > worstStoragePercent) {
              worstStoragePercent = pct;
              worstStorageName = name;
            }
          }
        }
      }

      const topGuestsByCpu: Array<TopGuestRow> = guests
        .filter((g: TopGuestRow) => {
          return g.cpuPercent !== null;
        })
        .sort((a: TopGuestRow, b: TopGuestRow) => {
          return (b.cpuPercent ?? 0) - (a.cpuPercent ?? 0);
        })
        .slice(0, 5);

      const topGuestsByMemory: Array<TopGuestRow> = guests
        .filter((g: TopGuestRow) => {
          return g.memoryBytes !== null;
        })
        .sort((a: TopGuestRow, b: TopGuestRow) => {
          return (b.memoryBytes ?? 0) - (a.memoryBytes ?? 0);
        })
        .slice(0, 5);

      const guestSummary: ProxmoxGuestSummary = summarizeProxmoxGuests(rows);

      setInventory({
        rows,
        nodesOnline,
        nodesTotal,
        guestsRunning: guestSummary.running,
        guestsTotal: guestSummary.total,
        templatesTotal: guestSummary.templates,
        storageCount,
        worstStoragePercent,
        worstStorageName,
        haStateCounts,
        topGuestsByCpu,
        topGuestsByMemory,
        guestsWithBackupInfo,
        guestsNotBackedUp,
        guestsByVmid,
      });
    } catch (err) {
      /*
       * Surface the failure instead of silently rendering zero counts,
       * which is indistinguishable from a genuinely empty cluster.
       */
      setInventoryError(API.getFriendlyMessage(err));
    } finally {
      setIsInventoryLoading(false);
    }
  };

  /*
   * WI-25: storage replication health. pve-exporter's node-level
   * `replication` collector is default-on, so these series flow from
   * every agent today. The card renders ONLY when pve_replication_info
   * series exist in the recent window — clusters without replication
   * (or with a dark agent) show nothing. Best-effort: failures hide
   * the card instead of erroring the page.
   */
  const loadReplication: (clusterName: string) => Promise<void> = async (
    clusterName: string,
  ): Promise<void> => {
    try {
      const endDate: Date = OneUptimeDate.getCurrentDate();
      const startDate: Date = OneUptimeDate.addRemoveMinutes(
        endDate,
        -REPLICATION_WINDOW_MINUTES,
      );
      const projectId: string = ProjectUtil.getCurrentProjectId()!.toString();

      const baseAttributes: Record<string, string> = {
        "resource.proxmox.cluster.name": clusterName,
      };

      const buildAggregateBy: (
        metricName: string,
        seriesKeys: Array<string>,
      ) => AggregateBy<Metric> = (
        metricName: string,
        seriesKeys: Array<string>,
      ): AggregateBy<Metric> => {
        return {
          query: {
            projectId: projectId,
            time: new InBetween<Date>(startDate, endDate),
            name: metricName,
            attributes: { ...baseAttributes },
          } as AggregateBy<Metric>["query"],
          aggregationType: AggregationType.Max,
          aggregateColumnName: "value",
          aggregationTimestampColumnName: "time",
          startTimestamp: startDate,
          endTimestamp: endDate,
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          sort: {
            time: SortOrder.Descending,
          },
          /*
           * One series a job (its `id` label), and for the info series
           * the labels the card shows: the attributes the card reads,
           * not each series' whole attribute map (#12428).
           */
          groupByAttributeKeys: seriesKeys,
        };
      };

      const [infoResult, lastSyncResult, durationResult, failedResult]: [
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
      ] = await Promise.all([
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "pve_replication_info",
            REPLICATION_INFO_SERIES_KEYS,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "pve_replication_last_sync_timestamp_seconds",
            PROXMOX_ID_SERIES_KEYS,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "pve_replication_duration_seconds",
            PROXMOX_ID_SERIES_KEYS,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "pve_replication_failed_syncs",
            PROXMOX_ID_SERIES_KEYS,
          ),
        }),
      ]);

      type LatestEntry = {
        value: number;
        attributes: Record<string, unknown>;
      };

      // id (job) label → value at the latest bucket in the window.
      const latestPerJobId: (
        result: AggregatedResult,
      ) => Map<string, LatestEntry> = (
        result: AggregatedResult,
      ): Map<string, LatestEntry> => {
        const latestTs: Map<string, number> = new Map();
        const out: Map<string, LatestEntry> = new Map();
        for (const p of (result.data || []) as Array<AggregatedModel>) {
          const attributes: Record<string, unknown> =
            (p["attributes"] as Record<string, unknown>) || {};
          const jobId: string = (attributes["id"] as string) || "";
          if (!jobId) {
            continue;
          }
          const raw: unknown =
            p["timestamp"] !== undefined ? p["timestamp"] : p["time"];
          const t: number =
            raw instanceof Date
              ? raw.getTime()
              : new Date(raw as string).getTime();
          const v: number = Number(p["value"]);
          if (!Number.isFinite(t) || !Number.isFinite(v)) {
            continue;
          }
          const prev: number | undefined = latestTs.get(jobId);
          if (prev === undefined || t > prev) {
            latestTs.set(jobId, t);
            out.set(jobId, { value: v, attributes });
          }
        }
        return out;
      };

      const infoByJob: Map<string, LatestEntry> = latestPerJobId(infoResult);
      if (infoByJob.size === 0) {
        setReplicationJobs(null);
        return;
      }
      const lastSyncByJob: Map<string, LatestEntry> =
        latestPerJobId(lastSyncResult);
      const durationByJob: Map<string, LatestEntry> =
        latestPerJobId(durationResult);
      const failedByJob: Map<string, LatestEntry> =
        latestPerJobId(failedResult);

      const jobs: Array<ReplicationJob> = Array.from(infoByJob.entries())
        .map(([jobId, info]: [string, LatestEntry]): ReplicationJob => {
          return {
            jobId: jobId,
            guestVmid: (info.attributes["guest"] as string) || "",
            source: (info.attributes["source"] as string) || "",
            target: (info.attributes["target"] as string) || "",
            lastSyncTimestampSeconds: lastSyncByJob.get(jobId)?.value ?? null,
            durationSeconds: durationByJob.get(jobId)?.value ?? null,
            failedSyncs: failedByJob.get(jobId)?.value ?? null,
          };
        })
        .sort((a: ReplicationJob, b: ReplicationJob) => {
          // Failing jobs first, then by job id for a stable table.
          const aFailed: number = a.failedSyncs ?? 0;
          const bFailed: number = b.failedSyncs ?? 0;
          if (aFailed !== bFailed) {
            return bFailed - aFailed;
          }
          return a.jobId.localeCompare(b.jobId);
        });

      setReplicationJobs(jobs);
    } catch {
      // Supplementary card — keep it hidden on failure.
    }
  };

  /*
   * Golden cluster metrics — aggregated across node series for the
   * selected time range. pve_cpu_usage_ratio is a true 0..1 ratio, so
   * cluster CPU% is capacity-weighted: Σ(ratio × pve_cpu_usage_limit)
   * ÷ Σ limit over node series (a 64-core node at 50% must outweigh a
   * 4-core node at 100%). Memory is Σ usage ÷ Σ size over node series.
   * Storage chart sums pve_disk_usage_bytes over storage series.
   * Network counters are cumulative — delta'd client-side via the
   * shared CounterRateUtils. Node/guest/storage series are split by
   * the `id` label prefix client-side (works with or without the
   * agent's pve.scope transform).
   *
   * A chart zoom, its reset, the picker and Refresh can each start a load
   * while another is in flight; only the most recently started one may
   * commit, or a slow response for the window the reader just left would
   * repaint the charts and tiles with it.
   */
  const goldenLoadSeqRef: React.MutableRefObject<number> = useRef<number>(0);
  /*
   * Set while the newest golden load is still running. The auto-refresh
   * timer skips the golden load then (the inventory, replication and
   * details still refresh) instead of superseding it with one for the same
   * window: were every load to outlast the interval, none would ever land,
   * and the tiles and charts would sit on skeletons with Refresh spinning.
   */
  const goldenLoadInFlightRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const loadGoldenMetrics: (clusterName: string) => Promise<void> = async (
    clusterName: string,
  ): Promise<void> => {
    const seq: number = ++goldenLoadSeqRef.current;
    const isStale: () => boolean = (): boolean => {
      return seq !== goldenLoadSeqRef.current;
    };

    goldenLoadInFlightRef.current = true;
    setIsRefreshing(true);
    setGoldenError("");
    try {
      const dateRange: InBetween<Date> =
        RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
      const startDate: Date = dateRange.startValue;
      const endDate: Date = dateRange.endValue;
      const tileWindowStart: Date = OneUptimeDate.addRemoveMinutes(
        endDate,
        -TILE_WINDOW_MINUTES,
      );
      const projectId: string = ProjectUtil.getCurrentProjectId()!.toString();

      const baseAttributes: Record<string, string> = {
        "resource.proxmox.cluster.name": clusterName,
      };

      const buildAggregateBy: (
        metricName: string,
        aggType: AggregationType,
      ) => AggregateBy<Metric> = (
        metricName: string,
        aggType: AggregationType,
      ): AggregateBy<Metric> => {
        return {
          query: {
            projectId: projectId,
            time: new InBetween<Date>(startDate, endDate),
            name: metricName,
            attributes: { ...baseAttributes },
          } as AggregateBy<Metric>["query"],
          aggregationType: aggType,
          aggregateColumnName: "value",
          aggregationTimestampColumnName: "time",
          startTimestamp: startDate,
          endTimestamp: endDate,
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          sort: {
            time: SortOrder.Descending,
          },
          /*
           * One series an `id` (node/..., storage/...), so node and
           * storage series split, and CPU ratio joins its capacity,
           * client-side - the one attribute read, not each series' whole
           * attribute map (#12428).
           */
          groupByAttributeKeys: PROXMOX_ID_SERIES_KEYS,
        };
      };

      const [
        cpuRatioResult,
        cpuLimitResult,
        memUsageResult,
        memSizeResult,
        storageUsageResult,
        netRecvResult,
        netSendResult,
      ]: [
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
      ] = await Promise.all([
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "pve_cpu_usage_ratio",
            AggregationType.Avg,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "pve_cpu_usage_limit",
            AggregationType.Max,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "pve_memory_usage_bytes",
            AggregationType.Avg,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "pve_memory_size_bytes",
            AggregationType.Max,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "pve_disk_usage_bytes",
            AggregationType.Avg,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "pve_network_receive_bytes",
            AggregationType.Max,
          ),
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: buildAggregateBy(
            "pve_network_transmit_bytes",
            AggregationType.Max,
          ),
        }),
      ]);

      if (isStale()) {
        return;
      }

      const getBucketTimestamp: (p: AggregatedModel) => number = (
        p: AggregatedModel,
      ): number => {
        const raw: unknown =
          p["timestamp"] !== undefined ? p["timestamp"] : p["time"];
        if (raw instanceof Date) {
          return raw.getTime();
        }
        if (typeof raw === "string" || typeof raw === "number") {
          return new Date(raw).getTime();
        }
        return NaN;
      };

      const getId: (p: AggregatedModel) => string = (
        p: AggregatedModel,
      ): string => {
        const attrs: Record<string, unknown> =
          (p["attributes"] as Record<string, unknown>) || {};
        return (attrs["id"] as string) || "";
      };

      type TimeValuePoint = { x: Date; y: number };

      /*
       * Collect (bucket, id) → value for one metric, filtered to ids
       * with the given prefix ("node/" or "storage/").
       */
      const collectByBucketAndId: (
        result: AggregatedResult,
        idPrefix: string,
      ) => Map<number, Map<string, number>> = (
        result: AggregatedResult,
        idPrefix: string,
      ): Map<number, Map<string, number>> => {
        const out: Map<number, Map<string, number>> = new Map();
        for (const p of (result.data || []) as Array<AggregatedModel>) {
          const id: string = getId(p);
          if (!id.startsWith(idPrefix)) {
            continue;
          }
          const t: number = getBucketTimestamp(p);
          const v: number = Number(p["value"]);
          if (!Number.isFinite(t) || !Number.isFinite(v)) {
            continue;
          }
          let perId: Map<string, number> | undefined = out.get(t);
          if (!perId) {
            perId = new Map();
            out.set(t, perId);
          }
          perId.set(id, v);
        }
        return out;
      };

      const toSortedPoints: (
        perBucket: Map<number, number>,
      ) => Array<TimeValuePoint> = (
        perBucket: Map<number, number>,
      ): Array<TimeValuePoint> => {
        return Array.from(perBucket.entries())
          .map(([t, y]: [number, number]): TimeValuePoint => {
            return { x: new Date(t), y: y };
          })
          .sort((a: TimeValuePoint, b: TimeValuePoint): number => {
            return a.x.getTime() - b.x.getTime();
          });
      };

      const meanInRecentWindow: (
        series: Array<TimeValuePoint>,
      ) => number | null = (series: Array<TimeValuePoint>): number | null => {
        if (series.length === 0) {
          return null;
        }
        const tileWindowStartMs: number = tileWindowStart.getTime();
        let sum: number = 0;
        let count: number = 0;
        for (const p of series) {
          if (p.x.getTime() < tileWindowStartMs) {
            continue;
          }
          sum += p.y;
          count++;
        }
        if (count === 0) {
          for (const p of series) {
            sum += p.y;
            count++;
          }
        }
        return count > 0 ? sum / count : null;
      };

      /*
       * Cluster CPU% per bucket — capacity-weighted across node
       * series: Σ(ratio × cores) / Σ cores × 100. Falls back to a
       * plain mean of the ratios when no pve_cpu_usage_limit series
       * exists in the window.
       */
      const cpuRatioByBucket: Map<
        number,
        Map<string, number>
      > = collectByBucketAndId(cpuRatioResult, "node/");
      const cpuLimitByBucket: Map<
        number,
        Map<string, number>
      > = collectByBucketAndId(cpuLimitResult, "node/");

      const cpuPerBucket: Map<number, number> = new Map();
      for (const [t, ratios] of cpuRatioByBucket.entries()) {
        const limits: Map<string, number> | undefined = cpuLimitByBucket.get(t);
        let weightedSum: number = 0;
        let weightTotal: number = 0;
        let plainSum: number = 0;
        let plainCount: number = 0;
        for (const [id, ratio] of ratios.entries()) {
          plainSum += ratio;
          plainCount++;
          const limit: number | undefined = limits?.get(id);
          if (limit !== undefined && limit > 0) {
            weightedSum += ratio * limit;
            weightTotal += limit;
          }
        }
        if (weightTotal > 0) {
          cpuPerBucket.set(t, (weightedSum / weightTotal) * 100);
        } else if (plainCount > 0) {
          cpuPerBucket.set(t, (plainSum / plainCount) * 100);
        }
      }
      const cpuPoints: Array<TimeValuePoint> = toSortedPoints(cpuPerBucket);

      // Memory: Σ usage and Σ size per bucket across node series.
      const memUsageByBucket: Map<
        number,
        Map<string, number>
      > = collectByBucketAndId(memUsageResult, "node/");
      const memSizeByBucket: Map<
        number,
        Map<string, number>
      > = collectByBucketAndId(memSizeResult, "node/");

      const memBytesPerBucket: Map<number, number> = new Map();
      const memPercentPerBucket: Map<number, number> = new Map();
      let latestMemUsed: number | null = null;
      let latestMemSize: number | null = null;
      let latestMemTs: number = 0;
      for (const [t, usages] of memUsageByBucket.entries()) {
        let usedSum: number = 0;
        for (const v of usages.values()) {
          usedSum += v;
        }
        memBytesPerBucket.set(t, usedSum);

        const sizes: Map<string, number> | undefined = memSizeByBucket.get(t);
        if (sizes && sizes.size > 0) {
          let sizeSum: number = 0;
          for (const v of sizes.values()) {
            sizeSum += v;
          }
          if (sizeSum > 0) {
            memPercentPerBucket.set(t, (usedSum / sizeSum) * 100);
            if (t > latestMemTs) {
              latestMemTs = t;
              latestMemUsed = usedSum;
              latestMemSize = sizeSum;
            }
          }
        }
      }
      const memoryPoints: Array<TimeValuePoint> =
        toSortedPoints(memBytesPerBucket);
      const memoryPercentPoints: Array<TimeValuePoint> =
        toSortedPoints(memPercentPerBucket);

      // Storage: Σ pve_disk_usage_bytes per bucket across storage series.
      const storageByBucket: Map<
        number,
        Map<string, number>
      > = collectByBucketAndId(storageUsageResult, "storage/");
      const storagePerBucket: Map<number, number> = new Map();
      for (const [t, usages] of storageByBucket.entries()) {
        let sum: number = 0;
        for (const v of usages.values()) {
          sum += v;
        }
        storagePerBucket.set(t, sum);
      }
      const storagePoints: Array<TimeValuePoint> =
        toSortedPoints(storagePerBucket);

      /*
       * Network — cumulative byte counters converted to per-second
       * rates, summed across all reporting resources (guests; nodes
       * don't carry these counters). Shared math with the insights
       * and detail-page rate charts via CounterRateUtils.
       */
      const networkInPoints: Array<CounterRatePoint> = computeCounterRate(
        netRecvResult,
        { getSeriesKey: makeSeriesKeyFromAttributes(["id"]) },
      );
      const networkOutPoints: Array<CounterRatePoint> = computeCounterRate(
        netSendResult,
        { getSeriesKey: makeSeriesKeyFromAttributes(["id"]) },
      );

      setCpuSeries(
        cpuPoints.length > 0 ? [{ seriesName: "CPU %", data: cpuPoints }] : [],
      );
      setMemorySeries(
        memoryPoints.length > 0
          ? [{ seriesName: "Memory", data: memoryPoints }]
          : [],
      );
      setStorageSeries(
        storagePoints.length > 0
          ? [{ seriesName: "Storage Used", data: storagePoints }]
          : [],
      );
      setNetworkSeries(
        [
          networkInPoints.length > 0
            ? { seriesName: "In", data: networkInPoints }
            : null,
          networkOutPoints.length > 0
            ? { seriesName: "Out", data: networkOutPoints }
            : null,
        ].filter((s: SeriesPoint | null): s is SeriesPoint => {
          return s !== null;
        }),
      );

      const cpuTile: number | null = meanInRecentWindow(cpuPoints);
      const memTile: number | null = meanInRecentWindow(memoryPercentPoints);
      const netInTile: number | null = meanInRecentWindow(networkInPoints);
      const netOutTile: number | null = meanInRecentWindow(networkOutPoints);

      setGoldenStats({
        cpuPercent: cpuTile,
        memoryPercent: memTile,
        memoryUsedBytes: latestMemUsed,
        memorySizeBytes: latestMemSize,
        networkInBytesPerSec: netInTile,
        networkOutBytesPerSec: netOutTile,
      });

      setChartWindow({ start: startDate, end: endDate });
      setLastRefreshedAt(OneUptimeDate.getCurrentDate());
    } catch (err) {
      if (!isStale()) {
        setGoldenError(API.getFriendlyMessage(err));
      }
    } finally {
      /*
       * A superseded load leaves the spinner, and the timer, to the load
       * that replaced it.
       */
      if (!isStale()) {
        setIsRefreshing(false);
        setIsGoldenLoading(false);
        goldenLoadInFlightRef.current = false;
      }
    }
  };

  /*
   * Ref pattern so the refresh interval picks up the latest closure
   * (timeRange / cluster name) without tearing the timer down on
   * every render.
   */
  const loadGoldenMetricsRef: React.MutableRefObject<
    (clusterName: string) => Promise<void>
  > = useRef<(clusterName: string) => Promise<void>>(loadGoldenMetrics);
  loadGoldenMetricsRef.current = loadGoldenMetrics;

  /*
   * WI-28: resolve the manually linked Ceph cluster (Settings page
   * dropdown) into its Postgres snapshot columns — instant, no
   * ClickHouse. Best-effort: failure (or no link) hides the card.
   */
  const loadLinkedCephCluster: (
    cephClusterId: ObjectID,
  ) => Promise<void> = async (cephClusterId: ObjectID): Promise<void> => {
    try {
      const cephCluster: CephCluster | null = await ModelAPI.getItem({
        modelType: CephCluster,
        id: cephClusterId,
        select: {
          name: true,
          healthStatus: true,
          capacityUsedPercent: true,
        },
      });
      setLinkedCephCluster(cephCluster);
    } catch {
      // Cross-link card is supplementary.
    }
  };

  const fetchCluster: PromiseVoidFunction = async (): Promise<void> => {
    setIsLoading(true);
    try {
      const item: ProxmoxCluster | null = await ModelAPI.getItem({
        modelType: ProxmoxCluster,
        id: modelId,
        select: {
          name: true,
          description: true,
          otelCollectorStatus: true,
          lastSeenAt: true,
          agentLastSeenAt: true,
          pveVersion: true,
          agentVersion: true,
          nodeCount: true,
          onlineNodeCount: true,
          guestCount: true,
          storageCount: true,
          guestsWithoutBackupCount: true,
          cephClusterId: true,
          isQuorate: true,
          lastNotificationAt: true,
        },
      });
      setCluster(item);
      setIsLoading(false);

      if (item?.cephClusterId) {
        void loadLinkedCephCluster(new ObjectID(item.cephClusterId.toString()));
      }

      if (item?.name) {
        // Fire section fetches independently — no Promise.all.
        void loadInventory();
        void loadGoldenMetricsRef.current(item.name);
        void loadReplication(item.name);
      } else {
        setIsInventoryLoading(false);
        setIsGoldenLoading(false);
      }
    } catch (err) {
      setError(API.getFriendlyMessage(err));
      setIsLoading(false);
      setIsInventoryLoading(false);
      setIsGoldenLoading(false);
    }
  };

  useEffect(() => {
    fetchCluster().catch((err: Error) => {
      setError(API.getFriendlyMessage(err));
    });
  }, []);

  /*
   * Re-fetch golden metrics whenever the user picks a different time
   * range. Cluster metadata and inventory stay cached.
   */
  useEffect(() => {
    if (cluster?.name) {
      void loadGoldenMetricsRef.current(cluster.name);
    }
  }, [timeRange]);

  /*
   * Pauses while the tab is hidden and catches up once when it is shown
   * again; the reader's interval is kept under REFRESH_STORAGE_KEY. A golden
   * load still running, whoever started it, is left to land (see
   * goldenLoadInFlightRef) while the inventory and the replication health
   * still refresh. Those two are the tick's promise, so a tick that comes
   * while they are still running waits for them instead of reading again on
   * top.
   */
  const { autoRefreshInterval, setAutoRefreshInterval } = useAutoRefresh({
    storageKey: REFRESH_STORAGE_KEY,
    onRefresh: async (): Promise<void> => {
      if (!cluster?.name) {
        return;
      }
      // Let a golden load that is still running land.
      if (!goldenLoadInFlightRef.current) {
        void loadGoldenMetricsRef.current(cluster.name);
      }
      const reads: Promise<Array<void>> = Promise.all([
        loadInventory(),
        loadReplication(cluster.name),
      ]);
      setDetailsRefresher((prev: boolean) => {
        return !prev;
      });
      await reads;
    },
  });

  const onManualRefresh: () => void = (): void => {
    if (cluster?.name) {
      void loadGoldenMetricsRef.current(cluster.name);
      void loadInventory();
      void loadReplication(cluster.name);
      setDetailsRefresher((prev: boolean) => {
        return !prev;
      });
    }
  };

  if (isLoading) {
    return <PageSkeleton />;
  }

  if (error) {
    return <ErrorMessage message={error} />;
  }

  if (!cluster) {
    return <ErrorMessage message="Cluster not found." />;
  }

  const nodesTotal: number = inventory?.nodesTotal || cluster.nodeCount || 0;
  const nodesOnline: number = inventory
    ? inventory.nodesOnline
    : cluster.onlineNodeCount || 0;
  const nodeAvailabilityPct: number | null =
    nodesTotal > 0 ? (nodesOnline / nodesTotal) * 100 : null;

  /*
   * Whether Proxmox VE itself says the cluster is quorate (pve_up of the
   * cluster, read from corosync) - null for a standalone node, an agent
   * older than the reading, or the native push, which does not send it.
   */
  const isQuorate: boolean | null =
    cluster.isQuorate === null || cluster.isQuorate === undefined
      ? null
      : Boolean(cluster.isQuorate);

  const guestsTotal: number = inventory
    ? inventory.guestsTotal
    : cluster.guestCount || 0;
  const guestsRunning: number = inventory ? inventory.guestsRunning : 0;
  const templatesTotal: number = inventory?.templatesTotal || 0;
  const storageCount: number =
    inventory?.storageCount || cluster.storageCount || 0;

  const nodesRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.PROXMOX_CLUSTER_VIEW_NODES] as Route,
    { modelId: modelId },
  );
  const guestsRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.PROXMOX_CLUSTER_VIEW_GUESTS] as Route,
    { modelId: modelId },
  );
  const storageRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.PROXMOX_CLUSTER_VIEW_STORAGE] as Route,
    { modelId: modelId },
  );

  const getPartRoute: (kind: ProxmoxPartKind, externalId: string) => Route = (
    kind: ProxmoxPartKind,
    externalId: string,
  ): Route => {
    const pageMap: PageMap =
      kind === "Node"
        ? PageMap.PROXMOX_CLUSTER_VIEW_NODE_DETAIL
        : kind === "Guest"
          ? PageMap.PROXMOX_CLUSTER_VIEW_GUEST_DETAIL
          : PageMap.PROXMOX_CLUSTER_VIEW_STORAGE_DETAIL;
    return RouteUtil.populateRouteParams(RouteMap[pageMap] as Route, {
      modelId: modelId,
      subModelId: routeParamFromExternalId(externalId),
    });
  };

  /*
   * What needs attention, most urgent first (ProxmoxHealth): the same
   * rules the part pages and the Topology use, so the health pill, this
   * list and a node's page can never disagree. Failing replication jobs
   * join it as warnings; a linked Ceph cluster's health (WI-28) does not:
   * separate products, separate alerting - its card carries its own pill.
   */
  const attentionItems: Array<ResourceAttentionItem> = inventory
    ? getProxmoxAttentionItems({
        rows: inventory.rows,
        replicationJobs: replicationJobs,
        isQuorate: isQuorate,
        clusterName: (cluster.name as string | undefined) || "",
        routeFor: getPartRoute,
      })
    : [];
  const clusterHealth: ResourceHealth = getProxmoxClusterHealth(attentionItems);

  /*
   * When the collector is disconnected the inventory snapshot is stale, so
   * the derived health is no longer trustworthy: the hero says "Health
   * Unknown" instead of a misleading last-known status, and the attention
   * list waits for fresh data.
   */
  const isClusterConnected: boolean = ["connected", "active"].includes(
    ((cluster?.otelCollectorStatus as string) || "").toLowerCase(),
  );

  /*
   * The parts each count of what is wrong is about - nodes offline, HA
   * resources in error or fence - with why, while the agent reports: a
   * disconnected cluster's last inventory is no longer the truth (#9594).
   */
  const problemItemsOf: (
    problem: ProxmoxProblem,
  ) => Array<ResourceAttentionItem> = (
    problem: ProxmoxProblem,
  ): Array<ResourceAttentionItem> => {
    return inventory && isClusterConnected
      ? getProxmoxProblemItems({
          rows: inventory.rows,
          problem: problem,
          routeFor: getPartRoute,
          now: OneUptimeDate.getCurrentDate(),
          staleMs: METRIC_STALE_MS,
          translator: translator,
        })
      : [];
  };

  const nodesOfflineItems: Array<ResourceAttentionItem> = problemItemsOf({
    kind: "nodesOffline",
  });
  // The cluster's own row while it is not quorate: the reason it is red.
  const quorumItems: Array<ResourceAttentionItem> =
    isQuorate === false && isClusterConnected
      ? attentionItems.filter((item: ResourceAttentionItem): boolean => {
          return item.key === "cluster";
        })
      : [];

  /*
   * Nodes offline, and the cluster that lost quorum: what the hero's nodes
   * count and the Node Availability tile open. "1 node offline", or "Not
   * quorate" while every node is up.
   */
  const nodesProblem: ResourceAttentionPillProps | undefined = (():
    | ResourceAttentionPillProps
    | undefined => {
    const items: Array<ResourceAttentionItem> = [
      ...quorumItems,
      ...nodesOfflineItems,
    ];
    if (items.length === 0) {
      return undefined;
    }
    const words: string =
      nodesOfflineItems.length > 0
        ? translator.translatePlural(
            { one: "{{count}} node offline", other: "{{count}} nodes offline" },
            nodesOfflineItems.length,
          )
        : translator.translateText("Not quorate") || "Not quorate";
    return {
      testId: "proxmox-nodes-offline",
      label: words,
      tone: "danger",
      hint: "Show which nodes and why",
      dialog: {
        title: words,
        items: items,
        emptyMessage: "Every node is online now.",
        // A list of nodes only names no kind on each.
        showKind: quorumItems.length > 0,
      },
    };
  })();

  /*
   * Guests that should be running and are not: what the hero's guests count
   * and the Guests tile open (#9729), while the agent reports.
   */
  const guestsStoppedItems: Array<ResourceAttentionItem> = problemItemsOf({
    kind: "guestsStopped",
  });

  // A guest's own page: what its name and its tiles link to.
  const getGuestRoute: (externalId: string) => Route = (
    externalId: string,
  ): Route => {
    return RouteUtil.populateRouteParams(
      RouteMap[PageMap.PROXMOX_CLUSTER_VIEW_GUEST_DETAIL] as Route,
      {
        modelId: modelId,
        subModelId: routeParamFromExternalId(externalId),
      },
    );
  };

  const renderRefreshControl: () => ReactElement = (): ReactElement => {
    return (
      <AutoRefreshControl
        autoRefreshInterval={autoRefreshInterval}
        onAutoRefreshIntervalChange={setAutoRefreshInterval}
        onManualRefresh={onManualRefresh}
        isRefreshing={isRefreshing}
        lastRefreshedAt={lastRefreshedAt}
        timeRangePicker={
          <TelemetryTimeRangePicker
            value={timeRange}
            onChange={(value: RangeStartAndEndDateTime): void => {
              setTimeRange(value);
            }}
          />
        }
      />
    );
  };

  const renderHero: () => ReactElement = (): ReactElement => {
    /*
     * Connected while the cluster is read; "Can't read API" while its agent
     * runs but cannot read the Proxmox VE API; "Waiting for data" before its
     * first read; Disconnected once nothing arrives (issue #7439). "Last
     * seen" is the cluster's last read, which the card under the hero dates
     * the same way.
     */
    const connection: ProxmoxClusterConnection = getProxmoxClusterConnection({
      cluster: cluster,
      translator: translator,
    });
    const lastSeenAt: Date | undefined = cluster.lastSeenAt;
    /*
     * One whole sentence either way: an English "never" in a translated
     * "Last seen {{time}}" would read in two languages at once.
     */
    const lastSeenText: string = lastSeenAt
      ? translator.translateTemplate("Last seen {{time}}", {
          time: OneUptimeDate.fromNow(lastSeenAt),
        })
      : translator.translateText("Never seen") || "Never seen";

    const isConnected: boolean = connection.isConnected;

    const displayName: string =
      (cluster.name as string | undefined) || "Untitled Proxmox cluster";

    const connectionBadgeClass: string = connection.badgeClassName;
    const connectionDotClass: string = connection.dotClassName;
    const connectionLabel: string = getResourceConnectionLabel({
      translator: translator,
      isConnected: isConnected,
      status: cluster.otelCollectorStatus as string | undefined,
      connectionState: connection.state,
    });

    /*
     * The count chips open their list: the Overview's one step to the
     * nodes, the guests and the storage (the side menu has the rest).
     */
    const specChips: Array<{
      icon: IconProp;
      label: string;
      route?: Route | undefined;
      testId?: string | undefined;
      // What is wrong among them, after the chip (#9594).
      problem?: ResourceAttentionPillProps | undefined;
    }> = [];
    if (nodesTotal > 0) {
      specChips.push({
        icon: IconProp.ServerStack,
        route: nodesRoute,
        testId: "proxmox-hero-nodes",
        problem: nodesProblem
          ? { ...nodesProblem, testId: "proxmox-hero-nodes-offline" }
          : undefined,
        label: translator.translatePlural(
          {
            one: "{{online}}/{{count}} node online",
            other: "{{online}}/{{count}} nodes online",
          },
          nodesTotal,
          // In the reader's digits, as the count beside it is.
          { online: translator.formatNumber(nodesOnline) },
        ),
      });
    }
    if (guestsTotal > 0) {
      specChips.push({
        icon: IconProp.Cube,
        route: guestsRoute,
        testId: "proxmox-hero-guests",
        problem: getProxmoxGuestsStoppedPill({
          testId: "proxmox-hero-guests-stopped",
          items: guestsStoppedItems,
          translator: translator,
        }),
        label: inventory
          ? translator.translatePlural(
              {
                one: "{{running}}/{{count}} guest running",
                other: "{{running}}/{{count}} guests running",
              },
              guestsTotal,
              { running: translator.formatNumber(guestsRunning) },
            )
          : translator.translatePlural(
              { one: "{{count}} guest", other: "{{count}} guests" },
              guestsTotal,
            ),
      });
    }
    if (templatesTotal > 0) {
      specChips.push({
        icon: IconProp.DocumentDuplicate,
        route: guestsRoute,
        testId: "proxmox-hero-templates",
        label: translator.translatePlural(
          { one: "{{count}} template", other: "{{count}} templates" },
          templatesTotal,
        ),
      });
    }
    if (storageCount > 0) {
      specChips.push({
        icon: IconProp.Database,
        route: storageRoute,
        testId: "proxmox-hero-storage",
        label: translator.translatePlural(
          {
            one: "{{count}} storage volume",
            other: "{{count}} storage volumes",
          },
          storageCount,
        ),
      });
    }
    const hasCountChips: boolean = specChips.length > 0;
    if (cluster.pveVersion) {
      specChips.push({
        icon: IconProp.Info,
        label: translator.translateTemplate("PVE {{version}}", {
          version: String(cluster.pveVersion),
        }),
      });
    }

    /*
     * HA state distribution chips — counts per pve_ha_state state
     * label from the inventory. error/fence = red, started = green,
     * stopped/disabled = gray, anything else (migrate, relocate,
     * recovery, ...) = amber.
     */
    const haChips: Array<{
      state: string;
      label: string;
      value: number;
      colorClass: string;
    }> = Object.entries(inventory?.haStateCounts || {})
      .sort(([a]: [string, number], [b]: [string, number]) => {
        return a.localeCompare(b);
      })
      .map(([state, count]: [string, number]) => {
        let colorClass: string = "bg-amber-50 text-amber-700 ring-amber-200";
        if (state === "error" || state === "fence") {
          colorClass = "bg-red-50 text-red-700 ring-red-200";
        } else if (state === "started") {
          colorClass = "bg-emerald-50 text-emerald-700 ring-emerald-200";
        } else if (state === "stopped" || state === "disabled") {
          colorClass = "bg-gray-50 text-gray-700 ring-gray-200";
        }
        return {
          state: state,
          label: translator.translateTemplate("HA {{state}}", { state: state }),
          value: count,
          colorClass,
        };
      });

    return (
      <div className="relative mb-6 rounded-xl border border-gray-200 bg-white shadow-sm">
        {/*
         * `overflow-hidden` belongs on the gradient layer, not the
         * card itself — the time-range picker dropdown renders out
         * of the hero and would otherwise get clipped by the card's
         * rounded bounds.
         */}
        <div className="absolute inset-0 overflow-hidden rounded-xl pointer-events-none">
          <div
            className="absolute inset-x-0 top-0 h-24 bg-gradient-to-br from-orange-50 via-white to-white"
            aria-hidden="true"
          />
        </div>
        <div className="relative">
          <div className="relative px-6 py-5">
            <div
              data-testid={RESOURCE_HERO_TOP_ROW_TEST_ID}
              className={RESOURCE_HERO_TOP_ROW_CLASS_NAME}
            >
              <div
                data-testid={RESOURCE_HERO_IDENTITY_TEST_ID}
                className={RESOURCE_HERO_IDENTITY_CLASS_NAME}
              >
                <div className="flex h-12 w-12 flex-shrink-0 items-center justify-center rounded-lg bg-white ring-1 ring-inset ring-orange-200 shadow-sm">
                  <Icon
                    icon={IconProp.ServerStack}
                    className="h-6 w-6 text-orange-600"
                  />
                </div>
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h1 className="text-xl font-semibold text-gray-900 truncate">
                      {displayName}
                    </h1>
                    <span className="inline-flex items-center gap-1">
                      <span
                        data-testid="proxmox-hero-connection"
                        className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium ring-1 ring-inset ${connectionBadgeClass}`}
                      >
                        <span
                          className={`h-1.5 w-1.5 rounded-full ${connectionDotClass}`}
                        />
                        {connectionLabel}
                      </span>
                      <InfoTooltip
                        label="Agent Status"
                        text={PROXMOX_METRIC_DESCRIPTIONS.agentStatus}
                      />
                    </span>
                    {/*
                     * A cluster that has reported no node, guest or storage
                     * yet has no health to tell: "Healthy" there would be a
                     * guess.
                     */}
                    {!isInventoryLoading &&
                      !inventoryError &&
                      (inventory?.rows.length ?? 0) > 0 && (
                        <span className="inline-flex items-center gap-1">
                          {/*
                           * Health Unknown in grey while the cluster is not
                           * connected (its last inventory is stale);
                           * Degraded or Unhealthy opens why
                           * (ResourceHealthPill).
                           */}
                          <ResourceHealthPill
                            health={clusterHealth}
                            isConnected={isConnected}
                            items={attentionItems}
                            testId="proxmox-hero-health"
                            words={PROXMOX_HEALTH_WORDS}
                          />
                          <InfoTooltip
                            label="Cluster Health"
                            text={PROXMOX_METRIC_DESCRIPTIONS.clusterHealth}
                          />
                        </span>
                      )}
                  </div>
                  <ResourceHeroDescription
                    text={cluster.description as string | undefined}
                  />
                  <div className="mt-1 text-xs text-gray-500">
                    {lastSeenText}
                  </div>
                </div>
              </div>
              <div
                data-testid={RESOURCE_HERO_CONTROLS_TEST_ID}
                className={RESOURCE_HERO_CONTROLS_CLASS_NAME}
              >
                {renderRefreshControl()}
              </div>
            </div>

            {(specChips.length > 0 || Boolean(cluster.agentVersion)) && (
              <div className="mt-4 flex flex-wrap items-center gap-1.5">
                {specChips.map(
                  (
                    chip: {
                      icon: IconProp;
                      label: string;
                      route?: Route | undefined;
                      testId?: string | undefined;
                      problem?: ResourceAttentionPillProps | undefined;
                    },
                    idx: number,
                  ): ReactElement => {
                    const content: ReactElement = (
                      <>
                        <Icon
                          icon={chip.icon}
                          className="h-3 w-3 text-gray-500"
                        />
                        <span className="font-medium">{chip.label}</span>
                      </>
                    );
                    if (chip.route) {
                      return (
                        <React.Fragment key={`spec-${idx}`}>
                          <Link
                            to={chip.route}
                            dataTestId={chip.testId}
                            className="inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-gray-50 px-2 py-1 text-xs text-gray-700 hover:border-indigo-300 hover:bg-indigo-50 hover:text-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                          >
                            {content}
                          </Link>
                          {/*
                           * What is wrong among them: it opens which,
                           * and why.
                           */}
                          {chip.problem ? (
                            <ResourceAttentionPill {...chip.problem} />
                          ) : (
                            <></>
                          )}
                        </React.Fragment>
                      );
                    }
                    return (
                      <Pill
                        key={`spec-${idx}`}
                        text={chip.label}
                        isUserContent={true}
                        tone={PillTone.Neutral}
                        icon={chip.icon}
                        dataTestId={chip.testId}
                      />
                    );
                  },
                )}
                {/*
                 * The agent's version chip, last (AgentVersion draws the
                 * same gray chip, or nothing without a version).
                 */}
                <AgentVersion
                  kind={AgentKind.ProxmoxAgent}
                  version={cluster.agentVersion}
                  variant="chip"
                />
                {/*
                 * Only the count chips need explaining; the version chips
                 * are metadata, so a row of versions alone gets no (i).
                 */}
                {hasCountChips && (
                  <InfoTooltip
                    label="Cluster inventory counts"
                    text={PROXMOX_METRIC_DESCRIPTIONS.clusterInventoryCounts}
                  />
                )}
              </div>
            )}

            {haChips.length > 0 && (
              <div className="mt-2 flex flex-wrap items-center gap-1.5">
                {haChips.map(
                  (
                    chip: {
                      state: string;
                      label: string;
                      value: number;
                      colorClass: string;
                    },
                    idx: number,
                  ): ReactElement => {
                    // In the reader's digits, as the chips above.
                    const words: ReactElement = (
                      <>
                        <span className="font-semibold">
                          {translator.formatNumber(chip.value)}
                        </span>
                        <span>{chip.label}</span>
                      </>
                    );
                    /*
                     * HA gave up on a resource, or cut a node off: the
                     * count opens which, and why (#9594).
                     */
                    const items: Array<ResourceAttentionItem> =
                      chip.state === "error" || chip.state === "fence"
                        ? problemItemsOf({ kind: "haState", state: chip.state })
                        : [];
                    if (items.length > 0) {
                      return (
                        <ResourceAttentionPill
                          key={`ha-${idx}`}
                          testId="proxmox-hero-ha-problem"
                          dataAttributes={{ "data-state": chip.state }}
                          label={words}
                          tone="danger"
                          hint="Show why"
                          dialog={{
                            title: translator.translatePlural(
                              {
                                one: "{{count}} HA resource in {{state}}",
                                other: "{{count}} HA resources in {{state}}",
                              },
                              items.length,
                              { state: chip.state },
                            ),
                            description: PROXMOX_METRIC_DESCRIPTIONS.haStates,
                            items: items,
                            emptyMessage:
                              "No HA resource is in this state now.",
                          }}
                        />
                      );
                    }
                    return (
                      <span
                        key={`ha-${idx}`}
                        className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium ring-1 ring-inset ${chip.colorClass}`}
                      >
                        {words}
                      </span>
                    );
                  },
                )}
                <InfoTooltip
                  label="High-availability states"
                  text={PROXMOX_METRIC_DESCRIPTIONS.haStates}
                />
              </div>
            )}
          </div>
        </div>
      </div>
    );
  };

  const renderGoldenMetrics: () => ReactElement = (): ReactElement => {
    if (isGoldenLoading && !goldenStats) {
      return (
        <div className="mb-6 grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-5">
          {Array.from({ length: 5 }, (_: unknown, idx: number) => {
            return (
              <div
                key={`golden-skeleton-${idx}`}
                className="rounded-xl border border-gray-200 bg-white p-4 shadow-sm"
              >
                <div className="h-3 w-16 rounded bg-gray-100 animate-pulse" />
                <div className="mt-3 h-8 w-24 rounded bg-gray-100 animate-pulse" />
                <div className="mt-2 h-3 w-20 rounded bg-gray-100 animate-pulse" />
                <div className="mt-3 h-1.5 w-full rounded bg-gray-100 animate-pulse" />
              </div>
            );
          })}
        </div>
      );
    }

    if (goldenError) {
      return (
        <div className="mb-6">
          <ErrorMessage message={goldenError} />
        </div>
      );
    }

    const s: GoldenStats | null = goldenStats;
    if (!s) {
      return <Fragment />;
    }

    const netTotal: number | null =
      s.networkInBytesPerSec === null && s.networkOutBytesPerSec === null
        ? null
        : (s.networkInBytesPerSec ?? 0) + (s.networkOutBytesPerSec ?? 0);

    const guestsRunningPct: number | null =
      guestsTotal > 0 ? (guestsRunning / guestsTotal) * 100 : null;

    // Whether Proxmox reports the cluster quorate, under the node count.
    const nodesSublabel: string =
      isQuorate === true
        ? tx("nodes online · quorate")
        : isQuorate === false
          ? tx("nodes online · not quorate")
          : tx("nodes online");

    /*
     * Backups have a card of their own below the charts (ProxmoxBackupsCard):
     * how each guest's last backup went, and which guests no job includes.
     */
    return (
      <div className="mb-6 grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-5">
        <GoldenMetricTile
          title="Node Availability"
          icon={IconProp.Heartbeat}
          iconColor="emerald"
          value={
            nodeAvailabilityPct === null
              ? undefined
              : // In the reader's digits, as the hero's chips write them.
                `${translator.formatNumber(nodesOnline)}/${translator.formatNumber(nodesTotal)}`
          }
          sublabel={nodesSublabel}
          percent={nodeAvailabilityPct}
          /*
           * Not quorate is red whatever the count says: Proxmox stops
           * starting guests and changing settings until quorum is back.
           */
          thresholds={
            isQuorate === false
              ? { warn: 101, danger: 101 }
              : { warn: 99, danger: 51 }
          }
          higherIsBetter={true}
          description={PROXMOX_METRIC_DESCRIPTIONS.nodeAvailability}
          // Which nodes are offline, and the quorum the cluster lost (#9594).
          attention={nodesProblem}
        />
        <GoldenMetricTile
          title="CPU"
          icon={IconProp.ChartBar}
          iconColor="blue"
          value={formatPercent(s.cpuPercent)}
          sublabel="capacity-weighted across nodes"
          percent={s.cpuPercent}
          description={PROXMOX_METRIC_DESCRIPTIONS.clusterCpu}
        />
        <GoldenMetricTile
          title="Memory"
          icon={IconProp.SquareStack}
          iconColor="violet"
          value={formatPercent(s.memoryPercent)}
          sublabel={
            s.memoryUsedBytes !== null && s.memorySizeBytes !== null
              ? translator.translateTemplate("{{used}} of {{total}}", {
                  used: formatBytes(s.memoryUsedBytes),
                  total: formatBytes(s.memorySizeBytes),
                })
              : tx("of node memory")
          }
          percent={s.memoryPercent}
          thresholds={{ warn: 80, danger: 95 }}
          description={PROXMOX_METRIC_DESCRIPTIONS.clusterMemory}
        />
        <GoldenMetricTile
          title="Storage"
          icon={IconProp.Database}
          iconColor="amber"
          value={formatPercent(inventory?.worstStoragePercent ?? null)}
          sublabel={
            inventory?.worstStorageName
              ? translator.translateTemplate("fullest: {{storageName}}", {
                  storageName: inventory.worstStorageName,
                })
              : tx("fullest volume")
          }
          percent={inventory?.worstStoragePercent ?? null}
          thresholds={{ warn: 75, danger: PROXMOX_STORAGE_NEAR_FULL_PERCENT }}
          description={PROXMOX_METRIC_DESCRIPTIONS.fullestStorage}
        />
        <GoldenMetricTile
          title="Guests"
          icon={IconProp.Cube}
          iconColor="sky"
          value={
            inventory && guestsTotal > 0
              ? `${guestsRunning}/${guestsTotal}`
              : undefined
          }
          sublabel={
            netTotal === null
              ? tx("running")
              : translator.translateTemplate("running · net {{throughput}}", {
                  throughput: ValueFormatter.formatValue(netTotal, "By/s", {
                    language: getDateDisplayLanguage(),
                  }),
                })
          }
          percent={inventory ? guestsRunningPct : null}
          thresholds={{ warn: 99, danger: 50 }}
          higherIsBetter={true}
          description={PROXMOX_METRIC_DESCRIPTIONS.guestsRunning}
          // Which guests should be running and are not, and why (#9729).
          attention={getProxmoxGuestsStoppedPill({
            testId: "proxmox-tile-guests-stopped",
            items: guestsStoppedItems,
            translator: translator,
          })}
        />
      </div>
    );
  };

  const renderChartCard: (params: {
    title: string;
    icon: IconProp;
    iconColor: "blue" | "violet" | "amber" | "emerald" | "sky";
    data: Array<SeriesPoint>;
    yAxis?: YAxis;
    showLegend?: boolean;
    // What the chart plots, shown in an (i) tooltip beside the title.
    description?: string | undefined;
  }) => ReactElement = (params: {
    title: string;
    icon: IconProp;
    iconColor: "blue" | "violet" | "amber" | "emerald" | "sky";
    data: Array<SeriesPoint>;
    yAxis?: YAxis;
    showLegend?: boolean;
    description?: string | undefined;
  }): ReactElement => {
    const colors: { bg: string; ring: string; text: string } =
      tileColorClasses[params.iconColor];

    /*
     * One header for the skeleton and the loaded card, so the (i) is there
     * from the first paint rather than appearing once the data lands.
     */
    const header: ReactElement = (
      <div className="flex items-center justify-between mb-3">
        {/* The (i) after the title's last word (#7348, #8044). */}
        <div className="flex min-w-0">
          <WordsWithInfoTooltip
            className="min-w-0 text-xs font-medium text-gray-500 uppercase tracking-wider"
            text={translator.translateText(params.title) || params.title}
            label={params.title}
            description={params.description}
          />
        </div>
        <div
          className={`flex h-7 w-7 items-center justify-center rounded-md ${colors.bg} ring-1 ring-inset ${colors.ring}`}
        >
          <Icon icon={params.icon} className={`h-3.5 w-3.5 ${colors.text}`} />
        </div>
      </div>
    );

    if (!chartWindow) {
      return (
        <div className="rounded-xl border border-gray-200 bg-white p-4 shadow-sm">
          {header}
          <div className="h-48 animate-pulse rounded-md bg-gray-50" />
        </div>
      );
    }

    const xAxis: ChartXAxis = {
      legend: "Time",
      options: {
        type: XAxisType.Time,
        min: chartWindow.start,
        max: chartWindow.end,
        aggregateType: XAxisAggregateType.Average,
      },
    };
    const yAxis: YAxis = params.yAxis ?? {
      legend: "%",
      options: {
        type: YAxisType.Number,
        min: 0,
        max: 100,
        formatter: (value: number): string => {
          return formatReaderFigure(Math.round(value), {
            decimals: 0,
            isPercent: true,
          });
        },
        precision: YAxisPrecision.NoDecimals,
      },
    };

    return (
      <div className="flex flex-col rounded-xl border border-gray-200 bg-white p-4 shadow-sm">
        {header}
        {/*
         * At the foot of its card: a row of cards grows to its tallest - a
         * legend on two lines, in German or on a phone - and the plots and
         * time axes still line up under the hover line they share (#7125).
         */}
        <div className="mt-auto">
          <LineChartElement
            data={withTranslatedSeriesNames(params.data, translator)}
            xAxis={xAxis}
            yAxis={yAxis}
            curve={ChartCurve.MONOTONE}
            sync={true}
            syncid={`proxmox-overview-${modelId.toString()}`}
            heightInPx={180}
            showLegend={params.showLegend ?? false}
          />
        </div>
      </div>
    );
  };

  const renderGoldenCharts: () => ReactElement = (): ReactElement => {
    if (goldenError) {
      return <Fragment />;
    }

    const bytesYAxis: YAxis = {
      legend: "Bytes",
      options: {
        type: YAxisType.Number,
        min: 0,
        max: "auto",
        precision: YAxisPrecision.NoDecimals,
        formatter: (value: number, precision?: ValueAxisPrecision): string => {
          return ValueFormatter.formatValue(value, "By", {
            language: getDateDisplayLanguage(),
            step: precision?.step,
          });
        },
      },
    };

    const networkYAxis: YAxis = {
      legend: "B/s",
      options: {
        type: YAxisType.Number,
        min: 0,
        max: "auto",
        precision: YAxisPrecision.NoDecimals,
        formatter: (value: number, precision?: ValueAxisPrecision): string => {
          return ValueFormatter.formatValue(value, "By/s", {
            language: getDateDisplayLanguage(),
            step: precision?.step,
          });
        },
      },
    };

    /*
     * Drag-to-zoom is named once, at the right of the section heading,
     * while the pointer is over the section: four cards share a row, too
     * narrow to hold the hint beside a title and the icon without wrapping.
     */
    return (
      <div className="group/zoomhint mb-6">
        <div className="mb-3 flex items-center justify-between gap-2">
          <div>
            <h2 className="text-sm font-semibold text-gray-900">
              {translator.translateText("Cluster resource usage")}
            </h2>
            <p className="text-xs text-gray-500">
              {translator.translateText(
                "Aggregated across nodes (CPU/memory), storage volumes, and guests (network) over the selected time range",
              )}
            </p>
          </div>
          <TimeRangeZoomHint revealOnHover={true} />
        </div>
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-4">
          {renderChartCard({
            title: "CPU",
            icon: IconProp.ChartBar,
            iconColor: "blue",
            data: cpuSeries,
            description: PROXMOX_METRIC_DESCRIPTIONS.cpuChart,
          })}
          {renderChartCard({
            title: "Memory",
            icon: IconProp.SquareStack,
            iconColor: "violet",
            data: memorySeries,
            yAxis: bytesYAxis,
            description: PROXMOX_METRIC_DESCRIPTIONS.memoryChart,
          })}
          {renderChartCard({
            title: "Storage",
            icon: IconProp.Database,
            iconColor: "amber",
            data: storageSeries,
            yAxis: bytesYAxis,
            description: PROXMOX_METRIC_DESCRIPTIONS.storageChart,
          })}
          {renderChartCard({
            title: "Network",
            icon: IconProp.Wifi,
            iconColor: "sky",
            data: networkSeries,
            yAxis: networkYAxis,
            showLegend: networkSeries.length > 1,
            description: PROXMOX_METRIC_DESCRIPTIONS.networkChart,
          })}
        </div>
      </div>
    );
  };

  /*
   * WI-25: replication card. Rendered only when pve_replication_info
   * series exist in the recent window — no SaaS competitor surfaces
   * these (Datadog confirmed gap). Staleness is UI-only: a "last sync
   * age" ALERT needs wall-clock math the criteria engine doesn't have
   * (v4); the pve-replication-failing template covers failed syncs.
   */
  const renderReplication: () => ReactElement = (): ReactElement => {
    if (!replicationJobs || replicationJobs.length === 0) {
      return <Fragment />;
    }

    const nowSeconds: number = Date.now() / 1000;

    // "4.2s", "3m 12s": in the reader's short units and digits (#8455).
    const formatDuration: (seconds: number | null) => string = (
      seconds: number | null,
    ): string => {
      if (seconds === null || !Number.isFinite(seconds) || seconds < 0) {
        return EMPTY_VALUE_MARK;
      }
      if (seconds < 60) {
        return formatCompactDuration(
          translator,
          { seconds },
          { decimals: seconds < 10 ? 1 : 0 },
        );
      }
      const minutes: number = Math.floor(seconds / 60);
      const rest: number = Math.round(seconds % 60);
      return formatCompactDuration(translator, { minutes, seconds: rest });
    };

    // "5m ago", "3h ago", "2d ago": in the reader's language (#8455).
    const formatAge: (ageSeconds: number) => string = (
      ageSeconds: number,
    ): string => {
      if (ageSeconds < 60) {
        return translator.translateText("just now") || "just now";
      }
      if (ageSeconds < 60 * 60) {
        return formatCompactDurationAgo(translator, {
          minutes: Math.floor(ageSeconds / 60),
        });
      }
      if (ageSeconds < 24 * 60 * 60) {
        return formatCompactDurationAgo(translator, {
          hours: Math.floor(ageSeconds / (60 * 60)),
        });
      }
      return formatCompactDurationAgo(translator, {
        days: Math.floor(ageSeconds / (24 * 60 * 60)),
      });
    };

    return (
      <Card
        title="Replication"
        description="Storage replication jobs (pvesr) reported by this cluster — last successful sync, duration, and failed sync count per job."
      >
        <div className="overflow-x-auto">
          {replicationColumns.styles}
          <table
            className={`${replicationColumns.getTableWidthClassName("min-w-full")} divide-y divide-gray-100`}
            {...replicationColumns.tableAttributes}
          >
            <thead>
              <tr>
                {REPLICATION_COLUMNS.map(
                  (column: ReplicationColumn): ReactElement => {
                    return (
                      <ResizableHeaderCell
                        key={column.id}
                        className="px-4 py-2 text-left text-xs font-medium uppercase tracking-wider text-gray-500"
                        resize={replicationColumns.getResize(
                          column.id,
                          column.heading,
                          column.kind,
                        )}
                      >
                        <span className="inline-flex items-center gap-1">
                          {column.heading}
                          <InfoTooltip
                            label={column.heading}
                            text={column.description}
                            className="normal-case tracking-normal"
                          />
                        </span>
                      </ResizableHeaderCell>
                    );
                  },
                )}
              </tr>
            </thead>
            <tbody className="divide-y divide-gray-100">
              {replicationJobs.map((job: ReplicationJob): ReactElement => {
                const guest: { name: string; externalId: string } | undefined =
                  inventory?.guestsByVmid[job.guestVmid];

                const ageSeconds: number | null =
                  job.lastSyncTimestampSeconds !== null &&
                  job.lastSyncTimestampSeconds > 0
                    ? Math.max(nowSeconds - job.lastSyncTimestampSeconds, 0)
                    : null;
                const ageClass: string =
                  ageSeconds === null
                    ? "text-gray-500"
                    : ageSeconds > REPLICATION_SYNC_DANGER_SECONDS
                      ? "text-red-700 font-medium"
                      : ageSeconds > REPLICATION_SYNC_WARN_SECONDS
                        ? "text-amber-700 font-medium"
                        : "text-gray-700";

                const failed: number | null = job.failedSyncs;
                const failedClass: string =
                  failed !== null && failed > 0
                    ? "text-red-700 font-semibold"
                    : "text-gray-700";

                return (
                  <tr key={job.jobId} className="hover:bg-gray-50">
                    <td className="px-4 py-2.5 text-sm font-mono text-gray-700">
                      {job.jobId}
                    </td>
                    <td className="px-4 py-2.5 text-sm">
                      {guest ? (
                        <Link
                          className="rounded font-medium text-gray-900 hover:text-indigo-700 hover:underline focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                          to={getGuestRoute(guest.externalId)}
                        >
                          {guest.name}
                        </Link>
                      ) : (
                        <span className="text-gray-500">
                          {job.guestVmid || <TableEmptyValue />}
                        </span>
                      )}
                    </td>
                    <td className="px-4 py-2.5 text-sm text-gray-700">
                      <bdi>{job.source || <TableEmptyValue />}</bdi>{" "}
                      <DirectionArrow className="text-gray-400" />{" "}
                      <bdi>{job.target || <TableEmptyValue />}</bdi>
                    </td>
                    <td className={`px-4 py-2.5 text-sm ${ageClass}`}>
                      {ageSeconds === null ? (
                        <TableEmptyValue />
                      ) : (
                        formatAge(ageSeconds)
                      )}
                    </td>
                    <td className="px-4 py-2.5 text-sm text-gray-700">
                      {getValueOrQuietDash(formatDuration(job.durationSeconds))}
                    </td>
                    <td className={`px-4 py-2.5 text-sm ${failedClass}`}>
                      {failed === null ? <TableEmptyValue /> : failed}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      </Card>
    );
  };

  /*
   * WI-28: hyperconverged PVE ↔ Ceph cross-link. Health pill +
   * capacity come straight from the linked CephCluster's Postgres
   * snapshot columns (instant). A degraded Ceph cluster reddens THIS
   * card only — it never feeds the Proxmox health badge (separate
   * products, separate alerting — documented decision).
   */
  const renderCephStorage: () => ReactElement = (): ReactElement => {
    if (!linkedCephCluster || !cluster.cephClusterId) {
      return <Fragment />;
    }

    const healthStatus: number | undefined =
      linkedCephCluster.healthStatus !== null &&
      linkedCephCluster.healthStatus !== undefined
        ? Number(linkedCephCluster.healthStatus)
        : undefined;

    // 0 = HEALTH_OK, 1 = HEALTH_WARN, 2 = HEALTH_ERR (ceph_health_status).
    const pill: { label: string; badge: string; dot: string } =
      healthStatus === undefined
        ? {
            label: "Unknown",
            badge: "bg-gray-50 text-gray-600 ring-gray-200",
            dot: "bg-gray-400",
          }
        : healthStatus >= 2
          ? {
              label: "ERR",
              badge: "bg-red-50 text-red-700 ring-red-200",
              dot: "bg-red-500",
            }
          : healthStatus >= 1
            ? {
                label: "WARN",
                badge: "bg-amber-50 text-amber-700 ring-amber-200",
                dot: "bg-amber-500",
              }
            : {
                label: "OK",
                badge: "bg-emerald-50 text-emerald-700 ring-emerald-200",
                dot: "bg-emerald-500",
              };

    const capacityPercent: number | null =
      linkedCephCluster.capacityUsedPercent !== null &&
      linkedCephCluster.capacityUsedPercent !== undefined &&
      Number.isFinite(Number(linkedCephCluster.capacityUsedPercent))
        ? Number(linkedCephCluster.capacityUsedPercent)
        : null;
    const capacityClamped: number =
      capacityPercent === null
        ? 0
        : Math.min(100, Math.max(0, capacityPercent));
    const capacityBarColor: string =
      capacityPercent === null
        ? "bg-gray-300"
        : capacityPercent >= 90
          ? "bg-red-500"
          : capacityPercent >= 75
            ? "bg-amber-500"
            : "bg-emerald-500";

    const cephRoute: Route = RouteUtil.populateRouteParams(
      RouteMap[PageMap.CEPH_CLUSTER_VIEW] as Route,
      { modelId: new ObjectID(cluster.cephClusterId.toString()) },
    );

    return (
      <Card
        title="Ceph Storage"
        description="This Proxmox cluster is linked to a Ceph cluster monitored by OneUptime. Ceph health does not affect the Proxmox health badge — it alerts separately."
      >
        {/*
         * The card is not one link: its capacity's (i) is a control of its
         * own, and a control inside a link is two at once. The cluster's
         * name is the link (#9222).
         */}
        <div className="flex flex-col gap-4 rounded-xl border border-gray-200 p-4 sm:flex-row sm:items-center">
          <div className="flex items-center gap-3 min-w-0 sm:w-1/3">
            <div className="flex h-10 w-10 flex-shrink-0 items-center justify-center rounded-lg bg-slate-100">
              <Icon
                icon={IconProp.Database}
                className="h-5 w-5 text-slate-600"
              />
            </div>
            <Link
              to={cephRoute}
              dataTestId="proxmox-ceph-cluster-link"
              className="group block min-w-0 rounded focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            >
              <div className="truncate text-sm font-medium text-gray-900 group-hover:text-indigo-700">
                {/*
                 * A cluster with no name is named by what it is, as a
                 * label: "Ceph cluster" is a noun of sentences too, and
                 * five languages word it for the middle of one ("clúster
                 * de Ceph"); here it starts with a capital.
                 */}
                {linkedCephCluster.name ||
                  toLabelTerm(
                    translator.translateText("Ceph cluster") || "Ceph cluster",
                    translator.language,
                  )}
              </div>
              <div className="text-xs text-gray-500">
                {translator.translateText("View Ceph cluster overview →")}
              </div>
            </Link>
          </div>
          <div className="flex items-center gap-2 sm:w-1/6">
            <span
              className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium ring-1 ring-inset ${pill.badge}`}
            >
              <span className={`h-1.5 w-1.5 rounded-full ${pill.dot}`} />
              {pill.label}
            </span>
          </div>
          <div className="flex-1">
            <div className="mb-1 flex items-center justify-between text-xs text-gray-500">
              <WordsWithInfoTooltip
                className="min-w-0"
                text={
                  translator.translateText("Capacity used") || "Capacity used"
                }
                label="Capacity used"
                description={PROXMOX_METRIC_DESCRIPTIONS.cephCapacityUsed}
              />
              <span className="font-medium text-gray-700">
                {capacityPercent === null ? (
                  <EmptyValue isSmall={true} />
                ) : (
                  `${capacityPercent.toFixed(1)}%`
                )}
              </span>
            </div>
            <div className="h-2 w-full rounded-full bg-gray-200">
              <div
                className={`h-2 rounded-full ${capacityBarColor}`}
                style={{ width: `${capacityClamped}%` }}
              />
            </div>
          </div>
        </div>
      </Card>
    );
  };

  const renderTopGuestList: (params: {
    rows: Array<TopGuestRow>;
    valueOf: (row: TopGuestRow) => string;
    percentOf: (row: TopGuestRow) => number;
    barColorClass: string;
  }) => ReactElement = (params: {
    rows: Array<TopGuestRow>;
    valueOf: (row: TopGuestRow) => string;
    percentOf: (row: TopGuestRow) => number;
    barColorClass: string;
  }): ReactElement => {
    if (params.rows.length === 0) {
      return (
        <p className="text-gray-500 text-sm py-8 text-center">
          {translator.translateText("No usage data available.")}
        </p>
      );
    }
    return (
      <div className="space-y-3">
        {params.rows.map((row: TopGuestRow, index: number) => {
          const pct: number = Math.min(params.percentOf(row), 100);
          return (
            <Link
              key={row.externalId}
              to={getGuestRoute(row.externalId)}
              className="group cursor-pointer rounded-lg p-3 hover:bg-gray-50 transition-colors block focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
            >
              <div className="flex items-center justify-between mb-1.5">
                <div className="flex items-center gap-2 min-w-0 flex-1">
                  <span className="flex-shrink-0 text-xs font-medium text-gray-500 w-4">
                    {index + 1}.
                  </span>
                  <span className="text-sm font-medium text-gray-900 truncate group-hover:text-indigo-700">
                    {row.name}
                  </span>
                  <span className="flex-shrink-0 inline-flex px-1.5 py-0.5 text-xs font-medium rounded bg-gray-100 text-gray-600 font-mono">
                    {row.externalId}
                  </span>
                </div>
                <span className="flex-shrink-0 text-sm font-semibold text-gray-700 tabular-nums ml-2">
                  {params.valueOf(row)}
                </span>
              </div>
              <div className="pl-6">
                <div className="w-full bg-gray-100 rounded-full h-1.5">
                  <div
                    className={`h-1.5 rounded-full transition-all duration-300 ${
                      pct > 80
                        ? "bg-red-500"
                        : pct > 60
                          ? "bg-amber-500"
                          : params.barColorClass
                    }`}
                    style={{
                      width: `${Math.max(pct, 2)}%`,
                    }}
                  />
                </div>
              </div>
            </Link>
          );
        })}
      </div>
    );
  };

  const renderTopGuests: () => ReactElement = (): ReactElement => {
    return (
      <Card
        title="Top Resource Consumers"
        description="The guests using the most CPU and memory right now, each against what it was assigned."
      >
        {isInventoryLoading ? (
          <TableSkeleton rows={5} columns={3} hasHeader={false} />
        ) : (
          <div className="grid grid-cols-1 lg:grid-cols-2 gap-0 lg:divide-x lg:divide-gray-100">
            <div className="p-5">
              <div className="flex items-center gap-2 mb-4">
                <div className="w-8 h-8 rounded-lg bg-blue-50 flex items-center justify-center">
                  <Icon
                    icon={IconProp.CPUChip}
                    className="h-4 w-4 text-blue-600"
                  />
                </div>
                <div>
                  <h4 className="text-sm font-semibold text-gray-900">
                    <WordsWithInfoTooltip
                      text={
                        translator.translateText("CPU Usage") || "CPU Usage"
                      }
                      label="CPU Usage"
                      description={PROXMOX_METRIC_DESCRIPTIONS.topGuestsByCpu}
                    />
                  </h4>
                  <p className="text-xs text-gray-500">
                    {translator.translateText("Top 5 guests by CPU")}
                  </p>
                </div>
              </div>
              {renderTopGuestList({
                rows: inventory?.topGuestsByCpu || [],
                valueOf: (row: TopGuestRow): string => {
                  return formatPercent(row.cpuPercent);
                },
                percentOf: (row: TopGuestRow): number => {
                  return row.cpuPercent ?? 0;
                },
                barColorClass: "bg-blue-500",
              })}
            </div>

            <div className="p-5 border-t lg:border-t-0 border-gray-100">
              <div className="flex items-center gap-2 mb-4">
                <div className="w-8 h-8 rounded-lg bg-purple-50 flex items-center justify-center">
                  <Icon
                    icon={IconProp.Database}
                    className="h-4 w-4 text-purple-600"
                  />
                </div>
                <div>
                  <h4 className="text-sm font-semibold text-gray-900">
                    <WordsWithInfoTooltip
                      text={
                        translator.translateText("Memory Usage") ||
                        "Memory Usage"
                      }
                      label="Memory Usage"
                      description={
                        PROXMOX_METRIC_DESCRIPTIONS.topGuestsByMemory
                      }
                    />
                  </h4>
                  <p className="text-xs text-gray-500">
                    {translator.translateText("Top 5 guests by memory")}
                  </p>
                </div>
              </div>
              {renderTopGuestList({
                rows: inventory?.topGuestsByMemory || [],
                valueOf: (row: TopGuestRow): string => {
                  return formatBytes(row.memoryBytes);
                },
                percentOf: (row: TopGuestRow): number => {
                  if (
                    row.memoryPercent !== null &&
                    row.memoryPercent !== undefined
                  ) {
                    return row.memoryPercent;
                  }
                  const maxMemory: number =
                    inventory?.topGuestsByMemory[0]?.memoryBytes ?? 1;
                  return maxMemory > 0
                    ? ((row.memoryBytes ?? 0) / maxMemory) * 100
                    : 0;
                },
                barColorClass: "bg-purple-500",
              })}
            </div>
          </div>
        )}
      </Card>
    );
  };

  /*
   * Issue #4105: a drag on any chart sets the page's range to the window
   * dragged out (the charts and the CPU / Memory tiles reload for it); a
   * double-click on any chart, or Reset zoom beside the hero's picker, puts
   * the range from before the zoom back. Inventory, health, replication and
   * the linked Ceph card are the current state and stay as they are.
   */
  return (
    <TimeRangeZoomScope timeRange={timeRange} onTimeRangeChange={setTimeRange}>
      {renderHero()}

      {/* How to connect it, while it is not connected */}
      <ResourceConnectionGuideCard
        status={cluster.otelCollectorStatus as string | undefined}
        lastSeenAt={cluster.lastSeenAt}
        agentLastSeenAt={cluster.agentLastSeenAt}
        guide={getProxmoxClusterConnectionGuide(
          (cluster.name as string | undefined) || "",
          getConfiguredOneUptimeUrl(),
        )}
        documentationRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.PROXMOX_CLUSTER_VIEW_DOCUMENTATION] as Route,
          { modelId: modelId },
        )}
      />

      {/*
       * What needs someone, most urgent first - while the agent reports: a
       * disconnected cluster's last snapshot is no longer the truth, and the
       * hero says Health Unknown instead.
       */}
      {isClusterConnected && !isInventoryLoading && !inventoryError && (
        <NeedsAttentionCard
          testId="proxmox-needs-attention"
          items={attentionItems}
        />
      )}

      {inventoryError && (
        <div className="mb-6">
          <ErrorMessage message={inventoryError} />
        </div>
      )}

      {/* Golden metrics — at-a-glance cluster health */}
      {renderGoldenMetrics()}

      {/* Golden charts — cluster resource usage (synced) */}
      {renderGoldenCharts()}

      {/* Each node at a glance, one step from its page */}
      {inventory && (
        <ProxmoxNodesCard
          rows={inventory.rows}
          getNodeRoute={(externalId: string): Route => {
            return getPartRoute("Node", externalId);
          }}
          nodesRoute={nodesRoute}
          now={OneUptimeDate.getCurrentDate()}
        />
      )}

      {/* How the last backups went, and which guests no job includes */}
      {inventory && (
        <ProxmoxBackupsCard
          rows={inventory.rows}
          lastNotificationAt={
            cluster.lastNotificationAt
              ? new Date(cluster.lastNotificationAt as Date)
              : null
          }
          setupRoute={RouteUtil.populateRouteParams(
            RouteMap[PageMap.PROXMOX_CLUSTER_VIEW_DOCUMENTATION] as Route,
            { modelId: modelId },
          )}
          guestsRoute={guestsRoute}
          now={OneUptimeDate.getCurrentDate()}
          routeFor={getPartRoute}
        />
      )}

      {/* Storage replication health (WI-25) */}
      {renderReplication()}

      {/* Linked Ceph cluster (WI-28) */}
      {renderCephStorage()}

      <ResourceActivityCards
        modelId={modelId}
        resourceQueryKey="proxmoxClusters"
        refreshToken={lastRefreshedAt ? lastRefreshedAt.getTime() : undefined}
        incidentsRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.PROXMOX_CLUSTER_VIEW_INCIDENTS] as Route,
          { modelId: modelId },
        )}
        alertsRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.PROXMOX_CLUSTER_VIEW_ALERTS] as Route,
          { modelId: modelId },
        )}
        scheduledMaintenanceRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.PROXMOX_CLUSTER_VIEW_SCHEDULED_MAINTENANCE] as Route,
          { modelId: modelId },
        )}
      />

      {/* Top Resource Consumers */}
      {renderTopGuests()}

      {/*
       * What the cluster reported about itself, and only that
       * (ResourceRecordDetailsCard): its name, description and when it was
       * last seen are the hero's, its labels the header's (a phone's own
       * card under this one). Edited on its Settings page, in the card of
       * the same title.
       */}
      <ResourceRecordDetailsCard<ProxmoxCluster>
        modelType={ProxmoxCluster}
        modelId={modelId}
        id="proxmox-cluster-overview"
        title="Cluster Details"
        refresher={detailsRefresher}
        settingsRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.PROXMOX_CLUSTER_VIEW_SETTINGS] as Route,
          { modelId: modelId },
        )}
        facts={[
          {
            field: {
              pveVersion: true,
            },
            title: "PVE Version",
            fieldType: FieldType.Text,
          },
          {
            field: {
              agentVersion: true,
            },
            title: "Agent Version",
            fieldType: FieldType.Element,
            getElement: (item: ProxmoxCluster): ReactElement => {
              return (
                <AgentVersion
                  kind={AgentKind.ProxmoxAgent}
                  version={item.agentVersion}
                />
              );
            },
          },
        ]}
      />

      {/*
       * Last on the page: the Proxmox AI agent's connection, whether AI may
       * investigate, and how fixes run, linking to AI → AI agent.
       */}
      <ResourceAiAgentStatusSummaryCard
        descriptor={getResourceAiAgentDescriptor(AiResourceType.ProxmoxCluster)}
        resourceId={modelId}
        refreshToken={lastRefreshedAt ? lastRefreshedAt.getTime() : undefined}
      />
    </TimeRangeZoomScope>
  );
};

export default ProxmoxClusterOverview;
