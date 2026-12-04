import { mockRouter } from "./Helpers";
import PostgresListRouteHarness from "./PostgresListRouteHarness";
import MonitorAPI from "../../../Server/API/MonitorAPI";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import {
  MONITOR_SERIES_OPEN_RECORDS_PATH,
  MonitorSeriesOpenRecordJSON,
} from "../../../Types/Monitor/MonitorSeriesOpenRecords";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import MetricSeriesFingerprint from "../../../Utils/Metrics/MetricSeriesFingerprint";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * THE OPEN RECORDS OF A GROUPED MONITOR'S LISTED SERIES, A RECORD THAT
 * STANDS FOR MANY OF THEM INCLUDED, THROUGH THE REAL SERVER (#12680).
 *
 * One evaluation opens records of their own for at most 50 series of a
 * criteria, and one more that stands for the rest, keeping their
 * fingerprints in rolledUpSeriesFingerprints (#12327). The Series card read
 * the open records by their own series alone, so a series that such a
 * record stood for showed none. It asks POST /monitor/series-open-records
 * now, which finds the records that stand for a listed series in Postgres
 * (a jsonb list, thousands long) and answers only the listed series each
 * holds.
 *
 * On migrated Postgres, through MonitorAPI's route and the user middleware
 * that builds each member's permissions from the tables: a member who reads
 * every incident and alert, one whose team reads only the incidents with a
 * label, and one who reads alerts alone.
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

// A pod's series, as an evaluation fingerprints it: 16 hex characters.
const fingerprintOf: (pod: number) => string = (pod: number): string => {
  return MetricSeriesFingerprint.computeFingerprint({ pod: `pod-${pod}` });
};

// The fingerprints of the pods from `from` to `to`, as a record keeps them.
const podsFrom: (from: number, to: number) => Array<string> = (
  from: number,
  to: number,
): Array<string> => {
  const fingerprints: Array<string> = [];

  for (let pod: number = from; pod <= to; pod++) {
    fingerprints.push(fingerprintOf(pod));
  }

  return fingerprints;
};

describePostgres(
  "The open records of a monitor's listed series, those standing for many included, through the real server (#12680)",
  () => {
    const harness: PostgresListRouteHarness = new PostgresListRouteHarness({
      schemaPrefix: "series_open_records",
      tables: [
        "Monitor",
        "Incident",
        "IncidentMonitor",
        "IncidentLabel",
        "IncidentState",
        "Alert",
        "AlertState",
      ],
    });

    // The routes, as the app registers them.
    new MonitorAPI();

    const projectId: ObjectID = ObjectID.generate();
    const otherProjectId: ObjectID = ObjectID.generate();
    // Reads every incident and alert.
    const memberId: ObjectID = ObjectID.generate();
    // Reads only the incidents with the label.
    const labelReaderId: ObjectID = ObjectID.generate();
    // Reads alerts, and no incident.
    const alertReaderId: ObjectID = ObjectID.generate();
    const labelId: ObjectID = ObjectID.generate();
    const monitorStatusId: ObjectID = ObjectID.generate();
    const severityId: ObjectID = ObjectID.generate();

    const monitorId: ObjectID = ObjectID.generate();
    const otherMonitorId: ObjectID = ObjectID.generate();

    const incidentStates: {
      identified: ObjectID;
      acknowledged: ObjectID;
      resolved: ObjectID;
    } = {
      identified: ObjectID.generate(),
      acknowledged: ObjectID.generate(),
      resolved: ObjectID.generate(),
    };
    const alertStates: {
      identified: ObjectID;
      resolved: ObjectID;
    } = {
      identified: ObjectID.generate(),
      resolved: ObjectID.generate(),
    };

    // The records that matter.
    const ownIncidentId: ObjectID = ObjectID.generate();
    const standingForRestId: ObjectID = ObjectID.generate();
    const acknowledgedStandingId: ObjectID = ObjectID.generate();
    const resolvedStandingId: ObjectID = ObjectID.generate();
    const otherMonitorStandingId: ObjectID = ObjectID.generate();
    const otherProjectStandingId: ObjectID = ObjectID.generate();
    const labelledStandingId: ObjectID = ObjectID.generate();
    const notAListId: ObjectID = ObjectID.generate();
    const ownAlertId: ObjectID = ObjectID.generate();
    const standingAlertId: ObjectID = ObjectID.generate();

    // The pods the card lists.
    const LISTED: Array<string> = [
      fingerprintOf(1),
      fingerprintOf(2),
      fingerprintOf(51),
      fingerprintOf(52),
      fingerprintOf(3001),
      fingerprintOf(3049),
      fingerprintOf(9999),
    ];

    const insertIncident: (data: {
      id: ObjectID;
      number: number;
      minute: number;
      stateId?: ObjectID | undefined;
      monitor?: ObjectID | undefined;
      inProject?: ObjectID | undefined;
      seriesFingerprint?: string | undefined;
      standsFor?: unknown;
      isLabelled?: boolean | undefined;
    }) => Promise<void> = async (data: {
      id: ObjectID;
      number: number;
      minute: number;
      stateId?: ObjectID | undefined;
      monitor?: ObjectID | undefined;
      inProject?: ObjectID | undefined;
      seriesFingerprint?: string | undefined;
      standsFor?: unknown;
      isLabelled?: boolean | undefined;
    }): Promise<void> => {
      await harness.insert("Incident", {
        _id: data.id,
        version: 1,
        projectId: data.inProject || projectId,
        title: `Incident ${data.number}`,
        slug: `incident-${data.id.toString()}`,
        currentIncidentStateId: data.stateId || incidentStates.identified,
        incidentSeverityId: severityId,
        isPrivate: false,
        incidentNumber: data.number,
        incidentNumberWithPrefix: `INC-${data.number}`,
        createdAt: new Date(Date.UTC(2026, 11, 4, 9, data.minute)),
        seriesFingerprint:
          data.seriesFingerprint ||
          `${MetricSeriesFingerprint.RollupFingerprintPrefix}${data.id.toString()}`,
        rolledUpSeriesFingerprints:
          data.standsFor === undefined ? null : JSON.stringify(data.standsFor),
      });

      await harness.insert("IncidentMonitor", {
        incidentId: data.id,
        monitorId: data.monitor || monitorId,
      });

      if (data.isLabelled) {
        await harness.insert("IncidentLabel", {
          incidentId: data.id,
          labelId: labelId,
        });
      }
    };

    const insertAlert: (data: {
      id: ObjectID;
      number: number;
      minute: number;
      seriesFingerprint?: string | undefined;
      standsFor?: Array<string> | undefined;
    }) => Promise<void> = async (data: {
      id: ObjectID;
      number: number;
      minute: number;
      seriesFingerprint?: string | undefined;
      standsFor?: Array<string> | undefined;
    }): Promise<void> => {
      await harness.insert("Alert", {
        _id: data.id,
        version: 1,
        projectId: projectId,
        title: `Alert ${data.number}`,
        currentAlertStateId: alertStates.identified,
        alertSeverityId: severityId,
        monitorId: monitorId,
        isPrivate: false,
        alertNumber: data.number,
        createdAt: new Date(Date.UTC(2026, 11, 4, 9, data.minute)),
        seriesFingerprint:
          data.seriesFingerprint ||
          `${MetricSeriesFingerprint.RollupFingerprintPrefix}${data.id.toString()}`,
        rolledUpSeriesFingerprints: data.standsFor
          ? JSON.stringify(data.standsFor)
          : null,
      });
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
    ) => Promise<Array<MonitorSeriesOpenRecordJSON>> = async (
      userId: ObjectID,
      body: JSONObject,
    ): Promise<Array<MonitorSeriesOpenRecordJSON>> => {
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
        `/monitor${MONITOR_SERIES_OPEN_RECORDS_PATH}`,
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
          records: Array<MonitorSeriesOpenRecordJSON>;
        }
      ).records;
    };

    const ask: (
      userId: ObjectID,
      kind: "Incident" | "Alert",
    ) => Promise<Array<MonitorSeriesOpenRecordJSON>> = async (
      userId: ObjectID,
      kind: "Incident" | "Alert",
    ): Promise<Array<MonitorSeriesOpenRecordJSON>> => {
      return await askAs(userId, {
        monitorId: monitorId.toString(),
        kind,
        fingerprints: LISTED,
      });
    };

    beforeAll(async () => {
      await harness.setUp();

      await harness.insertProject(projectId, "Harbour logistics");
      await harness.insertProject(otherProjectId, "Another project");

      await harness.insertLabel({
        id: labelId,
        projectId: projectId,
        name: "Payments",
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
        permission: Permission.ReadProjectIncident,
        labelIds: [labelId],
      });
      await harness.insertMember({
        userId: alertReaderId,
        projectId: projectId,
        teamId: ObjectID.generate(),
        permission: Permission.ReadAlert,
      });

      for (const [id, name, order, isResolved] of [
        [incidentStates.identified, "Identified", 1, false],
        [incidentStates.acknowledged, "Acknowledged", 2, false],
        [incidentStates.resolved, "Resolved", 3, true],
      ] as Array<[ObjectID, string, number, boolean]>) {
        await harness.insert("IncidentState", {
          _id: id,
          projectId: projectId,
          name: name,
          slug: id.toString(),
          color: "#000000",
          order: order,
          isCreatedState: order === 1,
          isAcknowledgedState: order === 2,
          isResolvedState: isResolved,
          version: 1,
        });
      }

      for (const [id, name, order, isResolved] of [
        [alertStates.identified, "Identified", 1, false],
        [alertStates.resolved, "Resolved", 2, true],
      ] as Array<[ObjectID, string, number, boolean]>) {
        await harness.insert("AlertState", {
          _id: id,
          projectId: projectId,
          name: name,
          color: "#000000",
          order: order,
          isCreatedState: order === 1,
          isAcknowledgedState: false,
          isResolvedState: isResolved,
          version: 1,
        });
      }

      for (const [id, name, inProject] of [
        [monitorId, "pods", projectId],
        [otherMonitorId, "other pods", projectId],
      ] as Array<[ObjectID, string, ObjectID]>) {
        await harness.insert("Monitor", {
          _id: id,
          version: 1,
          projectId: inProject,
          name: name,
          slug: `${name.replace(/ /g, "-")}-${id.toString()}`,
          monitorType: "Metrics",
          currentMonitorStatusId: monitorStatusId,
          isArchived: false,
        });
      }

      // Pod 1's own incident, from the evaluation that held the rest back.
      await insertIncident({
        id: ownIncidentId,
        number: 1,
        minute: 1,
        seriesFingerprint: fingerprintOf(1),
      });
      // It stands for pods 51 to 3,050: 3,000 series.
      await insertIncident({
        id: standingForRestId,
        number: 2,
        minute: 2,
        standsFor: podsFrom(51, 3050),
      });
      // Acknowledged is open too: it stands for pod 3,049 and pod 2.
      await insertIncident({
        id: acknowledgedStandingId,
        number: 3,
        minute: 3,
        stateId: incidentStates.acknowledged,
        standsFor: [fingerprintOf(3049), fingerprintOf(2)],
      });
      // Resolved: it stands for no one any more, whichever it held.
      await insertIncident({
        id: resolvedStandingId,
        number: 4,
        minute: 4,
        stateId: incidentStates.resolved,
        standsFor: podsFrom(1, 5000),
      });
      // Another monitor's, for the same pods.
      await insertIncident({
        id: otherMonitorStandingId,
        number: 5,
        minute: 5,
        monitor: otherMonitorId,
        standsFor: podsFrom(1, 100),
      });
      // Another project's, written against this monitor: never this project's answer.
      await insertIncident({
        id: otherProjectStandingId,
        number: 6,
        minute: 6,
        inProject: otherProjectId,
        standsFor: podsFrom(1, 100),
      });
      // Labelled Payments: it stands for pods 52 and 3,001.
      await insertIncident({
        id: labelledStandingId,
        number: 7,
        minute: 7,
        standsFor: [fingerprintOf(3001), fingerprintOf(52)],
        isLabelled: true,
      });
      // A list that is no list: matches nothing, and fails nothing.
      await insertIncident({
        id: notAListId,
        number: 8,
        minute: 8,
        standsFor: { [fingerprintOf(1)]: true },
      });

      await insertAlert({
        id: ownAlertId,
        number: 21,
        minute: 1,
        seriesFingerprint: fingerprintOf(2),
      });
      await insertAlert({
        id: standingAlertId,
        number: 22,
        minute: 2,
        standsFor: podsFrom(51, 60),
      });

      await harness.analyze("Incident");
      await harness.analyze("Alert");
    }, 240000);

    afterAll(async () => {
      await harness.tearDown();
    });

    test("each open incident is answered with the listed pods it is open for: its own, or those of the thousands it stands for that are listed", async () => {
      expect(await ask(memberId, "Incident")).toEqual([
        {
          _id: labelledStandingId.toString(),
          number: "INC-7",
          fingerprints: [fingerprintOf(52), fingerprintOf(3001)],
        },
        {
          _id: acknowledgedStandingId.toString(),
          number: "INC-3",
          fingerprints: [fingerprintOf(2), fingerprintOf(3049)],
        },
        {
          _id: standingForRestId.toString(),
          number: "INC-2",
          fingerprints: [
            fingerprintOf(51),
            fingerprintOf(52),
            fingerprintOf(3001),
            fingerprintOf(3049),
          ],
        },
        {
          _id: ownIncidentId.toString(),
          number: "INC-1",
          fingerprints: [fingerprintOf(1)],
        },
      ]);
    });

    test("the answer carries the listed pods alone, never a record's whole list", async () => {
      const answered: string = JSON.stringify(await ask(memberId, "Incident"));

      // The 3,000 fingerprints of the record standing for the rest are 57 KB.
      expect(JSON.stringify(podsFrom(51, 3050)).length).toBeGreaterThan(55_000);
      expect(answered.length).toBeLessThan(1_000);
    });

    test("alerts too: the one standing for the rest, and a pod's own", async () => {
      expect(await ask(memberId, "Alert")).toEqual([
        {
          _id: standingAlertId.toString(),
          number: "#22",
          fingerprints: [fingerprintOf(51), fingerprintOf(52)],
        },
        {
          _id: ownAlertId.toString(),
          number: "#21",
          fingerprints: [fingerprintOf(2)],
        },
      ]);
    });

    test("a member whose team reads only the labelled incidents is answered from those alone", async () => {
      expect(await ask(labelReaderId, "Incident")).toEqual([
        {
          _id: labelledStandingId.toString(),
          number: "INC-7",
          fingerprints: [fingerprintOf(52), fingerprintOf(3001)],
        },
      ]);
    });

    test("a member who reads alerts alone is refused the incidents, and answered the alerts", async () => {
      await expect(ask(alertReaderId, "Incident")).rejects.toThrow(
        "You do not have permission to read this project's incidents.",
      );

      expect(
        (await ask(alertReaderId, "Alert")).map(
          (record: MonitorSeriesOpenRecordJSON): string => {
            return record.number;
          },
        ),
      ).toEqual(["#22", "#21"]);
    });

    test("series no record is open for: nothing", async () => {
      expect(
        await askAs(memberId, {
          monitorId: monitorId.toString(),
          kind: "Incident",
          fingerprints: [fingerprintOf(9999), fingerprintOf(5001)],
        }),
      ).toEqual([]);
    });

    test("a request that names no monitor is refused, saying what is wrong", async () => {
      await expect(
        askAs(memberId, { kind: "Incident", fingerprints: LISTED }),
      ).rejects.toBeInstanceOf(BadDataException);
    });
  },
);
