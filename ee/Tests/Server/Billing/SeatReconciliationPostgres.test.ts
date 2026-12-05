import SeatReconciliation, {
  DRIFTED_SEATS_STATEMENT,
  FIRST_PAGE_AFTER,
  SeatReconciliationResult,
} from "../../../Server/Billing/SeatReconciliation";
import TeamMemberService, {
  PEOPLE_IN_PROJECT_STATEMENT,
} from "Common/Server/Services/TeamMemberService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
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
 * THE PROJECTS WHOSE SEATS HAVE DRIFTED, FOUND ON A REAL, MIGRATED
 * POSTGRES (#12371).
 *
 * SeatReconciliation.DRIFTED_SEATS_STATEMENT is how the fifteen-minute seat
 * reconciliation finds, in one statement, the subscribed projects whose
 * acknowledged seats are not the people they have. This suite runs it
 * against the migrated tables and shows:
 *
 *   - which projects it finds: seats below or above the people, unknown
 *     (null) seats, seats left on a project whose people all went;
 *   - which it leaves: seats that match, with a pending invitation, a
 *     person in two teams and removed memberships counted as the seat sync
 *     counts them; a deleted project, one with no subscription, one on a
 *     plan the installation does not know;
 *   - it agrees with the seat sync's own count (PEOPLE_IN_PROJECT_STATEMENT)
 *     on every project;
 *   - it pages in id order, and a run with 20,000 projects in step is one
 *     statement that syncs nothing, reading each project's memberships
 *     through the TeamMember projectId index.
 *
 * Opt in with RUN_POSTGRES_SEAT_RECONCILIATION_TESTS=true against a
 * database the registered migrations have been applied to:
 *
 *   RUN_POSTGRES_SEAT_RECONCILIATION_TESTS=true \
 *   SEAT_RECONCILIATION_TEST_DATABASE_HOST=127.0.0.1 \
 *   SEAT_RECONCILIATION_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... npx jest Tests/Server/Billing/SeatReconciliationPostgres.test.ts
 *
 * CI runs it in .github/workflows/postgres-schema-drift.yaml, right after
 * that job has applied every registered migration to an empty database. The
 * tables are structure-only clones (LIKE ... INCLUDING ALL) in a uniquely
 * named schema, first on the search_path, that is dropped afterwards; every
 * row is synthetic.
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_SEAT_RECONCILIATION_TESTS"] === "true"
    ? describe
    : describe.skip;

const SCHEMA_NAME_DASHES: RegExp = /-/g;

const FREE_PLAN: string = "price_free_month";
const GROWTH_PLAN: string = "price_growth_year";

const PLAN_ENV: Record<string, string> = {
  SUBSCRIPTION_PLAN_1: `Free,${FREE_PLAN},price_free_year,0,0,1,0`,
  SUBSCRIPTION_PLAN_2: `Growth,price_growth_month,${GROWTH_PLAN},22,240,2,14`,
};

// A node of an EXPLAIN (FORMAT JSON) plan: what it reads, and its children.
interface PlanNode {
  "Node Type"?: string;
  "Relation Name"?: string;
  "Index Name"?: string;
  Plans?: Array<PlanNode>;
}

const nodesOf: (node: PlanNode) => Array<PlanNode> = (
  node: PlanNode,
): Array<PlanNode> => {
  return [node, ...(node.Plans || []).flatMap(nodesOf)];
};

interface ProjectSetup {
  seats: number | null;
  subscriptionId?: string | null;
  planId?: string;
  deletedAt?: Date | null;
}

interface Membership {
  userId: string;
  teamId?: string;
  accepted?: boolean;
  deleted?: boolean;
}

describePostgres(
  "the projects whose seats have drifted, against a migrated Postgres",
  () => {
    const schema: string = `seat_reconciliation_${ObjectID.generate()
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

    const nameOf: (id: string) => string = (id: string): string => {
      for (const [name, projectId] of projects) {
        if (projectId === id) {
          return name;
        }
      }

      return id;
    };

    const addProject: (
      name: string,
      setup: ProjectSetup,
      memberships?: Array<Membership>,
    ) => Promise<void> = async (
      name: string,
      setup: ProjectSetup,
      memberships: Array<Membership> = [],
    ): Promise<void> => {
      const id: string = ObjectID.generate().toString();
      projects.set(name, id);

      await database.query(
        'INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderSubscriptionId", "paymentProviderPlanId", "paymentProviderSubscriptionSeats", "deletedAt") VALUES ($1, 1, $2, $3, $4, $5, $6, $7)',
        [
          id,
          name,
          `${name}-${id}`,
          setup.subscriptionId === undefined
            ? `sub_${id}`
            : setup.subscriptionId,
          setup.planId || GROWTH_PLAN,
          setup.seats,
          setup.deletedAt || null,
        ],
      );

      for (const membership of memberships) {
        await database.query(
          'INSERT INTO "TeamMember" ("_id", "version", "projectId", "userId", "teamId", "hasAcceptedInvitation", "deletedAt") VALUES ($1, 1, $2, $3, $4, $5, $6)',
          [
            ObjectID.generate().toString(),
            id,
            membership.userId,
            membership.teamId || null,
            membership.accepted ?? true,
            membership.deleted ? new Date() : null,
          ],
        );
      }
    };

    const person: () => string = (): string => {
      return ObjectID.generate().toString();
    };

    const drifted: (data?: {
      after?: string;
      limit?: number;
    }) => Promise<Array<string>> = async (data?: {
      after?: string;
      limit?: number;
    }): Promise<Array<string>> => {
      return await SeatReconciliation.readDriftedProjectIds({
        planIds: SeatReconciliation.getPlanIds(),
        after: data?.after || FIRST_PAGE_AFTER,
        limit: data?.limit || 1000,
        runner: database.manager,
      });
    };

    beforeAll(async () => {
      // Only the plans named here: none the environment (config.env) names.
      for (const key of Object.keys(process.env)) {
        if (key.startsWith("SUBSCRIPTION_PLAN_")) {
          keptEnv[key] = process.env[key];
          delete process.env[key];
        }
      }

      for (const [key, value] of Object.entries(PLAN_ENV)) {
        if (!(key in keptEnv)) {
          keptEnv[key] = undefined;
        }
        process.env[key] = value;
      }

      database = new DataSource({
        type: "postgres",
        host:
          process.env["SEAT_RECONCILIATION_TEST_DATABASE_HOST"] || "localhost",
        port: Number(
          process.env["SEAT_RECONCILIATION_TEST_DATABASE_PORT"] || "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["SEAT_RECONCILIATION_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        synchronize: false,
        extra: { options: `-c search_path=${schema},public` },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);

      for (const table of ["Project", "TeamMember"]) {
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL)`,
        );
      }

      const alice: string = person();
      const bob: string = person();
      const carol: string = person();

      // In step: three people - one invited, one in two teams.
      await addProject("in step", { seats: 3 }, [
        { userId: alice, teamId: person() },
        { userId: alice, teamId: person() },
        { userId: bob, accepted: false },
        { userId: carol },
      ]);
      // In step, removed memberships not counted.
      await addProject("in step past removals", { seats: 1 }, [
        { userId: alice },
        { userId: bob, deleted: true },
        { userId: carol, deleted: true },
      ]);
      await addProject("empty and in step", { seats: 0 });

      // Drifted.
      await addProject("grew", { seats: 2 }, [
        { userId: alice },
        { userId: bob },
        { userId: carol, accepted: false },
      ]);
      await addProject("shrank", { seats: 5 }, [
        { userId: alice },
        { userId: bob },
      ]);
      await addProject("unknown seats", { seats: null }, [{ userId: alice }]);
      await addProject("unknown seats and empty", { seats: null });
      await addProject("emptied", { seats: 2 }, [
        { userId: alice, deleted: true },
      ]);
      await addProject("on Free and drifted", { seats: 0, planId: FREE_PLAN }, [
        { userId: alice },
      ]);

      // Not the seat sync's to sync.
      await addProject(
        "deleted",
        { seats: 9, deletedAt: new Date("2026-11-01T00:00:00.000Z") },
        [{ userId: alice }],
      );
      await addProject(
        "no subscription",
        { seats: null, subscriptionId: null },
        [{ userId: alice }],
      );
      await addProject(
        "on a plan this installation does not know",
        { seats: null, planId: "price_negotiated_deal" },
        [{ userId: alice }],
      );
    });

    afterAll(async () => {
      for (const [key, value] of Object.entries(keptEnv)) {
        if (value === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = value;
        }
      }

      if (database?.isInitialized) {
        await database.query(`DROP SCHEMA IF EXISTS "${schema}" CASCADE`);
        await database.destroy();
      }
    });

    beforeEach(() => {
      jest.spyOn(logger, "info").mockImplementation(() => {});
    });

    afterEach(() => {
      jest.restoreAllMocks();
    });

    test("finds the projects whose seats are not their people, null seats included, in id order", async () => {
      const found: Array<string> = await drifted();

      expect(found.map(nameOf).sort()).toEqual(
        [
          "emptied",
          "grew",
          "on Free and drifted",
          "shrank",
          "unknown seats",
          "unknown seats and empty",
        ].sort(),
      );
      expect(found).toEqual([...found].sort());
    });

    test("agrees with the seat sync's own count on every project it may sync", async () => {
      const found: Set<string> = new Set(await drifted());

      for (const name of [
        "in step",
        "in step past removals",
        "empty and in step",
        "grew",
        "shrank",
        "unknown seats",
        "unknown seats and empty",
        "emptied",
        "on Free and drifted",
      ]) {
        const people: number = Number(
          (
            await database.query(PEOPLE_IN_PROJECT_STATEMENT, [project(name)])
          )[0].count,
        );
        const seats: number | null = (
          await database.query(
            'SELECT "paymentProviderSubscriptionSeats" AS "seats" FROM "Project" WHERE "_id" = $1',
            [project(name)],
          )
        )[0].seats;

        expect({ name, drifted: found.has(project(name)) }).toEqual({
          name,
          drifted: seats !== people,
        });
      }
    });

    test("pages in id order: each page starts after the last id of the one before", async () => {
      const all: Array<string> = await drifted();
      const first: Array<string> = await drifted({ limit: 2 });
      const second: Array<string> = await drifted({
        after: first[1]!,
        limit: 2,
      });
      const third: Array<string> = await drifted({
        after: second[1]!,
        limit: 10,
      });

      expect([...first, ...second, ...third]).toEqual(all);
    });

    test("a run syncs the drifted projects only, each once", async () => {
      const sync: jest.SpyInstance = jest
        .spyOn(
          TeamMemberService,
          "updateSubscriptionSeatsByUniqueTeamMembersInProject",
        )
        .mockResolvedValue(undefined);

      const result: SeatReconciliationResult =
        await SeatReconciliation.reconcile({
          deadline: JobDeadline.none(),
          runner: database.manager,
        });

      expect(
        sync.mock.calls
          .map((call: Array<unknown>): string => {
            return nameOf((call[0] as ObjectID).toString());
          })
          .sort(),
      ).toEqual(
        [
          "emptied",
          "grew",
          "on Free and drifted",
          "shrank",
          "unknown seats",
          "unknown seats and empty",
        ].sort(),
      );
      expect(result).toMatchObject({ drifted: 6, synced: 6, failed: 0 });
    });

    describe("20,000 projects in step", () => {
      beforeAll(async () => {
        await database.query(
          `INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderSubscriptionId", "paymentProviderPlanId", "paymentProviderSubscriptionSeats")
             SELECT uuid_generate_v4(), 1, 'bulk ' || n, 'bulk-' || n, 'sub_bulk_' || n, $1, 3
               FROM generate_series(1, 20000) AS n`,
          [GROWTH_PLAN],
        );
        await database.query(
          `INSERT INTO "TeamMember" ("_id", "version", "projectId", "userId", "hasAcceptedInvitation")
             SELECT uuid_generate_v4(), 1, project."_id", uuid_generate_v4(), true
               FROM "Project" project, generate_series(1, 3)
              WHERE project."name" LIKE 'bulk %'`,
        );
        await database.query('ANALYZE "Project"');
        await database.query('ANALYZE "TeamMember"');
      });

      test("add nothing to what a run finds, and the run is one statement a page", async () => {
        const statements: Array<string> = [];
        const sync: jest.SpyInstance = jest
          .spyOn(
            TeamMemberService,
            "updateSubscriptionSeatsByUniqueTeamMembersInProject",
          )
          .mockResolvedValue(undefined);

        const result: SeatReconciliationResult =
          await SeatReconciliation.reconcile({
            deadline: JobDeadline.none(),
            runner: {
              query: async (
                statement: string,
                parameters: Array<unknown>,
              ): Promise<unknown> => {
                statements.push(statement);
                return await database.query(statement, parameters);
              },
            },
          });

        expect(statements).toEqual([DRIFTED_SEATS_STATEMENT]);
        expect(result).toMatchObject({ pagesRead: 1, drifted: 6 });
        expect(sync).toHaveBeenCalledTimes(6);
      });

      test("each project's people are read through the TeamMember projectId index, not a scan of the table per project", async () => {
        const plan: Array<{ "QUERY PLAN": Array<{ Plan: PlanNode }> }> =
          await database.query(
            `EXPLAIN (FORMAT JSON) ${DRIFTED_SEATS_STATEMENT}`,
            [
              SeatReconciliation.getPlanIds(),
              FIRST_PAGE_AFTER,
              SeatReconciliation.PAGE_SIZE,
            ],
          );
        const nodes: Array<PlanNode> = nodesOf(plan[0]!["QUERY PLAN"][0]!.Plan);
        const memberReads: Array<PlanNode> = nodes.filter(
          (node: PlanNode): boolean => {
            return node["Relation Name"] === "TeamMember";
          },
        );

        expect(memberReads.length).toBeGreaterThan(0);

        for (const node of memberReads) {
          expect(node["Node Type"]).not.toBe("Seq Scan");
        }
      });
    });
  },
);
