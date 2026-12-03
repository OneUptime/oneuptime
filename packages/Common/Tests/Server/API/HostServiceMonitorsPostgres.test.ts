import { mockRouter } from "./Helpers";
import PostgresListRouteHarness, {
  ListedPage,
} from "./PostgresListRouteHarness";
import MonitorAPI from "../../../Server/API/MonitorAPI";
import MonitorService from "../../../Server/Services/MonitorService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Includes from "../../../Types/BaseDatabase/Includes";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import MetricsAggregationType from "../../../Types/Metrics/MetricsAggregationType";
import {
  buildHostMonitorConfig,
  getHostAlertTemplateById,
} from "../../../Types/Monitor/HostAlertTemplates";
import {
  HOST_SERVICE_MONITORS_PATH,
  HOST_SERVICE_MONITOR_TYPES,
  HostServiceKind,
  HostServiceMonitorMatchJSON,
  HostServiceMonitorSubject,
  HostServiceMonitorsAnswerJSON,
} from "../../../Types/Monitor/HostServiceMonitors";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import { MetricMonitorQueryLanguage } from "../../../Types/Monitor/MonitorStepMetricMonitor";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import RollingTime from "../../../Types/RollingTime/RollingTime";
import {
  HOST_SERVICE_MONITOR_SELECT,
  HostServiceMonitorMatch,
  findMonitorsWatchingHostService,
} from "../../../Utils/Monitor/HostServiceMonitorMatch";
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
 * THE MONITORS THAT WATCH A SERVICE ON A HOST, THROUGH THE REAL SERVER
 * (#12433).
 *
 * A Windows service's and a systemd unit's page read the project's Host and
 * Metrics monitors that are not archived, every step of each, and matched
 * them in the browser: megabytes on a project with thousands of monitors,
 * and the first 10,000 by name only. The page asks the server now (POST
 * /monitor/host-service-monitors), which reads only the monitors whose
 * stored steps name the service's state metric or are written in PromQL,
 * under the member's own permissions, and answers the matches without
 * their steps.
 *
 * On migrated Postgres, with 5,000 Host monitors of other metrics named to
 * sort first, 50 PromQL monitors of another metric, and, past them, the
 * monitors that watch Spooler and nginx on web-01 and the ones that do not
 * quite - asked as a member who reads every monitor, as one whose team
 * reads only the monitors with a label, and as one who reads none -
 * through MonitorAPI's route and the user middleware that builds each
 * member's permissions from the tables. Each answer is held to what the
 * page's own read and match found, through the real list route.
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

// Host monitors of other metrics, every one named to sort first.
const OTHER_HOST_MONITORS: number = 5000;
// PromQL monitors of another metric: read, as any PromQL may name the state.
const OTHER_PROMQL_MONITORS: number = 50;
// The most an answer may weigh (the issue's bound for a 5,000-monitor project).
const MOST_ANSWER_BYTES: number = 50 * 1024;

function bytesOf(value: unknown): number {
  return Buffer.byteLength(JSON.stringify(value), "utf8");
}

// What two answers say of each monitor, to compare them.
interface Said {
  id: string;
  name: string;
  isForThisService: boolean;
  uncertainLabels: Array<string> | null;
  status: string | null;
  isTurnedOff: boolean;
}

// By name, as JavaScript compares them, whatever the database's collation.
function byName(said: Array<Said>): Array<Said> {
  return [...said].sort((left: Said, right: Said): number => {
    return left.name < right.name ? -1 : left.name > right.name ? 1 : 0;
  });
}

function saidOf(matches: Array<HostServiceMonitorMatchJSON>): Array<Said> {
  return matches.map((match: HostServiceMonitorMatchJSON): Said => {
    const status: JSONObject | undefined = match.monitor[
      "currentMonitorStatus"
    ] as JSONObject | undefined;

    return {
      id: String(match.monitor["_id"]),
      name: String(match.monitor["name"]),
      isForThisService: match.isForThisService,
      uncertainLabels: match.doubt ? match.doubt.uncertainLabels : null,
      status: status ? String(status["name"]) : null,
      isTurnedOff: match.monitor["disableActiveMonitoring"] === true,
    };
  });
}

describePostgres(
  "The monitors that watch a service on a host, decided with a query, through the real server (#12433)",
  () => {
    const harness: PostgresListRouteHarness = new PostgresListRouteHarness({
      schemaPrefix: "host_service_monitors",
      tables: ["Monitor", "MonitorLabel", "MonitorStatus"],
    });

    // The routes, as the app registers them.
    new MonitorAPI();

    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();
    const hostId: ObjectID = ObjectID.generate();
    const otherHostId: ObjectID = ObjectID.generate();
    // Reads every monitor.
    const memberId: ObjectID = ObjectID.generate();
    // Reads only the monitors with the label.
    const labelReaderId: ObjectID = ObjectID.generate();
    // Reads no monitor at all.
    const strangerId: ObjectID = ObjectID.generate();
    const labelId: ObjectID = ObjectID.generate();
    const monitorStatusId: ObjectID = ObjectID.generate();

    // The monitors that matter.
    const spoolerId: ObjectID = ObjectID.generate();
    const everyServiceLabelledId: ObjectID = ObjectID.generate();
    const spoolerPromQLId: ObjectID = ObjectID.generate();
    const unsurePromQLId: ObjectID = ObjectID.generate();
    const turnedOffId: ObjectID = ObjectID.generate();
    const otherHostSpoolerId: ObjectID = ObjectID.generate();
    const archivedId: ObjectID = ObjectID.generate();
    const otherProjectMonitorId: ObjectID = ObjectID.generate();
    const nginxId: ObjectID = ObjectID.generate();
    const unitFailedId: ObjectID = ObjectID.generate();

    const SPOOLER: HostServiceMonitorSubject = {
      kind: HostServiceKind.WindowsService,
      serviceName: "Spooler",
      hostId: hostId.toString(),
      hostIdentifier: "web-01",
    };

    const NGINX: HostServiceMonitorSubject = {
      kind: HostServiceKind.SystemdUnit,
      serviceName: "nginx.service",
      hostId: hostId.toString(),
      hostIdentifier: "web-01",
    };

    // A monitor's steps as the database stores them.
    const storedStepsOf: (step: MonitorStep) => string = (
      step: MonitorStep,
    ): string => {
      const monitorSteps: MonitorSteps = new MonitorSteps();
      monitorSteps.data = {
        monitorStepsInstanceArray: [step],
        defaultMonitorStatusId: monitorStatusId,
      };

      return JSON.stringify(MonitorSteps.toDatabaseJSON(monitorSteps.toJSON()));
    };

    // A host's recommended alert, as Recommendations saves it.
    const templateStep: (
      templateId: string,
      hostIdentifier: string,
    ) => MonitorStep = (
      templateId: string,
      hostIdentifier: string,
    ): MonitorStep => {
      return getHostAlertTemplateById(templateId)!.getMonitorStep({
        hostIdentifier,
        onlineMonitorStatusId: monitorStatusId,
        offlineMonitorStatusId: monitorStatusId,
        defaultIncidentSeverityId: ObjectID.generate(),
        defaultAlertSeverityId: ObjectID.generate(),
        monitorName: `${hostIdentifier} - ${templateId}`,
      });
    };

    // A Host monitor's step reading a service's state, as Create Monitor builds it.
    const serviceStep: (data: {
      metricName: string;
      attributes?: Record<string, string> | undefined;
      groupByAttributeKeys?: Array<string> | undefined;
      onHost?: ObjectID | undefined;
    }) => MonitorStep = (data: {
      metricName: string;
      attributes?: Record<string, string> | undefined;
      groupByAttributeKeys?: Array<string> | undefined;
      onHost?: ObjectID | undefined;
    }): MonitorStep => {
      const steps: MonitorSteps = new MonitorSteps();
      const step: MonitorStep = steps.data!.monitorStepsInstanceArray[0]!;

      step.setHostMonitor({
        ...buildHostMonitorConfig({
          hostIdentifier: data.onHost === otherHostId ? "web-02" : "web-01",
          metricName: data.metricName,
          metricAlias: "a",
          rollingTime: RollingTime.Past5Minutes,
          aggregationType: MetricsAggregationType.Max,
          ...(data.attributes ? { attributes: data.attributes } : {}),
          ...(data.groupByAttributeKeys
            ? { groupByAttributeKeys: data.groupByAttributeKeys }
            : {}),
        }),
        resourceId: (data.onHost || hostId).toString(),
      });

      return step;
    };

    const promQLStep: (promQLQuery: string) => MonitorStep = (
      promQLQuery: string,
    ): MonitorStep => {
      const steps: MonitorSteps = new MonitorSteps();
      const step: MonitorStep = steps.data!.monitorStepsInstanceArray[0]!;

      step.setMetricMonitor({
        queryLanguage: MetricMonitorQueryLanguage.PromQL,
        promQLQuery: promQLQuery,
        metricViewConfig: { queryConfigs: [], formulaConfigs: [] },
        rollingTime: RollingTime.Past5Minutes,
      });

      return step;
    };

    const insertMonitor: (data: {
      id: ObjectID;
      name: string;
      step: MonitorStep;
      monitorType?: MonitorType | undefined;
      inProject?: ObjectID | undefined;
      isLabelled?: boolean | undefined;
      isTurnedOff?: boolean | undefined;
      isArchived?: boolean | undefined;
    }) => Promise<void> = async (data: {
      id: ObjectID;
      name: string;
      step: MonitorStep;
      monitorType?: MonitorType | undefined;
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
          `monitor-${data.id.toString()}`,
          data.monitorType || MonitorType.Host,
          monitorStatusId.toString(),
          storedStepsOf(data.step),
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
    ) => Promise<HostServiceMonitorsAnswerJSON> = async (
      userId: ObjectID,
      body: JSONObject,
    ): Promise<HostServiceMonitorsAnswerJSON> => {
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
        `/monitor${HOST_SERVICE_MONITORS_PATH}`,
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

      return JSON.parse(
        JSON.stringify(call[2]),
      ) as HostServiceMonitorsAnswerJSON;
    };

    /*
     * What the page found before #12433: its read through the real list
     * route - the project's Host and Metrics monitors that are not
     * archived, with their steps, by name, as many as a list gives - and
     * its match in the browser. With what that read weighed.
     */
    const asThePageFoundThem: (
      userId: ObjectID,
      subject: HostServiceMonitorSubject,
    ) => Promise<{
      matches: Array<HostServiceMonitorMatchJSON>;
      bytes: number;
    }> = async (
      userId: ObjectID,
      subject: HostServiceMonitorSubject,
    ): Promise<{
      matches: Array<HostServiceMonitorMatchJSON>;
      bytes: number;
    }> => {
      const page: ListedPage<Monitor> = await harness.list<Monitor>({
        path: "/monitor",
        query: {
          monitorType: new Includes(HOST_SERVICE_MONITOR_TYPES),
          isArchived: false,
        },
        select: HOST_SERVICE_MONITOR_SELECT as unknown as JSONObject,
        sort: { name: SortOrder.Ascending },
        limit: LIMIT_PER_PROJECT,
        userId,
        projectId,
      });

      return {
        matches: findMonitorsWatchingHostService({
          monitors: page.rows,
          subject,
        }).map(
          (match: HostServiceMonitorMatch): HostServiceMonitorMatchJSON => {
            return {
              monitor: BaseModel.toJSON(match.monitor, Monitor),
              isForThisService: match.isForThisService,
              ...(match.doubt ? { doubt: match.doubt } : {}),
            };
          },
        ),
        bytes: bytesOf(BaseModel.toJSONArray(page.rows, Monitor)),
      };
    };

    beforeAll(async () => {
      await harness.setUp();

      await harness.insertProject(projectId, "Harbour logistics");
      await harness.insertProject(otherProjectId, "Another project");

      await harness.insertLabel({
        id: labelId,
        projectId: projectId,
        name: "Windows team",
      });

      await harness.insert("MonitorStatus", {
        _id: monitorStatusId,
        projectId,
        name: "Operational",
        slug: "operational",
        color: "#22c55e",
        priority: 1,
        isOperationalState: true,
        isOfflineState: false,
        version: 1,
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
       * 5,000 Host monitors of other hosts' CPU, each the High CPU
       * recommendation for its host, named to sort before any other - in
       * one statement, the host written into each one's steps.
       */
      await harness.query(
        `INSERT INTO "${harness.schema}"."Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
         SELECT gen_random_uuid(), 1, $1, 'a-' || lpad(i::text, 6, '0'), 'a-' || i || '-' || gen_random_uuid(), $2, $3, replace($4, '__HOST__', 'host-' || i)::jsonb
         FROM generate_series(1, $5) AS i`,
        [
          projectId.toString(),
          MonitorType.Host,
          monitorStatusId.toString(),
          storedStepsOf(templateStep("host-high-cpu", "__HOST__")),
          OTHER_HOST_MONITORS,
        ],
      );

      // PromQL of another metric: candidates, read and matched, never answered.
      await harness.query(
        `INSERT INTO "${harness.schema}"."Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
         SELECT gen_random_uuid(), 1, $1, 'b-' || lpad(i::text, 6, '0'), 'b-' || i || '-' || gen_random_uuid(), $2, $3, $4::jsonb
         FROM generate_series(1, $5) AS i`,
        [
          projectId.toString(),
          MonitorType.Metrics,
          monitorStatusId.toString(),
          storedStepsOf(
            promQLStep('system_cpu_utilization{name="Spooler"} > 0.9'),
          ),
          OTHER_PROMQL_MONITORS,
        ],
      );

      // Past them: the services' own.
      await insertMonitor({
        id: spoolerId,
        name: "zz-Spooler on web-01",
        step: serviceStep({
          metricName: "windows.service.status",
          attributes: { name: "Spooler" },
        }),
      });
      await insertMonitor({
        id: everyServiceLabelledId,
        name: "zz-Every service on web-01",
        step: serviceStep({
          metricName: "windows.service.status",
          groupByAttributeKeys: ["name"],
        }),
        isLabelled: true,
      });
      await insertMonitor({
        id: spoolerPromQLId,
        name: "zz-Spooler, in PromQL",
        step: promQLStep('windows_service_status{name="Spooler"} != 4'),
        monitorType: MonitorType.Metrics,
      });
      await insertMonitor({
        id: unsurePromQLId,
        name: "zz-Spooler, started automatically",
        step: promQLStep(
          'windows_service_status{name="Spooler", startup_mode="auto_start"} != 4',
        ),
        monitorType: MonitorType.Metrics,
      });
      // Turned off: listed, and the card says so.
      await insertMonitor({
        id: turnedOffId,
        name: "zz-Spooler, turned off",
        step: serviceStep({
          metricName: "windows.service.status",
          attributes: { name: "Spooler" },
        }),
        isTurnedOff: true,
      });
      // Another host's Spooler: read, not answered.
      await insertMonitor({
        id: otherHostSpoolerId,
        name: "zz-Spooler on web-02",
        step: serviceStep({
          metricName: "windows.service.status",
          attributes: { name: "Spooler" },
          onHost: otherHostId,
        }),
      });
      // Archived, and another project's: never read.
      await insertMonitor({
        id: archivedId,
        name: "zz-Spooler, archived",
        step: serviceStep({
          metricName: "windows.service.status",
          attributes: { name: "Spooler" },
        }),
        isArchived: true,
      });
      await insertMonitor({
        id: otherProjectMonitorId,
        name: "zz-Spooler, another project's",
        step: serviceStep({
          metricName: "windows.service.status",
          attributes: { name: "Spooler" },
        }),
        inProject: otherProjectId,
      });
      // A unit's.
      await insertMonitor({
        id: nginxId,
        name: "zz-nginx on web-01",
        step: serviceStep({
          metricName: "systemd.unit.state",
          attributes: {
            "resource.systemd.unit.name": "nginx.service",
            "systemd.unit.active_state": "active",
          },
        }),
      });
      await insertMonitor({
        id: unitFailedId,
        name: "zz-web-01 - Systemd Unit Failed",
        step: templateStep("host-systemd-unit-failed", "web-01"),
      });

      await harness.analyze("Monitor");
    }, 240000);

    afterAll(async () => {
      await harness.tearDown();
    });

    test("a Windows service's monitors past the project's first 5,000 are what the page's read and match found, in a few KB", async () => {
      const answer: HostServiceMonitorsAnswerJSON = await askAs(
        memberId,
        SPOOLER as unknown as JSONObject,
      );
      const page: {
        matches: Array<HostServiceMonitorMatchJSON>;
        bytes: number;
      } = await asThePageFoundThem(memberId, SPOOLER);

      // In the order Postgres sorts the names, as the page's read was.
      expect(saidOf(answer.matches)).toEqual(saidOf(page.matches));
      expect(byName(saidOf(answer.matches))).toEqual([
        {
          id: everyServiceLabelledId.toString(),
          name: "zz-Every service on web-01",
          isForThisService: false,
          uncertainLabels: null,
          status: "Operational",
          isTurnedOff: false,
        },
        {
          id: spoolerId.toString(),
          name: "zz-Spooler on web-01",
          isForThisService: true,
          uncertainLabels: null,
          status: "Operational",
          isTurnedOff: false,
        },
        {
          id: spoolerPromQLId.toString(),
          name: "zz-Spooler, in PromQL",
          isForThisService: true,
          uncertainLabels: null,
          status: "Operational",
          isTurnedOff: false,
        },
        {
          id: unsurePromQLId.toString(),
          name: "zz-Spooler, started automatically",
          isForThisService: true,
          uncertainLabels: ["startup_mode"],
          status: "Operational",
          isTurnedOff: false,
        },
        {
          id: turnedOffId.toString(),
          name: "zz-Spooler, turned off",
          isForThisService: true,
          uncertainLabels: null,
          status: "Operational",
          isTurnedOff: true,
        },
      ]);

      // No step leaves the server; the page's read carried every monitor's.
      for (const match of answer.matches) {
        expect(match.monitor).not.toHaveProperty("monitorSteps");
      }
      expect(bytesOf(answer)).toBeLessThan(MOST_ANSWER_BYTES);
      expect(page.bytes).toBeGreaterThan(1000 * bytesOf(answer));
    }, 120000);

    test("a systemd unit's monitors are what the page's read and match found", async () => {
      const answer: HostServiceMonitorsAnswerJSON = await askAs(
        memberId,
        NGINX as unknown as JSONObject,
      );

      expect(saidOf(answer.matches)).toEqual(
        saidOf((await asThePageFoundThem(memberId, NGINX)).matches),
      );
      expect(
        answer.matches.map((match: HostServiceMonitorMatchJSON): string => {
          return String(match.monitor["name"]);
        }),
      ).toEqual(["zz-nginx on web-01", "zz-web-01 - Systemd Unit Failed"]);
    }, 120000);

    test("only the monitors whose stored steps name the state metric or are PromQL are read - never the 5,000 others, an archived one or another project's", async () => {
      const findBy: SpyInstance<typeof MonitorService.findBy> = jest.spyOn(
        MonitorService,
        "findBy",
      );

      try {
        await askAs(memberId, SPOOLER as unknown as JSONObject);

        const read: Array<Monitor> = [];

        for (const result of findBy.mock.results) {
          read.push(...((await result.value) as Array<Monitor>));
        }

        const readIds: Set<string> = new Set(
          read.map((monitor: Monitor): string => {
            return monitor.id!.toString();
          }),
        );

        expect(read).toHaveLength(6 + OTHER_PROMQL_MONITORS);
        for (const id of [
          spoolerId,
          everyServiceLabelledId,
          spoolerPromQLId,
          unsurePromQLId,
          turnedOffId,
          otherHostSpoolerId,
        ]) {
          expect(readIds.has(id.toString())).toBe(true);
        }
        for (const id of [archivedId, otherProjectMonitorId, nginxId]) {
          expect(readIds.has(id.toString())).toBe(false);
        }
      } finally {
        findBy.mockRestore();
      }
    }, 120000);

    test("a member whose team reads only the labelled monitors is answered from those alone, as their list was", async () => {
      const answer: HostServiceMonitorsAnswerJSON = await askAs(
        labelReaderId,
        SPOOLER as unknown as JSONObject,
      );

      expect(saidOf(answer.matches)).toEqual(
        saidOf((await asThePageFoundThem(labelReaderId, SPOOLER)).matches),
      );
      expect(
        answer.matches.map((match: HostServiceMonitorMatchJSON): string => {
          return String(match.monitor["_id"]);
        }),
      ).toEqual([everyServiceLabelledId.toString()]);
    }, 120000);

    test("another service on the host: only the monitor of every service watches it", async () => {
      const answer: HostServiceMonitorsAnswerJSON = await askAs(memberId, {
        ...(SPOOLER as unknown as JSONObject),
        serviceName: "W3SVC",
      });

      expect(
        answer.matches.map(
          (match: HostServiceMonitorMatchJSON): [string, boolean] => {
            return [String(match.monitor["name"]), match.isForThisService];
          },
        ),
      ).toEqual([["zz-Every service on web-01", false]]);
    }, 120000);

    test("a request that names no service is refused, saying what is wrong", async () => {
      await expect(
        askAs(memberId, { ...(SPOOLER as unknown as JSONObject), kind: "Mac" }),
      ).rejects.toBeInstanceOf(BadDataException);
    });

    test("a member who may not read monitors is refused", async () => {
      await expect(
        askAs(strangerId, SPOOLER as unknown as JSONObject),
      ).rejects.toThrow(
        "You do not have permission to read this project's monitors.",
      );
    });
  },
);
