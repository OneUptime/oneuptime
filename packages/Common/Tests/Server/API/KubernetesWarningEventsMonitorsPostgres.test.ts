import { mockRouter } from "./Helpers";
import PostgresListRouteHarness from "./PostgresListRouteHarness";
import MonitorAPI from "../../../Server/API/MonitorAPI";
import MonitorService from "../../../Server/Services/MonitorService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import { getKubernetesWarningEventsTemplate } from "../../../Types/Monitor/KubernetesEventAlertTemplates";
import {
  KUBERNETES_WARNING_EVENTS_MONITORS_PATH,
  KubernetesWarningEventsMonitorJSON,
} from "../../../Types/Monitor/KubernetesWarningEventsMonitors";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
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
import type { SpyInstance } from "jest-mock";

/*
 * THE MONITORS THAT RAISE ALERTS ON A CLUSTER'S WARNING EVENTS, THROUGH THE
 * REAL SERVER (#12433).
 *
 * A cluster's Events page read the project's Logs monitors, every step of
 * each, and matched them in the browser: the first 10,000 by name, so a
 * monitor past them that did alert was never seen. The page asks the server
 * now (POST /monitor/kubernetes-warning-events-monitors), which reads only
 * the Logs monitors whose stored steps mention the cluster, under the
 * member's own permissions, and answers the matches' ids and names.
 *
 * On migrated Postgres, with 10,050 Logs monitors of other clusters named
 * to sort first, and, past them, the cluster's own - asked as a member who
 * reads every monitor, as one whose team reads only the monitors with a
 * label, and as one who reads none - through MonitorAPI's route and the
 * user middleware that builds each member's permissions from the tables.
 *
 * Opt in with RUN_POSTGRES_PICKER_SEARCH_TESTS=true (PostgresListRouteHarness).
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

// More Logs monitors than the page ever read, every one named to sort first.
const OTHER_CLUSTERS: number = 10050;
const CLUSTER: string = "aks-prod-westeurope";
// Written with the characters JSON escapes.
const QUOTED_CLUSTER: string = 'pve "blue" \\ west';

describePostgres(
  "The monitors that alert on a cluster's warnings, decided with a query, through the real server (#12433)",
  () => {
    const harness: PostgresListRouteHarness = new PostgresListRouteHarness({
      schemaPrefix: "k8s_warning_monitors",
      tables: ["Monitor", "MonitorLabel"],
    });

    // The routes, as the app registers them.
    new MonitorAPI();

    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();
    // Reads every monitor.
    const memberId: ObjectID = ObjectID.generate();
    // Reads only the monitors with the label.
    const labelReaderId: ObjectID = ObjectID.generate();
    // Reads no monitor at all.
    const strangerId: ObjectID = ObjectID.generate();
    const labelId: ObjectID = ObjectID.generate();
    const monitorStatusId: ObjectID = ObjectID.generate();

    // The monitors that matter.
    const allWarningsId: ObjectID = ObjectID.generate();
    const oomKillsLabelledId: ObjectID = ObjectID.generate();
    const turnedOffId: ObjectID = ObjectID.generate();
    const archivedId: ObjectID = ObjectID.generate();
    const otherProjectMonitorId: ObjectID = ObjectID.generate();
    const quotedClusterId: ObjectID = ObjectID.generate();

    // A monitor's steps as the database stores them: the recommendation's, for the cluster.
    const storedStepsOf: (
      clusterIdentifier: string,
      change?: Record<string, string> | undefined,
    ) => string = (
      clusterIdentifier: string,
      change?: Record<string, string> | undefined,
    ): string => {
      const step: MonitorStep =
        getKubernetesWarningEventsTemplate().getMonitorStep({
          clusterIdentifier,
          onlineMonitorStatusId: monitorStatusId,
          offlineMonitorStatusId: monitorStatusId,
          defaultIncidentSeverityId: ObjectID.generate(),
          defaultAlertSeverityId: ObjectID.generate(),
          monitorName: clusterIdentifier,
        });

      if (change) {
        step.data!.logMonitor = {
          ...step.data!.logMonitor!,
          attributes: { ...step.data!.logMonitor!.attributes, ...change },
        };
      }

      const monitorSteps: MonitorSteps = new MonitorSteps();
      monitorSteps.data = {
        monitorStepsInstanceArray: [step],
        defaultMonitorStatusId: monitorStatusId,
      };

      return JSON.stringify(MonitorSteps.toDatabaseJSON(monitorSteps.toJSON()));
    };

    const insertMonitor: (data: {
      id: ObjectID;
      name: string;
      steps: string;
      inProject?: ObjectID | undefined;
      isLabelled?: boolean | undefined;
      isTurnedOff?: boolean | undefined;
      isArchived?: boolean | undefined;
    }) => Promise<void> = async (data: {
      id: ObjectID;
      name: string;
      steps: string;
      inProject?: ObjectID | undefined;
      isLabelled?: boolean | undefined;
      isTurnedOff?: boolean | undefined;
      isArchived?: boolean | undefined;
    }): Promise<void> => {
      await harness.query(
        `INSERT INTO "${harness.schema}"."Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "disableActiveMonitoring", "isArchived")
         VALUES ($1, 1, $2, $3, $4, $5, $6, $7::jsonb, $8, $9)`,
        [
          data.id.toString(),
          (data.inProject || projectId).toString(),
          data.name,
          `${data.name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}-${data.id.toString()}`,
          MonitorType.Logs,
          monitorStatusId.toString(),
          data.steps,
          data.isTurnedOff === true,
          data.isArchived === true,
        ],
      );

      if (data.isLabelled) {
        await harness.insert("MonitorLabel", {
          monitorId: data.id,
          labelId: labelId,
        });
      }
    };

    const requestAs: (userId: ObjectID, body: JSONObject) => ExpressRequest = (
      userId: ObjectID,
      body: JSONObject,
    ): ExpressRequest => {
      return {
        method: "POST",
        params: {},
        query: {},
        cookies: {},
        headers: {
          authorization: `Bearer ${userId.toString()}`,
          tenantid: projectId.toString(),
        },
        body: body,
      } as unknown as ExpressRequest;
    };

    // The route, as the member: its middleware, then its handler.
    const askAs: (
      userId: ObjectID,
      body: JSONObject,
    ) => Promise<Array<KubernetesWarningEventsMonitorJSON>> = async (
      userId: ObjectID,
      body: JSONObject,
    ): Promise<Array<KubernetesWarningEventsMonitorJSON>> => {
      jest.mocked(Response.sendJsonObjectResponse).mockClear();

      const req: ExpressRequest = requestAs(userId, body);
      const res: ExpressResponse = {
        set: jest.fn(),
        setHeader: jest.fn(),
        status: jest.fn().mockReturnThis(),
        json: jest.fn(),
        send: jest.fn(),
      } as unknown as ExpressResponse;
      const route: (typeof mockRouter.routes)[number] = mockRouter.match(
        "post",
        `/monitor${KUBERNETES_WARNING_EVENTS_MONITORS_PATH}`,
      );

      for (const middleware of route.middlewares) {
        let isPassed: boolean = false;

        await middleware(req, res, ((error?: unknown) => {
          if (!error) {
            isPassed = true;
          }
        }) as NextFunction);

        if (!isPassed) {
          throw new Error("The question was refused before it was read.");
        }
      }

      let forwardedError: unknown = undefined;

      await route.handlerFunction(req, res, ((error: unknown) => {
        forwardedError = error;
      }) as NextFunction);

      if (forwardedError) {
        throw forwardedError;
      }

      const call: Array<unknown> | undefined = jest.mocked(
        Response.sendJsonObjectResponse,
      ).mock.calls[0];

      if (!call) {
        throw new Error("The route answered nothing.");
      }

      return (
        JSON.parse(JSON.stringify(call[2])) as {
          monitors: Array<KubernetesWarningEventsMonitorJSON>;
        }
      ).monitors;
    };

    beforeAll(async () => {
      await harness.setUp();

      await harness.insertProject(projectId, "Harbour logistics");
      await harness.insertProject(otherProjectId, "Another project");

      await harness.insertLabel({
        id: labelId,
        projectId: projectId,
        name: "Platform team",
      });

      await harness.insertMember({
        userId: memberId,
        projectId: projectId,
        teamId: ObjectID.generate(),
        permission: Permission.ProjectMember,
      });
      await harness.insertMember({
        userId: labelReaderId,
        projectId: projectId,
        teamId: ObjectID.generate(),
        permission: Permission.ReadProjectMonitor,
        labelIds: [labelId],
      });
      await harness.insertMember({
        userId: strangerId,
        projectId: projectId,
        teamId: ObjectID.generate(),
        permission: Permission.ReadProjectIncident,
      });

      /*
       * 10,050 Logs monitors of other clusters, each the Warning Events
       * recommendation for its own cluster, named to sort before any other -
       * in one statement, the cluster written into each one's steps.
       */
      await harness.query(
        `INSERT INTO "${harness.schema}"."Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
         SELECT gen_random_uuid(), 1, $1, 'a-' || lpad(i::text, 6, '0'), 'a-' || i || '-' || gen_random_uuid(), $2, $3, replace($4, '__CLUSTER__', 'other-cluster-' || i)::jsonb
         FROM generate_series(1, $5) AS i`,
        [
          projectId.toString(),
          MonitorType.Logs,
          monitorStatusId.toString(),
          storedStepsOf("__CLUSTER__"),
          OTHER_CLUSTERS,
        ],
      );

      // Past them: the cluster's own.
      await insertMonitor({
        id: allWarningsId,
        name: "zz-all warnings",
        steps: storedStepsOf(CLUSTER),
      });
      await insertMonitor({
        id: oomKillsLabelledId,
        name: "zz-oom kills",
        steps: storedStepsOf(CLUSTER, { "k8s.event.reason": "OOMKilling" }),
        isLabelled: true,
      });
      // Turned off: it raises nothing.
      await insertMonitor({
        id: turnedOffId,
        name: "zz-paused warnings",
        steps: storedStepsOf(CLUSTER),
        isTurnedOff: true,
      });
      // Archived: counted, as the page counted it.
      await insertMonitor({
        id: archivedId,
        name: "zz-archived warnings",
        steps: storedStepsOf(CLUSTER),
        isArchived: true,
      });
      // Another project's alerts on nothing here.
      await insertMonitor({
        id: otherProjectMonitorId,
        name: "zz-another project",
        steps: storedStepsOf(CLUSTER),
        inProject: otherProjectId,
      });
      await insertMonitor({
        id: quotedClusterId,
        name: "zz-quoted",
        steps: storedStepsOf(QUOTED_CLUSTER),
      });

      await harness.analyze("Monitor");
    }, 240000);

    afterAll(async () => {
      await harness.tearDown();
    });

    test("the cluster's monitors past the project's first 10,000 are found, by name, as a member", async () => {
      expect(await askAs(memberId, { clusterIdentifier: CLUSTER })).toEqual([
        { _id: allWarningsId.toString(), name: "zz-all warnings" },
        { _id: archivedId.toString(), name: "zz-archived warnings" },
        { _id: oomKillsLabelledId.toString(), name: "zz-oom kills" },
      ]);
    });

    test("only the monitors whose stored steps mention the cluster are read - never the 10,050 others", async () => {
      const findBy: SpyInstance<typeof MonitorService.findBy> = jest.spyOn(
        MonitorService,
        "findBy",
      );

      try {
        await askAs(memberId, { clusterIdentifier: CLUSTER });

        const read: Array<Monitor> = [];

        for (const result of findBy.mock.results) {
          read.push(...((await result.value) as Array<Monitor>));
        }

        expect(
          read
            .map((monitor: Monitor): string => {
              return monitor.id!.toString();
            })
            .sort(),
        ).toEqual(
          [
            allWarningsId.toString(),
            oomKillsLabelledId.toString(),
            turnedOffId.toString(),
            archivedId.toString(),
          ].sort(),
        );
      } finally {
        findBy.mockRestore();
      }
    });

    test("a member whose team reads only the labelled monitors is answered from those alone", async () => {
      expect(
        await askAs(labelReaderId, { clusterIdentifier: CLUSTER }),
      ).toEqual([{ _id: oomKillsLabelledId.toString(), name: "zz-oom kills" }]);
    });

    test("a cluster written with quotes and a backslash is found as Postgres writes the JSON out", async () => {
      expect(
        await askAs(memberId, { clusterIdentifier: QUOTED_CLUSTER }),
      ).toEqual([{ _id: quotedClusterId.toString(), name: "zz-quoted" }]);
    });

    test("a cluster no monitor watches: nothing", async () => {
      expect(
        await askAs(memberId, { clusterIdentifier: "no-such-cluster" }),
      ).toEqual([]);
    });

    test("a request that names no cluster is refused, saying what is wrong", async () => {
      await expect(askAs(memberId, {})).rejects.toBeInstanceOf(
        BadDataException,
      );
    });

    test("a member who may not read monitors is refused", async () => {
      await expect(
        askAs(strangerId, { clusterIdentifier: CLUSTER }),
      ).rejects.toThrow(
        "You do not have permission to read this project's monitors.",
      );
    });
  },
);
