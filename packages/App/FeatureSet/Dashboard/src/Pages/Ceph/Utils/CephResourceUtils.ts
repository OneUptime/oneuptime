import CephResourceModel from "Common/Models/DatabaseModels/CephResource";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import { formatReaderFigure } from "Common/Types/DateLanguage";
import {
  getGlobalTranslator,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { formatCompactDuration } from "../../../Utils/Milliseconds";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import AggregatedModel from "Common/Types/BaseDatabase/AggregatedModel";
import { CEPH_READINGS_STALE_MS } from "./CephHealth";
import {
  GrowthForecast,
  GrowthSample,
  getLinearGrowthForecast,
} from "Common/Types/Capacity/GrowthForecast";

/*
 * Shared helpers for the Ceph list/detail pages. The pages read the
 * CephResource Postgres inventory table (populated by the OTel metrics
 * ingest path) instead of groupBy-ing over ClickHouse metric data —
 * same architecture as the Kubernetes pages
 * (Pages/Kubernetes/Utils/KubernetesResourceUtils.ts).
 */

/*
 * Latest metric values older than this are treated as "no data" by the
 * list views so bars don't lie about a resource that's fallen off the
 * metric stream. Matches the cleanup worker's stale-resource cutoff
 * (CEPH_INVENTORY_STALE_MINUTES default); the rules read it
 * (CephHealth: getCephOsdReadings, getCephPoolReadings).
 */
export const METRIC_STALE_MS: number = CEPH_READINGS_STALE_MS;

/*
 * Whether Ceph places data on an OSD, in Ceph's own words: an OSD is "in"
 * the cluster, or "out" of it (ceph osd out). Keys of their own, apart from
 * the bare "In" and "Out" a network chart's legend uses for incoming and
 * outgoing traffic: the OSD badge, the OSD list's In / Out column and the
 * topology's status used to borrow those, and read "Eingehend" (incoming)
 * in German and "受信" (received) in Japanese.
 */
export const OSD_IN_CLUSTER: string = translationKey("In cluster");
export const OSD_OUT_OF_CLUSTER: string = translationKey("Out of cluster");

// The OSD's placement, as its badge, its list and its topology card say it.
export function getOsdPlacementText(isIn: boolean | undefined): string {
  return isIn ? OSD_IN_CLUSTER : OSD_OUT_OF_CLUSTER;
}

export type CephResourceKind = "Osd" | "Pool" | "Mon" | "Mgr" | "Mds" | "Rgw";

/*
 * A daemon's version as Ceph's metadata writes it: "ceph version 18.2.4
 * (e7ad5345525c7aa95470c26863873b581076945d) reef (stable)". The build's
 * hash is noise beside a release number, and on a phone the whole string
 * ran past the hero's edge.
 */
const CEPH_VERSION_PATTERN: RegExp =
  /^ceph version (\S+)(?: \([0-9a-f]+\))?(?: ([a-z]+))?/i;

// "18.2.4 (reef)" from Ceph's full version string; any other text as it is.
export function getCephShortVersion(version: string): string {
  const trimmed: string = version.trim();
  const match: RegExpExecArray | null = CEPH_VERSION_PATTERN.exec(trimmed);
  if (!match) {
    return trimmed;
  }
  return match[2] ? `${match[1]} (${match[2]})` : (match[1] as string);
}

/*
 * A size, a share and a count as the Ceph pages write them, in the reader's
 * digits, decimal sign and percent sign ("1,5 TiB", "۸۵٫۴٪"; #9646) with
 * the decimals toFixed wrote, so English reads exactly as it always has.
 */
export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes)) {
    return EMPTY_VALUE_MARK;
  }
  if (bytes < 1024) {
    return `${formatReaderFigure(Math.round(bytes), { decimals: 0 })}\u00A0B`;
  }
  const units: Array<string> = ["KiB", "MiB", "GiB", "TiB", "PiB"];
  let value: number = bytes / 1024;
  let idx: number = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx++;
  }
  return `${formatReaderFigure(value, {
    decimals: value >= 100 ? 0 : 1,
  })}\u00A0${units[idx]}`;
}

export function formatPercent(value: number | null | undefined): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }
  return formatReaderFigure(value, { decimals: 1, isPercent: true });
}

export function formatCount(value: number | null | undefined): string {
  if (value === null || value === undefined || !Number.isFinite(value)) {
    return EMPTY_VALUE_MARK;
  }
  if (value >= 1_000_000) {
    return `${formatReaderFigure(value / 1_000_000, { decimals: 1 })}M`;
  }
  if (value >= 1_000) {
    return `${formatReaderFigure(value / 1_000, { decimals: 1 })}K`;
  }
  return formatReaderFigure(Math.round(value), { decimals: 0 });
}

/*
 * How long ago something started: "12s", "5m", "3h", "2d", "4mo" in
 * English, the reader's short units and digits in their language ("5
 * Min.", "۴ ماه"; #8455).
 */
export function formatAge(
  date: Date | undefined | null,
  translator: Translator = getGlobalTranslator(),
): string {
  if (!date) {
    return "N/A";
  }
  const diffSec: number = Math.floor(
    (Date.now() - new Date(date).getTime()) / 1000,
  );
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
  return formatCompactDuration(translator, {
    months: Math.floor(diffDays / 30),
  });
}

/*
 * Numeric sort key for OSD daemon names so `osd.10` lands after
 * `osd.9`, with a lexicographic fallback for unexpected names.
 */
export function compareDaemonNames(a: string, b: string): number {
  const aNum: number = Number(a.split(".").pop());
  const bNum: number = Number(b.split(".").pop());
  if (Number.isFinite(aNum) && Number.isFinite(bNum)) {
    return aNum - bNum;
  }
  return a.localeCompare(b);
}

/**
 * Fetch CephResource inventory rows of the given kinds for a cluster —
 * the authoritative "what exists right now" source, kept in lockstep
 * with the sidebar badge counts (single-source rule).
 */
export async function fetchCephResources(options: {
  cephClusterId: ObjectID;
  kinds: Array<CephResourceKind>;
}): Promise<Array<CephResourceModel>> {
  const rows: Array<CephResourceModel> = [];
  for (const kind of options.kinds) {
    const result: ListResult<CephResourceModel> =
      await ModelAPI.getList<CephResourceModel>({
        modelType: CephResourceModel,
        query: {
          cephClusterId: options.cephClusterId,
          kind: kind,
        },
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        select: {
          kind: true,
          externalId: true,
          name: true,
          hostname: true,
          daemonVersion: true,
          deviceClass: true,
          isUp: true,
          isIn: true,
          inQuorum: true,
          statBytes: true,
          statBytesUsed: true,
          applyLatencyMs: true,
          commitLatencyMs: true,
          pgCount: true,
          storedBytes: true,
          maxAvailBytes: true,
          objects: true,
          metricsUpdatedAt: true,
          lastSeenAt: true,
          createdAt: true,
        },
        sort: {
          externalId: SortOrder.Ascending,
        },
      });
    rows.push(...result.data);
  }
  return rows;
}

/**
 * Per-series average rate (per second) for cumulative counters, keyed
 * by a datapoint attribute (e.g. `pool_id`). Counter resets are
 * clamped to 0. Used for the Pools list IOPS columns — the inventory
 * table deliberately stores raw counters (readOpsCounter /
 * writeOpsCounter), so rates always come from ClickHouse rate math.
 */
export function computeRatePerSeriesKey(
  result: AggregatedResult,
  keyAttribute: string,
): Map<string, number> {
  type Sample = { t: number; v: number };
  const perKey: Map<string, Array<Sample>> = new Map();

  for (const p of (result.data || []) as Array<AggregatedModel>) {
    const attrs: Record<string, unknown> =
      (p["attributes"] as Record<string, unknown>) || {};
    const key: string = String(attrs[keyAttribute] ?? "");
    if (!key) {
      continue;
    }
    const raw: unknown =
      p["timestamp"] !== undefined ? p["timestamp"] : p["time"];
    const t: number =
      raw instanceof Date ? raw.getTime() : new Date(raw as string).getTime();
    const v: number = Number(p["value"]);
    if (!Number.isFinite(t) || !Number.isFinite(v)) {
      continue;
    }
    let arr: Array<Sample> | undefined = perKey.get(key);
    if (!arr) {
      arr = [];
      perKey.set(key, arr);
    }
    arr.push({ t, v });
  }

  const rates: Map<string, number> = new Map();
  for (const [key, arr] of perKey.entries()) {
    arr.sort((a: Sample, b: Sample): number => {
      return a.t - b.t;
    });
    let deltaSum: number = 0;
    let dtSumSec: number = 0;
    for (let i: number = 1; i < arr.length; i++) {
      const dtSec: number = (arr[i]!.t - arr[i - 1]!.t) / 1000;
      if (dtSec <= 0) {
        continue;
      }
      deltaSum += Math.max(0, arr[i]!.v - arr[i - 1]!.v);
      dtSumSec += dtSec;
    }
    if (dtSumSec > 0) {
      rates.set(key, deltaSum / dtSumSec);
    }
  }
  return rates;
}

export function formatLastSeen(date: Date | undefined | null): string {
  if (!date) {
    return "never";
  }
  return OneUptimeDate.fromNow(new Date(date));
}

export type GrowthFitSample = { t: number; v: number };

export interface GrowthProjection {
  /*
   * Days until the fitted series crosses targetValue: 0 = already at or
   * above the target, Infinity = not growing, null = not enough samples
   * for a fit.
   */
  daysToTarget: number | null;
  /*
   * Wall-clock span covered by the samples — callers use this to be
   * honest when the projection rests on very little history.
   */
  sampleSpanMs: number;
}

/**
 * Least-squares linear fit of a byte series over time → "target crossed
 * in ~N days" (v2 WI-8 cluster-capacity projection, reused per-pool by
 * V3 WI-29). Pure client math — no server-side forecasting. The fit is
 * the one OneUptime forecasts everything that fills by
 * (Common/Types/Capacity/GrowthForecast), never cut off here: the pages
 * cut it off themselves.
 */
export function linearGrowthDaysToTarget(
  samples: Array<GrowthFitSample>,
  targetValue: number,
): GrowthProjection {
  if (samples.length < 3) {
    return { daysToTarget: null, sampleSpanMs: 0 };
  }

  const sorted: Array<GrowthFitSample> = [...samples].sort(
    (a: GrowthFitSample, b: GrowthFitSample): number => {
      return a.t - b.t;
    },
  );
  const sampleSpanMs: number = sorted[sorted.length - 1]!.t - sorted[0]!.t;
  const latestValue: number = sorted[sorted.length - 1]!.v;

  if (latestValue >= targetValue) {
    return { daysToTarget: 0, sampleSpanMs: sampleSpanMs };
  }

  const forecast: GrowthForecast = getLinearGrowthForecast({
    samples: sorted.map((s: GrowthFitSample): GrowthSample => {
      return { time: s.t, value: s.v };
    }),
    capacity: targetValue,
    maximumDays: Number.POSITIVE_INFINITY,
  });

  if (forecast.state === "days") {
    return { daysToTarget: forecast.days, sampleSpanMs: sampleSpanMs };
  }

  if (forecast.state === "full") {
    return { daysToTarget: 0, sampleSpanMs: sampleSpanMs };
  }

  return {
    daysToTarget:
      forecast.state === "not-growing" ? Number.POSITIVE_INFINITY : null,
    sampleSpanMs: sampleSpanMs,
  };
}

export default {
  METRIC_STALE_MS,
  formatBytes,
  formatPercent,
  formatCount,
  formatAge,
  compareDaemonNames,
  fetchCephResources,
  computeRatePerSeriesKey,
  formatLastSeen,
  linearGrowthDaysToTarget,
};
