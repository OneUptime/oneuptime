import {
  INSTALLATION_HEALTH_BEHIND_BY,
  INSTALLATION_HEALTH_PROBES,
  InstallationHealthPluralWords,
} from "../InstallationHealth/InstallationHealth";
import { readServerInstallKind } from "../InstallationHealth/InstallKindWords";
import InstanceCapacityUtil, {
  INSTANCE_CAPACITY_TITLES,
  InstanceCapacityCheck,
  InstanceCapacityResult,
} from "../InstanceCapacity/InstanceCapacity";
import { JSONObject } from "../JSON";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";
import { translationKey, Translator } from "../Translator";

/*
 * ONEUPTIME HEALTH > CAPACITY > PLAN: THE SERVER'S PLAN, READ AND WORDED
 * (#12915).
 *
 * The server works the plan out, and says there by which rules
 * (rust/crates/ou-admin/src/capacity_plan.rs): whether the scale profile it
 * runs still fits what it measured, how each resource fits, what
 * ClickHouse's disk settles at, and the change to make, ready to copy. This
 * reads the answer strictly and words it in the reader's language.
 *
 * A part the server could not read is Unknown, never OK.
 *
 * Tests hold the names and figures here to the answers the server's own
 * tests write (tests/fixtures/capacity_plans.json of that crate).
 */

// The Helm chart's scale profiles, smallest first.
export enum ScaleProfileName {
  Small = "small",
  Medium = "medium",
  Large = "large",
  Petabyte = "petabyte",
}

/*
 * The telemetry a day, before compression, in GB, that each is the starting
 * tier for, as both sizing pages' tables say.
 */
export const SCALE_PROFILE_UP_TO_GB_PER_DAY: Readonly<
  Record<ScaleProfileName, number>
> = {
  [ScaleProfileName.Small]: 7,
  [ScaleProfileName.Medium]: 30,
  [ScaleProfileName.Large]: 100,
  [ScaleProfileName.Petabyte]: 400,
};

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
  // A capacity check is near or past its limit, or telemetry is refused.
  Limits = "limits",
  // The same, on the largest profile: there is none to move to.
  LargestShort = "largest-short",
  // The Helm chart runs no profile: its stock defaults, not sized for production.
  StockDefaults = "stock-defaults",
  // The profile running fits.
  Fits = "fits",
  // Which profile runs could not be told: the starting tier is named.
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

export interface CapacityPlanInstall {
  kind: ServerInstallKind;
  /*
   * On Kubernetes, what the chart told its app: the scale value as set ("" for
   * none, auto, or a profile), and the profile it runs, null for none. Null
   * when it told nothing.
   */
  helm: { scale: string; profile: ScaleProfileName | null } | null;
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
  // Telemetry is refused now: it comes in faster than ClickHouse stores it.
  isTelemetryRefused: boolean;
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
  telemetryRefused: string;
  telemetryNothingShort: string;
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
  telemetryRefused: translationKey(
    "OneUptime refuses telemetry now: it comes in faster than ClickHouse stores it.",
  ),
  telemetryNothingShort: translationKey(
    "Nothing measured on this server is short, so it need not move yet.",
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
 * A size of telemetry is written with the number of GB the usage pages and
 * the starting tiers write: formatGb hands formatBytes that number of 1000^3
 * bytes, so the page says "7 GB" for 7 of them.
 */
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

// A profile's name, in any case; null for anything else.
const readScaleProfileName: (value: unknown) => ScaleProfileName | null = (
  value: unknown,
): ScaleProfileName | null => {
  const name: string = (readText(value) || "").trim().toLowerCase();

  return isOneOf(ScaleProfileName, name) ? name : null;
};

const DAY_FORMAT: RegExp = /^\d{4}-\d{2}-\d{2}$/;

export default class CapacityPlanUtil {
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
      if (!isObject(item) || !isOneOf(CapacityPlanFit, item["fit"])) {
        continue;
      }

      const limit: InstanceCapacityResult | null = item["limit"]
        ? InstanceCapacityUtil.parseResult(item["limit"])
        : null;
      const resource: unknown = item["resource"];

      if (
        resource !== CAPACITY_PLAN_TELEMETRY &&
        !isOneOf(InstanceCapacityCheck, resource)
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
      if (!isObject(item) || !isOneOf(CapacityPlanChangeKind, item["kind"])) {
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
      telemetryProfile:
        readScaleProfileName(value["telemetryProfile"]) ||
        ScaleProfileName.Small,
      measured: {
        telemetry: CapacityPlanUtil.parseTelemetry(measured["telemetry"]),
        isTelemetryRefused: measured["isTelemetryRefused"] === true,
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
      reason: isOneOf(CapacityPlanReason, value["reason"])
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

    return {
      kind: readServerInstallKind(value["kind"]) || ServerInstallKind.Unknown,
      helm: isObject(helm)
        ? {
            scale: readText(helm["scale"]) || "",
            profile: readScaleProfileName(helm["profile"]),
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
      !isOneOf(CapacityPlanSteadyStateBasis, value["basis"])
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

    if (!recommended) {
      return translator.translateTemplate(CAPACITY_PLAN_NEXT.unknown);
    }

    const upTo: string = CapacityPlanUtil.formatGb(
      SCALE_PROFILE_UP_TO_GB_PER_DAY[recommended],
      translator,
    );
    const perDay: string = CapacityPlanUtil.formatGb(
      telemetry ? telemetry.perDayGb : 0,
      translator,
    );
    const sentences: Array<string> = [];

    switch (plan.reason) {
      case CapacityPlanReason.Fits:
        sentences.push(
          translator.translateTemplate(
            plan.disk && plan.disk.setTo
              ? CAPACITY_PLAN_NEXT.fitsDiskGrows
              : CAPACITY_PLAN_NEXT.fits,
            { profile: recommended },
          ),
        );
        break;
      case CapacityPlanReason.LargestShort:
        sentences.push(
          translator.translateTemplate(CAPACITY_PLAN_NEXT.largestLimitsShort, {
            profile: recommended,
          }),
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
      case CapacityPlanReason.StockDefaults:
        sentences.push(
          translator.translateTemplate(CAPACITY_PLAN_NEXT.fromStockDefaults, {
            profile: recommended,
            upTo: upTo,
          }),
        );
        break;
      default:
        /*
         * Limits; and a reason this page does not know, of a server not on
         * this version yet: what it names a profile for is a row that is over.
         */
        sentences.push(
          translator.translateTemplate(CAPACITY_PLAN_NEXT.byLimits, {
            profile: recommended,
          }),
        );
    }

    if (plan.isPastLargest) {
      sentences.push(
        translator.translateTemplate(CAPACITY_PLAN_NEXT.pastLargest, {
          perDay: perDay,
          upTo: CapacityPlanUtil.formatGb(
            SCALE_PROFILE_UP_TO_GB_PER_DAY[ScaleProfileName.Petabyte],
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
          // What the server could not tell stands there as <release>.
          change.code && change.code.includes("<")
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
      return CapacityPlanUtil.getTelemetrySentence(plan, row, translator);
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

  // The telemetry a day against the tier it is measured against, and what follows from it.
  private static getTelemetrySentence(
    plan: CapacityPlan,
    row: CapacityPlanFitRow,
    translator: Translator,
  ): string {
    const telemetry: CapacityPlanTelemetry | null = plan.measured.telemetry;
    const sentences: Array<string> = [
      telemetry
        ? translator.translateTemplate(CAPACITY_PLAN_FIT_WORDS.telemetry, {
            perDay: CapacityPlanUtil.formatGb(telemetry.perDayGb, translator),
            busiest: CapacityPlanUtil.formatGb(
              telemetry.busiestDayGb,
              translator,
            ),
            profile: plan.telemetryProfile,
            upTo: CapacityPlanUtil.formatGb(
              SCALE_PROFILE_UP_TO_GB_PER_DAY[plan.telemetryProfile],
              translator,
            ),
          })
        : translator.translateTemplate(
            CAPACITY_PLAN_FIT_WORDS.telemetryUnknown,
          ),
    ];

    if (plan.measured.isTelemetryRefused) {
      sentences.push(
        translator.translateTemplate(CAPACITY_PLAN_FIT_WORDS.telemetryRefused),
      );
    } else if (
      plan.reason === CapacityPlanReason.Fits &&
      row.fit === CapacityPlanFit.Tight &&
      plan.fits.every((other: CapacityPlanFitRow): boolean => {
        return (
          other === row ||
          other.fit === CapacityPlanFit.Ok ||
          other.fit === CapacityPlanFit.Unknown
        );
      })
    ) {
      sentences.push(
        translator.translateTemplate(
          CAPACITY_PLAN_FIT_WORDS.telemetryNothingShort,
        ),
      );
    }

    return sentences.join(" ");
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
        const helm: CapacityPlanInstall["helm"] = plan.install.helm;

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
