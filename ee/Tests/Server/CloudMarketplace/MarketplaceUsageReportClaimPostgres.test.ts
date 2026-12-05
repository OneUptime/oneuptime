import Entities from "Common/Models/DatabaseModels/Index";
import MarketplaceSubscription from "Common/Models/DatabaseModels/MarketplaceSubscription";
import Project from "Common/Models/DatabaseModels/Project";
import ProjectBalanceType from "Common/Types/Billing/ProjectBalanceType";
import OneUptimeDate from "Common/Types/Date";
import CloudMarketplace from "Common/Types/Marketplace/CloudMarketplace";
import MarketplaceSubscriptionStatus from "Common/Types/Marketplace/MarketplaceSubscriptionStatus";
import MarketplaceUsageReportStatus from "Common/Types/Marketplace/MarketplaceUsageReportStatus";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import PostgresAppInstance, {
  DatabaseSource,
} from "Common/Server/Infrastructure/PostgresDatabase";
import Semaphore from "Common/Server/Infrastructure/Semaphore";
import DatabaseService, {
  EntityManager,
} from "Common/Server/Services/DatabaseService";
import MarketplaceChargeService, {
  ClaimedMarketplaceCharge,
} from "Common/Server/Services/MarketplaceChargeService";
import MarketplaceUsageReportService from "Common/Server/Services/MarketplaceUsageReportService";
import ProjectService from "Common/Server/Services/ProjectService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import TelemetryUsageBillingService, {
  ClaimedUsageBilling,
} from "Common/Server/Services/TelemetryUsageBillingService";
import logger from "Common/Server/Utils/Logger";
import MarketplaceAdapter from "../../../Server/CloudMarketplace/MarketplaceAdapter";
import MarketplaceAdapters from "../../../Server/CloudMarketplace/MarketplaceAdapters";
import MarketplaceUsageCalculator from "../../../Server/CloudMarketplace/MarketplaceUsageCalculator";
import MarketplaceUsageReporter from "../../../Server/CloudMarketplace/MarketplaceUsageReporter";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import { DataSource } from "Common/node_modules/typeorm";
import { PostgresQueryRunner } from "Common/node_modules/typeorm/driver/postgres/PostgresQueryRunner";

/*
 * A MARKETPLACE USAGE REPORT, CLAIMED AND WRITTEN IN ONE TRANSACTION
 * (#12575), ON A REAL, MIGRATED POSTGRES.
 *
 * The hourly marketplace usage report used to mark its telemetry rows
 * reported, and give its top-ups its id, one update at a time, then move
 * the purchase's period on, then write the report: a crash, or a report
 * that could not be written, left what it had claimed unbilled for good.
 * Now its telemetry rows are claimed in one statement, its top-ups in one
 * more, and those, the period and the report commit together. This suite
 * runs the reporter against the migrated tables and shows:
 *
 *   - a report of many rows and top-ups sends four statements in its
 *     transaction - the telemetry claim, the top-up claim, the period's move
 *     and the report's insert - and bills each row and top-up once, under
 *     its own id;
 *   - a report that fails after its insert, or whose purchase is deleted
 *     while it is written, leaves nothing behind - no report, its rows
 *     unreported, its top-ups unclaimed, the period where it was - and the
 *     next report bills it all, once;
 *   - two reports at once never claim the same row or top-up: the second
 *     waits for the first, and takes only what the first gave back;
 *   - the top-up claim takes only the purchase's live top-ups no report has.
 *
 * Opt in with RUN_POSTGRES_MARKETPLACE_USAGE_CLAIM_TESTS=true against a
 * database the registered migrations have been applied to:
 *
 *   RUN_POSTGRES_MARKETPLACE_USAGE_CLAIM_TESTS=true \
 *   MARKETPLACE_USAGE_CLAIM_TEST_DATABASE_HOST=127.0.0.1 \
 *   MARKETPLACE_USAGE_CLAIM_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest --selectProjects server Tests/Server/CloudMarketplace/MarketplaceUsageReportClaimPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml, right after
 * that job has applied every registered migration to an empty database. The
 * tables are structure-only clones (LIKE ... INCLUDING ALL) in a uniquely
 * named schema, first on the search_path, that is dropped afterwards; every
 * row is synthetic. Nothing is sent to a marketplace: the send is answered
 * here.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_MARKETPLACE_USAGE_CLAIM_TESTS"] === "true"
    ? describe
    : describe.skip;

const SCHEMA_NAME_DASHES: RegExp = /-/g;

const TABLES: ReadonlyArray<string> = [
  "TelemetryUsageBilling",
  "MarketplaceCharge",
  "MarketplaceSubscription",
  "MarketplaceUsageReport",
];

// 10:05 on 16 October 2026: the 09:00 - 10:00 hour is the one to report.
const NOW: Date = new Date("2026-10-16T10:05:00.000Z");
const HOUR_START: Date = new Date("2026-10-16T10:00:00.000Z");
const LAST_REPORTED: Date = new Date("2026-10-16T09:00:00.000Z");
const USAGE_DAY: string = "Oct 15, 2026";
// A fraction of a cent the last report carried.
const CARRIED_IN_USD: string = "0.004";
// A plan with no list price, and no active monitors: the report bills what it claimed, and what was carried.
const PLAN_WITH_NO_LIST_PRICE: string = "price_not_listed_12575";

interface UsageRow {
  _id: string;
  isReportedToBillingProvider: boolean;
  reportedToBillingProviderAt: Date | null;
  billingReportId: string | null;
}

interface ChargeRow {
  _id: string;
  marketplaceUsageReportId: string | null;
  version: number;
}

interface PurchaseRow {
  usageReportedUntil: Date | null;
  unreportedUsageInUSD: string | null;
  version: number;
}

interface ReportRow {
  _id: string;
  quantity: number;
  status: string;
  periodStart: Date;
  periodEnd: Date;
  createdByActorType: string | null;
  breakdown: Record<string, unknown> | null;
}

// A promise the test settles when it chooses: what a transaction waits on to finish.
interface Gate {
  opened: Promise<void>;
  open: () => void;
}

function gate(): Gate {
  const resolvers: Array<() => void> = [];
  const opened: Promise<void> = new Promise<void>((resolve: () => void) => {
    resolvers.push(resolve);
  });

  return {
    opened: opened,
    open: (): void => {
      for (const resolve of resolvers) {
        resolve();
      }
    },
  };
}

// A statement sent to Postgres, and the connection (query runner) it was sent on.
interface SentStatement {
  statement: string;
  runner: PostgresQueryRunner;
}

/*
 * Every statement `run` sends, START TRANSACTION and COMMIT included, each
 * with the connection it went on - as Common's statementsSentBy records
 * them, but on the typeorm this file resolves, the one the suite's
 * DataSource is made with. In a checkout with the repo root's node_modules
 * that is the root's copy, not the one Common's helper patches.
 */
async function statementsSentBy(
  run: () => Promise<void>,
): Promise<Array<SentStatement>> {
  const sent: Array<SentStatement> = [];
  const realQuery: PostgresQueryRunner["query"] =
    PostgresQueryRunner.prototype.query;

  PostgresQueryRunner.prototype.query = function (
    this: PostgresQueryRunner,
    ...args: Parameters<PostgresQueryRunner["query"]>
  ): ReturnType<PostgresQueryRunner["query"]> {
    sent.push({ statement: String(args[0]), runner: this });
    return realQuery.apply(this, args);
  };

  try {
    await run();
    return sent;
  } finally {
    PostgresQueryRunner.prototype.query = realQuery;
  }
}

describePostgres(
  "a marketplace usage report, claimed and written in one transaction, against a migrated Postgres",
  () => {
    const schema: string = `marketplace_claim_${ObjectID.generate()
      .toString()
      .replace(SCHEMA_NAME_DASHES, "")}`;

    // Typed as Common's: its services take it, and its transactions' managers.
    let database: DatabaseSource;
    let loggedErrors: Array<string>;
    let reportUsage: jest.Mock;
    let updateProject: jest.SpyInstance;
    let projectId: ObjectID;
    let purchaseId: ObjectID;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["MARKETPLACE_USAGE_CLAIM_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["MARKETPLACE_USAGE_CLAIM_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["MARKETPLACE_USAGE_CLAIM_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        extra: { options: `-c search_path=${schema},public` },
        /*
         * Made with the typeorm this file resolves, which can be another copy
         * than Common's: the same class, but not the same type to tsc.
         */
      }) as unknown as DatabaseSource;
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of TABLES) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      expect(
        (await database.query("SELECT current_schema()"))[0].current_schema,
      ).toBe(schema);
    }, 300000);

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(async () => {
      loggedErrors = [];
      projectId = ObjectID.generate();
      purchaseId = ObjectID.generate();

      for (const level of ["debug", "info", "warn"] as const) {
        jest.spyOn(logger, level).mockImplementation(() => {
          return undefined as never;
        });
      }
      jest.spyOn(logger, "error").mockImplementation(((message: unknown) => {
        loggedErrors.push(String(message));
      }) as never);

      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
      jest
        .spyOn(DatabaseService.prototype, "onTriggerRealtime")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(DatabaseService.prototype, "onTriggerWorkflow")
        .mockResolvedValue(undefined as never);
      jest.spyOn(OneUptimeDate, "getCurrentDate").mockImplementation(() => {
        return new Date(NOW.getTime());
      });

      // The purchase's report lock, held by this run alone.
      jest.spyOn(Semaphore, "lock").mockResolvedValue({ key: "lock" } as never);
      jest.spyOn(Semaphore, "release").mockResolvedValue(undefined as never);

      // The project, its people, and the seat count the Billing page shows.
      jest.spyOn(ProjectService, "findOneById").mockResolvedValue(
        Object.assign(new Project(), {
          _id: projectId.toString(),
          paymentProviderPlanId: PLAN_WITH_NO_LIST_PRICE,
          trialEndsAt: null,
          currentActiveMonitorsCount: 0,
        }) as never,
      );
      updateProject = jest
        .spyOn(ProjectService, "updateOneById")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(TeamMemberService, "getUniqueTeamMemberCountInProject")
        .mockResolvedValue(4);

      // The marketplace: the send is answered here.
      reportUsage = jest.fn().mockResolvedValue({
        outcome: "accepted",
        externalReportId: "external-12575",
      });
      MarketplaceAdapters.set(CloudMarketplace.GoogleCloud, {
        marketplace: CloudMarketplace.GoogleCloud,
        keepsOneReportPerHour: false,
        isConfigured: jest.fn().mockReturnValue(true),
        activate: jest.fn(),
        fetchStatus: jest.fn().mockResolvedValue(null),
        reportUsage: reportUsage,
      } as unknown as MarketplaceAdapter);

      await database.query(
        'INSERT INTO "MarketplaceSubscription" ("_id", "version", "marketplace", "externalSubscriptionId", "status", "projectId", "linkedAt", "usageReportedUntil", "unreportedUsageInUSD", "isUsageMetered") VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, true)',
        [
          purchaseId.toString(),
          CloudMarketplace.GoogleCloud,
          `account-${purchaseId.toString()}`,
          MarketplaceSubscriptionStatus.Active,
          projectId.toString(),
          new Date("2026-10-01T00:00:00.000Z"),
          LAST_REPORTED,
          CARRIED_IN_USD,
        ],
      );
    });

    afterEach(async () => {
      MarketplaceAdapters.set(CloudMarketplace.GoogleCloud, null);
      jest.restoreAllMocks();

      if (database?.isInitialized) {
        for (const table of TABLES) {
          await database.query(`DELETE FROM "${schema}"."${table}"`);
        }
      }
    });

    // A day's usage row of the project, not yet reported. Answers its id.
    async function addUsage(data: { costInUSD: string }): Promise<string> {
      const inserted: Array<{ _id: string }> = await database.query(
        'INSERT INTO "TelemetryUsageBilling" ("projectId", "day", "productType", "primaryEntityId", "primaryEntityType", "dataIngestedInGB", "totalCostInUSD", "retainTelemetryDataForDays", "isReportedToBillingProvider", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, $5, 1, $6, 15, false, $7, $7, 1) RETURNING "_id"::text AS "_id"',
        [
          projectId.toString(),
          USAGE_DAY,
          ProductType.Logs,
          ObjectID.generate().toString(),
          ServiceType.OpenTelemetry,
          data.costInUSD,
          new Date("2026-10-15T12:00:00.000Z"),
        ],
      );

      return inserted[0]!._id;
    }

    // A balance top-up bought through a purchase. Answers its id.
    async function addTopUp(data: {
      amountInUSD: string;
      balanceType?: ProjectBalanceType;
      purchaseId?: ObjectID;
      billedBy?: ObjectID;
      isDeleted?: boolean;
    }): Promise<string> {
      const inserted: Array<{ _id: string }> = await database.query(
        'INSERT INTO "MarketplaceCharge" ("version", "marketplaceSubscriptionId", "projectId", "marketplace", "balanceType", "amountInUSD", "isAutomatic", "marketplaceUsageReportId", "deletedAt") VALUES (1, $1, $2, $3, $4, $5, false, $6, $7) RETURNING "_id"::text AS "_id"',
        [
          (data.purchaseId || purchaseId).toString(),
          projectId.toString(),
          CloudMarketplace.GoogleCloud,
          data.balanceType || ProjectBalanceType.SmsOrCall,
          data.amountInUSD,
          data.billedBy ? data.billedBy.toString() : null,
          data.isDeleted ? NOW : null,
        ],
      );

      return inserted[0]!._id;
    }

    async function usageRows(): Promise<Array<UsageRow>> {
      return await database.query(
        'SELECT "_id"::text AS "_id", "isReportedToBillingProvider", "reportedToBillingProviderAt", "billingReportId"::text AS "billingReportId" FROM "TelemetryUsageBilling" ORDER BY "_id"',
      );
    }

    async function chargeRows(): Promise<Array<ChargeRow>> {
      return await database.query(
        'SELECT "_id"::text AS "_id", "marketplaceUsageReportId"::text AS "marketplaceUsageReportId", "version" FROM "MarketplaceCharge" ORDER BY "_id"',
      );
    }

    async function purchaseRow(): Promise<PurchaseRow> {
      const rows: Array<PurchaseRow> = await database.query(
        'SELECT "usageReportedUntil", "unreportedUsageInUSD"::text AS "unreportedUsageInUSD", "version" FROM "MarketplaceSubscription" WHERE "_id" = $1',
        [purchaseId.toString()],
      );

      return rows[0]!;
    }

    async function reportRows(): Promise<Array<ReportRow>> {
      return await database.query(
        'SELECT "_id"::text AS "_id", "quantity", "status", "periodStart", "periodEnd", "createdByActorType", "breakdown" FROM "MarketplaceUsageReport" ORDER BY "periodEnd"',
      );
    }

    // Nothing claimed, nothing written: the rows, top-ups and period as they were.
    async function expectNothingBilled(data: {
      usage: Array<string>;
      topUps: Array<string>;
    }): Promise<void> {
      expect(await reportRows()).toEqual([]);
      expect(await usageRows()).toEqual(
        [...data.usage].sort().map((id: string): UsageRow => {
          return {
            _id: id,
            isReportedToBillingProvider: false,
            reportedToBillingProviderAt: null,
            billingReportId: null,
          };
        }),
      );
      expect(await chargeRows()).toEqual(
        [...data.topUps].sort().map((id: string): ChargeRow => {
          return { _id: id, marketplaceUsageReportId: null, version: 1 };
        }),
      );
      expect(await purchaseRow()).toEqual({
        usageReportedUntil: LAST_REPORTED,
        unreportedUsageInUSD: CARRIED_IN_USD,
        version: 1,
      });
      expect(reportUsage).not.toHaveBeenCalled();
      // The seats shown are not updated for a report that was not written.
      expect(updateProject).not.toHaveBeenCalled();
    }

    // The purchase as the hourly job hands it over: the reporter reads it again under its lock.
    function thePurchase(): MarketplaceSubscription {
      return Object.assign(new MarketplaceSubscription(), {
        _id: purchaseId.toString(),
        marketplace: CloudMarketplace.GoogleCloud,
      });
    }

    // What the hour owes: no seats or monitors to price, so what was claimed and carried.
    function quantityFor(data: {
      telemetryInUSD: number;
      chargesInUSD: number;
    }): number {
      return MarketplaceUsageCalculator.calculate({
        periodStart: LAST_REPORTED,
        periodEnd: HOUR_START,
        seats: 4,
        seatPricePerMonthInUSD: 0,
        trialEndsAt: null,
        activeMonitors: 0,
        activeMonitorPricePerMonthInUSD: 0,
        telemetryInUSD: data.telemetryInUSD,
        chargesInUSD: data.chargesInUSD,
        carriedInUSD: Number(CARRIED_IN_USD),
      }).quantity;
    }

    // Polls until `isDone` answers true, for up to ten seconds.
    async function waitUntil(isDone: () => Promise<boolean>): Promise<void> {
      const deadline: number = Date.now() + 10000;

      while (!(await isDone())) {
        if (Date.now() > deadline) {
          throw new Error("Timed out waiting.");
        }

        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 25);
        });
      }
    }

    // Whether a statement that updates `table` is waiting for another transaction's row lock.
    async function isWaitingOnRowLock(table: string): Promise<boolean> {
      const waiting: Array<{ count: number }> = await database.query(
        "SELECT count(*)::int AS count FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock' AND query LIKE $1",
        [`%UPDATE "${table}"%`],
      );

      return waiting[0]!.count > 0;
    }

    test("the migration made the columns the claims and the move write, as they write them", async () => {
      const columns: Array<{
        table_name: string;
        column_name: string;
        data_type: string;
        is_nullable: string;
      }> = await database.query(
        "SELECT table_name, column_name, data_type, is_nullable FROM information_schema.columns WHERE table_schema = 'public' AND ((table_name = 'MarketplaceCharge' AND column_name IN ('marketplaceUsageReportId', 'amountInUSD', 'balanceType')) OR (table_name = 'MarketplaceSubscription' AND column_name IN ('usageReportedUntil', 'unreportedUsageInUSD')) OR (table_name = 'TelemetryUsageBilling' AND column_name = 'billingReportId')) ORDER BY table_name, column_name",
      );

      expect(columns).toEqual([
        {
          table_name: "MarketplaceCharge",
          column_name: "amountInUSD",
          data_type: "numeric",
          is_nullable: "NO",
        },
        {
          table_name: "MarketplaceCharge",
          column_name: "balanceType",
          data_type: "character varying",
          is_nullable: "NO",
        },
        {
          table_name: "MarketplaceCharge",
          column_name: "marketplaceUsageReportId",
          data_type: "uuid",
          is_nullable: "YES",
        },
        {
          table_name: "MarketplaceSubscription",
          column_name: "unreportedUsageInUSD",
          data_type: "numeric",
          is_nullable: "YES",
        },
        {
          table_name: "MarketplaceSubscription",
          column_name: "usageReportedUntil",
          data_type: "timestamp with time zone",
          is_nullable: "YES",
        },
        {
          table_name: "TelemetryUsageBilling",
          column_name: "billingReportId",
          data_type: "uuid",
          is_nullable: "YES",
        },
      ]);
    });

    test("a report of 60 rows and 12 top-ups sends four statements in its transaction, and bills each once, under its id", async () => {
      for (let index: number = 0; index < 60; index++) {
        await addUsage({ costInUSD: "0.25" });
      }

      for (let index: number = 0; index < 12; index++) {
        await addTopUp({
          amountInUSD: "5",
          balanceType:
            index % 2 === 0
              ? ProjectBalanceType.SmsOrCall
              : ProjectBalanceType.AI,
        });
      }

      const sent: Array<SentStatement> = await statementsSentBy(
        async (): Promise<void> => {
          await MarketplaceUsageReporter.reportForPurchase(thePurchase());
        },
      );

      // The statements that write what the report bills, wherever they went.
      const sentMatching: (pattern: RegExp) => Array<SentStatement> = (
        pattern: RegExp,
      ): Array<SentStatement> => {
        return sent.filter((each: SentStatement): boolean => {
          return pattern.test(each.statement);
        });
      };

      const usageClaims: Array<SentStatement> = sentMatching(
        /UPDATE "TelemetryUsageBilling"/,
      );
      const topUpClaims: Array<SentStatement> = sentMatching(
        /UPDATE "MarketplaceCharge"/,
      );
      const moves: Array<SentStatement> = sentMatching(
        /UPDATE "MarketplaceSubscription"/,
      );
      const inserts: Array<SentStatement> = sentMatching(
        /^INSERT INTO [^(]*"MarketplaceUsageReport"/,
      );

      // One of each, however many rows and top-ups.
      expect(usageClaims).toHaveLength(1);
      expect(topUpClaims).toHaveLength(1);
      expect(moves).toHaveLength(1);
      expect(inserts).toHaveLength(1);

      /*
       * All four on the transaction's own connection, in this order, between
       * its START TRANSACTION and its COMMIT, and nothing else on it.
       */
      const transaction: PostgresQueryRunner = usageClaims[0]!.runner;

      expect(
        sent
          .filter((each: SentStatement): boolean => {
            return each.runner === transaction;
          })
          .map((each: SentStatement): string => {
            return each.statement;
          }),
      ).toEqual([
        "START TRANSACTION",
        usageClaims[0]!.statement,
        topUpClaims[0]!.statement,
        moves[0]!.statement,
        inserts[0]!.statement,
        "COMMIT",
      ]);

      // Each row and top-up billed once, under the report's id.
      const reports: Array<ReportRow> = await reportRows();

      expect(reports).toHaveLength(1);
      expect(reports[0]).toMatchObject({
        quantity: quantityFor({ telemetryInUSD: 15, chargesInUSD: 60 }),
        status: MarketplaceUsageReportStatus.Reported,
        periodStart: LAST_REPORTED,
        periodEnd: HOUR_START,
        createdByActorType: "System",
      });
      expect(reports[0]!.quantity).toBe(7500);
      expect(reports[0]!.breakdown).toMatchObject({
        telemetryRows: 60,
        telemetryInUSD: 15,
        charges: 12,
        smsOrCallBalanceInUSD: 30,
        aiBalanceInUSD: 30,
      });

      const reportId: string = reports[0]!._id;

      const usage: Array<UsageRow> = await usageRows();

      expect(usage).toHaveLength(60);
      for (const row of usage) {
        expect(row).toEqual({
          _id: row._id,
          isReportedToBillingProvider: true,
          reportedToBillingProviderAt: NOW,
          billingReportId: reportId,
        });
      }

      const topUps: Array<ChargeRow> = await chargeRows();

      expect(topUps).toHaveLength(12);
      for (const charge of topUps) {
        expect(charge).toEqual({
          _id: charge._id,
          marketplaceUsageReportId: reportId,
          version: 2,
        });
      }

      // The period moved on, carrying the fraction of a cent again.
      expect(await purchaseRow()).toEqual({
        usageReportedUntil: HOUR_START,
        unreportedUsageInUSD: "0.004",
        version: 2,
      });

      // Sent once, as written; the seats shown are updated.
      expect(reportUsage).toHaveBeenCalledTimes(1);
      expect(updateProject).toHaveBeenCalledTimes(1);
    });

    test("a report that fails after its insert leaves nothing behind, and the next report bills it all, once", async () => {
      const usage: Array<string> = [
        await addUsage({ costInUSD: "1.25" }),
        await addUsage({ costInUSD: "0.5" }),
      ];
      const topUp: string = await addTopUp({ amountInUSD: "20" });

      const realCreateMany: typeof MarketplaceUsageReportService.createMany =
        MarketplaceUsageReportService.createMany.bind(
          MarketplaceUsageReportService,
        );

      jest
        .spyOn(MarketplaceUsageReportService, "createMany")
        .mockImplementationOnce(
          async (
            data: Parameters<
              typeof MarketplaceUsageReportService.createMany
            >[0],
          ): ReturnType<typeof MarketplaceUsageReportService.createMany> => {
            // The report's row is in, in the transaction; then the connection goes.
            await realCreateMany(data);
            throw new Error("Connection terminated after the insert");
          },
        );

      await expect(
        MarketplaceUsageReporter.reportForPurchase(thePurchase()),
      ).rejects.toThrow("Connection terminated after the insert");

      await expectNothingBilled({ usage: usage, topUps: [topUp] });
      expect(
        loggedErrors.some((message: string): boolean => {
          return (
            message.includes("was NOT billed") &&
            message.includes("nothing was claimed for it") &&
            message.includes("The next report bills the period")
          );
        }),
      ).toBe(true);

      // The next report bills the hour, the rows and the top-up, once.
      await MarketplaceUsageReporter.reportForPurchase(thePurchase());

      const reports: Array<ReportRow> = await reportRows();

      expect(reports).toHaveLength(1);
      expect(reports[0]).toMatchObject({
        quantity: quantityFor({ telemetryInUSD: 1.75, chargesInUSD: 20 }),
        status: MarketplaceUsageReportStatus.Reported,
        periodStart: LAST_REPORTED,
        periodEnd: HOUR_START,
      });
      expect(
        (await usageRows()).map((row: UsageRow): string | null => {
          return row.billingReportId;
        }),
      ).toEqual([reports[0]!._id, reports[0]!._id]);
      expect(await chargeRows()).toEqual([
        { _id: topUp, marketplaceUsageReportId: reports[0]!._id, version: 2 },
      ]);
      expect((await purchaseRow()).usageReportedUntil).toEqual(HOUR_START);
      expect(reportUsage).toHaveBeenCalledTimes(1);
    });

    test("a report whose purchase is deleted while it is written claims nothing, and writes nothing", async () => {
      const usage: string = await addUsage({ costInUSD: "1.25" });
      const topUp: string = await addTopUp({ amountInUSD: "20" });

      const realClaimUnbilled: typeof MarketplaceChargeService.claimUnbilled =
        MarketplaceChargeService.claimUnbilled.bind(MarketplaceChargeService);

      jest
        .spyOn(MarketplaceChargeService, "claimUnbilled")
        .mockImplementationOnce(
          async (
            data: Parameters<typeof MarketplaceChargeService.claimUnbilled>[0],
          ): ReturnType<typeof MarketplaceChargeService.claimUnbilled> => {
            // Deleted, and committed, after the report read it.
            await database.query(
              'UPDATE "MarketplaceSubscription" SET "deletedAt" = $1 WHERE "_id" = $2',
              [NOW, purchaseId.toString()],
            );
            return await realClaimUnbilled(data);
          },
        );

      await expect(
        MarketplaceUsageReporter.reportForPurchase(thePurchase()),
      ).rejects.toThrow(
        `Marketplace purchase ${purchaseId.toString()} is gone, so its billed period was not moved on.`,
      );

      expect(await reportRows()).toEqual([]);
      expect(await usageRows()).toEqual([
        {
          _id: usage,
          isReportedToBillingProvider: false,
          reportedToBillingProviderAt: null,
          billingReportId: null,
        },
      ]);
      expect(await chargeRows()).toEqual([
        { _id: topUp, marketplaceUsageReportId: null, version: 1 },
      ]);
      expect(reportUsage).not.toHaveBeenCalled();
      expect(updateProject).not.toHaveBeenCalled();
    });

    test("two reports at once never claim the same row or top-up: the second waits, and takes nothing the first kept", async () => {
      const usage: Array<ObjectID> = [
        new ObjectID(await addUsage({ costInUSD: "1.25" })),
        new ObjectID(await addUsage({ costInUSD: "0.5" })),
      ];
      const topUps: Array<ObjectID> = [
        new ObjectID(await addTopUp({ amountInUSD: "20" })),
        new ObjectID(
          await addTopUp({
            amountInUSD: "50",
            balanceType: ProjectBalanceType.AI,
          }),
        ),
      ];
      const first: ObjectID = ObjectID.generate();
      const second: ObjectID = ObjectID.generate();

      const firstMayCommit: Gate = gate();
      const firstClaimed: {
        usage: Array<ClaimedUsageBilling>;
        topUps: Array<ClaimedMarketplaceCharge>;
      } = { usage: [], topUps: [] };

      // The first report claims both kinds in its transaction, and holds them.
      const firstReport: Promise<void> = database.transaction(
        async (manager: EntityManager): Promise<void> => {
          firstClaimed.usage =
            await TelemetryUsageBillingService.claimUnreportedUsageBilling({
              projectId: projectId,
              ids: usage,
              billingReportId: first,
              manager: manager,
            });
          firstClaimed.topUps = await MarketplaceChargeService.claimUnbilled({
            marketplaceSubscriptionId: purchaseId,
            ids: topUps,
            marketplaceUsageReportId: first,
            manager: manager,
          });
          await firstMayCommit.opened;
        },
      );

      try {
        await waitUntil(async (): Promise<boolean> => {
          return firstClaimed.topUps.length > 0;
        });

        // The second asks for the same rows and top-ups.
        const secondUsage: Promise<Array<ClaimedUsageBilling>> =
          TelemetryUsageBillingService.claimUnreportedUsageBilling({
            projectId: projectId,
            ids: usage,
            billingReportId: second,
          });
        const secondTopUps: Promise<Array<ClaimedMarketplaceCharge>> =
          MarketplaceChargeService.claimUnbilled({
            marketplaceSubscriptionId: purchaseId,
            ids: topUps,
            marketplaceUsageReportId: second,
          });

        // Both wait for the first's row locks, rather than read past them.
        await waitUntil(async (): Promise<boolean> => {
          return (
            (await isWaitingOnRowLock("TelemetryUsageBilling")) &&
            (await isWaitingOnRowLock("MarketplaceCharge"))
          );
        });

        firstMayCommit.open();
        await firstReport;

        expect(await secondUsage).toEqual([]);
        expect(await secondTopUps).toEqual([]);
      } finally {
        firstMayCommit.open();
        await firstReport.catch((): void => {
          return undefined;
        });
      }

      expect(
        firstClaimed.usage
          .map((row: ClaimedUsageBilling): number => {
            return row.totalCostInUSD;
          })
          .sort((a: number, b: number): number => {
            return a - b;
          }),
      ).toEqual([0.5, 1.25]);
      expect(
        firstClaimed.topUps
          .map((charge: ClaimedMarketplaceCharge): number => {
            return charge.amountInUSD;
          })
          .sort((a: number, b: number): number => {
            return a - b;
          }),
      ).toEqual([20, 50]);

      for (const row of await usageRows()) {
        expect(row.billingReportId).toBe(first.toString());
      }
      for (const charge of await chargeRows()) {
        expect(charge.marketplaceUsageReportId).toBe(first.toString());
      }
    });

    test("a report that waited for one that rolled back takes everything the other gave back", async () => {
      const usage: Array<ObjectID> = [
        new ObjectID(await addUsage({ costInUSD: "1.25" })),
      ];
      const topUps: Array<ObjectID> = [
        new ObjectID(await addTopUp({ amountInUSD: "20" })),
      ];
      const first: ObjectID = ObjectID.generate();
      const second: ObjectID = ObjectID.generate();

      const firstMayFail: Gate = gate();
      let hasFirstClaimed: boolean = false;

      const firstReport: Promise<void> = database.transaction(
        async (manager: EntityManager): Promise<void> => {
          await TelemetryUsageBillingService.claimUnreportedUsageBilling({
            projectId: projectId,
            ids: usage,
            billingReportId: first,
            manager: manager,
          });
          await MarketplaceChargeService.claimUnbilled({
            marketplaceSubscriptionId: purchaseId,
            ids: topUps,
            marketplaceUsageReportId: first,
            manager: manager,
          });
          hasFirstClaimed = true;
          await firstMayFail.opened;
          throw new Error("The report could not be written");
        },
      );

      let secondUsage: Array<ClaimedUsageBilling> = [];
      let secondTopUps: Array<ClaimedMarketplaceCharge> = [];

      try {
        await waitUntil(async (): Promise<boolean> => {
          return hasFirstClaimed;
        });

        const claimingUsage: Promise<Array<ClaimedUsageBilling>> =
          TelemetryUsageBillingService.claimUnreportedUsageBilling({
            projectId: projectId,
            ids: usage,
            billingReportId: second,
          });
        const claimingTopUps: Promise<Array<ClaimedMarketplaceCharge>> =
          MarketplaceChargeService.claimUnbilled({
            marketplaceSubscriptionId: purchaseId,
            ids: topUps,
            marketplaceUsageReportId: second,
          });

        await waitUntil(async (): Promise<boolean> => {
          return (
            (await isWaitingOnRowLock("TelemetryUsageBilling")) &&
            (await isWaitingOnRowLock("MarketplaceCharge"))
          );
        });

        firstMayFail.open();
        await expect(firstReport).rejects.toThrow(
          "The report could not be written",
        );

        secondUsage = await claimingUsage;
        secondTopUps = await claimingTopUps;
      } finally {
        firstMayFail.open();
        await firstReport.catch((): void => {
          return undefined;
        });
      }

      expect(
        secondUsage.map((row: ClaimedUsageBilling) => {
          return { id: row.id.toString(), cost: row.totalCostInUSD };
        }),
      ).toEqual([{ id: usage[0]!.toString(), cost: 1.25 }]);
      expect(
        secondTopUps.map((charge: ClaimedMarketplaceCharge) => {
          return {
            id: charge.id.toString(),
            balanceType: charge.balanceType,
            amountInUSD: charge.amountInUSD,
          };
        }),
      ).toEqual([
        {
          id: topUps[0]!.toString(),
          balanceType: ProjectBalanceType.SmsOrCall,
          amountInUSD: 20,
        },
      ]);
      expect((await usageRows())[0]!.billingReportId).toBe(second.toString());
      expect((await chargeRows())[0]!.marketplaceUsageReportId).toBe(
        second.toString(),
      );
    });

    test("the top-up claim takes only the purchase's live top-ups that no report has", async () => {
      const otherPurchase: ObjectID = ObjectID.generate();
      const earlierReport: ObjectID = ObjectID.generate();

      const unbilled: string = await addTopUp({ amountInUSD: "20" });
      const billed: string = await addTopUp({
        amountInUSD: "30",
        billedBy: earlierReport,
      });
      const deleted: string = await addTopUp({
        amountInUSD: "40",
        isDeleted: true,
      });
      const ofAnotherPurchase: string = await addTopUp({
        amountInUSD: "50",
        purchaseId: otherPurchase,
      });
      const notNamed: string = await addTopUp({ amountInUSD: "60" });

      const reportId: ObjectID = ObjectID.generate();

      const claimed: Array<ClaimedMarketplaceCharge> =
        await MarketplaceChargeService.claimUnbilled({
          marketplaceSubscriptionId: purchaseId,
          ids: [unbilled, billed, deleted, ofAnotherPurchase].map(
            (id: string): ObjectID => {
              return new ObjectID(id);
            },
          ),
          marketplaceUsageReportId: reportId,
        });

      expect(
        claimed.map((charge: ClaimedMarketplaceCharge): string => {
          return charge.id.toString();
        }),
      ).toEqual([unbilled]);

      const reportOf: Map<string, string | null> = new Map(
        (await chargeRows()).map(
          (charge: ChargeRow): [string, string | null] => {
            return [charge._id, charge.marketplaceUsageReportId];
          },
        ),
      );

      expect(reportOf.get(unbilled)).toBe(reportId.toString());
      expect(reportOf.get(billed)).toBe(earlierReport.toString());
      expect(reportOf.get(deleted)).toBeNull();
      expect(reportOf.get(ofAnotherPurchase)).toBeNull();
      expect(reportOf.get(notNamed)).toBeNull();
    });
  },
);
