import { mockRouter } from "./Helpers";
import PostgresListRouteHarness, {
  ListedPage,
} from "./PostgresListRouteHarness";
import IncidentAPI from "../../../Server/API/IncidentAPI";
import MonitorAPI from "../../../Server/API/MonitorAPI";
import PermissionScope from "../../../Types/Database/AccessControl/PermissionScope";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A GROUPED COUNT READS WHAT A LIST READS, THROUGH THE REAL SERVER ON
 * MIGRATED POSTGRES (#12436, #12442).
 *
 * POST /monitor/count-by-group answers how many monitors hold each value
 * of a few columns - the Monitors list's strip of tiles. How many records
 * a reader is told of in each group must be how many of them their list
 * holds, or the strip tells them of monitors the list keeps from them.
 * Here each reader's grouped count of a project's monitors, by status and
 * by whether monitoring is off, is held to the same reader's list of them,
 * read through the routes MonitorAPI registers: the real user middleware
 * reading the reader's teams and permission rows from the tables, the
 * permission pipeline and TypeORM. The readers:
 *
 *   - a member of the whole project;
 *   - a member limited to the monitors labelled Production;
 *   - a member of the whole project, blocked from those labelled Legacy;
 *   - a member scoped to the monitors they or their team own.
 *
 * A monitor deleted - kept, with its time of deletion - is in nobody's list
 * and in nobody's count, and another project's monitors are in neither for
 * a reader of one project. Monitors are counted across projects no more
 * than they are listed across them. Incidents are listed across every
 * project a person belongs to (Active Incidents), and counted by group so
 * too: each project as the person's grants there reach - the whole of one,
 * what is labelled Production in another - and a private incident for its
 * owners alone (IncidentService.narrowGroupedCountQuery).
 *
 * Opt in with RUN_POSTGRES_PICKER_SEARCH_TESTS=true against a database the
 * registered migrations have been applied to (see PostgresListRouteHarness):
 *
 *   RUN_POSTGRES_PICKER_SEARCH_TESTS=true \
 *   PICKER_SEARCH_TEST_DATABASE_HOST=127.0.0.1 \
 *   PICKER_SEARCH_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... node node_modules/.bin/jest --runInBand \
 *     Tests/Server/API/CountByGroupReadsWhatAListReadsPostgres.test.ts --forceExit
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

const PATH: string = "/monitor";

// The tiles' columns: the status, and whether monitoring is off.
const GROUP_BY: Array<string> = [
  "currentMonitorStatusId",
  "disableActiveMonitoring",
];

// How many records of each pair of values: "<status>|<monitoring off>".
type Groups = Dictionary<number>;

const keyOf: (status: unknown, isOff: unknown) => string = (
  status: unknown,
  isOff: unknown,
): string => {
  return `${String(status ?? "").toLowerCase()}|${String(isOff ?? "")}`;
};

const groupsOfList: (page: ListedPage) => Groups = (
  page: ListedPage,
): Groups => {
  const groups: Groups = {};

  for (const row of page.rows) {
    const values: Dictionary<unknown> = row as unknown as Dictionary<unknown>;
    const key: string = keyOf(
      values["currentMonitorStatusId"],
      values["disableActiveMonitoring"],
    );

    groups[key] = (groups[key] || 0) + 1;
  }

  return groups;
};

const groupsOfCount: (
  answer: Array<{ values: JSONObject; count: number }>,
) => Groups = (
  answer: Array<{ values: JSONObject; count: number }>,
): Groups => {
  const groups: Groups = {};

  for (const group of answer) {
    groups[
      keyOf(
        group.values["currentMonitorStatusId"],
        group.values["disableActiveMonitoring"],
      )
    ] = group.count;
  }

  return groups;
};

describePostgres(
  "a grouped count reads what a list reads, through the real server on Postgres (#12436)",
  () => {
    const harness: PostgresListRouteHarness = new PostgresListRouteHarness({
      schemaPrefix: "count_by_group_reads_what_a_list_reads",
      tables: [
        "Monitor",
        "MonitorLabel",
        "MonitorOwnerUser",
        "MonitorOwnerTeam",
        "Incident",
        "IncidentLabel",
        "IncidentOwnerUser",
        "IncidentOwnerTeam",
      ],
    });

    // The routes, as the app registers them.
    new MonitorAPI();
    new IncidentAPI();

    const project: ObjectID = ObjectID.generate();
    const otherProject: ObjectID = ObjectID.generate();
    // A project the readers are not members of.
    const strangersProject: ObjectID = ObjectID.generate();

    const operational: ObjectID = ObjectID.generate();
    const down: ObjectID = ObjectID.generate();

    const production: ObjectID = ObjectID.generate();
    const legacy: ObjectID = ObjectID.generate();
    const theirProduction: ObjectID = ObjectID.generate();

    // Incident states: the project's, and the other project's own.
    const identified: ObjectID = ObjectID.generate();
    const resolved: ObjectID = ObjectID.generate();
    const theirIdentified: ObjectID = ObjectID.generate();
    const theirResolved: ObjectID = ObjectID.generate();

    // The readers.
    const wholeProjectReader: ObjectID = ObjectID.generate();
    const productionReader: ObjectID = ObjectID.generate();
    const blockedReader: ObjectID = ObjectID.generate();
    const ownedReader: ObjectID = ObjectID.generate();
    const ownedReadersTeam: ObjectID = ObjectID.generate();
    const twoProjectReader: ObjectID = ObjectID.generate();

    const insertUser: (userId: ObjectID) => Promise<void> = async (
      userId: ObjectID,
    ): Promise<void> => {
      await harness.insert("User", {
        _id: userId,
        name: "Synthetic Reader",
        email: `${userId.toString()}@example.com`,
        slug: userId.toString(),
        version: 1,
      });
    };

    // A team of the project the reader is in, holding one permission row.
    const insertRole: (data: {
      userId: ObjectID;
      projectId: ObjectID;
      permission: Permission;
      scope?: PermissionScope | undefined;
      labelIds?: Array<ObjectID> | undefined;
      isBlockPermission?: boolean | undefined;
      teamId?: ObjectID | undefined;
    }) => Promise<void> = async (data: {
      userId: ObjectID;
      projectId: ObjectID;
      permission: Permission;
      scope?: PermissionScope | undefined;
      labelIds?: Array<ObjectID> | undefined;
      isBlockPermission?: boolean | undefined;
      teamId?: ObjectID | undefined;
    }): Promise<void> => {
      const teamId: ObjectID = data.teamId || ObjectID.generate();
      const teamPermissionId: ObjectID = ObjectID.generate();

      await harness.insert("Team", {
        _id: teamId,
        projectId: data.projectId,
        name: `Team ${teamId.toString()}`,
        slug: teamId.toString(),
        version: 1,
      });
      await harness.insert("TeamMember", {
        _id: ObjectID.generate(),
        projectId: data.projectId,
        teamId: teamId,
        userId: data.userId,
        hasAcceptedInvitation: true,
        version: 1,
      });
      await harness.insert("TeamPermission", {
        _id: teamPermissionId,
        projectId: data.projectId,
        teamId: teamId,
        permission: data.permission,
        isBlockPermission: Boolean(data.isBlockPermission),
        scope: data.scope || PermissionScope.All,
        version: 1,
      });

      for (const labelId of data.labelIds || []) {
        await harness.insert("TeamPermissionLabel", {
          teamPermissionId: teamPermissionId,
          labelId: labelId,
        });
      }
    };

    const insertMonitor: (data: {
      projectId: ObjectID;
      name: string;
      status: ObjectID;
      isMonitoringOff: boolean;
      labelIds?: Array<ObjectID> | undefined;
      ownerUserId?: ObjectID | undefined;
      ownerTeamId?: ObjectID | undefined;
      isDeleted?: boolean | undefined;
    }) => Promise<void> = async (data: {
      projectId: ObjectID;
      name: string;
      status: ObjectID;
      isMonitoringOff: boolean;
      labelIds?: Array<ObjectID> | undefined;
      ownerUserId?: ObjectID | undefined;
      ownerTeamId?: ObjectID | undefined;
      isDeleted?: boolean | undefined;
    }): Promise<void> => {
      const id: ObjectID = ObjectID.generate();

      await harness.insert("Monitor", {
        _id: id,
        projectId: data.projectId,
        name: data.name,
        slug: id.toString(),
        monitorType: MonitorType.Manual,
        currentMonitorStatusId: data.status,
        disableActiveMonitoring: data.isMonitoringOff,
        version: 1,
        ...(data.isDeleted ? { deletedAt: new Date() } : {}),
      });

      for (const labelId of data.labelIds || []) {
        await harness.insert("MonitorLabel", {
          monitorId: id,
          labelId: labelId,
        });
      }

      if (data.ownerUserId) {
        await harness.insert("MonitorOwnerUser", {
          _id: ObjectID.generate(),
          projectId: data.projectId,
          monitorId: id,
          userId: data.ownerUserId,
          version: 1,
        });
      }

      if (data.ownerTeamId) {
        await harness.insert("MonitorOwnerTeam", {
          _id: ObjectID.generate(),
          projectId: data.projectId,
          monitorId: id,
          teamId: data.ownerTeamId,
          version: 1,
        });
      }
    };

    const insertIncident: (data: {
      projectId: ObjectID;
      title: string;
      state: ObjectID;
      isPrivate?: boolean | undefined;
      labelId?: ObjectID | undefined;
      ownerUserId?: ObjectID | undefined;
      isDeleted?: boolean | undefined;
    }) => Promise<void> = async (data: {
      projectId: ObjectID;
      title: string;
      state: ObjectID;
      isPrivate?: boolean | undefined;
      labelId?: ObjectID | undefined;
      ownerUserId?: ObjectID | undefined;
      isDeleted?: boolean | undefined;
    }): Promise<void> => {
      const id: ObjectID = ObjectID.generate();

      await harness.insert("Incident", {
        _id: id,
        projectId: data.projectId,
        title: data.title,
        slug: id.toString(),
        currentIncidentStateId: data.state,
        // The severity table is not read here.
        incidentSeverityId: ObjectID.generate(),
        isPrivate: Boolean(data.isPrivate),
        declaredAt: new Date(),
        version: 1,
        ...(data.isDeleted ? { deletedAt: new Date() } : {}),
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
    };

    // A reader's list of the monitors, and their grouped count, in one project or across theirs.
    const readBoth: (data: {
      userId: ObjectID;
      projectId?: ObjectID | undefined;
    }) => Promise<{ listed: Groups; counted: Groups }> = async (data: {
      userId: ObjectID;
      projectId?: ObjectID | undefined;
    }): Promise<{ listed: Groups; counted: Groups }> => {
      const select: Dictionary<unknown> = {
        _id: true,
        currentMonitorStatusId: true,
        disableActiveMonitoring: true,
      };

      const page: ListedPage = data.projectId
        ? await harness.list({
            path: PATH,
            query: {},
            select: select,
            limit: 100,
            userId: data.userId,
            projectId: data.projectId,
          })
        : await harness.listAcrossProjects({
            path: PATH,
            query: {},
            select: select,
            limit: 100,
            userId: data.userId,
          });

      const counted: Array<{ values: JSONObject; count: number }> =
        await harness.countByGroup({
          path: PATH,
          query: {},
          groupBy: GROUP_BY,
          userId: data.userId,
          projectId: data.projectId,
        });

      return { listed: groupsOfList(page), counted: groupsOfCount(counted) };
    };

    beforeAll(async () => {
      await harness.setUp();

      await harness.insertProject(project, "Payments");
      await harness.insertProject(otherProject, "Storefront");
      await harness.insertProject(strangersProject, "Another company");

      await harness.insertLabel({
        id: production,
        projectId: project,
        name: "Production",
      });
      await harness.insertLabel({
        id: legacy,
        projectId: project,
        name: "Legacy",
      });
      await harness.insertLabel({
        id: theirProduction,
        projectId: otherProject,
        name: "Production",
      });

      for (const userId of [
        wholeProjectReader,
        productionReader,
        blockedReader,
        ownedReader,
        twoProjectReader,
      ]) {
        await insertUser(userId);
      }

      await insertRole({
        userId: wholeProjectReader,
        projectId: project,
        permission: Permission.ProjectMember,
      });

      await insertRole({
        userId: productionReader,
        projectId: project,
        permission: Permission.ProjectMember,
        scope: PermissionScope.Labels,
        labelIds: [production],
      });

      await insertRole({
        userId: blockedReader,
        projectId: project,
        permission: Permission.ProjectMember,
      });
      await insertRole({
        userId: blockedReader,
        projectId: project,
        permission: Permission.ProjectMember,
        labelIds: [legacy],
        isBlockPermission: true,
      });

      await insertRole({
        userId: ownedReader,
        projectId: project,
        permission: Permission.ProjectMember,
        scope: PermissionScope.Owned,
        teamId: ownedReadersTeam,
      });

      // A member of the whole of one project, and of what is labelled Production in another.
      await insertRole({
        userId: twoProjectReader,
        projectId: project,
        permission: Permission.ProjectMember,
      });
      await insertRole({
        userId: twoProjectReader,
        projectId: otherProject,
        permission: Permission.ProjectMember,
        scope: PermissionScope.Labels,
        labelIds: [theirProduction],
      });

      await insertMonitor({
        projectId: project,
        name: "Checkout API",
        status: operational,
        isMonitoringOff: false,
        labelIds: [production],
      });
      await insertMonitor({
        projectId: project,
        name: "Payments gateway",
        status: down,
        isMonitoringOff: false,
        labelIds: [production, legacy],
      });
      await insertMonitor({
        projectId: project,
        name: "Old billing site",
        status: down,
        isMonitoringOff: true,
        labelIds: [legacy],
      });
      await insertMonitor({
        projectId: project,
        name: "Refunds worker",
        status: operational,
        isMonitoringOff: false,
        ownerUserId: ownedReader,
      });
      await insertMonitor({
        projectId: project,
        name: "Ledger database",
        status: down,
        isMonitoringOff: false,
        ownerTeamId: ownedReadersTeam,
      });
      await insertMonitor({
        projectId: project,
        name: "Deleted checker",
        status: operational,
        isMonitoringOff: false,
        isDeleted: true,
      });
      await insertMonitor({
        projectId: project,
        name: "Status website",
        status: operational,
        isMonitoringOff: true,
      });

      await insertMonitor({
        projectId: otherProject,
        name: "Their storefront",
        status: operational,
        isMonitoringOff: false,
      });
      await insertMonitor({
        projectId: otherProject,
        name: "Their mail relay",
        status: down,
        isMonitoringOff: true,
      });

      await insertIncident({
        projectId: project,
        title: "Checkout down",
        state: identified,
      });
      await insertIncident({
        projectId: project,
        title: "Private, the person's own",
        state: identified,
        isPrivate: true,
        ownerUserId: twoProjectReader,
      });
      await insertIncident({
        projectId: project,
        title: "Private, someone else's",
        state: resolved,
        isPrivate: true,
        ownerUserId: wholeProjectReader,
      });
      await insertIncident({
        projectId: project,
        title: "Refunds slow",
        state: resolved,
      });
      await insertIncident({
        projectId: project,
        title: "Deleted incident",
        state: identified,
        isDeleted: true,
      });
      await insertIncident({
        projectId: otherProject,
        title: "Their checkout down",
        state: theirIdentified,
        labelId: theirProduction,
      });
      await insertIncident({
        projectId: otherProject,
        title: "Their mail queue",
        state: theirResolved,
      });
      await insertIncident({
        projectId: strangersProject,
        title: "A stranger's incident",
        state: identified,
      });
    });

    afterAll(async () => {
      await harness.tearDown();
    });

    test("a member of the whole project: every monitor of the project, none deleted, none of another project", async () => {
      const { listed, counted } = await readBoth({
        userId: wholeProjectReader,
        projectId: project,
      });

      expect(counted).toEqual(listed);
      expect(counted).toEqual({
        [keyOf(operational, false)]: 2,
        [keyOf(down, false)]: 2,
        [keyOf(down, true)]: 1,
        [keyOf(operational, true)]: 1,
      });
    });

    test("a member limited to a label: the monitors carrying it, one carrying two labels counted once", async () => {
      const { listed, counted } = await readBoth({
        userId: productionReader,
        projectId: project,
      });

      expect(counted).toEqual(listed);
      expect(counted).toEqual({
        [keyOf(operational, false)]: 1,
        [keyOf(down, false)]: 1,
      });
    });

    test("a member blocked from a label: none of the monitors carrying it", async () => {
      const { listed, counted } = await readBoth({
        userId: blockedReader,
        projectId: project,
      });

      expect(counted).toEqual(listed);
      expect(counted).toEqual({
        [keyOf(operational, false)]: 2,
        [keyOf(down, false)]: 1,
        [keyOf(operational, true)]: 1,
      });
    });

    test("a member scoped to what they own: the monitors they and their team own, and no other", async () => {
      const { listed, counted } = await readBoth({
        userId: ownedReader,
        projectId: project,
      });

      expect(counted).toEqual(listed);
      expect(counted).toEqual({
        [keyOf(operational, false)]: 1,
        [keyOf(down, false)]: 1,
      });
    });

    test("a member of two projects: monitors are not counted across both, as they are not listed across both", async () => {
      await expect(
        harness.countByGroup({
          path: PATH,
          query: {},
          groupBy: GROUP_BY,
          userId: twoProjectReader,
        }),
      ).rejects.toThrow("isMultiTenantRequest not allowed on Monitor");
      await expect(
        harness.listAcrossProjects({
          path: PATH,
          query: {},
          select: { _id: true },
          limit: 10,
          userId: twoProjectReader,
        }),
      ).rejects.toThrow("isMultiTenantRequest not allowed on Monitor");
    });

    /*
     * Incidents are listed across every project a person belongs to (Active
     * Incidents), and counted by group so (the Postmortems tiles count them
     * in one project): each project by the person's own grants in it, a
     * private incident for its owners alone.
     */
    test("incidents counted across a person's projects: each project as their grants there reach, a private one for its owners alone, a deleted one for nobody", async () => {
      const listed: ListedPage = await harness.listAcrossProjects({
        path: "/incident",
        query: {},
        select: { _id: true, currentIncidentStateId: true },
        limit: 100,
        userId: twoProjectReader,
      });
      const counted: Array<{ values: JSONObject; count: number }> =
        await harness.countByGroup({
          path: "/incident",
          query: {},
          groupBy: ["currentIncidentStateId"],
          userId: twoProjectReader,
        });

      const listedByState: Groups = {};

      for (const row of listed.rows) {
        const state: string = String(
          (row as unknown as Dictionary<unknown>)["currentIncidentStateId"],
        ).toLowerCase();

        listedByState[state] = (listedByState[state] || 0) + 1;
      }

      const countedByState: Groups = {};

      for (const group of counted) {
        countedByState[
          String(group.values["currentIncidentStateId"]).toLowerCase()
        ] = group.count;
      }

      expect(countedByState).toEqual(listedByState);
      expect(countedByState).toEqual({
        // The public one, and the private one the person owns.
        [identified.toString().toLowerCase()]: 2,
        [resolved.toString().toLowerCase()]: 1,
        // The one labelled Production, of the project their grant there is limited to.
        [theirIdentified.toString().toLowerCase()]: 1,
      });
    });

    test("a reader of one project is told nothing of another: refused there, as their list is", async () => {
      await expect(
        harness.countByGroup({
          path: PATH,
          query: {},
          groupBy: GROUP_BY,
          userId: productionReader,
          projectId: otherProject,
        }),
      ).rejects.toThrow();
      await expect(
        harness.list({
          path: PATH,
          query: {},
          select: { _id: true },
          limit: 10,
          userId: productionReader,
          projectId: otherProject,
        }),
      ).rejects.toThrow();
    });
  },
);
