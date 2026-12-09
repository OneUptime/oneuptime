import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { getFleetProcesses } from "../../API/AdminHealthProcesses";
import Redis from "Common/Server/Infrastructure/Redis";
import FleetProcessRegistry from "Common/Server/Utils/Fleet/FleetProcessRegistry";
import * as RedisHealth from "Common/Server/Utils/InstanceHealth/RedisHealth";
import { RedisInfoSnapshot } from "Common/Server/Utils/InstanceHealth/RedisHealth";
import logger from "Common/Server/Utils/Logger";
import {
  FleetProcessSource,
  FleetProcessesAnswer,
} from "Common/Types/Fleet/FleetProcess";
import { FleetRole } from "Common/Types/Fleet/FleetRole";
import { JSONObject } from "Common/Types/JSON";
import type { SpyInstance } from "jest-mock";
import {
  MESSAGE_WITH_A_SECRET,
  MESSAGE_WITH_A_SECRET_SCRUBBED,
} from "./MessageWithASecret";

/*
 * EVERY RUNNING ONEUPTIME PROCESS, AND VALKEY'S RELEASE (#12796): what
 * GET /admin/health/running-processes and the support bundle's
 * `runningProcesses` say - each process with its role, its host and its
 * release, whether they run one release, and the release of Valkey (and of
 * the queue Valkey, where it is a server of its own). What cannot be read
 * is said as such, with credentials scrubbed out of Valkey's own error.
 */

const SECRET: string = "hunter2";

const answer: FleetProcessesAnswer = {
  source: FleetProcessSource.Fleet,
  unavailableReason: null,
  processes: [
    {
      role: FleetRole.App,
      hostname: "oneuptime-app-6f7-q2",
      version: "10.0.1",
      gitSha: "a1b2c3d",
      startedAt: "2026-12-04T08:00:00.000Z",
      lastSeenAt: "2026-12-04T12:00:00.000Z",
    },
    {
      role: FleetRole.Worker,
      hostname: "oneuptime-worker-7d9f8-abcde",
      version: "9.9.0",
      gitSha: null,
      startedAt: null,
      lastSeenAt: "2026-12-04T11:59:30.000Z",
    },
  ],
  stoppedReporting: [],
  versions: [
    { version: "10.0.1", processes: 1 },
    { version: "9.9.0", processes: 1 },
  ],
  isMixedVersions: true,
  isTruncated: false,
  reportEverySeconds: 60,
  staleAfterSeconds: 180,
};

const valkeyAt: (version: string | undefined) => RedisInfoSnapshot = (
  version: string | undefined,
): RedisInfoSnapshot => {
  return {
    usedMemoryInBytes: 1,
    maxMemoryInBytes: 0,
    maxMemoryPolicy: "noeviction",
    memoryUtilizationPercent: null,
    connectedClients: 1,
    maxClients: null,
    clientUtilizationPercent: null,
    blockedClients: 0,
    evictedKeys: 0,
    rejectedConnections: 0,
    rdbLastBgsaveStatus: "ok",
    isAofEnabled: false,
    aofLastWriteStatus: "ok",
    aofLastBgrewriteStatus: "ok",
    uptimeInSeconds: 1,
    ...(version ? { engine: "valkey", version } : {}),
  };
};

let read: SpyInstance<typeof FleetProcessRegistry.read>;

beforeEach(() => {
  read = jest.spyOn(FleetProcessRegistry, "read").mockResolvedValue(answer);
  jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(false);
  jest
    .spyOn(RedisHealth, "getRedisInfoSnapshot")
    .mockResolvedValue(valkeyAt("8.1.10"));
  jest.spyOn(logger, "debug").mockImplementation((): void => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("getFleetProcesses", () => {
  test("says every running process, whether they run one release, and Valkey's release", async () => {
    const processes: JSONObject = await getFleetProcesses();

    expect(read).toHaveBeenCalledTimes(1);
    expect(processes).toEqual({
      ...(JSON.parse(JSON.stringify(answer)) as JSONObject),
      valkey: { engine: "valkey", version: "8.1.10" },
    });
    expect(processes).not.toHaveProperty("queueValkey");
  });

  test("says the queue Valkey's release too, where it is a server of its own", async () => {
    jest.spyOn(Redis, "isQueueValkeySeparate").mockReturnValue(true);
    jest
      .spyOn(RedisHealth, "getQueueRedisInfoSnapshot")
      .mockResolvedValue(valkeyAt("7.2.5"));

    const processes: JSONObject = await getFleetProcesses();

    expect(processes["queueValkey"]).toEqual({
      engine: "valkey",
      version: "7.2.5",
    });
  });

  test("a release that cannot be read is null, and Valkey's own error is scrubbed", async () => {
    read.mockResolvedValue({
      ...answer,
      source: FleetProcessSource.ThisProcess,
      unavailableReason: `Valkey could not be read (connect redis://default:${SECRET}@valkey:6379 failed), so the other OneUptime processes cannot be listed.`,
    });
    jest
      .spyOn(RedisHealth, "getRedisInfoSnapshot")
      .mockRejectedValue(new Error("connection is closed"));

    const processes: JSONObject = await getFleetProcesses();

    expect(processes["source"]).toBe("this-process");
    expect(processes["valkey"]).toBeNull();
    expect(processes["unavailableReason"]).toContain(
      "Valkey could not be read",
    );
    expect(JSON.stringify(processes)).not.toContain(SECRET);

    // A Valkey that says no release.
    jest
      .spyOn(RedisHealth, "getRedisInfoSnapshot")
      .mockResolvedValue(valkeyAt(undefined));

    expect((await getFleetProcesses())["valkey"]).toBeNull();
  });

  test("says why the processes cannot be listed in words, the word after a keyword too, with the secret out (#13393)", async () => {
    read.mockResolvedValue({
      ...answer,
      source: FleetProcessSource.ThisProcess,
      unavailableReason: MESSAGE_WITH_A_SECRET,
    });

    expect((await getFleetProcesses())["unavailableReason"]).toBe(
      MESSAGE_WITH_A_SECRET_SCRUBBED,
    );
  });
});
