import { translationKey } from "../Translator";
import {
  CloudCommitmentSummary,
  readCloudCommitmentSummary,
} from "./CloudCommitments";
import {
  CLOUD_COST_USD,
  CloudCostBasis,
  isCloudCostBasis,
  isCloudCostUsd,
} from "./CloudCostBasis";

/*
 * WHAT A CLOUD ACCOUNT COSTS, AND HOW TO SPEND LESS.
 *
 * A cloud connection reads what its accounts cost from each cloud's own
 * billing - AWS Cost Explorer, Azure Cost Management, a Google Cloud
 * billing export in BigQuery - one figure per day, service, Region and,
 * where the cloud says it, resource (CloudCost, a table of their own). It
 * reads the ways to spend less from each cloud's own recommender - AWS
 * Cost Optimization Hub, Azure Advisor, Google Cloud's Recommender - as
 * CloudCostRecommendation rows. Each cost is kept on three bases
 * (CloudCostBasis): billed, before credits and refunds; amortized, its
 * commitments spread over what they cover; and net, less credits, refunds
 * and discounts.
 *
 * Each cost is in the currency its account is billed in, and in US dollars
 * where its cloud said what it came to in them (#12585): Azure Cost
 * Management's CostUSD, a Google Cloud billing export's conversion rate.
 * Figures over several accounts are in the currency that counts the most
 * of them (getCloudCostTotalsCurrency) - the one they are all billed in,
 * or, when they are billed in several, US dollars where their clouds
 * converted enough of them - and an account they cannot count is left out
 * and said so. OneUptime never converts a cost itself.
 *
 * Shared by the server (the lanes that read them, the budgets that watch
 * them) and the Dashboard (the Cloud Overview, Costs and Savings, an
 * account's Costs, a resource's cost). React-free and server-safe.
 */

// How long a day's cost is kept: thirteen months and more, for a year back.
export const CLOUD_COST_HISTORY_DAYS: number = 400;

// How often a connection reads its accounts' costs: billing updates a few times a day.
export const CLOUD_COSTS_INTERVAL_MS: number = 12 * 60 * 60 * 1000;

// How often it reads the ways to spend less: the recommenders refresh daily.
export const CLOUD_SAVINGS_INTERVAL_MS: number = 24 * 60 * 60 * 1000;

/*
 * The days a projection takes its pace from: the last full week, so a
 * weekend counts once and a quiet Sunday does not halve the month.
 */
export const CLOUD_COST_PACE_DAYS: number = 7;

// The currency a figure is in when its cloud names none.
export const CLOUD_COST_DEFAULT_CURRENCY: string = "USD";

/*
 * Whether a connection could read an account's costs:
 *
 *   - reading: it did;
 *   - not-allowed: its access may not read them yet - running the setup
 *     command again gives it the permission;
 *   - not-set-up: the cloud has nothing to read until someone sets it up
 *     (Cost Explorer turned on, a billing export to BigQuery chosen);
 *   - failed: the cloud answered with an error; the next read tries again;
 *   - queued: its first figures wait their turn - its cloud limits how fast
 *     costs are read (Azure Cost Management, a tenant at a time) - and are
 *     read at nextReadAt. An account that has figures keeps them, and stays
 *     reading, while its next read waits.
 */
export enum CloudCostState {
  Reading = "reading",
  NotAllowed = "not-allowed",
  NotSetUp = "not-set-up",
  Failed = "failed",
  Queued = "queued",
}

/*
 * One account's costs at a glance (CloudAccount.costSummary): written by
 * the server after every read of its costs, read by the Cloud Overview,
 * Costs, Budgets and the account's own pages without a query over the
 * costs themselves.
 */
export interface CloudAccountCostSummary {
  state: CloudCostState;
  // Why it could not read them, in the cloud's words, when it could not.
  message?: string | undefined;
  currency: string;
  // The calendar month so far (UTC), through the newest day read.
  monthToDate: number;
  // Last calendar month, in full.
  lastMonth: number;
  /*
   * This month over its full days - the days before the newest one read,
   * which a cloud reports late and in part - and no more of them than last
   * month had: what "how this month compares, so far" compares.
   */
  monthFullDays: number;
  // Last month over the same days of the month as monthFullDays.
  lastMonthToDate: number;
  // This month's total at the pace of the last full week.
  projectedMonth: number;
  // The last 30 days, through the newest day read.
  last30Days: number;
  // The services that cost the most this month, most first.
  topServices: Array<{ service: string; amount: number }>;
  // The newest day the cloud has reported a cost for, "2026-11-02".
  latestDay?: string | undefined;
  /*
   * The spend of its last 14 full days that ran far above its usual - a
   * service's or the whole account's (CloudCostAnomaly), newest first: what
   * a budget alerts on before the month adds it up.
   */
  anomalies?: Array<CloudCostAnomaly> | undefined;
  /*
   * The tags its costs carry, by what the costs that carry each one cost
   * over the last 30 days, the most first (at most
   * CLOUD_COST_SUMMARY_TAG_KEYS): what Costs offers to break the spend down
   * by.
   */
  tagKeys?: Array<CloudCostTagKey> | undefined;
  /*
   * AWS, for a connection that reads costs per resource (its Costs per
   * resource setting): whether Cost Explorer's resource-level data could be
   * read, and why not. Absent where the cloud bills every resource by name
   * anyway, or the setting is off.
   */
  resources?: CloudResourceCostsStatus | undefined;
  /*
   * Queued: when its costs are read, as an ISO time - its cloud's word for
   * when it may be asked again, or the connection's next read, whichever is
   * later.
   */
  nextReadAt?: string | undefined;
  /*
   * The same figures on the amortized and net bases (CloudCostBasis), from
   * the same read: the figures above are billed. Absent from a summary
   * written before the bases, until the account's costs are read again -
   * its pages then show the billed figures in every basis.
   */
  bases?: CloudCostSummaryBases | undefined;
  /*
   * The same figures in US dollars, as its cloud converted them (#12585),
   * for an account billed in another currency: so figures in dollars count
   * it with the accounts billed in them. Absent when its cloud did not say
   * what every cost read came to in dollars - Azure under an Enterprise
   * Agreement or pay-as-you-go, AWS in China, a day read before dollars
   * were kept - and for an account billed in dollars, whose figures are
   * in them already.
   */
  inUsd?: CloudCostSummaryInUsd | undefined;
  // When the costs were last read.
  readAt: string;
}

/*
 * An account's figures on one basis: what its summary says of the month,
 * last month, the last 30 days and the services that cost the most, and
 * its unusual days - a day that cost far more than usual on the billed
 * basis (a commitment bought up front) may be an ordinary day amortized.
 */
export interface CloudCostBasisFigures {
  monthToDate: number;
  lastMonth: number;
  monthFullDays: number;
  lastMonthToDate: number;
  projectedMonth: number;
  last30Days: number;
  topServices: Array<{ service: string; amount: number }>;
  latestDay?: string | undefined;
  anomalies?: Array<CloudCostAnomaly> | undefined;
}

// The amortized and net figures of a summary.
export type CloudCostSummaryBases = Partial<
  Record<CloudCostBasis.Amortized | CloudCostBasis.Net, CloudCostBasisFigures>
>;

/*
 * An account's figures in US dollars (CloudAccountCostSummary.inUsd):
 * billed, the amortized and net ones beside them as a summary keeps them,
 * and the tags its costs carry, by what they cost in dollars.
 */
export interface CloudCostSummaryInUsd extends CloudCostBasisFigures {
  tagKeys?: Array<CloudCostTagKey> | undefined;
  bases?: CloudCostSummaryBases | undefined;
}

// The figures a summary keeps for a basis, taken from a summary on it.
export function toCloudCostBasisFigures(
  summary: CloudAccountCostSummary,
): CloudCostBasisFigures {
  return {
    monthToDate: summary.monthToDate,
    lastMonth: summary.lastMonth,
    monthFullDays: summary.monthFullDays,
    lastMonthToDate: summary.lastMonthToDate,
    projectedMonth: summary.projectedMonth,
    last30Days: summary.last30Days,
    topServices: summary.topServices,
    ...(summary.latestDay ? { latestDay: summary.latestDay } : {}),
    ...(summary.anomalies && summary.anomalies.length > 0
      ? { anomalies: summary.anomalies }
      : {}),
  };
}

/*
 * Whether a summary holds figures on a basis: billed always; amortized and
 * net once its costs were read with them.
 */
export function hasCloudCostBasisFigures(
  summary: CloudAccountCostSummary | null,
  basis: CloudCostBasis,
): boolean {
  if (!summary) {
    return false;
  }

  if (basis === CloudCostBasis.Billed) {
    return true;
  }

  return Boolean(summary.bases?.[basis]);
}

/*
 * A summary on one basis: its figures swapped for the basis's, where it
 * holds them - the billed ones otherwise (a summary written before the
 * bases), so a page and a budget always have figures to read. Everything
 * else (its state, currency, tags) is the summary's own.
 */
export function getCloudAccountCostSummaryInBasis(
  summary: CloudAccountCostSummary,
  basis: CloudCostBasis,
): CloudAccountCostSummary {
  if (basis === CloudCostBasis.Billed) {
    return summary;
  }

  const figures: CloudCostBasisFigures | undefined = summary.bases?.[basis];

  if (!figures) {
    return summary;
  }

  // Its dollars on the basis too: none where they were not kept on it.
  const inUsd: CloudCostBasisFigures | undefined =
    summary.inUsd?.bases?.[basis];

  return {
    ...summary,
    monthToDate: figures.monthToDate,
    lastMonth: figures.lastMonth,
    monthFullDays: figures.monthFullDays,
    lastMonthToDate: figures.lastMonthToDate,
    projectedMonth: figures.projectedMonth,
    last30Days: figures.last30Days,
    topServices: figures.topServices,
    latestDay: figures.latestDay || summary.latestDay,
    anomalies: figures.anomalies,
    inUsd:
      inUsd && summary.inUsd
        ? {
            ...inUsd,
            tagKeys: summary.inUsd.tagKeys,
            bases: summary.inUsd.bases,
          }
        : undefined,
  };
}

/*
 * A summary's figures in a currency: its own, when it is billed in it; in
 * US dollars, the dollars its cloud converted them to (inUsd), its currency
 * then "USD" and everything else its own; null when it has no figures in
 * that currency - an account the figures leave out.
 */
export function getCloudAccountCostSummaryInCurrency(
  summary: CloudAccountCostSummary,
  currency: string,
): CloudAccountCostSummary | null {
  const wanted: string = (currency || "").trim().toUpperCase();

  if ((summary.currency || "").trim().toUpperCase() === wanted) {
    return summary;
  }

  if (!isCloudCostUsd(wanted) || !summary.inUsd) {
    return null;
  }

  const inUsd: CloudCostSummaryInUsd = summary.inUsd;

  return {
    ...summary,
    currency: CLOUD_COST_USD,
    monthToDate: inUsd.monthToDate,
    lastMonth: inUsd.lastMonth,
    monthFullDays: inUsd.monthFullDays,
    lastMonthToDate: inUsd.lastMonthToDate,
    projectedMonth: inUsd.projectedMonth,
    last30Days: inUsd.last30Days,
    topServices: inUsd.topServices,
    latestDay: inUsd.latestDay || summary.latestDay,
    anomalies: inUsd.anomalies,
    tagKeys: inUsd.tagKeys,
    bases: inUsd.bases,
    inUsd: undefined,
  };
}

// Whether a summary's figures in a currency are its cloud's conversion of them.
export function isCloudAccountCostSummaryConverted(
  summary: CloudAccountCostSummary,
  currency: string,
): boolean {
  return (
    (summary.currency || "").trim().toUpperCase() !==
      (currency || "").trim().toUpperCase() &&
    getCloudAccountCostSummaryInCurrency(summary, currency) !== null
  );
}

// A tag the costs carry, and what the costs that carry it cost.
export interface CloudCostTagKey {
  key: string;
  amount: number;
}

// Whether an account's resource-level costs could be read, and why not.
export interface CloudResourceCostsStatus {
  state: CloudCostState;
  message?: string | undefined;
}

// At most this many tags are kept on an account's summary.
export const CLOUD_COST_SUMMARY_TAG_KEYS: number = 25;

/*
 * A day that cost far more than usual: a service's, or - with no service -
 * the whole account's, against the median of the 14 days before it.
 */
export interface CloudCostAnomaly {
  // The day, "2026-11-03".
  day: string;
  // The service; empty for the account as a whole.
  service: string;
  // What the day cost, and what a day usually costs.
  amount: number;
  usual: number;
}

// A day as the costs keep it, as text: "2026-11-02".
const CLOUD_COST_DAY: RegExp = /^\d{4}-\d{2}-\d{2}$/;

// An anomaly as stored, read back: null when it is malformed.
export function readCloudCostAnomaly(value: unknown): CloudCostAnomaly | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;
  const day: unknown = record["day"];
  const amount: number = Number(record["amount"]);
  const usual: number = Number(record["usual"]);

  if (
    typeof day !== "string" ||
    !CLOUD_COST_DAY.test(day) ||
    !Number.isFinite(amount) ||
    !Number.isFinite(usual) ||
    amount <= 0 ||
    usual < 0
  ) {
    return null;
  }

  return {
    day,
    service: typeof record["service"] === "string" ? record["service"] : "",
    amount,
    usual,
  };
}

// At most this many services are kept on an account's summary.
export const CLOUD_COST_SUMMARY_TOP_SERVICES: number = 5;

// A day as the costs keep it: "2026-11-02", in UTC.
export function toCloudCostDay(date: Date): string {
  return date.toISOString().slice(0, 10);
}

// The start of a "2026-11-02" day, in UTC.
export function fromCloudCostDay(day: string): Date {
  return new Date(`${day}T00:00:00.000Z`);
}

export function startOfUtcMonth(date: Date): Date {
  return new Date(Date.UTC(date.getUTCFullYear(), date.getUTCMonth(), 1));
}

export function addUtcMonths(date: Date, months: number): Date {
  return new Date(
    Date.UTC(date.getUTCFullYear(), date.getUTCMonth() + months, 1),
  );
}

export function addUtcDays(date: Date, days: number): Date {
  return new Date(date.getTime() + days * 24 * 60 * 60 * 1000);
}

export function startOfUtcDay(date: Date): Date {
  return new Date(
    Date.UTC(date.getUTCFullYear(), date.getUTCMonth(), date.getUTCDate()),
  );
}

export function daysInUtcMonth(date: Date): number {
  return new Date(
    Date.UTC(date.getUTCFullYear(), date.getUTCMonth() + 1, 0),
  ).getUTCDate();
}

/*
 * The days a read of costs covers. A first read goes back to the start of
 * the month before last, so this month, last month and the one before are
 * there to compare from the start. After that it reads the last week - a
 * cloud corrects recent days for a while - and, in the first days of a
 * month, the whole of last month, which is still being finalised.
 */
export function getCloudCostWindow(data: { now: Date; isFirstRead: boolean }): {
  start: Date;
  end: Date;
} {
  const today: Date = startOfUtcDay(data.now);
  const end: Date = addUtcDays(today, 1);

  if (data.isFirstRead) {
    return { start: addUtcMonths(startOfUtcMonth(today), -2), end };
  }

  const weekBack: Date = addUtcDays(today, -7);
  const lastMonth: Date = addUtcMonths(startOfUtcMonth(today), -1);
  const start: Date =
    today.getUTCDate() <= 5 && lastMonth < weekBack ? lastMonth : weekBack;

  return { start, end };
}

/*
 * The month's total at the pace of the last full week: what it cost so far,
 * and every day still to come at the average of the seven days before the
 * newest one read (a cloud reports today's cost late and in part, so today
 * is never the pace). With less than a week read, the days there are.
 */
export function projectCloudMonthCost(data: {
  // Each day's total, "2026-11-02" -> amount.
  dailyTotals: Map<string, number>;
  now: Date;
}): {
  monthToDate: number;
  projectedMonth: number;
  latestDay?: string;
  /*
   * The pace the days left were projected at: what a budget's later months
   * are projected at too, where they have no forecast (CloudBudget).
   */
  dailyPace?: number;
} {
  const monthStart: Date = startOfUtcMonth(data.now);
  const monthStartDay: string = toCloudCostDay(monthStart);
  const days: Array<string> = Array.from(data.dailyTotals.keys()).sort();
  const latestDay: string | undefined = days[days.length - 1];

  let monthToDate: number = 0;

  for (const day of days) {
    if (day >= monthStartDay && day <= toCloudCostDay(data.now)) {
      monthToDate += data.dailyTotals.get(day) || 0;
    }
  }

  if (!latestDay) {
    return { monthToDate: 0, projectedMonth: 0 };
  }

  // The pace: the full days before the newest one read.
  const paceDays: Array<string> = days
    .filter((day: string): boolean => {
      return day < latestDay;
    })
    .slice(-CLOUD_COST_PACE_DAYS);

  const paceSource: Array<string> =
    paceDays.length > 0 ? paceDays : [latestDay];
  let paceTotal: number = 0;

  for (const day of paceSource) {
    paceTotal += data.dailyTotals.get(day) || 0;
  }

  const pace: number = paceTotal / paceSource.length;
  const lastDayOfMonth: number = daysInUtcMonth(data.now);
  const latest: Date = fromCloudCostDay(latestDay);
  const reportedThrough: number =
    latest >= monthStart ? latest.getUTCDate() : 0;
  const daysLeft: number = Math.max(0, lastDayOfMonth - reportedThrough);

  return {
    monthToDate,
    projectedMonth: monthToDate + pace * daysLeft,
    latestDay,
    dailyPace: pace,
  };
}

/*
 * An account's summary from its costs, by day and by service (what the
 * cost store holds for the window the summary needs: last month and this
 * one, and the 30 days back).
 */
export function summarizeCloudAccountCosts(data: {
  dailyTotals: Map<string, number>;
  // This month's cost by service.
  monthServices: Map<string, number>;
  currency: string;
  now: Date;
}): CloudAccountCostSummary {
  const monthStart: Date = startOfUtcMonth(data.now);
  const lastMonthStart: Date = addUtcMonths(monthStart, -1);
  const lastMonthStartDay: string = toCloudCostDay(lastMonthStart);
  const monthStartDay: string = toCloudCostDay(monthStart);
  const thirtyDaysBack: string = toCloudCostDay(addUtcDays(data.now, -29));
  const today: string = toCloudCostDay(data.now);

  const projection: {
    monthToDate: number;
    projectedMonth: number;
    latestDay?: string;
  } = projectCloudMonthCost({ dailyTotals: data.dailyTotals, now: data.now });

  /*
   * The days the month is compared with last month by: its full days, the
   * ones before the newest day read - which a cloud reports late and in
   * part, so it would read as a fall every morning - and no more of them
   * than last month had. None in a month's first day or two.
   */
  const latest: Date | null = projection.latestDay
    ? fromCloudCostDay(projection.latestDay)
    : null;
  const comparedDays: number = Math.min(
    latest && latest >= monthStart ? latest.getUTCDate() - 1 : 0,
    daysInUtcMonth(lastMonthStart),
  );

  let lastMonth: number = 0;
  let lastMonthToDate: number = 0;
  let monthFullDays: number = 0;
  let last30Days: number = 0;

  for (const [day, amount] of data.dailyTotals) {
    const dayOfMonth: number = fromCloudCostDay(day).getUTCDate();

    if (day >= lastMonthStartDay && day < monthStartDay) {
      lastMonth += amount;

      if (dayOfMonth <= comparedDays) {
        lastMonthToDate += amount;
      }
    }

    if (day >= monthStartDay && day <= today && dayOfMonth <= comparedDays) {
      monthFullDays += amount;
    }

    if (day >= thirtyDaysBack && day <= today) {
      last30Days += amount;
    }
  }

  const topServices: Array<{ service: string; amount: number }> = Array.from(
    data.monthServices.entries(),
  )
    .map(([service, amount]: [string, number]) => {
      return { service, amount };
    })
    .filter((entry: { amount: number }): boolean => {
      return entry.amount > 0;
    })
    .sort(
      (
        a: { service: string; amount: number },
        b: { service: string; amount: number },
      ): number => {
        return b.amount - a.amount || a.service.localeCompare(b.service);
      },
    )
    .slice(0, CLOUD_COST_SUMMARY_TOP_SERVICES);

  return {
    state: CloudCostState.Reading,
    currency: data.currency || CLOUD_COST_DEFAULT_CURRENCY,
    monthToDate: roundCost(projection.monthToDate),
    lastMonth: roundCost(lastMonth),
    monthFullDays: roundCost(monthFullDays),
    lastMonthToDate: roundCost(lastMonthToDate),
    projectedMonth: roundCost(projection.projectedMonth),
    last30Days: roundCost(last30Days),
    topServices: topServices.map(
      (entry: { service: string; amount: number }) => {
        return { service: entry.service, amount: roundCost(entry.amount) };
      },
    ),
    latestDay: projection.latestDay,
    readAt: data.now.toISOString(),
  };
}

/*
 * ---------------------------------------------------------------------------
 * Tags
 * ---------------------------------------------------------------------------
 *
 * A cost keeps the tags of what it is for (CloudCost.tags): a Google Cloud
 * billing export's labels, else the tags OneUptime holds for the resource
 * it is billed to. Costs breaks the spend down by any of them. A cost's
 * tags are the ones it had when it was last read: a day read again after a
 * resource is tagged takes the new tags.
 */

// The most tags a cost keeps, and how long a key and a value may be.
export const CLOUD_COST_MAX_TAGS: number = 50;
export const CLOUD_COST_TAG_KEY_MAX_LENGTH: number = 128;
export const CLOUD_COST_TAG_VALUE_MAX_LENGTH: number = 256;

/*
 * A cost's tags as they are kept: keys and values as text, trimmed and cut
 * to their lengths, empty keys left out, the keys in order (so one set of
 * tags is always written the same way, and its costs are one series), and
 * the first CLOUD_COST_MAX_TAGS of them.
 */
export function normalizeCloudCostTags(
  tags: Record<string, unknown> | null | undefined,
): Record<string, string> {
  if (!tags || typeof tags !== "object" || Array.isArray(tags)) {
    return {};
  }

  const entries: Array<[string, string]> = [];

  for (const [rawKey, rawValue] of Object.entries(tags)) {
    const key: string = String(rawKey)
      .trim()
      .slice(0, CLOUD_COST_TAG_KEY_MAX_LENGTH);

    if (!key) {
      continue;
    }

    const value: string =
      rawValue === null || rawValue === undefined
        ? ""
        : String(rawValue).trim().slice(0, CLOUD_COST_TAG_VALUE_MAX_LENGTH);

    entries.push([key, value]);
  }

  entries.sort((a: [string, string], b: [string, string]): number => {
    return a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0;
  });

  const normalized: Record<string, string> = {};

  for (const [key, value] of entries.slice(0, CLOUD_COST_MAX_TAGS)) {
    normalized[key] = value;
  }

  return normalized;
}

// One set of tags as text, for telling two series apart: the same set is the same text.
export function getCloudCostTagsKey(tags: Record<string, string>): string {
  return JSON.stringify(Object.entries(normalizeCloudCostTags(tags)));
}

/*
 * The tags the costs of a window carry, by what the costs that carry each
 * cost, the most first - the first CLOUD_COST_SUMMARY_TAG_KEYS.
 */
export function summarizeCloudCostTagKeys(
  points: Array<{ tags?: Record<string, string> | undefined; amount: number }>,
): Array<CloudCostTagKey> {
  const totals: Map<string, number> = new Map();

  for (const point of points) {
    for (const key of Object.keys(point.tags || {})) {
      totals.set(key, (totals.get(key) || 0) + point.amount);
    }
  }

  return Array.from(totals.entries())
    .filter(([, amount]: [string, number]): boolean => {
      return amount > 0;
    })
    .sort((a: [string, number], b: [string, number]): number => {
      return b[1] - a[1] || (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0);
    })
    .slice(0, CLOUD_COST_SUMMARY_TAG_KEYS)
    .map(([key, amount]: [string, number]): CloudCostTagKey => {
      return { key, amount: roundCost(amount) };
    });
}

/*
 * How a resource's costs are kept apart, from its id in its cloud: an
 * Azure ARM id in lower case (Cost Management writes ids in lower case and
 * Resource Graph does not - ARM ids are not case sensitive), any other id
 * as its cloud writes it. The writer and a resource's page both use it.
 */
export function getCloudCostResourceKey(
  provider: string,
  providerResourceId: string,
): string {
  const id: string = (providerResourceId || "").trim();
  return (provider || "").toLowerCase() === "azure" ? id.toLowerCase() : id;
}

// A cost to the hundredth of a cent: what any figure shown or summed needs.
export function roundCost(amount: number): number {
  if (!Number.isFinite(amount)) {
    return 0;
  }
  return Math.round(amount * 10000) / 10000;
}

function readNumber(value: unknown): number {
  const number: number = Number(value);
  return Number.isFinite(number) ? number : 0;
}

// A stored summary, read back: null when there is none or it is malformed.
export function readCloudAccountCostSummary(
  value: unknown,
): CloudAccountCostSummary | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;
  const state: unknown = record["state"];

  if (!Object.values(CloudCostState).includes(state as CloudCostState)) {
    return null;
  }

  const bases: CloudCostSummaryBases | undefined = readCloudCostSummaryBases(
    record["bases"],
  );
  const inUsd: CloudCostSummaryInUsd | undefined = readCloudCostSummaryInUsd(
    record["inUsd"],
  );

  return {
    state: state as CloudCostState,
    message:
      typeof record["message"] === "string" && record["message"]
        ? record["message"]
        : undefined,
    currency:
      typeof record["currency"] === "string" && record["currency"]
        ? record["currency"]
        : CLOUD_COST_DEFAULT_CURRENCY,
    ...readCloudCostBasisFigures(record),
    tagKeys: readCloudCostTagKeys(record["tagKeys"]),
    resources: readCloudResourceCostsStatus(record["resources"]),
    nextReadAt:
      typeof record["nextReadAt"] === "string" &&
      Number.isFinite(Date.parse(record["nextReadAt"]))
        ? record["nextReadAt"]
        : undefined,
    ...(bases ? { bases } : {}),
    ...(inUsd ? { inUsd } : {}),
    readAt: typeof record["readAt"] === "string" ? record["readAt"] : "",
  };
}

// A summary's figures in US dollars, read back: none when there are none.
function readCloudCostSummaryInUsd(
  value: unknown,
): CloudCostSummaryInUsd | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;
  const bases: CloudCostSummaryBases | undefined = readCloudCostSummaryBases(
    record["bases"],
  );
  const tagKeys: Array<CloudCostTagKey> | undefined = readCloudCostTagKeys(
    record["tagKeys"],
  );

  return {
    ...readCloudCostBasisFigures(record),
    ...(tagKeys ? { tagKeys } : {}),
    ...(bases ? { bases } : {}),
  };
}

// A summary's figures on one basis, read back from what was stored.
function readCloudCostBasisFigures(
  record: Record<string, unknown>,
): CloudCostBasisFigures {
  const topServices: Array<{ service: string; amount: number }> = Array.isArray(
    record["topServices"],
  )
    ? (record["topServices"] as Array<unknown>)
        .map((entry: unknown): { service: string; amount: number } | null => {
          const item: Record<string, unknown> =
            entry && typeof entry === "object"
              ? (entry as Record<string, unknown>)
              : {};
          return typeof item["service"] === "string"
            ? { service: item["service"], amount: readNumber(item["amount"]) }
            : null;
        })
        .filter((entry: { service: string } | null): boolean => {
          return entry !== null;
        })
        .map((entry: { service: string; amount: number } | null) => {
          return entry as { service: string; amount: number };
        })
    : [];

  return {
    monthToDate: readNumber(record["monthToDate"]),
    lastMonth: readNumber(record["lastMonth"]),
    monthFullDays: readNumber(record["monthFullDays"]),
    lastMonthToDate: readNumber(record["lastMonthToDate"]),
    projectedMonth: readNumber(record["projectedMonth"]),
    last30Days: readNumber(record["last30Days"]),
    topServices,
    latestDay:
      typeof record["latestDay"] === "string" && record["latestDay"]
        ? record["latestDay"]
        : undefined,
    anomalies: Array.isArray(record["anomalies"])
      ? (record["anomalies"] as Array<unknown>)
          .map(readCloudCostAnomaly)
          .filter((anomaly: CloudCostAnomaly | null): boolean => {
            return anomaly !== null;
          })
          .map((anomaly: CloudCostAnomaly | null): CloudCostAnomaly => {
            return anomaly as CloudCostAnomaly;
          })
      : undefined,
  };
}

/*
 * A summary's amortized and net figures, read back: each well-formed one,
 * or none - a summary written before the bases has none.
 */
function readCloudCostSummaryBases(
  value: unknown,
): CloudCostSummaryBases | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  const bases: CloudCostSummaryBases = {};

  for (const [key, entry] of Object.entries(value as Record<string, unknown>)) {
    if (
      !isCloudCostBasis(key) ||
      key === CloudCostBasis.Billed ||
      !entry ||
      typeof entry !== "object" ||
      Array.isArray(entry)
    ) {
      continue;
    }

    bases[key] = readCloudCostBasisFigures(entry as Record<string, unknown>);
  }

  return Object.keys(bases).length > 0 ? bases : undefined;
}

// A summary's tags, read back: the well-formed ones, as they were kept.
function readCloudCostTagKeys(
  value: unknown,
): Array<CloudCostTagKey> | undefined {
  if (!Array.isArray(value)) {
    return undefined;
  }

  const tagKeys: Array<CloudCostTagKey> = [];

  for (const entry of value as Array<unknown>) {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      continue;
    }

    const record: Record<string, unknown> = entry as Record<string, unknown>;

    if (typeof record["key"] !== "string" || !record["key"]) {
      continue;
    }

    tagKeys.push({ key: record["key"], amount: readNumber(record["amount"]) });
  }

  return tagKeys;
}

function readCloudResourceCostsStatus(
  value: unknown,
): CloudResourceCostsStatus | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return undefined;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;

  if (
    !Object.values(CloudCostState).includes(record["state"] as CloudCostState)
  ) {
    return undefined;
  }

  return {
    state: record["state"] as CloudCostState,
    message:
      typeof record["message"] === "string" && record["message"]
        ? record["message"]
        : undefined,
  };
}

/*
 * The currency most of a set of figures are in, from how many are in each:
 * the alphabetically first of a tie, and the default with none.
 */
export function getMostCommonCloudCurrency(
  counts: Map<string, number>,
): string {
  return (
    Array.from(counts.entries()).sort(
      (a: [string, number], b: [string, number]): number => {
        return b[1] - a[1] || a[0].localeCompare(b[0]);
      },
    )[0]?.[0] || CLOUD_COST_DEFAULT_CURRENCY
  );
}

/*
 * The currency figures over several accounts are in: the one that counts
 * the most of the accounts read (#12585). An account counts in the
 * currency it is billed in, and in US dollars too where its cloud said what
 * its costs came to in them (inUsd) - so accounts billed in one currency
 * are added up in it, as their invoices are, and accounts billed in
 * several are added up in dollars when their clouds converted enough of
 * them. Of two that count as many, the one more of them are billed in -
 * so nothing is converted that need not be - then the alphabetically
 * first; US dollars with none read.
 */
export function getCloudCostTotalsCurrency(
  summaries: Array<CloudAccountCostSummary | null>,
): string {
  const counted: Map<string, number> = new Map();
  const billed: Map<string, number> = new Map();

  for (const summary of summaries) {
    if (!summary || summary.state !== CloudCostState.Reading) {
      continue;
    }

    const currency: string = (
      summary.currency || CLOUD_COST_DEFAULT_CURRENCY
    ).toUpperCase();

    billed.set(currency, (billed.get(currency) || 0) + 1);
    counted.set(currency, (counted.get(currency) || 0) + 1);

    if (!isCloudCostUsd(currency) && summary.inUsd) {
      counted.set(CLOUD_COST_USD, (counted.get(CLOUD_COST_USD) || 0) + 1);
    }
  }

  return (
    Array.from(counted.entries()).sort(
      (a: [string, number], b: [string, number]): number => {
        return (
          b[1] - a[1] ||
          (billed.get(b[0]) || 0) - (billed.get(a[0]) || 0) ||
          a[0].localeCompare(b[0])
        );
      },
    )[0]?.[0] || CLOUD_COST_DEFAULT_CURRENCY
  );
}

/*
 * Several accounts' summaries as one, for the Cloud Overview and a budget
 * over every account: only the accounts read, and only in one currency
 * (getCloudCostTotalsCurrency) - each account in it as billed, or as its
 * cloud converted it to US dollars - the others counted apart.
 */
export interface CloudCostTotals {
  currency: string;
  /*
   * The currency most of the accounts read are billed in - what savings
   * and commitments, which no cloud converts, are added up in. The same
   * as currency unless costs are in US dollars to count accounts billed
   * in several.
   */
  billedCurrency: string;
  monthToDate: number;
  lastMonth: number;
  // This month and last month over the same full days (see the summary's).
  monthFullDays: number;
  lastMonthToDate: number;
  projectedMonth: number;
  last30Days: number;
  // Accounts whose costs are read, and those in another currency, left out.
  accountsRead: number;
  accountsInOtherCurrencies: number;
  /*
   * Of the accounts read, those billed in another currency counted as
   * their cloud converted them to US dollars.
   */
  accountsConverted: number;
  // Accounts whose costs could not be read, by why.
  accountsNotAllowed: number;
  accountsNotSetUp: number;
  accountsFailed: number;
  // Accounts whose first costs wait their turn: their cloud limits how fast they are read.
  accountsQueued: number;
}

/*
 * Several accounts' summaries as one on a basis: each account's figures on
 * it (its billed ones until its costs are read with the bases).
 */
export function totalCloudCostsInBasis(
  summaries: Array<CloudAccountCostSummary | null>,
  basis: CloudCostBasis,
): CloudCostTotals {
  return totalCloudCosts(
    summaries.map(
      (
        summary: CloudAccountCostSummary | null,
      ): CloudAccountCostSummary | null => {
        return summary
          ? getCloudAccountCostSummaryInBasis(summary, basis)
          : null;
      },
    ),
  );
}

export function totalCloudCosts(
  summaries: Array<CloudAccountCostSummary | null>,
): CloudCostTotals {
  const read: Array<CloudAccountCostSummary> = [];
  let accountsNotAllowed: number = 0;
  let accountsNotSetUp: number = 0;
  let accountsFailed: number = 0;
  let accountsQueued: number = 0;

  for (const summary of summaries) {
    if (!summary) {
      continue;
    }

    if (summary.state === CloudCostState.Reading) {
      read.push(summary);
    } else if (summary.state === CloudCostState.NotAllowed) {
      accountsNotAllowed++;
    } else if (summary.state === CloudCostState.NotSetUp) {
      accountsNotSetUp++;
    } else if (summary.state === CloudCostState.Queued) {
      accountsQueued++;
    } else {
      accountsFailed++;
    }
  }

  const byCurrency: Map<string, number> = new Map();

  for (const summary of read) {
    const billed: string = (
      summary.currency || CLOUD_COST_DEFAULT_CURRENCY
    ).toUpperCase();

    byCurrency.set(billed, (byCurrency.get(billed) || 0) + 1);
  }

  const currency: string = getCloudCostTotalsCurrency(read);

  const totals: CloudCostTotals = {
    currency,
    billedCurrency: getMostCommonCloudCurrency(byCurrency),
    monthToDate: 0,
    lastMonth: 0,
    monthFullDays: 0,
    lastMonthToDate: 0,
    projectedMonth: 0,
    last30Days: 0,
    accountsRead: 0,
    accountsInOtherCurrencies: 0,
    accountsConverted: 0,
    accountsNotAllowed,
    accountsNotSetUp,
    accountsFailed,
    accountsQueued,
  };

  for (const own of read) {
    const summary: CloudAccountCostSummary | null =
      getCloudAccountCostSummaryInCurrency(own, currency);

    if (!summary) {
      totals.accountsInOtherCurrencies++;
      continue;
    }

    if (summary !== own) {
      totals.accountsConverted++;
    }

    totals.accountsRead++;
    totals.monthToDate += summary.monthToDate;
    totals.lastMonth += summary.lastMonth;
    totals.monthFullDays += summary.monthFullDays;
    totals.lastMonthToDate += summary.lastMonthToDate;
    totals.projectedMonth += summary.projectedMonth;
    totals.last30Days += summary.last30Days;
  }

  totals.monthToDate = roundCost(totals.monthToDate);
  totals.lastMonth = roundCost(totals.lastMonth);
  totals.monthFullDays = roundCost(totals.monthFullDays);
  totals.lastMonthToDate = roundCost(totals.lastMonthToDate);
  totals.projectedMonth = roundCost(totals.projectedMonth);
  totals.last30Days = roundCost(totals.last30Days);

  return totals;
}

/*
 * How this month compares with last month at the same point, as a percent
 * (+12 is 12% more): null with nothing to compare with.
 */
export function getCloudCostChangePercent(data: {
  current: number;
  previous: number;
}): number | null {
  if (!Number.isFinite(data.previous) || data.previous <= 0) {
    return null;
  }
  return ((data.current - data.previous) / data.previous) * 100;
}

/*
 * ---------------------------------------------------------------------------
 * Ways to spend less
 * ---------------------------------------------------------------------------
 */

/*
 * What a recommendation asks: the clouds' own words for it, as one kind
 * each of their recommenders' actions falls in.
 */
export enum CloudSavingKind {
  // A smaller or cheaper size, type or tier.
  Rightsize = "rightsize",
  // Stop or delete something idle or unused.
  Idle = "idle",
  // Move to a newer or cheaper generation (Graviton, a newer family).
  Upgrade = "upgrade",
  // Commit to use: Savings Plans, Reserved Instances, committed use.
  Commitment = "commitment",
  Other = "other",
}

export const CLOUD_SAVING_KIND_LABELS: Readonly<
  Record<CloudSavingKind, string>
> = {
  [CloudSavingKind.Rightsize]: translationKey("Rightsize"),
  [CloudSavingKind.Idle]: translationKey("Stop or delete"),
  [CloudSavingKind.Upgrade]: translationKey("Upgrade"),
  [CloudSavingKind.Commitment]: translationKey("Commit to use"),
  [CloudSavingKind.Other]: translationKey("Other"),
};

/*
 * What to do, as OneUptime words it for the recommenders that answer with a
 * code: AWS Cost Optimization Hub's action types (describeAwsSavingAction)
 * and Google Cloud's recommendation subtypes (describeGcpSavingAction), and
 * "Review" when a recommender said nothing. They are stored in English and
 * drawn in the reader's language (getCloudSavingActionText), old rows too.
 * Azure Advisor says what to do in a sentence of its own, drawn as written.
 */
export const CLOUD_SAVING_ACTION_WORDS: ReadonlyArray<string> = [
  translationKey("Rightsize"),
  translationKey("Scale in"),
  translationKey("Stop"),
  translationKey("Delete"),
  translationKey("Upgrade"),
  translationKey("Migrate to Graviton"),
  translationKey("Purchase Savings Plans"),
  translationKey("Purchase Reserved Instances"),
  translationKey("Change machine type"),
  translationKey("Stop VM"),
  translationKey("Snapshot and delete disk"),
  translationKey("Delete disk"),
  translationKey("Delete address"),
  translationKey("Delete image"),
  translationKey("Review"),
];

const CLOUD_SAVING_ACTION_WORD_SET: ReadonlySet<string> = new Set<string>(
  CLOUD_SAVING_ACTION_WORDS,
);

/*
 * A recommendation's action in the reader's language: OneUptime's own words
 * translated, a recommender's sentence as it wrote it, and the kind's label
 * when there is no action at all.
 */
export function getCloudSavingActionText(data: {
  action: string | null | undefined;
  kind: CloudSavingKind | null | undefined;
  translateText: (text: string) => string | undefined;
}): string {
  const action: string = (data.action || "").trim();

  if (!action) {
    const label: string =
      CLOUD_SAVING_KIND_LABELS[data.kind || CloudSavingKind.Other] ||
      CLOUD_SAVING_KIND_LABELS[CloudSavingKind.Other];
    return data.translateText(label) || label;
  }

  if (CLOUD_SAVING_ACTION_WORD_SET.has(action)) {
    return data.translateText(action) || action;
  }

  return action;
}

// The recommenders a cloud's ways to spend less come from, by their names.
export const CLOUD_SAVINGS_SOURCE_AWS: string = "AWS Cost Optimization Hub";
export const CLOUD_SAVINGS_SOURCE_AZURE: string = "Azure Advisor";
export const CLOUD_SAVINGS_SOURCE_GCP: string = "Google Cloud Recommender";

/*
 * One account's ways to spend less at a glance (CloudAccount.savingsSummary),
 * written after every read of its cloud's recommender: how many there are
 * and what they save a month together - or why none could be read (the
 * recommender is not turned on, the access may not read it yet). The
 * Overview and Savings read it without reading every recommendation.
 */
export interface CloudAccountSavingsSummary {
  state: CloudCostState;
  // Why they could not be read, in the cloud's words, when they could not.
  message?: string | undefined;
  count: number;
  // What they save a month together, in `currency`.
  monthlySavings: number;
  // The same by what they ask: rightsize, stop or delete, commit...
  byKind: Partial<Record<CloudSavingKind, CloudSavingsKindTotal>>;
  currency: string;
  /*
   * How much of the spend its commitments cover and how much of them is
   * used, over the last 30 full days (CloudCommitments) - read with the
   * ways to spend less, once a day.
   */
  commitments?: CloudCommitmentSummary | undefined;
  // When they were last read.
  readAt: string;
}

export interface CloudSavingsKindTotal {
  count: number;
  monthlySavings: number;
}

/*
 * An account's summary from the recommendations kept for it: how many,
 * and what those in the currency most of them are in save together.
 */
export function summarizeCloudAccountSavings(data: {
  savings: Array<{
    monthlySavings: number;
    currency: string;
    kind: CloudSavingKind;
  }>;
  now: Date;
}): CloudAccountSavingsSummary {
  const byCurrency: Map<string, number> = new Map();

  for (const saving of data.savings) {
    const currency: string = (
      saving.currency || CLOUD_COST_DEFAULT_CURRENCY
    ).toUpperCase();
    byCurrency.set(currency, (byCurrency.get(currency) || 0) + 1);
  }

  const currency: string = getMostCommonCloudCurrency(byCurrency);
  const byKind: Partial<Record<CloudSavingKind, CloudSavingsKindTotal>> = {};
  let monthlySavings: number = 0;

  for (const saving of data.savings) {
    const kind: CloudSavingKind = isCloudSavingKind(saving.kind)
      ? saving.kind
      : CloudSavingKind.Other;
    const entry: CloudSavingsKindTotal = byKind[kind] || {
      count: 0,
      monthlySavings: 0,
    };
    const amount: number =
      (saving.currency || CLOUD_COST_DEFAULT_CURRENCY).toUpperCase() ===
      currency
        ? Math.max(0, Number(saving.monthlySavings) || 0)
        : 0;

    entry.count++;
    entry.monthlySavings = roundCost(entry.monthlySavings + amount);
    byKind[kind] = entry;
    monthlySavings += amount;
  }

  return {
    state: CloudCostState.Reading,
    count: data.savings.length,
    monthlySavings: roundCost(monthlySavings),
    byKind,
    currency,
    readAt: data.now.toISOString(),
  };
}

export function isCloudSavingKind(value: unknown): value is CloudSavingKind {
  return Object.values(CloudSavingKind).includes(value as CloudSavingKind);
}

function readSavingsByKind(
  value: unknown,
): Partial<Record<CloudSavingKind, CloudSavingsKindTotal>> {
  const byKind: Partial<Record<CloudSavingKind, CloudSavingsKindTotal>> = {};

  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return byKind;
  }

  for (const [kind, entry] of Object.entries(
    value as Record<string, unknown>,
  )) {
    if (!isCloudSavingKind(kind) || !entry || typeof entry !== "object") {
      continue;
    }

    const record: Record<string, unknown> = entry as Record<string, unknown>;
    byKind[kind] = {
      count: Math.max(0, Math.round(readNumber(record["count"]))),
      monthlySavings: Math.max(0, readNumber(record["monthlySavings"])),
    };
  }

  return byKind;
}

// A stored savings summary, read back: null when there is none or it is malformed.
export function readCloudAccountSavingsSummary(
  value: unknown,
): CloudAccountSavingsSummary | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;
  const state: unknown = record["state"];

  if (!Object.values(CloudCostState).includes(state as CloudCostState)) {
    return null;
  }

  return {
    state: state as CloudCostState,
    message:
      typeof record["message"] === "string" && record["message"]
        ? record["message"]
        : undefined,
    count: Math.max(0, Math.round(readNumber(record["count"]))),
    monthlySavings: Math.max(0, readNumber(record["monthlySavings"])),
    byKind: readSavingsByKind(record["byKind"]),
    currency:
      typeof record["currency"] === "string" && record["currency"]
        ? record["currency"]
        : CLOUD_COST_DEFAULT_CURRENCY,
    commitments: readCommitments(record["commitments"]),
    readAt: typeof record["readAt"] === "string" ? record["readAt"] : "",
  };
}

// The commitments kept on a savings summary, read back: in one of the states.
function readCommitments(value: unknown): CloudCommitmentSummary | undefined {
  const summary: CloudCommitmentSummary | null =
    readCloudCommitmentSummary(value);

  if (
    !summary ||
    !Object.values(CloudCostState).includes(summary.state as CloudCostState)
  ) {
    return undefined;
  }

  return summary;
}

/*
 * Several accounts' savings as one: what the accounts read could save a
 * month, in the currency the costs are totalled in (or, with no costs, the
 * one most of the savings are in). An account in another currency is
 * counted apart, as the costs' totals count it.
 */
export interface CloudSavingsTotals {
  currency: string;
  monthlySavings: number;
  count: number;
  byKind: Partial<Record<CloudSavingKind, CloudSavingsKindTotal>>;
  accountsRead: number;
  accountsInOtherCurrencies: number;
  accountsNotAllowed: number;
  accountsNotSetUp: number;
  accountsFailed: number;
}

export function totalCloudSavings(data: {
  summaries: Array<CloudAccountSavingsSummary | null>;
  // The currency the costs are totalled in, when they are.
  currency?: string | undefined;
}): CloudSavingsTotals {
  const read: Array<CloudAccountSavingsSummary> = [];
  const byCurrency: Map<string, number> = new Map();
  const totals: CloudSavingsTotals = {
    currency: CLOUD_COST_DEFAULT_CURRENCY,
    monthlySavings: 0,
    count: 0,
    byKind: {},
    accountsRead: 0,
    accountsInOtherCurrencies: 0,
    accountsNotAllowed: 0,
    accountsNotSetUp: 0,
    accountsFailed: 0,
  };

  for (const summary of data.summaries) {
    if (!summary) {
      continue;
    }

    if (summary.state === CloudCostState.NotAllowed) {
      totals.accountsNotAllowed++;
    } else if (summary.state === CloudCostState.NotSetUp) {
      totals.accountsNotSetUp++;
    } else if (summary.state === CloudCostState.Failed) {
      totals.accountsFailed++;
    }

    // What an account had before a read that failed still holds.
    if (summary.state === CloudCostState.Reading || summary.count > 0) {
      read.push(summary);

      if (summary.count > 0) {
        const currency: string = summary.currency.toUpperCase();
        byCurrency.set(currency, (byCurrency.get(currency) || 0) + 1);
      }
    }
  }

  totals.currency = (
    data.currency || getMostCommonCloudCurrency(byCurrency)
  ).toUpperCase();

  for (const summary of read) {
    // An account with nothing to save is in every currency.
    if (
      summary.count > 0 &&
      summary.currency.toUpperCase() !== totals.currency
    ) {
      totals.accountsInOtherCurrencies++;
      continue;
    }

    if (summary.state === CloudCostState.Reading) {
      totals.accountsRead++;
    }

    totals.count += summary.count;
    totals.monthlySavings += summary.monthlySavings;

    for (const [kind, entry] of Object.entries(summary.byKind)) {
      const total: CloudSavingsKindTotal = totals.byKind[
        kind as CloudSavingKind
      ] || { count: 0, monthlySavings: 0 };
      total.count += entry.count;
      total.monthlySavings = roundCost(
        total.monthlySavings + entry.monthlySavings,
      );
      totals.byKind[kind as CloudSavingKind] = total;
    }
  }

  totals.monthlySavings = roundCost(totals.monthlySavings);

  return totals;
}

/*
 * ---------------------------------------------------------------------------
 * Budgets
 * ---------------------------------------------------------------------------
 */

// The share of a budget an alert is raised at, by default: before it is all spent, and when it is.
export const CLOUD_BUDGET_DEFAULT_THRESHOLDS: Array<number> = [80, 100];

// A budget's month, as its alerts are kept apart by it: "2026-11".
export function toCloudBudgetMonth(date: Date): string {
  return date.toISOString().slice(0, 7);
}

/*
 * The thresholds a budget's spend has passed this month, the highest last:
 * each one an alert, once a month.
 */
export function getPassedCloudBudgetThresholds(data: {
  spent: number;
  amount: number;
  thresholds: Array<number>;
}): Array<number> {
  if (!Number.isFinite(data.amount) || data.amount <= 0) {
    return [];
  }

  const percent: number = (data.spent / data.amount) * 100;

  return Array.from(
    new Set(
      data.thresholds.filter((threshold: number): boolean => {
        return Number.isFinite(threshold) && threshold > 0;
      }),
    ),
  )
    .sort((a: number, b: number): number => {
      return a - b;
    })
    .filter((threshold: number): boolean => {
      return percent >= threshold;
    });
}

/*
 * A budget's thresholds as stored, read back: whole percents from 1 to 1000.
 * The lowest and highest share of a budget an alert may be raised at.
 */
export const CLOUD_BUDGET_THRESHOLD_MIN: number = 1;
export const CLOUD_BUDGET_THRESHOLD_MAX: number = 1000;

/*
 * What a person may write between the shares, in any language: a comma
 * (Persian's and Japanese's too), a semicolon or a space. A percent sign
 * after a share is how many write one, and is dropped.
 */
const THRESHOLD_SEPARATORS: ReadonlySet<string> = new Set<string>([
  ",",
  "\u060C",
  "\u3001",
  "\uFF0C",
  ";",
  "\u061B",
  " ",
  "\t",
  "\n",
  "\r",
]);
const PERCENT_SIGNS: ReadonlySet<string> = new Set<string>([
  "%",
  "\u066A",
  "\uFF05",
]);

// A digit as Latin: Persian, Arabic-Indic and full-width digits are read too.
function toLatinDigit(character: string): string {
  const code: number = character.codePointAt(0) || 0;

  for (const zero of [0x06f0, 0x0660, 0xff10]) {
    if (code >= zero && code <= zero + 9) {
      return String(code - zero);
    }
  }

  return character;
}

/*
 * The shares written in a budget's Alert At, as text, one per entry:
 * "50%, 90 ,100" is ["50", "90", "100"], and Persian "۵۰٪، ۹۰٪" the same.
 * One pass over the text, a character at a time.
 */
export function splitCloudBudgetThresholds(text: string): Array<string> {
  const entries: Array<string> = [];
  let current: string = "";

  for (const character of text) {
    if (THRESHOLD_SEPARATORS.has(character)) {
      if (current) {
        entries.push(current);
      }
      current = "";
      continue;
    }

    if (!PERCENT_SIGNS.has(character)) {
      current += toLatinDigit(character);
    }
  }

  if (current) {
    entries.push(current);
  }

  return entries;
}

// A share as written, as a whole percent - or null when it is not one.
function readCloudBudgetThreshold(entry: unknown): number | null {
  if (typeof entry !== "number" && typeof entry !== "string") {
    return null;
  }

  const text: string = String(entry).trim();
  const value: number = Math.round(Number(text));

  return text !== "" &&
    Number.isFinite(value) &&
    value >= CLOUD_BUDGET_THRESHOLD_MIN &&
    value <= CLOUD_BUDGET_THRESHOLD_MAX
    ? value
    : null;
}

export function readCloudBudgetThresholds(value: unknown): Array<number> {
  const raw: Array<unknown> = Array.isArray(value)
    ? value
    : typeof value === "string"
      ? splitCloudBudgetThresholds(value)
      : [];

  const thresholds: Array<number> = Array.from(
    new Set(
      raw
        .map((entry: unknown): number | null => {
          return readCloudBudgetThreshold(entry);
        })
        .filter((entry: number | null): entry is number => {
          return entry !== null;
        }),
    ),
  ).sort((a: number, b: number): number => {
    return a - b;
  });

  return thresholds.length > 0
    ? thresholds
    : [...CLOUD_BUDGET_DEFAULT_THRESHOLDS];
}

/*
 * Whether every share in a budget's Alert At, as typed, is a percent from 1
 * to 1000 - and there is one. The form says so before it is saved, rather
 * than the budget alerting at the defaults instead.
 */
export function isCloudBudgetThresholdsText(text: string): boolean {
  const entries: Array<string> = splitCloudBudgetThresholds(text);

  return (
    entries.length > 0 &&
    entries.every((entry: string): boolean => {
      return readCloudBudgetThreshold(entry) !== null;
    })
  );
}
