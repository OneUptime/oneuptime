import Entities from "../../../Models/DatabaseModels/Index";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import BillingService from "../../../Server/Services/BillingService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import MetricService from "../../../Server/Services/MetricService";
import PayAsYouGoBillingService from "../../../Server/Services/PayAsYouGoBillingService";
import ProjectService from "../../../Server/Services/ProjectService";
import TelemetryUsageBillingService, {
  ClaimedUsageBilling,
} from "../../../Server/Services/TelemetryUsageBillingService";
import { LogDataIngestMeteredPlan } from "../../../Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import { MeteredReportAuthorization } from "../../../Server/Types/Billing/MeteredReportAuthorization";
import logger from "../../../Server/Utils/Logger";
import Project from "../../../Models/DatabaseModels/Project";
import OneUptimeDate from "../../../Types/Date";
import UsageWriteOutcomeUnknownException from "../../../Types/Exception/UsageWriteOutcomeUnknownException";
import ProductType from "../../../Types/MeteredPlan/ProductType";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import { setTestBillingEnabled } from "../Enterprise/TestBillingFlag";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import { DataSource } from "typeorm";

jest.mock("../../../Server/EnvironmentConfig", () => {
  const billingFlag: typeof import("../Enterprise/TestBillingFlag") =
    jest.requireActual(
      "../Enterprise/TestBillingFlag",
    ) as typeof import("../Enterprise/TestBillingFlag");

  return billingFlag.withLiveBillingFlag(
    jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >,
  );
});

/*
 * A DAY'S USAGE, STAGED ONCE AND CHARGED ONCE (#12373), ON A REAL, MIGRATED
 * POSTGRES.
 *
 * Staging writes a day's rows together, in one transaction holding the
 * project's staging lock for the product (pg_advisory_xact_lock), which
 * reads first what the day already has. A usage report claims its rows in
 * one statement before it writes the usage record to the payment provider,
 * under a report id that is the record's idempotency key, and gives them
 * back in one statement when the provider refuses the write.
 *
 * The unit suites (TelemetryUsageBulkStaging, TelemetryUsageClaimStatements,
 * TelemetryUsageClaimFirstReport) answer the database in memory. This one
 * runs the real statements and shows:
 *
 *   - the migration made billingReportId a nullable uuid with no default;
 *   - a claim takes only the project's unreported, live rows that cost
 *     something, of the ids it names, and two claims at once never take
 *     the same row;
 *   - a give-back gives back only the rows its own report holds;
 *   - stagers of the same day at once write each resource once;
 *   - the report charges every row once: when it succeeds, when the
 *     provider may have counted its write, when the provider refused it,
 *     and when two reports run at once.
 *
 * Opt in with RUN_POSTGRES_TELEMETRY_USAGE_CLAIM_TESTS=true against a
 * database the registered migrations have been applied to:
 *
 *   RUN_POSTGRES_TELEMETRY_USAGE_CLAIM_TESTS=true \
 *   TELEMETRY_USAGE_CLAIM_TEST_DATABASE_HOST=127.0.0.1 \
 *   TELEMETRY_USAGE_CLAIM_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Services/TelemetryUsageClaimPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml, right after
 * that job has applied every registered migration to an empty database. The
 * table is a structure-only clone (LIKE ... INCLUDING ALL) in a uniquely
 * named schema, first on the search_path, that is dropped afterwards; every
 * row is synthetic. ClickHouse is not used, and nothing is written to a
 * payment provider: the usage write is answered here.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_TELEMETRY_USAGE_CLAIM_TESTS"] === "true"
    ? describe
    : describe.skip;

const SCHEMA_NAME_DASHES: RegExp = /-/g;
const GB: number = 1024 * 1024 * 1024;
const NOW: Date = new Date("2026-10-23T08:00:00.000Z");
const USAGE_DATE: Date = new Date("2026-10-22T12:00:00.000Z");
const USAGE_DAY: string = "Oct 22, 2026";

interface UsageRow {
  _id: string;
  isReportedToBillingProvider: boolean;
  reportedToBillingProviderAt: Date | null;
  billingReportId: string | null;
}

describePostgres(
  "a day's usage, staged once and charged once, against a migrated Postgres",
  () => {
    const schema: string = `usage_claim_${ObjectID.generate()
      .toString()
      .replace(SCHEMA_NAME_DASHES, "")}`;

    let database: DataSource;
    let write: jest.SpyInstance;
    let loggedErrors: Array<string>;

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["TELEMETRY_USAGE_CLAIM_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["TELEMETRY_USAGE_CLAIM_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["TELEMETRY_USAGE_CLAIM_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);
      await database.query(
        `CREATE TABLE "${schema}"."TelemetryUsageBilling" (LIKE public."TelemetryUsageBilling" INCLUDING ALL)`,
      );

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

    beforeEach(() => {
      setTestBillingEnabled(true);
      loggedErrors = [];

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

      jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(NOW);

      // A project that may pay as it goes, with no billing cutoff.
      jest
        .spyOn(PayAsYouGoBillingService, "canUsePayAsYouGo")
        .mockResolvedValue(true);
      jest
        .spyOn(PayAsYouGoBillingService, "getTelemetryBillingStartDate")
        .mockResolvedValue(undefined as never);
      jest
        .spyOn(PayAsYouGoBillingService, "authorizeMeteredReport")
        .mockImplementation((async (
          projectId: ObjectID,
        ): Promise<MeteredReportAuthorization> => {
          return {
            projectId: projectId.toString(),
            decidedAt: Date.now(),
            liveAuthorization: {
              projectId: projectId.toString(),
              decidedAt: Date.now(),
            } as MeteredReportAuthorization["liveAuthorization"],
            telemetryBillingStartsAt: undefined,
          };
        }) as never);

      jest
        .spyOn(
          TelemetryUsageBillingService as unknown as {
            buildTelemetryRetentionMap: () => Promise<Map<string, number>>;
          },
          "buildTelemetryRetentionMap",
        )
        .mockResolvedValue(new Map<string, number>());
      jest
        .spyOn(
          TelemetryUsageBillingService as unknown as {
            getProjectDefaultRetentionInDays: () => Promise<number>;
          },
          "getProjectDefaultRetentionInDays",
        )
        .mockResolvedValue(15);

      // The payment provider: the usage write is answered here.
      jest.spyOn(BillingService, "hasMeteredPlanPriceId").mockReturnValue(true);
      write = jest
        .spyOn(BillingService, "addOrUpdateMeteredPricingOnSubscription")
        .mockResolvedValue(undefined as never);
      jest.spyOn(ProjectService, "findOneById").mockResolvedValue(
        Object.assign(new Project(), {
          paymentProviderMeteredSubscriptionId: "sub_metered",
          paymentProviderPlanId: "plan_growth",
        }) as never,
      );
    });

    afterEach(async () => {
      jest.restoreAllMocks();
      setTestBillingEnabled(false);

      if (database?.isInitialized) {
        await database.query(`DELETE FROM "${schema}"."TelemetryUsageBilling"`);
      }
    });

    // A usage row of the day, as staging writes it. Answers its id.
    async function addRow(data: {
      projectId: ObjectID;
      costInUSD: string;
      productType?: ProductType;
      isReported?: boolean;
      isDeleted?: boolean;
    }): Promise<string> {
      const inserted: Array<{ _id: string }> = await database.query(
        `INSERT INTO "${schema}"."TelemetryUsageBilling" ("projectId", "day", "productType", "primaryEntityId", "primaryEntityType", "dataIngestedInGB", "totalCostInUSD", "retainTelemetryDataForDays", "isReportedToBillingProvider", "createdAt", "updatedAt", "version", "deletedAt") VALUES ($1, $2, $3, $4, $5, 1, $6, 15, $7, $8, $8, 1, $9) RETURNING "_id"::text AS "_id"`,
        [
          data.projectId.toString(),
          USAGE_DAY,
          data.productType || ProductType.Logs,
          ObjectID.generate().toString(),
          ServiceType.OpenTelemetry,
          data.costInUSD,
          Boolean(data.isReported),
          USAGE_DATE,
          data.isDeleted ? NOW : null,
        ],
      );

      return inserted[0]!._id;
    }

    async function rowsOf(projectId: ObjectID): Promise<Array<UsageRow>> {
      return await database.query(
        `SELECT "_id"::text AS "_id", "isReportedToBillingProvider", "reportedToBillingProviderAt", "billingReportId"::text AS "billingReportId" FROM "${schema}"."TelemetryUsageBilling" WHERE "projectId" = $1 ORDER BY "_id"`,
        [projectId.toString()],
      );
    }

    async function rowOf(id: string): Promise<UsageRow> {
      const found: Array<UsageRow> = await database.query(
        `SELECT "_id"::text AS "_id", "isReportedToBillingProvider", "reportedToBillingProviderAt", "billingReportId"::text AS "billingReportId" FROM "${schema}"."TelemetryUsageBilling" WHERE "_id" = $1`,
        [id],
      );

      return found[0]!;
    }

    function idsOf(rows: Array<{ id: ObjectID }>): Array<string> {
      return rows
        .map((row: { id: ObjectID }): string => {
          return row.id.toString();
        })
        .sort();
    }

    // The cents and idempotency key of each usage write.
    function writes(): Array<{ cents: number; key: string }> {
      return write.mock.calls.map((call: Array<unknown>) => {
        return {
          cents: call[2] as number,
          key: (call[3] as { idempotencyKey: string }).idempotencyKey,
        };
      });
    }

    async function report(projectId: ObjectID): Promise<void> {
      // Staging is not what the report tests are about: the rows are there.
      jest
        .spyOn(
          TelemetryUsageBillingService,
          "stageUnstagedTelemetryUsageForProject",
        )
        .mockResolvedValue(undefined);

      await LogDataIngestMeteredPlan.reportQuantityToBillingProvider(
        projectId,
        {},
      );
    }

    test("the migration made billingReportId a nullable uuid with no default", async () => {
      expect(
        await database.query(
          `SELECT data_type, is_nullable, column_default FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'TelemetryUsageBilling' AND column_name = 'billingReportId'`,
        ),
      ).toEqual([
        { data_type: "uuid", is_nullable: "YES", column_default: null },
      ]);
    });

    describe("the claim", () => {
      test("takes only the project's unreported, live rows that cost something, of the ids it names", async () => {
        const projectId: ObjectID = ObjectID.generate();
        const otherProjectId: ObjectID = ObjectID.generate();
        const owed: string = await addRow({ projectId, costInUSD: "1.25" });
        const alsoOwed: string = await addRow({ projectId, costInUSD: "3" });
        const free: string = await addRow({ projectId, costInUSD: "0" });
        const reported: string = await addRow({
          projectId,
          costInUSD: "2",
          isReported: true,
        });
        const deleted: string = await addRow({
          projectId,
          costInUSD: "2",
          isDeleted: true,
        });
        const otherProjects: string = await addRow({
          projectId: otherProjectId,
          costInUSD: "2",
        });
        const notNamed: string = await addRow({ projectId, costInUSD: "2" });
        const reportId: ObjectID = ObjectID.generate();

        const claimed: Array<ClaimedUsageBilling> =
          await TelemetryUsageBillingService.claimUnreportedUsageBilling({
            projectId,
            ids: [owed, alsoOwed, free, reported, deleted, otherProjects].map(
              (id: string): ObjectID => {
                return new ObjectID(id);
              },
            ),
            billingReportId: reportId,
          });

        expect(idsOf(claimed)).toEqual([owed, alsoOwed].sort());
        expect(
          claimed
            .map((row: ClaimedUsageBilling): number => {
              return row.totalCostInUSD;
            })
            .sort(),
        ).toEqual([1.25, 3]);

        for (const id of [owed, alsoOwed]) {
          const row: UsageRow = await rowOf(id);
          expect(row.isReportedToBillingProvider).toBe(true);
          expect(row.billingReportId).toBe(reportId.toString());
          expect(new Date(row.reportedToBillingProviderAt!).getTime()).toBe(
            NOW.getTime(),
          );
        }

        for (const id of [free, deleted, otherProjects, notNamed]) {
          const row: UsageRow = await rowOf(id);
          expect(row.isReportedToBillingProvider).toBe(false);
          expect(row.billingReportId).toBeNull();
        }

        // Reported before the column: it keeps none.
        expect((await rowOf(reported)).billingReportId).toBeNull();
      });

      test("two claims at once never take the same row", async () => {
        const projectId: ObjectID = ObjectID.generate();
        const ids: Array<ObjectID> = [];

        for (let index: number = 0; index < 200; index++) {
          ids.push(new ObjectID(await addRow({ projectId, costInUSD: "0.5" })));
        }

        const firstReport: ObjectID = ObjectID.generate();
        const secondReport: ObjectID = ObjectID.generate();

        const [first, second] = await Promise.all([
          TelemetryUsageBillingService.claimUnreportedUsageBilling({
            projectId,
            ids,
            billingReportId: firstReport,
          }),
          TelemetryUsageBillingService.claimUnreportedUsageBilling({
            projectId,
            ids: [...ids].reverse(),
            billingReportId: secondReport,
          }),
        ]);

        const firstIds: Array<string> = idsOf(first!);
        const secondIds: Array<string> = idsOf(second!);

        // Every row, once.
        expect(firstIds.length + secondIds.length).toBe(200);
        expect(new Set([...firstIds, ...secondIds]).size).toBe(200);

        // Each held by the report that answered it.
        for (const row of await rowsOf(projectId)) {
          expect(row.billingReportId).toBe(
            firstIds.includes(row._id)
              ? firstReport.toString()
              : secondReport.toString(),
          );
        }
      });

      test("a claim of what is already claimed takes nothing", async () => {
        const projectId: ObjectID = ObjectID.generate();
        const id: ObjectID = new ObjectID(
          await addRow({ projectId, costInUSD: "2" }),
        );
        const firstReport: ObjectID = ObjectID.generate();

        await TelemetryUsageBillingService.claimUnreportedUsageBilling({
          projectId,
          ids: [id],
          billingReportId: firstReport,
        });

        expect(
          await TelemetryUsageBillingService.claimUnreportedUsageBilling({
            projectId,
            ids: [id],
            billingReportId: ObjectID.generate(),
          }),
        ).toEqual([]);
        expect((await rowOf(id.toString())).billingReportId).toBe(
          firstReport.toString(),
        );
      });
    });

    describe("the give-back", () => {
      test("gives back only the rows its own report holds", async () => {
        const projectId: ObjectID = ObjectID.generate();
        const mine: Array<ObjectID> = [
          new ObjectID(await addRow({ projectId, costInUSD: "2" })),
          new ObjectID(await addRow({ projectId, costInUSD: "3" })),
        ];
        const theirs: ObjectID = new ObjectID(
          await addRow({ projectId, costInUSD: "4" }),
        );
        const myReport: ObjectID = ObjectID.generate();
        const theirReport: ObjectID = ObjectID.generate();

        await TelemetryUsageBillingService.claimUnreportedUsageBilling({
          projectId,
          ids: mine,
          billingReportId: myReport,
        });
        await TelemetryUsageBillingService.claimUnreportedUsageBilling({
          projectId,
          ids: [theirs],
          billingReportId: theirReport,
        });

        expect(
          await TelemetryUsageBillingService.releaseClaimedUsageBilling({
            projectId,
            ids: [...mine, theirs],
            billingReportId: myReport,
          }),
        ).toBe(2);

        for (const id of mine) {
          expect(await rowOf(id.toString())).toEqual({
            _id: id.toString(),
            isReportedToBillingProvider: false,
            reportedToBillingProviderAt: null,
            billingReportId: null,
          });
        }
        expect((await rowOf(theirs.toString())).billingReportId).toBe(
          theirReport.toString(),
        );

        // Given back once: again, nothing.
        expect(
          await TelemetryUsageBillingService.releaseClaimedUsageBilling({
            projectId,
            ids: mine,
            billingReportId: myReport,
          }),
        ).toBe(0);
      });
    });

    describe("staging", () => {
      test("stagers of the same day at once write each resource once", async () => {
        const projectId: ObjectID = ObjectID.generate();
        const resources: Array<string> = Array.from(
          { length: 40 },
          (): string => {
            return ObjectID.generate().toString();
          },
        );

        jest
          .spyOn(MetricService, "groupTelemetryUsageByService")
          .mockResolvedValue(
            resources.map((id: string) => {
              return {
                primaryEntityId: id,
                primaryEntityType: ServiceType.OpenTelemetry,
                rowCount: 100,
                estimatedBytes: GB,
              };
            }) as never,
          );

        // The daily report, a plan change and more, all at once.
        await Promise.all(
          [1, 2, 3, 4, 5].map(async (): Promise<void> => {
            await TelemetryUsageBillingService.stageTelemetryUsageForProject({
              projectId,
              productType: ProductType.Metrics,
              usageDate: USAGE_DATE,
            });
          }),
        );

        const staged: Array<{ primaryEntityId: string; count: number }> =
          await database.query(
            `SELECT "primaryEntityId"::text AS "primaryEntityId", COUNT(*)::int AS "count" FROM "${schema}"."TelemetryUsageBilling" WHERE "projectId" = $1 AND "productType" = $2 AND "day" = $3 GROUP BY "primaryEntityId"`,
            [projectId.toString(), ProductType.Metrics, USAGE_DAY],
          );

        expect(staged).toHaveLength(40);
        for (const resource of staged) {
          expect(resource.count).toBe(1);
        }
        expect(
          staged
            .map((resource: { primaryEntityId: string }): string => {
              return resource.primaryEntityId;
            })
            .sort(),
        ).toEqual([...resources].sort());
      });

      test("a day already staged gets only its new resources", async () => {
        const projectId: ObjectID = ObjectID.generate();
        const first: string = ObjectID.generate().toString();
        const second: string = ObjectID.generate().toString();
        const scan: jest.SpyInstance = jest.spyOn(
          MetricService,
          "groupTelemetryUsageByService",
        );

        scan.mockResolvedValue([
          {
            primaryEntityId: first,
            primaryEntityType: ServiceType.OpenTelemetry,
            rowCount: 100,
            estimatedBytes: GB,
          },
        ] as never);
        await TelemetryUsageBillingService.stageTelemetryUsageForProject({
          projectId,
          productType: ProductType.Metrics,
          usageDate: USAGE_DATE,
        });

        // Again, with the first resource as ClickHouse may spell it.
        scan.mockResolvedValue([
          {
            primaryEntityId: first.toUpperCase(),
            primaryEntityType: ServiceType.OpenTelemetry,
            rowCount: 100,
            estimatedBytes: GB,
          },
          {
            primaryEntityId: second,
            primaryEntityType: ServiceType.OpenTelemetry,
            rowCount: 100,
            estimatedBytes: GB,
          },
        ] as never);
        await TelemetryUsageBillingService.stageTelemetryUsageForProject({
          projectId,
          productType: ProductType.Metrics,
          usageDate: USAGE_DATE,
        });

        expect(
          (
            await database.query(
              `SELECT "primaryEntityId"::text AS "primaryEntityId" FROM "${schema}"."TelemetryUsageBilling" WHERE "projectId" = $1 ORDER BY "primaryEntityId"`,
              [projectId.toString()],
            )
          ).map((row: { primaryEntityId: string }): string => {
            return row.primaryEntityId;
          }),
        ).toEqual([first, second].sort());
      });
    });

    describe("the report", () => {
      test("charges the rows once, under the key the rows hold", async () => {
        const projectId: ObjectID = ObjectID.generate();
        await addRow({ projectId, costInUSD: "1.25" });
        await addRow({ projectId, costInUSD: "2.5" });

        await report(projectId);

        expect(writes()).toEqual([{ cents: 375, key: expect.any(String) }]);
        for (const row of await rowsOf(projectId)) {
          expect(row.isReportedToBillingProvider).toBe(true);
          expect(row.billingReportId).toBe(writes()[0]!.key);
        }

        await report(projectId);
        expect(write).toHaveBeenCalledTimes(1);
      });

      /*
       * The issue's crash: the provider counts the record and the process
       * dies before anything after the write runs - the dead run is one
       * whose write never settles. What it claimed is committed already.
       */
      test("a run that dies once the provider counted its record leaves nothing for the next run to charge", async () => {
        const projectId: ObjectID = ObjectID.generate();
        await addRow({ projectId, costInUSD: "1.5" });
        await addRow({ projectId, costInUSD: "0.75" });

        let reachedTheProvider: () => void = (): void => {};
        const reached: Promise<void> = new Promise<void>(
          (resolve: () => void) => {
            reachedTheProvider = resolve;
          },
        );
        write.mockImplementationOnce((): Promise<never> => {
          reachedTheProvider();
          // The process died here: nothing after the write ever runs.
          return new Promise<never>((): void => {});
        });

        void report(projectId);
        await reached;

        // The server comes back, and the next run reports.
        await report(projectId);

        expect(writes()).toEqual([{ cents: 225, key: expect.any(String) }]);
        for (const row of await rowsOf(projectId)) {
          expect(row.isReportedToBillingProvider).toBe(true);
          expect(row.billingReportId).toBe(writes()[0]!.key);
        }
      });

      test("keeps the rows claimed when the provider may have counted the write", async () => {
        const projectId: ObjectID = ObjectID.generate();
        await addRow({ projectId, costInUSD: "2" });
        write.mockRejectedValueOnce(
          new UsageWriteOutcomeUnknownException("socket hang up"),
        );

        await expect(report(projectId)).rejects.toThrow("socket hang up");

        const key: string = writes()[0]!.key;
        expect(await rowsOf(projectId)).toEqual([
          expect.objectContaining({
            isReportedToBillingProvider: true,
            billingReportId: key,
          }),
        ]);
        expect(
          loggedErrors.some((message: string): boolean => {
            return message.includes(key);
          }),
        ).toBe(true);

        await report(projectId);
        expect(write).toHaveBeenCalledTimes(1);
      });

      test("gives the rows back when the provider refused the write, and the next report charges them", async () => {
        const projectId: ObjectID = ObjectID.generate();
        await addRow({ projectId, costInUSD: "2" });
        write.mockRejectedValueOnce(
          Object.assign(new Error("Your card was declined."), {
            statusCode: 402,
          }),
        );

        await expect(report(projectId)).rejects.toThrow(
          "Your card was declined.",
        );
        expect(await rowsOf(projectId)).toEqual([
          expect.objectContaining({
            isReportedToBillingProvider: false,
            reportedToBillingProviderAt: null,
            billingReportId: null,
          }),
        ]);

        await report(projectId);

        expect(write).toHaveBeenCalledTimes(2);
        const [refused, charged] = writes();
        expect(charged!.cents).toBe(200);
        expect(charged!.key).not.toBe(refused!.key);
        expect((await rowsOf(projectId))[0]!.billingReportId).toBe(
          charged!.key,
        );
      });

      test("two reports at once charge every row once", async () => {
        const projectId: ObjectID = ObjectID.generate();

        for (let index: number = 0; index < 50; index++) {
          await addRow({ projectId, costInUSD: "0.5" });
        }

        await Promise.all([report(projectId), report(projectId)]);

        expect(
          writes().reduce((total: number, each: { cents: number }): number => {
            return total + each.cents;
          }, 0),
        ).toBe(2500);

        const keys: Set<string | null> = new Set(
          (await rowsOf(projectId)).map((row: UsageRow): string | null => {
            return row.billingReportId;
          }),
        );
        expect(keys.has(null)).toBe(false);
        for (const key of keys) {
          expect(
            writes().some((each: { key: string }): boolean => {
              return each.key === key;
            }),
          ).toBe(true);
        }
      });
    });
  },
);
