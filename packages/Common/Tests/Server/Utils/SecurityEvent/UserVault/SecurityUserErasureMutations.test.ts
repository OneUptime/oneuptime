import { Results } from "../../../../../Server/Services/AnalyticsDatabaseService";
import SecurityEventService from "../../../../../Server/Services/SecurityEventService";
import { getClickhouseClusterName } from "../../../../../Server/Utils/AnalyticsDatabase/ClusterConfig";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import logger from "../../../../../Server/Utils/Logger";
import SecurityUserErasureMutations, {
  MAX_PENDING_MUTATION_TOKENS,
  PENDING_MUTATIONS_READ_TIME_LIMIT_IN_SECONDS,
} from "../../../../../Server/Utils/SecurityEvent/UserVault/SecurityUserErasureMutations";
import { JSONObject } from "../../../../../Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

/*
 * WHETHER CLICKHOUSE IS STILL APPLYING WHAT AN ERASURE TOLD IT (#12246):
 * the read of system.mutations an erasure makes before it reads any event,
 * and what it makes of the answer. It runs on a real ClickHouse in App's
 * SecurityUserErasureClickhouse, mutations held back and let go.
 */

const TOKENS: Array<string> = [
  "[HASHED:5e29db14e508e09a]",
  "[HASHED:0f1e2d3c4b5a6978]",
];
const TABLES: Array<string> = [
  "SecurityEventLocal",
  "SecurityUserVaultV1Local",
];

function parameterValues(statement: Statement): Array<unknown> {
  return Object.values(statement.query_params as Record<string, unknown>);
}

// What ClickHouse answers the read with.
function answer(rows: Array<JSONObject>): Results {
  return {
    json: async (): Promise<{ data: Array<JSONObject> }> => {
      return { data: rows };
    },
  } as unknown as Results;
}

describe("the read", () => {
  test("counts every replica's mutations not done and not being killed, on the tables given, naming a token, queued no longer ago than asked", () => {
    const statement: Statement =
      SecurityUserErasureMutations.toPendingStatement({
        tables: TABLES,
        tokens: TOKENS,
        maxAgeInSeconds: 1800,
      });

    expect(statement.query).toMatch(
      /^SELECT count\(\) AS pendingMutations FROM clusterAllReplicas\(\{p\d+:String\}, system\.mutations\) WHERE database = \{p\d+:String\} AND table IN \(\{p\d+:Array\(String\)\}\) AND is_done = 0 AND is_killed = 0 AND create_time > now\(\) - toIntervalSecond\(\{p\d+:\w+\}\) AND multiSearchAny\(command, \{p\d+:Array\(String\)\}\)/,
    );
    expect(parameterValues(statement)).toEqual(
      expect.arrayContaining([
        getClickhouseClusterName(),
        TABLES,
        1800,
        TOKENS,
      ]),
    );
  });

  test("stops at its own time limit, a short one: it reads a small system table", () => {
    const statement: Statement =
      SecurityUserErasureMutations.toPendingStatement({
        tables: TABLES,
        tokens: TOKENS,
        maxAgeInSeconds: 1800,
      });

    expect(PENDING_MUTATIONS_READ_TIME_LIMIT_IN_SECONDS).toBe(30);
    expect(statement.query).toContain(
      `max_execution_time = ${PENDING_MUTATIONS_READ_TIME_LIMIT_IN_SECONDS}`,
    );
    expect(statement.query).toContain("timeout_overflow_mode = 'throw'");
  });

  test("names the tokens and the tables, never anything else of the person", () => {
    const statement: Statement =
      SecurityUserErasureMutations.toPendingStatement({
        tables: TABLES,
        tokens: TOKENS,
        maxAgeInSeconds: 1800,
      });

    const lists: Array<unknown> = parameterValues(statement).filter(
      (value: unknown): boolean => {
        return Array.isArray(value);
      },
    );

    expect(statement.query).not.toContain("HASHED");
    expect(lists).toHaveLength(2);
    expect(lists).toEqual(expect.arrayContaining([TABLES, TOKENS]));
  });

  test("an age of less than a second asks for a second", () => {
    expect(
      parameterValues(
        SecurityUserErasureMutations.toPendingStatement({
          tables: TABLES,
          tokens: TOKENS,
          maxAgeInSeconds: 0.2,
        }),
      ),
    ).toContain(1);
  });
});

describe("what a request makes of it", () => {
  let executeQuery: ReturnType<typeof jest.spyOn>;

  beforeEach(() => {
    executeQuery = jest
      .spyOn(SecurityEventService, "executeQuery")
      .mockResolvedValue(answer([{ pendingMutations: "2" }]));
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a replica that has yet to apply one: still applying", async () => {
    expect(
      await SecurityUserErasureMutations.isAnyPending({
        tables: TABLES,
        tokens: TOKENS,
        maxAgeInSeconds: 1800,
      }),
    ).toBe(true);
    expect(executeQuery).toHaveBeenCalledTimes(1);
  });

  test("none: applied", async () => {
    executeQuery.mockResolvedValue(answer([{ pendingMutations: "0" }]));

    expect(
      await SecurityUserErasureMutations.isAnyPending({
        tables: TABLES,
        tokens: TOKENS,
        maxAgeInSeconds: 1800,
      }),
    ).toBe(false);
  });

  test("each token of today's form once, and nothing else; with none, nothing is read", async () => {
    await SecurityUserErasureMutations.isAnyPending({
      tables: TABLES,
      tokens: [TOKENS[0]!, "alice@example.com", TOKENS[0]!, TOKENS[1]!],
      maxAgeInSeconds: 1800,
    });

    expect(
      parameterValues(executeQuery.mock.calls[0]![0] as Statement),
    ).toContainEqual(TOKENS);

    executeQuery.mockClear();

    expect(
      await SecurityUserErasureMutations.isAnyPending({
        tables: TABLES,
        tokens: ["alice@example.com", "[HASHED:abc]"],
        maxAgeInSeconds: 1800,
      }),
    ).toBe(false);
    expect(
      await SecurityUserErasureMutations.isAnyPending({
        tables: [],
        tokens: TOKENS,
        maxAgeInSeconds: 1800,
      }),
    ).toBe(false);
    expect(executeQuery).not.toHaveBeenCalled();
  });

  test("at most as many tokens as one read can look for", async () => {
    const many: Array<string> = Array.from(
      { length: MAX_PENDING_MUTATION_TOKENS + 10 },
      (_value: unknown, index: number): string => {
        return `[HASHED:${index.toString(16).padStart(16, "0")}]`;
      },
    );

    await SecurityUserErasureMutations.isAnyPending({
      tables: TABLES,
      tokens: many,
      maxAgeInSeconds: 1800,
    });

    expect(
      parameterValues(executeQuery.mock.calls[0]![0] as Statement),
    ).toContainEqual(many.slice(0, MAX_PENDING_MUTATION_TOKENS));
  });

  test("a read that fails says so and counts as applied: the request goes on as it would without it", async () => {
    executeQuery.mockRejectedValue(new Error("Requested cluster not found"));

    expect(
      await SecurityUserErasureMutations.isAnyPending({
        tables: TABLES,
        tokens: TOKENS,
        maxAgeInSeconds: 1800,
      }),
    ).toBe(false);
    expect(logger.warn).toHaveBeenCalled();
  });
});
