import { mockRouter } from "./Helpers";
import PostgresListRouteHarness, {
  ListedPage,
  valuesOf,
} from "./PostgresListRouteHarness";
import IncidentAPI from "../../../Server/API/IncidentAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import ProjectService from "../../../Server/Services/ProjectService";
import Incident from "../../../Models/DatabaseModels/Incident";
import Includes from "../../../Types/BaseDatabase/Includes";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import Dictionary from "../../../Types/Dictionary";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import { getJestSpyOn } from "../../Spy";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ACTIVE INCIDENTS ACROSS EVERY PROJECT A PERSON BELONGS TO, THROUGH THE
 * REAL SERVER ON MIGRATED POSTGRES (#12604).
 *
 * The Dashboard's Active Incidents lists the incidents that are not
 * resolved yet from every project the person belongs to, read from
 * POST /incident/active/get-list and /incident/active/count with the
 * is-multi-tenant-query header. A project is a boundary: the list may hold
 * only what the person could read in that project on its own. Here one
 * person belongs to six projects, each of which says something different
 * about what they may read, and a seventh holds incidents of a company they
 * are not part of. Every read goes through the routes IncidentAPI
 * registers: the real user middleware reading the person's teams, roles,
 * labels and each project's sign-in rule and block from the tables, the
 * permission pipeline, the privacy filter and TypeORM.
 *
 * What is not resolved is each project's own: a state named Monitoring is
 * before Resolved in one project and after it in another, and an incident
 * in it is active in the first and not in the second.
 *
 * Opt in with RUN_POSTGRES_PICKER_SEARCH_TESTS=true against a database the
 * registered migrations have been applied to (see PostgresListRouteHarness):
 *
 *   RUN_POSTGRES_PICKER_SEARCH_TESTS=true \
 *   PICKER_SEARCH_TEST_DATABASE_HOST=127.0.0.1 \
 *   PICKER_SEARCH_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... node node_modules/.bin/jest --runInBand \
 *     Tests/Server/API/ActiveIncidentsAcrossProjectsPostgres.test.ts --forceExit
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_PICKER_SEARCH_TESTS"] === "true"
    ? describe
    : describe.skip;

jest.mock("../../../Server/EnvironmentConfig", () => {
  return {
    ...(jest.requireActual("../../../Server/EnvironmentConfig") as Record<
      string,
      unknown
    >),
    IsBillingEnabled: false,
  };
});

jest.mock("../../../Server/Utils/Express", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/Utils/Express",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      ...((actual["default"] as Record<string, unknown>) || {}),
      getRouter: () => {
        return mockRouter;
      },
    },
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEntityResponse: jest.fn(),
      sendEntityArrayResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
      sendEmptySuccessResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
      setNoCacheHeaders: jest.fn(),
    },
  };
});

// The data source is the harness's; the app's own needs no migrations.
jest.mock("../../../Server/Infrastructure/Postgres/DataSourceOptions", () => {
  return {};
});

// The routes the Dashboard's Active Incidents reads, and the stock ones.
const ACTIVE: string = "/incident/active";
const STOCK: string = "/incident";

// What the Dashboard's Not acknowledged view asks for.
const NOT_ACKNOWLEDGED: Dictionary<unknown> = {
  currentIncidentState: { isCreatedState: true },
};

// What the Dashboard's list reads of each incident, besides its columns.
const SELECT: Dictionary<unknown> = {
  _id: true,
  title: true,
  projectId: true,
  currentIncidentStateId: true,
  isPrivate: true,
  project: { _id: true, name: true },
  currentIncidentState: { _id: true, name: true },
};

interface StateRow {
  name: string;
  order: number;
  isCreatedState?: boolean;
  isAcknowledgedState?: boolean;
  isResolvedState?: boolean;
}

describePostgres(
  "Active Incidents across projects, through the real server on Postgres (#12604)",
  () => {
    const harness: PostgresListRouteHarness = new PostgresListRouteHarness({
      schemaPrefix: "active_incidents_across_projects",
      tables: [
        "Incident",
        "IncidentState",
        "IncidentLabel",
        "IncidentOwnerUser",
        "IncidentOwnerTeam",
      ],
    });

    // The routes, as the app registers them.
    new IncidentAPI();

    // The person reading, and someone else in Payments.
    const person: ObjectID = ObjectID.generate();
    const colleague: ObjectID = ObjectID.generate();

    // Payments and Storefront: the person may read incidents in both.
    const payments: ObjectID = ObjectID.generate();
    const storefront: ObjectID = ObjectID.generate();
    // Billing: their only role there is about monitors.
    const billing: ObjectID = ObjectID.generate();
    // Warehouse: requires single sign-on, which they have not signed in with.
    const warehouse: ObjectID = ObjectID.generate();
    // Mobile: blocked by a master admin.
    const mobile: ObjectID = ObjectID.generate();
    // Data: their role reaches only what is labelled Production.
    const data: ObjectID = ObjectID.generate();
    // Another company's project, which they are not a member of.
    const elsewhere: ObjectID = ObjectID.generate();

    const paymentsTeam: ObjectID = ObjectID.generate();
    const productionLabel: ObjectID = ObjectID.generate();

    // Each project's states, by name: id.
    const states: Dictionary<Dictionary<ObjectID>> = {};
    // Each incident, by title: id.
    const incidents: Dictionary<ObjectID> = {};

    const stateOf: (projectId: ObjectID, name: string) => ObjectID = (
      projectId: ObjectID,
      name: string,
    ): ObjectID => {
      return states[projectId.toString()]![name]!;
    };

    const insertStates: (
      projectId: ObjectID,
      rows: Array<StateRow>,
    ) => Promise<void> = async (
      projectId: ObjectID,
      rows: Array<StateRow>,
    ): Promise<void> => {
      states[projectId.toString()] = {};

      for (const row of rows) {
        const id: ObjectID = ObjectID.generate();

        states[projectId.toString()]![row.name] = id;

        await harness.insert("IncidentState", {
          _id: id,
          projectId: projectId,
          name: row.name,
          slug: id.toString(),
          color: "#000000",
          order: row.order,
          isCreatedState: Boolean(row.isCreatedState),
          isAcknowledgedState: Boolean(row.isAcknowledgedState),
          isResolvedState: Boolean(row.isResolvedState),
          version: 1,
        });
      }
    };

    // Identified, Acknowledged, Monitoring, Resolved, Postmortem.
    const MONITORING_BEFORE_RESOLVED: Array<StateRow> = [
      { name: "Identified", order: 1, isCreatedState: true },
      { name: "Acknowledged", order: 2, isAcknowledgedState: true },
      { name: "Monitoring", order: 3 },
      { name: "Resolved", order: 4, isResolvedState: true },
      { name: "Postmortem", order: 5 },
    ];

    // Identified, Acknowledged, Resolved, Monitoring: Monitoring is resolved.
    const MONITORING_AFTER_RESOLVED: Array<StateRow> = [
      { name: "Identified", order: 1, isCreatedState: true },
      { name: "Acknowledged", order: 2, isAcknowledgedState: true },
      { name: "Resolved", order: 3, isResolvedState: true },
      { name: "Monitoring", order: 4 },
    ];

    const insertIncident: (data: {
      projectId: ObjectID;
      title: string;
      state: string;
      isPrivate?: boolean | undefined;
      labelId?: ObjectID | undefined;
      ownerUserId?: ObjectID | undefined;
      ownerTeamId?: ObjectID | undefined;
    }) => Promise<void> = async (data: {
      projectId: ObjectID;
      title: string;
      state: string;
      isPrivate?: boolean | undefined;
      labelId?: ObjectID | undefined;
      ownerUserId?: ObjectID | undefined;
      ownerTeamId?: ObjectID | undefined;
    }): Promise<void> => {
      const id: ObjectID = ObjectID.generate();

      incidents[data.title] = id;

      await harness.insert("Incident", {
        _id: id,
        projectId: data.projectId,
        title: data.title,
        slug: id.toString(),
        currentIncidentStateId: stateOf(data.projectId, data.state),
        // The severity table is not read here.
        incidentSeverityId: ObjectID.generate(),
        isPrivate: Boolean(data.isPrivate),
        declaredAt: new Date(),
        version: 1,
      });

      if (data.labelId) {
        await harness.insert("IncidentLabel", {
          incidentId: id,
          labelId: data.labelId,
        });
      }

      if (data.ownerUserId) {
        await harness.insert("IncidentOwnerUser", {
          _id: ObjectID.generate(),
          projectId: data.projectId,
          incidentId: id,
          userId: data.ownerUserId,
          version: 1,
        });
      }

      if (data.ownerTeamId) {
        await harness.insert("IncidentOwnerTeam", {
          _id: ObjectID.generate(),
          projectId: data.projectId,
          incidentId: id,
          teamId: data.ownerTeamId,
          version: 1,
        });
      }
    };

    // The person's list, across every project they belong to.
    const listOf: (
      path: string,
      query?: Dictionary<unknown>,
    ) => Promise<ListedPage> = async (
      path: string,
      query?: Dictionary<unknown>,
    ): Promise<ListedPage> => {
      return await harness.listAcrossProjects({
        path: path,
        query: query || {},
        select: SELECT,
        sort: { title: SortOrder.Ascending },
        limit: 50,
        userId: person,
      });
    };

    const titlesOf: (page: ListedPage) => Array<string> = (
      page: ListedPage,
    ): Array<string> => {
      return valuesOf(page, "title").sort();
    };

    const activeTitles: (
      query?: Dictionary<unknown>,
    ) => Promise<Array<string>> = async (
      query?: Dictionary<unknown>,
    ): Promise<Array<string>> => {
      return titlesOf(await listOf(ACTIVE, query));
    };

    const activeCount: (
      query?: Dictionary<unknown>,
    ) => Promise<number> = async (
      query?: Dictionary<unknown>,
    ): Promise<number> => {
      return await harness.count({
        path: ACTIVE,
        query: query || {},
        userId: person,
      });
    };

    // What the person reads across projects, Not acknowledged or not.
    const EVERY_ACTIVE: Array<string> = [
      "Payments: card payments slow",
      "Payments: checkout down",
      "Payments: fraud checks paused",
      "Payments: private, the person's own",
      "Payments: private, the person's team's",
      "Data: labelled Production",
      "Storefront: search down",
    ].sort();

    const NOT_ACKNOWLEDGED_ACTIVE: Array<string> = [
      "Payments: checkout down",
      "Payments: private, the person's own",
      "Payments: private, the person's team's",
      "Data: labelled Production",
      "Storefront: search down",
    ].sort();

    beforeAll(async () => {
      await harness.setUp();

      // The projects' own sign-in rules are read from the table.
      jest.mocked(ProjectService.getRequireSsoForLogin).mockRestore();
      ProjectService.forgetSignInRules();

      for (const [projectId, name] of [
        [payments, "Payments"],
        [storefront, "Storefront"],
        [billing, "Billing"],
        [warehouse, "Warehouse"],
        [mobile, "Mobile"],
        [data, "Data"],
        [elsewhere, "Another company"],
      ] as Array<[ObjectID, string]>) {
        await harness.insertProject(projectId, name);
      }

      await harness.query(
        `UPDATE "${harness.schema}"."Project" SET "requireSsoForLogin" = true WHERE "_id" = $1`,
        [warehouse.toString()],
      );
      await harness.query(
        `UPDATE "${harness.schema}"."Project" SET "isBlocked" = true WHERE "_id" = $1`,
        [mobile.toString()],
      );

      // The person's roles: one project at a time.
      await harness.insertMember({
        userId: person,
        projectId: payments,
        teamId: paymentsTeam,
        permission: Permission.ProjectMember,
      });

      for (const projectId of [storefront, warehouse, mobile]) {
        await harness.insertTeamPermission({
          userId: person,
          projectId: projectId,
          teamId: ObjectID.generate(),
          permission: Permission.ProjectMember,
        });
      }

      await harness.insertTeamPermission({
        userId: person,
        projectId: billing,
        teamId: ObjectID.generate(),
        permission: Permission.MonitorViewer,
      });

      await harness.insertLabel({
        id: productionLabel,
        projectId: data,
        name: "Production",
      });

      await harness.insertTeamPermission({
        userId: person,
        projectId: data,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectMember,
        labelIds: [productionLabel],
      });

      // Someone else in Payments, who owns a private incident there.
      await harness.insertMember({
        userId: colleague,
        projectId: payments,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectMember,
      });

      await insertStates(payments, MONITORING_BEFORE_RESOLVED);
      await insertStates(storefront, MONITORING_AFTER_RESOLVED);

      for (const projectId of [billing, warehouse, mobile, data, elsewhere]) {
        await insertStates(projectId, MONITORING_BEFORE_RESOLVED);
      }

      // Payments: by its own states, Monitoring is before Resolved.
      await insertIncident({
        projectId: payments,
        title: "Payments: checkout down",
        state: "Identified",
      });
      await insertIncident({
        projectId: payments,
        title: "Payments: card payments slow",
        state: "Acknowledged",
      });
      await insertIncident({
        projectId: payments,
        title: "Payments: fraud checks paused",
        state: "Monitoring",
      });
      await insertIncident({
        projectId: payments,
        title: "Payments: refunds failing, resolved",
        state: "Resolved",
      });
      await insertIncident({
        projectId: payments,
        title: "Payments: old outage, in its postmortem",
        state: "Postmortem",
      });
      await insertIncident({
        projectId: payments,
        title: "Payments: private, the colleague's",
        state: "Identified",
        isPrivate: true,
        ownerUserId: colleague,
      });
      await insertIncident({
        projectId: payments,
        title: "Payments: private, the person's own",
        state: "Identified",
        isPrivate: true,
        ownerUserId: person,
      });
      await insertIncident({
        projectId: payments,
        title: "Payments: private, the person's team's",
        state: "Identified",
        isPrivate: true,
        ownerTeamId: paymentsTeam,
      });

      // Storefront: by its own states, Monitoring is after Resolved.
      await insertIncident({
        projectId: storefront,
        title: "Storefront: search down",
        state: "Identified",
      });
      await insertIncident({
        projectId: storefront,
        title: "Storefront: search slow, monitoring after resolved",
        state: "Monitoring",
      });
      await insertIncident({
        projectId: storefront,
        title: "Storefront: images missing, resolved",
        state: "Resolved",
      });

      await insertIncident({
        projectId: billing,
        title: "Billing: invoices late",
        state: "Identified",
      });
      await insertIncident({
        projectId: warehouse,
        title: "Warehouse: scanners offline",
        state: "Identified",
      });
      await insertIncident({
        projectId: mobile,
        title: "Mobile: app crashing",
        state: "Identified",
      });
      await insertIncident({
        projectId: data,
        title: "Data: labelled Production",
        state: "Identified",
        labelId: productionLabel,
      });
      await insertIncident({
        projectId: data,
        title: "Data: unlabelled",
        state: "Identified",
      });
      await insertIncident({
        projectId: elsewhere,
        title: "Another company: their outage",
        state: "Identified",
      });
    }, 600000);

    afterEach(() => {
      jest.mocked(UserMiddleware.isSsoSatisfiedForProject).mockRestore?.();
    });

    afterAll(async () => {
      await harness.tearDown();
    });

    test("every incident not resolved yet, from each project where the person may read it, by that project's own states", async () => {
      expect(await activeTitles()).toEqual(EVERY_ACTIVE);
    });

    test("each is its own project's, named with it", async () => {
      const page: ListedPage = await listOf(ACTIVE);
      const projectNames: Dictionary<string> = {
        [payments.toString()]: "Payments",
        [storefront.toString()]: "Storefront",
        [data.toString()]: "Data",
      };

      expect(page.rows.length).toBe(EVERY_ACTIVE.length);

      for (const row of page.rows as Array<Incident>) {
        const projectId: string = row.projectId!.toString();

        expect({
          title: row.title,
          project: row.project?.name,
          stateIsItsProjects: Object.values(states[projectId]!).some(
            (id: ObjectID): boolean => {
              return id.toString() === row.currentIncidentStateId?.toString();
            },
          ),
        }).toEqual({
          title: row.title,
          project: projectNames[projectId],
          stateIsItsProjects: true,
        });
      }
    });

    test("the count is the list's, in both views", async () => {
      expect(await activeCount()).toBe(EVERY_ACTIVE.length);
      expect(await activeCount(NOT_ACKNOWLEDGED)).toBe(
        NOT_ACKNOWLEDGED_ACTIVE.length,
      );
    });

    test("Not acknowledged: the ones still in their project's created state", async () => {
      expect(await activeTitles(NOT_ACKNOWLEDGED)).toEqual(
        NOT_ACKNOWLEDGED_ACTIVE,
      );
    });

    test("a state named Monitoring is active where it is before Resolved, and resolved where it is after", async () => {
      const titles: Array<string> = await activeTitles();

      expect(titles).toContain("Payments: fraud checks paused");
      expect(titles).not.toContain(
        "Storefront: search slow, monitoring after resolved",
      );
    });

    test("resolved, and a state after Resolved, are left out", async () => {
      const titles: Array<string> = await activeTitles();

      expect(titles).not.toContain("Payments: refunds failing, resolved");
      expect(titles).not.toContain("Payments: old outage, in its postmortem");
      expect(titles).not.toContain("Storefront: images missing, resolved");
    });

    test("the stock list still reads resolved incidents: only the active routes are narrowed", async () => {
      const titles: Array<string> = titlesOf(await listOf(STOCK));

      expect(titles).toEqual(
        expect.arrayContaining([
          "Payments: refunds failing, resolved",
          "Payments: old outage, in its postmortem",
          "Storefront: images missing, resolved",
          ...EVERY_ACTIVE,
        ]),
      );
    });

    /*
     * Asked for by its id, a project the person may not read incidents in
     * is refused - the list and the count - as the stock list refuses it:
     * nothing of it is read, and the answer is the same whether the
     * project exists or not.
     */
    const expectRefused: (query: Dictionary<unknown>) => Promise<void> = async (
      query: Dictionary<unknown>,
    ): Promise<void> => {
      await expect(activeTitles(query)).rejects.toThrow(/permission to read/i);
      await expect(activeCount(query)).rejects.toThrow(/permission to read/i);
    };

    test("another company's project adds nothing: asked for by its id the read is refused, and its incident's id or its state's matches nothing", async () => {
      expect(await activeTitles()).not.toContain(
        "Another company: their outage",
      );
      await expectRefused({ projectId: elsewhere });
      await expectRefused({ projectId: ObjectID.generate() });
      expect(
        await activeTitles({ _id: incidents["Another company: their outage"] }),
      ).toEqual([]);
      expect(
        await activeCount({ _id: incidents["Another company: their outage"] }),
      ).toBe(0);
      expect(
        await activeTitles({
          currentIncidentStateId: stateOf(elsewhere, "Identified"),
        }),
      ).toEqual([]);
    });

    test("a project where the person's role cannot read incidents adds nothing, and asked for by its id the read is refused", async () => {
      expect(await activeTitles()).not.toContain("Billing: invoices late");
      await expectRefused({ projectId: billing });
      expect(
        await activeTitles({ _id: incidents["Billing: invoices late"] }),
      ).toEqual([]);
    });

    test("a project that requires single sign-on adds nothing until the person signs in with it", async () => {
      expect(await activeTitles()).not.toContain("Warehouse: scanners offline");
      await expectRefused({ projectId: warehouse });

      getJestSpyOn(
        UserMiddleware,
        "isSsoSatisfiedForProject",
      ).mockResolvedValue(true as never);

      expect(await activeTitles()).toEqual(
        [...EVERY_ACTIVE, "Warehouse: scanners offline"].sort(),
      );
      expect(await activeCount({ projectId: warehouse })).toBe(1);
    });

    test("a blocked project adds nothing, and asked for by its id the read is refused", async () => {
      expect(await activeTitles()).not.toContain("Mobile: app crashing");
      await expectRefused({ projectId: mobile });
      expect(
        await activeTitles({ _id: incidents["Mobile: app crashing"] }),
      ).toEqual([]);
    });

    test("a role kept to a label reads the incidents with that label alone", async () => {
      const titles: Array<string> = await activeTitles({ projectId: data });

      expect(titles).toEqual(["Data: labelled Production"]);
      expect(await activeCount({ projectId: data })).toBe(1);
    });

    test("a private incident is listed only to the person who owns it, or whose team does", async () => {
      const titles: Array<string> = await activeTitles({ isPrivate: true });

      expect(titles).toEqual([
        "Payments: private, the person's own",
        "Payments: private, the person's team's",
      ]);
      expect(await activeTitles()).not.toContain(
        "Payments: private, the colleague's",
      );
    });

    test("the states asked for keep their active ones, and a state of a project the person cannot read matches nothing", async () => {
      expect(
        await activeTitles({
          currentIncidentStateId: new Includes([
            stateOf(payments, "Identified"),
            stateOf(payments, "Resolved"),
          ]),
        }),
      ).toEqual([
        "Payments: checkout down",
        "Payments: private, the person's own",
        "Payments: private, the person's team's",
      ]);

      expect(
        await activeTitles({
          currentIncidentStateId: stateOf(billing, "Identified"),
        }),
      ).toEqual([]);
      expect(
        await activeTitles({
          currentIncidentStateId: stateOf(payments, "Resolved"),
        }),
      ).toEqual([]);
    });

    test("read in one project, the same rules: that project's active incidents alone", async () => {
      const page: ListedPage = await harness.list({
        path: ACTIVE,
        query: {},
        select: SELECT,
        sort: { title: SortOrder.Ascending },
        limit: 50,
        userId: person,
        projectId: payments,
      });

      expect(titlesOf(page)).toEqual([
        "Payments: card payments slow",
        "Payments: checkout down",
        "Payments: fraud checks paused",
        "Payments: private, the person's own",
        "Payments: private, the person's team's",
      ]);
      expect(
        await harness.count({
          path: ACTIVE,
          query: {},
          userId: person,
          projectId: payments,
        }),
      ).toBe(5);
    });

    test("in one project they cannot read incidents in, the read is refused", async () => {
      await expect(
        harness.list({
          path: ACTIVE,
          query: {},
          select: SELECT,
          limit: 50,
          userId: person,
          projectId: billing,
        }),
      ).rejects.toBeTruthy();
    });

    test("someone in Payments alone reads Payments' alone", async () => {
      const page: ListedPage = await harness.listAcrossProjects({
        path: ACTIVE,
        query: {},
        select: SELECT,
        sort: { title: SortOrder.Ascending },
        limit: 50,
        userId: colleague,
      });

      expect(titlesOf(page)).toEqual([
        "Payments: card payments slow",
        "Payments: checkout down",
        "Payments: fraud checks paused",
        "Payments: private, the colleague's",
      ]);
    });
  },
);
