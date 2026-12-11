import { AddEnterpriseLicenseCustomerAccess1809353779000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809353779000-AddEnterpriseLicenseCustomerAccess";
import ObjectID from "../../../../Types/ObjectID";
import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import { DataSource, QueryRunner } from "typeorm";

/*
 * AN ENTERPRISE LICENSE'S CUSTOMER ACCESS ON A REAL POSTGRES (#13779).
 *
 * An EnterpriseLicense table as it was before the migration, with a license
 * in it, is made in a schema of its own; then up() runs, and:
 *
 *   - the license from before gets no email: isLicenseEmailPending is false
 *     and no expiry is recorded as told;
 *   - an automatic email's key (an expiry reminder's) is claimed once per
 *     license: of two transactions claiming it at the same moment, as two
 *     workers running the job would, one wins and the other gets the unique
 *     violation LicenseActivity.claim reads as "sent already". The same key
 *     on another license, and any number of manual sends (no key), go in;
 *   - a token hash opens one link only;
 *   - deleting the license deletes its links and its activity.
 *
 * Opt in with RUN_POSTGRES_ENTERPRISE_LICENSE_CUSTOMER_ACCESS_TESTS=true (the
 * Common test workflow does). It needs no migrated database: the schema it
 * makes is dropped after. Locally, against a throwaway container:
 *
 *   docker run -d --name enterprise-license-pg -e POSTGRES_PASSWORD=password \
 *     -e POSTGRES_DB=oneuptimedb -p 127.0.0.1:55437:5432 postgres:15
 *   RUN_POSTGRES_ENTERPRISE_LICENSE_CUSTOMER_ACCESS_TESTS=true \
 *   ENTERPRISE_LICENSE_CUSTOMER_ACCESS_TEST_DATABASE_PORT=55437 \
 *   DATABASE_PASSWORD=password \
 *     npx jest Tests/Server/Infrastructure/Postgres/AddEnterpriseLicenseCustomerAccessPostgres.test.ts
 *   docker rm -f enterprise-license-pg
 */

const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_ENTERPRISE_LICENSE_CUSTOMER_ACCESS_TESTS"] ===
  "true"
    ? describe
    : describe.skip;

const UNIQUE_VIOLATION: string = "23505";

describePostgres("Enterprise license customer access against Postgres", () => {
  const schema: string = `enterprise_license_access_test_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;
  const licenseId: string = ObjectID.generate().toString();
  const otherLicenseId: string = ObjectID.generate().toString();
  let database: DataSource;

  const connection: {
    host: string;
    port: number;
    username: string;
    password: string;
    database: string;
  } = {
    host:
      process.env["ENTERPRISE_LICENSE_CUSTOMER_ACCESS_TEST_DATABASE_HOST"] ||
      "localhost",
    port: Number(
      process.env["ENTERPRISE_LICENSE_CUSTOMER_ACCESS_TEST_DATABASE_PORT"] ||
        "5400",
    ),
    username: process.env["DATABASE_USERNAME"] || "postgres",
    password: process.env["DATABASE_PASSWORD"] || "password",
    database:
      process.env["ENTERPRISE_LICENSE_CUSTOMER_ACCESS_TEST_DATABASE_NAME"] ||
      process.env["DATABASE_NAME"] ||
      "oneuptimedb",
  };

  // Runs in a transaction of its own, in the test's schema.
  const inSchema: <T>(
    step: (queryRunner: QueryRunner) => Promise<T>,
  ) => Promise<T> = async <T>(
    step: (queryRunner: QueryRunner) => Promise<T>,
  ): Promise<T> => {
    const queryRunner: QueryRunner = database.createQueryRunner();

    try {
      await queryRunner.query(`SET search_path TO "${schema}", public`);
      return await step(queryRunner);
    } finally {
      await queryRunner.release();
    }
  };

  const insertLicense: (id: string, key: string) => Promise<void> = async (
    id: string,
    key: string,
  ): Promise<void> => {
    await database.query(
      `INSERT INTO "${schema}"."EnterpriseLicense"
         ("_id", "version", "companyName", "licenseKey", "expiresAt")
       VALUES ($1, 1, 'Acme Inc', $2, now() + interval '14 days')`,
      [id, key],
    );
  };

  // What LicenseActivity.claim writes for an email, with its key.
  const claim: (
    queryRunner: QueryRunner | DataSource,
    license: string,
    dedupKey: string | null,
  ) => Promise<void> = async (
    queryRunner: QueryRunner | DataSource,
    license: string,
    dedupKey: string | null,
  ): Promise<void> => {
    await queryRunner.query(
      `INSERT INTO "${schema}"."EnterpriseLicenseActivity"
         ("version", "enterpriseLicenseId", "activityType", "dedupKey")
       VALUES (1, $1, 'ExpiryReminder', $2)`,
      [license, dedupKey],
    );
  };

  const errorCodeOf: (work: Promise<unknown>) => Promise<string | null> =
    async (work: Promise<unknown>): Promise<string | null> => {
      try {
        await work;
        return null;
      } catch (error) {
        return String(
          (error as { driverError?: { code?: string }; code?: string })
            .driverError?.code ||
            (error as { code?: string }).code ||
            "unknown",
        );
      }
    };

  const count: (table: string, license: string) => Promise<number> = async (
    table: string,
    license: string,
  ): Promise<number> => {
    const rows: Array<{ count: string }> = await database.query(
      `SELECT count(*) FROM "${schema}"."${table}" WHERE "enterpriseLicenseId" = $1`,
      [license],
    );

    return Number(rows[0]!.count);
  };

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      ...connection,
      synchronize: false,
    });
    await database.initialize();
    await database.query(`CREATE EXTENSION IF NOT EXISTS "uuid-ossp"`);
    await database.query(`CREATE SCHEMA "${schema}"`);
    // The license table as the migrations before this one leave it, in short.
    await database.query(
      `CREATE TABLE "${schema}"."EnterpriseLicense" (
         "_id" uuid NOT NULL DEFAULT uuid_generate_v4(),
         "createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(),
         "updatedAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now(),
         "deletedAt" TIMESTAMP WITH TIME ZONE,
         "version" integer NOT NULL,
         "companyName" character varying(100) NOT NULL,
         "licenseKey" character varying(100) NOT NULL UNIQUE,
         "expiresAt" TIMESTAMP WITH TIME ZONE NOT NULL,
         PRIMARY KEY ("_id")
       )`,
    );
    await insertLicense(licenseId, "acme-license-key-1");

    await inSchema(async (queryRunner: QueryRunner): Promise<void> => {
      await new AddEnterpriseLicenseCustomerAccess1809353779000().up(
        queryRunner,
      );
    });

    await insertLicense(otherLicenseId, "acme-license-key-2");
  }, 120_000);

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  test("a license from before is emailed nothing on upgrade", async () => {
    const rows: Array<{
      isLicenseEmailPending: boolean;
      customerNotifiedExpiresAt: Date | null;
      otherContactEmails: string | null;
    }> = await database.query(
      `SELECT "isLicenseEmailPending", "customerNotifiedExpiresAt", "otherContactEmails"
       FROM "${schema}"."EnterpriseLicense" WHERE "_id" = $1`,
      [licenseId],
    );

    expect(rows).toEqual([
      {
        isLicenseEmailPending: false,
        customerNotifiedExpiresAt: null,
        otherContactEmails: null,
      },
    ]);
  });

  test("two workers claiming one reminder at the same moment: one sends it, the other is told it went", async () => {
    const key: string = "ExpiryReminder:TwoWeeks:2027-01-01T00:00:00.000Z";
    const first: QueryRunner = database.createQueryRunner();
    const second: QueryRunner = database.createQueryRunner();

    try {
      for (const runner of [first, second]) {
        await runner.query(`SET search_path TO "${schema}", public`);
        await runner.startTransaction();
      }

      await claim(first, licenseId, key);

      // The second waits on the first's row, then fails once it commits.
      const secondClaim: Promise<string | null> = errorCodeOf(
        claim(second, licenseId, key),
      );

      await first.commitTransaction();

      expect(await secondClaim).toBe(UNIQUE_VIOLATION);
      await second.rollbackTransaction();
    } finally {
      await first.release();
      await second.release();
    }

    // Run again the next day: still claimed.
    expect(await errorCodeOf(claim(database, licenseId, key))).toBe(
      UNIQUE_VIOLATION,
    );

    // The same reminder of another license is its own.
    expect(await errorCodeOf(claim(database, otherLicenseId, key))).toBeNull();
  });

  test("a manual send has no key, and can be sent any number of times", async () => {
    for (let send: number = 0; send < 3; send++) {
      expect(await errorCodeOf(claim(database, licenseId, null))).toBeNull();
    }
  });

  test("a token hash opens one link only", async () => {
    const insertLink: (hash: string) => Promise<void> = async (
      hash: string,
    ): Promise<void> => {
      await database.query(
        `INSERT INTO "${schema}"."EnterpriseLicenseAccessLink"
           ("version", "enterpriseLicenseId", "email", "tokenHash", "expiresAt")
         VALUES (1, $1, 'it@acme.com', $2, now() + interval '14 days')`,
        [licenseId, hash],
      );
    };
    const hash: string = "a".repeat(64);

    expect(await errorCodeOf(insertLink(hash))).toBeNull();
    expect(await errorCodeOf(insertLink(hash))).toBe(UNIQUE_VIOLATION);
    expect(await errorCodeOf(insertLink("b".repeat(64)))).toBeNull();
  });

  test("deleting the license deletes its links and its activity", async () => {
    expect(await count("EnterpriseLicenseAccessLink", licenseId)).toBe(2);
    expect(
      await count("EnterpriseLicenseActivity", licenseId),
    ).toBeGreaterThan(0);

    await database.query(
      `DELETE FROM "${schema}"."EnterpriseLicense" WHERE "_id" = $1`,
      [licenseId],
    );

    expect(await count("EnterpriseLicenseAccessLink", licenseId)).toBe(0);
    expect(await count("EnterpriseLicenseActivity", licenseId)).toBe(0);
    // Another license's are its own.
    expect(await count("EnterpriseLicenseActivity", otherLicenseId)).toBe(1);
  });
});
