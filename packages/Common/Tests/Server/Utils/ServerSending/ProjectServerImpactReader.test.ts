import { InstallationHealthLevel } from "../../../../Types/InstallationHealth/InstallationHealth";
import { InstallationHealthHistoryPeriod } from "../../../../Types/InstallationHealth/InstallationHealthHistory";
import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * WHETHER THIS SERVER IS BEHIND, AS THE APP READS IT FOR A PROJECT'S
 * MEMBERS (#12798).
 *
 * The record of OneUptime Health's findings, and what the App sees now:
 * ClickHouse answering its ping, inserts pushed back. Read at most every
 * five seconds whoever asks, and never on OneUptime Cloud. The record,
 * ClickHouse and Valkey are stood in for.
 */

let isBillingEnabled: boolean = false;
let periods: Array<InstallationHealthHistoryPeriod> = [];
let pingAnswers: boolean | "hangs" | "throws" | "no-client" = true;
let isValkeyConnected: boolean = true;
let isBackpressured: boolean = false;
const readPeriods: jest.Mock = jest.fn();

jest.mock("../../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };

  Object.defineProperty(mocked, "IsBillingEnabled", {
    get: (): boolean => {
      return isBillingEnabled;
    },
  });

  return mocked;
});

jest.mock(
  "../../../../Server/Services/InstanceHealthFindingPeriodService",
  () => {
    return {
      __esModule: true,
      default: {
        readPeriods: (...args: Array<unknown>): unknown => {
          return readPeriods(...args);
        },
      },
    };
  },
);

jest.mock("../../../../Server/Infrastructure/ClickhouseDatabase", () => {
  return {
    __esModule: true,
    ClickhouseAppInstance: {
      getDataSource: (): unknown => {
        if (pingAnswers === "no-client") {
          return null;
        }

        return {
          ping: async (): Promise<{ success: boolean }> => {
            if (pingAnswers === "throws") {
              throw new Error("connect ECONNREFUSED 10.0.0.9:8123");
            }

            if (pingAnswers === "hangs") {
              return await new Promise<{ success: boolean }>(() => {});
            }

            return { success: pingAnswers === true };
          },
        };
      },
    },
  };
});

jest.mock("../../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      isConnected: (): boolean => {
        return isValkeyConnected;
      },
    },
  };
});

jest.mock(
  "../../../../Server/Utils/Telemetry/TelemetryInsertBackpressure",
  () => {
    return {
      __esModule: true,
      default: {
        isActive: async (): Promise<boolean> => {
          return isBackpressured;
        },
      },
    };
  },
);

import ProjectServerImpactReader, {
  CLICKHOUSE_PING_TIMEOUT_MS,
} from "../../../../Server/Utils/ServerSending/ProjectServerImpactReader";
import {
  NO_SERVER_IMPACT,
  ProjectServerImpactAnswer,
} from "../../../../Types/ServerSending/ProjectServerImpact";

// Half an hour before the test runs: earlier than anything the App sees.
const OPENED: string = new Date(Date.now() - 30 * 60 * 1000).toISOString();

const open: (findingKey: string) => InstallationHealthHistoryPeriod = (
  findingKey: string,
): InstallationHealthHistoryPeriod => {
  const finding: InstallationHealthHistoryPeriod["finding"] = {
    id: findingKey,
    level: InstallationHealthLevel.Fix,
    title: findingKey,
    words: findingKey,
    fix: null,
    values: {},
    adminPath: null,
    guidePath: null,
    sentence: findingKey,
    fixSentence: null,
  };

  return {
    findingKey: findingKey,
    kind: findingKey,
    level: InstallationHealthLevel.Fix,
    lastLevel: InstallationHealthLevel.Fix,
    openedAt: OPENED,
    // Seen by the record's latest check.
    lastSeenAt: new Date(Date.now() - 60 * 1000).toISOString(),
    clearedAt: null,
    closedAt: null,
    checkCount: 3,
    finding: finding,
    worstFinding: finding,
  };
};

// How far each read of its own moves the reader's clock on.
let clockAheadMs: number = 0;

// A read of its own, past the five seconds every request shares.
const readAgain: () => Promise<ProjectServerImpactAnswer> =
  async (): Promise<ProjectServerImpactAnswer> => {
    clockAheadMs += 60 * 60 * 1000;

    const at: number = new Date().getTime() + clockAheadMs;

    jest.spyOn(Date, "now").mockReturnValue(at);

    try {
      return await ProjectServerImpactReader.read();
    } finally {
      jest.restoreAllMocks();
    }
  };

beforeEach(() => {
  jest.restoreAllMocks();
  ProjectServerImpactReader.reset();
  clockAheadMs = 0;

  isBillingEnabled = false;
  periods = [];
  pingAnswers = true;
  isValkeyConnected = true;
  isBackpressured = false;

  readPeriods.mockReset();
  readPeriods.mockImplementation(async (): Promise<unknown> => {
    return periods;
  });
});

describe("what a project's members are told", () => {
  test("a server that is not behind: nothing", async () => {
    expect(await ProjectServerImpactReader.read()).toEqual(NO_SERVER_IMPACT);
  });

  test("the record's findings: queues behind, a global probe behind", async () => {
    periods = [
      open("queue-backlog-WorkerNotifications"),
      open("global-probe-behind-1"),
    ];

    expect(await ProjectServerImpactReader.read()).toEqual({
      telemetryDelayed: null,
      notificationsDelayed: { since: OPENED },
      monitorsCheckedLate: { since: OPENED },
    });
    // The periods still open: none that closed.
    expect(readPeriods).toHaveBeenCalledTimes(1);
  });

  test("ClickHouse stopped: telemetry delayed at once, since the App first saw it; back again, over at once", async () => {
    pingAnswers = "throws";

    const before: number = Date.now();
    const stopped: ProjectServerImpactAnswer =
      await ProjectServerImpactReader.read();

    expect(stopped.telemetryDelayed).not.toBeNull();

    const since: number = Date.parse(stopped.telemetryDelayed!.since);

    expect(since).toBeGreaterThanOrEqual(before - 1000);

    // Still stopped a while later: since the first time it was seen.
    expect((await readAgain()).telemetryDelayed).toEqual(
      stopped.telemetryDelayed,
    );

    // The record caught up meanwhile, but ClickHouse answers now.
    periods = [open("clickhouse")];
    pingAnswers = true;

    expect((await readAgain()).telemetryDelayed).toBeNull();
  });

  test("a ping that hangs is no answer, after a few seconds", async () => {
    pingAnswers = "hangs";

    const startedAt: number = Date.now();
    const answer: ProjectServerImpactAnswer =
      await ProjectServerImpactReader.read();

    expect(answer.telemetryDelayed).not.toBeNull();
    expect(Date.now() - startedAt).toBeGreaterThanOrEqual(
      CLICKHOUSE_PING_TIMEOUT_MS - 100,
    );
  }, 10000);

  test("no ClickHouse client at all: telemetry delayed", async () => {
    pingAnswers = "no-client";

    expect(
      (await ProjectServerImpactReader.read()).telemetryDelayed,
    ).not.toBeNull();
  });

  test("inserts pushed back: telemetry delayed, since the record's period when it saw it first", async () => {
    isBackpressured = true;
    periods = [open("clickhouse-insert-backpressure")];

    expect((await ProjectServerImpactReader.read()).telemetryDelayed).toEqual({
      since: OPENED,
    });

    // Pushed back no more: over, before the record's next check.
    isBackpressured = false;

    expect((await readAgain()).telemetryDelayed).toBeNull();
  });

  test("Valkey not connected: the record's finding says whether inserts are pushed back", async () => {
    isValkeyConnected = false;
    periods = [open("clickhouse-insert-backpressure")];

    expect((await ProjectServerImpactReader.read()).telemetryDelayed).toEqual({
      since: OPENED,
    });
  });

  test("a record that cannot be read: what the App sees, still", async () => {
    readPeriods.mockRejectedValue(new Error("relation does not exist"));
    pingAnswers = false;

    const answer: ProjectServerImpactAnswer =
      await ProjectServerImpactReader.read();

    expect(answer.telemetryDelayed).not.toBeNull();
    expect(answer.notificationsDelayed).toBeNull();
  });

  test("read at most every five seconds, whoever asks", async () => {
    periods = [open("global-probe-behind-1")];

    const [first, second] = await Promise.all([
      ProjectServerImpactReader.read(),
      ProjectServerImpactReader.read(),
    ]);
    const third: ProjectServerImpactAnswer =
      await ProjectServerImpactReader.read();

    expect(second).toEqual(first);
    expect(third).toEqual(first);
    expect(readPeriods).toHaveBeenCalledTimes(1);

    await readAgain();

    expect(readPeriods).toHaveBeenCalledTimes(2);
  });

  test("never on OneUptime Cloud: nothing read, nothing told", async () => {
    isBillingEnabled = true;
    pingAnswers = false;
    periods = [open("queue-backlog-WorkerCritical")];

    expect(await ProjectServerImpactReader.read()).toEqual(NO_SERVER_IMPACT);
    expect(readPeriods).not.toHaveBeenCalled();
  });
});
