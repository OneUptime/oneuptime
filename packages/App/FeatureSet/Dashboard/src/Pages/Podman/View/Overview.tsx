import PageComponentProps from "../../PageComponentProps";
import StatTilesSkeleton from "Common/UI/Components/Skeleton/StatTilesSkeleton";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import PodmanHost from "Common/Models/DatabaseModels/PodmanHost";
import ResourceRecordDetailsCard from "../../../Components/TelemetryResource/ResourceRecordDetailsCard";
import ResourceHeroDescription from "../../../Components/TelemetryResource/ResourceHeroDescription";
import AgentVersion from "../../../Components/AgentVersion/AgentVersion";
import { AgentKind } from "../../../Components/AgentVersion/AgentKind";
import OsVersionDisplay, {
  getOsVersionPrimary,
} from "Common/UI/Components/OsVersionDisplay/OsVersionDisplay";
import FieldType from "Common/UI/Components/Types/FieldType";
import Card from "Common/UI/Components/Card/Card";
import CardGrid from "Common/UI/Components/Card/CardGrid";
import Icon from "Common/UI/Components/Icon/Icon";
import IconProp from "Common/Types/Icon/IconProp";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Link from "Common/UI/Components/Link/Link";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import Route from "Common/Types/API/Route";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import ResourceConnectionGuideCard from "../../../Components/ResourceConnection/ResourceConnectionGuideCard";
import { getPodmanHostConnectionGuide } from "../../../Components/ResourceConnection/ResourceConnectionGuides";
import ResourceActivityCards from "../../../Components/ResourceActivity/ResourceActivityCards";
import { SecurityConnectionKind } from "Common/Types/SecurityCase/SecurityConnection";
import ResourceAiAgentStatusSummaryCard from "../../../Components/ResourceAiAgent/ResourceAiAgentStatusSummaryCard";
import { getResourceAiAgentDescriptor } from "../../../Components/ResourceAiAgent/ResourceAiAgentDescriptors";
import AiResourceType from "Common/Types/ResourceAiAgent/AiResourceType";
import GoldenMetricTile, {
  GoldenMetricTileColor,
  tileColorClasses,
} from "../../../Components/Infrastructure/GoldenMetricTile";
import { CONTAINER_HOST_METRIC_DESCRIPTIONS } from "../../../Components/MetricDescriptions/ContainerHostMetricDescriptions";
import InfoTooltip from "Common/UI/Components/Tooltip/InfoTooltip";
import WordsWithInfoTooltip from "Common/UI/Components/Tooltip/WordsWithInfoTooltip";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import API from "Common/UI/Utils/API/API";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import Metric from "Common/Models/AnalyticsModels/Metric";
import ProjectUtil from "Common/UI/Utils/Project";
import OneUptimeDate from "Common/Types/Date";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import AggregatedModel from "Common/Types/BaseDatabase/AggregatedModel";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import AggregateBy from "Common/Types/BaseDatabase/AggregateBy";
import AggregationIntervalUtil from "Common/Types/BaseDatabase/AggregationIntervalUtil";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import { PromiseVoidFunction } from "Common/Types/FunctionTypes";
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
import {
  RESOURCE_HERO_CONTROLS_CLASS_NAME,
  RESOURCE_HERO_CONTROLS_TEST_ID,
  RESOURCE_HERO_IDENTITY_CLASS_NAME,
  RESOURCE_HERO_IDENTITY_TEST_ID,
  RESOURCE_HERO_TOP_ROW_CLASS_NAME,
  RESOURCE_HERO_TOP_ROW_TEST_ID,
} from "../../../Components/TelemetryResource/ResourceHeroLayout";
import { getResourceConnectionLabel } from "../../../Components/TelemetryResource/ResourceHeroStatus";
import TelemetryTimeRangePicker from "Common/UI/Components/TelemetryViewer/components/TelemetryTimeRangePicker";
import { TimeRangeZoomScope } from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomContext";
import TimeRangeZoomHint from "Common/UI/Components/Charts/TimeRangeZoom/TimeRangeZoomHint";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import HeartbeatAvailabilityUtil, {
  HeartbeatAvailabilityResult,
} from "Common/Utils/Telemetry/HeartbeatAvailability";
import { ReceivingGap } from "Common/Utils/Telemetry/ReceivingGaps";
import ChartReferenceRegionProps from "Common/UI/Components/Charts/Types/ReferenceRegionProps";
import {
  fetchReceivingGaps,
  getNotMonitoredRegions,
} from "../../../Utils/ReceivingGaps";
import ValueFormatter from "Common/Utils/ValueFormatter";
import {
  formatReaderFigure,
  getDateDisplayLanguage,
} from "Common/Types/DateLanguage";
import NeedsAttentionCard from "../../../Components/ResourcePart/NeedsAttentionCard";
import { ResourceAttentionItem } from "../../../Components/ResourcePart/ResourceAttention";
import ContainerHostHealthPill from "../../../Components/ContainerHost/ContainerHostHealthPill";
import {
  CONTAINER_CPU_WARNING_PERCENT,
  CONTAINER_MEMORY_WARNING_PERCENT,
  getContainerHostAttentionItems,
  getContainerHostHealth,
} from "../../../Components/ContainerHost/ContainerHostHealth";
import {
  ContainerHostRoutes,
  PODMAN_CONTAINER_HOST_RUNTIME,
  getContainerHostRoutes,
} from "../../../Components/ContainerHost/ContainerHostRuntime";
import useContainerHostReadings, {
  ContainerHostReadingsState,
} from "../../../Components/ContainerHost/UseContainerHostReadings";
import React, {
  Fragment,
  FunctionComponent,
  lazy,
  ReactElement,
  Suspense,
  useEffect,
  useRef,
  useState,
} from "react";
import useTranslator from "Common/UI/Utils/UseTranslator";
import { formatRelativeTime } from "../../../Components/Home/HomeRelativeTime";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * What Security Events found about the record downloads when its card
 * draws (#12636), as a monitor's does (#12616): the card's API reads the
 * setup model, which brings the detection rule library with it.
 */
const ResourceSecurityCard: React.LazyExoticComponent<
  typeof import("../../../Components/SecurityConnections/ResourceSecurityCard").default
> = lazy(() => {
  return import("../../../Components/SecurityConnections/ResourceSecurityCard");
});

interface TopContainerRow {
  name: string;
  cpuPercent: number;
  memoryPercent: number;
}

interface OverviewStats {
  containerCount: number;
  avgCpu: number | null;
  maxCpu: number | null;
  avgMemory: number | null;
  maxMemory: number | null;
  totalPids: number | null;
  topByCpu: Array<TopContainerRow>;
  topByMemory: Array<TopContainerRow>;
}

const CONTAINER_NAME_ATTR: string = "resource.container.name";

const formatPercent: (value: number | null) => string = (
  value: number | null,
): string => {
  if (value === null || !isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }
  return `${value.toFixed(1)}%`;
};

const formatInt: (value: number | null) => string = (
  value: number | null,
): string => {
  if (value === null || !isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }
  return Math.round(value).toString();
};

/*
 * A hero chip. Only a chip that is a metric (the container count) carries a
 * description; OS type and version are plain facts.
 */
interface SpecChip {
  icon: IconProp;
  label: string;
  description?: string | undefined;
  // The list a count chip opens.
  route?: Route | undefined;
  testId?: string | undefined;
}

const CHIP_CLASS_NAME: string =
  "inline-flex items-center gap-1.5 rounded-md border border-gray-200 bg-gray-50 px-2 py-1 text-xs text-gray-700";
const CHIP_LINK_CLASS_NAME: string = `${CHIP_CLASS_NAME} hover:border-indigo-300 hover:bg-indigo-50 hover:text-indigo-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500`;

type ChartCardColor = Exclude<GoldenMetricTileColor, "slate">;

/*
 * Tile values use a short recent-window mean regardless of how wide
 * the chart window is — "what's happening right now" is what the
 * numbers in the tiles answer, even when the chart is showing a
 * month. `meanFromBuckets` falls back to the full window if no
 * bucket is recent enough so tiles never go blank on slow hosts.
 */
const TILE_WINDOW_MINUTES: number = 5;

const DEFAULT_TIME_RANGE: RangeStartAndEndDateTime = {
  range: TimeRange.PAST_THIRTY_MINS,
};

const REFRESH_STORAGE_KEY: string = "podman-overview-auto-refresh-interval";

const PodmanHostOverview: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  const translator: Translator = useTranslator();
  const modelId: ObjectID = Navigation.getLastParamAsObjectID();

  const [host, setHost] = useState<PodmanHost | null>(null);
  const [stats, setStats] = useState<OverviewStats | null>(null);
  const [cpuAvgSeries, setCpuAvgSeries] = useState<Array<SeriesPoint>>([]);
  const [cpuMaxSeries, setCpuMaxSeries] = useState<Array<SeriesPoint>>([]);
  const [memoryAvgSeries, setMemoryAvgSeries] = useState<Array<SeriesPoint>>(
    [],
  );
  const [memoryMaxSeries, setMemoryMaxSeries] = useState<Array<SeriesPoint>>(
    [],
  );
  const [networkSeries, setNetworkSeries] = useState<Array<SeriesPoint>>([]);
  const [availabilitySeries, setAvailabilitySeries] = useState<
    Array<SeriesPoint>
  >([]);
  const [availabilityPct, setAvailabilityPct] = useState<number | null>(null);
  // When OneUptime itself was not receiving, inside the chart window.
  const [receivingGaps, setReceivingGaps] = useState<Array<ReceivingGap>>([]);
  const [timeRange, setTimeRange] =
    useState<RangeStartAndEndDateTime>(DEFAULT_TIME_RANGE);
  const [chartWindow, setChartWindow] = useState<{
    start: Date;
    end: Date;
  } | null>(null);
  const [isInitialLoading, setIsInitialLoading] = useState<boolean>(true);
  const [isRefreshing, setIsRefreshing] = useState<boolean>(false);
  const [statsError, setStatsError] = useState<string>("");
  const [lastRefreshedAt, setLastRefreshedAt] = useState<Date | null>(null);
  /*
   * Toggled on every auto and manual refresh, so the details card re-reads
   * Last Seen and Agent Version along with the rest of the page.
   */
  const [detailsRefresher, setDetailsRefresher] = useState<boolean>(false);

  /*
   * A chart zoom, its reset, the picker and the Refresh button each start a
   * fetch, and they overlap: a drag straight followed by a double-click is
   * two range changes in a second. Only the most recently started fetch may
   * commit, or a slow response for the window just left would land last and
   * be drawn under the new range.
   */
  const fetchSeqRef: React.MutableRefObject<number> = useRef<number>(0);
  /*
   * Set while the newest fetch is still running. The auto-refresh timer
   * skips its fetch then instead of superseding that one with a fetch for
   * the same window: were every fetch to outlast the interval, none would
   * ever land, and the page would sit on skeletons with Refresh spinning.
   */
  const fetchInFlightRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const fetchStats: PromiseVoidFunction = async (): Promise<void> => {
    const seq: number = ++fetchSeqRef.current;
    const isStale: () => boolean = (): boolean => {
      return seq !== fetchSeqRef.current;
    };

    fetchInFlightRef.current = true;
    setIsRefreshing(true);
    setStatsError("");
    try {
      const item: PodmanHost | null = await ModelAPI.getItem({
        modelType: PodmanHost,
        id: modelId,
        select: {
          name: true,
          description: true,
          hostIdentifier: true,
          otelCollectorStatus: true,
          lastSeenAt: true,
          osType: true,
          osVersion: true,
        },
      });

      if (isStale()) {
        return;
      }

      if (!item?.hostIdentifier) {
        setStatsError("Host not found.");
        setIsRefreshing(false);
        setIsInitialLoading(false);
        return;
      }

      setHost(item);

      const dateRange: InBetween<Date> =
        RangeStartAndEndDateTimeUtil.getStartAndEndDate(timeRange);
      const startDate: Date = dateRange.startValue;
      const endDate: Date = dateRange.endValue;
      /*
       * When OneUptime itself was not receiving data in this window, asked
       * for alongside the metrics: those stretches are "Not monitored",
       * never "Down" (issue #2825). Never rejects.
       */
      const receivingGapsPromise: Promise<Array<ReceivingGap>> =
        fetchReceivingGaps({ startsAt: startDate, endsAt: endDate });
      const tileWindowStart: Date = OneUptimeDate.addRemoveMinutes(
        endDate,
        -TILE_WINDOW_MINUTES,
      );
      const projectId: string = ProjectUtil.getCurrentProjectId()!.toString();

      const podmanAttributes: Record<string, string> = {
        "resource.host.name": item.hostIdentifier as string,
        "resource.container.runtime": "podman",
      };

      const buildAggregateBy: (
        metricName: string,
        aggType: AggregationType,
        attrs?: Record<string, string>,
      ) => AggregateBy<Metric> = (
        metricName: string,
        aggType: AggregationType,
        attrs?: Record<string, string>,
      ): AggregateBy<Metric> => {
        return {
          query: {
            projectId: projectId,
            time: new InBetween<Date>(startDate, endDate),
            name: metricName,
            attributes: {
              ...podmanAttributes,
              ...(attrs || {}),
            },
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
        };
      };

      /*
       * Per-container aggregates that we then collapse client-side.
       * Avg = mean across containers at each bucket; Max = the
       * busiest single container in the bucket. Grouping by
       * attributes preserves the container name dimension so we can
       * also compute Top-N consumers from the same query.
       */
      const cpuPerContainerAgg: AggregateBy<Metric> = buildAggregateBy(
        "container.cpu.utilization",
        AggregationType.Avg,
      );
      // Grouped by the container each value is kept per (#12507).
      cpuPerContainerAgg.groupByAttributeKeys = [CONTAINER_NAME_ATTR];

      const memPerContainerAgg: AggregateBy<Metric> = buildAggregateBy(
        "container.memory.percent",
        AggregationType.Avg,
      );
      // Grouped by the container each value is kept per (#12507).
      memPerContainerAgg.groupByAttributeKeys = [CONTAINER_NAME_ATTR];

      /*
       * `container.network.io.usage.{rx,tx}_bytes` are cumulative
       * counters per (container, interface). Pull the max per bucket
       * so any in-bucket datapoint count doesn't smear the cumulative
       * value — we convert to a rate (B/s) client-side by taking
       * deltas between consecutive buckets per (container, interface)
       * direction, clamping negatives to 0 to absorb counter resets
       * (containers restarting / interfaces coming and going).
       */
      const netRxAgg: AggregateBy<Metric> = buildAggregateBy(
        "container.network.io.usage.rx_bytes",
        AggregationType.Max,
      );
      // Grouped by the container and interface each counter's rate is taken per (#12507).
      netRxAgg.groupByAttributeKeys = [
        CONTAINER_NAME_ATTR,
        "interface",
        "network.interface",
      ];

      const netTxAgg: AggregateBy<Metric> = buildAggregateBy(
        "container.network.io.usage.tx_bytes",
        AggregationType.Max,
      );
      // Grouped by the container and interface each counter's rate is taken per (#12507).
      netTxAgg.groupByAttributeKeys = [
        CONTAINER_NAME_ATTR,
        "interface",
        "network.interface",
      ];

      /*
       * `container.pids.count` is the number of processes inside each
       * container. Summing it across containers gives the total
       * process load contributed by Podman on this host.
       */
      const pidsAgg: AggregateBy<Metric> = buildAggregateBy(
        "container.pids.count",
        AggregationType.Avg,
      );
      // Grouped by a row a container, summed per bucket (#12507).
      pidsAgg.groupByAttributeKeys = [CONTAINER_NAME_ATTR];

      /*
       * Heartbeat uses the synthetic per-host beat. For Podman, the
       * heartbeat row carries `resource.host.name=<podman host>` so
       * the same `resource.host.name` filter we use everywhere else
       * picks it up. Count > 0 per bucket = collector emitted at least
       * one batch for this host in that bucket.
       */
      const heartbeatAgg: AggregateBy<Metric> = {
        query: {
          projectId: projectId,
          time: new InBetween<Date>(startDate, endDate),
          name: "oneuptime.host.heartbeat",
          attributes: {
            "resource.host.name": item.hostIdentifier as string,
          },
        } as AggregateBy<Metric>["query"],
        aggregationType: AggregationType.Count,
        aggregateColumnName: "value",
        aggregationTimestampColumnName: "time",
        startTimestamp: startDate,
        endTimestamp: endDate,
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        sort: {
          time: SortOrder.Descending,
        },
      };

      const [
        cpuResult,
        memResult,
        netRxResult,
        netTxResult,
        pidsResult,
        heartbeatResult,
      ]: [
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
        AggregatedResult,
      ] = await Promise.all([
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: cpuPerContainerAgg,
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: memPerContainerAgg,
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: netRxAgg,
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: netTxAgg,
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: pidsAgg,
        }),
        AnalyticsModelAPI.aggregate<Metric>({
          modelType: Metric,
          aggregateBy: heartbeatAgg,
        }),
      ]);

      const receivingGapsInWindow: Array<ReceivingGap> =
        await receivingGapsPromise;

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

      type TimeValuePoint = { x: Date; y: number };

      /*
       * For per-container metrics, reduce each bucket across the
       * containers present in it. Avg = sum/count of containers in
       * that bucket; Max = the busiest container. Building both off
       * one query keeps the network round-trip minimal.
       */
      const reduceAcrossContainers: (
        result: AggregatedResult,
        reducer: "avg" | "max",
      ) => Array<TimeValuePoint> = (
        result: AggregatedResult,
        reducer: "avg" | "max",
      ): Array<TimeValuePoint> => {
        const perBucket: Map<
          number,
          { sum: number; count: number; max: number }
        > = new Map();
        for (const p of (result.data || []) as Array<AggregatedModel>) {
          const t: number = getBucketTimestamp(p);
          const v: number = Number(p["value"]);
          if (!Number.isFinite(t) || !Number.isFinite(v)) {
            continue;
          }
          let entry: { sum: number; count: number; max: number } | undefined =
            perBucket.get(t);
          if (!entry) {
            entry = { sum: 0, count: 0, max: -Infinity };
            perBucket.set(t, entry);
          }
          entry.sum += v;
          entry.count += 1;
          if (v > entry.max) {
            entry.max = v;
          }
        }
        const out: Array<TimeValuePoint> = [];
        for (const [t, e] of perBucket.entries()) {
          if (e.count === 0) {
            continue;
          }
          const y: number = reducer === "avg" ? e.sum / e.count : e.max;
          out.push({ x: new Date(t), y: y });
        }
        out.sort((a: TimeValuePoint, b: TimeValuePoint): number => {
          return a.x.getTime() - b.x.getTime();
        });
        return out;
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

      const cpuAvgPoints: Array<TimeValuePoint> = reduceAcrossContainers(
        cpuResult,
        "avg",
      );
      const cpuMaxPoints: Array<TimeValuePoint> = reduceAcrossContainers(
        cpuResult,
        "max",
      );
      const memoryAvgPoints: Array<TimeValuePoint> = reduceAcrossContainers(
        memResult,
        "avg",
      );
      const memoryMaxPoints: Array<TimeValuePoint> = reduceAcrossContainers(
        memResult,
        "max",
      );

      /*
       * Total PIDs across containers per bucket — sum across the
       * containers visible in that bucket. The tile reports the mean
       * of this total in the recent window.
       */
      const pidsTotalPoints: Array<TimeValuePoint> = (() => {
        const perBucket: Map<number, number> = new Map();
        for (const p of (pidsResult.data || []) as Array<AggregatedModel>) {
          const t: number = getBucketTimestamp(p);
          const v: number = Number(p["value"]);
          if (!Number.isFinite(t) || !Number.isFinite(v)) {
            continue;
          }
          perBucket.set(t, (perBucket.get(t) || 0) + v);
        }
        return Array.from(perBucket.entries())
          .map(([t, y]: [number, number]): TimeValuePoint => {
            return { x: new Date(t), y: y };
          })
          .sort((a: TimeValuePoint, b: TimeValuePoint): number => {
            return a.x.getTime() - b.x.getTime();
          });
      })();

      /*
       * Top-N container lists use the most recent bucket per container
       * inside the tile window — gives an honest snapshot of "who's
       * hot right now" regardless of the chart window width.
       */
      const latestPerContainer: (
        result: AggregatedResult,
      ) => Map<string, number> = (
        result: AggregatedResult,
      ): Map<string, number> => {
        const latestTime: Map<string, number> = new Map();
        const latestVal: Map<string, number> = new Map();
        const tileWindowStartMs: number = tileWindowStart.getTime();
        for (const p of (result.data || []) as Array<AggregatedModel>) {
          const attrs: Record<string, unknown> =
            (p["attributes"] as Record<string, unknown>) || {};
          const name: string = (attrs[CONTAINER_NAME_ATTR] as string) || "";
          if (!name) {
            continue;
          }
          const t: number = getBucketTimestamp(p);
          const v: number = Number(p["value"]);
          if (!Number.isFinite(t) || !Number.isFinite(v)) {
            continue;
          }
          if (t < tileWindowStartMs) {
            continue;
          }
          const prev: number | undefined = latestTime.get(name);
          if (prev === undefined || t > prev) {
            latestTime.set(name, t);
            latestVal.set(name, v);
          }
        }
        /*
         * Fallback: if the tile window had no data for a container,
         * use the most recent bucket from anywhere in the chart window
         * so the Top-N list isn't empty for slow hosts.
         */
        if (latestVal.size === 0) {
          for (const p of (result.data || []) as Array<AggregatedModel>) {
            const attrs: Record<string, unknown> =
              (p["attributes"] as Record<string, unknown>) || {};
            const name: string = (attrs[CONTAINER_NAME_ATTR] as string) || "";
            if (!name) {
              continue;
            }
            const t: number = getBucketTimestamp(p);
            const v: number = Number(p["value"]);
            if (!Number.isFinite(t) || !Number.isFinite(v)) {
              continue;
            }
            const prev: number | undefined = latestTime.get(name);
            if (prev === undefined || t > prev) {
              latestTime.set(name, t);
              latestVal.set(name, v);
            }
          }
        }
        return latestVal;
      };

      const latestCpu: Map<string, number> = latestPerContainer(cpuResult);
      const latestMem: Map<string, number> = latestPerContainer(memResult);

      const containerNames: Set<string> = new Set([
        ...latestCpu.keys(),
        ...latestMem.keys(),
      ]);
      const rows: Array<TopContainerRow> = [];
      for (const name of containerNames) {
        rows.push({
          name: name,
          cpuPercent: latestCpu.get(name) ?? 0,
          memoryPercent: latestMem.get(name) ?? 0,
        });
      }

      const topByCpu: Array<TopContainerRow> = [...rows]
        .sort((a: TopContainerRow, b: TopContainerRow) => {
          return b.cpuPercent - a.cpuPercent;
        })
        .slice(0, 5);

      const topByMemory: Array<TopContainerRow> = [...rows]
        .sort((a: TopContainerRow, b: TopContainerRow) => {
          return b.memoryPercent - a.memoryPercent;
        })
        .slice(0, 5);

      const avgCpu: number | null = meanInRecentWindow(cpuAvgPoints);
      const maxCpu: number | null = meanInRecentWindow(cpuMaxPoints);
      const avgMem: number | null = meanInRecentWindow(memoryAvgPoints);
      const maxMem: number | null = meanInRecentWindow(memoryMaxPoints);
      const totalPids: number | null = meanInRecentWindow(pidsTotalPoints);

      setStats({
        containerCount: containerNames.size,
        avgCpu: avgCpu,
        maxCpu: maxCpu,
        avgMemory: avgMem,
        maxMemory: maxMem,
        totalPids: totalPids,
        topByCpu: topByCpu,
        topByMemory: topByMemory,
      });

      setCpuAvgSeries(
        cpuAvgPoints.length > 0
          ? [{ seriesName: "Avg CPU %", data: cpuAvgPoints }]
          : [],
      );
      setCpuMaxSeries(
        cpuMaxPoints.length > 0
          ? [{ seriesName: "Peak CPU %", data: cpuMaxPoints }]
          : [],
      );
      setMemoryAvgSeries(
        memoryAvgPoints.length > 0
          ? [{ seriesName: "Avg Memory %", data: memoryAvgPoints }]
          : [],
      );
      setMemoryMaxSeries(
        memoryMaxPoints.length > 0
          ? [{ seriesName: "Peak Memory %", data: memoryMaxPoints }]
          : [],
      );

      /*
       * Network rate by direction (B/s). Deltas per (container,
       * interface, direction) bucket-to-bucket, clamped to 0, summed
       * across containers and interfaces per direction.
       */
      const computeNetworkRate: (
        result: AggregatedResult,
      ) => Array<TimeValuePoint> = (
        result: AggregatedResult,
      ): Array<TimeValuePoint> => {
        const perKey: Map<string, Array<{ t: number; v: number }>> = new Map();
        for (const p of (result.data || []) as Array<AggregatedModel>) {
          const attrs: Record<string, unknown> =
            (p["attributes"] as Record<string, unknown>) || {};
          const container: string =
            (attrs[CONTAINER_NAME_ATTR] as string) || "";
          const interfaceName: string =
            (attrs["interface"] as string) ||
            (attrs["network.interface"] as string) ||
            "";
          if (!container) {
            continue;
          }
          const key: string = `${container}|${interfaceName}`;
          const t: number = getBucketTimestamp(p);
          const v: number = Number(p["value"]);
          if (!Number.isFinite(t) || !Number.isFinite(v)) {
            continue;
          }
          let arr: Array<{ t: number; v: number }> | undefined =
            perKey.get(key);
          if (!arr) {
            arr = [];
            perKey.set(key, arr);
          }
          arr.push({ t, v });
        }
        const perBucket: Map<number, number> = new Map();
        for (const arr of perKey.values()) {
          arr.sort(
            (
              a: { t: number; v: number },
              b: { t: number; v: number },
            ): number => {
              return a.t - b.t;
            },
          );
          for (let i: number = 1; i < arr.length; i++) {
            const prev: { t: number; v: number } = arr[i - 1]!;
            const cur: { t: number; v: number } = arr[i]!;
            const dtSec: number = (cur.t - prev.t) / 1000;
            if (dtSec <= 0) {
              continue;
            }
            const dv: number = cur.v - prev.v;
            if (!Number.isFinite(dv)) {
              continue;
            }
            const rate: number = Math.max(0, dv) / dtSec;
            perBucket.set(cur.t, (perBucket.get(cur.t) || 0) + rate);
          }
        }
        return Array.from(perBucket.entries())
          .map(([t, y]: [number, number]): TimeValuePoint => {
            return { x: new Date(t), y: y };
          })
          .sort((a: TimeValuePoint, b: TimeValuePoint): number => {
            return a.x.getTime() - b.x.getTime();
          });
      };

      const networkInPoints: Array<TimeValuePoint> =
        computeNetworkRate(netRxResult);
      const networkOutPoints: Array<TimeValuePoint> =
        computeNetworkRate(netTxResult);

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

      /*
       * Availability — same heartbeat-presence model used by the host
       * overview, via the shared builder: it synthesizes the zero
       * buckets ClickHouse never returns rows for, excludes trailing
       * buckets the ingest pipeline can't have filled yet (so the
       * right edge doesn't flap down/up on every auto-refresh), and
       * bridges single-bucket gaps caused by export jitter. See
       * HeartbeatAvailabilityUtil for the rules.
       */
      const availability: HeartbeatAvailabilityResult =
        HeartbeatAvailabilityUtil.buildAvailabilitySeries({
          heartbeatData: heartbeatResult.data || [],
          windowStart: startDate,
          windowEnd: endDate,
          now: OneUptimeDate.getCurrentDate(),
          receivingGaps: receivingGapsInWindow,
          /*
           * The zone AnalyticsModelAPI.aggregate put on the heartbeat
           * request - the reader's, for day buckets and longer - so its
           * days are walked on the calendar the server cut them on.
           */
          timezone: AggregationIntervalUtil.getReaderTimezone({
            startDate: startDate,
            endDate: endDate,
          }),
        });
      setReceivingGaps(receivingGapsInWindow);
      setAvailabilitySeries(
        availability.points.length > 0
          ? [{ seriesName: "Up", data: availability.points }]
          : [],
      );
      setAvailabilityPct(availability.uptimePercent);

      setChartWindow({ start: startDate, end: endDate });
      setLastRefreshedAt(OneUptimeDate.getCurrentDate());
    } catch (err) {
      if (isStale()) {
        return;
      }
      setStatsError(API.getFriendlyMessage(err));
    } finally {
      // However the newest fetch ended, the timer may start the next one.
      if (!isStale()) {
        fetchInFlightRef.current = false;
      }
    }
    setIsRefreshing(false);
    setIsInitialLoading(false);
  };

  const fetchStatsRef: React.MutableRefObject<PromiseVoidFunction> =
    useRef<PromiseVoidFunction>(fetchStats);
  fetchStatsRef.current = fetchStats;

  /*
   * Every container with its latest readings (ContainerHostReadings), read
   * again with the rest of the page: what the health pill and Needs
   * attention say, by the rules the Containers list, a container's page and
   * the Topology use.
   */
  const routes: ContainerHostRoutes = getContainerHostRoutes(
    PODMAN_CONTAINER_HOST_RUNTIME,
    modelId,
  );
  const readingsState: ContainerHostReadingsState = useContainerHostReadings({
    runtime: PODMAN_CONTAINER_HOST_RUNTIME,
    hostId: modelId,
    hostIdentifier: host?.hostIdentifier as string | undefined,
    refreshToken: lastRefreshedAt ? lastRefreshedAt.getTime() : undefined,
  });
  const attentionItems: Array<ResourceAttentionItem> = readingsState.readings
    ? getContainerHostAttentionItems({
        containers: readingsState.readings.containers,
        hostLatestReadingAt: readingsState.readings.hostLatestReadingAt,
        getContainerRoute: routes.getContainerRoute,
      })
    : [];
  const hostStatus: string = (
    (host?.otelCollectorStatus as string | undefined) || ""
  ).toLowerCase();
  const isHostConnected: boolean =
    hostStatus === "connected" || hostStatus === "active";

  useEffect(() => {
    fetchStatsRef.current().catch((err: Error) => {
      setStatsError(API.getFriendlyMessage(err));
    });
  }, [timeRange]);

  /*
   * Pauses while the tab is hidden and catches up once when it is shown
   * again; the reader's interval is kept under REFRESH_STORAGE_KEY. The
   * details card re-reads Last Seen and Agent Version on every tick, while
   * the stats fetch runs or not.
   */
  const { autoRefreshInterval, setAutoRefreshInterval } = useAutoRefresh({
    storageKey: REFRESH_STORAGE_KEY,
    onRefresh: (): void => {
      // Let a fetch that is still running land (see fetchInFlightRef).
      if (!fetchInFlightRef.current) {
        fetchStatsRef.current().catch((err: Error) => {
          setStatsError(API.getFriendlyMessage(err));
        });
      }
      setDetailsRefresher((prev: boolean) => {
        return !prev;
      });
    },
  });

  const onManualRefresh: () => void = (): void => {
    fetchStatsRef.current().catch((err: Error) => {
      setStatsError(API.getFriendlyMessage(err));
    });
    setDetailsRefresher((prev: boolean) => {
      return !prev;
    });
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

  const renderHero: () => ReactElement | null = (): ReactElement | null => {
    if (!host) {
      return null;
    }

    const status: string = (host.otelCollectorStatus as string) || "";
    const lastSeenAt: Date | undefined = host.lastSeenAt;
    /*
     * One whole sentence either way: an English "never" in a translated
     * "Last seen {{time}}" would read in two languages at once.
     */
    const lastSeenText: string = lastSeenAt
      ? translator.translateTemplate("Last seen {{time}}", {
          // In the reader's language, as a part's page says it.
          time: formatRelativeTime({
            date: OneUptimeDate.fromString(lastSeenAt),
            now: new Date(),
            language: translator.language,
          }),
        })
      : translator.translateText("Never seen") || "Never seen";

    const isConnected: boolean =
      status.toLowerCase() === "connected" || status.toLowerCase() === "active";

    const displayName: string =
      (host.name as string | undefined) ||
      (host.hostIdentifier as string | undefined) ||
      "Untitled Podman host";

    const hostIdentifier: string =
      (host.hostIdentifier as string | undefined) || "";

    const specChips: Array<SpecChip> = [];

    /*
     * Every container the Containers list has - running, and one that
     * stopped until OneUptime forgets it - and one step to that list.
     */
    const containerCount: number = readingsState.readings
      ? readingsState.readings.containers.length
      : 0;
    if (containerCount > 0) {
      specChips.push({
        icon: IconProp.Cube,
        label: translator.translatePlural(
          { one: "{{count}} container", other: "{{count}} containers" },
          containerCount,
        ),
        description: CONTAINER_HOST_METRIC_DESCRIPTIONS.containers,
        route: routes.containersRoute,
        testId: "container-host-hero-containers",
      });
    }
    if (host.osType) {
      specChips.push({
        icon: IconProp.Cog,
        label: String(host.osType),
      });
    }
    if (host.osVersion) {
      const osVersionLabel: string = getOsVersionPrimary(
        String(host.osVersion),
      );
      if (osVersionLabel) {
        specChips.push({
          icon: IconProp.Info,
          label: osVersionLabel,
        });
      }
    }

    const statusBadgeClass: string = isConnected
      ? "bg-emerald-50 text-emerald-700 ring-emerald-200"
      : "bg-amber-50 text-amber-700 ring-amber-200";
    const statusDotClass: string = isConnected
      ? "bg-emerald-500"
      : "bg-amber-500";
    const statusLabel: string = getResourceConnectionLabel({
      translator: translator,
      isConnected: isConnected,
      status: status,
    });

    return (
      <div className="relative mb-6 rounded-xl border border-gray-200 bg-white shadow-sm">
        <div className="absolute inset-0 overflow-hidden rounded-xl pointer-events-none">
          <div
            className="absolute inset-x-0 top-0 h-24 bg-gradient-to-br from-sky-50 via-white to-white"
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
                <div className="flex h-12 w-12 flex-shrink-0 items-center justify-center rounded-lg bg-white ring-1 ring-inset ring-sky-200 shadow-sm">
                  <Icon
                    icon={IconProp.Podman}
                    className="h-6 w-6 text-sky-600"
                  />
                </div>
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h1 className="text-xl font-semibold text-gray-900 truncate">
                      {displayName}
                    </h1>
                    <span
                      className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium ring-1 ring-inset ${statusBadgeClass}`}
                    >
                      <span
                        className={`h-1.5 w-1.5 rounded-full ${statusDotClass}`}
                      />
                      {statusLabel}
                    </span>
                    {/*
                     * Its health by its containers' rules, once there is a
                     * container to judge: a host that reported none has no
                     * health to tell.
                     */}
                    {containerCount > 0 ? (
                      <ContainerHostHealthPill
                        health={getContainerHostHealth(attentionItems)}
                        isConnected={isConnected}
                        items={attentionItems}
                      />
                    ) : (
                      <></>
                    )}
                  </div>
                  {/*
                   * What the host is, in its owner's words: under its
                   * name, as every resource hero says it. It used to be a
                   * Description row of the Details card at the page's foot.
                   */}
                  <ResourceHeroDescription
                    text={host.description as string | undefined}
                  />
                  {hostIdentifier && (
                    <div className="mt-1 truncate font-mono text-sm text-gray-500">
                      {hostIdentifier}
                    </div>
                  )}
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

            {specChips.length > 0 && (
              <div className="mt-4 flex flex-wrap gap-1.5">
                {specChips.map((chip: SpecChip, idx: number): ReactElement => {
                  const content: ReactElement = (
                    <>
                      <Icon
                        icon={chip.icon}
                        className="h-3 w-3 text-gray-500"
                      />
                      <span className="font-medium">{chip.label}</span>
                    </>
                  );
                  return (
                    <span
                      key={`spec-${idx}`}
                      className="inline-flex items-center gap-1"
                    >
                      {chip.route ? (
                        <Link
                          to={chip.route}
                          dataTestId={chip.testId}
                          className={CHIP_LINK_CLASS_NAME}
                        >
                          {content}
                        </Link>
                      ) : (
                        <span className={CHIP_CLASS_NAME}>{content}</span>
                      )}
                      <InfoTooltip
                        label={chip.label}
                        text={chip.description}
                        iconClassName="h-3 w-3"
                      />
                    </span>
                  );
                })}
              </div>
            )}
          </div>
        </div>
      </div>
    );
  };

  const renderSummaryCards: () => ReactElement = (): ReactElement => {
    if (isInitialLoading) {
      return (
        <div className="mb-6">
          <StatTilesSkeleton
            kind="golden"
            count={5}
            gridClassName="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-5"
          />
        </div>
      );
    }

    if (statsError) {
      return (
        <div className="mb-6">
          <ErrorMessage message={statsError} />
        </div>
      );
    }

    const s: OverviewStats | null = stats;
    if (!s) {
      return <Fragment />;
    }

    return (
      <div className="mb-6 grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-5">
        <GoldenMetricTile
          title="Avg CPU"
          icon={IconProp.ChartBar}
          iconColor="blue"
          value={formatPercent(s.avgCpu)}
          sublabel="across containers"
          percent={s.avgCpu}
          description={CONTAINER_HOST_METRIC_DESCRIPTIONS.avgCpu}
        />
        <GoldenMetricTile
          title="Peak CPU"
          icon={IconProp.Activity}
          iconColor="amber"
          value={formatPercent(s.maxCpu)}
          sublabel="busiest container"
          percent={s.maxCpu}
          tone={
            s.maxCpu === null
              ? undefined
              : s.maxCpu > CONTAINER_CPU_WARNING_PERCENT
                ? "warning"
                : "positive"
          }
          description={CONTAINER_HOST_METRIC_DESCRIPTIONS.peakCpu}
        />
        {/*
         * Most containers run without a memory limit, and then the percent
         * is of the host's memory - so the sublabel names both.
         */}
        <GoldenMetricTile
          title="Avg Memory"
          icon={IconProp.SquareStack}
          iconColor="violet"
          value={formatPercent(s.avgMemory)}
          sublabel="of limit or host memory"
          percent={s.avgMemory}
          description={CONTAINER_HOST_METRIC_DESCRIPTIONS.avgMemory}
        />
        <GoldenMetricTile
          title="Peak Memory"
          icon={IconProp.Database}
          iconColor="emerald"
          value={formatPercent(s.maxMemory)}
          sublabel="hottest container"
          percent={s.maxMemory}
          tone={
            s.maxMemory === null
              ? undefined
              : s.maxMemory > CONTAINER_MEMORY_WARNING_PERCENT
                ? "warning"
                : "positive"
          }
          description={CONTAINER_HOST_METRIC_DESCRIPTIONS.peakMemory}
        />
        {/*
         * container.pids.count is the cgroup's task count, so threads are
         * counted along with processes (the PIDS column of podman stats).
         */}
        <GoldenMetricTile
          title="Processes"
          icon={IconProp.QueueList}
          iconColor="slate"
          value={formatInt(s.totalPids)}
          sublabel="incl. threads"
          description={CONTAINER_HOST_METRIC_DESCRIPTIONS.processes}
        />
      </div>
    );
  };

  const renderChartCard: (params: {
    title: string;
    icon: IconProp;
    iconColor: ChartCardColor;
    data: Array<SeriesPoint>;
    yAxis?: YAxis;
    showLegend?: boolean;
    curve?: ChartCurve;
    headerExtra?: ReactElement;
    // What the chart shows, in an (i) beside its title.
    description?: string | undefined;
    // Shaded stretches, such as when OneUptime was not monitoring.
    referenceRegions?: Array<ChartReferenceRegionProps>;
    // false breaks the line where it has no points.
    connectNulls?: boolean;
  }) => ReactElement = (params: {
    title: string;
    icon: IconProp;
    iconColor: ChartCardColor;
    data: Array<SeriesPoint>;
    yAxis?: YAxis;
    showLegend?: boolean;
    curve?: ChartCurve;
    headerExtra?: ReactElement;
    description?: string | undefined;
    referenceRegions?: Array<ChartReferenceRegionProps>;
    connectNulls?: boolean;
  }): ReactElement => {
    const colors: { bg: string; ring: string; text: string } =
      tileColorClasses[params.iconColor];

    /*
     * The title - and so its (i) - is drawn in both branches: the skeleton
     * while the first load is in flight, and the loaded card.
     */
    const renderTitle: () => ReactElement = (): ReactElement => {
      return (
        <div className="flex min-w-0">
          <WordsWithInfoTooltip
            className="min-w-0 text-xs font-medium text-gray-500 uppercase tracking-wider"
            text={translator.translateText(params.title) || params.title}
            label={params.title}
            description={params.description}
          />
        </div>
      );
    };

    if (!chartWindow) {
      return (
        <div className="rounded-xl border border-gray-200 bg-white p-4 shadow-sm">
          <div className="flex items-center justify-between mb-3">
            {renderTitle()}
            <div
              className={`flex h-7 w-7 items-center justify-center rounded-md ${colors.bg} ring-1 ring-inset ${colors.ring}`}
            >
              <Icon
                icon={params.icon}
                className={`h-3.5 w-3.5 ${colors.text}`}
              />
            </div>
          </div>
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

    /*
     * No zoom handlers of its own: the chart takes the page's zoom
     * (TimeRangeZoomScope below), so a drag retimes every card, tile and
     * list on the page and a double-click puts the range back.
     */
    return (
      <div className="flex flex-col rounded-xl border border-gray-200 bg-white p-4 shadow-sm">
        <div className="flex items-center justify-between mb-3">
          <div className="flex items-center gap-2">
            {renderTitle()}
            {params.headerExtra ?? null}
          </div>
          <div
            className={`flex h-7 w-7 items-center justify-center rounded-md ${colors.bg} ring-1 ring-inset ${colors.ring}`}
          >
            <Icon icon={params.icon} className={`h-3.5 w-3.5 ${colors.text}`} />
          </div>
        </div>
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
            curve={params.curve ?? ChartCurve.MONOTONE}
            sync={true}
            syncid={`podman-overview-${modelId.toString()}`}
            heightInPx={180}
            showLegend={params.showLegend ?? false}
            referenceRegions={params.referenceRegions}
            connectNulls={params.connectNulls}
          />
        </div>
      </div>
    );
  };

  const renderCharts: () => ReactElement = (): ReactElement => {
    if (statsError) {
      return <Fragment />;
    }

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

    const availabilityYAxis: YAxis = {
      legend: "",
      options: {
        type: YAxisType.Number,
        min: 0,
        max: 100,
        precision: YAxisPrecision.NoDecimals,
        formatter: (value: number): string => {
          if (value >= 100) {
            return translator.translateText("Up") || "Up";
          }
          if (value <= 0) {
            return translator.translateText("Down") || "Down";
          }
          return formatReaderFigure(Math.round(value), {
            decimals: 0,
            isPercent: true,
          });
        },
      },
    };

    // Time OneUptime itself was not receiving, shaded as Not monitored.
    const notMonitoredRegions: Array<ChartReferenceRegionProps> =
      getNotMonitoredRegions({
        gaps: receivingGaps,
        translator,
      });

    const availabilityBadge: ReactElement =
      availabilityPct === null ? (
        <Fragment />
      ) : (
        <Pill
          text={translator.translateTemplate("{{percent}}% uptime", {
            percent: availabilityPct.toFixed(availabilityPct >= 99.95 ? 1 : 2),
          })}
          isUserContent={true}
          tone={
            availabilityPct >= 99
              ? PillTone.Success
              : availabilityPct >= 90
                ? PillTone.Warning
                : PillTone.Danger
          }
        />
      );

    /*
     * Each section names the drag-to-zoom gesture on the right of its
     * heading, while the pointer is over the section (its `group`). Not in
     * the cards' own headers: four resource cards share a row, and a hint
     * there - invisible, yet still taking its width - pushed their titles
     * onto two lines. Below lg the hint would wrap the subtitles when it
     * grows to name the double-click, and tablets rarely hover anyway.
     */
    return (
      <Fragment>
        <div className="group/zoomhint mb-6">
          <div className="mb-3 flex items-center justify-between gap-4">
            <div>
              <h2 className="text-sm font-semibold text-gray-900">
                {translator.translateText("Availability")}
              </h2>
              <p className="text-xs text-gray-500">
                {translator.translateText(
                  "Whether this host's agent was sending metrics, over the selected time range",
                )}
              </p>
            </div>
            <TimeRangeZoomHint revealOnHover={true} className="max-lg:hidden" />
          </div>
          {renderChartCard({
            title: "Availability",
            icon: IconProp.Heartbeat,
            iconColor: "emerald",
            data: availabilitySeries,
            yAxis: availabilityYAxis,
            curve: ChartCurve.STEP,
            headerExtra: availabilityBadge,
            referenceRegions: notMonitoredRegions,
            connectNulls: false,
            description: CONTAINER_HOST_METRIC_DESCRIPTIONS.availabilityChart,
          })}
        </div>
        <div className="group/zoomhint mb-6">
          <div className="mb-3 flex items-center justify-between gap-4">
            <div>
              <h2 className="text-sm font-semibold text-gray-900">
                {translator.translateText("Container resource usage")}
              </h2>
              <p className="text-xs text-gray-500">
                {translator.translateText(
                  "Aggregated across containers over the selected time range",
                )}
              </p>
            </div>
            <TimeRangeZoomHint revealOnHover={true} className="max-lg:hidden" />
          </div>
          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-4">
            {renderChartCard({
              title: "Avg CPU",
              icon: IconProp.ChartBar,
              iconColor: "blue",
              data: cpuAvgSeries,
              description: CONTAINER_HOST_METRIC_DESCRIPTIONS.avgCpuChart,
            })}
            {renderChartCard({
              title: "Peak CPU",
              icon: IconProp.Activity,
              iconColor: "amber",
              data: cpuMaxSeries,
              description: CONTAINER_HOST_METRIC_DESCRIPTIONS.peakCpuChart,
            })}
            {renderChartCard({
              title: "Avg Memory",
              icon: IconProp.SquareStack,
              iconColor: "violet",
              data: memoryAvgSeries,
              description: CONTAINER_HOST_METRIC_DESCRIPTIONS.avgMemoryChart,
            })}
            {renderChartCard({
              title: "Peak Memory",
              icon: IconProp.Database,
              iconColor: "emerald",
              data: memoryMaxSeries,
              description: CONTAINER_HOST_METRIC_DESCRIPTIONS.peakMemoryChart,
            })}
          </div>
        </div>
        <div className="group/zoomhint mb-6">
          <div className="mb-3 flex items-center justify-between gap-4">
            <div>
              <h2 className="text-sm font-semibold text-gray-900">
                {translator.translateText("Network")}
              </h2>
              <p className="text-xs text-gray-500">
                {translator.translateText(
                  "Aggregate receive / transmit rate across all containers",
                )}
              </p>
            </div>
            <TimeRangeZoomHint revealOnHover={true} className="max-lg:hidden" />
          </div>
          {renderChartCard({
            title: "Network",
            icon: IconProp.Wifi,
            iconColor: "sky",
            data: networkSeries,
            yAxis: networkYAxis,
            showLegend: networkSeries.length > 1,
            description: CONTAINER_HOST_METRIC_DESCRIPTIONS.networkChart,
          })}
        </div>
      </Fragment>
    );
  };

  const renderTopContainers: () => ReactElement = (): ReactElement => {
    if (
      !stats ||
      (stats.topByCpu.length === 0 && stats.topByMemory.length === 0)
    ) {
      return <Fragment />;
    }

    const renderList: (
      title: string,
      rows: Array<TopContainerRow>,
      metric: "cpu" | "memory",
      description: string,
    ) => ReactElement = (
      title: string,
      rows: Array<TopContainerRow>,
      metric: "cpu" | "memory",
      description: string,
    ): ReactElement => {
      return (
        <Card
          title={
            <WordsWithInfoTooltip
              text={translator.translateText(title) || title}
              label={title}
              description={description}
            />
          }
          description={
            metric === "cpu"
              ? translator.translatePlural(
                  {
                    one: "Top {{count}} container by CPU usage (last 5 minutes).",
                    other:
                      "Top {{count}} containers by CPU usage (last 5 minutes).",
                  },
                  rows.length,
                )
              : translator.translatePlural(
                  {
                    one: "Top {{count}} container by memory usage (last 5 minutes).",
                    other:
                      "Top {{count}} containers by memory usage (last 5 minutes).",
                  },
                  rows.length,
                )
          }
        >
          <div className="divide-y divide-gray-200">
            {rows.length === 0 ? (
              <div className="py-4 text-sm text-gray-500">
                {translator.translateText("No data available yet.")}
              </div>
            ) : (
              rows.map((row: TopContainerRow) => {
                const value: number =
                  metric === "cpu" ? row.cpuPercent : row.memoryPercent;
                const detailRoute: Route = RouteUtil.populateRouteParams(
                  RouteMap[PageMap.PODMAN_HOST_VIEW_CONTAINER_DETAIL] as Route,
                  { modelId: modelId, subModelId: row.name },
                );
                return (
                  <div
                    key={`${metric}-${row.name}`}
                    className="flex items-center justify-between py-3"
                  >
                    <div className="min-w-0 flex-1 pr-4">
                      <Link
                        to={detailRoute}
                        className="text-sm font-medium text-indigo-600 hover:text-indigo-900 truncate block"
                      >
                        {row.name}
                      </Link>
                    </div>
                    <div className="text-sm font-semibold text-gray-900">
                      {getValueOrQuietDash(formatPercent(value))}
                    </div>
                  </div>
                );
              })
            )}
          </div>
        </Card>
      );
    };

    return (
      <CardGrid
        columns={2}
        cardWidth="narrow"
        className="!mb-6"
        dataTestId="container-host-top-consumers"
      >
        {renderList(
          translationKey("Top CPU Consumers"),
          stats.topByCpu,
          "cpu",
          CONTAINER_HOST_METRIC_DESCRIPTIONS.topCpuConsumers,
        )}
        {renderList(
          translationKey("Top Memory Consumers"),
          stats.topByMemory,
          "memory",
          CONTAINER_HOST_METRIC_DESCRIPTIONS.topMemoryConsumers,
        )}
      </CardGrid>
    );
  };

  /*
   * Drag-to-zoom (issue #4105): a drag on any chart sets the page's range
   * to the window dragged out, so every chart, tile, consumer list and the
   * uptime badge refetch for it; a double-click on any chart, or Reset
   * zoom beside the hero's picker, puts back the range from before the
   * first zoom. Picking a range in the picker simply ends the zoom.
   */
  return (
    <TimeRangeZoomScope timeRange={timeRange} onTimeRangeChange={setTimeRange}>
      {renderHero()}

      {/* How to connect it, while it is not connected */}
      {host ? (
        <ResourceConnectionGuideCard
          status={host.otelCollectorStatus as string | undefined}
          lastSeenAt={host.lastSeenAt}
          guide={getPodmanHostConnectionGuide(
            (host.hostIdentifier as string | undefined) ||
              (host.name as string | undefined) ||
              "",
          )}
          documentationRoute={RouteUtil.populateRouteParams(
            RouteMap[PageMap.PODMAN_HOST_VIEW_DOCUMENTATION] as Route,
            { modelId: modelId },
          )}
        />
      ) : (
        <></>
      )}
      {/*
       * What needs someone, most urgent first, while the agent reports: a
       * disconnected host's last readings are no longer the truth, and the
       * hero says Health Unknown instead. A read that fails says so in the
       * card's frame, with Refresh.
       */}
      {readingsState.error ? (
        <NeedsAttentionCard
          testId="container-host-needs-attention"
          items={[]}
          error={readingsState.error}
          onRetry={readingsState.refresh}
        />
      ) : isHostConnected ? (
        <NeedsAttentionCard
          testId="container-host-needs-attention"
          items={attentionItems}
          // Every row is a container: a Container chip on each would say nothing.
          showKind={false}
        />
      ) : (
        <></>
      )}
      {renderSummaryCards()}
      <ResourceActivityCards
        modelId={modelId}
        resourceQueryKey="podmanHosts"
        refreshToken={lastRefreshedAt ? lastRefreshedAt.getTime() : undefined}
        incidentsRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.PODMAN_HOST_VIEW_INCIDENTS] as Route,
          { modelId: modelId },
        )}
        alertsRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.PODMAN_HOST_VIEW_ALERTS] as Route,
          { modelId: modelId },
        )}
        scheduledMaintenanceRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.PODMAN_HOST_VIEW_SCHEDULED_MAINTENANCE] as Route,
          { modelId: modelId },
        )}
      />
      {/*
       * What Security Events found about it this week, for whoever
       * may read it (Components/SecurityConnections).
       */}
      <Suspense fallback={<></>}>
        <ResourceSecurityCard
          kind={SecurityConnectionKind.PodmanHost}
          modelId={modelId}
          refreshToken={lastRefreshedAt ? lastRefreshedAt.getTime() : undefined}
        />
      </Suspense>
      {renderCharts()}
      {renderTopContainers()}
      {/*
       * What the host reported about itself, and only that
       * (ResourceRecordDetailsCard): its name, description and when it was
       * last seen are the hero's, its labels the header's (a phone's own
       * card under this one). Edited on its Settings page, in the card of
       * the same title.
       */}
      <ResourceRecordDetailsCard<PodmanHost>
        modelType={PodmanHost}
        modelId={modelId}
        id="podman-host-details"
        title="Podman Host Details"
        refresher={detailsRefresher}
        settingsRoute={RouteUtil.populateRouteParams(
          RouteMap[PageMap.PODMAN_HOST_VIEW_SETTINGS] as Route,
          { modelId: modelId },
        )}
        facts={[
          {
            field: {
              hostIdentifier: true,
            },
            title: "Host Name (host.name)",
            fieldType: FieldType.Text,
          },
          {
            field: {
              osType: true,
            },
            title: "OS Type",
            fieldType: FieldType.Element,
            getElement: (item: PodmanHost): ReactElement => {
              return (
                <span className="inline-flex items-center px-2 py-0.5 rounded-md bg-slate-50 text-slate-700 text-sm font-medium ring-1 ring-inset ring-slate-200 capitalize">
                  {String(item.osType)}
                </span>
              );
            },
          },
          {
            field: {
              osVersion: true,
            },
            title: "OS Version",
            fieldType: FieldType.Element,
            getElement: (item: PodmanHost): ReactElement => {
              return <OsVersionDisplay text={String(item.osVersion)} />;
            },
          },
          {
            field: {
              agentVersion: true,
            },
            title: "Agent Version",
            fieldType: FieldType.Element,
            /*
             * A sign beside an outdated version opens how to upgrade the
             * agent; the podman run command is in the host's setup guide.
             */
            getElement: (item: PodmanHost): ReactElement => {
              return (
                <AgentVersion
                  kind={AgentKind.PodmanAgent}
                  version={item.agentVersion}
                  setupGuideRoute={RouteUtil.populateRouteParams(
                    RouteMap[PageMap.PODMAN_HOST_VIEW_DOCUMENTATION] as Route,
                    { modelId: modelId },
                  )}
                />
              );
            },
          },
        ]}
      />

      {/*
       * Last on the page: the Podman AI agent's connection, whether AI may
       * investigate, and how fixes run, linking to AI → AI agent.
       */}
      <ResourceAiAgentStatusSummaryCard
        descriptor={getResourceAiAgentDescriptor(AiResourceType.PodmanHost)}
        resourceId={modelId}
        refreshToken={lastRefreshedAt ? lastRefreshedAt.getTime() : undefined}
      />
    </TimeRangeZoomScope>
  );
};

export default PodmanHostOverview;
