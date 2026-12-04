import Redis, { ClientType } from "../Infrastructure/Redis";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
} from "../Utils/Express";
import logger from "../Utils/Logger";
import ClientRateLimitCounter, {
  ClientRateLimitRefusal,
  FixedRateLimitCounterSpec,
} from "../Utils/RateLimit/ClientRateLimitCounter";
import TooManyRequestsException from "../../Types/Exception/TooManyRequestsException";
import ObjectID from "../../Types/ObjectID";

/*
 * RATE LIMITS FOR THE PROMETHEUS- AND LOKI-COMPATIBLE QUERY APIS (issue
 * #7700).
 *
 * Grafana reads OneUptime through these: every panel of every open
 * dashboard, on every refresh, plus the label lookups of its query editors.
 * Each query is held to its own limits (the PromQL and LogQL engines' rows,
 * samples, series, steps and time), but nothing held how many a project
 * sends: a dashboard left open on a wall with forty panels refreshing every
 * five seconds is 480 queries a minute, and a script in a loop is as many
 * as it likes.
 *
 * Counters per project and API, in fixed windows of a minute
 * (ClientRateLimitCounter.countFixed): the queries are the project's, read
 * with its keys, so the project is what is counted - many people, and many
 * dashboards, read one project's telemetry. 1,200 queries a minute by
 * default (COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE), twenty a second, far
 * above what a team's dashboards ask. A refused query is answered 429 with
 * Retry-After, in the API's own shape (Prometheus' error envelope, Loki's
 * plain text), and Grafana shows that panel's error until the window ends.
 *
 * Every request is counted, a refused one included, so a client that keeps
 * asking keeps its window pinned rather than being handed a fresh one.
 *
 * A QUERY ANSWERED FROM WHAT WAS KEPT IS A REQUEST, NOT A QUERY (#12690).
 * query and query_range keep their answers for a few seconds
 * (CompatibleQueryAnswerCache), and a kept answer costs one Valkey read:
 * nothing is read from ClickHouse and nothing is evaluated. Three viewers
 * of a forty-panel dashboard refreshing every five seconds send 1,440
 * queries a minute, about 160 of them worked out (each panel's window moves
 * to its next slot every 15 seconds); counted alike, the third viewer was
 * refused. So each project and API is counted twice a minute:
 *
 *   - its queries, 1,200 by default: the requests that are worked out,
 *     which is every request but a query answered from what was kept - a
 *     label, series or metadata lookup, a log query, a query whose answer
 *     is not kept yet. query and query_range count theirs where they work
 *     one out (countQuery, from inside the work an answer is kept from, so
 *     identical requests that one pod answers with one evaluation are one
 *     query); every other route counts its own here, with its request.
 *   - its requests, every one, COMPATIBLE_QUERY_REQUESTS_PER_QUERY times as
 *     many (12,000 by default), so a client looping on one kept answer is
 *     still held, and refused before that answer is read.
 *
 * THIS FAILS OPEN. When Valkey cannot be reached, queries are let through
 * with a throttled warning: each is still held to its engine's limits, and
 * refusing every dashboard during a blip would cost far more than the
 * limit saves.
 */

export enum CompatibleQueryApi {
  Prometheus = "prometheus",
  Loki = "loki",
}

export const COMPATIBLE_QUERY_WINDOW_SECONDS: number = 60;

// A project's queries a minute, per API: the requests that are worked out.
export const COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE: number = 1200;

// A project's requests a minute, per API, for each query it may send.
export const COMPATIBLE_QUERY_REQUESTS_PER_QUERY: number = 10;

export const COMPATIBLE_QUERY_DEFAULT_REQUEST_LIMIT_PER_MINUTE: number =
  COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE *
  COMPATIBLE_QUERY_REQUESTS_PER_QUERY;

/*
 * What a request is counted as: every one is a request, and one that is
 * worked out (not answered from what was kept) is a query as well.
 */
export enum CompatibleQueryCount {
  Request = "request",
  Query = "query",
}

const KEY_PREFIX: string = "compatquery:rl:";

/*
 * Keys outlive their window by one full window, so a request landing on a
 * boundary cannot read a key reclaimed mid-window.
 */
const TTL_MULTIPLIER: number = 2;

const COUNTER_UNAVAILABLE_LOG_INTERVAL_MS: number = 60 * 1000;

export enum CompatibleQueryRateLimitOutcome {
  Allowed = "allowed",
  RateLimited = "rate-limited",
  CounterUnavailable = "counter-unavailable",
  // The request names no project: not counted; its route refuses it.
  NotCounted = "not-counted",
}

export interface CompatibleQueryRateLimitDecision {
  outcome: CompatibleQueryRateLimitOutcome;
  retryAfterSeconds?: number | undefined;
  isFirstRejectionInWindow?: boolean | undefined;
  // The count that refused it.
  refusedCount?: CompatibleQueryCount | undefined;
}

// What a refused query is told, in the API's own shape.
export type CompatibleQueryRefusal = (data: {
  req: ExpressRequest;
  res: ExpressResponse;
  message: string;
}) => void;

export const COMPATIBLE_QUERY_TOO_MANY_MESSAGE: string =
  "This project sent more queries this minute than OneUptime answers. Wait for the next minute, or refresh dashboards less often.";

/*
 * A query the project may not have worked out this minute (countQuery).
 * Thrown from inside the work an answer is kept from, where there is no
 * response to write on, so it carries when to come back; the API answers
 * it with answerRefusal, in its own shape.
 */
export class CompatibleQueryRateLimitedException extends TooManyRequestsException {
  public readonly retryAfterSeconds: number;

  public constructor(retryAfterSeconds: number) {
    super(COMPATIBLE_QUERY_TOO_MANY_MESSAGE);
    this.retryAfterSeconds = retryAfterSeconds;
  }
}

// One count of a request: its counter, and what it counts.
interface CountedAs {
  count: CompatibleQueryCount;
  spec: FixedRateLimitCounterSpec<string>;
}

const readLimit: () => number = (): number => {
  const raw: string | undefined =
    process.env["COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE"];
  const parsed: number = raw ? parseInt(raw, 10) : NaN;

  return Number.isFinite(parsed) && parsed > 0
    ? parsed
    : COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE;
};

export default class CompatibleQueryRateLimit {
  private static counterUnavailableLastLoggedAt: number = 0;

  // The limit in force, a minute's queries per project.
  public static getLimitPerMinute(): number {
    return readLimit();
  }

  // A minute's requests per project: as many for each query it may send.
  public static getRequestLimitPerMinute(): number {
    return readLimit() * COMPATIBLE_QUERY_REQUESTS_PER_QUERY;
  }

  /*
   * The project the request is counted for, or null when it names none.
   * Lowercased, and only ever a UUID: never a caller's text in a key.
   */
  public static resolveProjectKey(req: ExpressRequest): string | null {
    return CompatibleQueryRateLimit.projectKeyOf(
      (req as OneUptimeRequest).tenantId,
    );
  }

  // The key a project is counted under, as resolveProjectKey reads it.
  public static projectKeyOf(
    projectId: ObjectID | null | undefined,
  ): string | null {
    if (!projectId) {
      return null;
    }

    const key: string = projectId.toString().toLowerCase();

    return ObjectID.isValidUUID(key) ? key : null;
  }

  public static getSecondsUntilWindowEnd(nowMs: number = Date.now()): number {
    const windowMs: number = COMPATIBLE_QUERY_WINDOW_SECONDS * 1000;
    return Math.max(1, Math.ceil((windowMs - (nowMs % windowMs)) / 1000));
  }

  /*
   * Counts one request of the project to the API as what it is - a
   * request, a query, or by default both - in one round trip, and decides.
   */
  public static async consume(data: {
    api: CompatibleQueryApi;
    projectKey: string | null;
    counts?: Array<CompatibleQueryCount> | undefined;
  }): Promise<CompatibleQueryRateLimitDecision> {
    if (!data.projectKey) {
      return { outcome: CompatibleQueryRateLimitOutcome.NotCounted };
    }

    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return { outcome: CompatibleQueryRateLimitOutcome.CounterUnavailable };
    }

    const windowIndex: number = Math.floor(
      Date.now() / (COMPATIBLE_QUERY_WINDOW_SECONDS * 1000),
    );
    const projectKey: string = data.projectKey;
    const counters: Array<CountedAs> = (
      data.counts || [CompatibleQueryCount.Request, CompatibleQueryCount.Query]
    ).map((count: CompatibleQueryCount): CountedAs => {
      return CompatibleQueryRateLimit.counterOf({
        api: data.api,
        count,
        projectKey,
        windowIndex,
      });
    });

    try {
      const refusal: ClientRateLimitRefusal<string> | null =
        await ClientRateLimitCounter.countFixed<string>({
          redis: client,
          ttlSeconds: COMPATIBLE_QUERY_WINDOW_SECONDS * TTL_MULTIPLIER,
          counters: counters.map(
            (counter: CountedAs): FixedRateLimitCounterSpec<string> => {
              return counter.spec;
            },
          ),
        });

      if (!refusal) {
        return { outcome: CompatibleQueryRateLimitOutcome.Allowed };
      }

      return {
        outcome: CompatibleQueryRateLimitOutcome.RateLimited,
        retryAfterSeconds: CompatibleQueryRateLimit.getSecondsUntilWindowEnd(),
        isFirstRejectionInWindow: refusal.isFirstRefusalInWindow,
        refusedCount: counters.find((counter: CountedAs): boolean => {
          return counter.spec.scope === refusal.scope;
        })?.count,
      };
    } catch (err) {
      CompatibleQueryRateLimit.logCounterUnavailable(err);
      return { outcome: CompatibleQueryRateLimitOutcome.CounterUnavailable };
    }
  }

  /*
   * Counts a query that query or query_range works out - its answer was
   * not kept - and throws CompatibleQueryRateLimitedException when the
   * project has had its queries this minute. The request was counted by
   * the route's middleware (getMiddleware with countsQueryInRoute). Fails
   * open, as the middleware does.
   */
  public static async countQuery(data: {
    api: CompatibleQueryApi;
    projectId: ObjectID;
  }): Promise<void> {
    const projectKey: string | null = CompatibleQueryRateLimit.projectKeyOf(
      data.projectId,
    );
    const decision: CompatibleQueryRateLimitDecision =
      await CompatibleQueryRateLimit.consume({
        api: data.api,
        projectKey,
        counts: [CompatibleQueryCount.Query],
      });

    if (decision.outcome === CompatibleQueryRateLimitOutcome.RateLimited) {
      CompatibleQueryRateLimit.logRefusal({
        api: data.api,
        projectKey,
        decision,
      });

      throw new CompatibleQueryRateLimitedException(
        decision.retryAfterSeconds ||
          CompatibleQueryRateLimit.getSecondsUntilWindowEnd(),
      );
    }

    if (
      decision.outcome === CompatibleQueryRateLimitOutcome.CounterUnavailable
    ) {
      CompatibleQueryRateLimit.logCounterUnavailable();
    }
  }

  // Answers a refused request: Retry-After, then the API's own refusal.
  public static answerRefusal(data: {
    req: ExpressRequest;
    res: ExpressResponse;
    retryAfterSeconds: number | undefined;
    refuse: CompatibleQueryRefusal;
  }): void {
    if (data.retryAfterSeconds) {
      data.res.setHeader("Retry-After", String(data.retryAfterSeconds));
    }

    data.refuse({
      req: data.req,
      res: data.res,
      message: COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
    });
  }

  // A count's counter: a query's is the one counted before #12690.
  private static counterOf(data: {
    api: CompatibleQueryApi;
    count: CompatibleQueryCount;
    projectKey: string;
    windowIndex: number;
  }): CountedAs {
    if (data.count === CompatibleQueryCount.Query) {
      return {
        count: data.count,
        spec: {
          scope: data.api,
          key: `${KEY_PREFIX}${data.api}:p:${data.projectKey}:${data.windowIndex}`,
          limit: CompatibleQueryRateLimit.getLimitPerMinute(),
        },
      };
    }

    return {
      count: data.count,
      spec: {
        scope: `${data.api}_requests`,
        key: `${KEY_PREFIX}${data.api}:requests:p:${data.projectKey}:${data.windowIndex}`,
        limit: CompatibleQueryRateLimit.getRequestLimitPerMinute(),
      },
    };
  }

  // The first refusal of a project's window, once.
  private static logRefusal(data: {
    api: CompatibleQueryApi;
    projectKey: string | null;
    decision: CompatibleQueryRateLimitDecision;
  }): void {
    if (!data.decision.isFirstRejectionInWindow) {
      return;
    }

    const over: string =
      data.decision.refusedCount === CompatibleQueryCount.Request
        ? `${CompatibleQueryRateLimit.getRequestLimitPerMinute()} requests`
        : `${CompatibleQueryRateLimit.getLimitPerMinute()} queries worked out`;

    logger.warn(
      `CompatibleQueryRateLimit: refused ${data.api} queries from project ${data.projectKey} for the rest of this minute: more than ${over}`,
    );
  }

  private static logCounterUnavailable(err?: unknown): void {
    const nowMs: number = Date.now();

    if (
      nowMs - CompatibleQueryRateLimit.counterUnavailableLastLoggedAt <
      COUNTER_UNAVAILABLE_LOG_INTERVAL_MS
    ) {
      return;
    }

    CompatibleQueryRateLimit.counterUnavailableLastLoggedAt = nowMs;
    logger.warn(
      "CompatibleQueryRateLimit: rate limit counter unavailable, allowing queries unthrottled",
    );

    if (err) {
      logger.warn(err);
    }
  }

  /*
   * Express middleware for one API. Register after the user middleware
   * (the counter is the request's project) and before the handler, so a
   * flood is refused before it reads a row.
   *
   * countsQueryInRoute is for query and query_range, which keep their
   * answers: the request alone is counted here, and the route counts a
   * query when it works one out (countQuery). Every other route is a
   * query each time, counted here with its request.
   */
  public static getMiddleware(data: {
    api: CompatibleQueryApi;
    refuse: CompatibleQueryRefusal;
    countsQueryInRoute?: boolean | undefined;
  }): (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ) => Promise<void> {
    const counts: Array<CompatibleQueryCount> = data.countsQueryInRoute
      ? [CompatibleQueryCount.Request]
      : [CompatibleQueryCount.Request, CompatibleQueryCount.Query];

    return async (
      req: ExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ): Promise<void> => {
      const projectKey: string | null =
        CompatibleQueryRateLimit.resolveProjectKey(req);
      const decision: CompatibleQueryRateLimitDecision =
        await CompatibleQueryRateLimit.consume({
          api: data.api,
          projectKey,
          counts,
        });

      if (decision.outcome === CompatibleQueryRateLimitOutcome.RateLimited) {
        CompatibleQueryRateLimit.logRefusal({
          api: data.api,
          projectKey,
          decision,
        });

        return CompatibleQueryRateLimit.answerRefusal({
          req,
          res,
          retryAfterSeconds: decision.retryAfterSeconds,
          refuse: data.refuse,
        });
      }

      if (
        decision.outcome === CompatibleQueryRateLimitOutcome.CounterUnavailable
      ) {
        CompatibleQueryRateLimit.logCounterUnavailable();
      }

      next();
    };
  }
}
