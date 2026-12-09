import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import { ClickhouseClient } from "../../../Server/Infrastructure/ClickhouseDatabase";
import { ClickHouseClientConfigOptions } from "../../../Server/Infrastructure/ClickhouseConfig";
import ClickhouseReconnect, {
  CLICKHOUSE_RECONNECT_INTERVAL_SECONDS,
  ClickhousePool,
} from "../../../Server/Infrastructure/ClickhouseReconnect";
import GracefulShutdown from "../../../Server/Utils/GracefulShutdown";
import logger from "../../../Server/Utils/Logger";

/*
 * #12925: a pod whose role starts without ClickHouse (the chart's ingest
 * tier, the status pages) left its pools unconnected when ClickHouse did not
 * answer as it started, until the pod was restarted, which nothing did. Now
 * they are tried again every 10 seconds until each has connected, with one
 * ERROR line as the wait begins and one INFO line when it ends.
 */

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      info: jest.fn(),
      debug: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("../../../Server/Utils/GracefulShutdown", () => {
  return {
    __esModule: true,
    default: {
      isInProgress: jest.fn(() => {
        return false;
      }),
      registerHandler: jest.fn(),
      whenStarted: jest.fn(() => {
        return new Promise<void>(() => {});
      }),
    },
    ShutdownPriority: { DataStores: 40 },
  };
});

const errorLog: Mock<(message: unknown) => void> =
  logger.error as unknown as Mock<(message: unknown) => void>;
const infoLog: Mock<(message: unknown) => void> =
  logger.info as unknown as Mock<(message: unknown) => void>;
const isInProgress: Mock<() => boolean> =
  GracefulShutdown.isInProgress as unknown as Mock<() => boolean>;

const INTERVAL_MS: number = CLICKHOUSE_RECONNECT_INTERVAL_SECONDS * 1000;

function refused(): Error {
  return Object.assign(new Error("connect ECONNREFUSED 10.0.0.5:8123"), {
    code: "ECONNREFUSED",
  });
}

// Whether ClickHouse answers the fake pools.
let clickhouseAnswers: boolean = false;

class FakePool {
  public connected: boolean = false;
  public readonly connectOnce: Mock<() => Promise<ClickhouseClient>>;

  public constructor(
    private readonly url: string,
    private readonly readReplica: boolean = false,
  ) {
    this.connectOnce = jest.fn(async (): Promise<ClickhouseClient> => {
      if (!clickhouseAnswers) {
        throw refused();
      }

      this.connected = true;
      return {} as ClickhouseClient;
    });
  }

  public isConnected(): boolean {
    return this.connected;
  }

  public getDatasourceOptions(): ClickHouseClientConfigOptions {
    return { url: this.url };
  }

  public isReadReplicaDatabase(): boolean {
    return this.readReplica;
  }

  public asPool(): ClickhousePool {
    return this as unknown as ClickhousePool;
  }
}

// Lets the promises a round settles run.
async function settle(): Promise<void> {
  for (let round: number = 0; round < 10; round++) {
    await Promise.resolve();
  }
}

async function nextRound(): Promise<void> {
  jest.advanceTimersByTime(INTERVAL_MS);
  await settle();
}

describe("ClickhouseReconnect", () => {
  beforeEach(() => {
    jest.useFakeTimers();
    jest.setSystemTime(new Date("2026-12-04T12:00:00.000Z"));
    clickhouseAnswers = false;
    errorLog.mockClear();
    infoLog.mockClear();
    isInProgress.mockReturnValue(false);
  });

  afterEach(() => {
    ClickhouseReconnect.stop();
    jest.clearAllTimers();
    jest.useRealTimers();
  });

  test("says once why ClickHouse is not connected, what to check, and what answers 503 until it is", () => {
    const pools: Array<FakePool> = [
      new FakePool("http://clickhouse:8123"),
      new FakePool("http://clickhouse:8123"),
      new FakePool("http://clickhouse:8123"),
    ];

    ClickhouseReconnect.start({
      pools: pools.map((pool: FakePool) => {
        return pool.asPool();
      }),
      error: refused(),
      role: "ingest",
    });

    expect(errorLog).toHaveBeenCalledTimes(1);
    expect(errorLog).toHaveBeenCalledWith(
      "ClickHouse at clickhouse:8123 is not connected: connection refused (ECONNREFUSED). Check that ClickHouse is running, and CLICKHOUSE_HOST and CLICKHOUSE_PORT in config.env (Helm: externalClickhouse.host and externalClickhouse.port). This process (APP_ROLE=ingest) runs on without it: until it connects, its requests that read or write ClickHouse answer 503 with Retry-After. Trying again every 10 s.",
    );
    expect(ClickhouseReconnect.isWaiting()).toBe(true);
  });

  test("tries every 10 seconds, connects every pool in the first round after ClickHouse answers, says so once and stops", async () => {
    const pools: Array<FakePool> = [
      new FakePool("http://clickhouse:8123"),
      new FakePool("http://clickhouse:8123"),
      new FakePool("http://clickhouse:8123"),
    ];

    ClickhouseReconnect.start({
      pools: pools.map((pool: FakePool) => {
        return pool.asPool();
      }),
      error: refused(),
      role: "ingest",
    });

    // Nothing before the first 10 seconds are up.
    jest.advanceTimersByTime(INTERVAL_MS - 1);
    await settle();
    expect(pools[0]!.connectOnce).not.toHaveBeenCalled();

    jest.advanceTimersByTime(1);
    await settle();
    // ClickHouse is still away: the round ends at the first pool.
    expect(pools[0]!.connectOnce).toHaveBeenCalledTimes(1);
    expect(pools[1]!.connectOnce).not.toHaveBeenCalled();

    await nextRound();
    await nextRound();
    expect(pools[0]!.connectOnce).toHaveBeenCalledTimes(3);
    // Still the one ERROR line.
    expect(errorLog).toHaveBeenCalledTimes(1);
    expect(infoLog).not.toHaveBeenCalled();

    clickhouseAnswers = true;
    await nextRound();

    for (const pool of pools) {
      expect(pool.isConnected()).toBe(true);
    }
    expect(infoLog).toHaveBeenCalledTimes(1);
    expect(infoLog).toHaveBeenCalledWith(
      "Connected to ClickHouse at clickhouse:8123 after 40 s: this process's requests that read or write ClickHouse work again.",
    );
    expect(ClickhouseReconnect.isWaiting()).toBe(false);

    // Nothing more is tried.
    await nextRound();
    await nextRound();
    expect(pools[0]!.connectOnce).toHaveBeenCalledTimes(4);
    expect(errorLog).toHaveBeenCalledTimes(1);
  });

  test("only the pools that did not connect are tried, and one connected meanwhile is left alone", async () => {
    const read: FakePool = new FakePool("http://clickhouse:8123");
    const ingest: FakePool = new FakePool("http://clickhouse:8123");
    const migration: FakePool = new FakePool("http://clickhouse:8123");
    read.connected = true;

    ClickhouseReconnect.start({
      pools: [read.asPool(), ingest.asPool(), migration.asPool()],
      error: refused(),
      role: "status-page",
    });

    // Connected by its first use (ensureConnected), before the next round.
    migration.connected = true;
    clickhouseAnswers = true;
    await nextRound();

    expect(read.connectOnce).not.toHaveBeenCalled();
    expect(ingest.connectOnce).toHaveBeenCalledTimes(1);
    expect(migration.connectOnce).not.toHaveBeenCalled();
    expect(infoLog).toHaveBeenCalledTimes(1);
  });

  test("with every pool connected, there is nothing to say or do", () => {
    const pool: FakePool = new FakePool("http://clickhouse:8123");
    pool.connected = true;

    ClickhouseReconnect.start({
      pools: [pool.asPool()],
      error: refused(),
      role: "ingest",
    });

    expect(errorLog).not.toHaveBeenCalled();
    expect(ClickhouseReconnect.isWaiting()).toBe(false);
    expect(jest.getTimerCount()).toBe(0);
  });

  test("a read replica: each address once, and the read replica's settings to check", () => {
    ClickhouseReconnect.start({
      pools: [
        new FakePool("http://clickhouse-read:8123", true).asPool(),
        new FakePool("http://clickhouse:8123").asPool(),
        new FakePool("http://clickhouse:8123").asPool(),
      ],
      error: refused(),
      role: "ingest",
    });

    expect(errorLog).toHaveBeenCalledWith(
      expect.stringMatching(
        /^ClickHouse at clickhouse-read:8123 and clickhouse:8123 is not connected: connection refused \(ECONNREFUSED\)\. Check that the ClickHouse read replica is running, /,
      ),
    );
  });

  test("no round starts once a graceful shutdown has begun", async () => {
    const pool: FakePool = new FakePool("http://clickhouse:8123");

    ClickhouseReconnect.start({
      pools: [pool.asPool()],
      error: refused(),
      role: "ingest",
    });

    isInProgress.mockReturnValue(true);
    await nextRound();

    expect(pool.connectOnce).not.toHaveBeenCalled();
    expect(ClickhouseReconnect.isWaiting()).toBe(false);
    expect(jest.getTimerCount()).toBe(0);
  });

  test("a round still running when it is stopped ends without a word or another round", async () => {
    const pool: FakePool = new FakePool("http://clickhouse:8123");
    let answer: (() => void) | null = null;
    pool.connectOnce.mockImplementation(() => {
      return new Promise<ClickhouseClient>(
        (resolve: (client: ClickhouseClient) => void) => {
          answer = () => {
            pool.connected = true;
            resolve({} as ClickhouseClient);
          };
        },
      );
    });

    ClickhouseReconnect.start({
      pools: [pool.asPool()],
      error: refused(),
      role: "ingest",
    });
    await nextRound();
    expect(pool.connectOnce).toHaveBeenCalledTimes(1);

    ClickhouseReconnect.stop();
    answer!();
    await settle();

    expect(infoLog).not.toHaveBeenCalled();
    expect(jest.getTimerCount()).toBe(0);
  });
});
