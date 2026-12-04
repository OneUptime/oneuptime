import MeteredReportVisits from "../../../Server/Billing/MeteredReportVisits";
import CloudMarketplace from "Common/Types/Marketplace/CloudMarketplace";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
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

/*
 * WHICH PROJECTS THE DAILY USAGE REPORT VISITS, ON A REAL, MIGRATED
 * POSTGRES (#12340).
 *
 * MeteredReportVisits.SOMETHING_TO_REPORT_STATEMENT is how the report
 * learns, for a page of projects at once, which have something to report
 * that Postgres knows of. This suite runs it against the migrated tables
 * and shows:
 *
 *   - which projects it finds: usage staged in the window, a monitor that
 *     is not Manual or an active monitor count the project still holds -
 *     of a project that may be billed for them - a count the payment
 *     provider still holds, usage never reported that costs something, no
 *     billing start kept while the project may pay as it goes;
 *   - which it leaves to ClickHouse or passes over: usage staged outside
 *     the window, Manual or deleted monitors, unreported usage that costs
 *     nothing or was deleted, a Free project known to have no card, whatever
 *     its monitors, until that answer is a week old (#12607);
 *   - it answers only for the projects it is asked about;
 *   - the migration built the usage table's two indexes its reads need,
 *     and Postgres can read through them.
 *
 * Opt in with RUN_POSTGRES_METERED_REPORT_VISITS_TESTS=true against a
 * database the registered migrations have been applied to:
 *
 *   RUN_POSTGRES_METERED_REPORT_VISITS_TESTS=true \
 *   METERED_REPORT_VISITS_TEST_DATABASE_HOST=127.0.0.1 \
 *   METERED_REPORT_VISITS_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Billing/MeteredReportVisitsPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml, right after
 * that job has applied every registered migration to an empty database. The
 * tables are structure-only clones (LIKE ... INCLUDING ALL) in a uniquely
 * named schema, first on the search_path, that is dropped afterwards; every
 * row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_METERED_REPORT_VISITS_TESTS"] === "true"
    ? describe
    : describe.skip;

const SCHEMA_NAME_DASHES: RegExp = /-/g;

const WINDOW: { startDate: Date; endDate: Date } = {
  startDate: new Date("2026-11-26T00:00:00.000Z"),
  endDate: new Date("2026-12-02T23:59:59.999Z"),
};

const FREE_PLAN: string = "price_free_month";
const PAID_PLAN: string = "price_growth_month";

const PLAN_ENV: Record<string, string> = {
  SUBSCRIPTION_PLAN_1: `Free,${FREE_PLAN},price_free_year,0,0,1,0`,
  SUBSCRIPTION_PLAN_2: `Growth,${PAID_PLAN},price_growth_year,22,240,2,14`,
};

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

/*
 * When the payment provider was last read for a project, against the clock
 * the statement reads a week back from.
 */
const READ_A_DAY_AGO: Date = new Date(Date.now() - DAY_IN_MS);
const READ_8_DAYS_AGO: Date = new Date(Date.now() - 8 * DAY_IN_MS);

/*
 * What a project is set up with: a stamped Free project with no card, as
 * read a day ago.
 */
interface ProjectSetup {
  currentActiveMonitorsCount?: number | null;
  paymentProviderActiveMonitorsCount?: number | null;
  meteredBillingStartsAt?: Date | null;
  paymentProviderCustomerId?: string | null;
  paymentProviderPlanId?: string | null;
  paymentProviderHasPaymentMethod?: boolean | null;
  paymentProviderPaymentMethodReadAt?: Date | null;
  billingMarketplace?: CloudMarketplace | null;
  resellerId?: string | null;
  resellerPlanId?: string | null;
}

interface UsageRow {
  createdAt: Date;
  isReportedToBillingProvider: boolean;
  totalCostInUSD: number;
  deletedAt?: Date | null;
}

// A node of an EXPLAIN (FORMAT JSON) plan: what it reads, and its children.
interface PlanNode {
  "Node Type"?: string;
  "Relation Name"?: string;
  "Index Name"?: string;
  Plans?: Array<PlanNode>;
}

// Every node of a plan, its subplans' included.
const nodesOf: (node: PlanNode) => Array<PlanNode> = (
  node: PlanNode,
): Array<PlanNode> => {
  return [node, ...(node.Plans || []).flatMap(nodesOf)];
};

describePostgres(
  "which projects the daily usage report visits, against a migrated Postgres",
  () => {
    const schema: string = `report_visits_${ObjectID.generate()
      .toString()
      .replace(SCHEMA_NAME_DASHES, "")}`;

    let database: DataSource;
    const keptEnv: Record<string, string | undefined> = {};
    const projects: Map<string, string> = new Map();

    const project: (name: string) => string = (name: string): string => {
      const id: string | undefined = projects.get(name);

      if (!id) {
        throw new Error(`No project ${name} was set up.`);
      }

      return id;
    };

    const addProject: (
      name: string,
      setup?: ProjectSetup,
    ) => Promise<string> = async (
      name: string,
      setup: ProjectSetup = {},
    ): Promise<string> => {
      const id: string = ObjectID.generate().toString();
      projects.set(name, id);

      await database.query(
        'INSERT INTO "Project" ("_id", "version", "name", "slug", "currentActiveMonitorsCount", "paymentProviderActiveMonitorsCount", "meteredBillingStartsAt", "paymentProviderCustomerId", "paymentProviderPlanId", "paymentProviderHasPaymentMethod", "paymentProviderPaymentMethodReadAt", "billingMarketplace", "resellerId", "resellerPlanId") VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)',
        [
          id,
          name,
          `${name}-${id}`,
          setup.currentActiveMonitorsCount ?? 0,
          setup.paymentProviderActiveMonitorsCount ?? null,
          setup.meteredBillingStartsAt === undefined
            ? new Date("2026-06-01T00:00:00.000Z")
            : setup.meteredBillingStartsAt,
          setup.paymentProviderCustomerId === undefined
            ? `cus_${name}`
            : setup.paymentProviderCustomerId,
          setup.paymentProviderPlanId === undefined
            ? FREE_PLAN
            : setup.paymentProviderPlanId,
          setup.paymentProviderHasPaymentMethod === undefined
            ? false
            : setup.paymentProviderHasPaymentMethod,
          setup.paymentProviderPaymentMethodReadAt === undefined
            ? READ_A_DAY_AGO
            : setup.paymentProviderPaymentMethodReadAt,
          setup.billingMarketplace ?? null,
          setup.resellerId ?? null,
          setup.resellerPlanId ?? null,
        ],
      );

      return id;
    };

    const addMonitor: (
      projectName: string,
      monitorType: MonitorType,
      deletedAt?: Date,
    ) => Promise<void> = async (
      projectName: string,
      monitorType: MonitorType,
      deletedAt?: Date,
    ): Promise<void> => {
      const id: string = ObjectID.generate().toString();

      await database.query(
        'INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "deletedAt") VALUES ($1, 1, $2, $3, $4, $5, $6, $7)',
        [
          id,
          project(projectName),
          `${projectName} ${monitorType}`,
          `monitor-${id}`,
          monitorType,
          ObjectID.generate().toString(),
          deletedAt || null,
        ],
      );
    };

    const addUsage: (
      projectName: string,
      row: UsageRow,
    ) => Promise<void> = async (
      projectName: string,
      row: UsageRow,
    ): Promise<void> => {
      await database.query(
        'INSERT INTO "TelemetryUsageBilling" ("_id", "version", "createdAt", "projectId", "day", "productType", "dataIngestedInGB", "totalCostInUSD", "isReportedToBillingProvider", "primaryEntityId", "deletedAt") VALUES ($1, 1, $2, $3, $4, $5, 1, $6, $7, $8, $9)',
        [
          ObjectID.generate().toString(),
          row.createdAt,
          project(projectName),
          row.createdAt.toISOString().slice(0, 10),
          "Logs",
          row.totalCostInUSD,
          row.isReportedToBillingProvider,
          ObjectID.generate().toString(),
          row.deletedAt || null,
        ],
      );
    };

    const select: (names: Array<string>) => Promise<Array<string>> = async (
      names: Array<string>,
    ): Promise<Array<string>> => {
      const found: Set<string> =
        await MeteredReportVisits.readProjectsWithSomethingToReport({
          projectIds: names.map((name: string): ObjectID => {
            return new ObjectID(project(name));
          }),
          window: WINDOW,
          runner: database.manager,
        });

      return names
        .filter((name: string): boolean => {
          return found.has(project(name));
        })
        .sort();
    };

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["METERED_REPORT_VISITS_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["METERED_REPORT_VISITS_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["METERED_REPORT_VISITS_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        synchronize: false,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of ["Project", "Monitor", "TelemetryUsageBilling"]) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      // Telemetry: staged in the window, and only before or after it.
      await addProject("staged");
      await addUsage("staged", {
        createdAt: new Date("2026-11-29T00:00:00.000Z"),
        isReportedToBillingProvider: true,
        totalCostInUSD: 1.5,
      });
      await addProject("staged on the window's first day");
      await addUsage("staged on the window's first day", {
        createdAt: WINDOW.startDate,
        isReportedToBillingProvider: true,
        totalCostInUSD: 1.5,
      });
      await addProject("staged before the window");
      await addUsage("staged before the window", {
        createdAt: new Date("2026-11-25T00:00:00.000Z"),
        isReportedToBillingProvider: true,
        totalCostInUSD: 1.5,
      });
      await addProject("staged after the window");
      await addUsage("staged after the window", {
        createdAt: new Date("2026-12-03T00:00:00.000Z"),
        isReportedToBillingProvider: true,
        totalCostInUSD: 1.5,
      });
      await addProject("staged in the window, deleted");
      await addUsage("staged in the window, deleted", {
        createdAt: new Date("2026-11-29T00:00:00.000Z"),
        isReportedToBillingProvider: true,
        totalCostInUSD: 1.5,
        deletedAt: new Date("2026-11-30T00:00:00.000Z"),
      });

      // Monitors, of projects with a card on file.
      await addProject("a website monitor", {
        paymentProviderHasPaymentMethod: true,
      });
      await addMonitor("a website monitor", MonitorType.Website);
      await addProject("manual monitors only", {
        paymentProviderHasPaymentMethod: true,
      });
      await addMonitor("manual monitors only", MonitorType.Manual);
      await addProject("a deleted monitor", {
        paymentProviderHasPaymentMethod: true,
      });
      await addMonitor(
        "a deleted monitor",
        MonitorType.Website,
        new Date("2026-12-01T10:00:00.000Z"),
      );
      await addProject("a count left on the project", {
        currentActiveMonitorsCount: 3,
        paymentProviderHasPaymentMethod: true,
      });
      await addProject("a count the payment provider holds", {
        paymentProviderActiveMonitorsCount: 2,
      });
      await addProject("0 told to the payment provider", {
        paymentProviderActiveMonitorsCount: 0,
      });

      /*
       * A website monitor and its count, on projects that may or may not be
       * billed for them (#12607).
       */
      const withMonitor: (
        name: string,
        setup?: ProjectSetup,
      ) => Promise<void> = async (
        name: string,
        setup: ProjectSetup = {},
      ): Promise<void> => {
        await addProject(name, { currentActiveMonitorsCount: 1, ...setup });
        await addMonitor(name, MonitorType.Website);
      };

      await withMonitor("Free, no card");
      await addProject("Free, no card, a count left", {
        currentActiveMonitorsCount: 2,
      });
      await withMonitor("Free, no customer", {
        paymentProviderCustomerId: null,
        paymentProviderHasPaymentMethod: null,
        paymentProviderPaymentMethodReadAt: null,
      });
      await withMonitor("Free, a reseller but no reseller plan", {
        resellerId: ObjectID.generate().toString(),
      });
      await withMonitor("Free, a card", {
        paymentProviderHasPaymentMethod: true,
      });
      await withMonitor("Free, a card not read yet", {
        paymentProviderHasPaymentMethod: null,
        paymentProviderPaymentMethodReadAt: null,
      });
      await withMonitor("Free, no card, read 8 days ago", {
        paymentProviderPaymentMethodReadAt: READ_8_DAYS_AGO,
      });
      await withMonitor("Free, no card, when it was read not kept", {
        paymentProviderPaymentMethodReadAt: null,
      });
      await withMonitor("a paid plan, no card", {
        paymentProviderPlanId: PAID_PLAN,
      });
      await withMonitor("Free, a reseller agreement", {
        resellerId: ObjectID.generate().toString(),
        resellerPlanId: ObjectID.generate().toString(),
      });
      await withMonitor("a marketplace purchase", {
        billingMarketplace: CloudMarketplace.AWS,
        paymentProviderCustomerId: null,
        paymentProviderPlanId: null,
        paymentProviderHasPaymentMethod: null,
        paymentProviderPaymentMethodReadAt: null,
      });
      await addProject("Free, no card, a count the payment provider holds", {
        paymentProviderActiveMonitorsCount: 4,
      });

      // Usage never reported.
      await addProject("unreported usage");
      await addUsage("unreported usage", {
        createdAt: new Date("2026-10-01T00:00:00.000Z"),
        isReportedToBillingProvider: false,
        totalCostInUSD: 0.25,
      });
      await addProject("unreported usage that costs nothing");
      await addUsage("unreported usage that costs nothing", {
        createdAt: new Date("2026-10-01T00:00:00.000Z"),
        isReportedToBillingProvider: false,
        totalCostInUSD: 0,
      });
      await addProject("unreported usage, deleted");
      await addUsage("unreported usage, deleted", {
        createdAt: new Date("2026-10-01T00:00:00.000Z"),
        isReportedToBillingProvider: false,
        totalCostInUSD: 0.25,
        deletedAt: new Date("2026-10-02T00:00:00.000Z"),
      });

      // No billing start kept yet.
      await addProject("no start, a paid plan", {
        meteredBillingStartsAt: null,
        paymentProviderPlanId: PAID_PLAN,
      });
      await addProject("no start, a card", {
        meteredBillingStartsAt: null,
        paymentProviderHasPaymentMethod: true,
      });
      await addProject("no start, a card not read yet", {
        meteredBillingStartsAt: null,
        paymentProviderHasPaymentMethod: null,
      });
      await addProject("no start, no card", {
        meteredBillingStartsAt: null,
      });
      await addProject("no start, no customer", {
        meteredBillingStartsAt: null,
        paymentProviderPlanId: PAID_PLAN,
        paymentProviderCustomerId: null,
      });
      await addProject("a start, a card", {
        paymentProviderHasPaymentMethod: true,
      });

      await addProject("nothing at all");

      /*
       * Usage of 2,000 other projects, staged every day for 30 days (60,000
       * rows, 14,000 of them in the window), and the tables' statistics: so
       * the planner weighs the reads as it would on a real install, where
       * reading every row staged in the window costs more than looking up
       * each asked project's own.
       */
      await database.query(
        `INSERT INTO "TelemetryUsageBilling" ("version", "createdAt", "projectId", "day", "productType", "dataIngestedInGB", "totalCostInUSD", "isReportedToBillingProvider", "primaryEntityId") SELECT 1, staged.day, md5('background-' || p)::uuid, to_char(staged.day AT TIME ZONE 'UTC', 'YYYY-MM-DD'), 'Logs', 1, 1.5, true, md5('background-entity-' || p)::uuid FROM generate_series(1, 2000) AS p, generate_series($1::timestamptz, $2::timestamptz, interval '1 day') AS staged(day)`,
        [
          new Date("2026-11-03T00:00:00.000Z"),
          new Date("2026-12-02T00:00:00.000Z"),
        ],
      );

      for (const table of ["Project", "Monitor", "TelemetryUsageBilling"]) {
        await database.query(`ANALYZE "${schema}"."${table}"`);
      }
    });

    afterAll(async () => {
      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(() => {
      for (const key of Object.keys(process.env)) {
        if (key.startsWith("SUBSCRIPTION_PLAN_")) {
          keptEnv[key] = process.env[key];
          delete process.env[key];
        }
      }

      Object.assign(process.env, PLAN_ENV);
    });

    afterEach(() => {
      for (const key of Object.keys(PLAN_ENV)) {
        delete process.env[key];
      }

      for (const [key, value] of Object.entries(keptEnv)) {
        if (value !== undefined) {
          process.env[key] = value;
        }

        delete keptEnv[key];
      }
    });

    test("finds the projects with telemetry staged in the window, both ends included, and no others", async () => {
      expect(
        await select([
          "staged",
          "staged on the window's first day",
          "staged before the window",
          "staged after the window",
          "staged in the window, deleted",
        ]),
      ).toEqual(["staged", "staged on the window's first day"].sort());
    });

    test("finds the projects with active monitors, or a count the project or the payment provider still holds", async () => {
      expect(
        await select([
          "a website monitor",
          "manual monitors only",
          "a deleted monitor",
          "a count left on the project",
          "a count the payment provider holds",
          "0 told to the payment provider",
        ]),
      ).toEqual(
        [
          "a website monitor",
          "a count left on the project",
          "a count the payment provider holds",
        ].sort(),
      );
    });

    test("counts the monitors of a project that may be billed for them, and passes over a Free project known to have no card (#12607)", async () => {
      expect(
        await select([
          "Free, no card",
          "Free, no card, a count left",
          "Free, no customer",
          "Free, a reseller but no reseller plan",
          "Free, a card",
          "Free, a card not read yet",
          "Free, no card, read 8 days ago",
          "Free, no card, when it was read not kept",
          "a paid plan, no card",
          "Free, a reseller agreement",
          "a marketplace purchase",
          "Free, no card, a count the payment provider holds",
        ]),
      ).toEqual(
        [
          "Free, a card",
          "Free, a card not read yet",
          "Free, no card, read 8 days ago",
          "Free, no card, when it was read not kept",
          "a paid plan, no card",
          "Free, a reseller agreement",
          "a marketplace purchase",
          "Free, no card, a count the payment provider holds",
        ].sort(),
      );
    });

    test("finds the projects with usage never reported that costs something", async () => {
      expect(
        await select([
          "unreported usage",
          "unreported usage that costs nothing",
          "unreported usage, deleted",
        ]),
      ).toEqual(["unreported usage"]);
    });

    test("finds the projects with no billing start kept that may pay as it goes", async () => {
      expect(
        await select([
          "no start, a paid plan",
          "no start, a card",
          "no start, a card not read yet",
          "no start, no card",
          "no start, no customer",
          "a start, a card",
        ]),
      ).toEqual(
        [
          "no start, a paid plan",
          "no start, a card",
          "no start, a card not read yet",
        ].sort(),
      );
    });

    test("passes over a project with nothing, and answers only for the projects asked about", async () => {
      expect(await select(["nothing at all"])).toEqual([]);
      expect(await select(["nothing at all", "a website monitor"])).toEqual([
        "a website monitor",
      ]);
    });

    test("the migration built the usage table's two indexes its reads need", async () => {
      const indexes: Array<{ indexdef: string }> = await database.query(
        `SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND tablename = 'TelemetryUsageBilling'`,
      );
      const definitions: Array<string> = indexes.map(
        (index: { indexdef: string }): string => {
          return index.indexdef;
        },
      );

      expect(definitions).toContainEqual(
        expect.stringContaining('("projectId", "createdAt")'),
      );
      // The catalog prints "= false" back; a plan's filter shows it as NOT.
      expect(definitions).toContainEqual(
        expect.stringMatching(
          /\("projectId"\) WHERE \(\((NOT "isReportedToBillingProvider"|"isReportedToBillingProvider" = false)\) AND \("totalCostInUSD" > \(?0\)?(::numeric)?\) AND \("deletedAt" IS NULL\)\)/,
        ),
      );
    });

    test("Postgres reads the usage through those indexes, never the whole table", async () => {
      const plan: PlanNode = await database.transaction(
        async (transaction: DataSource["manager"]): Promise<PlanNode> => {
          // Few rows here: make a scan of the whole table the last resort.
          await transaction.query("SET LOCAL enable_seqscan = off");

          const rows: Array<{ "QUERY PLAN": unknown }> =
            await transaction.query(
              `EXPLAIN (FORMAT JSON) ${MeteredReportVisits.SOMETHING_TO_REPORT_STATEMENT}`,
              [
                Array.from(projects.values()),
                WINDOW.startDate,
                WINDOW.endDate,
                MonitorType.Manual,
                [PAID_PLAN],
                MeteredReportVisits.getNoPaymentMethodRecheckBefore(),
              ],
            );

          return (rows[0]!["QUERY PLAN"] as Array<{ Plan: PlanNode }>)[0]!.Plan;
        },
      );
      const nodes: Array<PlanNode> = nodesOf(plan);

      const usageIndexes: Array<{ indexname: string; indexdef: string }> =
        await database.query(
          `SELECT indexname, indexdef FROM pg_indexes WHERE schemaname = $1 AND tablename = 'TelemetryUsageBilling'`,
          [schema],
        );
      const indexNamed: (definition: string) => string = (
        definition: string,
      ): string => {
        const index: { indexname: string } | undefined = usageIndexes.find(
          (candidate: { indexdef: string }): boolean => {
            return candidate.indexdef.includes(definition);
          },
        );

        expect(index).toBeDefined();

        return index!.indexname;
      };

      // An index scan names its index; a bitmap's heap scan does not.
      const indexesRead: Array<string> = nodes
        .map((node: PlanNode): string | undefined => {
          return node["Index Name"];
        })
        .filter((name: string | undefined): name is string => {
          return Boolean(name);
        });

      expect(indexesRead).toEqual(
        expect.arrayContaining([
          indexNamed('("projectId", "createdAt")'),
          indexNamed('("projectId") WHERE'),
        ]),
      );
      // A parallel scan of the whole table is a "Seq Scan" node too.
      expect(
        nodes.filter((node: PlanNode): boolean => {
          return (
            node["Node Type"] === "Seq Scan" &&
            node["Relation Name"] === "TelemetryUsageBilling"
          );
        }),
      ).toEqual([]);
    });
  },
);
