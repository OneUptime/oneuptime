import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { createServer, Server } from "http";
import type { MockedFunction } from "jest-mock";
import { AddressInfo } from "net";

/*
 * When OneUptime was not receiving, and the telemetry it accepted and lost
 * (#12761), as the AdminHealth router hands it over:
 *
 *   - GET /api/admin/health/receiving, for the Health page's "Downtime and
 *     lost telemetry" card on every edition: a master admin's session only,
 *     as /capacity; the last 7 days unless asked, 90 at most; "not checked"
 *     while PostgreSQL, which keeps both records, is not there; an error,
 *     never an empty answer, when the read fails;
 *   - the facts the findings are made from (getInstallationHealthFacts): the
 *     last day, read only while PostgreSQL answers, and a read that fails is
 *     said as not checked, never as nothing lost.
 *
 * Real HTTP through the real router and master-admin middleware, with the
 * session (UserMiddleware.readRequestSession) and the read
 * (readReceivingHistory) stood in for.
 */

jest.mock("Common/Server/Utils/InstanceHealth/ReceivingHistory", () => {
  return {
    __esModule: true,
    readReceivingHistory: jest.fn(),
  };
});

import AdminHealthRouter, {
  getInstallationHealthFacts,
  InstallationHealthReaders,
} from "../../API/AdminHealth";
import MasterAdminAuthorization from "Common/Server/Middleware/MasterAdminAuthorization";
import UserMiddleware, {
  RequestSession,
} from "Common/Server/Middleware/UserAuthorization";
import {
  createExpressApp,
  ExpressApplication,
  ExpressJson,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import { readReceivingHistory } from "Common/Server/Utils/InstanceHealth/ReceivingHistory";
import logger from "Common/Server/Utils/Logger";
import Exception from "Common/Types/Exception/Exception";
import InstallationHealthUtil, {
  InstallationHealthFacts,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";
import ReceivingHistoryUtil, {
  ReceivingHistory,
} from "Common/Types/InstallationHealth/ReceivingHistory";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { TelemetryIngestLossReason } from "Common/Types/Telemetry/TelemetryIngestLossReason";

interface HttpResult {
  status: number;
  body: JSONObject;
}

type RouteLayer = {
  route?: {
    path: string;
    methods: Record<string, boolean>;
    stack: Array<{ handle: unknown }>;
  };
};

const MINUTE: number = 60_000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

const at: (offsetMs: number) => Date = (offsetMs: number): Date => {
  return new Date(NOW.getTime() + offsetMs);
};

// A week with one restart of ten minutes, and telemetry ClickHouse refused.
const HISTORY: ReceivingHistory = ReceivingHistoryUtil.fromLedgers({
  days: 7,
  now: NOW,
  periods: [
    { startedAt: at(-10 * DAY), lastReceivingAt: at(-3 * HOUR) },
    { startedAt: at(-3 * HOUR + 10 * MINUTE), lastReceivingAt: NOW },
  ],
  latestReceivingAt: NOW,
  losses: [
    {
      startedAt: at(-2 * HOUR),
      lastLostAt: at(-10 * MINUTE),
      lostBatches: 4210,
      reasons: { [TelemetryIngestLossReason.StorageRefused]: 4210 },
    },
  ],
});

const readFunction: MockedFunction<typeof readReceivingHistory> =
  jest.mocked(readReceivingHistory);

let httpServer: Server;
let baseUrl: string = "";

const session: (data: { isMasterAdmin: boolean }) => RequestSession = (data: {
  isMasterAdmin: boolean;
}): RequestSession => {
  return {
    kind: "user",
    session: {
      userId: ObjectID.generate(),
      email: "admin@example.com",
      name: "Admin",
      isMasterAdmin: data.isMasterAdmin,
    },
  } as unknown as RequestSession;
};

const signInAs: (requestSession: RequestSession) => void = (
  requestSession: RequestSession,
): void => {
  jest
    .spyOn(UserMiddleware, "readRequestSession")
    .mockResolvedValue(requestSession);
};

const get: (
  query?: string,
  headers?: Record<string, string>,
) => Promise<HttpResult> = async (
  query: string = "",
  headers: Record<string, string> = {},
): Promise<HttpResult> => {
  const response: globalThis.Response = await fetch(
    `${baseUrl}/api/admin/health/receiving${query}`,
    { method: "GET", headers },
  );

  return {
    status: response.status,
    body: (await response.json()) as JSONObject,
  };
};

// A server with nothing else wrong.
const readers: (
  overrides?: Partial<InstallationHealthReaders>,
) => InstallationHealthReaders = (
  overrides: Partial<InstallationHealthReaders> = {},
): InstallationHealthReaders => {
  return {
    isPostgresConnected: async (): Promise<boolean> => {
      return true;
    },
    isClickhouseConnected: async (): Promise<boolean> => {
      return true;
    },
    isValkeyConnected: async (): Promise<boolean> => {
      return true;
    },
    migrations: async (): Promise<JSONObject> => {
      return {
        postgres: { connected: true, totalPending: 0, pendingMigrations: [] },
        dataMigrations: {
          connected: true,
          totalPending: 0,
          pendingMigrations: [],
        },
      };
    },
    clickhouseDisks: async (): Promise<
      InstallationHealthFacts["clickhouseDisks"]
    > => {
      return [];
    },
    queues: async (): Promise<JSONArray> => {
      return [];
    },
    latestVersion: async (): Promise<string | null> => {
      return null;
    },
    serverSetup: async () => {
      return { checks: [], openRequired: [], isHiddenForReader: false };
    },
    serverProducts: async () => {
      throw new Error("not read here");
    },
    globalProbesBehind: async () => {
      return [];
    },
    probeWorkRefusals: async () => {
      return null;
    },
    ...overrides,
  };
};

beforeAll(async () => {
  const app: ExpressApplication = createExpressApp();
  app.use(ExpressJson());
  app.use("/api/admin/health", AdminHealthRouter);
  app.use(
    (
      error: Exception,
      _req: ExpressRequest,
      res: ExpressResponse,
      _next: NextFunction,
    ): void => {
      const status: number =
        typeof error.code === "number" && error.code >= 400 && error.code < 600
          ? error.code
          : 500;
      res.status(status).json({ message: error.message });
    },
  );

  httpServer = createServer(app);
  await new Promise<void>((resolve: () => void) => {
    httpServer.listen(0, "127.0.0.1", resolve);
  });
  baseUrl = `http://127.0.0.1:${(httpServer.address() as AddressInfo).port}`;
});

afterAll(async () => {
  await new Promise<void>((resolve: () => void) => {
    httpServer.close((): void => {
      resolve();
    });
  });
});

beforeEach(() => {
  readFunction.mockReset();
  readFunction.mockResolvedValue(HISTORY);

  jest.spyOn(logger, "error").mockImplementation((): void => {
    return undefined;
  });
  jest.spyOn(logger, "warn").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("who may read when OneUptime was not receiving", () => {
  test("the route takes a master admin's session only, never the master API key", () => {
    const layers: Array<RouteLayer> = (
      AdminHealthRouter as unknown as { stack: Array<RouteLayer> }
    ).stack.filter((layer: RouteLayer): boolean => {
      return layer.route?.path === "/receiving";
    });

    expect(layers).toHaveLength(1);
    expect(layers[0]?.route?.methods).toEqual({ get: true });
    expect(layers[0]?.route?.stack).toHaveLength(2);
    expect(layers[0]?.route?.stack[0]?.handle).toBe(
      MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware,
    );
  });

  test("without a session: 401, and nothing is read", async () => {
    signInAs({ kind: "none" });

    const result: HttpResult = await get();

    expect(result.status).toBe(401);
    expect(readFunction).not.toHaveBeenCalled();
  });

  test("a user who is not a master admin: refused, and nothing is read", async () => {
    signInAs(session({ isMasterAdmin: false }));

    const result: HttpResult = await get();

    expect(result.status).toBe(422);
    expect(readFunction).not.toHaveBeenCalled();
  });
});

describe("what a master admin reads", () => {
  test("the last week of both records, each time with its start, end, length and cause", async () => {
    signInAs(session({ isMasterAdmin: true }));

    const result: HttpResult = await get();

    expect(result.status).toBe(200);
    expect(readFunction).toHaveBeenCalledWith({ days: 7 });
    expect(result.body).toEqual(
      JSON.parse(JSON.stringify(ReceivingHistoryUtil.toJSON(HISTORY))),
    );
    expect(result.body["outages"]).toEqual([
      {
        startsAt: at(-3 * HOUR).toISOString(),
        endsAt: at(-3 * HOUR + 10 * MINUTE).toISOString(),
        durationMs: 10 * MINUTE,
        isOngoing: false,
      },
    ]);
    expect(result.body["losses"]).toEqual([
      {
        startsAt: at(-2 * HOUR).toISOString(),
        endsAt: at(-10 * MINUTE).toISOString(),
        durationMs: 110 * MINUTE,
        lostBatches: 4210,
        reasons: { [TelemetryIngestLossReason.StorageRefused]: 4210 },
      },
    ]);
  });

  test("as many days as asked, 90 at most; anything else is a week", async () => {
    signInAs(session({ isMasterAdmin: true }));

    await get("?days=30");
    await get("?days=1000");
    await get("?days=soon");

    expect(readFunction.mock.calls).toEqual([
      [{ days: 30 }],
      [{ days: 90 }],
      [{ days: 7 }],
    ]);
  });

  test("while PostgreSQL is not there, it says it could not check, never that nothing happened", async () => {
    signInAs(session({ isMasterAdmin: true }));
    readFunction.mockResolvedValue(null);

    const result: HttpResult = await get();

    expect(result.status).toBe(200);
    expect(result.body).toEqual({ checked: false, days: 7 });
  });

  test("a read that fails is an error, never an answer that nothing was lost", async () => {
    signInAs(session({ isMasterAdmin: true }));
    readFunction.mockRejectedValue(
      new Error("canceling statement due to statement timeout"),
    );

    const result: HttpResult = await get();

    expect(result.status).toBe(500);
    expect(result.body["losses"]).toBeUndefined();
  });
});

describe("the findings' facts", () => {
  test("the last day is read while PostgreSQL answers, and what it holds is a finding", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        receivingHistory: async (): Promise<ReceivingHistory | null> => {
          return HISTORY;
        },
      }),
    );

    expect(facts.receivingHistory).toBe(HISTORY);

    const findings: Array<InstallationHealthFinding> =
      InstallationHealthUtil.receivingFindings(facts);

    expect(
      findings.map((finding: InstallationHealthFinding) => {
        return [finding.id, finding.level];
      }),
    ).toEqual([
      ["telemetry-lost-storage-refused", InstallationHealthLevel.Fix],
      [InstallationHealthFindingId.NotReceiving, InstallationHealthLevel.Warn],
    ]);
  });

  test("a read that fails is not checked, never nothing lost", async () => {
    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        receivingHistory: async (): Promise<ReceivingHistory | null> => {
          throw new Error('relation "InstanceIngestLossPeriod" does not exist');
        },
      }),
    );

    expect(facts.receivingHistory).toBe(null);
    expect(InstallationHealthUtil.receivingFindings(facts)).toEqual([
      expect.objectContaining({
        id: InstallationHealthFindingId.ReceivingUnchecked,
        level: InstallationHealthLevel.Warn,
      }),
    ]);
    expect(logger.error).toHaveBeenCalled();
  });

  test("while PostgreSQL does not answer, it is not asked: PostgreSQL's own finding says why", async () => {
    let asked: boolean = false;

    const facts: InstallationHealthFacts = await getInstallationHealthFacts(
      readers({
        isPostgresConnected: async (): Promise<boolean> => {
          return false;
        },
        receivingHistory: async (): Promise<ReceivingHistory | null> => {
          asked = true;
          return HISTORY;
        },
      }),
    );

    expect(asked).toBe(false);
    expect(facts.receivingHistory).toBeUndefined();
    expect(InstallationHealthUtil.receivingFindings(facts)).toEqual([]);
  });
});
