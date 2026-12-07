import BadDataException from "../Exception/BadDataException";
import { JSONObject } from "../JSON";

/*
 * APP PLATFORMS AT A GLANCE, IN ONE READ (#12437).
 *
 * The strip at the top of App Platforms' Overview counts the project's
 * environments - by whether they report, and by cloud - the instances live
 * now, the environments' apps and how many of them run, and the deploys of
 * the last day. It asked eleven requests for them, and read the id of
 * every environment, up to 10,000, to post them back as an IN list three
 * times: to count the apps, the running apps and the deploys. That was
 * hundreds of KB of ids and a dozen heavy queries a view, and the counts
 * were wrong past 10,000 environments, whose ids it never read.
 *
 *   POST /cloud-resource/app-platforms-summary
 *   { "liveWindowMinutes": 15, "deploysWindowHours": 24 }
 *
 * is answered with every one of them, counted on the server as the caller
 * may read them (Server/Utils/AppPlatforms/AppPlatformsSummary): the
 * environments in one grouped count, and their apps and deploys through
 * the environment they run in, never by a list of its ids. Both windows
 * may be left out.
 */

export const APP_PLATFORMS_SUMMARY_ROUTE: string = "/app-platforms-summary";

/*
 * The windows it counts in when a request names none: an instance or an
 * app runs while it was heard from in the last 15 minutes (the sweeper's
 * default, CLOUD_INSTANCE_STALE_MINUTES), and the deploys are the last
 * day's. The Overview's strip sends its own, which are these.
 */
export const APP_PLATFORMS_SUMMARY_LIVE_WINDOW_MINUTES: number = 15;
export const APP_PLATFORMS_SUMMARY_DEPLOYS_WINDOW_HOURS: number = 24;

// The longest windows a request may name: a year.
export const APP_PLATFORMS_SUMMARY_MAX_LIVE_WINDOW_MINUTES: number =
  366 * 24 * 60;
export const APP_PLATFORMS_SUMMARY_MAX_DEPLOYS_WINDOW_HOURS: number = 366 * 24;

export interface AppPlatformsSummaryWindows {
  liveWindowMinutes: number;
  deploysWindowHours: number;
}

export interface AppPlatformsSummary extends AppPlatformsSummaryWindows {
  // The project's environments, archived ones left out.
  environments: number;
  // Of them, those whose telemetry arrives (otelCollectorStatus "connected").
  connectedEnvironments: number;
  // Never heard from: not connected, and never seen (CloudEnvironmentStatus).
  waitingEnvironments: number;
  // Heard from once and quiet since: the rest.
  disconnectedEnvironments: number;
  // The environments on each cloud, by CloudProvider's value, with none as 0.
  environmentsByProvider: Record<string, number>;
  // The instances heard from in the live window.
  liveInstances: number;
  // The environments' apps, and those of them heard from in the live window.
  apps: number;
  runningApps: number;
  // The revisions that replaced another in the deploys' window.
  deploys: number;
}

// The counts of an answer, each a whole number of at least none.
const COUNT_FIELDS: ReadonlyArray<keyof AppPlatformsSummary> = [
  "liveWindowMinutes",
  "deploysWindowHours",
  "environments",
  "connectedEnvironments",
  "waitingEnvironments",
  "disconnectedEnvironments",
  "liveInstances",
  "apps",
  "runningApps",
  "deploys",
];

function isCount(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function readWindow(data: {
  value: unknown;
  name: string;
  unit: string;
  fallback: number;
  max: number;
}): number {
  if (data.value === undefined || data.value === null) {
    return data.fallback;
  }

  if (
    typeof data.value !== "number" ||
    !Number.isSafeInteger(data.value) ||
    data.value < 1 ||
    data.value > data.max
  ) {
    throw new BadDataException(
      `${data.name} is a whole number of ${data.unit} from 1 to ${data.max}, such as ${data.fallback}. Leave it out to count in the last ${data.fallback}\u00A0${data.unit}.`,
    );
  }

  return data.value;
}

/*
 * The windows a request asks for: each a whole number, the default when it
 * is left out, and a request that names one any other way is refused
 * rather than counted in a window it did not mean.
 */
export function readAppPlatformsSummaryWindows(
  body: unknown,
): AppPlatformsSummaryWindows {
  const fields: JSONObject =
    body && typeof body === "object" && !Array.isArray(body)
      ? (body as JSONObject)
      : {};

  return {
    liveWindowMinutes: readWindow({
      value: fields["liveWindowMinutes"],
      name: "liveWindowMinutes",
      unit: "minutes",
      fallback: APP_PLATFORMS_SUMMARY_LIVE_WINDOW_MINUTES,
      max: APP_PLATFORMS_SUMMARY_MAX_LIVE_WINDOW_MINUTES,
    }),
    deploysWindowHours: readWindow({
      value: fields["deploysWindowHours"],
      name: "deploysWindowHours",
      unit: "hours",
      fallback: APP_PLATFORMS_SUMMARY_DEPLOYS_WINDOW_HOURS,
      max: APP_PLATFORMS_SUMMARY_MAX_DEPLOYS_WINDOW_HOURS,
    }),
  };
}

// The answer as the API sends it.
export function appPlatformsSummaryToJSON(
  summary: AppPlatformsSummary,
): JSONObject {
  return {
    liveWindowMinutes: summary.liveWindowMinutes,
    deploysWindowHours: summary.deploysWindowHours,
    environments: summary.environments,
    connectedEnvironments: summary.connectedEnvironments,
    waitingEnvironments: summary.waitingEnvironments,
    disconnectedEnvironments: summary.disconnectedEnvironments,
    environmentsByProvider: { ...summary.environmentsByProvider },
    liveInstances: summary.liveInstances,
    apps: summary.apps,
    runningApps: summary.runningApps,
    deploys: summary.deploys,
  };
}

/*
 * An answer read back: every count a whole number of at least none, each
 * cloud's too. Null when it is not one - a page of text, an older server's
 * answer - so the strip never draws a guess.
 */
export function readAppPlatformsSummary(
  json: unknown,
): AppPlatformsSummary | null {
  if (!json || typeof json !== "object" || Array.isArray(json)) {
    return null;
  }

  const answer: JSONObject = json as JSONObject;

  for (const field of COUNT_FIELDS) {
    if (!isCount(answer[field])) {
      return null;
    }
  }

  const byProvider: unknown = answer["environmentsByProvider"];

  if (
    !byProvider ||
    typeof byProvider !== "object" ||
    Array.isArray(byProvider)
  ) {
    return null;
  }

  const environmentsByProvider: Record<string, number> = {};

  for (const [provider, count] of Object.entries(
    byProvider as Record<string, unknown>,
  )) {
    if (!isCount(count)) {
      return null;
    }

    environmentsByProvider[provider] = count;
  }

  return {
    liveWindowMinutes: answer["liveWindowMinutes"] as number,
    deploysWindowHours: answer["deploysWindowHours"] as number,
    environments: answer["environments"] as number,
    connectedEnvironments: answer["connectedEnvironments"] as number,
    waitingEnvironments: answer["waitingEnvironments"] as number,
    disconnectedEnvironments: answer["disconnectedEnvironments"] as number,
    environmentsByProvider,
    liveInstances: answer["liveInstances"] as number,
    apps: answer["apps"] as number,
    runningApps: answer["runningApps"] as number,
    deploys: answer["deploys"] as number,
  };
}

// One cloud's environments of one status, as the grouped count answers them.
export interface AppPlatformsEnvironmentGroup {
  cloudProvider: string | null;
  otelCollectorStatus: string | null;
  count: number;
}

/*
 * The environments, those connected, and those on each of `providers`,
 * from the groups of the environments by cloud and by status: every
 * group's environments counted once in the total, a cloud named in no
 * group as none, and a cloud not in `providers` in the total alone.
 */
export function countAppPlatformsEnvironmentGroups(data: {
  groups: ReadonlyArray<AppPlatformsEnvironmentGroup>;
  providers: ReadonlyArray<string>;
}): { total: number; connected: number; byProvider: Record<string, number> } {
  let total: number = 0;
  let connected: number = 0;
  const byProvider: Record<string, number> = {};

  for (const provider of data.providers) {
    byProvider[provider] = 0;
  }

  for (const group of data.groups) {
    const count: number = isCount(group.count) ? group.count : 0;

    total += count;

    if (group.otelCollectorStatus === "connected") {
      connected += count;
    }

    if (
      group.cloudProvider !== null &&
      Object.prototype.hasOwnProperty.call(byProvider, group.cloudProvider)
    ) {
      byProvider[group.cloudProvider] =
        (byProvider[group.cloudProvider] || 0) + count;
    }
  }

  return { total, connected, byProvider };
}

/*
 * The environments' numbers as the strip draws them. The waiting ones -
 * never heard from, which no column holds - are counted in a read of their
 * own, beside the others: they are never more than the environments not
 * connected, and the disconnected are the rest, so the three add up to the
 * environments.
 */
export function summarizeAppPlatformsEnvironments(data: {
  total: number;
  connected: number;
  waiting: number;
  byProvider: Record<string, number>;
}): Pick<
  AppPlatformsSummary,
  | "environments"
  | "connectedEnvironments"
  | "waitingEnvironments"
  | "disconnectedEnvironments"
  | "environmentsByProvider"
> {
  const total: number = isCount(data.total) ? data.total : 0;
  const connected: number = Math.min(
    total,
    isCount(data.connected) ? data.connected : 0,
  );
  const waiting: number = Math.min(
    total - connected,
    isCount(data.waiting) ? data.waiting : 0,
  );
  const byProvider: Record<string, number> = {};

  for (const [provider, count] of Object.entries(data.byProvider)) {
    byProvider[provider] = isCount(count) ? count : 0;
  }

  return {
    environments: total,
    connectedEnvironments: connected,
    waitingEnvironments: waiting,
    disconnectedEnvironments: total - connected - waiting,
    environmentsByProvider: byProvider,
  };
}
