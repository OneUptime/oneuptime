import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";
import { createServer, Server } from "http";
import { AddressInfo } from "net";

/*
 * GET /status/health, FOR A MONITOR OUTSIDE ONEUPTIME (#12784).
 *
 * It answers 200 {"status":"ok"} while OneUptime Health has nothing to
 * fix, and 503 while it has, or while it cannot tell - never healthy then.
 * It takes no token, so it says nothing more than that one word. What it
 * answers is kept a minute and worked out once at a time, so a monitor
 * that calls it often costs what the Health page costs once a minute.
 */

const FACTS: Record<string, unknown> = { stoodInFor: true };

jest.mock("../../API/AdminHealth", () => {
  return {
    __esModule: true,
    getInstallationHealthFacts: jest.fn(async () => {
      return FACTS;
    }),
  };
});

import StatusHealthRouter, {
  STATUS_HEALTH_CACHE_MS,
  StatusHealth,
  StatusHealthReader,
  judgeStatusHealth,
} from "../../API/StatusHealth";
import { getInstallationHealthFacts } from "../../API/AdminHealth";
import {
  createExpressApp,
  ExpressApplication,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import InstallationHealthUtil, {
  InstallationHealthFinding,
  InstallationHealthLevel,
} from "Common/Types/InstallationHealth/InstallationHealth";

function finding(
  level: InstallationHealthLevel,
  words: string,
): InstallationHealthFinding {
  return InstallationHealthUtil.finding({
    id: `finding-${words.length}`,
    level,
    title: "Queue workers",
    words,
    fix: "Start the workers.",
  });
}

const TO_FIX: InstallationHealthFinding = finding(
  InstallationHealthLevel.Fix,
  "No server takes jobs from these queues: WorkerCritical. On-call paging, escalations and heartbeat checks are not running.",
);
const TO_LOOK_AT: InstallationHealthFinding = finding(
  InstallationHealthLevel.Warn,
  "This server runs OneUptime 14.0.100. 14.0.108 is out.",
);

describe("what /status/health says", () => {
  test("is degraded while anything is to fix, and ok while nothing is", () => {
    expect(judgeStatusHealth([])).toBe(StatusHealth.Ok);
    expect(judgeStatusHealth([TO_LOOK_AT])).toBe(StatusHealth.Ok);
    expect(judgeStatusHealth([TO_LOOK_AT, TO_FIX])).toBe(StatusHealth.Degraded);
  });

  test("is unknown, never ok, when OneUptime Health cannot be read, or not in time", async () => {
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined as never;
    });
    jest.spyOn(logger, "warn").mockImplementation(() => {
      return undefined as never;
    });

    const failing: StatusHealthReader = new StatusHealthReader(async () => {
      throw new Error("PostgreSQL does not answer");
    });

    expect(await failing.getStatus()).toBe(StatusHealth.Unknown);

    const slow: StatusHealthReader = new StatusHealthReader(() => {
      return new Promise<Array<InstallationHealthFinding>>(() => {
        // Never answers.
      });
    }, 10);

    expect(await slow.getStatus()).toBe(StatusHealth.Unknown);
  });

  test("is kept a minute, and worked out once however many ask at once", async () => {
    let now: number = 1_000_000;
    let findings: Array<InstallationHealthFinding> = [TO_FIX];
    const read: Mock<() => Promise<Array<InstallationHealthFinding>>> = jest.fn(
      async () => {
        return findings;
      },
    );
    const reader: StatusHealthReader = new StatusHealthReader(
      read,
      5000,
      () => {
        return now;
      },
    );

    expect(
      await Promise.all([
        reader.getStatus(),
        reader.getStatus(),
        reader.getStatus(),
      ]),
    ).toEqual([
      StatusHealth.Degraded,
      StatusHealth.Degraded,
      StatusHealth.Degraded,
    ]);
    expect(read).toHaveBeenCalledTimes(1);

    // Fixed meanwhile: said once the minute is over.
    findings = [];
    now += STATUS_HEALTH_CACHE_MS - 1;
    expect(await reader.getStatus()).toBe(StatusHealth.Degraded);
    now += 1;
    expect(await reader.getStatus()).toBe(StatusHealth.Ok);
    expect(read).toHaveBeenCalledTimes(2);
  });
});

describe("GET /status/health", () => {
  let httpServer: Server;
  let baseUrl: string;

  beforeAll(async () => {
    const app: ExpressApplication = createExpressApp();
    app.use("/", StatusHealthRouter);
    httpServer = createServer(app);
    await new Promise<void>((resolve: () => void) => {
      httpServer.listen(0, "127.0.0.1", resolve);
    });
    baseUrl = `http://127.0.0.1:${(httpServer.address() as AddressInfo).port}`;
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      httpServer.close(() => {
        resolve();
      });
    });
  });

  test("answers 503 while something is to fix, with no token and nothing but its one word", async () => {
    const evaluate: SpyInstance<typeof InstallationHealthUtil.evaluate> = jest
      .spyOn(InstallationHealthUtil, "evaluate")
      .mockReturnValue([TO_FIX, TO_LOOK_AT]);

    const response: globalThis.Response = await fetch(
      `${baseUrl}/status/health`,
    );

    expect(response.status).toBe(503);
    expect(response.headers.get("cache-control")).toBe("no-store");
    expect(await response.json()).toEqual({ status: "degraded" });
    // OneUptime Health's own facts, as its page reads them.
    expect(getInstallationHealthFacts).toHaveBeenCalledTimes(1);
    expect(evaluate).toHaveBeenCalledWith(FACTS);
  });
});
