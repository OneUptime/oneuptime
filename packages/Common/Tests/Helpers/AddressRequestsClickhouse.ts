import GlobalCache, {
  CacheSetOptions,
  CacheStringEntry,
} from "../../Server/Infrastructure/GlobalCache";
import Redis from "../../Server/Infrastructure/Redis";
import { Statement } from "../../Server/Utils/AnalyticsDatabase/Statement";
import {
  ADDRESS_REQUESTS_BUCKET_CACHE_NAMESPACE,
  ADDRESS_REQUESTS_BUCKET_EXPIRES_IN_SECONDS,
  ADDRESS_REQUESTS_BUCKET_MS,
  AddressRequestsSource,
} from "../../Server/Utils/SecurityCase/StepChecks/Evidence/AddressRequestBuckets";
import OneUptimeDate from "../../Types/Date";
import { JSONObject } from "../../Types/JSON";
import { ADDRESS, AppRequest, MINUTE, at } from "./SecurityCaseStepChecks";
import { readStatementValues } from "./StatementEcho";
import { jest } from "@jest/globals";

/*
 * CLICKHOUSE, AS THE ADDRESS STEPS' STATEMENTS ASK IT (AddressRequests): a
 * source's requests - the app's server spans, or its access log lines -
 * held as a list, and each statement AddressRequests builds answered from
 * them the way ClickHouse counts them: the statement's own time ranges, end
 * included or not, read from its parameters; the moment it asks about and
 * the half hour it calls recent; the addresses it asks for, kept out of the
 * plan; by the quarter hour, or as one row. So a test drives the real
 * statements, and what they ask for is what is answered.
 *
 * A request reaches OneUptime at its own minute, or later (`arrivesAt`): a
 * line that arrives late is not there for a statement made before it. A
 * statement is made at the source's `nowMinute`.
 */

export interface StoredRequest extends AppRequest {
  // When it reached OneUptime, in minutes after the first detection; its own minute by default.
  arrivesAt?: number | undefined;
}

// A statement answered, with what it read.
export interface AnsweredStatement {
  statement: Statement;
  isByBucket: boolean;
  // It ran out of time: nothing was answered.
  isFailed: boolean;
  ranges: Array<{ start: Date; end: Date; isEndIncluded: boolean }>;
  since: Date | null;
  recentSince: Date | null;
  rows: Array<JSONObject>;
}

export interface FakeClickhouse {
  source: AddressRequestsSource;
  requests: Array<StoredRequest>;
  // When statements are made, in minutes after the first detection.
  nowMinute: number;
  answered: Array<AnsweredStatement>;
  // Each statement by the quarter hour fails, by its turn from 0, once: a read that ran out of time.
  failingBucketReads: Set<number>;
  // How long a read by the quarter hour takes, on the clock reads are timed by (Date.now).
  bucketReadMs: number;
  executeQuery: (statement: Statement) => Promise<never>;
}

const EPOCH: string = "1970-01-01 00:00:00.000000000";

// The clock reads are timed by, which a slow read moves on.
export const readClock: { ms: number } = { ms: 1_000_000 };

export function stubReadClock(): void {
  readClock.ms = 1_000_000;
  jest.spyOn(Date, "now").mockImplementation((): number => {
    return readClock.ms;
  });
}

function readTime(text: unknown): Date {
  return new Date(`${String(text).replace(" ", "T").slice(0, 23)}Z`);
}

function writeTime(time: Date | null): string {
  return time ? OneUptimeDate.toClickhouseDateTime64(time) : EPOCH;
}

function isThrough(
  request: StoredRequest,
  source: AddressRequestsSource,
): boolean {
  return (
    (request.status >= 200 && request.status < 400) ||
    request.status >= 500 ||
    (source === AddressRequestsSource.Spans &&
      request.status === 0 &&
      request.isFailed === true)
  );
}

// The row ClickHouse answers for these requests, ordered by time.
function aggregate(data: {
  list: Array<StoredRequest & { at: Date }>;
  source: AddressRequestsSource;
  since: Date | null;
  recentSince: Date | null;
}): JSONObject {
  const since: number = (data.since || new Date(0)).getTime();
  const afterSince: Array<StoredRequest & { at: Date }> = data.list.filter(
    (request: { at: Date }): boolean => {
      return request.at.getTime() > since;
    },
  );
  const through: Array<StoredRequest & { at: Date }> = data.list.filter(
    (request: StoredRequest): boolean => {
      return isThrough(request, data.source);
    },
  );
  const throughAfterSince: Array<StoredRequest & { at: Date }> =
    afterSince.filter((request: StoredRequest): boolean => {
      return isThrough(request, data.source);
    });

  return {
    total: String(data.list.length),
    firstSeen: writeTime(data.list[0]?.at || null),
    lastSeen: writeTime(data.list[data.list.length - 1]?.at || null),
    afterSince: String(afterSince.length),
    firstAfterSince: writeTime(afterSince[0]?.at || null),
    rejected: String(
      data.list.filter((request: StoredRequest): boolean => {
        return request.status >= 400 && request.status < 500;
      }).length,
    ),
    through: String(through.length),
    unknown: String(
      data.list.filter((request: StoredRequest): boolean => {
        return (
          request.status === 0 &&
          !(data.source === AddressRequestsSource.Spans && request.isFailed)
        );
      }).length,
    ),
    throughAfterSince: String(throughAfterSince.length),
    firstThroughAfterSince: writeTime(throughAfterSince[0]?.at || null),
    recent: String(
      data.recentSince
        ? data.list.filter((request: { at: Date }): boolean => {
            return request.at.getTime() >= data.recentSince!.getTime();
          }).length
        : 0,
    ),
    throughTraceIds: Array.from(
      new Set(
        through
          .map((request: StoredRequest): string => {
            return request.traceId || "";
          })
          .filter(Boolean),
      ),
    ).slice(0, 20),
  };
}

// A time range a statement reads: its start, whether its end is in it, its end.
const RANGE_PATTERN: string =
  "(?:startTime|time) >= \\{(p\\d+):DateTime64\\(9\\)\\} AND (?:startTime|time) (<=|<) \\{(p\\d+):DateTime64\\(9\\)\\}";

function readRanges(
  query: string,
  params: Record<string, unknown>,
): Array<{ start: Date; end: Date; isEndIncluded: boolean }> {
  const pattern: RegExp = new RegExp(RANGE_PATTERN, "g");
  const ranges: Array<{ start: Date; end: Date; isEndIncluded: boolean }> = [];
  let match: RegExpExecArray | null = pattern.exec(query);

  while (match) {
    ranges.push({
      start: readTime(params[match[1]!]),
      end: readTime(params[match[3]!]),
      isEndIncluded: match[2] === "<=",
    });
    match = pattern.exec(query);
  }

  return ranges;
}
const SINCE: RegExp =
  /(?:startTime|time) > \{(p\d+):DateTime64\(9\)\}\) AS afterSince/;
const RECENT: RegExp =
  /(?:startTime|time) >= \{(p\d+):DateTime64\(9\)\}\) AS recent/;

export function fakeClickhouse(data: {
  source: AddressRequestsSource;
  requests?: Array<StoredRequest>;
  nowMinute?: number;
}): FakeClickhouse {
  const clickhouse: FakeClickhouse = {
    source: data.source,
    requests: data.requests || [],
    nowMinute: data.nowMinute ?? 0,
    answered: [],
    failingBucketReads: new Set(),
    bucketReadMs: 0,
    executeQuery: async (statement: Statement): Promise<never> => {
      const params: Record<string, unknown> = statement.query_params;
      const ranges: Array<{ start: Date; end: Date; isEndIncluded: boolean }> =
        readRanges(statement.query, params);

      if (ranges.length === 0) {
        throw new Error(`Not a statement of an address's requests.`);
      }

      const sinceMatch: RegExpMatchArray | null = statement.query.match(SINCE);
      const recentMatch: RegExpMatchArray | null =
        statement.query.match(RECENT);
      const sinceTime: Date | null = sinceMatch
        ? readTime(params[sinceMatch[1]!])
        : null;
      const since: Date | null =
        sinceTime && sinceTime.getTime() > 0 ? sinceTime : null;
      const recentSince: Date | null = recentMatch
        ? readTime(params[recentMatch[1]!])
        : null;
      const isByBucket: boolean = statement.query.includes(
        "GROUP BY requestBucket",
      );
      // The overall bounds, then each stretch, when there are several.
      const stretches: Array<{
        start: Date;
        end: Date;
        isEndIncluded: boolean;
      }> = ranges.length > 1 ? ranges.slice(1) : ranges;
      // The addresses asked for: every text the statement compares, decoded.
      const asked: Set<string> = new Set(
        readStatementValues(statement).flatMap(
          (value: unknown): Array<string> => {
            return Array.isArray(value)
              ? value.filter((item: unknown): item is string => {
                  return typeof item === "string";
                })
              : [];
          },
        ),
      );

      if (isByBucket) {
        const turn: number = clickhouse.answered.filter(
          (answered: AnsweredStatement): boolean => {
            return answered.isByBucket;
          },
        ).length;

        readClock.ms += clickhouse.bucketReadMs;

        if (clickhouse.failingBucketReads.has(turn)) {
          clickhouse.failingBucketReads.delete(turn);
          clickhouse.answered.push({
            statement,
            isByBucket,
            isFailed: true,
            ranges: stretches,
            since,
            recentSince,
            rows: [],
          });
          throw new Error(
            "Timeout exceeded: elapsed 30.000 seconds, maximum: 30. (TIMEOUT_EXCEEDED)",
          );
        }
      }

      const nowMs: number = at(clickhouse.nowMinute).getTime();
      const inRange: Array<StoredRequest & { at: Date }> = clickhouse.requests
        .filter((request: StoredRequest): boolean => {
          return (
            asked.has(request.address || ADDRESS) &&
            at(request.arrivesAt ?? request.minute).getTime() <= nowMs
          );
        })
        .map((request: StoredRequest): StoredRequest & { at: Date } => {
          return { ...request, at: at(request.minute) };
        })
        .filter((request: { at: Date }): boolean => {
          const time: number = request.at.getTime();

          return stretches.some(
            (stretch: {
              start: Date;
              end: Date;
              isEndIncluded: boolean;
            }): boolean => {
              return (
                time >= stretch.start.getTime() &&
                (stretch.isEndIncluded
                  ? time <= stretch.end.getTime()
                  : time < stretch.end.getTime())
              );
            },
          );
        })
        .sort((left: { at: Date }, right: { at: Date }): number => {
          return left.at.getTime() - right.at.getTime();
        });
      let rows: Array<JSONObject>;

      if (isByBucket) {
        const byBucket: Map<
          number,
          Array<StoredRequest & { at: Date }>
        > = new Map();

        for (const request of inRange) {
          const bucket: number = Math.floor(
            request.at.getTime() / ADDRESS_REQUESTS_BUCKET_MS,
          );

          byBucket.set(bucket, [...(byBucket.get(bucket) || []), request]);
        }

        rows = Array.from(byBucket.entries()).map(
          ([bucket, list]: [
            number,
            Array<StoredRequest & { at: Date }>,
          ]): JSONObject => {
            return {
              requestBucket: String(bucket),
              ...aggregate({
                list,
                source: clickhouse.source,
                since,
                recentSince,
              }),
            };
          },
        );
      } else {
        rows = [
          aggregate({
            list: inRange,
            source: clickhouse.source,
            since,
            recentSince,
          }),
        ];
      }

      clickhouse.answered.push({
        statement,
        isByBucket,
        isFailed: false,
        ranges: stretches,
        since,
        recentSince,
        rows,
      });

      return {
        json: async (): Promise<{ data: Array<JSONObject> }> => {
          return { data: rows };
        },
      } as never;
    },
  };

  return clickhouse;
}

function minuteOf(time: Date): number {
  return (time.getTime() - at(0).getTime()) / MINUTE;
}

// What each statement by the quarter hour answered read, as minutes after the first detection: [from, to).
export function bucketReads(
  answered: Array<AnsweredStatement>,
): Array<[number, number]> {
  return answered
    .filter((statement: AnsweredStatement): boolean => {
      return statement.isByBucket && !statement.isFailed;
    })
    .map((statement: AnsweredStatement): [number, number] => {
      return [
        minuteOf(statement.ranges[0]!.start),
        minuteOf(statement.ranges[0]!.end),
      ];
    });
}

// The stretches each other statement read: [from, to, whether its end is in it].
export function rangeReads(
  answered: Array<AnsweredStatement>,
): Array<Array<[number, number, boolean]>> {
  return answered
    .filter((statement: AnsweredStatement): boolean => {
      return !statement.isByBucket;
    })
    .map((statement: AnsweredStatement): Array<[number, number, boolean]> => {
      return statement.ranges.map(
        (range: {
          start: Date;
          end: Date;
          isEndIncluded: boolean;
        }): [number, number, boolean] => {
          return [
            minuteOf(range.start),
            minuteOf(range.end),
            range.isEndIncluded,
          ];
        },
      );
    });
}

// The cache every worker shares, held in memory: what a test reads back, and whether it keeps anything.
export interface FakeCache {
  kept: Map<string, string>;
  isKeeping: boolean;
  isReadable: boolean;
}

export function stubAddressRequestsCache(): FakeCache {
  const cache: FakeCache = {
    kept: new Map(),
    isKeeping: true,
    isReadable: true,
  };

  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest
    .spyOn(GlobalCache, "getStrings")
    .mockImplementation(
      async (
        namespace: string,
        keys: Array<string>,
      ): Promise<Array<string | null>> => {
        if (!cache.isReadable) {
          throw new Error("Cache is not connected");
        }

        return keys.map((key: string): string | null => {
          return cache.kept.get(`${namespace}-${key}`) || null;
        });
      },
    );
  jest
    .spyOn(GlobalCache, "setStrings")
    .mockImplementation(
      async (
        namespace: string,
        entries: Array<CacheStringEntry>,
        options?: CacheSetOptions,
      ): Promise<void> => {
        if (!cache.isKeeping) {
          throw new Error(
            "OOM command not allowed when used memory > 'maxmemory'",
          );
        }

        if (
          namespace !== ADDRESS_REQUESTS_BUCKET_CACHE_NAMESPACE ||
          options?.expiresInSeconds !==
            ADDRESS_REQUESTS_BUCKET_EXPIRES_IN_SECONDS
        ) {
          throw new Error("Kept where, or for how long, the counts are not.");
        }

        for (const entry of entries) {
          cache.kept.set(`${namespace}-${entry.key}`, entry.value);
        }
      },
    );

  return cache;
}
