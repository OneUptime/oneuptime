import ClickhouseSchemaSyncWait, {
  ClickhouseSchemaSyncState,
} from "../../../../Server/Infrastructure/Postgres/ClickhouseSchemaSyncWait";
import { AddMigrationRun1809270000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809270000000-AddMigrationRun";
import { AddClickhouseSchemaSync1809270010000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809270010000-AddClickhouseSchemaSync";
import ClickhouseSchemaSyncLog, {
  ClickhouseSchemaSyncReport,
} from "../../../../Server/Utils/Database/ClickhouseSchemaSyncLog";
import {
  ClickhouseSchemaIssueKind,
  ClickhouseSchemaSyncSnapshot,
  ClickhouseSchemaSyncStatus,
} from "../../../../Types/Database/ClickhouseSchemaSync";
import ObjectID from "../../../../Types/ObjectID";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import { DataSource, QueryRunner } from "typeorm";

/*
 * WHAT THE CLICKHOUSE SCHEMA SYNC FOUND, AND THE WAIT FOR IT, ON POSTGRES
 * (#12891).
 *
 * A sync writes what it could not do with one statement
 * (ClickhouseSchemaSyncLog), the Migrations page reads the latest with one,
 * and a new pod reads the migrate Job's runs (MigrationRun) to know whether
 * its release's ClickHouse schema is synced (ClickhouseSchemaSyncWait): only
 * a database answers whether they do what they say - the issues kept as
 * jsonb, the latest sync the one read, and a run's heartbeat judged by the
 * database's clock.
 *
 * Opt in with RUN_POSTGRES_MIGRATION_RUN_TESTS=true, as the run's own
 * suite. Any Postgres serves: the suite makes a schema of its own, creates
 * the two tables there with their migrations, and drops it. Credentials from
 * DATABASE_USERNAME / DATABASE_PASSWORD, database from DATABASE_NAME,
 * endpoint from MIGRATION_RUN_TEST_DATABASE_HOST / _PORT (default
 * localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_MIGRATION_RUN_TESTS"] === "true"
    ? describe
    : describe.skip;

describePostgres("the ClickHouse schema sync, on Postgres", () => {
  const schema: string = `clickhouse_sync_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;
  let database: DataSource;

  // A run of the 18.4.0 migrate Job, at `phase`, last heard from `silentFor` ago.
  const insertRun: (data: {
    status: string;
    phase: string;
    silentFor?: string;
  }) => Promise<void> = async (data: {
    status: string;
    phase: string;
    silentFor?: string;
  }): Promise<void> => {
    await database.query(
      `INSERT INTO "MigrationRun" ("appVersion", "runner", "status", "phase", "startedAt", "heartbeatAt", "version")
       VALUES ('18.4.0', 'MigrateJob', $1, $2, now(), now() - $3::interval, 1)`,
      [data.status, data.phase, data.silentFor || "5 seconds"],
    );
  };

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["MIGRATION_RUN_TEST_DATABASE_HOST"] || "localhost",
      port: Number(process.env["MIGRATION_RUN_TEST_DATABASE_PORT"] || "5400"),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database: process.env["DATABASE_NAME"] || "oneuptimedb",
      // uuid_generate_v4() is public's.
      extra: { options: `-c search_path=${schema},public` },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);

    const queryRunner: QueryRunner = database.createQueryRunner();

    try {
      await new AddMigrationRun1809270000000().up(queryRunner);
      await new AddClickhouseSchemaSync1809270010000().up(queryRunner);
    } finally {
      await queryRunner.release();
    }
  });

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  test("a sync's row keeps what it could not do; the latest is the one read, its issues as they were noted", async () => {
    expect(await ClickhouseSchemaSyncLog.readLatest(database)).toBeNull();

    const report: ClickhouseSchemaSyncReport = new ClickhouseSchemaSyncReport();

    report.note({
      kind: ClickhouseSchemaIssueKind.ColumnType,
      table: "MetricItemAggMV1m",
      column: "p99",
      expectedType: "AggregateFunction(quantileBFloat16(0.99), Float64)",
      actualType: "AggregateFunction(quantile(0.99), Float64)",
      isAggregate: true,
    });
    report.note({
      kind: ClickhouseSchemaIssueKind.ViewLeftOut,
      table: "MetricItemAggMV1m",
      view: "MetricItemAggMV1mMV",
      telemetry: "Metric 1-Minute Aggregates",
      isAggregate: true,
    });

    expect(
      await ClickhouseSchemaSyncLog.record(database, { report: report }),
    ).toBe(true);

    const done: ClickhouseSchemaSyncSnapshot | null =
      await ClickhouseSchemaSyncLog.readLatest(database);

    expect(done).toMatchObject({
      status: ClickhouseSchemaSyncStatus.Done,
      errorMessage: null,
      issues: report.getIssues(),
    });
    expect(Number.isNaN(Date.parse(done!.syncedAt))).toBe(false);

    // A later sync, which an error stopped, is the one read from then on.
    await ClickhouseSchemaSyncLog.record(database, {
      report: new ClickhouseSchemaSyncReport(),
      error: new Error("Timeout exceeded while reading from socket"),
    });

    expect(await ClickhouseSchemaSyncLog.readLatest(database)).toMatchObject({
      status: ClickhouseSchemaSyncStatus.Failed,
      errorMessage: "Timeout exceeded while reading from socket",
      issues: [],
    });
  });

  test("a new pod of 18.4.0 waits while the Job's run is before the ClickHouse step, and not for a run that stopped reporting", async () => {
    await database.query(`DELETE FROM "MigrationRun"`);

    // No run of the release: nothing says a Job syncs it.
    expect(
      await ClickhouseSchemaSyncWait.getSyncState(database, "18.4.0"),
    ).toBe(ClickhouseSchemaSyncState.Unknown);

    // A run that went silent 3 minutes ago is not waited for.
    await insertRun({
      status: "Running",
      phase: "PostgresSchema",
      silentFor: "3 minutes",
    });

    expect(
      await ClickhouseSchemaSyncWait.getSyncState(database, "18.4.0"),
    ).toBe(ClickhouseSchemaSyncState.Unknown);

    // Its retry, which reports: the pod waits.
    await insertRun({ status: "Running", phase: "ClickhouseSchema" });

    expect(
      await ClickhouseSchemaSyncWait.getSyncState(database, "18.4.0"),
    ).toBe(ClickhouseSchemaSyncState.Pending);
    // Another release's pods do not.
    expect(
      await ClickhouseSchemaSyncWait.getSyncState(database, "18.5.0"),
    ).toBe(ClickhouseSchemaSyncState.Unknown);

    // On to the data migrations: the sync is through.
    await database.query(
      `UPDATE "MigrationRun" SET "phase" = 'DataMigration', "heartbeatAt" = now() WHERE "phase" = 'ClickhouseSchema'`,
    );

    expect(
      await ClickhouseSchemaSyncWait.getSyncState(database, "18.4.0"),
    ).toBe(ClickhouseSchemaSyncState.Synced);
  });
});
