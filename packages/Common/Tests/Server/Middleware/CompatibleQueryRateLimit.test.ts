import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";

/*
 * THE RATE OF A PROJECT'S QUERIES TO THE PROMETHEUS- AND LOKI-COMPATIBLE
 * APIS (issues #7700 and #12690). Pinned here:
 *
 *   - each project's requests are counted per API in fixed one-minute
 *     windows twice: as requests, every one, 12,000 by default; and as
 *     queries, the ones worked out, 1,200 by default
 *     (COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE, the requests ten times it);
 *   - a lookup is a query each time, counted with its request in one round
 *     trip; query and query_range count the request in the middleware and
 *     a query only where they work one out (countQuery), so answers kept
 *     for a few seconds spend requests, not queries;
 *   - past either limit a request is refused, with Retry-After - the
 *     seconds left in the window - in the API's own shape;
 *   - one project's count never refuses another's, and Prometheus' never
 *     Loki's;
 *   - a request that names no project is not counted; a Valkey that cannot
 *     count lets every query through, with one warning a minute.
 */

jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: jest.fn(),
      isConnected: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

import Redis from "../../../Server/Infrastructure/Redis";
import logger from "../../../Server/Utils/Logger";
import CompatibleQueryRateLimit, {
  COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE,
  COMPATIBLE_QUERY_DEFAULT_REQUEST_LIMIT_PER_MINUTE,
  COMPATIBLE_QUERY_REQUESTS_PER_QUERY,
  COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
  CompatibleQueryApi,
  CompatibleQueryCount,
  CompatibleQueryRateLimitDecision,
  CompatibleQueryRateLimitedException,
  CompatibleQueryRateLimitOutcome,
} from "../../../Server/Middleware/CompatibleQueryRateLimit";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import TooManyRequestsException from "../../../Types/Exception/TooManyRequestsException";
import ObjectID from "../../../Types/ObjectID";
import FakeCounterRedis, {
  FakeCounterCommand,
} from "../TestingUtils/Redis/FakeCounterRedis";

type MockedFn = ReturnType<typeof jest.fn>;

const getClientMock: MockedFn = Redis.getClient as unknown as MockedFn;
const isConnectedMock: MockedFn = Redis.isConnected as unknown as MockedFn;
const warnMock: MockedFn = logger.warn as unknown as MockedFn;

const PROJECT_A: string = "1a2b3c4d-1111-4111-8111-111111111111";
const PROJECT_B: string = "1a2b3c4d-2222-4222-8222-222222222222";

const WINDOW_MS: number = 60 * 1000;

// A minute's first millisecond.
const WINDOW_START_MS: number = 29_000_000 * WINDOW_MS;

// 15 seconds into a window: 45 left.
const IN_WINDOW_MS: number = WINDOW_START_MS + 15_000;

const WINDOW_INDEX: number = Math.floor(IN_WINDOW_MS / WINDOW_MS);

const queriesKeyOf: (api: CompatibleQueryApi, projectId: string) => string = (
  api: CompatibleQueryApi,
  projectId: string,
): string => {
  return `compatquery:rl:${api}:p:${projectId}:${WINDOW_INDEX}`;
};

const requestsKeyOf: (api: CompatibleQueryApi, projectId: string) => string = (
  api: CompatibleQueryApi,
  projectId: string,
): string => {
  return `compatquery:rl:${api}:requests:p:${projectId}:${WINDOW_INDEX}`;
};

let redis: FakeCounterRedis;

const requestOf: (projectId?: string) => ExpressRequest = (
  projectId?: string,
): ExpressRequest => {
  return {
    headers: {},
    ...(projectId ? { tenantId: new ObjectID(projectId) } : {}),
  } as unknown as ExpressRequest;
};

interface Answer {
  isHandedOn: boolean;
  refusedWith: string | undefined;
  retryAfter: string | undefined;
}

/*
 * One request through an API's middleware: a lookup's, counted as a
 * request and a query, or with `countsQueryInRoute` a query route's,
 * counted as a request alone.
 */
const send: (
  api: CompatibleQueryApi,
  projectId?: string,
  countsQueryInRoute?: boolean,
) => Promise<Answer> = async (
  api: CompatibleQueryApi,
  projectId?: string,
  countsQueryInRoute?: boolean,
): Promise<Answer> => {
  const headers: Record<string, string> = {};
  const res: ExpressResponse = {
    setHeader: (name: string, value: string): void => {
      headers[name] = value;
    },
  } as unknown as ExpressResponse;
  const next: MockedFn = jest.fn();
  let refusedWith: string | undefined;

  await CompatibleQueryRateLimit.getMiddleware({
    api,
    refuse: (data: { message: string }): void => {
      refusedWith = data.message;
    },
    countsQueryInRoute,
  })(requestOf(projectId), res, next as unknown as NextFunction);

  return {
    isHandedOn: next.mock.calls.length === 1,
    refusedWith,
    retryAfter: headers["Retry-After"],
  };
};

const sendMany: (
  count: number,
  api: CompatibleQueryApi,
  projectId: string,
  countsQueryInRoute?: boolean,
) => Promise<Array<Answer>> = async (
  count: number,
  api: CompatibleQueryApi,
  projectId: string,
  countsQueryInRoute?: boolean,
): Promise<Array<Answer>> => {
  const answers: Array<Answer> = [];

  for (let index: number = 0; index < count; index++) {
    answers.push(await send(api, projectId, countsQueryInRoute));
  }

  return answers;
};

const handedOn: (answers: Array<Answer>) => Array<boolean> = (
  answers: Array<Answer>,
): Array<boolean> => {
  return answers.map((answer: Answer): boolean => {
    return answer.isHandedOn;
  });
};

// A query worked out in its route: null when counted, or what refused it.
const countQuery: (
  api: CompatibleQueryApi,
  projectId: string,
) => Promise<unknown> = async (
  api: CompatibleQueryApi,
  projectId: string,
): Promise<unknown> => {
  try {
    await CompatibleQueryRateLimit.countQuery({
      api,
      projectId: new ObjectID(projectId),
    });
    return null;
  } catch (error: unknown) {
    return error;
  }
};

beforeEach(() => {
  redis = new FakeCounterRedis();
  getClientMock.mockReturnValue(redis);
  isConnectedMock.mockReturnValue(true);
  warnMock.mockClear();
  jest.spyOn(Date, "now").mockReturnValue(IN_WINDOW_MS);
  process.env["COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE"] = "3";
  (
    CompatibleQueryRateLimit as unknown as {
      counterUnavailableLastLoggedAt: number;
    }
  ).counterUnavailableLastLoggedAt = 0;
});

afterEach(() => {
  delete process.env["COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE"];
  jest.restoreAllMocks();
});

describe("CompatibleQueryRateLimit", () => {
  it("is 1,200 queries and 12,000 requests a minute unless set otherwise", () => {
    delete process.env["COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE"];
    expect(CompatibleQueryRateLimit.getLimitPerMinute()).toBe(
      COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE,
    );
    expect(COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE).toBe(1200);
    expect(CompatibleQueryRateLimit.getRequestLimitPerMinute()).toBe(
      COMPATIBLE_QUERY_DEFAULT_REQUEST_LIMIT_PER_MINUTE,
    );
    expect(COMPATIBLE_QUERY_REQUESTS_PER_QUERY).toBe(10);
    expect(COMPATIBLE_QUERY_DEFAULT_REQUEST_LIMIT_PER_MINUTE).toBe(12000);

    process.env["COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE"] = "not a number";
    expect(CompatibleQueryRateLimit.getLimitPerMinute()).toBe(1200);
    expect(CompatibleQueryRateLimit.getRequestLimitPerMinute()).toBe(12000);

    // The setting moves both: ten requests for each query.
    process.env["COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE"] = "50";
    expect(CompatibleQueryRateLimit.getLimitPerMinute()).toBe(50);
    expect(CompatibleQueryRateLimit.getRequestLimitPerMinute()).toBe(500);
  });

  it("refuses a project's queries over the limit until the minute ends", async () => {
    const answers: Array<Answer> = await sendMany(
      4,
      CompatibleQueryApi.Loki,
      PROJECT_A,
    );

    expect(handedOn(answers)).toEqual([true, true, true, false]);
    expect(answers[3]).toEqual({
      isHandedOn: false,
      refusedWith: COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
      retryAfter: "45",
    });
    // The first refusal of the window is the one logged.
    expect(warnMock).toHaveBeenCalledTimes(1);
    expect(String(warnMock.mock.calls[0]![0])).toContain(
      "more than 3 queries worked out",
    );
  });

  it("counts a lookup as a request and a query of the project's own, per API, in one round trip", async () => {
    await send(CompatibleQueryApi.Prometheus, PROJECT_A);

    expect(Array.from(redis.counters.keys()).sort()).toEqual(
      [
        queriesKeyOf(CompatibleQueryApi.Prometheus, PROJECT_A),
        requestsKeyOf(CompatibleQueryApi.Prometheus, PROJECT_A),
      ].sort(),
    );
    // The INCRs in one pipeline, then the new keys' EXPIREs in one more.
    expect(
      redis.sent.map((pipeline: Array<FakeCounterCommand>): Array<string> => {
        return pipeline.map((command: FakeCounterCommand): string => {
          return command.name;
        });
      }),
    ).toEqual([
      ["incr", "incr"],
      ["expire", "expire"],
    ]);
  });

  it("counts a query route's request alone: its query is counted where it is worked out", async () => {
    await send(CompatibleQueryApi.Prometheus, PROJECT_A, true);

    expect(Array.from(redis.counters.keys())).toEqual([
      requestsKeyOf(CompatibleQueryApi.Prometheus, PROJECT_A),
    ]);
  });

  it("refuses a query route's requests past ten times the limit, though every answer was kept", async () => {
    const answers: Array<Answer> = await sendMany(
      31,
      CompatibleQueryApi.Prometheus,
      PROJECT_A,
      true,
    );

    expect(handedOn(answers).slice(0, 30)).toEqual(Array(30).fill(true));
    expect(answers[30]).toEqual({
      isHandedOn: false,
      refusedWith: COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
      retryAfter: "45",
    });
    expect(warnMock).toHaveBeenCalledTimes(1);
    expect(String(warnMock.mock.calls[0]![0])).toContain(
      "more than 30 requests",
    );
    // Not one query: none was worked out.
    expect(
      redis.counters.get(
        queriesKeyOf(CompatibleQueryApi.Prometheus, PROJECT_A),
      ),
    ).toBeUndefined();
  });

  it("counts a worked-out query, and refuses one past the limit with when to come back", async () => {
    const outcomes: Array<unknown> = [];

    for (let index: number = 0; index < 4; index++) {
      outcomes.push(await countQuery(CompatibleQueryApi.Prometheus, PROJECT_A));
    }

    expect(outcomes.slice(0, 3)).toEqual([null, null, null]);

    const refusal: unknown = outcomes[3];

    expect(refusal).toBeInstanceOf(CompatibleQueryRateLimitedException);
    // A 429 wherever it ends up, and an expected denial, never an Issue.
    expect(refusal).toBeInstanceOf(TooManyRequestsException);
    expect((refusal as CompatibleQueryRateLimitedException).message).toBe(
      COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
    );
    expect(
      (refusal as CompatibleQueryRateLimitedException).retryAfterSeconds,
    ).toBe(45);
    expect(warnMock).toHaveBeenCalledTimes(1);

    // On the project's queries alone: the request was counted by the middleware.
    expect(Array.from(redis.counters.keys())).toEqual([
      queriesKeyOf(CompatibleQueryApi.Prometheus, PROJECT_A),
    ]);
    expect(
      redis.counters.get(
        queriesKeyOf(CompatibleQueryApi.Prometheus, PROJECT_A),
      ),
    ).toBe(4);
  });

  it("a lookup and a worked-out query spend the same queries", async () => {
    expect(
      handedOn(await sendMany(2, CompatibleQueryApi.Loki, PROJECT_A)),
    ).toEqual([true, true]);
    expect(await countQuery(CompatibleQueryApi.Loki, PROJECT_A)).toBeNull();

    expect(await countQuery(CompatibleQueryApi.Loki, PROJECT_A)).toBeInstanceOf(
      CompatibleQueryRateLimitedException,
    );
    expect((await send(CompatibleQueryApi.Loki, PROJECT_A)).isHandedOn).toBe(
      false,
    );
  });

  it("says which count refused a request", async () => {
    await sendMany(3, CompatibleQueryApi.Loki, PROJECT_A);

    const overQueries: CompatibleQueryRateLimitDecision =
      await CompatibleQueryRateLimit.consume({
        api: CompatibleQueryApi.Loki,
        projectKey: PROJECT_A,
      });

    expect(overQueries.outcome).toBe(
      CompatibleQueryRateLimitOutcome.RateLimited,
    );
    expect(overQueries.refusedCount).toBe(CompatibleQueryCount.Query);

    await sendMany(30, CompatibleQueryApi.Prometheus, PROJECT_B, true);

    const overRequests: CompatibleQueryRateLimitDecision =
      await CompatibleQueryRateLimit.consume({
        api: CompatibleQueryApi.Prometheus,
        projectKey: PROJECT_B,
        counts: [CompatibleQueryCount.Request],
      });

    expect(overRequests.refusedCount).toBe(CompatibleQueryCount.Request);
  });

  it("never refuses one project for another's queries, nor Loki for Prometheus'", async () => {
    await sendMany(4, CompatibleQueryApi.Prometheus, PROJECT_A);

    expect(
      (await send(CompatibleQueryApi.Prometheus, PROJECT_B)).isHandedOn,
    ).toBe(true);
    expect((await send(CompatibleQueryApi.Loki, PROJECT_A)).isHandedOn).toBe(
      true,
    );
    expect(await countQuery(CompatibleQueryApi.Prometheus, PROJECT_B)).toBe(
      null,
    );
    expect(await countQuery(CompatibleQueryApi.Loki, PROJECT_A)).toBeNull();
  });

  it("starts again in the next minute", async () => {
    await sendMany(4, CompatibleQueryApi.Loki, PROJECT_A);
    jest.spyOn(Date, "now").mockReturnValue(IN_WINDOW_MS + WINDOW_MS);

    expect((await send(CompatibleQueryApi.Loki, PROJECT_A)).isHandedOn).toBe(
      true,
    );
    expect(await countQuery(CompatibleQueryApi.Loki, PROJECT_A)).toBeNull();
  });

  it("hands on a request that names no project, uncounted, for its route to refuse", async () => {
    expect((await send(CompatibleQueryApi.Loki)).isHandedOn).toBe(true);
    expect(
      (await send(CompatibleQueryApi.Loki, undefined, true)).isHandedOn,
    ).toBe(true);
    expect(redis.counters.size).toBe(0);

    const decision: CompatibleQueryRateLimitDecision =
      await CompatibleQueryRateLimit.consume({
        api: CompatibleQueryApi.Loki,
        projectKey: null,
      });
    expect(decision.outcome).toBe(CompatibleQueryRateLimitOutcome.NotCounted);
  });

  it("lets queries through while Valkey cannot count, with one warning a minute", async () => {
    isConnectedMock.mockReturnValue(false);

    const answers: Array<Answer> = await sendMany(
      5,
      CompatibleQueryApi.Loki,
      PROJECT_A,
    );

    expect(
      answers.every((answer: Answer): boolean => {
        return answer.isHandedOn;
      }),
    ).toBe(true);

    for (let index: number = 0; index < 5; index++) {
      expect(await countQuery(CompatibleQueryApi.Loki, PROJECT_A)).toBeNull();
    }

    expect(warnMock).toHaveBeenCalledTimes(1);
  });

  it("lets a query through when the count fails mid-way", async () => {
    redis.failNextExec = new Error("connection reset");

    expect(
      (await send(CompatibleQueryApi.Prometheus, PROJECT_A)).isHandedOn,
    ).toBe(true);

    redis.failNextExec = new Error("connection reset");

    expect(await countQuery(CompatibleQueryApi.Prometheus, PROJECT_A)).toBe(
      null,
    );
  });

  it("answers a refusal with Retry-After and the API's own words", () => {
    const headers: Record<string, string> = {};
    const refused: Array<string> = [];

    CompatibleQueryRateLimit.answerRefusal({
      req: requestOf(PROJECT_A),
      res: {
        setHeader: (name: string, value: string): void => {
          headers[name] = value;
        },
      } as unknown as ExpressResponse,
      retryAfterSeconds: 12,
      refuse: (data: { message: string }): void => {
        refused.push(data.message);
      },
    });

    expect(headers).toEqual({ "Retry-After": "12" });
    expect(refused).toEqual([COMPATIBLE_QUERY_TOO_MANY_MESSAGE]);
  });
});

/*
 * THE ISSUE'S DASHBOARDS (#12690), at the limits OneUptime ships with: a
 * query route's middleware for every request, and countQuery for each one
 * worked out - the first of each panel's window slot, as
 * CompatibleQueryAnswerCache keeps them (15 seconds for a window of up to
 * an hour). Before, every request was a query, and the third viewer was
 * refused from its 1,201st.
 */
describe("CompatibleQueryRateLimit at its defaults", () => {
  beforeEach(() => {
    delete process.env["COMPATIBLE_QUERY_RATE_LIMIT_PER_MINUTE"];
  });

  it("three viewers of a 40-panel dashboard refreshing every 5 seconds are never refused", async () => {
    const SLOT_MS: number = 15_000;
    const workedOutSlots: Set<string> = new Set<string>();
    let requests: number = 0;
    let queries: number = 0;
    let refusals: number = 0;

    for (let refreshMs: number = 0; refreshMs < WINDOW_MS; refreshMs += 5000) {
      for (let viewer: number = 0; viewer < 3; viewer++) {
        // Each viewer's refresh a little after the last one's.
        const nowMs: number = WINDOW_START_MS + refreshMs + viewer * 700;
        jest.spyOn(Date, "now").mockReturnValue(nowMs);

        for (let panel: number = 0; panel < 40; panel++) {
          requests++;

          const answer: Answer = await send(
            CompatibleQueryApi.Prometheus,
            PROJECT_A,
            true,
          );

          if (!answer.isHandedOn) {
            refusals++;
            continue;
          }

          // Worked out once a slot; kept for the rest of it.
          const slot: string = `${panel}:${Math.floor(nowMs / SLOT_MS)}`;

          if (workedOutSlots.has(slot)) {
            continue;
          }

          workedOutSlots.add(slot);
          queries++;

          if (
            (await countQuery(CompatibleQueryApi.Prometheus, PROJECT_A)) !==
            null
          ) {
            refusals++;
          }
        }
      }
    }

    expect(requests).toBe(1440);
    expect(queries).toBe(160);
    expect(refusals).toBe(0);
    expect(
      redis.counters.get(
        requestsKeyOf(CompatibleQueryApi.Prometheus, PROJECT_A),
      ),
    ).toBe(1440);
    expect(
      redis.counters.get(
        queriesKeyOf(CompatibleQueryApi.Prometheus, PROJECT_A),
      ),
    ).toBe(160);
  });

  it("a client sending 1,300 different queries a minute is refused from its 1,201st", async () => {
    const refusedAt: Array<number> = [];

    for (let index: number = 0; index < 1300; index++) {
      expect(
        (await send(CompatibleQueryApi.Prometheus, PROJECT_A, true)).isHandedOn,
      ).toBe(true);

      // Every one a different query: none is kept.
      if (
        (await countQuery(CompatibleQueryApi.Prometheus, PROJECT_A)) !== null
      ) {
        refusedAt.push(index + 1);
      }
    }

    expect(refusedAt).toHaveLength(100);
    expect(refusedAt[0]).toBe(1201);
  });

  it("a client asking one kept answer over and over is refused from its 12,001st request", async () => {
    const answers: Array<Answer> = await sendMany(
      12001,
      CompatibleQueryApi.Loki,
      PROJECT_A,
      true,
    );

    expect(
      answers.filter((answer: Answer): boolean => {
        return !answer.isHandedOn;
      }),
    ).toHaveLength(1);
    expect(answers[12000]!.isHandedOn).toBe(false);
  });
});
