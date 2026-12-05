jest.mock("../../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import { QueueName } from "../../../../Server/Infrastructure/Queue";
import QueueLiveness, {
  QueueLivenessAnswer,
} from "../../../../Server/Infrastructure/QueueLiveness";
import Redis from "../../../../Server/Infrastructure/Redis";
import InfrastructureStatus from "../../../../Server/Infrastructure/Status";
import SelfHeartbeat, {
  SELF_HEARTBEAT_QUEUES,
  SELF_HEARTBEAT_TIMEOUT_MS,
} from "../../../../Server/Utils/InstanceHealth/SelfHeartbeat";
import logger from "../../../../Server/Utils/Logger";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import URL from "../../../../Types/API/URL";
import DatabaseNotConnectedException from "../../../../Types/Exception/DatabaseNotConnectedException";
import { SelfHeartbeatAttempt } from "../../../../Types/InstallationHealth/SelfHeartbeatHealth";
import { JSONObject } from "../../../../Types/JSON";
import API from "../../../../Utils/API";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";

/*
 * THE HEARTBEAT SOMEONE OUTSIDE ONEUPTIME WATCHES (#12784).
 *
 * With SELF_HEARTBEAT_URL set, a POST of the version every minute, but
 * only while PostgreSQL, ClickHouse and Valkey answer, a server takes the
 * jobs of paging, notifications and the scheduled jobs, and paging's run on
 * time: when any of them stops, the calls stop, and whoever watches the URL
 * hears of it. With the setting empty, no call at all. The last call is kept with
 * what the URL answered, for OneUptime Health, and the URL - which holds
 * the monitor's secret key - is never shown or logged: only its host.
 */

const URL_WITH_KEY: string =
  "https://oneuptime.com/heartbeat/2f1c8a9e-secret-key";
const NOW: Date = new Date("2026-12-04T12:00:00.000Z");

function queues(
  overrides: Partial<Record<QueueName, Partial<QueueLivenessAnswer>>> = {},
): Array<QueueLivenessAnswer> {
  return SELF_HEARTBEAT_QUEUES.map(
    (queueName: QueueName): QueueLivenessAnswer => {
      return {
        queueName,
        workers: 2,
        releases: [],
        overdue: 0,
        ...(overrides[queueName] || {}),
      };
    },
  );
}

let post: SpyInstance<typeof API.post>;
let setString: SpyInstance<typeof GlobalCache.setString>;
let checkStatus: SpyInstance<typeof InfrastructureStatus.checkStatus>;
let read: SpyInstance<typeof QueueLiveness.read>;

beforeEach(() => {
  // API.post is generic: its spy is of one instance of it, so it is cast back.
  post = jest
    .spyOn(API, "post")
    .mockResolvedValue(
      new HTTPResponse<JSONObject>(200, {}, {}) as HTTPResponse<JSONObject>,
    ) as unknown as SpyInstance<typeof API.post>;
  setString = jest.spyOn(GlobalCache, "setString").mockResolvedValue();
  checkStatus = jest
    .spyOn(InfrastructureStatus, "checkStatus")
    .mockResolvedValue();
  read = jest.spyOn(QueueLiveness, "read").mockResolvedValue(queues());
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();
});

describe("the heartbeat", () => {
  test("with no URL set, calls nothing and reads nothing", async () => {
    expect(await SelfHeartbeat.send({ url: "", now: NOW })).toBe(null);
    expect(await SelfHeartbeat.send({ url: "   ", now: NOW })).toBe(null);
    expect(post).not.toHaveBeenCalled();
    expect(checkStatus).not.toHaveBeenCalled();
    expect(read).not.toHaveBeenCalled();
    expect(setString).not.toHaveBeenCalled();
  });

  test("while all is well, POSTs the version to the URL, and keeps what it answered", async () => {
    const attempt: SelfHeartbeatAttempt | null = await SelfHeartbeat.send({
      url: URL_WITH_KEY,
      now: NOW,
    });

    expect(attempt).toEqual({
      at: NOW.toISOString(),
      statusCode: 200,
      error: null,
    });
    expect(checkStatus).toHaveBeenCalledWith(
      expect.objectContaining({
        checkRedisStatus: true,
        checkPostgresStatus: true,
        checkClickhouseStatus: true,
      }),
    );
    expect(read).toHaveBeenCalledWith({
      queueNames: [
        QueueName.WorkerCritical,
        QueueName.WorkerNotifications,
        QueueName.Worker,
      ],
    });
    expect(post).toHaveBeenCalledTimes(1);

    const call: Parameters<typeof API.post>[0] = post.mock.calls[0]![0];

    expect((call.url as URL).toString()).toBe(URL_WITH_KEY);
    expect(Object.keys(call.data as JSONObject)).toEqual(["version"]);
    expect(call.options).toEqual({ timeout: SELF_HEARTBEAT_TIMEOUT_MS });
    expect(setString).toHaveBeenCalledWith(
      "self-heartbeat",
      "last-attempt",
      JSON.stringify(attempt),
      { expiresInSeconds: 7 * 24 * 60 * 60 },
    );
  });

  test.each([
    ["PostgreSQL", "Postgres is not connected"],
    ["ClickHouse", "Clickhouse is not connected"],
    ["Valkey", "Valkey is not connected"],
  ])(
    "is not sent while %s does not answer",
    async (_datastore: string, message: string) => {
      checkStatus.mockRejectedValue(new DatabaseNotConnectedException(message));

      expect(await SelfHeartbeat.send({ url: URL_WITH_KEY, now: NOW })).toBe(
        null,
      );
      expect(post).not.toHaveBeenCalled();
      expect(logger.warn).toHaveBeenCalledWith(
        expect.stringContaining(message),
      );
    },
  );

  test("is not sent while no server takes the jobs of paging, notifications or the scheduled jobs", async () => {
    for (const queueName of SELF_HEARTBEAT_QUEUES) {
      read.mockResolvedValue(queues({ [queueName]: { workers: 0 } }));

      expect(await SelfHeartbeat.send({ url: URL_WITH_KEY, now: NOW })).toBe(
        null,
      );
    }

    expect(post).not.toHaveBeenCalled();
  });

  test("is not sent while paging's scheduled jobs are more than five minutes late", async () => {
    read.mockResolvedValue(
      queues({ [QueueName.WorkerCritical]: { overdue: 3 } }),
    );

    expect(await SelfHeartbeat.send({ url: URL_WITH_KEY, now: NOW })).toBe(
      null,
    );
    expect(post).not.toHaveBeenCalled();
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("WorkerCritical"),
    );
  });

  test("is sent while only notifications or other scheduled jobs are late: a burst of them is not OneUptime stopping", async () => {
    read.mockResolvedValue(
      queues({
        [QueueName.WorkerNotifications]: { overdue: 40 },
        [QueueName.Worker]: { overdue: 2 },
      }),
    );

    expect(
      (await SelfHeartbeat.send({ url: URL_WITH_KEY, now: NOW }))?.statusCode,
    ).toBe(200);
    expect(post).toHaveBeenCalledTimes(1);
  });

  test("is sent where Valkey would not count the workers: this job runs on one of them", async () => {
    read.mockResolvedValue(
      queues({
        [QueueName.WorkerCritical]: { workers: null },
        [QueueName.WorkerNotifications]: { workers: null },
        [QueueName.Worker]: { workers: null },
      }),
    );

    expect(
      (await SelfHeartbeat.send({ url: URL_WITH_KEY, now: NOW }))?.statusCode,
    ).toBe(200);
  });

  test("a URL that does not take it is kept, and logged by its host alone", async () => {
    post.mockResolvedValue(
      new HTTPErrorResponse(404, { message: "Not found" }, {}),
    );

    expect(await SelfHeartbeat.send({ url: URL_WITH_KEY, now: NOW })).toEqual({
      at: NOW.toISOString(),
      statusCode: 404,
      error: null,
    });
    expect(setString).toHaveBeenCalled();

    const logged: string = JSON.stringify(
      (logger.warn as unknown as Mock).mock.calls,
    );

    expect(logged).toContain("oneuptime.com");
    expect(logged).not.toContain("secret-key");
  });

  test("a URL that does not answer is kept with why, never with the URL's key", async () => {
    post.mockRejectedValue(new Error(`connect ETIMEDOUT for ${URL_WITH_KEY}`));

    const attempt: SelfHeartbeatAttempt | null = await SelfHeartbeat.send({
      url: URL_WITH_KEY,
      now: NOW,
    });

    expect(attempt?.statusCode).toBe(null);
    expect(attempt?.error).toContain("ETIMEDOUT");
    expect(attempt?.error).not.toContain("secret-key");
    expect(
      JSON.stringify((logger.warn as unknown as Mock).mock.calls),
    ).not.toContain("secret-key");
  });

  test("a setting that is no http or https URL is never called", async () => {
    const attempt: SelfHeartbeatAttempt | null = await SelfHeartbeat.send({
      url: "ftp://example.test/heartbeat",
      now: NOW,
    });

    expect(post).not.toHaveBeenCalled();
    expect(attempt).toEqual({
      at: NOW.toISOString(),
      statusCode: null,
      error: "SELF_HEARTBEAT_URL is not an http or https URL.",
    });
  });
});

describe("the heartbeat, as OneUptime Health reads it", () => {
  test("is nothing on a server that sends none", async () => {
    expect(await SelfHeartbeat.getSelfHeartbeat("")).toBe(null);
  });

  test("names the host alone, and the last heartbeat sent", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(GlobalCache, "getString").mockResolvedValue(
      JSON.stringify({
        at: NOW.toISOString(),
        statusCode: 200,
        error: null,
      }),
    );

    expect(await SelfHeartbeat.getSelfHeartbeat(URL_WITH_KEY)).toEqual({
      host: "oneuptime.com",
      lastAttempt: { at: NOW.toISOString(), statusCode: 200, error: null },
    });
  });

  test("while none was sent yet, says so", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(GlobalCache, "getString").mockResolvedValue(null);

    expect(await SelfHeartbeat.getSelfHeartbeat(URL_WITH_KEY)).toEqual({
      host: "oneuptime.com",
      lastAttempt: null,
    });
  });

  test("says nothing while Valkey is not connected", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(false);

    expect(await SelfHeartbeat.getSelfHeartbeat(URL_WITH_KEY)).toBe(null);
  });

  // #12759: OneUptime Health names the check as one that could not run, with why.
  test("a read that fails throws, so it is never read as none sent", async () => {
    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest
      .spyOn(GlobalCache, "getString")
      .mockRejectedValue(new Error("Cache is not connected"));

    await expect(SelfHeartbeat.getSelfHeartbeat(URL_WITH_KEY)).rejects.toThrow(
      "Cache is not connected",
    );
  });
});
