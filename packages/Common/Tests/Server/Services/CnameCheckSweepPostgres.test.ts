import Entities from "../../../Models/DatabaseModels/Index";
import StatusPageDomain from "../../../Models/DatabaseModels/StatusPageDomain";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import AuditLogService from "../../../Server/Services/AuditLogService";
import StatusPageDomainService from "../../../Server/Services/StatusPageDomainService";
import CnameCheckSchedule from "../../../Server/Utils/CustomDomain/CnameCheckSchedule";
import CustomDomainDnsCheck, {
  CnameCheckRequest,
} from "../../../Server/Utils/CustomDomain/CustomDomainDnsCheck";
import CustomDomainResolutionCache from "../../../Server/Utils/CustomDomain/CustomDomainResolutionCache";
import logger from "../../../Server/Utils/Logger";
import {
  DnsRecordCheck,
  DnsRecordCheckOutcome,
} from "../../../Types/CustomDomain/DnsRecordCheck";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import { DataSource, FindOperator } from "typeorm";

/*
 * THE CNAME SWEEP, ON POSTGRES (#12165).
 *
 * The status page, dashboard and form domain sweeps checked every
 * unverified domain every 15 minutes, read in one query of at most 10,000,
 * and wrote each answer back. Now each reads the domains due a check
 * (CnameCheckSchedule.dueOn, a condition on the row's updatedAt), a page
 * at a time, and writes a domain only when its answer changed. Only a
 * database answers whether that condition picks what the schedule says,
 * whether the pages reach every due domain, and whether a write moves
 * updatedAt, so this:
 *
 *   - runs dueOn's SQL on every run of eight days, over domains looked for
 *     from a few minutes to 68 days and some ahead of the clock, and holds
 *     each answer to CnameCheckSchedule.isDue;
 *   - runs the status page sweep over 10,550 unverified domains, 10,050 of
 *     them due, and counts what it checked and what it wrote: the rows it
 *     wrote have a new updatedAt, so their schedule starts again, and the
 *     rest keep theirs.
 *
 * Opt in with RUN_POSTGRES_CNAME_CHECK_SWEEP_TESTS=true against a Postgres
 * migrated to the current head - the Postgres Schema Drift workflow's
 * database right after its drift check. The StatusPageDomain table's
 * structure is cloned into a unique schema that is dropped afterwards.
 * Credentials from DATABASE_USERNAME / DATABASE_PASSWORD, database from
 * CNAME_CHECK_SWEEP_TEST_DATABASE_NAME or DATABASE_NAME, endpoint from
 * CNAME_CHECK_SWEEP_TEST_DATABASE_HOST / _PORT (default localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_CNAME_CHECK_SWEEP_TESTS"] === "true"
    ? describe
    : describe.skip;

const MINUTE_MS: number = 60 * 1000;
const HOUR_MS: number = 60 * MINUTE_MS;
const DAY_MS: number = 24 * HOUR_MS;
const RUN_MS: number = 15 * MINUTE_MS;

// A sweep's run, a few seconds past the quarter hour.
const FIRST_RUN: Date = new Date("2026-12-01T00:00:03.000Z");

function after(date: Date, ms: number): Date {
  return new Date(date.getTime() + ms);
}

// dueOn's condition as Postgres runs it: its named parameters numbered.
function asStatement(
  condition: FindOperator<unknown>,
  column: string,
): { sql: string; parameters: Array<unknown> } {
  const named: Record<string, unknown> =
    condition.objectLiteralParameters as Record<string, unknown>;
  const parameters: Array<unknown> = [];
  const sql: string = condition.getSql!(column).replace(
    /:(\w+)/g,
    (_match: string, name: string): string => {
      parameters.push(named[name]);
      return `$${parameters.length}`;
    },
  );

  return { sql, parameters };
}

describePostgres("the CNAME sweep, on Postgres", () => {
  jest.setTimeout(300000);

  const schema: string = `cname_sweep_${ObjectID.generate()
    .toString()
    .replace(/-/g, "")}`;
  let database: DataSource;

  beforeAll(async () => {
    database = new DataSource({
      type: "postgres",
      host: process.env["CNAME_CHECK_SWEEP_TEST_DATABASE_HOST"] || "localhost",
      port: Number(
        process.env["CNAME_CHECK_SWEEP_TEST_DATABASE_PORT"] || "5400",
      ),
      username: process.env["DATABASE_USERNAME"] || "postgres",
      password: process.env["DATABASE_PASSWORD"] || "password",
      database:
        process.env["CNAME_CHECK_SWEEP_TEST_DATABASE_NAME"] ||
        process.env["DATABASE_NAME"] ||
        "oneuptimedb",
      entities: Entities,
      schema,
      synchronize: false,
      extra: {
        options: `-c search_path=${schema}`,
        max: 2,
      },
    });
    await database.initialize();
    await database.query(`CREATE SCHEMA "${schema}"`);
    await database.query(
      `CREATE TABLE "${schema}"."StatusPageDomain" (LIKE public."StatusPageDomain" INCLUDING ALL)`,
    );
    await database.query(
      `CREATE TABLE "${schema}"."LookingSince" ("id" integer PRIMARY KEY, "since" timestamptz NOT NULL)`,
    );

    expect(
      (await database.query("SELECT current_schema()"))[0].current_schema,
    ).toBe(schema);
  });

  afterAll(async () => {
    if (database?.isInitialized) {
      await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
      await database.destroy();
    }
  });

  beforeEach(async () => {
    for (const level of ["debug", "info", "warn"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }
    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
    jest.spyOn(PostgresAppInstance, "getDataSource").mockReturnValue(database);

    await database.query(`TRUNCATE "${schema}"."StatusPageDomain"`);
    await database.query(`TRUNCATE "${schema}"."LookingSince"`);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("dueOn picks on Postgres the domains isDue picks, on every run of eight days", async () => {
    /*
     * Domains looked for since every 37 minutes from 60 days before the
     * first run to the last: every age the schedule tells apart, at every
     * minute of the hour and every weekday, some ahead of the clock.
     */
    const sinces: Array<Date> = [];
    for (
      let at: number = FIRST_RUN.getTime() - 60 * DAY_MS;
      at < FIRST_RUN.getTime() + 8 * DAY_MS;
      at += 37 * MINUTE_MS
    ) {
      sinces.push(new Date(at));
    }

    await database.query(
      `INSERT INTO "${schema}"."LookingSince" ("id", "since")
       SELECT * FROM unnest($1::integer[], $2::timestamptz[])`,
      [
        sinces.map((_since: Date, index: number) => {
          return index;
        }),
        sinces.map((since: Date) => {
          return since.toISOString();
        }),
      ],
    );

    let runs: number = 0;
    let picks: number = 0;
    let weeklyPicks: number = 0;

    for (
      let runAt: Date = FIRST_RUN;
      runAt.getTime() < FIRST_RUN.getTime() + 8 * DAY_MS;
      runAt = after(runAt, RUN_MS)
    ) {
      const { sql, parameters } = asStatement(
        CnameCheckSchedule.dueOn(runAt) as unknown as FindOperator<unknown>,
        '"since"',
      );
      const rows: Array<{ id: number }> = await database.query(
        `SELECT "id" FROM "${schema}"."LookingSince" WHERE ${sql} ORDER BY "id"`,
        parameters,
      );

      const expected: Array<number> = [];
      for (let index: number = 0; index < sinces.length; index++) {
        const since: Date = sinces[index]!;

        if (CnameCheckSchedule.isDue({ since, runAt })) {
          expected.push(index);
          if (runAt.getTime() - since.getTime() >= 30 * DAY_MS) {
            weeklyPicks++;
          }
        }
      }

      expect({
        runAt,
        ids: rows.map((row: { id: number }) => {
          return row.id;
        }),
      }).toEqual({ runAt, ids: expected });

      runs++;
      picks += expected.length;
    }

    expect(runs).toBe(8 * 96);
    // Not a vacuous match: the runs picked domains of every age.
    expect(picks).toBeGreaterThan(10_000);
    expect(weeklyPicks).toBeGreaterThan(0);
  });

  test("the sweep checks every due domain, past the first 10,000, and no other, with the token it read, and writes only the domains whose answer changed", async () => {
    // Twenty minutes past: only the domains looked for under an hour are due.
    const runAt: Date = new Date("2026-12-01T10:20:04.000Z");
    const project: string = ObjectID.generate().toString();
    const statusPage: string = ObjectID.generate().toString();
    const domain: string = ObjectID.generate().toString();

    const insert: (data: {
      count: number;
      prefix: string;
      since: Date;
      isCnameVerified: boolean;
    }) => Promise<void> = async (data: {
      count: number;
      prefix: string;
      since: Date;
      isCnameVerified: boolean;
    }): Promise<void> => {
      await database.query(
        `INSERT INTO "${schema}"."StatusPageDomain"
           ("version", "projectId", "statusPageId", "domainId", "subdomain",
            "fullDomain", "cnameVerificationToken", "isCnameVerified",
            "updatedAt")
         SELECT 1, $1, $2, $3, $4 || n, $4 || n || '.example.com',
                'token-' || $4 || n, $5, $6
           FROM generate_series(0, $7 - 1) AS n`,
        [
          project,
          statusPage,
          domain,
          data.prefix,
          data.isCnameVerified,
          data.since.toISOString(),
          data.count,
        ],
      );
    };

    // Due: looked for for half an hour.
    await insert({
      count: 10_050,
      prefix: "due",
      since: after(runAt, -30 * MINUTE_MS),
      isCnameVerified: false,
    });
    // Not due: looked for for three days, checked at 10:00 each day.
    await insert({
      count: 300,
      prefix: "daily",
      since: after(runAt, -3 * DAY_MS),
      isCnameVerified: false,
    });
    // Verified: not the sweep's.
    await insert({
      count: 200,
      prefix: "verified",
      since: after(runAt, -10 * MINUTE_MS),
      isCnameVerified: true,
    });

    // Two due domains still recorded as ordering a certificate.
    await database.query(
      `UPDATE "${schema}"."StatusPageDomain" SET "isSslOrdered" = true
        WHERE "fullDomain" IN ('due42.example.com', 'due9000.example.com')`,
    );

    const found: Set<string> = new Set<string>([
      "due17.example.com",
      "due5000.example.com",
      "due10049.example.com",
    ]);
    const checked: Array<string> = [];
    const urls: Map<string, string> = new Map<string, string>();
    const ordered: Array<string> = [];

    jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(runAt);
    jest
      .spyOn(CustomDomainDnsCheck, "checkCname")
      .mockImplementation(
        async (request: CnameCheckRequest): Promise<DnsRecordCheck> => {
          checked.push(request.fullDomain);
          urls.set(request.fullDomain, request.getVerificationUrl("https"));

          return CustomDomainDnsCheck.unchecked({
            fullDomain: request.fullDomain,
            expectedTarget: request.expectedTarget,
            outcome: found.has(request.fullDomain)
              ? DnsRecordCheckOutcome.Found
              : DnsRecordCheckOutcome.NotFound,
          });
        },
      );
    const findOneBy: SpyInstance<typeof StatusPageDomainService.findOneBy> =
      jest.spyOn(StatusPageDomainService, "findOneBy");
    // Private: the certificate orders, which the sweep hands what it verified.
    jest
      .spyOn(
        StatusPageDomainService as unknown as Record<
          string,
          (...args: Array<unknown>) => unknown
        >,
        "orderCertsForVerifiedDomainsWithoutOne",
      )
      .mockImplementation((async (
        domains: Array<StatusPageDomain>,
      ): Promise<void> => {
        for (const verified of domains) {
          ordered.push(verified.fullDomain as string);
        }
      }) as never);
    // What a write sets off besides the row: not what this is about.
    jest
      .spyOn(StatusPageDomainService, "onTriggerWorkflow")
      .mockResolvedValue();
    jest
      .spyOn(StatusPageDomainService, "onTriggerRealtime")
      .mockResolvedValue();
    jest.spyOn(AuditLogService, "recordUpdate").mockResolvedValue();
    jest
      .spyOn(CustomDomainResolutionCache, "invalidate")
      .mockResolvedValue(undefined as never);

    await StatusPageDomainService.verifyCnameWhoseCnameisNotVerified();

    // Every due domain, once; none of the others.
    expect(checked).toHaveLength(10_050);
    expect(new Set(checked).size).toBe(10_050);
    expect(
      checked.every((name: string) => {
        return name.startsWith("due");
      }),
    ).toBe(true);

    // With the token read with it: no read of the row per domain.
    expect(urls.get("due10049.example.com")).toBe(
      "https://due10049.example.com/status-page-api/cname-verification/token-due10049",
    );
    expect(findOneBy).not.toHaveBeenCalled();

    /*
     * Written: the three found, and the two still recorded as ordering,
     * which are unrecorded as for a domain that loses its record. Each
     * write moved the row's updatedAt to the database's clock, so the
     * schedule of the two still unverified starts again.
     */
    const written: Array<Record<string, unknown>> = await database.query(
      `SELECT "fullDomain", "isCnameVerified", "isSslOrdered",
              "updatedAt" > now() - interval '1 hour' AS "isUpdatedAtMoved"
         FROM "${schema}"."StatusPageDomain"
        WHERE "version" <> 1
        ORDER BY "fullDomain"`,
    );

    expect(written).toEqual(
      [
        ["due10049.example.com", true],
        ["due17.example.com", true],
        ["due42.example.com", false],
        ["due5000.example.com", true],
        ["due9000.example.com", false],
      ].map(([fullDomain, isCnameVerified]: Array<unknown>) => {
        return {
          fullDomain,
          isCnameVerified,
          isSslOrdered: false,
          isUpdatedAtMoved: true,
        };
      }),
    );

    // The others keep the updatedAt they had: the checks wrote nothing.
    const kept: Array<Record<string, unknown>> = await database.query(
      `SELECT "updatedAt", count(*)::integer AS "rows"
         FROM "${schema}"."StatusPageDomain"
        WHERE "version" = 1
        GROUP BY "updatedAt"
        ORDER BY "updatedAt"`,
    );

    expect(kept).toEqual([
      { updatedAt: after(runAt, -3 * DAY_MS), rows: 300 },
      { updatedAt: after(runAt, -30 * MINUTE_MS), rows: 10_045 },
      { updatedAt: after(runAt, -10 * MINUTE_MS), rows: 200 },
    ]);

    expect(ordered.sort()).toEqual([...found].sort());
  });
});
