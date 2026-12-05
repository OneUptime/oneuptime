import {
  POSTGRES_DOCTOR_APPLICATION_NAME,
  PostgresDoctorConnection,
  isPostgresPoolFull,
  openPostgresDoctorConnection,
  readDatastoreError,
} from "../../../../Server/Utils/InstanceHealth/DatastoreErrorReadings";
import { Datastore } from "../../../../Server/Infrastructure/DatastoreFailure";
import { PostgresConnectionTarget } from "../../../../Server/Infrastructure/Postgres/PostgresAdminConnection";
import { InstallationHealthDatastoreErrorKind } from "../../../../Types/InstallationHealth/DatastoreErrors";
import { describe, expect, test } from "@jest/globals";
import { Client, Pool } from "pg";

/*
 * Why PostgreSQL did not answer, against a real one (#12767): the errors it
 * gives a wrong password and a missing database, and a full pool of
 * OneUptime's beside the doctor's own connection, which PostgreSQL answers.
 *
 * Opt in with RUN_POSTGRES_HEALTH_READINGS_TESTS=true:
 *
 *   RUN_POSTGRES_HEALTH_READINGS_TESTS=true \
 *   POSTGRES_HEALTH_TEST_DATABASE_HOST=127.0.0.1 \
 *   POSTGRES_HEALTH_TEST_DATABASE_PORT=5432 \
 *   POSTGRES_HEALTH_TEST_DATABASE_NAME=scratch \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Utils/InstanceHealth/DatastoreErrorReadingsPostgres.test.ts
 *
 * It creates nothing, and holds two connections for a few seconds.
 */
// describe.skip's type is the one both branches share.
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_HEALTH_READINGS_TESTS"] === "true"
    ? describe
    : describe.skip;

const TARGET: PostgresConnectionTarget = {
  host: process.env["POSTGRES_HEALTH_TEST_DATABASE_HOST"] || "localhost",
  port: Number(process.env["POSTGRES_HEALTH_TEST_DATABASE_PORT"] || "5400"),
  user: process.env["DATABASE_USERNAME"] || "postgres",
  password: process.env["DATABASE_PASSWORD"] || "password",
  database:
    process.env["POSTGRES_HEALTH_TEST_DATABASE_NAME"] ||
    process.env["DATABASE_NAME"] ||
    "oneuptimedb",
};

const WRONG_PASSWORD: string = "not-the-password-7f3a";

async function connectError(
  target: PostgresConnectionTarget,
): Promise<unknown> {
  const client: Client = new Client({
    host: target.host,
    port: target.port,
    user: target.user,
    password: target.password as string,
    database: target.database,
    connectionTimeoutMillis: 5000,
  });

  try {
    await client.connect();
  } catch (err) {
    return err;
  } finally {
    await client.end().catch(() => {
      // Never opened.
    });
  }

  return null;
}

describePostgres("why PostgreSQL did not answer, against a real one", () => {
  test("a wrong password: authentication failed, 28P01, and the line holds no password", async () => {
    const error: unknown = await connectError({
      ...TARGET,
      password: WRONG_PASSWORD,
    });

    expect(error).not.toBeNull();

    const reading: ReturnType<typeof readDatastoreError> = readDatastoreError(
      Datastore.Postgres,
      error,
    );

    expect(reading.kind).toBe(
      InstallationHealthDatastoreErrorKind.Authentication,
    );
    expect(reading.code).toBe("28P01");
    expect(reading.error).toContain("password authentication failed");
    expect(reading.error).not.toContain(WRONG_PASSWORD);
  }, 20_000);

  test("the doctor's own connection, with a wrong password, says the same", async () => {
    let thrown: unknown = null;

    try {
      await openPostgresDoctorConnection({
        timeoutInMs: 5000,
        closeAfterInMs: 10_000,
        target: { ...TARGET, password: WRONG_PASSWORD },
      });
    } catch (err) {
      thrown = err;
    }

    expect(readDatastoreError(Datastore.Postgres, thrown).kind).toBe(
      InstallationHealthDatastoreErrorKind.Authentication,
    );
  }, 20_000);

  test("a database that does not exist: 3D000", async () => {
    const reading: ReturnType<typeof readDatastoreError> = readDatastoreError(
      Datastore.Postgres,
      await connectError({
        ...TARGET,
        database: "no_such_database_7f3a",
      }),
    );

    expect(reading).toMatchObject({
      kind: InstallationHealthDatastoreErrorKind.DatabaseMissing,
      code: "3D000",
    });
  }, 20_000);

  test("every connection of a pool held by a sleeping query: the pool is full while the doctor's own connection is answered", async () => {
    const pool: Pool = new Pool({
      host: TARGET.host,
      port: TARGET.port,
      user: TARGET.user,
      password: TARGET.password as string,
      database: TARGET.database,
      max: 2,
    });
    let connection: PostgresDoctorConnection | null = null;

    pool.on("error", () => {
      // A connection the test closes.
    });

    try {
      const sleeping: Array<Promise<unknown>> = [
        pool.query("SELECT pg_sleep(4)"),
        pool.query("SELECT pg_sleep(4)"),
      ];
      // Waits for a connection of the two.
      const waiting: Promise<unknown> = pool.query("SELECT 1");

      // Both connections opened and their queries sent.
      for (let attempt: number = 0; attempt < 40; attempt++) {
        if (pool.totalCount === 2 && pool.idleCount === 0) {
          break;
        }

        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 50);
        });
      }

      expect(
        isPostgresPoolFull({
          max: 2,
          total: pool.totalCount,
          idle: pool.idleCount,
          waiting: pool.waitingCount,
        }),
      ).toBe(true);
      expect(pool.waitingCount).toBe(1);

      const startedAt: number = Date.now();

      connection = await openPostgresDoctorConnection({
        timeoutInMs: 2500,
        closeAfterInMs: 10_000,
        target: TARGET,
      });

      expect(Date.now() - startedAt).toBeLessThan(2500);

      const rows: Array<Record<string, unknown>> = await connection.query(
        "SELECT current_setting('application_name') AS name, current_setting('statement_timeout') AS statement_timeout",
      );

      expect(rows[0]).toEqual({
        name: POSTGRES_DOCTOR_APPLICATION_NAME,
        statement_timeout: "5s",
      });

      // Its sessions, as the doctor reads PostgreSQL's health through it.
      const sleepers: Array<Record<string, unknown>> = await connection.query(
        "SELECT count(*)::int AS count FROM pg_stat_activity WHERE query = 'SELECT pg_sleep(4)' AND state = 'active'",
      );

      expect(sleepers[0]?.["count"]).toBe(2);

      await Promise.all([...sleeping, waiting]);
    } finally {
      await connection?.close();
      await pool.end();
    }
  }, 30_000);
});
