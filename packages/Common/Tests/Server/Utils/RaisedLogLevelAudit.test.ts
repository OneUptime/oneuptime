import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../../Models/DatabaseModels/InstanceHealthLog";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import InstanceHealthLogService from "../../../Server/Services/InstanceHealthLogService";
import ConfigLogLevel from "../../../Server/Types/ConfigLogLevel";
import logger from "../../../Server/Utils/Logger";
import RaisedLogLevelAudit from "../../../Server/Utils/RaisedLogLevelAudit";
import {
  RaisedLogLevel,
  RaisedLogLevelService,
} from "../../../Types/AdminDashboard/RaisedLogLevel";
import {
  getInstanceHealthLogEnglish,
  parseInstanceHealthLogWords,
} from "../../../Types/InstallationHealth/InstanceHealthLogWords";
import { messageOfPrintedLine } from "../../Helpers/PrintedLogLine";

/*
 * THE AUDIT TRAIL OF RAISED LOG LEVELS (#12835): who raised which service's
 * level, to what and until when, a raise ended early, and one that ran out,
 * in OneUptime Health > Instance Logs and in the server's log at every
 * LOG_LEVEL but OFF.
 */

const RAISE: RaisedLogLevel = {
  service: RaisedLogLevelService.Worker,
  level: "DEBUG",
  raisedAt: "2026-12-04T10:00:00.000Z",
  until: "2026-12-04T10:15:00.000Z",
  raisedByUserId: "admin-1",
};

let rows: Array<InstanceHealthLog>;
let printed: Array<string>;
let claimed: Set<string>;

beforeEach(() => {
  rows = [];
  printed = [];
  claimed = new Set();

  jest
    .spyOn(InstanceHealthLogService, "create")
    .mockImplementation((async (data: {
      data: InstanceHealthLog;
    }): Promise<InstanceHealthLog> => {
      rows.push(data.data);
      return data.data;
    }) as never);

  jest
    .spyOn(GlobalCache, "setStringIfNotExists")
    .mockImplementation(
      async (namespace: string, key: string): Promise<boolean> => {
        const name: string = `${namespace}-${key}`;

        if (claimed.has(name)) {
          return false;
        }

        claimed.add(name);
        return true;
      },
    );

  jest
    .spyOn(console, "info")
    .mockImplementation((...args: Array<unknown>): void => {
      printed.push(messageOfPrintedLine(args[0]));
    });

  // An install at ERROR still says who raised a level.
  jest
    .spyOn(logger, "getConfiguredLogLevel")
    .mockReturnValue(ConfigLogLevel.ERROR);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Instance Logs records", () => {
  test("a raise: who raised which service's level, to what, and until when", async () => {
    await RaisedLogLevelAudit.recordRaised(RAISE);

    const message: string =
      "Master admin admin-1 raised the log level of the worker to DEBUG until 2026-12-04T10:15:00.000Z. It goes back to LOG_LEVEL by itself then.";

    expect(rows).toHaveLength(1);
    expect(rows[0]!.eventType).toBe(InstanceHealthLogEventType.LogLevelRaised);
    expect(rows[0]!.status).toBe(InstanceHealthLogStatus.Succeeded);
    expect(rows[0]!.message).toBe(message);
    expect(rows[0]!.metadata).toEqual({
      service: "worker",
      level: "DEBUG",
      raisedAt: RAISE.raisedAt,
      until: RAISE.until,
      raisedByUserId: "admin-1",
    });
    expect(rows[0]!.completedAt).toBeUndefined();
    expect(printed).toEqual([message]);

    // The words it keeps, which Instance Logs writes in the reader's language (#12803), say the same.
    expect(
      getInstanceHealthLogEnglish(
        parseInstanceHealthLogWords(
          rows[0]!.messageTemplate,
          rows[0]!.messageValues,
        )!,
      ),
    ).toBe(message);
  });

  test("a raise ended early, and by whom", async () => {
    await RaisedLogLevelAudit.recordEnded({
      raise: RAISE,
      endedByUserId: "admin-2",
    });

    expect(rows).toHaveLength(1);
    expect(rows[0]!.eventType).toBe(
      InstanceHealthLogEventType.LogLevelRaiseEnded,
    );
    expect(rows[0]!.message).toBe(
      "Master admin admin-2 ended the raise of the log level of the worker to DEBUG before 2026-12-04T10:15:00.000Z: back to LOG_LEVEL.",
    );
    expect(rows[0]!.metadata).toEqual(
      expect.objectContaining({ endedByUserId: "admin-2" }),
    );
    expect(rows[0]!.completedAt).toBeInstanceOf(Date);
  });

  test("a raise that ran out, once whichever processes saw it go", async () => {
    await RaisedLogLevelAudit.recordRanOut(RAISE);
    await RaisedLogLevelAudit.recordRanOut({ ...RAISE });
    await RaisedLogLevelAudit.recordRanOut({ ...RAISE });

    expect(rows).toHaveLength(1);
    expect(rows[0]!.eventType).toBe(
      InstanceHealthLogEventType.LogLevelRaiseRanOut,
    );
    expect(rows[0]!.message).toBe(
      "The raise of the log level of the worker to DEBUG ran out at 2026-12-04T10:15:00.000Z: back to LOG_LEVEL.",
    );
    expect(rows[0]!.completedAt).toEqual(new Date(RAISE.until));
  });

  test("a raise ended early is not recorded as run out as well", async () => {
    await RaisedLogLevelAudit.recordEnded({
      raise: RAISE,
      endedByUserId: "admin-2",
    });
    // A process that still held it, and saw its time run out.
    await RaisedLogLevelAudit.recordRanOut(RAISE);

    expect(
      rows.map((row: InstanceHealthLog) => {
        return row.eventType;
      }),
    ).toEqual([InstanceHealthLogEventType.LogLevelRaiseEnded]);
  });

  test("an early end holds its claim until an hour after the raise would have run out", async () => {
    jest.useFakeTimers({ now: Date.parse("2026-12-04T10:05:00.000Z") });

    try {
      await RaisedLogLevelAudit.recordEnded({
        raise: RAISE,
        endedByUserId: "admin-2",
      });
    } finally {
      jest.useRealTimers();
    }

    expect(GlobalCache.setStringIfNotExists).toHaveBeenCalledWith(
      "log-level-ran-out",
      `worker-${RAISE.until}`,
      "1",
      { expiresInSeconds: 10 * 60 + 60 * 60 },
    );
  });

  test("an early end is recorded when Valkey cannot be reached", async () => {
    jest
      .spyOn(GlobalCache, "setStringIfNotExists")
      .mockRejectedValue(new Error("Cache is not connected"));
    jest.spyOn(logger, "debug").mockImplementation((): void => {
      return undefined;
    });

    await RaisedLogLevelAudit.recordEnded({
      raise: RAISE,
      endedByUserId: "admin-2",
    });

    expect(rows).toHaveLength(1);
    expect(rows[0]!.eventType).toBe(
      InstanceHealthLogEventType.LogLevelRaiseEnded,
    );
  });

  test("the next raise of the same service runs out on its own", async () => {
    await RaisedLogLevelAudit.recordRanOut(RAISE);
    await RaisedLogLevelAudit.recordRanOut({
      ...RAISE,
      raisedAt: "2026-12-04T11:00:00.000Z",
      until: "2026-12-04T12:00:00.000Z",
    });

    expect(rows).toHaveLength(2);
  });

  test("a master admin the server could not name is still recorded", async () => {
    await RaisedLogLevelAudit.recordRaised({
      ...RAISE,
      service: RaisedLogLevelService.Probe,
      raisedByUserId: null,
    });

    expect(rows[0]!.message).toBe(
      "A master admin raised the log level of the global probes to DEBUG until 2026-12-04T10:15:00.000Z. It goes back to LOG_LEVEL by itself then.",
    );
  });
});
