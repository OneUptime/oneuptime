import Database from "../../../Server/Infrastructure/PostgresDatabase";
import QueueJobConnections from "../../../Server/Infrastructure/Postgres/QueueJobConnections";
import SchemaMigrationWait from "../../../Server/Infrastructure/Postgres/SchemaMigrationWait";
import {
  DatabaseConnectionShares,
  DatabaseQueueJobConnectionTimeoutMs,
  DisableQueueWorkers,
  MaxPostgresConnections,
  PostgresConnectionAcquireTimeoutMs,
  ReceivesIngressTraffic,
} from "../../../Server/EnvironmentConfig";
import GracefulShutdown from "../../../Server/Utils/GracefulShutdown";
import logger from "../../../Server/Utils/Logger";
import KeyedConcurrencyLimiter from "../../../Server/Utils/KeyedConcurrencyLimiter";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { DataSource, DataSourceOptions } from "typeorm";

/*
 * PostgresDatabase.connect() caps the connections queue jobs borrow from
 * the app's pool as soon as it is open (#7920): with the defaults - a
 * process that serves requests and runs the queue workers, a pool of 50 -
 * queue jobs hold at most 28 (the pool less a fifth kept for requests and
 * less probe scheduling's two lanes, #10819), each waiting up to 30 seconds
 * for one (DATABASE_QUEUE_JOB_CONNECTION_TIMEOUT_MS, #12158), not the 5 a
 * request waits for a checkout from the pool. The database is stubbed;
 * QueueJobConnections.limitsFor's own suite covers the other processes.
 */

const OPTIONS: DataSourceOptions = {
  type: "postgres",
  host: "db",
  migrationsRun: false,
} as DataSourceOptions;

describe("PostgresDatabase.connect() and the queue jobs' share of the pool", () => {
  let dataSource: DataSource | null = null;

  beforeEach(() => {
    (Database as unknown as { dataSource: DataSource | null }).dataSource =
      null;
    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation(() => {
        return undefined as never;
      });
    }
    jest.spyOn(Database, "getDatasourceOptions").mockReturnValue(OPTIONS);
    jest
      .spyOn(DataSource.prototype, "initialize")
      .mockImplementation(async function (this: DataSource) {
        Object.assign(this, { isInitialized: true });
        return this;
      });
    jest
      .spyOn(SchemaMigrationWait, "waitForPendingMigrations")
      .mockImplementation(async () => {
        return undefined;
      });
    jest.spyOn(GracefulShutdown, "registerHandler").mockImplementation(() => {
      return undefined as never;
    });
  });

  afterEach(() => {
    if (dataSource) {
      QueueJobConnections.uninstall(dataSource);
    }
    (Database as unknown as { dataSource: DataSource | null }).dataSource =
      null;
    jest.restoreAllMocks();
  });

  test("the defaults: queue jobs hold at most 28 of the pool's 50, and wait 30 seconds for one, not a request's 5", async () => {
    expect(DisableQueueWorkers).toBe(false);
    expect(ReceivesIngressTraffic).toBe(true);
    expect(MaxPostgresConnections).toBe(50);

    dataSource = await Database.connect();

    const limiter: KeyedConcurrencyLimiter | undefined =
      QueueJobConnections.limiterOf(dataSource);
    expect(limiter).toBeDefined();
    expect(limiter!.limits.maxRunning).toBe(28);
    expect(limiter!.limits.maxRunning).toBe(
      DatabaseConnectionShares.maxQueueJobConnections,
    );
    expect(limiter!.limits.maxWaitMs).toBe(DatabaseQueueJobConnectionTimeoutMs);
    expect(DatabaseQueueJobConnectionTimeoutMs).toBe(30000);
    expect(PostgresConnectionAcquireTimeoutMs).toBe(5000);
    expect(DatabaseConnectionShares.connectionsKeptForRequests).toBe(10);

    // And says so once, at boot, with the settings that change it.
    expect(logger.info).toHaveBeenCalledWith(
      expect.stringContaining("DATABASE_MAX_QUEUE_JOB_CONNECTIONS"),
    );
    expect(logger.info).toHaveBeenCalledWith(
      expect.stringContaining("so requests always have 10"),
    );
    expect(logger.info).toHaveBeenCalledWith(
      expect.stringContaining(
        "a job waits up to 30000\u00A0ms for one (DATABASE_QUEUE_JOB_CONNECTION_TIMEOUT_MS)",
      ),
    );
    expect(logger.info).toHaveBeenCalledWith(
      expect.stringContaining(
        "PROBE_SCHEDULING_MAX_CONCURRENT_MONITOR_TEST_REQUESTS",
      ),
    );
  });
});
