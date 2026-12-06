import {
  INSTANCE_CAPACITY_TITLES,
  INSTANCE_CAPACITY_VALKEY_NAMES,
  InstanceCapacityResult,
} from "../InstanceCapacity/InstanceCapacity";
import { getInstanceCapacityForecastDays } from "../InstanceCapacity/InstanceCapacityForecast";
import { writeStandAloneDayName } from "../DateLanguage";
import { NO_BREAK_SPACE } from "../NoBreakSpaces";
import {
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "./InstallationHealth";
import {
  InstallationHealthDayScore,
  InstallationHealthHistoryPeriod,
} from "./InstallationHealthHistory";

/*
 * THE WEEK OF ONEUPTIME HEALTH, FOR WHOEVER RUNS THE SERVER (#12801).
 *
 * Outage notifications tell one thing at a time, and leave much out on
 * purpose: what came and went within a check, what is only worth a look,
 * what grows slowly. Most master admins rarely open the Admin Dashboard,
 * so a warning sat unread until it became something to fix - an update
 * out, a certificate due in 20 days, a disk filling in a month.
 *
 * Each Monday morning the Workers sum up the week for the master admins
 * and the Admin Notification Email, in one email:
 *
 *   - each day's health score: the share of its checks with nothing to fix
 *     (InstallationHealthHistory, #12786);
 *   - what is still open, and what opened and cleared in the week - what
 *     needs fixing first, then the longest - five of them, each with the
 *     page it is fixed on, and OneUptime Health for the rest. Telemetry
 *     lost (#12761) and a backup that failed are findings of their own;
 *   - what runs out within 30 days at its rate (#12799);
 *   - a newer release, when one is out: its finding, said with both
 *     versions.
 *
 * Only when there is something to say: a week with nothing open, nothing
 * that opened or cleared, and nothing running out sends nothing, so an
 * email from it always means something. Master admins turn it off on the
 * Outage Notifications card.
 *
 * Pure: the job and its tests read the same rules.
 */

// The week summed up: the seven whole days before the digest is sent.
export const WEEKLY_HEALTH_DIGEST_DAYS: number = 7;

// The events listed; OneUptime Health lists the rest.
export const WEEKLY_HEALTH_DIGEST_TOP_EVENTS: number = 5;

// What runs out within this many days is said.
export const WEEKLY_HEALTH_DIGEST_FORECAST_DAYS: number = 30;

const DAY_MS: number = 24 * 60 * 60 * 1000;

// Something that runs out at its rate: "ClickHouse disk default on ch-0".
export interface WeeklyHealthDigestForecast {
  name: string;
  // Days until it runs out: 0 when it has.
  days: number;
}

export interface WeeklyHealthDigestVersion {
  current: string;
  latest: string;
}

export interface WeeklyHealthDigestFacts {
  // The record's periods open at any time since the week began.
  periods: Array<InstallationHealthHistoryPeriod>;
  // The record's days, oldest first, counted in UTC.
  days: Array<InstallationHealthDayScore>;
  forecasts: Array<WeeklyHealthDigestForecast>;
  now: Date;
}

// One finding's week: still open, or cleared in it.
export interface WeeklyHealthDigestEvent {
  findingKey: string;
  // The finding's id, for the page it is fixed on.
  findingId: string;
  title: string;
  // Its worst level.
  level: InstallationHealthLevel;
  openedAt: string;
  // When it cleared; null while it is open.
  clearedAt: string | null;
  adminPath: string | null;
}

export interface WeeklyHealthDigest {
  // The first WEEKLY_HEALTH_DIGEST_TOP_EVENTS: open first, to fix first, longest first.
  events: Array<WeeklyHealthDigestEvent>;
  eventCount: number;
  openFixCount: number;
  openWarnCount: number;
  // The seven whole days before it was sent, oldest first.
  days: Array<InstallationHealthDayScore>;
  // Soonest first.
  forecasts: Array<WeeklyHealthDigestForecast>;
  // A newer release than this server runs; null when none is known.
  version: WeeklyHealthDigestVersion | null;
}

// Whether the digest is sent until a master admin chooses: on a self-hosted server only.
export const isWeeklyHealthDigestOnByDefault: (
  isBillingEnabled: boolean,
) => boolean = (isBillingEnabled: boolean): boolean => {
  return !isBillingEnabled;
};

export const isWeeklyHealthDigestOn: (
  value: boolean | null | undefined,
  isBillingEnabled: boolean,
) => boolean = (
  value: boolean | null | undefined,
  isBillingEnabled: boolean,
): boolean => {
  return typeof value === "boolean"
    ? value
    : isWeeklyHealthDigestOnByDefault(isBillingEnabled);
};

const timeOf: (value: string | null | undefined) => number | null = (
  value: string | null | undefined,
): number | null => {
  const time: number = value ? Date.parse(value) : NaN;

  return Number.isNaN(time) ? null : time;
};

// "2026-12-03 14:05 UTC".
const formatTime: (time: number) => string = (time: number): string => {
  return `${new Date(time).toISOString().slice(0, 16).replace("T", " ")} UTC`;
};

const DAY_NAMES: ReadonlyArray<string> = [
  "Sun",
  "Mon",
  "Tue",
  "Wed",
  "Thu",
  "Fri",
  "Sat",
];

/*
 * "Mon 2026-11-30": a day's name starting its line, written as English
 * writes one standing alone, as the email is in English.
 */
const formatDay: (value: string) => string = (value: string): string => {
  const date: Date = new Date(value);
  const name: string = writeStandAloneDayName({
    name: DAY_NAMES[date.getUTCDay()] || "",
    language: "en",
    context: "standAlone",
  });

  return `${name} ${date.toISOString().slice(0, 10)}`;
};

/*
 * "2 h 30 min", "3 days 4 h", "12 min": each figure held to its unit by a
 * no-break space, so a line of the email never ends with the figure alone.
 */
export const formatWeeklyHealthDigestDuration: (ms: number) => string = (
  ms: number,
): string => {
  const minutes: number = Math.max(1, Math.round(ms / 60000));
  const days: number = Math.floor(minutes / (24 * 60));
  const hours: number = Math.floor((minutes % (24 * 60)) / 60);
  const rest: number = minutes % 60;

  if (days > 0) {
    const dayWords: string = `${days}${NO_BREAK_SPACE}${days === 1 ? "day" : "days"}`;

    return hours > 0 ? `${dayWords} ${hours}${NO_BREAK_SPACE}h` : dayWords;
  }

  if (hours > 0) {
    return rest > 0
      ? `${hours}${NO_BREAK_SPACE}h ${rest}${NO_BREAK_SPACE}min`
      : `${hours}${NO_BREAK_SPACE}h`;
  }

  return `${rest}${NO_BREAK_SPACE}min`;
};

const isFix: (level: InstallationHealthLevel) => boolean = (
  level: InstallationHealthLevel,
): boolean => {
  return level === InstallationHealthLevel.Fix;
};

// What a capacity check's result is of, named as OneUptime Health > Capacity names it.
const getForecastName: (result: InstanceCapacityResult) => string = (
  result: InstanceCapacityResult,
): string => {
  if (result.clickhouseDisk) {
    return [
      `ClickHouse disk ${result.clickhouseDisk.diskName}`,
      result.clickhouseDisk.host,
    ]
      .filter(Boolean)
      .join(" on ");
  }

  if (result.valkey) {
    return `${INSTANCE_CAPACITY_VALKEY_NAMES[result.valkey.instance]} memory`;
  }

  if (result.queue) {
    return `${INSTANCE_CAPACITY_TITLES[result.check]}: the ${result.queue.queue} queue`;
  }

  if (result.probe) {
    return `Global probe ${result.probe.probeName}`;
  }

  return INSTANCE_CAPACITY_TITLES[result.check] || result.check;
};

export default class WeeklyHealthDigestUtil {
  // What runs out at its rate, of OneUptime Health > Capacity's results (#12799).
  public static getForecasts(
    results: Array<InstanceCapacityResult>,
  ): Array<WeeklyHealthDigestForecast> {
    const forecasts: Array<WeeklyHealthDigestForecast> = [];

    for (const result of results) {
      const days: number | null = getInstanceCapacityForecastDays(
        result.clickhouseDisk?.forecast ?? result.forecast,
      );

      if (days !== null) {
        forecasts.push({ name: getForecastName(result), days: days });
      }
    }

    return forecasts;
  }

  /*
   * The week to sum up, or null when there is nothing to say: nothing
   * open, nothing that opened or cleared in the week, and nothing running
   * out within 30 days.
   */
  public static getDigest(
    facts: WeeklyHealthDigestFacts,
  ): WeeklyHealthDigest | null {
    const now: number = facts.now.getTime();
    const weekStart: number = now - WEEKLY_HEALTH_DIGEST_DAYS * DAY_MS;

    // Each finding once: its newest period.
    const byKey: Map<string, WeeklyHealthDigestEvent> = new Map();
    let version: WeeklyHealthDigestVersion | null = null;

    for (const period of facts.periods) {
      const openedAt: number | null = timeOf(period.openedAt);
      const clearedAt: number | null =
        timeOf(period.closedAt) ?? timeOf(period.clearedAt);

      // Cleared before the week: not this week's.
      if (openedAt === null || (clearedAt !== null && clearedAt < weekStart)) {
        continue;
      }

      const findingId: string =
        period.finding?.id || period.kind || period.findingKey;

      // A newer release still out: said once, with both versions.
      const current: string | undefined = period.finding?.values?.["current"];
      const latest: string | undefined = period.finding?.values?.["latest"];

      if (
        clearedAt === null &&
        findingId === InstallationHealthFindingId.UpdateAvailable &&
        current &&
        latest
      ) {
        version = { current: current, latest: latest };
        continue;
      }

      const kept: WeeklyHealthDigestEvent | undefined = byKey.get(
        period.findingKey,
      );

      if (kept && Date.parse(kept.openedAt) >= openedAt) {
        continue;
      }

      byKey.set(period.findingKey, {
        findingKey: period.findingKey,
        findingId: findingId,
        title: period.finding?.title || period.findingKey,
        level: period.level,
        openedAt: new Date(openedAt).toISOString(),
        clearedAt:
          clearedAt === null ? null : new Date(clearedAt).toISOString(),
        adminPath: period.finding?.adminPath || null,
      });
    }

    const durationOf: (event: WeeklyHealthDigestEvent) => number = (
      event: WeeklyHealthDigestEvent,
    ): number => {
      return (
        (event.clearedAt ? Date.parse(event.clearedAt) : now) -
        Date.parse(event.openedAt)
      );
    };

    const events: Array<WeeklyHealthDigestEvent> = Array.from(
      byKey.values(),
    ).sort((a: WeeklyHealthDigestEvent, b: WeeklyHealthDigestEvent): number => {
      // Open first, to fix first, then the longest.
      const byOpen: number =
        Number(a.clearedAt !== null) - Number(b.clearedAt !== null);
      const byLevel: number = Number(!isFix(a.level)) - Number(!isFix(b.level));

      return byOpen || byLevel || durationOf(b) - durationOf(a);
    });

    const forecasts: Array<WeeklyHealthDigestForecast> = facts.forecasts
      .filter((forecast: WeeklyHealthDigestForecast): boolean => {
        return (
          Number.isFinite(forecast.days) &&
          forecast.days >= 0 &&
          forecast.days < WEEKLY_HEALTH_DIGEST_FORECAST_DAYS
        );
      })
      .sort(
        (
          a: WeeklyHealthDigestForecast,
          b: WeeklyHealthDigestForecast,
        ): number => {
          return a.days - b.days;
        },
      );

    if (events.length === 0 && forecasts.length === 0 && !version) {
      return null;
    }

    const open: Array<WeeklyHealthDigestEvent> = events.filter(
      (event: WeeklyHealthDigestEvent): boolean => {
        return event.clearedAt === null;
      },
    );

    return {
      events: events.slice(0, WEEKLY_HEALTH_DIGEST_TOP_EVENTS),
      eventCount: events.length,
      openFixCount: open.filter((event: WeeklyHealthDigestEvent): boolean => {
        return isFix(event.level);
      }).length,
      openWarnCount: open.filter((event: WeeklyHealthDigestEvent): boolean => {
        return !isFix(event.level);
      }).length,
      // The whole days before now: the day under way is not over.
      days: facts.days
        .filter((day: InstallationHealthDayScore): boolean => {
          const startsAt: number | null = timeOf(day.startsAt);

          return startsAt !== null && startsAt + DAY_MS <= now;
        })
        .slice(-WEEKLY_HEALTH_DIGEST_DAYS),
      forecasts: forecasts,
      version: version,
    };
  }

  // The email: its subject, and its words, a line each.
  public static getText(
    digest: WeeklyHealthDigest,
    data: {
      // This server's name: its HOST.
      serverName: string;
      healthUrl: string;
      getEventUrl: (event: WeeklyHealthDigestEvent) => string;
      now: Date;
    },
  ): { title: string; body: string } {
    const counts: Array<string> = [];

    if (digest.openFixCount > 0) {
      counts.push(`${digest.openFixCount} to fix`);
    }

    if (digest.openWarnCount > 0) {
      counts.push(`${digest.openWarnCount} to watch`);
    }

    const title: string = `OneUptime Health of ${data.serverName} this week${
      counts.length > 0 ? `: ${counts.join(", ")}` : ""
    }`;

    const lines: Array<string> = [
      `OneUptime Health of ${data.serverName}, the week to ${formatTime(
        data.now.getTime(),
      )}.`,
      "",
    ];

    if (digest.days.length > 0) {
      lines.push(
        "Daily health score - the share of each day's checks with nothing to fix:",
      );

      for (const day of digest.days) {
        lines.push(
          `${formatDay(day.startsAt)}: ${
            day.scorePercent === null
              ? "no checks"
              : `${Math.floor(day.scorePercent)}%`
          }`,
        );
      }

      lines.push("");
    }

    if (digest.events.length > 0) {
      lines.push("What needed attention:");

      for (const event of digest.events) {
        const what: string = isFix(event.level) ? "To fix" : "To watch";
        const openedAt: number = Date.parse(event.openedAt);
        const when: string = event.clearedAt
          ? `cleared ${formatTime(Date.parse(event.clearedAt))}, after ${formatWeeklyHealthDigestDuration(
              Date.parse(event.clearedAt) - openedAt,
            )}`
          : `open since ${formatTime(openedAt)}`;

        lines.push(
          `- ${what}: ${event.title} - ${when}. ${data.getEventUrl(event)}`,
        );
      }

      const more: number = digest.eventCount - digest.events.length;

      lines.push(
        more > 0
          ? `And ${more} more on OneUptime Health: ${data.healthUrl}`
          : `OneUptime Health: ${data.healthUrl}`,
      );
      lines.push("");
    }

    if (digest.forecasts.length > 0) {
      lines.push(
        `Running out within ${WEEKLY_HEALTH_DIGEST_FORECAST_DAYS}${NO_BREAK_SPACE}days at its rate:`,
      );

      for (const forecast of digest.forecasts) {
        const days: number = Math.max(1, Math.round(forecast.days));

        lines.push(
          forecast.days === 0
            ? `- ${forecast.name}: full now.`
            : `- ${forecast.name}: in about ${days}${NO_BREAK_SPACE}${days === 1 ? "day" : "days"}.`,
        );
      }

      lines.push("");
    }

    if (digest.version) {
      lines.push(
        `OneUptime ${digest.version.latest} is out; this server runs ${digest.version.current}.`,
      );
      lines.push("");
    }

    lines.push(
      "This email comes on Monday mornings, only when there is something to say. Master admins turn it off under Outage Notifications on the Emails page in the Admin Dashboard.",
    );

    return { title: title, body: lines.join("\n") };
  }
}
