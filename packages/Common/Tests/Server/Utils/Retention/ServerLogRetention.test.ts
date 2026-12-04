import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import GlobalConfigService from "../../../../Server/Services/GlobalConfigService";
import FindOneByID from "../../../../Server/Types/Database/FindOneByID";
import ServerLogRetention from "../../../../Server/Utils/Retention/ServerLogRetention";
import { JSONValue } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  LogRetentionInDays,
  LogRetentionKind,
} from "../../../../Types/Retention/LogRetention";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * HOW LONG THIS SERVER KEEPS ITS NOTIFICATION AND RUN LOGS (issue #12202),
 * ITS AI HISTORY (#12205) AND ITS MONITORS' STATUS HISTORY (#12211), AS A
 * RUN OF THE PURGE READS IT: the lengths a master admin set, read from the
 * server's one GlobalConfig row as OneUptime, and nothing else. A server
 * with no row yet, an empty length, or one that is no number of days keeps
 * every row of its kind; a length under the kind's shortest choice -
 * written straight to the database - deletes no more than that choice.
 * Where billing is on, a run follows only the monitor status history's.
 */

function storedConfig(values: Record<string, JSONValue>): GlobalConfig {
  const config: GlobalConfig = new GlobalConfig();

  for (const [column, value] of Object.entries(values)) {
    config.setColumnValue(column, value);
  }

  return config;
}

function readFrom(
  config: GlobalConfig | null,
): SpyInstance<typeof GlobalConfigService.findOneById> {
  return jest
    .spyOn(GlobalConfigService, "findOneById")
    .mockResolvedValue(config);
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ServerLogRetention.read", () => {
  test("reads the four lengths from the server's settings, as OneUptime, and nothing else", async () => {
    const find: SpyInstance<typeof GlobalConfigService.findOneById> = readFrom(
      storedConfig({
        notificationLogRetentionInDays: 30,
        runLogRetentionInDays: 90,
        aiHistoryRetentionInDays: 180,
        monitorStatusHistoryRetentionInDays: 730,
      }),
    );

    expect(await ServerLogRetention.read()).toEqual({
      [LogRetentionKind.NotificationLogs]: 30,
      [LogRetentionKind.RunLogs]: 90,
      [LogRetentionKind.AIHistory]: 180,
      [LogRetentionKind.MonitorStatusHistory]: 730,
    });

    expect(find).toHaveBeenCalledTimes(1);

    const request: FindOneByID<GlobalConfig> = find.mock.calls[0]![0];

    expect(request.id.toString()).toBe(ObjectID.getZeroObjectID().toString());
    expect(request.select).toEqual({
      notificationLogRetentionInDays: true,
      runLogRetentionInDays: true,
      aiHistoryRetentionInDays: true,
      monitorStatusHistoryRetentionInDays: true,
    });
    expect(request.props).toEqual({ isRoot: true });
  });

  test("each length a master admin picks is read as itself", async () => {
    readFrom(
      storedConfig({
        notificationLogRetentionInDays: 365,
        runLogRetentionInDays: 1095,
        aiHistoryRetentionInDays: 30,
        monitorStatusHistoryRetentionInDays: 1825,
      }),
    );

    expect(await ServerLogRetention.read()).toEqual({
      [LogRetentionKind.NotificationLogs]: 365,
      [LogRetentionKind.RunLogs]: 1095,
      [LogRetentionKind.AIHistory]: 30,
      [LogRetentionKind.MonitorStatusHistory]: 1825,
    });
  });

  test("a server with no settings yet keeps every log", async () => {
    readFrom(null);

    const lengths: LogRetentionInDays = await ServerLogRetention.read();

    expect(lengths).toEqual({
      [LogRetentionKind.NotificationLogs]: 0,
      [LogRetentionKind.RunLogs]: 0,
      [LogRetentionKind.AIHistory]: 0,
      [LogRetentionKind.MonitorStatusHistory]: 0,
    });
  });

  test("Forever (empty) keeps every log of its kind, and only of its kind", async () => {
    readFrom(
      storedConfig({
        notificationLogRetentionInDays: null,
        runLogRetentionInDays: 180,
        aiHistoryRetentionInDays: 90,
        // Where every server starts: no length, so every status change stays.
        monitorStatusHistoryRetentionInDays: null,
      }),
    );

    expect(await ServerLogRetention.read()).toEqual({
      [LogRetentionKind.NotificationLogs]: 0,
      [LogRetentionKind.RunLogs]: 180,
      [LogRetentionKind.AIHistory]: 90,
      [LogRetentionKind.MonitorStatusHistory]: 0,
    });
  });

  test("a length that is no number of days keeps every log", async () => {
    readFrom(
      storedConfig({
        notificationLogRetentionInDays: -5,
        runLogRetentionInDays: "forever",
        aiHistoryRetentionInDays: 0,
        monitorStatusHistoryRetentionInDays: "a year",
      }),
    );

    expect(await ServerLogRetention.read()).toEqual({
      [LogRetentionKind.NotificationLogs]: 0,
      [LogRetentionKind.RunLogs]: 0,
      [LogRetentionKind.AIHistory]: 0,
      [LogRetentionKind.MonitorStatusHistory]: 0,
    });
  });

  test("a length under the shortest choice, written straight to the database, deletes no more than that choice", async () => {
    readFrom(
      storedConfig({
        notificationLogRetentionInDays: 1,
        runLogRetentionInDays: 7,
        aiHistoryRetentionInDays: 1,
        // Shorter than an SLO looks back: held to the shortest choice, 400 days.
        monitorStatusHistoryRetentionInDays: 30,
      }),
    );

    expect(await ServerLogRetention.read()).toEqual({
      [LogRetentionKind.NotificationLogs]: 7,
      [LogRetentionKind.RunLogs]: 90,
      [LogRetentionKind.AIHistory]: 30,
      [LogRetentionKind.MonitorStatusHistory]: 400,
    });
  });

  test("a read that fails is the caller's to handle", async () => {
    jest
      .spyOn(GlobalConfigService, "findOneById")
      .mockRejectedValue(new Error("connection reset"));

    await expect(ServerLogRetention.read()).rejects.toThrow("connection reset");
  });
});

describe("ServerLogRetention.forPurge", () => {
  const lengths: LogRetentionInDays = {
    [LogRetentionKind.NotificationLogs]: 30,
    [LogRetentionKind.RunLogs]: 90,
    [LogRetentionKind.AIHistory]: 90,
    [LogRetentionKind.MonitorStatusHistory]: 730,
  };

  test("where billing is off, a run follows every length the server's admin set", () => {
    expect(ServerLogRetention.forPurge(lengths, false)).toEqual(lengths);
  });

  test("on OneUptime Cloud (billing on), a run follows only the monitor status history's: Cloud keeps its own windows for its logs (#12211)", () => {
    expect(ServerLogRetention.forPurge(lengths, true)).toEqual({
      [LogRetentionKind.MonitorStatusHistory]: 730,
    });
    // Kept in full there too, until a length is picked.
    expect(
      ServerLogRetention.forPurge(
        { ...lengths, [LogRetentionKind.MonitorStatusHistory]: 0 },
        true,
      ),
    ).toEqual({
      [LogRetentionKind.MonitorStatusHistory]: 0,
    });
  });

  test("the lengths handed in are never changed", () => {
    const before: LogRetentionInDays = { ...lengths };

    ServerLogRetention.forPurge(lengths, true);
    ServerLogRetention.forPurge(lengths, false)[LogRetentionKind.AIHistory] = 1;

    expect(lengths).toEqual(before);
  });
});
