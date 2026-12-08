import { DAY_IN_MS } from "./GrowthForecast";
import {
  CLICKHOUSE_VOLUME_SETTING,
  COMPOSE_START_COMMAND,
  ComposeInstallFacts,
  STOCK_COMPOSE_INSTALL,
  getComposeLines,
  getHelmUpgradeCommand,
  getVolumeSizeFor,
  hasHelmPlaceholder,
  readQuantityBytes,
} from "./CapacityPlanChange";
import {
  SCALE_PROFILE_NAMES,
  ScaleProfile,
  ScaleProfileName,
  TELEMETRY_STORAGE,
  getNextScaleProfile,
  getScaleProfile,
  getScaleProfileForTelemetry,
  getScaleProfileRank,
  readScaleProfileName,
} from "./ScaleProfiles";
import {
  INSTALLATION_HEALTH_BEHIND_BY,
  INSTALLATION_HEALTH_PROBES,
  InstallationHealthPluralWords,
} from "../InstallationHealth/InstallationHealth";
import { readServerInstallKind } from "../InstallationHealth/InstallKindWords";
import InstanceCapacityUtil, {
  INSTANCE_CAPACITY_TITLES,
  InstanceCapacityCheck,
  InstanceCapacityClickhouseDiskReading,
  InstanceCapacityResult,
  InstanceCapacityState,
} from "../InstanceCapacity/InstanceCapacity";
import { InstanceCapacityForecastBasis } from "../InstanceCapacity/InstanceCapacityForecast";
import { JSONObject } from "../JSON";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { translationKey, Translator } from "../Translator";

/*
 * ONEUPTIME HEALTH > CAPACITY > PLAN: WHICH SCALE PROFILE FITS WHAT THIS
 * SERVER MEASURED, AND THE CHANGE THAT GETS IT THERE (#12915).
 *
 * Capacity's Limits say which limit is close now, each with its own
 * setting; none said which profile fits, and the telemetry a day, which the
 * sizing pages' starting tiers are given in, was not among them. So
 * operators guessed. The plan reads what every edition already measures:
 *
 *   - the telemetry of the last 30 complete UTC days, all projects together
 *     (TelemetryUsage), with how long each project's resources keep it;
 *   - what ClickHouse's disk settles at, from its partitions
 *     (ClickhouseGrowth, #12799), or by the sizing pages' formula until they
 *     hold three days;
 *   - the capacity checks' results, and how many monitors and probes there are;
 *   - how the server was installed, and the profile it runs: the Helm chart
 *     tells its app (templates/_capacity-plan.tpl), and Docker Compose
 *     tells its app the files and profiles npm start gave it and whether
 *     the scale overlay is among them (docker-compose.base.yml).
 *
 * And it says how each resource fits what runs now - OK, tight or over -
 * the profile to move to, by the starting tiers (ScaleProfiles), and the
 * change ready to copy (CapacityPlanChange): a helm upgrade, or config.env
 * lines and npm start.
 *
 * ClickHouse's volume is to hold half again what its disk settles at: a
 * disk that holds less is tight, and one that holds less than the sizing
 * pages' own headroom (1.3 times) over - too small - and the plan prints
 * the size that holds half again as much.
 *
 * A part the server could not read is Unknown, never OK: a plan that
 * cannot read the telemetry says so, and names no profile.
 *
 * Pure, with no Node or browser APIs: the server works the plan out
 * (CapacityPlanReader), the page words it in the reader's language.
 */

// The days of telemetry the plan reads: complete UTC days, today left out.
export const CAPACITY_PLAN_WINDOW_DAYS: number = 30;

// ClickHouse's volume holds half again what its disk settles at.
export const CAPACITY_PLAN_DISK_ROOM: number = 1.5;

/*
 * Telemetry is tight from four fifths of what the profile is the starting
 * tier for, or once its busiest day was past it.
 */
export const CAPACITY_PLAN_TELEMETRY_TIGHT_SHARE: number = 0.8;

export enum CapacityPlanFit {
  Ok = "ok",
  Tight = "tight",
  Over = "over",
  Unknown = "unknown",
}

/*
 * What a fit's row is of: the telemetry a day, or a capacity check -
 * ClickHouse's disk among them, which the plan reads by what it settles at.
 */
export type CapacityPlanResource = "telemetry" | InstanceCapacityCheck;

export const CAPACITY_PLAN_TELEMETRY: CapacityPlanResource = "telemetry";

// What ClickHouse's disk settling was worked out from.
export enum CapacityPlanSteadyStateBasis {
  // What a day takes on the disk and how long it stays, from its partitions.
  Partitions = "partitions",
  // The sizing pages' formula, from the telemetry counted and its retention.
  Formula = "formula",
}

// Why the plan names the profile it names.
export enum CapacityPlanReason {
  // The telemetry a day is past what the profile running is the starting tier for.
  Telemetry = "telemetry",
  // A capacity check is near or past its limit.
  Limits = "limits",
  // The Helm chart runs no profile: its stock defaults, not sized for production.
  StockDefaults = "stock-defaults",
  // The profile running fits.
  Fits = "fits",
  // Which profile runs could not be told: the one that fits is named.
  CurrentUnknown = "current-unknown",
  // The telemetry could not be read, so no profile is named.
  Unknown = "unknown",
}

export enum CapacityPlanChangeKind {
  // A helm upgrade, ready to copy.
  HelmUpgrade = "helm-upgrade",
  // config.env lines, then npm start.
  ConfigEnv = "config-env",
  // Grow the disk ClickHouse keeps its data on: Docker Compose's, or an external ClickHouse's.
  GrowDisk = "grow-disk",
  // The profile needs Kubernetes: Docker Compose goes up to medium.
  KubernetesOnly = "kubernetes-only",
  // The Docker Compose quickstart runs one size.
  Quickstart = "quickstart",
}

// What the Helm chart told its app (templates/_capacity-plan.tpl).
export interface CapacityPlanHelmInstall {
  // The scale value as set: "" for none, auto, or a profile.
  scale: string;
  // The profile it runs: the one set, or the one auto chose; null for none.
  profile: ScaleProfileName | null;
  release: string | null;
  namespace: string | null;
  chartVersion: string | null;
  // The value that sizes ClickHouse's volume, and its size; null where the chart runs no ClickHouse.
  clickhouseVolumeSetting: string | null;
  clickhouseVolumeSize: string | null;
  clickhouseShards: number;
}

export interface CapacityPlanInstall {
  kind: ServerInstallKind;
  // On Kubernetes, what the chart told it; null when it told nothing.
  helm: CapacityPlanHelmInstall | null;
  // On Docker Compose, how npm start ran it.
  compose: ComposeInstallFacts | null;
}

// The telemetry the server counted, as the reader hands it over.
export interface CapacityPlanTelemetryFacts {
  // The UTC days read (YYYY-MM-DD), first and last, and how many.
  startDay: string;
  endDay: string;
  days: number;
  // Each day's GB before compression, all projects together; a day with none may be left out.
  dailyGb: Array<{ day: string; gb: number }>;
  /*
   * The GB each project's resource sent of each signal, times the days it
   * is kept plus one, added up: what stays on disk, in GB days.
   */
  gbDaysOnDisk: number;
}

export interface CapacityPlanFacts {
  now: Date;
  // Null when the usage counts could not be read.
  telemetry: CapacityPlanTelemetryFacts | null;
  // ClickHouse's disks with their forecasts; null when they could not be read.
  clickhouseDisks: Array<InstanceCapacityClickhouseDiskReading> | null;
  // The capacity checks' results.
  limits: Array<InstanceCapacityResult>;
  // Monitors with active monitoring on; null when they could not be counted.
  monitors: number | null;
  probes: { total: number; connected: number } | null;
  install: CapacityPlanInstall;
}

export interface CapacityPlanTelemetry {
  startDay: string;
  endDay: string;
  days: number;
  totalGb: number;
  perDayGb: number;
  busiestDayGb: number;
  // Each GB's days kept, on average; null when nothing was counted.
  retentionDays: number | null;
}

export interface CapacityPlanMeasured {
  telemetry: CapacityPlanTelemetry | null;
  monitors: number | null;
  probes: { total: number; connected: number } | null;
}

// ClickHouse's disk: what it settles at, what it holds, and the size to set.
export interface CapacityPlanDisk {
  // What the fullest disk settles at, in bytes, and what that was worked out from.
  steadyStateBytes: number;
  basis: CapacityPlanSteadyStateBasis;
  // That disk's size; else the volume the chart sets; null when neither is known.
  totalBytes: number | null;
  // Half again the steady state.
  neededBytes: number;
  // The size to set the volume to, where it should grow; null when it holds what it needs.
  setTo: string | null;
}

export interface CapacityPlanFitRow {
  resource: CapacityPlanResource;
  fit: CapacityPlanFit;
  // A capacity check's result: what was measured.
  limit?: InstanceCapacityResult | undefined;
}

export interface CapacityPlanChange {
  kind: CapacityPlanChangeKind;
  // The command or the config.env lines; null for a change made by hand.
  code: string | null;
  // The command to run after the lines (npm start).
  then?: string | undefined;
  // Grow-disk: the size the disk is to hold, and whether it is a ClickHouse the Helm chart does not run.
  size?: string | undefined;
  isExternalClickhouse?: boolean | undefined;
  // Where the server could not tell how it was installed: the change for each install.
  isForEitherInstall?: boolean | undefined;
}

export interface CapacityPlan {
  checkedAt: string;
  install: CapacityPlanInstall;
  // The profile the server runs: null for none, or when the chart did not say.
  current: ScaleProfileName | null;
  isCurrentKnown: boolean;
  /*
   * The profile the telemetry row measures against: the one that runs,
   * small for none, and the one that fits when which runs is not known.
   */
  telemetryProfile: ScaleProfileName;
  measured: CapacityPlanMeasured;
  disk: CapacityPlanDisk | null;
  fits: Array<CapacityPlanFitRow>;
  // The profile that fits; null when it cannot be told.
  recommended: ScaleProfileName | null;
  reason: CapacityPlanReason;
  // The telemetry a day is past the largest profile's tier.
  isPastLargest: boolean;
  changes: Array<CapacityPlanChange>;
}

// A fit's name, as the plan's rows chip it.
export const CAPACITY_PLAN_FIT_NAMES: Readonly<
  Record<CapacityPlanFit, string>
> = {
  [CapacityPlanFit.Ok]: translationKey("OK"),
  [CapacityPlanFit.Tight]: translationKey("Tight"),
  [CapacityPlanFit.Over]: translationKey("Over"),
  [CapacityPlanFit.Unknown]: translationKey("Unknown"),
};

// The telemetry row's name: the capacity checks keep theirs.
export const CAPACITY_PLAN_TITLES: Readonly<{ telemetry: string }> = {
  telemetry: translationKey("Telemetry"),
};

export const CAPACITY_PLAN_MONITORS: InstallationHealthPluralWords = {
  one: translationKey("{{count}} monitor"),
  other: translationKey("{{count}} monitors"),
};

// What was measured, and over which days.
export const CAPACITY_PLAN_MEASURED: {
  telemetry: string;
  telemetryNone: string;
  telemetryUnknown: string;
  retention: string;
  steadyPartitions: string;
  steadyFormula: string;
  steadyUnknown: string;
  monitorsAndProbes: string;
  helmProfile: string;
  helmAuto: string;
  helmNone: string;
  helmUnknown: string;
  composeSmall: string;
  composeMedium: string;
  quickstart: string;
  unknownInstall: string;
} = {
  telemetry: translationKey(
    "Telemetry: {{perDay}} a day on average over the {{days}} from {{from}} to {{to}}, and {{busiest}} on the busiest day.",
  ),
  telemetryNone: translationKey(
    "Telemetry: none was counted over the {{days}} from {{from}} to {{to}}.",
  ),
  telemetryUnknown: translationKey(
    "Telemetry: the daily usage counts could not be read.",
  ),
  retention: translationKey(
    "It is kept for {{days}} on average, each project's by its own retention.",
  ),
  steadyPartitions: translationKey(
    "ClickHouse's fullest disk settles at {{steady}}, from what a day of telemetry takes on it and how long a day stays.",
  ),
  steadyFormula: translationKey(
    "ClickHouse's disk settles at about {{steady}} by the sizing formula: the telemetry a day ÷ 3, times the days it is kept plus one. Its own partitions say once they hold three days.",
  ),
  steadyUnknown: translationKey(
    "What ClickHouse's disk settles at could not be told.",
  ),
  monitorsAndProbes: translationKey(
    "{{monitors}} with active monitoring, and {{probes}}, {{connected}} of them connected.",
  ),
  helmProfile: translationKey(
    "Installed with the Helm chart, at scale: {{profile}}.",
  ),
  helmAuto: translationKey(
    "Installed with the Helm chart, at scale: auto, which chose {{profile}}.",
  ),
  helmNone: translationKey(
    "Installed with the Helm chart, with no scale profile: the chart's stock defaults.",
  ),
  helmUnknown: translationKey(
    "Installed on Kubernetes, with a Helm chart that did not say which scale profile it runs.",
  ),
  composeSmall: translationKey(
    "Installed with Docker Compose, as the small profile runs it: without the scale overlay's tiers.",
  ),
  composeMedium: translationKey(
    "Installed with Docker Compose, as the medium profile runs it: with the scale overlay's tiers.",
  ),
  quickstart: translationKey("Installed with the Docker Compose quickstart."),
  unknownInstall: translationKey(
    "OneUptime could not tell how this server was installed.",
  ),
};

// How each resource fits.
export const CAPACITY_PLAN_FIT_WORDS: {
  telemetry: string;
  telemetryUnknown: string;
  diskOk: string;
  diskTight: string;
  diskOver: string;
  diskSizeUnknown: string;
  diskUnknown: string;
} = {
  telemetry: translationKey(
    "{{perDay}} a day on average, {{busiest}} on the busiest day: {{profile}} is the starting tier for up to {{upTo}}.",
  ),
  telemetryUnknown: translationKey("The daily usage counts could not be read."),
  diskOk: translationKey(
    "It settles at {{steady}}, and the disk holds {{total}}: room for half again as much, {{needed}}.",
  ),
  diskTight: translationKey(
    "It settles at {{steady}}, and the disk holds {{total}}: less than half again as much, {{needed}}.",
  ),
  diskOver: translationKey(
    "The disk is too small: it holds {{total}}, and its data settles at {{steady}}. Half again as much is {{needed}}.",
  ),
  diskSizeUnknown: translationKey(
    "It settles at {{steady}}; the disk's size could not be read.",
  ),
  diskUnknown: translationKey("What it settles at could not be told."),
};

// The profile to move to, or that none is needed.
export const CAPACITY_PLAN_NEXT: {
  byTelemetry: string;
  byLimits: string;
  fromStockDefaults: string;
  fits: string;
  fitsDiskGrows: string;
  largestLimitsShort: string;
  currentUnknown: string;
  unknown: string;
  pastLargest: string;
  kubernetesOnly: string;
} = {
  byTelemetry: translationKey(
    "Move to {{profile}}: it is the starting tier for up to {{upTo}} of telemetry a day, and this server took {{perDay}}.",
  ),
  byLimits: translationKey(
    "Move to {{profile}}: the resources below that are tight or over need the room it gives.",
  ),
  fromStockDefaults: translationKey(
    "Move to {{profile}}: the chart's stock defaults are not sized for production, and {{profile}} is the starting tier for up to {{upTo}} of telemetry a day.",
  ),
  fits: translationKey(
    "{{profile}} fits what this server measured: nothing to change.",
  ),
  fitsDiskGrows: translationKey(
    "{{profile}} fits what this server measured. ClickHouse's disk needs to grow.",
  ),
  largestLimitsShort: translationKey(
    "{{profile}} is the largest profile: the resources below that are tight or over need the setting Limits names for each.",
  ),
  currentUnknown: translationKey(
    "{{profile}} fits what this server measured: it is the starting tier for up to {{upTo}} of telemetry a day, and this server took {{perDay}}.",
  ),
  unknown: translationKey(
    "The telemetry this server counted could not be read, so the plan cannot say which profile fits.",
  ),
  pastLargest: translationKey(
    "This server took {{perDay}} of telemetry a day, past the {{upTo}} that petabyte, the largest profile, is the starting tier for: size this server from the sizing guide.",
  ),
  kubernetesOnly: translationKey(
    "{{profile}} runs on Kubernetes only: Docker Compose runs everything on one server, and goes up to medium. Install OneUptime with the Helm chart at scale: {{profile}}.",
  ),
};

// What leads each change in.
export const CAPACITY_PLAN_CHANGE_WORDS: {
  helmUpgrade: string;
  helmPlaceholders: string;
  configEnv: string;
  then: string;
  growComposeDisk: string;
  growExternalDisk: string;
  quickstart: string;
  eitherHelm: string;
  eitherCompose: string;
} = {
  helmUpgrade: translationKey(
    "Run this upgrade. It keeps your values, and the chart version you run:",
  ),
  helmPlaceholders: translationKey(
    "Run this upgrade, with your release, namespace and chart version in place of the names in angle brackets:",
  ),
  configEnv: translationKey("Set these in config.env:"),
  then: translationKey("Then run, in the oneuptime folder:"),
  growComposeDisk: translationKey(
    "Grow the disk of the server Docker Compose runs on, which holds ClickHouse's data, to at least {{size}}.",
  ),
  growExternalDisk: translationKey(
    "Grow the disk of your ClickHouse, which the chart does not run, to at least {{size}}.",
  ),
  /*
   * The standalone quickstart has no config.env, npm script or Helm chart
   * (#13405): the way to more is a full install, which the Docker
   * Compose installer sets up.
   */
  quickstart: translationKey(
    "The quickstart runs one size. For more, install OneUptime with the Docker Compose installer, which runs up to medium, or on Kubernetes, which runs every profile.",
  ),
  eitherHelm: translationKey("With the Helm chart:"),
  eitherCompose: translationKey("With Docker Compose:"),
};

// What a plan says, in the words of the translator it was handed.
export interface CapacityPlanWords {
  // The profile to move to, or that none is needed.
  next: string;
  // Each change: what leads it in, and the code to copy.
  changes: Array<{
    lead: string;
    code: string | null;
    then: string | null;
    thenCode: string | null;
  }>;
  // How each resource fits: its name and its fit's, in English (the keys a page looks up), and a sentence.
  fits: Array<{
    resource: CapacityPlanResource;
    title: string;
    fit: CapacityPlanFit;
    fitName: string;
    sentence: string;
  }>;
  // What was measured, and over which days: whole sentences.
  measured: Array<string>;
}

/*
 * The usage counts' GB are 1024^3 bytes (DiskSize.byteSizeToGB). A size of
 * telemetry is written with the number they hold, as the usage pages and
 * the starting tiers write it: formatGb hands formatBytes that number of
 * 1000^3 bytes, so the page says "7 GB" for 7 of them.
 */
const USAGE_GB_IN_BYTES: number = 1024 * 1024 * 1024;
const GIGABYTE: number = 1000 * 1000 * 1000;

const isFiniteNumber: (value: unknown) => value is number = (
  value: unknown,
): value is number => {
  return typeof value === "number" && Number.isFinite(value);
};

const isObject: (value: unknown) => value is JSONObject = (
  value: unknown,
): value is JSONObject => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const readText: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  return typeof value === "string" ? value : null;
};

const readCount: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  return isFiniteNumber(value) && value >= 0 ? value : null;
};

const isOneOf: <T extends string>(
  values: Record<string, T>,
  value: unknown,
) => value is T = <T extends string>(
  values: Record<string, T>,
  value: unknown,
): value is T => {
  return (Object.values(values) as Array<unknown>).includes(value);
};

const DAY_FORMAT: RegExp = /^\d{4}-\d{2}-\d{2}$/;

export default class CapacityPlanUtil {
  // What the telemetry counted comes to: per day, its busiest day, and how long it stays.
  public static getTelemetry(
    facts: CapacityPlanTelemetryFacts,
  ): CapacityPlanTelemetry {
    const days: number = Math.max(1, Math.floor(facts.days));
    let totalGb: number = 0;
    let busiestDayGb: number = 0;

    for (const day of facts.dailyGb) {
      const gb: number = isFiniteNumber(day.gb) && day.gb > 0 ? day.gb : 0;

      totalGb += gb;
      busiestDayGb = Math.max(busiestDayGb, gb);
    }

    return {
      startDay: facts.startDay,
      endDay: facts.endDay,
      days: days,
      totalGb: totalGb,
      perDayGb: totalGb / days,
      busiestDayGb: busiestDayGb,
      retentionDays:
        totalGb > 0 && facts.gbDaysOnDisk > totalGb
          ? Math.max(0, facts.gbDaysOnDisk / totalGb - 1)
          : null,
    };
  }

  /*
   * ClickHouse's disk: what its fullest disk settles at and what it holds.
   * From the partitions where they say (each disk's settling, the one
   * nearest its size); else by the sizing pages' formula, spread over the
   * shards; null when neither can be told.
   */
  public static getDisk(data: {
    telemetry: CapacityPlanTelemetryFacts | null;
    disks: Array<InstanceCapacityClickhouseDiskReading> | null;
    helm: CapacityPlanHelmInstall | null;
  }): CapacityPlanDisk | null {
    const disks: Array<InstanceCapacityClickhouseDiskReading> = (
      data.disks || []
    ).filter((disk: InstanceCapacityClickhouseDiskReading): boolean => {
      return isFiniteNumber(disk.totalBytes) && disk.totalBytes > 0;
    });
    const configuredBytes: number | null = readQuantityBytes(
      data.helm?.clickhouseVolumeSize,
    );
    let steadyStateBytes: number | null = null;
    let totalBytes: number | null = null;
    let basis: CapacityPlanSteadyStateBasis =
      CapacityPlanSteadyStateBasis.Partitions;

    // The disk whose settling comes nearest its size.
    for (const disk of disks) {
      const settlesAt: number | null | undefined = disk.forecast?.settlesAt;

      if (
        disk.forecast?.basis !== InstanceCapacityForecastBasis.Partitions ||
        !isFiniteNumber(settlesAt)
      ) {
        continue;
      }

      if (
        steadyStateBytes === null ||
        totalBytes === null ||
        settlesAt / disk.totalBytes > steadyStateBytes / totalBytes
      ) {
        steadyStateBytes = settlesAt;
        totalBytes = disk.totalBytes;
      }
    }

    if (steadyStateBytes === null && data.telemetry) {
      const telemetry: CapacityPlanTelemetry = CapacityPlanUtil.getTelemetry(
        data.telemetry,
      );
      const shards: number = Math.max(1, data.helm?.clickhouseShards || 1);

      basis = CapacityPlanSteadyStateBasis.Formula;
      steadyStateBytes =
        ((Math.max(0, data.telemetry.gbDaysOnDisk) / telemetry.days) *
          USAGE_GB_IN_BYTES) /
        TELEMETRY_STORAGE.compression /
        shards;
      totalBytes =
        disks.length > 0
          ? Math.min(
              ...disks.map(
                (disk: InstanceCapacityClickhouseDiskReading): number => {
                  return disk.totalBytes;
                },
              ),
            )
          : configuredBytes;
    }

    if (steadyStateBytes === null) {
      return null;
    }

    const neededBytes: number = steadyStateBytes * CAPACITY_PLAN_DISK_ROOM;
    const fit: CapacityPlanFit = CapacityPlanUtil.getDiskFit({
      steadyStateBytes: steadyStateBytes,
      totalBytes: totalBytes,
    });

    return {
      steadyStateBytes: steadyStateBytes,
      basis: basis,
      totalBytes: totalBytes,
      neededBytes: neededBytes,
      setTo:
        fit === CapacityPlanFit.Tight || fit === CapacityPlanFit.Over
          ? getVolumeSizeFor({
              bytes: neededBytes,
              aboveBytes: totalBytes,
            })
          : null,
    };
  }

  /*
   * A disk holding half again what it settles at is OK; one holding less
   * is tight; one holding less than the sizing pages' headroom (1.3 times)
   * is over: too small.
   */
  public static getDiskFit(data: {
    steadyStateBytes: number;
    totalBytes: number | null;
  }): CapacityPlanFit {
    if (data.totalBytes === null) {
      return CapacityPlanFit.Unknown;
    }

    if (data.totalBytes >= data.steadyStateBytes * CAPACITY_PLAN_DISK_ROOM) {
      return CapacityPlanFit.Ok;
    }

    return data.totalBytes >= data.steadyStateBytes * TELEMETRY_STORAGE.headroom
      ? CapacityPlanFit.Tight
      : CapacityPlanFit.Over;
  }

  /*
   * The telemetry a day against what a profile is the starting tier for:
   * over past it, tight from four fifths of it or once its busiest day was
   * past it.
   */
  public static getTelemetryFit(data: {
    telemetry: CapacityPlanTelemetry;
    profile: ScaleProfileName;
  }): CapacityPlanFit {
    const upTo: number = getScaleProfile(data.profile).telemetryUpToGbPerDay;

    if (data.telemetry.perDayGb > upTo) {
      return CapacityPlanFit.Over;
    }

    return data.telemetry.perDayGb >
      upTo * CAPACITY_PLAN_TELEMETRY_TIGHT_SHARE ||
      data.telemetry.busiestDayGb > upTo
      ? CapacityPlanFit.Tight
      : CapacityPlanFit.Ok;
  }

  // A capacity check's result as a fit: near its limit is tight, at its critical point over.
  public static getLimitFit(result: InstanceCapacityResult): CapacityPlanFit {
    switch (result.state) {
      case InstanceCapacityState.Healthy:
        return CapacityPlanFit.Ok;
      case InstanceCapacityState.NearLimit:
        return InstanceCapacityUtil.isCritical(result)
          ? CapacityPlanFit.Over
          : CapacityPlanFit.Tight;
      default:
        return CapacityPlanFit.Unknown;
    }
  }

  // The plan, from what the server read.
  public static plan(facts: CapacityPlanFacts): CapacityPlan {
    const install: CapacityPlanInstall = facts.install;
    const helm: CapacityPlanHelmInstall | null =
      install.kind === ServerInstallKind.Kubernetes ? install.helm : null;
    const compose: ComposeInstallFacts | null =
      install.kind === ServerInstallKind.DockerCompose
        ? install.compose || STOCK_COMPOSE_INSTALL
        : null;
    const telemetry: CapacityPlanTelemetry | null = facts.telemetry
      ? CapacityPlanUtil.getTelemetry(facts.telemetry)
      : null;

    // What runs now: the chart's profile, or the tiers Compose runs.
    let current: ScaleProfileName | null = null;
    let isCurrentKnown: boolean = true;

    if (install.kind === ServerInstallKind.Kubernetes) {
      current = helm ? helm.profile : null;
      isCurrentKnown = Boolean(helm);
    } else if (compose) {
      current = CapacityPlanUtil.getComposeProfile(compose);
    } else if (install.kind === ServerInstallKind.DockerComposeQuickstart) {
      current = ScaleProfileName.Small;
    } else {
      isCurrentKnown = false;
    }

    const disk: CapacityPlanDisk | null = CapacityPlanUtil.getDisk({
      telemetry: facts.telemetry,
      disks: facts.clickhouseDisks,
      helm: helm,
    });

    // The starting tier for the telemetry a day; petabyte past the largest.
    const byTelemetry: ScaleProfileName | null = telemetry
      ? getScaleProfileForTelemetry(telemetry.perDayGb) ||
        ScaleProfileName.Petabyte
      : null;
    /*
     * What the telemetry row measures against: the profile that runs, small
     * for the chart's stock defaults, and the starting tier when which runs
     * is not known - not small, which a server running medium is past.
     */
    const telemetryProfile: ScaleProfileName = isCurrentKnown
      ? current || ScaleProfileName.Small
      : byTelemetry || ScaleProfileName.Small;

    // The rows: the telemetry, ClickHouse's disk, then each capacity check that applies.
    const fits: Array<CapacityPlanFitRow> = [];

    fits.push({
      resource: CAPACITY_PLAN_TELEMETRY,
      fit: telemetry
        ? CapacityPlanUtil.getTelemetryFit({
            telemetry: telemetry,
            profile: telemetryProfile,
          })
        : CapacityPlanFit.Unknown,
    });

    const diskCheck: InstanceCapacityResult | undefined = facts.limits.find(
      (result: InstanceCapacityResult): boolean => {
        return result.check === InstanceCapacityCheck.ClickhouseDisk;
      },
    );

    fits.push({
      resource: InstanceCapacityCheck.ClickhouseDisk,
      fit: disk
        ? CapacityPlanUtil.getDiskFit(disk)
        : diskCheck && !diskCheck.isNotApplicable
          ? CapacityPlanUtil.getLimitFit(diskCheck)
          : CapacityPlanFit.Unknown,
      ...(!disk && diskCheck ? { limit: diskCheck } : {}),
    });

    for (const result of facts.limits) {
      if (
        result.check === InstanceCapacityCheck.ClickhouseDisk ||
        result.isNotApplicable
      ) {
        continue;
      }

      fits.push({
        resource: result.check,
        fit: CapacityPlanUtil.getLimitFit(result),
        limit: result,
      });
    }

    // The profile that fits: the telemetry's tier, and one up from what runs while a limit is short.
    const isLimitShort: boolean = CapacityPlanUtil.isLimitShort({ fits: fits });
    const byLimits: ScaleProfileName | null = isLimitShort
      ? getNextScaleProfile(current) || ScaleProfileName.Petabyte
      : null;
    const currentRank: number = isCurrentKnown
      ? getScaleProfileRank(current)
      : -1;
    let recommended: ScaleProfileName | null = null;
    let reason: CapacityPlanReason = CapacityPlanReason.Unknown;

    if (byTelemetry) {
      const rank: number = Math.max(
        currentRank,
        getScaleProfileRank(byTelemetry),
        getScaleProfileRank(byLimits),
      );

      recommended = SCALE_PROFILE_NAMES[rank] || null;

      if (!isCurrentKnown) {
        reason = CapacityPlanReason.CurrentUnknown;
      } else if (getScaleProfileRank(recommended) <= currentRank) {
        reason = CapacityPlanReason.Fits;
      } else if (!current) {
        reason = CapacityPlanReason.StockDefaults;
      } else if (getScaleProfileRank(byTelemetry) > currentRank) {
        reason = CapacityPlanReason.Telemetry;
      } else {
        reason = CapacityPlanReason.Limits;
      }
    }

    const isProfileChange: boolean =
      recommended !== null &&
      (!isCurrentKnown || getScaleProfileRank(recommended) > currentRank);

    return {
      checkedAt: facts.now.toISOString(),
      install: install,
      current: current,
      isCurrentKnown: isCurrentKnown,
      telemetryProfile: telemetryProfile,
      measured: {
        telemetry: telemetry,
        monitors: facts.monitors,
        probes: facts.probes,
      },
      disk: disk,
      fits: fits,
      recommended: recommended,
      reason: reason,
      isPastLargest: Boolean(
        telemetry &&
          telemetry.perDayGb >
            getScaleProfile(ScaleProfileName.Petabyte).telemetryUpToGbPerDay,
      ),
      changes: CapacityPlanUtil.getChanges({
        install: install,
        profile: isProfileChange ? recommended : null,
        disk: disk,
      }),
    };
  }

  /*
   * Whether a capacity check is tight or over: one more profile gives it
   * room. Neither disk is among them, ClickHouse's or PostgreSQL's (#12766):
   * a profile sizes a new volume only, so the volume grows instead.
   */
  public static isLimitShort(plan: {
    fits: Array<CapacityPlanFitRow>;
  }): boolean {
    return plan.fits.some((row: CapacityPlanFitRow): boolean => {
      return (
        row.resource !== CAPACITY_PLAN_TELEMETRY &&
        row.resource !== InstanceCapacityCheck.ClickhouseDisk &&
        row.resource !== InstanceCapacityCheck.PostgresDisk &&
        (row.fit === CapacityPlanFit.Tight || row.fit === CapacityPlanFit.Over)
      );
    });
  }

  /*
   * The profile a Docker Compose server runs: medium with the scale overlay
   * and the tiers that set it apart - the workers, the critical workers and
   * the telemetry writers - handed their work; small otherwise.
   */
  public static getComposeProfile(
    compose: ComposeInstallFacts,
  ): ScaleProfileName {
    const medium: ScaleProfile = getScaleProfile(ScaleProfileName.Medium);
    const isMedium: boolean =
      compose.hasScaleOverlay &&
      (medium.composeTiers || [])
        .filter((tier: { service: string }): boolean => {
          return tier.service !== "pgbouncer";
        })
        .every((tier: { service: string }): boolean => {
          return compose.tiersHandedWork.includes(tier.service);
        });

    return isMedium ? ScaleProfileName.Medium : ScaleProfileName.Small;
  }

  /*
   * The changes, ready to copy: a profile to move to, and ClickHouse's
   * volume where it should grow. Empty when nothing changes.
   */
  public static getChanges(data: {
    install: CapacityPlanInstall;
    profile: ScaleProfileName | null;
    disk: CapacityPlanDisk | null;
  }): Array<CapacityPlanChange> {
    const changes: Array<CapacityPlanChange> = [];
    const size: string | null = data.disk ? data.disk.setTo : null;

    if (!data.profile && !size) {
      return changes;
    }

    const kind: ServerInstallKind = data.install.kind;

    if (kind === ServerInstallKind.DockerComposeQuickstart) {
      changes.push({ kind: CapacityPlanChangeKind.Quickstart, code: null });
      return changes;
    }

    const isEither: boolean = kind === ServerInstallKind.Unknown;

    if (kind === ServerInstallKind.Kubernetes || isEither) {
      const helm: CapacityPlanHelmInstall | null = data.install.helm;
      const setting: string | null = helm
        ? helm.clickhouseVolumeSetting
        : CLICKHOUSE_VOLUME_SETTING;
      const command: string | null = getHelmUpgradeCommand({
        release: helm?.release || null,
        namespace: helm?.namespace || null,
        chartVersion: helm?.chartVersion || null,
        scale: data.profile,
        clickhouseVolume:
          size && setting ? { setting: setting, size: size } : null,
      });

      if (command) {
        changes.push({
          kind: CapacityPlanChangeKind.HelmUpgrade,
          code: command,
          ...(isEither ? { isForEitherInstall: true } : {}),
        });
      }

      // A ClickHouse the chart does not run: its disk grows where it runs.
      if (size && !setting) {
        changes.push({
          kind: CapacityPlanChangeKind.GrowDisk,
          code: null,
          size: size,
          isExternalClickhouse: true,
        });
      }
    }

    if (kind === ServerInstallKind.DockerCompose || isEither) {
      const compose: ComposeInstallFacts = isEither
        ? STOCK_COMPOSE_INSTALL
        : data.install.compose || STOCK_COMPOSE_INSTALL;
      const lines: Array<string> | null = data.profile
        ? getComposeLines({ compose: compose, profile: data.profile })
        : [];

      if (lines === null) {
        changes.push({
          kind: CapacityPlanChangeKind.KubernetesOnly,
          code: null,
          ...(isEither ? { isForEitherInstall: true } : {}),
        });
      } else if (lines.length > 0) {
        changes.push({
          kind: CapacityPlanChangeKind.ConfigEnv,
          code: lines.join("\n"),
          then: COMPOSE_START_COMMAND,
          ...(isEither ? { isForEitherInstall: true } : {}),
        });
      }

      if (size && !isEither) {
        changes.push({
          kind: CapacityPlanChangeKind.GrowDisk,
          code: null,
          size: size,
        });
      }
    }

    return changes;
  }

  // The plan as the API wrote it, read strictly: null when it is not one.
  public static parse(value: unknown): CapacityPlan | null {
    if (!isObject(value) || !isObject(value["measured"])) {
      return null;
    }

    const install: CapacityPlanInstall | null = CapacityPlanUtil.parseInstall(
      value["install"],
    );
    const measured: JSONObject = value["measured"] as JSONObject;

    if (!install || !Array.isArray(value["fits"])) {
      return null;
    }

    const fits: Array<CapacityPlanFitRow> = [];

    for (const item of value["fits"] as Array<unknown>) {
      if (
        !isObject(item) ||
        !isOneOf(
          CapacityPlanFit as unknown as Record<string, CapacityPlanFit>,
          item["fit"],
        )
      ) {
        continue;
      }

      const limit: InstanceCapacityResult | null = item["limit"]
        ? InstanceCapacityUtil.parseResult(item["limit"])
        : null;
      const resource: unknown = item["resource"];

      if (
        resource !== CAPACITY_PLAN_TELEMETRY &&
        !isOneOf(
          InstanceCapacityCheck as unknown as Record<
            string,
            InstanceCapacityCheck
          >,
          resource,
        )
      ) {
        continue;
      }

      fits.push({
        resource: resource as CapacityPlanResource,
        fit: item["fit"] as CapacityPlanFit,
        ...(limit ? { limit: limit } : {}),
      });
    }

    const changes: Array<CapacityPlanChange> = [];

    for (const item of Array.isArray(value["changes"])
      ? (value["changes"] as Array<unknown>)
      : []) {
      if (
        !isObject(item) ||
        !isOneOf(
          CapacityPlanChangeKind as unknown as Record<
            string,
            CapacityPlanChangeKind
          >,
          item["kind"],
        )
      ) {
        continue;
      }

      const then: string | null = readText(item["then"]);
      const size: string | null = readText(item["size"]);

      changes.push({
        kind: item["kind"] as CapacityPlanChangeKind,
        code: readText(item["code"]),
        ...(then ? { then: then } : {}),
        ...(size ? { size: size } : {}),
        ...(item["isExternalClickhouse"] === true
          ? { isExternalClickhouse: true }
          : {}),
        ...(item["isForEitherInstall"] === true
          ? { isForEitherInstall: true }
          : {}),
      });
    }

    const probes: unknown = measured["probes"];

    return {
      checkedAt: readText(value["checkedAt"]) || "",
      install: install,
      current: readScaleProfileName(value["current"]),
      isCurrentKnown: value["isCurrentKnown"] === true,
      telemetryProfile:
        readScaleProfileName(value["telemetryProfile"]) ||
        ScaleProfileName.Small,
      measured: {
        telemetry: CapacityPlanUtil.parseTelemetry(measured["telemetry"]),
        monitors: readCount(measured["monitors"]),
        probes:
          isObject(probes) &&
          readCount(probes["total"]) !== null &&
          readCount(probes["connected"]) !== null
            ? {
                total: probes["total"] as number,
                connected: probes["connected"] as number,
              }
            : null,
      },
      disk: CapacityPlanUtil.parseDisk(value["disk"]),
      fits: fits,
      recommended: readScaleProfileName(value["recommended"]),
      reason: isOneOf(
        CapacityPlanReason as unknown as Record<string, CapacityPlanReason>,
        value["reason"],
      )
        ? (value["reason"] as CapacityPlanReason)
        : CapacityPlanReason.Unknown,
      isPastLargest: value["isPastLargest"] === true,
      changes: changes,
    };
  }

  private static parseInstall(value: unknown): CapacityPlanInstall | null {
    if (!isObject(value)) {
      return null;
    }

    const helm: unknown = value["helm"];
    const compose: unknown = value["compose"];

    return {
      kind: readServerInstallKind(value["kind"]) || ServerInstallKind.Unknown,
      helm: isObject(helm)
        ? {
            scale: readText(helm["scale"]) || "",
            profile: readScaleProfileName(helm["profile"]),
            release: readText(helm["release"]),
            namespace: readText(helm["namespace"]),
            chartVersion: readText(helm["chartVersion"]),
            clickhouseVolumeSetting: readText(helm["clickhouseVolumeSetting"]),
            clickhouseVolumeSize: readText(helm["clickhouseVolumeSize"]),
            clickhouseShards: readCount(helm["clickhouseShards"]) || 1,
          }
        : null,
      compose: isObject(compose)
        ? {
            composeFile: readText(compose["composeFile"]),
            composeProfiles: readText(compose["composeProfiles"]),
            pathSeparator: readText(compose["pathSeparator"]),
            hasScaleOverlay: compose["hasScaleOverlay"] === true,
            tiersHandedWork: Array.isArray(compose["tiersHandedWork"])
              ? (compose["tiersHandedWork"] as Array<unknown>).filter(
                  (tier: unknown): tier is string => {
                    return typeof tier === "string";
                  },
                )
              : [],
          }
        : null,
    };
  }

  private static parseTelemetry(value: unknown): CapacityPlanTelemetry | null {
    if (
      !isObject(value) ||
      !DAY_FORMAT.test(readText(value["startDay"]) || "") ||
      !DAY_FORMAT.test(readText(value["endDay"]) || "") ||
      readCount(value["days"]) === null ||
      readCount(value["totalGb"]) === null ||
      readCount(value["perDayGb"]) === null ||
      readCount(value["busiestDayGb"]) === null
    ) {
      return null;
    }

    return {
      startDay: value["startDay"] as string,
      endDay: value["endDay"] as string,
      days: value["days"] as number,
      totalGb: value["totalGb"] as number,
      perDayGb: value["perDayGb"] as number,
      busiestDayGb: value["busiestDayGb"] as number,
      retentionDays: readCount(value["retentionDays"]),
    };
  }

  private static parseDisk(value: unknown): CapacityPlanDisk | null {
    if (
      !isObject(value) ||
      readCount(value["steadyStateBytes"]) === null ||
      readCount(value["neededBytes"]) === null ||
      !isOneOf(
        CapacityPlanSteadyStateBasis as unknown as Record<
          string,
          CapacityPlanSteadyStateBasis
        >,
        value["basis"],
      )
    ) {
      return null;
    }

    return {
      steadyStateBytes: value["steadyStateBytes"] as number,
      basis: value["basis"] as CapacityPlanSteadyStateBasis,
      totalBytes: readCount(value["totalBytes"]),
      neededBytes: value["neededBytes"] as number,
      setTo: readText(value["setTo"]),
    };
  }

  // A size of telemetry in GB, as the doctor writes a size: "3.2 GB".
  public static formatGb(gb: number, translator: Translator): string {
    return InstanceCapacityUtil.formatBytes(gb * GIGABYTE, translator);
  }

  private static formatDays(days: number, translator: Translator): string {
    return translator.translatePlural(
      {
        one: INSTALLATION_HEALTH_BEHIND_BY.day.one,
        other: INSTALLATION_HEALTH_BEHIND_BY.day.other,
      },
      Math.max(0, Math.round(days)),
    );
  }

  /*
   * What a plan says, in `translator`'s language. `formatDay` writes a UTC
   * day (YYYY-MM-DD) as the reader reads a date.
   */
  public static getWords(data: {
    plan: CapacityPlan;
    translator: Translator;
    formatDay: (day: string) => string;
  }): CapacityPlanWords {
    const plan: CapacityPlan = data.plan;
    const translator: Translator = data.translator;

    return {
      next: CapacityPlanUtil.getNextWords(plan, translator),
      changes: plan.changes.map(
        (
          change: CapacityPlanChange,
        ): {
          lead: string;
          code: string | null;
          then: string | null;
          thenCode: string | null;
        } => {
          return CapacityPlanUtil.getChangeWords(change, translator);
        },
      ),
      fits: plan.fits.map(
        (
          row: CapacityPlanFitRow,
        ): {
          resource: CapacityPlanResource;
          title: string;
          fit: CapacityPlanFit;
          fitName: string;
          sentence: string;
        } => {
          return {
            resource: row.resource,
            title:
              row.resource === CAPACITY_PLAN_TELEMETRY
                ? CAPACITY_PLAN_TITLES.telemetry
                : INSTANCE_CAPACITY_TITLES[
                    row.resource as InstanceCapacityCheck
                  ],
            fit: row.fit,
            fitName: CAPACITY_PLAN_FIT_NAMES[row.fit],
            sentence: CapacityPlanUtil.getFitSentence(plan, row, translator),
          };
        },
      ),
      measured: CapacityPlanUtil.getMeasuredWords(
        plan,
        translator,
        data.formatDay,
      ),
    };
  }

  private static getNextWords(
    plan: CapacityPlan,
    translator: Translator,
  ): string {
    const telemetry: CapacityPlanTelemetry | null = plan.measured.telemetry;
    const recommended: ScaleProfileName | null = plan.recommended;

    if (!recommended || !telemetry) {
      return translator.translateTemplate(CAPACITY_PLAN_NEXT.unknown);
    }

    const upTo: string = CapacityPlanUtil.formatGb(
      getScaleProfile(recommended).telemetryUpToGbPerDay,
      translator,
    );
    const perDay: string = CapacityPlanUtil.formatGb(
      telemetry.perDayGb,
      translator,
    );
    const sentences: Array<string> = [];

    switch (plan.reason) {
      case CapacityPlanReason.Fits:
        sentences.push(
          translator.translateTemplate(
            CapacityPlanUtil.isLimitShort(plan)
              ? CAPACITY_PLAN_NEXT.largestLimitsShort
              : plan.disk && plan.disk.setTo
                ? CAPACITY_PLAN_NEXT.fitsDiskGrows
                : CAPACITY_PLAN_NEXT.fits,
            { profile: recommended },
          ),
        );
        break;
      case CapacityPlanReason.CurrentUnknown:
        sentences.push(
          translator.translateTemplate(CAPACITY_PLAN_NEXT.currentUnknown, {
            profile: recommended,
            upTo: upTo,
            perDay: perDay,
          }),
        );
        break;
      case CapacityPlanReason.Limits:
        sentences.push(
          translator.translateTemplate(CAPACITY_PLAN_NEXT.byLimits, {
            profile: recommended,
          }),
        );
        break;
      case CapacityPlanReason.StockDefaults:
        sentences.push(
          translator.translateTemplate(CAPACITY_PLAN_NEXT.fromStockDefaults, {
            profile: recommended,
            upTo: upTo,
          }),
        );
        break;
      default:
        sentences.push(
          translator.translateTemplate(CAPACITY_PLAN_NEXT.byTelemetry, {
            profile: recommended,
            upTo: upTo,
            perDay: perDay,
          }),
        );
    }

    if (plan.isPastLargest) {
      sentences.push(
        translator.translateTemplate(CAPACITY_PLAN_NEXT.pastLargest, {
          perDay: perDay,
          upTo: CapacityPlanUtil.formatGb(
            getScaleProfile(ScaleProfileName.Petabyte).telemetryUpToGbPerDay,
            translator,
          ),
        }),
      );
    }

    if (
      plan.changes.some((change: CapacityPlanChange): boolean => {
        return change.kind === CapacityPlanChangeKind.KubernetesOnly;
      })
    ) {
      sentences.push(
        translator.translateTemplate(CAPACITY_PLAN_NEXT.kubernetesOnly, {
          profile: recommended,
        }),
      );
    }

    return sentences.join(" ");
  }

  private static getChangeWords(
    change: CapacityPlanChange,
    translator: Translator,
  ): {
    lead: string;
    code: string | null;
    then: string | null;
    thenCode: string | null;
  } {
    const either: string | null = !change.isForEitherInstall
      ? null
      : change.kind === CapacityPlanChangeKind.HelmUpgrade
        ? translator.translateTemplate(CAPACITY_PLAN_CHANGE_WORDS.eitherHelm)
        : translator.translateTemplate(
            CAPACITY_PLAN_CHANGE_WORDS.eitherCompose,
          );
    let lead: string;

    switch (change.kind) {
      case CapacityPlanChangeKind.HelmUpgrade:
        lead = translator.translateTemplate(
          change.code && hasHelmPlaceholder(change.code)
            ? CAPACITY_PLAN_CHANGE_WORDS.helmPlaceholders
            : CAPACITY_PLAN_CHANGE_WORDS.helmUpgrade,
        );
        break;
      case CapacityPlanChangeKind.ConfigEnv:
        lead = translator.translateTemplate(
          CAPACITY_PLAN_CHANGE_WORDS.configEnv,
        );
        break;
      case CapacityPlanChangeKind.GrowDisk:
        lead = translator.translateTemplate(
          change.isExternalClickhouse
            ? CAPACITY_PLAN_CHANGE_WORDS.growExternalDisk
            : CAPACITY_PLAN_CHANGE_WORDS.growComposeDisk,
          { size: change.size || "" },
        );
        break;
      case CapacityPlanChangeKind.Quickstart:
        lead = translator.translateTemplate(
          CAPACITY_PLAN_CHANGE_WORDS.quickstart,
        );
        break;
      default:
        // KubernetesOnly: the next profile's sentence says it.
        lead = "";
    }

    return {
      lead: [either, lead].filter(Boolean).join(" "),
      code: change.code,
      then: change.then
        ? translator.translateTemplate(CAPACITY_PLAN_CHANGE_WORDS.then)
        : null,
      thenCode: change.then || null,
    };
  }

  private static getFitSentence(
    plan: CapacityPlan,
    row: CapacityPlanFitRow,
    translator: Translator,
  ): string {
    if (row.resource === CAPACITY_PLAN_TELEMETRY) {
      const telemetry: CapacityPlanTelemetry | null = plan.measured.telemetry;

      if (!telemetry) {
        return translator.translateTemplate(
          CAPACITY_PLAN_FIT_WORDS.telemetryUnknown,
        );
      }

      const profile: ScaleProfileName = plan.telemetryProfile;

      return translator.translateTemplate(CAPACITY_PLAN_FIT_WORDS.telemetry, {
        perDay: CapacityPlanUtil.formatGb(telemetry.perDayGb, translator),
        busiest: CapacityPlanUtil.formatGb(telemetry.busiestDayGb, translator),
        profile: profile,
        upTo: CapacityPlanUtil.formatGb(
          getScaleProfile(profile).telemetryUpToGbPerDay,
          translator,
        ),
      });
    }

    if (row.resource === InstanceCapacityCheck.ClickhouseDisk && plan.disk) {
      const disk: CapacityPlanDisk = plan.disk;
      const values: Record<string, string> = {
        steady: InstanceCapacityUtil.formatBytes(
          disk.steadyStateBytes,
          translator,
        ),
        needed: InstanceCapacityUtil.formatBytes(disk.neededBytes, translator),
        total:
          disk.totalBytes === null
            ? ""
            : InstanceCapacityUtil.formatBytes(disk.totalBytes, translator),
      };

      switch (row.fit) {
        case CapacityPlanFit.Ok:
          return translator.translateTemplate(
            CAPACITY_PLAN_FIT_WORDS.diskOk,
            values,
          );
        case CapacityPlanFit.Tight:
          return translator.translateTemplate(
            CAPACITY_PLAN_FIT_WORDS.diskTight,
            values,
          );
        case CapacityPlanFit.Over:
          return translator.translateTemplate(
            CAPACITY_PLAN_FIT_WORDS.diskOver,
            values,
          );
        default:
          return translator.translateTemplate(
            CAPACITY_PLAN_FIT_WORDS.diskSizeUnknown,
            values,
          );
      }
    }

    if (row.limit) {
      return InstanceCapacityUtil.getWords(row.limit, translator).measure;
    }

    return translator.translateTemplate(CAPACITY_PLAN_FIT_WORDS.diskUnknown);
  }

  private static getMeasuredWords(
    plan: CapacityPlan,
    translator: Translator,
    formatDay: (day: string) => string,
  ): Array<string> {
    const sentences: Array<string> = [];
    const telemetry: CapacityPlanTelemetry | null = plan.measured.telemetry;

    if (!telemetry) {
      sentences.push(
        translator.translateTemplate(CAPACITY_PLAN_MEASURED.telemetryUnknown),
      );
    } else {
      const window: Record<string, string> = {
        days: CapacityPlanUtil.formatDays(telemetry.days, translator),
        from: formatDay(telemetry.startDay),
        to: formatDay(telemetry.endDay),
      };

      if (telemetry.totalGb > 0) {
        sentences.push(
          translator.translateTemplate(CAPACITY_PLAN_MEASURED.telemetry, {
            ...window,
            perDay: CapacityPlanUtil.formatGb(telemetry.perDayGb, translator),
            busiest: CapacityPlanUtil.formatGb(
              telemetry.busiestDayGb,
              translator,
            ),
          }),
        );
      } else {
        sentences.push(
          translator.translateTemplate(
            CAPACITY_PLAN_MEASURED.telemetryNone,
            window,
          ),
        );
      }

      if (telemetry.retentionDays !== null) {
        sentences.push(
          translator.translateTemplate(CAPACITY_PLAN_MEASURED.retention, {
            days: CapacityPlanUtil.formatDays(
              telemetry.retentionDays,
              translator,
            ),
          }),
        );
      }
    }

    if (!plan.disk) {
      sentences.push(
        translator.translateTemplate(CAPACITY_PLAN_MEASURED.steadyUnknown),
      );
    } else {
      sentences.push(
        translator.translateTemplate(
          plan.disk.basis === CapacityPlanSteadyStateBasis.Partitions
            ? CAPACITY_PLAN_MEASURED.steadyPartitions
            : CAPACITY_PLAN_MEASURED.steadyFormula,
          {
            steady: InstanceCapacityUtil.formatBytes(
              plan.disk.steadyStateBytes,
              translator,
            ),
          },
        ),
      );
    }

    if (plan.measured.monitors !== null && plan.measured.probes) {
      sentences.push(
        translator.translateTemplate(CAPACITY_PLAN_MEASURED.monitorsAndProbes, {
          monitors: translator.translatePlural(
            {
              one: CAPACITY_PLAN_MONITORS.one,
              other: CAPACITY_PLAN_MONITORS.other,
            },
            plan.measured.monitors,
          ),
          probes: translator.translatePlural(
            {
              one: INSTALLATION_HEALTH_PROBES.one,
              other: INSTALLATION_HEALTH_PROBES.other,
            },
            plan.measured.probes.total,
          ),
          connected: translator.formatNumber(plan.measured.probes.connected),
        }),
      );
    }

    sentences.push(CapacityPlanUtil.getInstallWords(plan, translator));

    return sentences;
  }

  private static getInstallWords(
    plan: CapacityPlan,
    translator: Translator,
  ): string {
    switch (plan.install.kind) {
      case ServerInstallKind.Kubernetes: {
        const helm: CapacityPlanHelmInstall | null = plan.install.helm;

        if (!helm) {
          return translator.translateTemplate(
            CAPACITY_PLAN_MEASURED.helmUnknown,
          );
        }

        if (!helm.profile) {
          return translator.translateTemplate(CAPACITY_PLAN_MEASURED.helmNone);
        }

        return translator.translateTemplate(
          helm.scale === "auto"
            ? CAPACITY_PLAN_MEASURED.helmAuto
            : CAPACITY_PLAN_MEASURED.helmProfile,
          { profile: helm.profile },
        );
      }
      case ServerInstallKind.DockerCompose:
        return translator.translateTemplate(
          plan.current === ScaleProfileName.Medium
            ? CAPACITY_PLAN_MEASURED.composeMedium
            : CAPACITY_PLAN_MEASURED.composeSmall,
        );
      case ServerInstallKind.DockerComposeQuickstart:
        return translator.translateTemplate(CAPACITY_PLAN_MEASURED.quickstart);
      default:
        return translator.translateTemplate(
          CAPACITY_PLAN_MEASURED.unknownInstall,
        );
    }
  }
}

// The days a plan reads: UTC midnight of the first, and of today; [start, end).
export interface CapacityPlanWindow {
  start: Date;
  end: Date;
}

/*
 * The last CAPACITY_PLAN_WINDOW_DAYS complete UTC days before `now`: today
 * is still being sent, so it is never counted yet.
 */
export function getCapacityPlanWindow(now: Date): CapacityPlanWindow {
  const end: number = Date.UTC(
    now.getUTCFullYear(),
    now.getUTCMonth(),
    now.getUTCDate(),
  );

  return {
    start: new Date(end - CAPACITY_PLAN_WINDOW_DAYS * DAY_IN_MS),
    end: new Date(end),
  };
}

// A UTC day as YYYY-MM-DD.
export function toCapacityPlanDay(date: Date): string {
  return date.toISOString().slice(0, 10);
}
