import fs from "fs";
import path from "path";
import {
  describe,
  expect,
  jest,
  test,
  beforeEach,
  afterEach,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import {
  DatabaseSystemName,
  recordDatabaseCallMetrics,
  summarizeStatement,
  traceDatabaseCall,
} from "../../../../Server/Utils/Telemetry/DatabaseClientSpan";
import {
  describePostgresStatement,
  getPostgresServer,
} from "../../../../Server/Utils/Telemetry/PostgresQuerySpans";
import RedisCommandSpans from "../../../../Server/Utils/Telemetry/RedisCommandSpans";
import QueueWorker from "../../../../Server/Infrastructure/QueueWorker";
import { QueueName } from "../../../../Server/Infrastructure/Queue";
import Telemetry from "../../../../Server/Utils/Telemetry";
import AppMetrics from "../../../../Server/Utils/Telemetry/AppMetrics";
import TelemetryContext from "../../../../Server/Utils/Telemetry/TelemetryContext";
import BasicCron from "../../../../Server/Utils/BasicCron";
import ClientRateLimitCounter from "../../../../Server/Utils/RateLimit/ClientRateLimitCounter";
import Redis from "../../../../Server/Infrastructure/Redis";
import logger from "../../../../Server/Utils/Logger";
import cron from "node-cron";

interface MetricRecord {
  value: number;
  attributes?: Record<string, unknown> | undefined;
}

describe("Core & Infrastructure Self-Observability Metrics and Spans", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("DatabaseClientSpan CTE parsing and metrics independence", () => {
    test("summarizeStatement skips WITH CTE clauses to report the actual verb and target table", () => {
      expect(
        summarizeStatement(
          'WITH recent AS (SELECT id FROM "Incident" WHERE deleted = false) SELECT * FROM "Monitor" JOIN recent ON true',
        ),
      ).toEqual({
        operation: "SELECT",
        collection: "Monitor",
      });

      expect(
        summarizeStatement(
          'WITH RECURSIVE tree(id) AS (SELECT 1 UNION ALL SELECT id + 1 FROM tree WHERE id < 5) DELETE FROM "Alert" WHERE id IN (SELECT id FROM tree)',
        ),
      ).toEqual({
        operation: "DELETE",
        collection: "Alert",
      });

      expect(
        summarizeStatement(
          'WITH staged AS (SELECT 1) UPDATE "Project" SET name = $1',
        ),
      ).toEqual({
        operation: "UPDATE",
        collection: "Project",
      });
    });

    test("traceDatabaseCall emits db.client.operation.{count,duration} when metrics are enabled even if span export is disabled", async () => {
      const opCounts: Array<MetricRecord> = [];
      const opDurations: Array<MetricRecord> = [];

      jest.spyOn(Telemetry, "isSpanExportEnabled").mockReturnValue(false);
      jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);
      jest.spyOn(AppMetrics, "getDbOperationCounter").mockReturnValue({
        add: (value: number, attributes?: Record<string, unknown>): void => {
          opCounts.push({ value, attributes });
        },
      } as unknown as ReturnType<typeof AppMetrics.getDbOperationCounter>);
      jest.spyOn(AppMetrics, "getDbOperationDuration").mockReturnValue({
        record: (value: number, attributes?: Record<string, unknown>): void => {
          opDurations.push({ value, attributes });
        },
      } as unknown as ReturnType<typeof AppMetrics.getDbOperationDuration>);

      const value: string = await traceDatabaseCall(
        () => {
          return {
            system: DatabaseSystemName.Postgres,
            server: {
              address: "pg-primary",
              port: 5432,
              namespace: "oneuptime",
            },
            operation: "SELECT",
            collection: '"Monitor"',
            poolRole: "primary",
          };
        },
        async (): Promise<string> => {
          return "ok";
        },
      );

      expect(value).toBe("ok");
      expect(opCounts).toEqual([
        {
          value: 1,
          attributes: {
            "db.system.name": "postgresql",
            "db.operation.name": "SELECT",
            "db.pool.role": "primary",
            outcome: "success",
          },
        },
      ]);
      expect(opDurations).toHaveLength(1);
      expect(opDurations[0]!.value).toBeGreaterThanOrEqual(0);
    });

    test("recordDatabaseCallMetrics emits db.client.error.count and db.client.lock_contention.count for SQLSTATE 55P03 and 40P01", () => {
      const opCounts: Array<MetricRecord> = [];
      const errorCounts: Array<MetricRecord> = [];
      const lockCounts: Array<MetricRecord> = [];

      jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);
      jest.spyOn(AppMetrics, "getDbOperationCounter").mockReturnValue({
        add: (value: number, attributes?: Record<string, unknown>): void => {
          opCounts.push({ value, attributes });
        },
      } as unknown as ReturnType<typeof AppMetrics.getDbOperationCounter>);
      jest.spyOn(AppMetrics, "getDbOperationDuration").mockReturnValue({
        record: jest.fn(),
      } as unknown as ReturnType<typeof AppMetrics.getDbOperationDuration>);
      jest.spyOn(AppMetrics, "getDbErrorCounter").mockReturnValue({
        add: (value: number, attributes?: Record<string, unknown>): void => {
          errorCounts.push({ value, attributes });
        },
      } as unknown as ReturnType<typeof AppMetrics.getDbErrorCounter>);
      jest.spyOn(AppMetrics, "getDbLockContentionCounter").mockReturnValue({
        add: (value: number, attributes?: Record<string, unknown>): void => {
          lockCounts.push({ value, attributes });
        },
      } as unknown as ReturnType<typeof AppMetrics.getDbLockContentionCounter>);

      const lockErr: Error & { code: string } = Object.assign(
        new Error("could not obtain lock"),
        { code: "55P03" },
      );
      const deadlockErr: Error & { code: string } = Object.assign(
        new Error("deadlock detected"),
        { code: "40P01" },
      );

      recordDatabaseCallMetrics({
        system: DatabaseSystemName.Postgres,
        operation: "UPDATE",
        durationMs: 15,
        error: lockErr,
      });
      recordDatabaseCallMetrics({
        system: DatabaseSystemName.Postgres,
        operation: "UPDATE",
        durationMs: 25,
        error: deadlockErr,
      });

      expect(opCounts).toHaveLength(2);
      expect(errorCounts).toHaveLength(2);
      expect(lockCounts).toEqual([
        {
          value: 1,
          attributes: {
            "db.system.name": "postgresql",
            "db.response.status_code": "55P03",
          },
        },
        {
          value: 1,
          attributes: {
            "db.system.name": "postgresql",
            "db.response.status_code": "40P01",
          },
        },
      ]);
    });
  });

  describe("PostgresQuerySpans read-replica target resolution", () => {
    test("resolves replica host/port and db.pool.role=replica for slave runners", () => {
      const options: Record<string, unknown> = {
        replication: {
          master: {
            host: "pg-master.internal",
            port: 5432,
            database: "oneuptime",
          },
          slaves: [
            { host: "pg-replica.internal", port: 5433, database: "oneuptime" },
          ],
        },
      };

      expect(getPostgresServer(options, "slave")).toEqual({
        address: "pg-replica.internal",
        port: 5433,
        namespace: "oneuptime",
      });
      expect(getPostgresServer(options, "master")).toEqual({
        address: "pg-master.internal",
        port: 5432,
        namespace: "oneuptime",
      });

      const replicaCall: ReturnType<typeof describePostgresStatement> =
        describePostgresStatement(options, 'SELECT * FROM "Monitor"', "slave");
      expect(replicaCall.poolRole).toBe("replica");
      expect(replicaCall.server.address).toBe("pg-replica.internal");

      const primaryCall: ReturnType<typeof describePostgresStatement> =
        describePostgresStatement(
          options,
          'UPDATE "Monitor" SET name = $1',
          "master",
        );
      expect(primaryCall.poolRole).toBe("primary");
      expect(primaryCall.server.address).toBe("pg-master.internal");
    });
  });

  describe("RedisCommandSpans pipeline per-command error inspection", () => {
    test("emits redis error metric when pipeline.exec() resolves with per-command error tuples", async () => {
      const errorCounts: Array<MetricRecord> = [];
      const opCounts: Array<MetricRecord> = [];

      jest.spyOn(Telemetry, "isSpanExportEnabled").mockReturnValue(false);
      jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);
      jest.spyOn(AppMetrics, "getDbOperationCounter").mockReturnValue({
        add: (value: number, attributes?: Record<string, unknown>): void => {
          opCounts.push({ value, attributes });
        },
      } as unknown as ReturnType<typeof AppMetrics.getDbOperationCounter>);
      jest.spyOn(AppMetrics, "getDbOperationDuration").mockReturnValue({
        record: jest.fn(),
      } as unknown as ReturnType<typeof AppMetrics.getDbOperationDuration>);
      jest.spyOn(AppMetrics, "getDbErrorCounter").mockReturnValue({
        add: (value: number, attributes?: Record<string, unknown>): void => {
          errorCounts.push({ value, attributes });
        },
      } as unknown as ReturnType<typeof AppMetrics.getDbErrorCounter>);

      const fakeClient: {
        options: { host: string; port: number; db: number };
        sendCommand: Mock;
        pipeline: () => {
          length: number;
          exec: () => Promise<Array<[Error | null, unknown]>>;
        };
        multi: () => {
          length: number;
          exec: () => Promise<Array<[Error | null, unknown]>>;
        };
      } = {
        options: { host: "sentinel-promoted-master", port: 6379, db: 0 },
        sendCommand: jest.fn(),
        pipeline: () => {
          return {
            length: 2,
            exec: async (): Promise<Array<[Error | null, unknown]>> => {
              return [
                [null, "OK"],
                [
                  new Error(
                    "OOM command not allowed when used memory > maxmemory",
                  ),
                  null,
                ],
              ];
            },
          };
        },
        multi: () => {
          return {
            length: 1,
            exec: async (): Promise<Array<[Error | null, unknown]>> => {
              return [[null, "OK"]];
            },
          };
        },
      };

      RedisCommandSpans.instrument(
        fakeClient as unknown as Parameters<
          typeof RedisCommandSpans.instrument
        >[0],
      );

      const results: Array<[Error | null, unknown]> = await fakeClient
        .pipeline()
        .exec();
      expect(results).toHaveLength(2);
      // Let microtask .then() handler finish.
      await Promise.resolve();

      expect(opCounts).toHaveLength(1);
      expect(opCounts[0]!.attributes).toMatchObject({
        "db.system.name": "redis",
        "db.operation.name": "PIPELINE",
        outcome: "error",
      });
      expect(errorCounts).toHaveLength(1);
      expect(errorCounts[0]!.attributes).toMatchObject({
        "db.system.name": "redis",
        "db.operation.name": "PIPELINE",
      });
    });
  });

  describe("QueueWorker.getMetricJobName cardinality normalization", () => {
    test("normalizes Workflow UUID job names to bounded ExecuteWorkflow / ResumeWorkflow labels", () => {
      const uuid: string = "123e4567-e89b-12d3-a456-426614174000";

      expect(QueueWorker.getMetricJobName(QueueName.Workflow, uuid)).toBe(
        "ExecuteWorkflow",
      );
      expect(
        QueueWorker.getMetricJobName(QueueName.Workflow, `${uuid}-resume`),
      ).toBe("ResumeWorkflow");
      expect(QueueWorker.getMetricJobName(QueueName.Worker, uuid)).toBe(
        "dynamic",
      );
      expect(
        QueueWorker.getMetricJobName(QueueName.Worker, "Monitor:CheckOnline"),
      ).toBe("Monitor:CheckOnline");
    });
  });

  describe("TelemetryContext.runWithIsolatedContext", () => {
    test("drops enclosing tenant/request attributes so background tasks never leak tenant context", () => {
      TelemetryContext.runWithContext(
        {
          projectId: "tenant-A",
          userId: "user-A",
          incidentId: "inc-A",
        },
        () => {
          expect(TelemetryContext.getAttributes()["projectId"]).toBe(
            "tenant-A",
          );

          TelemetryContext.runWithIsolatedContext(
            { jobName: "BackgroundFlush" },
            () => {
              const attrs: Record<string, unknown> =
                TelemetryContext.getAttributes();
              expect(attrs["jobName"]).toBe("BackgroundFlush");
              expect(attrs["projectId"]).toBeUndefined();
              expect(attrs["userId"]).toBeUndefined();
              expect(attrs["incidentId"]).toBeUndefined();
            },
          );

          // Enclosing request context remains intact afterwards.
          expect(TelemetryContext.getAttributes()["projectId"]).toBe(
            "tenant-A",
          );
        },
      );
    });
  });

  describe("BasicCron instrumentation", () => {
    beforeEach(() => {
      jest.spyOn(logger, "debug").mockImplementation(() => {
        return undefined;
      });
      jest.spyOn(logger, "error").mockImplementation(() => {
        return undefined;
      });
    });

    test("emits oneuptime.cron.run.{count,duration}, catches runOnStartup failures, and catches scheduled tick failures", async () => {
      const runCounts: Array<MetricRecord> = [];
      const runDurations: Array<MetricRecord> = [];
      let scheduledTick: (() => Promise<void>) | null = null;

      jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);
      jest.spyOn(AppMetrics, "getCronRunCounter").mockReturnValue({
        add: (value: number, attributes?: Record<string, unknown>): void => {
          runCounts.push({ value, attributes });
        },
      } as unknown as ReturnType<typeof AppMetrics.getCronRunCounter>);
      jest.spyOn(AppMetrics, "getCronRunDuration").mockReturnValue({
        record: (value: number, attributes?: Record<string, unknown>): void => {
          runDurations.push({ value, attributes });
        },
      } as unknown as ReturnType<typeof AppMetrics.getCronRunDuration>);

      jest.spyOn(cron, "schedule").mockImplementation(((
        _expr: string,
        fn: unknown,
      ) => {
        scheduledTick = fn as () => Promise<void>;
        return { stop: jest.fn() };
      }) as unknown as typeof cron.schedule);

      let callCount: number = 0;
      /*
       * BasicCron returns void and callers do not await it (#12031), so
       * runOnStartup failures are caught and recorded as outcome="error"
       * instead of leaking an unhandled rejection.
       */
      await expect(
        BasicCron({
          jobName: "TestCronJob",
          options: {
            schedule: "* * * * *",
            runOnStartup: true,
          },
          runFunction: async (): Promise<void> => {
            callCount++;
            if (callCount === 1) {
              throw new Error("startup boom");
            }
            if (callCount === 2) {
              throw new Error("scheduled tick boom");
            }
          },
        }) as unknown as Promise<void>,
      ).resolves.toBeUndefined();

      expect(callCount).toBe(1);
      expect(scheduledTick).not.toBeNull();
      // Scheduled tick errors are caught so the schedule stays alive.
      await scheduledTick!();
      expect(callCount).toBe(2);
      await scheduledTick!();
      expect(callCount).toBe(3);

      expect(runCounts).toEqual([
        {
          value: 1,
          attributes: {
            "cron.job": "TestCronJob",
            "cron.runner": "node_cron",
            outcome: "error",
          },
        },
        {
          value: 1,
          attributes: {
            "cron.job": "TestCronJob",
            "cron.runner": "node_cron",
            outcome: "error",
          },
        },
        {
          value: 1,
          attributes: {
            "cron.job": "TestCronJob",
            "cron.runner": "node_cron",
            outcome: "success",
          },
        },
      ]);
      expect(runDurations).toHaveLength(3);
    });
  });

  describe("ClientRateLimitCounter self-observability metrics", () => {
    test("emits oneuptime.rate_limit.rejected.count on over-limit and oneuptime.rate_limit.unavailable.count on Redis outage", async () => {
      const rejectedCounts: Array<MetricRecord> = [];
      const unavailableCounts: Array<MetricRecord> = [];

      jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(true);
      jest.spyOn(AppMetrics, "getRateLimitRejectedCounter").mockReturnValue({
        add: (value: number, attributes?: Record<string, unknown>): void => {
          rejectedCounts.push({ value, attributes });
        },
      } as unknown as ReturnType<
        typeof AppMetrics.getRateLimitRejectedCounter
      >);
      jest.spyOn(AppMetrics, "getRateLimitUnavailableCounter").mockReturnValue({
        add: (value: number, attributes?: Record<string, unknown>): void => {
          unavailableCounts.push({ value, attributes });
        },
      } as unknown as ReturnType<
        typeof AppMetrics.getRateLimitUnavailableCounter
      >);

      // 1. Over-limit rejection emits rejected metric with bounded scope (never raw IP).
      const mockPipeline: {
        incr: Mock;
        expire: Mock;
        exec: Mock<() => Promise<Array<[Error | null, number]>>>;
      } = {
        incr: jest.fn().mockReturnThis(),
        expire: jest.fn().mockReturnThis(),
        exec: jest
          .fn<() => Promise<Array<[Error | null, number]>>>()
          .mockResolvedValue([
            [null, 11],
            [null, 1],
          ]),
      };
      const fakeRedis: NonNullable<ReturnType<typeof Redis.getClient>> = {
        pipeline: () => {
          return mockPipeline;
        },
      } as unknown as NonNullable<ReturnType<typeof Redis.getClient>>;

      const refusal: Awaited<ReturnType<typeof ClientRateLimitCounter.count>> =
        await ClientRateLimitCounter.count({
          redis: fakeRedis,
          clientIp: "203.0.113.42",
          ttlSeconds: 60,
          counters: [
            {
              scope: "identity:login",
              keyFor: (client: string): string => {
                return `rl:login:${client}`;
              },
              limit: 10,
            },
          ],
        });

      expect(refusal).not.toBeNull();
      expect(refusal?.scope).toBe("identity:login");
      expect(rejectedCounts).toEqual([
        {
          value: 1,
          attributes: {
            "rate_limit.scope": "identity:login",
            "rate_limit.granularity": "address",
          },
        },
      ]);

      // 2. Redis failure during pipeline emits unavailable metric.
      const failingRedis: NonNullable<ReturnType<typeof Redis.getClient>> = {
        pipeline: () => {
          return {
            incr: jest.fn().mockReturnThis(),
            expire: jest.fn().mockReturnThis(),
            exec: jest
              .fn<() => Promise<Array<[Error | null, number]>>>()
              .mockRejectedValue(new Error("ECONNREFUSED")),
          };
        },
      } as unknown as NonNullable<ReturnType<typeof Redis.getClient>>;

      await expect(
        ClientRateLimitCounter.count({
          redis: failingRedis,
          clientIp: "203.0.113.42",
          ttlSeconds: 60,
          counters: [
            {
              scope: "identity:login",
              keyFor: (client: string): string => {
                return `rl:login:${client}`;
              },
              limit: 10,
            },
          ],
        }),
      ).rejects.toThrow("ECONNREFUSED");

      expect(unavailableCounts).toEqual([
        {
          value: 1,
          attributes: undefined,
        },
      ]);
    });
  });

  describe("StartServer HTTP 5xx span status regression guard", () => {
    test("StartServer does not unconditionally stamp SpanStatusCode.OK on HTTP server spans", () => {
      const startServerSource: string = fs.readFileSync(
        path.resolve(__dirname, "../../../../Server/Utils/StartServer.ts"),
        "utf8",
      );
      expect(startServerSource).not.toContain(
        "span.setStatus({ code: SpanStatusCode.OK })",
      );
    });
  });
});
