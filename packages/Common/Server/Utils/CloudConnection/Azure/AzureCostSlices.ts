import {
  addUtcDays,
  startOfUtcDay,
  startOfUtcMonth,
} from "../../../../Types/Cloud/CloudCost";
import { CloudCostBasis } from "../../../../Types/Cloud/CloudCostBasis";
import {
  AzureCostReadProgress,
  CloudConnectionPullState,
  CloudCostAccountOutcome,
  CloudCostRecord,
  CloudCostWrite,
  CloudReadBudgetSpent,
} from "../CloudConnectorTypes";
import { AzureCostReader, AzureCostThrottled } from "./AzureCostManagement";
import {
  AZURE_COST_MAX_PAGES,
  AzureCostType,
  getAzureCostWindowQpu,
  mergeAzureCostRecords,
  readAzureCosts,
} from "./AzureCosts";

/*
 * AN AZURE SUBSCRIPTION'S COSTS, READ A FEW DAYS AT A TIME (#12584).
 *
 * A subscription's costs are a query of each cost type over the read's
 * days (AzureCosts): daily, by resource and service, so a row for each
 * resource on each day, a page of rows at a time. A subscription of a
 * thousand resources is a thousand rows a day - some twenty pages of each
 * cost type over a first read's days - and Cost Management limits the
 * requests made of one subscription besides its tenant's query units: four
 * or five in quick succession, then 429 with
 * "x-ms-ratelimit-microsoft.costmanagement-entity-retry-after", a limit
 * Microsoft does not publish. One read of the connection (two minutes) got
 * about eight pages, was put off, and the next read asked the same eight
 * pages again: the subscription said Queued for ever, and spent its quota
 * on the same pages each time.
 *
 * So a subscription's read goes on where the last one stopped:
 *
 *   - its days are read newest first, a query at a time, each cost type in
 *     step with the other (the one further behind next, amortized cost
 *     first): a query answered in full is written and never asked again by
 *     this read, and where each type got to is kept between reads
 *     (CloudConnectionPullState.azureCostReads) once it is written;
 *   - a query asks for all the days left while that fits one read, so a
 *     small subscription is two queries, as before. One too large for a
 *     read - cut short with pages answered as the subscription's first of
 *     the read, or longer than AZURE_COST_MAX_PAGES - is asked again for
 *     half its days, and never across a calendar month, so each page costs
 *     one query unit instead of one for each month it touches. One that
 *     asked all the days it may and came back in a single page lets the
 *     next ask twice as many. The days a query asks for are the
 *     subscription's, kept between reads (azureCostQueryDays);
 *   - a read not begun yet reads a subscription whole or puts it off whole
 *     when both cost types are due, so a small one is never half read.
 *
 * A day too large for one query (more than AZURE_COST_MAX_PAGES pages)
 * cannot be read this way, and its subscription says so.
 */

// The most days one query asks for once a subscription's are split: a month.
export const AZURE_COST_MAX_QUERY_DAYS: number = 31;

/*
 * A read in progress whose last day is longer ago than this is begun
 * afresh: the connection's next whole read after it - a week back - still
 * reaches that day, so no day between is missed.
 */
export const AZURE_COST_READ_MEMORY_MS: number = 6 * 24 * 60 * 60 * 1000;

const DAY_MS: number = 24 * 60 * 60 * 1000;

// The cost types in the order a read asks for them when level.
const AZURE_COST_TYPES: ReadonlyArray<AzureCostType> = [
  "AmortizedCost",
  "ActualCost",
];

// What each cost type brings: actual cost is billed; amortized is amortized and net.
const AZURE_COST_TYPE_BASES: Readonly<
  Record<AzureCostType, ReadonlyArray<CloudCostBasis>>
> = {
  AmortizedCost: [CloudCostBasis.Amortized, CloudCostBasis.Net],
  ActualCost: [CloudCostBasis.Billed],
};

// Days, from the first to before the last: [start, end).
export interface AzureCostSpan {
  start: Date;
  end: Date;
}

export function getAzureCostSpanDays(span: AzureCostSpan): number {
  return Math.round((span.end.getTime() - span.start.getTime()) / DAY_MS);
}

function isSameSpan(one: AzureCostSpan, other: AzureCostSpan): boolean {
  return (
    one.start.getTime() === other.start.getTime() &&
    one.end.getTime() === other.end.getTime()
  );
}

function isUtcMidnight(date: Date): boolean {
  return (
    Number.isFinite(date.getTime()) &&
    date.getTime() === startOfUtcDay(date).getTime()
  );
}

// A new read of a subscription's costs over the window: nothing read yet.
export function startAzureCostRead(data: {
  window: AzureCostSpan;
  // Whether its actual cost is read too: once a day (isAzureActualCostDue).
  actual: boolean;
}): AzureCostReadProgress {
  const end: string = data.window.end.toISOString();

  return {
    start: data.window.start.toISOString(),
    end,
    amortizedFrom: end,
    ...(data.actual ? { actualFrom: end } : {}),
  };
}

// Whether every cost type of a read has all its days read.
export function isAzureCostReadDone(read: AzureCostReadProgress): boolean {
  const start: number = Date.parse(read.start);

  return (
    Date.parse(read.amortizedFrom) <= start &&
    (read.actualFrom === undefined || Date.parse(read.actualFrom) <= start)
  );
}

/*
 * A read in progress as the connection kept it - JSON, so anything: null
 * when it is not one (days that are not UTC midnights, a type read past
 * its days), when it has nothing left to read, or when its last day is
 * longer ago than AZURE_COST_READ_MEMORY_MS.
 */
export function readAzureCostProgress(
  value: unknown,
  now: Date,
): AzureCostReadProgress | null {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const kept: Record<string, unknown> = value as Record<string, unknown>;
  const dateOf: (field: string) => Date | null = (
    field: string,
  ): Date | null => {
    const text: unknown = kept[field];

    if (typeof text !== "string") {
      return null;
    }

    const date: Date = new Date(text);

    return isUtcMidnight(date) ? date : null;
  };
  const start: Date | null = dateOf("start");
  const end: Date | null = dateOf("end");
  const amortizedFrom: Date | null = dateOf("amortizedFrom");
  const hasActual: boolean =
    kept["actualFrom"] !== undefined && kept["actualFrom"] !== null;
  const actualFrom: Date | null = hasActual ? dateOf("actualFrom") : null;

  if (!start || !end || !amortizedFrom || start >= end) {
    return null;
  }

  const isWithin: (date: Date) => boolean = (date: Date): boolean => {
    return date >= start && date <= end;
  };

  if (
    !isWithin(amortizedFrom) ||
    (hasActual && (!actualFrom || !isWithin(actualFrom))) ||
    now.getTime() - end.getTime() > AZURE_COST_READ_MEMORY_MS
  ) {
    return null;
  }

  const read: AzureCostReadProgress = {
    start: start.toISOString(),
    end: end.toISOString(),
    amortizedFrom: amortizedFrom.toISOString(),
    ...(actualFrom ? { actualFrom: actualFrom.toISOString() } : {}),
  };

  return isAzureCostReadDone(read) ? null : read;
}

/*
 * The days a query of a subscription asks for, as the connection kept
 * them: a whole number of days up to a month; undefined - all the days
 * left - for anything else.
 */
export function readAzureCostQueryDays(value: unknown): number | undefined {
  if (
    typeof value !== "number" ||
    !Number.isInteger(value) ||
    value < 1 ||
    value > AZURE_COST_MAX_QUERY_DAYS
  ) {
    return undefined;
  }

  return value;
}

/*
 * What the connection keeps of its subscriptions' reads: each one's read
 * in progress, and the days one of its queries asks for (lower case ids).
 */
export interface AzureCostMemory {
  reads: Record<string, AzureCostReadProgress>;
  queryDays: Record<string, number>;
}

/*
 * The reads in progress and query days the connection kept, for the
 * subscriptions it reads costs of now: one that left is forgotten, and so
 * is anything kept that is not what it should be.
 */
export function readAzureCostMemory(data: {
  state: CloudConnectionPullState;
  // Every subscription the connection reads costs of, not only this read's.
  subscriptionIds: Array<string>;
  now: Date;
}): AzureCostMemory {
  const known: Set<string> = new Set<string>(
    data.subscriptionIds.map((subscriptionId: string): string => {
      return subscriptionId.toLowerCase();
    }),
  );
  const memory: AzureCostMemory = { reads: {}, queryDays: {} };
  const reads: unknown = data.state.azureCostReads;
  const queryDays: unknown = data.state.azureCostQueryDays;

  if (reads && typeof reads === "object" && !Array.isArray(reads)) {
    for (const [key, value] of Object.entries(reads)) {
      const read: AzureCostReadProgress | null = readAzureCostProgress(
        value,
        data.now,
      );

      if (read && known.has(key.toLowerCase())) {
        memory.reads[key.toLowerCase()] = read;
      }
    }
  }

  if (queryDays && typeof queryDays === "object" && !Array.isArray(queryDays)) {
    for (const [key, value] of Object.entries(queryDays)) {
      const days: number | undefined = readAzureCostQueryDays(value);

      if (days !== undefined && known.has(key.toLowerCase())) {
        memory.queryDays[key.toLowerCase()] = days;
      }
    }
  }

  return memory;
}

/*
 * How much of a read is done, from 0 to 1: the days read of each cost type
 * it reads, over all of them.
 */
export function getAzureCostReadShare(read: AzureCostReadProgress): number {
  const start: number = Date.parse(read.start);
  const end: number = Date.parse(read.end);
  const froms: Array<string> = [read.amortizedFrom];

  if (read.actualFrom !== undefined) {
    froms.push(read.actualFrom);
  }

  if (!(end > start)) {
    return 1;
  }

  const done: number = froms.reduce((sum: number, from: string): number => {
    return sum + Math.min(end - start, Math.max(0, end - Date.parse(from)));
  }, 0);

  return done / (froms.length * (end - start));
}

/*
 * The cost type a read asks for next: the one whose newest day not read
 * yet is the newest - so the two are read in step, the newest days first
 * - amortized cost first when level; null once each has all its days.
 */
export function getNextAzureCostType(
  read: AzureCostReadProgress,
): AzureCostType | null {
  let next: AzureCostType | null = null;
  let nextFrom: number = Date.parse(read.start);

  for (const type of AZURE_COST_TYPES) {
    const from: string | undefined =
      type === "AmortizedCost" ? read.amortizedFrom : read.actualFrom;

    if (from !== undefined && Date.parse(from) > nextFrom) {
      next = type;
      nextFrom = Date.parse(from);
    }
  }

  return next;
}

/*
 * The days the next query of a cost type asks for: the newest not read
 * yet - every one left, while the subscription's queries take all of them
 * (queryDays undefined); else at most queryDays of them, within the
 * calendar month of the newest, so each page costs one query unit.
 */
export function planAzureCostSlice(data: {
  // The read's first day, and the first day already read of this type.
  start: Date;
  from: Date;
  queryDays: number | undefined;
}): AzureCostSpan {
  if (data.queryDays === undefined) {
    return { start: data.start, end: data.from };
  }

  const monthStart: Date = startOfUtcMonth(addUtcDays(data.from, -1));
  const daysBack: Date = addUtcDays(data.from, -Math.max(1, data.queryDays));

  return {
    start: new Date(
      Math.max(data.start.getTime(), monthStart.getTime(), daysBack.getTime()),
    ),
    end: data.from,
  };
}

// The days a query asks once one of `days` was too large: half, a day at least.
export function halveAzureCostQueryDays(days: number): number {
  return Math.max(1, Math.min(AZURE_COST_MAX_QUERY_DAYS, Math.floor(days / 2)));
}

/*
 * The days a query asks once one came back in a single page: twice as
 * many, or all the days left again past a month. A subscription whose
 * queries take all the days left stays so.
 */
export function growAzureCostQueryDays(
  queryDays: number | undefined,
): number | undefined {
  if (queryDays === undefined) {
    return undefined;
  }

  const grown: number = queryDays * 2;

  return grown > AZURE_COST_MAX_QUERY_DAYS ? undefined : grown;
}

/*
 * A subscription's read as the lane takes it, once all its days are read:
 * one write over all its days is said as a read was before - its window
 * when not the one the read was asked for, its bases when not all three -
 * and anything else as each write, read over more than one read.
 */
export function describeAzureCostWrites(data: {
  writes: Array<CloudCostWrite>;
  read: AzureCostReadProgress;
  asked: AzureCostSpan;
}): Pick<CloudCostAccountOutcome, "window" | "bases" | "writes"> {
  const window: AzureCostSpan = {
    start: new Date(data.read.start),
    end: new Date(data.read.end),
  };
  const only: CloudCostWrite | undefined =
    data.writes.length === 1 ? data.writes[0] : undefined;

  if (!only || !isSameSpan(only.window, window)) {
    return { writes: data.writes };
  }

  return {
    ...(isSameSpan(window, data.asked) ? {} : { window }),
    ...(only.bases ? { bases: only.bases } : {}),
  };
}

// Why a subscription's read stopped before its last day, when it did.
export type AzureCostReadStop =
  // Cost Management's limits, or the read's own, put the rest off until then.
  | { kind: "putOff"; until: Date }
  // Cost Management refused or failed: the connector says why.
  | { kind: "failed"; error: unknown }
  // A query that cannot be read this way: why, in words to act on.
  | { kind: "unreadable"; message: string };

export interface AzureSubscriptionCostsRead {
  // Where its read got to, done or not.
  progress: AzureCostReadProgress;
  isDone: boolean;
  // The days a query of it asks for from now on.
  queryDays: number | undefined;
  // What this read brought in full: one record per day, resource, service and currency.
  records: Array<CloudCostRecord>;
  // The days each cost type was read over in full, with the bases each brought.
  writes: Array<CloudCostWrite>;
  stop?: AzureCostReadStop | undefined;
}

/*
 * As much of one subscription's read as this read of the connection
 * takes: its days not read yet, newest first, a query at a time at the
 * pace the tenant's quotas allow (AzureCostManagement), until all are
 * read, or Cost Management's limits or the read's own put the rest off,
 * or a query fails. What was read in full is handed back to be written,
 * with where the read got to.
 */
export async function readAzureSubscriptionCosts(data: {
  costs: AzureCostReader;
  subscriptionId: string;
  read: AzureCostReadProgress;
  // Not begun: read whole or put off whole when both types are due.
  isNew: boolean;
  queryDays: number | undefined;
  // A resource's id (as getCloudCostResourceKey keeps it) -> its Region.
  regionsByResource: Map<string, string>;
}): Promise<AzureSubscriptionCostsRead> {
  const start: Date = new Date(data.read.start);
  const progress: AzureCostReadProgress = { ...data.read };
  // The days of each type this read brought in full: newest first, so one span.
  const spans: Partial<Record<AzureCostType, AzureCostSpan>> = {};
  const records: Record<AzureCostType, Array<CloudCostRecord>> = {
    AmortizedCost: [],
    ActualCost: [],
  };
  const scope: string = `/subscriptions/${encodeURIComponent(
    data.subscriptionId,
  )}`;
  let queryDays: number | undefined = data.queryDays;

  const fromOf: (type: AzureCostType) => Date = (type: AzureCostType): Date => {
    return new Date(
      type === "AmortizedCost" ? progress.amortizedFrom : progress.actualFrom!,
    );
  };

  const finish: (stop?: AzureCostReadStop) => AzureSubscriptionCostsRead = (
    stop?: AzureCostReadStop,
  ): AzureSubscriptionCostsRead => {
    const amortized: AzureCostSpan | undefined = spans.AmortizedCost;
    const actual: AzureCostSpan | undefined = spans.ActualCost;
    const writes: Array<CloudCostWrite> = [];

    if (amortized && actual && isSameSpan(amortized, actual)) {
      // Both types over the same days: every basis.
      writes.push({ window: amortized });
    } else {
      for (const type of AZURE_COST_TYPES) {
        const span: AzureCostSpan | undefined = spans[type];

        if (span) {
          writes.push({
            window: span,
            bases: [...AZURE_COST_TYPE_BASES[type]],
          });
        }
      }
    }

    return {
      progress: { ...progress },
      isDone: isAzureCostReadDone(progress),
      queryDays,
      records: mergeAzureCostRecords({
        amortized: records.AmortizedCost,
        actual:
          progress.actualFrom !== undefined ? records.ActualCost : undefined,
      }),
      writes,
      ...(stop ? { stop } : {}),
    };
  };

  /*
   * Both types due on a read not begun: read whole or put off whole - one
   * whose first two queries would not both fit the tenant's quotas before
   * the read's time is up waits, rather than spending its amortized query
   * and leaving its actual one for the next read.
   */
  if (data.isNew && progress.actualFrom !== undefined) {
    const qpu: number =
      getAzureCostWindowQpu(
        planAzureCostSlice({ start, from: fromOf("AmortizedCost"), queryDays }),
      ) +
      getAzureCostWindowQpu(
        planAzureCostSlice({ start, from: fromOf("ActualCost"), queryDays }),
      );
    const fitsAtMs: number = data.costs.whenFits({ qpu, scope });

    if (fitsAtMs > data.costs.getDeadlineMs()) {
      return finish({ kind: "putOff", until: new Date(fitsAtMs) });
    }
  }

  // Whether no query of this subscription was answered yet this read.
  let isFirstQuery: boolean = true;

  for (;;) {
    const type: AzureCostType | null = getNextAzureCostType(progress);

    if (!type) {
      return finish();
    }

    const from: Date = fromOf(type);
    const slice: AzureCostSpan = planAzureCostSlice({
      start,
      from,
      queryDays,
    });
    const days: number = getAzureCostSpanDays(slice);
    const pagesBefore: number = data.costs.getAnsweredPages();
    let answer: { records: Array<CloudCostRecord>; complete: boolean };

    try {
      answer = await readAzureCosts({
        costs: data.costs,
        subscriptionId: data.subscriptionId,
        start: slice.start,
        end: slice.end,
        regionsByResource: data.regionsByResource,
        type,
      });
    } catch (error) {
      if (
        error instanceof AzureCostThrottled ||
        error instanceof CloudReadBudgetSpent
      ) {
        /*
         * Cut short with pages answered, as the subscription's first query
         * of the read: more than a read takes, so the next asks half its
         * days. One cut short later had its read's time spent before it.
         */
        if (
          isFirstQuery &&
          data.costs.getAnsweredPages() > pagesBefore &&
          days > 1
        ) {
          queryDays = halveAzureCostQueryDays(days);
        }

        // Cost Management's limits put it off until their time; the read's own, until the next read.
        return finish({
          kind: "putOff",
          until:
            error instanceof AzureCostThrottled
              ? error.retryAt
              : new Date(data.costs.clock.nowMs()),
        });
      }

      return finish({ kind: "failed", error });
    }

    const pages: number = data.costs.getAnsweredPages() - pagesBefore;

    isFirstQuery = false;

    if (!answer.complete) {
      // Short of its page limit: a next page on another host, never asked.
      if (pages < AZURE_COST_MAX_PAGES) {
        return finish({
          kind: "unreadable",
          message:
            "Cost Management gave the subscription's next page of costs on another host, which OneUptime never asks: it keeps the costs it had.",
        });
      }

      if (days <= 1) {
        return finish({
          kind: "unreadable",
          message: `One day of the subscription's costs is more than ${AZURE_COST_MAX_PAGES} pages, more than one query of Cost Management reads: it keeps the costs it had.`,
        });
      }

      // The same days again at once, in smaller queries.
      queryDays = halveAzureCostQueryDays(days);
      continue;
    }

    records[type].push(...answer.records);
    spans[type] = { start: slice.start, end: spans[type]?.end || from };

    if (type === "AmortizedCost") {
      progress.amortizedFrom = slice.start.toISOString();
    } else {
      progress.actualFrom = slice.start.toISOString();
    }

    /*
     * Every day it may ask, in a single page: the next query may ask
     * twice as many. One cut shorter by a month's start says nothing of
     * them.
     */
    if (pages <= 1 && queryDays !== undefined && days >= queryDays) {
      queryDays = growAzureCostQueryDays(queryDays);
    }
  }
}
