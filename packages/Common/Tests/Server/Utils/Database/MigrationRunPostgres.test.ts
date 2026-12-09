import { AddMigrationRun1809270000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809270000000-AddMigrationRun";
import MigrationRunReader from "../../../../Server/Utils/Database/MigrationRunReader";
import { MigrationRunRecorder } from "../../../../Server/Utils/Database/MigrationRunRecorder";
import MigrationRunUtil, {
  MigrationRunPhase,
  MigrationRunRunner,
  MigrationRunSnapshot,
  MigrationRunStatus,
} from "../../../../Types/Database/MigrationRun";
import UpgradeHealthUtil, {
  InstallationHealthUpgrade,
  InstallationHealthUpgradeState,
} from "../../../../Types/InstallationHealth/UpgradeHealth";
import ObjectID from "../../../../Types/ObjectID";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import { DataSource, QueryRunner } from "typeorm";

/*
 * THE RUN'S ROW, ON POSTGRES (#12883).
 *
 * The migrate Job writes its run with one statement (MigrationRunRecorder),
 * and the old release's pods read the latest runs with one
 * (MigrationRunReader): only a database answers whether they do what they
 * say - a migration's start kept while it runs, the times the database's
 * own, a run that ends keeping when it ended, and old runs deleted.
 *
 * Opt in with RUN_POSTGRES_MIGRATION_RUN_TESTS=true. Any Postgres serves:
 * the suite makes a schema of its own, creates MigrationRun there with its
 * migration, and drops it. Credentials from DATABASE_USERNAME /
 * DATABASE_PASSWORD, database from DATABASE_NAME, endpoint from
 * MIGRATION_RUN_TEST_DATABASE_HOST / _PORT (default localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_MIGRATION_RUN_TESTS"] === "true"
    ? describe
    : describe.skip;

describePostgres("a run of the migrations, on Postgres", () => {
  const schema: string = `migration_run_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;
  let database: DataSource;

  const latest: () => Promise<MigrationRunSnapshot> =
    async (): Promise<MigrationRunSnapshot> => {
      const runs: Array<MigrationRunSnapshot> | null =
        await MigrationRunReader.readLatest(database);

      if (!runs || !runs[0]) {
        throw new Error("No run was read.");
      }

      return runs[0];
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

  test("the migrate Job's run is read as it goes, then as it failed: the old release says the upgrade stopped", async () => {
    const recorder: MigrationRunRecorder = new MigrationRunRecorder({
      hostName: "oneuptime-migrate-7-x2k4p",
      appVersion: "18.4.0",
    });

    recorder.beginJob();
    recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database,
    });
    recorder.migrationStarted({
      name: "AddFooIndex1809270000000",
      index: 12,
      total: 31,
    });
    await recorder.flush();

    const running: MigrationRunSnapshot = await latest();

    expect(running).toMatchObject({
      appVersion: "18.4.0",
      runner: MigrationRunRunner.MigrateJob,
      hostName: "oneuptime-migrate-7-x2k4p",
      status: MigrationRunStatus.Running,
      phase: MigrationRunPhase.PostgresSchema,
      migrationName: "AddFooIndex1809270000000",
      migrationIndex: 12,
      migrationTotal: 31,
      errorMessage: null,
      finishedAt: null,
    });
    expect(running.migrationStartedAt).not.toBeNull();
    expect(MigrationRunUtil.isStopped(running)).toBe(false);
    expect(
      UpgradeHealthUtil.fromRuns({
        currentVersion: "18.3.0",
        runs: [running],
        failures: [],
        nowMs: Date.now(),
      }),
    ).toMatchObject({
      targetVersion: "18.4.0",
      state: InstallationHealthUpgradeState.Running,
      migrationName: "AddFooIndex1809270000000",
      migrationIndex: 12,
      migrationTotal: 31,
    });

    // The same migration, written again: its start is kept.
    recorder.migrationStarted({
      name: "AddFooIndex1809270000000",
      index: 12,
      total: 31,
    });
    await recorder.flush();

    expect((await latest()).migrationStartedAt).toBe(
      running.migrationStartedAt,
    );

    await recorder.fail(
      new Error('column "foo" of relation "Monitor" already exists'),
    );

    const failed: MigrationRunSnapshot = await latest();

    expect(failed).toMatchObject({
      status: MigrationRunStatus.Failed,
      migrationName: "AddFooIndex1809270000000",
      errorMessage: 'column "foo" of relation "Monitor" already exists',
    });
    expect(failed.finishedAt).not.toBeNull();
    expect(failed.startedAt).toBe(running.startedAt);

    const upgrade: InstallationHealthUpgrade | null =
      UpgradeHealthUtil.fromRuns({
        currentVersion: "18.3.0",
        runs: [failed],
        failures: [],
        nowMs: Date.now(),
      });

    expect(upgrade).toMatchObject({
      targetVersion: "18.4.0",
      state: InstallationHealthUpgradeState.Failed,
      migrationName: "AddFooIndex1809270000000",
      reason: 'column "foo" of relation "Monitor" already exists',
      failedAt: failed.finishedAt,
    });
  });

  test("a run whose heartbeat stopped more than 2 minutes ago, by the database's clock, is read as stopped", async () => {
    const recorder: MigrationRunRecorder = new MigrationRunRecorder({
      appVersion: "18.4.0",
    });

    recorder.beginJob();
    recorder.beginStep({
      phase: MigrationRunPhase.DataMigration,
      dataSource: database,
    });
    recorder.migrationStarted({ name: "MigrateFooData", index: 1, total: 1 });
    await recorder.flush();

    // Its process was killed: nothing writes it again.
    await database.query(
      `UPDATE "MigrationRun" SET "heartbeatAt" = now() - interval '3 minutes' WHERE "status" = 'Running'`,
    );

    const stopped: MigrationRunSnapshot = await latest();

    expect(MigrationRunUtil.isStopped(stopped)).toBe(true);
    expect(MigrationRunUtil.getSilentForMs(stopped)).toBeGreaterThanOrEqual(
      3 * 60 * 1000,
    );
    expect(
      UpgradeHealthUtil.fromRuns({
        currentVersion: "18.3.0",
        runs: [stopped],
        failures: [],
        nowMs: Date.now(),
      }),
    ).toMatchObject({
      state: InstallationHealthUpgradeState.Stopped,
      migrationName: "MigrateFooData",
    });

    // Done once it is through: no upgrade to tell.
    await recorder.endStep({ ownsRun: false });
    await recorder.finishJob();

    const done: MigrationRunSnapshot = await latest();

    expect(done.status).toBe(MigrationRunStatus.Done);
    expect(done.migrationName).toBeNull();
    expect(done.finishedAt).not.toBeNull();
    expect(
      UpgradeHealthUtil.fromRuns({
        currentVersion: "18.3.0",
        runs: [done],
        failures: [],
        nowMs: Date.now(),
      }),
    ).toBeNull();
  });

  test("runs older than 30 days are deleted by the next process that writes one", async () => {
    await database.query(
      `INSERT INTO "MigrationRun" ("appVersion", "runner", "status", "startedAt", "heartbeatAt", "version")
       VALUES ('18.0.0', 'MigrateJob', 'Done', now() - interval '31 days', now() - interval '31 days', 1)`,
    );

    const recorder: MigrationRunRecorder = new MigrationRunRecorder({
      appVersion: "18.4.0",
    });
    const step: { ownsRun: boolean } = recorder.beginStep({
      phase: MigrationRunPhase.PostgresSchema,
      dataSource: database,
    });

    await recorder.endStep(step);

    const old: Array<unknown> = await database.query(
      `SELECT "_id" FROM "MigrationRun" WHERE "appVersion" = '18.0.0'`,
    );

    expect(old).toEqual([]);
    expect(await latest()).toMatchObject({
      runner: MigrationRunRunner.AppBoot,
      status: MigrationRunStatus.Done,
    });
  });
});
