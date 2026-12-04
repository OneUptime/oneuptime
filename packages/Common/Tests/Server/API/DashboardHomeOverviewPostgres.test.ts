import { mockRouter } from "./Helpers";
import PostgresListRouteHarness, {
  ListedPage,
  valuesOf,
} from "./PostgresListRouteHarness";
import AlertAPI from "../../../Server/API/AlertAPI";
import DashboardHomeOverviewAPI from "../../../Server/API/DashboardHomeOverviewAPI";
import IncidentAPI from "../../../Server/API/IncidentAPI";
import MonitorAPI from "../../../Server/API/MonitorAPI";
import ScheduledMaintenanceAPI from "../../../Server/API/ScheduledMaintenanceAPI";
import ServiceLevelObjectiveAPI from "../../../Server/API/ServiceLevelObjectiveAPI";
import Includes from "../../../Types/BaseDatabase/Includes";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  DASHBOARD_HOME_OVERVIEW_ROUTE,
  HOME_ATTENTION_LIST_LIMIT,
  HOME_OVERVIEW_PARTS,
  HOME_OVERVIEW_TOTALS,
  HomeOverviewPart,
} from "../../../Types/Dashboard/DashboardHomeOverview";
import Dictionary from "../../../Types/Dictionary";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import SloStatus, {
  SLO_STATUSES_AT_RISK,
} from "../../../Types/ServiceLevelObjective/SloStatus";
import NotOperationalMonitorQuery from "../../../Utils/Monitor/NotOperationalMonitorQuery";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * HOME'S OPEN WORK, IN ONE REQUEST, THROUGH THE REAL SERVER ON MIGRATED
 * POSTGRES (#12710).
 *
 * The Dashboard's Home read its five parts and two totals with seven list
 * and count requests, scoped by the state lists it read too. Now one POST
 * (/dashboard/home-overview) reads them on the server. It must answer each
 * part exactly as those lists answered it, for every reader: the same rows,
 * in the same order, and the same count - their roles, labels and private
 * incidents deciding what they see, as they did.
 *
 * So here one project holds open and closed work of every kind, some of it
 * labelled Production, two incidents private, records archived, switched
 * off or not checked; and for each reader the one request is set against
 * the stock routes the Dashboard used to read - POST <model>/get-list and
 * <model>/count, with the very query, columns, order and page it sent.
 * Every read goes through the routes the app registers: the real user
 * middleware reading the reader's teams, roles and labels from the tables,
 * the permission pipeline, the privacy filter and TypeORM.
 *
 * Opt in with RUN_POSTGRES_PICKER_SEARCH_TESTS=true against a database the
 * registered migrations have been applied to (see PostgresListRouteHarness):
 *
 *   RUN_POSTGRES_PICKER_SEARCH_TESTS=true \
 *   PICKER_SEARCH_TEST_DATABASE_HOST=127.0.0.1 \
 *   PICKER_SEARCH_TEST_DATABASE_PORT=5400 \
 *   DATABASE_PASSWORD=... node node_modules/.bin/jest --runInBand \
 *     Tests/Server/API/DashboardHomeOverviewPostgres.test.ts --forceExit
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

/*
 * What the Dashboard's lists of each part sent before #12710: the route,
 * the query (the open states as its state utils worked them out), the
 * columns and the order. Every one read the first HOME_ATTENTION_LIST_LIMIT
 * rows, and the count of all of them.
 */
interface StockRead {
  path: string;
  query: Dictionary<unknown>;
  select: Dictionary<unknown>;
  sort: Dictionary<unknown>;
}

interface StateRow {
  name: string;
  order: number;
  flags?: Dictionary<boolean> | undefined;
}

describePostgres(
  "Home's open work in one request, through the real server on Postgres (#12710)",
  () => {
    const harness: PostgresListRouteHarness = new PostgresListRouteHarness({
      schemaPrefix: "home_overview",
      tables: [
        "Incident",
        "IncidentState",
        "IncidentLabel",
        "IncidentOwnerUser",
        "IncidentOwnerTeam",
        "Alert",
        "AlertState",
        "AlertLabel",
        "Monitor",
        "MonitorStatus",
        "MonitorLabel",
        "ScheduledMaintenance",
        "ScheduledMaintenanceState",
        "ScheduledMaintenanceLabel",
        "ServiceLevelObjective",
        "ServiceLevelObjectiveLabel",
      ],
    });

    // The routes, as the app registers them: the stock lists and Home's.
    new IncidentAPI();
    new AlertAPI();
    new MonitorAPI();
    new ScheduledMaintenanceAPI();
    new ServiceLevelObjectiveAPI();

    const project: ObjectID = ObjectID.generate();

    // A member who may read everything, and one whose role reaches Production alone.
    const member: ObjectID = ObjectID.generate();
    const labelled: ObjectID = ObjectID.generate();
    // Someone else in the project, who owns a private incident there.
    const colleague: ObjectID = ObjectID.generate();
    // Someone of another company, who is no member of the project.
    const outsider: ObjectID = ObjectID.generate();

    const production: ObjectID = ObjectID.generate();

    // Each state list's states, by name: id.
    const states: Dictionary<Dictionary<ObjectID>> = {};

    // A minute apart, oldest first: what sorts the newest first.
    let clock: number = Date.parse("2026-12-01T09:00:00.000Z");

    const nextMoment: () => Date = (): Date => {
      clock += 60 * 1000;
      return new Date(clock);
    };

    const insertStates: (
      table: string,
      rows: Array<StateRow>,
    ) => Promise<void> = async (
      table: string,
      rows: Array<StateRow>,
    ): Promise<void> => {
      states[table] = {};

      for (const row of rows) {
        const id: ObjectID = ObjectID.generate();

        states[table]![row.name] = id;

        await harness.insert(table, {
          _id: id,
          projectId: project,
          name: row.name,
          // An alert state has no slug; a monitor status a priority for its place.
          ...(table === "AlertState" ? {} : { slug: id.toString() }),
          ...(table === "MonitorStatus"
            ? { priority: row.order }
            : { order: row.order }),
          color: "#000000",
          ...(row.flags || {}),
          version: 1,
        });
      }
    };

    const stateOf: (table: string, name: string) => ObjectID = (
      table: string,
      name: string,
    ): ObjectID => {
      return states[table]![name]!;
    };

    const labelWith: (
      table: string,
      column: string,
      id: ObjectID,
      isLabelled: boolean | undefined,
    ) => Promise<void> = async (
      table: string,
      column: string,
      id: ObjectID,
      isLabelled: boolean | undefined,
    ): Promise<void> => {
      if (isLabelled) {
        await harness.insert(table, { [column]: id, labelId: production });
      }
    };

    const insertIncident: (data: {
      title: string;
      state: string;
      isPrivate?: boolean | undefined;
      isLabelled?: boolean | undefined;
      ownerUserId?: ObjectID | undefined;
    }) => Promise<void> = async (data: {
      title: string;
      state: string;
      isPrivate?: boolean | undefined;
      isLabelled?: boolean | undefined;
      ownerUserId?: ObjectID | undefined;
    }): Promise<void> => {
      const id: ObjectID = ObjectID.generate();
      const at: Date = nextMoment();

      await harness.insert("Incident", {
        _id: id,
        projectId: project,
        title: data.title,
        slug: id.toString(),
        currentIncidentStateId: stateOf("IncidentState", data.state),
        // The severity table is not read here.
        incidentSeverityId: ObjectID.generate(),
        isPrivate: Boolean(data.isPrivate),
        declaredAt: at,
        createdAt: at,
        version: 1,
      });

      await labelWith("IncidentLabel", "incidentId", id, data.isLabelled);

      if (data.ownerUserId) {
        await harness.insert("IncidentOwnerUser", {
          _id: ObjectID.generate(),
          projectId: project,
          incidentId: id,
          userId: data.ownerUserId,
          version: 1,
        });
      }
    };

    const insertAlert: (data: {
      title: string;
      state: string;
      isLabelled?: boolean | undefined;
    }) => Promise<void> = async (data: {
      title: string;
      state: string;
      isLabelled?: boolean | undefined;
    }): Promise<void> => {
      const id: ObjectID = ObjectID.generate();

      await harness.insert("Alert", {
        _id: id,
        projectId: project,
        title: data.title,
        currentAlertStateId: stateOf("AlertState", data.state),
        alertSeverityId: ObjectID.generate(),
        createdAt: nextMoment(),
        version: 1,
      });

      await labelWith("AlertLabel", "alertId", id, data.isLabelled);
    };

    const insertMonitor: (data: {
      name: string;
      status: string;
      isArchived?: boolean | undefined;
      isMonitoringOff?: boolean | undefined;
      isLabelled?: boolean | undefined;
    }) => Promise<void> = async (data: {
      name: string;
      status: string;
      isArchived?: boolean | undefined;
      isMonitoringOff?: boolean | undefined;
      isLabelled?: boolean | undefined;
    }): Promise<void> => {
      const id: ObjectID = ObjectID.generate();

      await harness.insert("Monitor", {
        _id: id,
        projectId: project,
        name: data.name,
        slug: id.toString(),
        monitorType: "Manual",
        currentMonitorStatusId: stateOf("MonitorStatus", data.status),
        isArchived: Boolean(data.isArchived),
        disableActiveMonitoring: Boolean(data.isMonitoringOff),
        version: 1,
      });

      await labelWith("MonitorLabel", "monitorId", id, data.isLabelled);
    };

    const insertMaintenance: (data: {
      title: string;
      state: string;
      isLabelled?: boolean | undefined;
    }) => Promise<void> = async (data: {
      title: string;
      state: string;
      isLabelled?: boolean | undefined;
    }): Promise<void> => {
      const id: ObjectID = ObjectID.generate();
      const startsAt: Date = nextMoment();

      await harness.insert("ScheduledMaintenance", {
        _id: id,
        projectId: project,
        title: data.title,
        slug: id.toString(),
        currentScheduledMaintenanceStateId: stateOf(
          "ScheduledMaintenanceState",
          data.state,
        ),
        startsAt: startsAt,
        endsAt: new Date(startsAt.getTime() + 60 * 60 * 1000),
        version: 1,
      });

      await labelWith(
        "ScheduledMaintenanceLabel",
        "scheduledMaintenanceId",
        id,
        data.isLabelled,
      );
    };

    let budget: number = 50;

    const insertSlo: (data: {
      name: string;
      status: SloStatus;
      isEnabled?: boolean | undefined;
      isArchived?: boolean | undefined;
      isLabelled?: boolean | undefined;
    }) => Promise<void> = async (data: {
      name: string;
      status: SloStatus;
      isEnabled?: boolean | undefined;
      isArchived?: boolean | undefined;
      isLabelled?: boolean | undefined;
    }): Promise<void> => {
      const id: ObjectID = ObjectID.generate();

      // Each a little less budget left than the last.
      budget -= 5;

      await harness.insert("ServiceLevelObjective", {
        _id: id,
        projectId: project,
        name: data.name,
        slug: id.toString(),
        targetPercentage: 99.9,
        sloStatus: data.status,
        errorBudgetRemainingPercentage: budget,
        isEnabled: data.isEnabled !== false,
        isArchived: Boolean(data.isArchived),
        version: 1,
      });

      await labelWith(
        "ServiceLevelObjectiveLabel",
        "serviceLevelObjectiveId",
        id,
        data.isLabelled,
      );
    };

    // What the Dashboard's list of each part sent before (HomeOverviewData).
    const stockReads: () => Record<HomeOverviewPart, StockRead> = (): Record<
      HomeOverviewPart,
      StockRead
    > => {
      return {
        [HomeOverviewPart.ActiveIncidents]: {
          path: "/incident",
          query: {
            projectId: project,
            currentIncidentStateId: new Includes([
              stateOf("IncidentState", "Identified"),
              stateOf("IncidentState", "Acknowledged"),
              stateOf("IncidentState", "Monitoring"),
            ]),
          },
          select: {
            _id: true,
            title: true,
            incidentNumber: true,
            incidentNumberWithPrefix: true,
            isPrivate: true,
            declaredAt: true,
            createdAt: true,
            currentIncidentState: { _id: true, name: true, color: true },
            incidentSeverity: { _id: true, name: true, color: true },
          },
          sort: { createdAt: SortOrder.Descending },
        },
        [HomeOverviewPart.ActiveAlerts]: {
          path: "/alert",
          query: {
            projectId: project,
            currentAlertStateId: new Includes([
              stateOf("AlertState", "Created"),
              stateOf("AlertState", "Acknowledged"),
            ]),
          },
          select: {
            _id: true,
            title: true,
            alertNumber: true,
            alertNumberWithPrefix: true,
            createdAt: true,
            currentAlertState: { _id: true, name: true, color: true },
            alertSeverity: { _id: true, name: true, color: true },
          },
          sort: { createdAt: SortOrder.Descending },
        },
        [HomeOverviewPart.NotOperationalMonitors]: {
          path: "/monitor",
          query: {
            projectId: project,
            ...NotOperationalMonitorQuery.getQuery(project),
          },
          select: {
            _id: true,
            name: true,
            monitorType: true,
            currentMonitorStatus: { _id: true, name: true, color: true },
          },
          sort: { name: SortOrder.Ascending },
        },
        [HomeOverviewPart.OngoingMaintenance]: {
          path: "/scheduled-maintenance",
          query: {
            projectId: project,
            currentScheduledMaintenanceStateId: new Includes([
              stateOf("ScheduledMaintenanceState", "Ongoing"),
              stateOf("ScheduledMaintenanceState", "Verifying"),
            ]),
          },
          select: {
            _id: true,
            title: true,
            startsAt: true,
            endsAt: true,
            currentScheduledMaintenanceState: {
              _id: true,
              name: true,
              color: true,
            },
          },
          sort: { startsAt: SortOrder.Ascending },
        },
        [HomeOverviewPart.SlosNeedingAttention]: {
          path: "/service-level-objective",
          query: {
            projectId: project,
            isEnabled: true,
            isArchived: false,
            sloStatus: new Includes([...SLO_STATUSES_AT_RISK]),
          },
          select: {
            _id: true,
            name: true,
            sloStatus: true,
            targetPercentage: true,
            currentSliPercentage: true,
            errorBudgetRemainingPercentage: true,
          },
          sort: { errorBudgetRemainingPercentage: SortOrder.Ascending },
        },
      };
    };

    // Home's one request, as the Dashboard sends it.
    const readHome: (userId: ObjectID) => Promise<JSONObject> = async (
      userId: ObjectID,
    ): Promise<JSONObject> => {
      return await harness.postJsonObject({
        uri: DASHBOARD_HOME_OVERVIEW_ROUTE,
        body: {
          parts: [...HOME_OVERVIEW_PARTS],
          totals: [...HOME_OVERVIEW_TOTALS],
        },
        userId: userId,
        projectId: project,
      });
    };

    const idsOf: (rows: Array<{ _id?: unknown }>) => Array<string> = (
      rows: Array<{ _id?: unknown }>,
    ): Array<string> => {
      return rows.map((row: { _id?: unknown }): string => {
        return String(row._id);
      });
    };

    const partOf: (
      answer: JSONObject,
      part: HomeOverviewPart,
    ) => { ids: Array<string>; count: number } = (
      answer: JSONObject,
      part: HomeOverviewPart,
    ): { ids: Array<string>; count: number } => {
      const value: JSONObject = answer[part] as JSONObject;

      return {
        ids: idsOf(value["items"] as JSONArray as Array<{ _id?: unknown }>),
        count: value["count"] as number,
      };
    };

    // What the stock routes answer the reader, as the Dashboard read them.
    const stockPartOf: (
      userId: ObjectID,
      part: HomeOverviewPart,
    ) => Promise<{ ids: Array<string>; count: number }> = async (
      userId: ObjectID,
      part: HomeOverviewPart,
    ): Promise<{ ids: Array<string>; count: number }> => {
      const read: StockRead = stockReads()[part];
      const page: ListedPage = await harness.list({
        path: read.path,
        query: read.query,
        select: read.select,
        sort: read.sort,
        limit: HOME_ATTENTION_LIST_LIMIT,
        skip: 0,
        userId: userId,
        projectId: project,
      });

      return { ids: valuesOf(page, "_id").map(String), count: page.count };
    };

    beforeAll(async () => {
      // Home's route is registered as its module is read, beside the stock ones.
      expect(DashboardHomeOverviewAPI).toBeDefined();

      await harness.setUp();
      await harness.insertProject(project, "Acme");

      await harness.insertMember({
        userId: member,
        projectId: project,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectMember,
      });
      await harness.insertMember({
        userId: colleague,
        projectId: project,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectMember,
      });
      await harness.insertLabel({
        id: production,
        projectId: project,
        name: "Production",
      });
      await harness.insertMember({
        userId: labelled,
        projectId: project,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectMember,
        labelIds: [production],
      });

      await insertStates("IncidentState", [
        { name: "Identified", order: 1, flags: { isCreatedState: true } },
        {
          name: "Acknowledged",
          order: 2,
          flags: { isAcknowledgedState: true },
        },
        { name: "Monitoring", order: 3 },
        { name: "Resolved", order: 4, flags: { isResolvedState: true } },
        { name: "Postmortem", order: 5 },
      ]);
      await insertStates("AlertState", [
        { name: "Created", order: 1, flags: { isCreatedState: true } },
        {
          name: "Acknowledged",
          order: 2,
          flags: { isAcknowledgedState: true },
        },
        { name: "Resolved", order: 3, flags: { isResolvedState: true } },
      ]);
      await insertStates("MonitorStatus", [
        { name: "Operational", order: 1, flags: { isOperationalState: true } },
        { name: "Degraded", order: 2 },
        { name: "Offline", order: 3, flags: { isOfflineState: true } },
      ]);
      await insertStates("ScheduledMaintenanceState", [
        { name: "Scheduled", order: 1, flags: { isScheduledState: true } },
        { name: "Ongoing", order: 2, flags: { isOngoingState: true } },
        { name: "Verifying", order: 3 },
        { name: "Ended", order: 4, flags: { isEndedState: true } },
        { name: "Completed", order: 5, flags: { isResolvedState: true } },
      ]);

      // Seven open incidents anyone may read, two labelled Production.
      for (let index: number = 1; index <= 7; index++) {
        await insertIncident({
          title: `Incident ${index}`,
          state: ["Identified", "Acknowledged", "Monitoring"][index % 3]!,
          isLabelled: index <= 2,
        });
      }
      // Open and private: the member's own, and the colleague's.
      await insertIncident({
        title: "Private, the member's own",
        state: "Identified",
        isPrivate: true,
        ownerUserId: member,
      });
      await insertIncident({
        title: "Private, the colleague's",
        state: "Identified",
        isPrivate: true,
        ownerUserId: colleague,
      });
      // Not open: resolved, and in a state after Resolved.
      await insertIncident({ title: "Resolved", state: "Resolved" });
      await insertIncident({ title: "In its postmortem", state: "Postmortem" });

      for (let index: number = 1; index <= 3; index++) {
        await insertAlert({
          title: `Alert ${index}`,
          state: index === 3 ? "Acknowledged" : "Created",
          isLabelled: index === 1,
        });
      }
      await insertAlert({ title: "Resolved alert", state: "Resolved" });

      // Six checked monitors that are not operational, two labelled.
      for (let index: number = 1; index <= 6; index++) {
        await insertMonitor({
          name: `Monitor ${index}`,
          status: index % 2 === 0 ? "Degraded" : "Offline",
          isLabelled: index <= 2,
        });
      }
      await insertMonitor({ name: "Monitor up", status: "Operational" });
      // Not checked: archived, and monitoring switched off.
      await insertMonitor({
        name: "Monitor archived",
        status: "Offline",
        isArchived: true,
      });
      await insertMonitor({
        name: "Monitor switched off",
        status: "Offline",
        isMonitoringOff: true,
      });

      await insertMaintenance({
        title: "Ongoing 1",
        state: "Ongoing",
        isLabelled: true,
      });
      await insertMaintenance({ title: "Ongoing 2", state: "Ongoing" });
      await insertMaintenance({ title: "Verifying", state: "Verifying" });
      await insertMaintenance({ title: "Scheduled", state: "Scheduled" });
      await insertMaintenance({ title: "Ended", state: "Ended" });

      await insertSlo({
        name: "SLO at risk 1",
        status: SloStatus.AtRisk,
        isLabelled: true,
      });
      await insertSlo({ name: "SLO at risk 2", status: SloStatus.AtRisk });
      await insertSlo({
        name: "SLO out of budget",
        status: SloStatus.BudgetExhausted,
      });
      await insertSlo({ name: "SLO healthy", status: SloStatus.Healthy });
      await insertSlo({
        name: "SLO switched off",
        status: SloStatus.AtRisk,
        isEnabled: false,
      });
      await insertSlo({
        name: "SLO archived",
        status: SloStatus.AtRisk,
        isArchived: true,
      });

      for (const table of [
        "Incident",
        "Alert",
        "Monitor",
        "ScheduledMaintenance",
        "ServiceLevelObjective",
      ]) {
        await harness.analyze(table);
      }
    });

    afterAll(async () => {
      await harness.tearDown();
    });

    test.each([
      ["a member who may read everything", "member"],
      ["a member whose role reaches Production alone", "labelled"],
    ])(
      "%s: every part is what the Dashboard's list of it answered - the same rows, in order, and the same count",
      async (_who: string, reader: string) => {
        const userId: ObjectID = reader === "member" ? member : labelled;
        const home: JSONObject = await readHome(userId);

        for (const part of HOME_OVERVIEW_PARTS) {
          expect({ part, home: partOf(home, part) }).toEqual({
            part,
            home: await stockPartOf(userId, part),
          });
        }
      },
    );

    test.each([
      ["a member who may read everything", "member"],
      ["a member whose role reaches Production alone", "labelled"],
    ])(
      "%s: both totals are what the Dashboard's counts answered",
      async (_who: string, reader: string) => {
        const userId: ObjectID = reader === "member" ? member : labelled;
        const home: JSONObject = await readHome(userId);

        expect(home["totalMonitors"]).toBe(
          await harness.count({
            path: "/monitor",
            query: { projectId: project, isArchived: false },
            userId: userId,
            projectId: project,
          }),
        );
        expect(home["totalSlos"]).toBe(
          await harness.count({
            path: "/service-level-objective",
            query: { projectId: project, isArchived: false },
            userId: userId,
            projectId: project,
          }),
        );
      },
    );

    test("the member's Home: the open work the project holds, and none of what is closed, private to someone else, archived or not checked", async () => {
      const home: JSONObject = await readHome(member);

      // Seven open incidents and their own private one: the newest five shown.
      expect(partOf(home, HomeOverviewPart.ActiveIncidents).count).toBe(8);
      expect(partOf(home, HomeOverviewPart.ActiveIncidents).ids).toHaveLength(
        HOME_ATTENTION_LIST_LIMIT,
      );
      expect(partOf(home, HomeOverviewPart.ActiveAlerts).count).toBe(3);
      // Six checked monitors down; not the archived one, nor the one switched off.
      expect(partOf(home, HomeOverviewPart.NotOperationalMonitors).count).toBe(
        6,
      );
      // Ongoing, and Verifying: between Ongoing and Ended.
      expect(partOf(home, HomeOverviewPart.OngoingMaintenance).count).toBe(3);
      // At risk and out of budget, switched on and not archived.
      expect(partOf(home, HomeOverviewPart.SlosNeedingAttention).count).toBe(3);
      // Every monitor and every SLO that is not archived.
      expect(home["totalMonitors"]).toBe(8);
      expect(home["totalSlos"]).toBe(5);
    });

    test("a reader whose role reaches Production alone sees on Home only what is labelled Production", async () => {
      const home: JSONObject = await readHome(labelled);

      expect(partOf(home, HomeOverviewPart.ActiveIncidents).count).toBe(2);
    });

    test("someone who is no member of the project reads nothing of it, as the lists refuse them", async () => {
      await expect(readHome(outsider)).rejects.toThrow();
      await expect(
        stockPartOf(outsider, HomeOverviewPart.ActiveIncidents),
      ).rejects.toThrow();
    });
  },
);
