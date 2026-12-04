import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";
import {
  HOME_OVERVIEW_PART_READS,
  HOME_OVERVIEW_SIGNAL_READS,
  HOME_OVERVIEW_TOTAL_READS,
  readDashboardHomeOverview,
  readPage,
} from "../../../Server/API/DashboardHomeOverviewAPI";
import DataObservabilityAPI, {
  DataObservabilityAttentionState,
} from "../../../Server/API/DataObservabilityAPI";
import DataObservabilityReadScope from "../../../Server/Utils/DataObservability/DataObservabilityReadScope";
import ReadReplicaRouting from "../../../Server/Infrastructure/Postgres/ReadReplicaRouting";
import AIInsightService from "../../../Server/Services/AIInsightService";
import AlertService from "../../../Server/Services/AlertService";
import AlertStateService from "../../../Server/Services/AlertStateService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import DataSecurityIssueService from "../../../Server/Services/DataSecurityIssueService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import MonitorService from "../../../Server/Services/MonitorService";
import ScheduledMaintenanceService from "../../../Server/Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "../../../Server/Services/ScheduledMaintenanceStateService";
import SecurityCaseService from "../../../Server/Services/SecurityCaseService";
import SecurityCaseStatusService from "../../../Server/Services/SecurityCaseStatusService";
import SecurityPlaybookRunService from "../../../Server/Services/SecurityPlaybookRunService";
import ServiceLevelObjectiveService from "../../../Server/Services/ServiceLevelObjectiveService";
import TelemetryExceptionService from "../../../Server/Services/TelemetryExceptionService";
import logger from "../../../Server/Utils/Logger";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AIInsight from "../../../Models/DatabaseModels/AIInsight";
import Alert from "../../../Models/DatabaseModels/Alert";
import DataSecurityIssue from "../../../Models/DatabaseModels/DataSecurityIssue";
import Incident from "../../../Models/DatabaseModels/Incident";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import SecurityCase from "../../../Models/DatabaseModels/SecurityCase";
import SecurityCaseStatus from "../../../Models/DatabaseModels/SecurityCaseStatus";
import SecurityPlaybookRun from "../../../Models/DatabaseModels/SecurityPlaybookRun";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import TelemetryException from "../../../Models/DatabaseModels/TelemetryException";
import AIInsightStatus from "../../../Types/AI/AIInsightStatus";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../../Types/BaseDatabase/Includes";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  DashboardHomeOverviewResponse,
  DashboardHomeOverviewSignalJSON,
  getHomeOverviewSignalsOf,
  HOME_ATTENTION_LIST_LIMIT,
  HOME_OVERVIEW_PARTS,
  HOME_OVERVIEW_SIGNAL_GRACE_IN_MS,
  HOME_OVERVIEW_SIGNAL_PRODUCTS,
  HOME_OVERVIEW_SIGNALS,
  HOME_OVERVIEW_TOTALS,
  HomeOverviewPart,
  HomeOverviewSignal,
  HomeOverviewTotal,
  readDashboardHomeOverviewRequest,
} from "../../../Types/Dashboard/DashboardHomeOverview";
import {
  DataAttentionItem,
  DataAttentionKind,
} from "../../../Types/DataObservability/DataObservabilityAttention";
import DataSecurityIssueStatus from "../../../Types/DataSecurity/DataSecurityIssueStatus";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import PositiveNumber from "../../../Types/PositiveNumber";
import ProductKey from "../../../Types/Product/ProductKey";
import SecurityPlaybookRunStatus from "../../../Types/SecurityPlaybook/SecurityPlaybookRunStatus";
import SloStatus, {
  SLO_STATUSES_AT_RISK,
} from "../../../Types/ServiceLevelObjective/SloStatus";
import UserType from "../../../Types/UserType";
import NotOperationalMonitorQuery from "../../../Utils/Monitor/NotOperationalMonitorQuery";

/*
 * HOME'S OPEN WORK, READ ON THE SERVER IN ONE REQUEST (#12710).
 *
 * The Dashboard's Home sent 7 to 10 requests for its batch: a list per
 * part, a count per total, and the incident, alert and maintenance state
 * lists. DashboardHomeOverviewAPI reads what one request names - each part
 * exactly as Home's list of it read it, with the reader's own permissions,
 * its states resolved here - and these tests hold it to that: the query,
 * columns, order and first rows of every part, the props every read is made
 * with (the reader's, in the project asked for, never as root, never across
 * projects), the states, the totals, and the rules BaseAPI's get-list reads
 * a page and its count by (parallel only where the service allows it, the
 * read replica where it may serve).
 */

const USER_ID: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OPEN_INCIDENT_STATE: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const ACKNOWLEDGED_INCIDENT_STATE: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333334",
);
const OPEN_ALERT_STATE: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const ONGOING_MAINTENANCE_STATE: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);

function readerProps(
  overrides: Partial<DatabaseCommonInteractionProps> = {},
): DatabaseCommonInteractionProps {
  return {
    userId: USER_ID,
    userType: UserType.User,
    tenantId: PROJECT_ID,
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: {
        projectId: PROJECT_ID,
        permissions: [
          {
            permission: Permission.ProjectMember,
            labelIds: [],
            _type: "UserPermission" as const,
          },
        ],
        _type: "UserTenantAccessPermission" as const,
      },
    },
    ...overrides,
  };
}

function rows<TModel extends BaseModel>(
  modelType: { new (): TModel },
  values: Array<Record<string, unknown>>,
): Array<TModel> {
  return values.map((value: Record<string, unknown>): TModel => {
    return Object.assign(new modelType(), value);
  });
}

// What each read was asked, by the service it went to.
interface ReadCall {
  query?: JSONObject;
  select?: JSONObject;
  sort?: JSONObject;
  limit?: number;
  skip?: number;
  props?: DatabaseCommonInteractionProps;
  useReadReplica?: boolean;
}

function callsOf(spy: SpyInstance): Array<ReadCall> {
  return spy.mock.calls.map((call: Array<unknown>): ReadCall => {
    return call[0] as ReadCall;
  });
}

type FindBySpy = SpyInstance;
type CountBySpy = SpyInstance;

interface ServiceSpies {
  findBy: FindBySpy;
  countBy: CountBySpy;
}

function spyOnService<TModel extends BaseModel>(
  service: DatabaseService<TModel>,
  found: Array<TModel>,
  count: number,
): ServiceSpies {
  return {
    findBy: jest
      .spyOn(service, "findBy")
      .mockResolvedValue(found as never) as unknown as FindBySpy,
    countBy: jest
      .spyOn(service, "countBy")
      .mockResolvedValue(
        new PositiveNumber(count) as never,
      ) as unknown as CountBySpy,
  };
}

let incidents: ServiceSpies;
let alerts: ServiceSpies;
let monitors: ServiceSpies;
let maintenance: ServiceSpies;
let slos: ServiceSpies;
let incidentStates: SpyInstance;
let alertStates: SpyInstance;
let maintenanceStates: SpyInstance;

beforeEach(() => {
  jest.restoreAllMocks();

  incidents = spyOnService<Incident>(
    IncidentService,
    rows(Incident, [
      { _id: "65f000000000000000000001", title: "Checkout is down" },
      { _id: "65f000000000000000000002", title: "Login is slow" },
    ]),
    7,
  );
  alerts = spyOnService<Alert>(
    AlertService,
    rows(Alert, [{ _id: "65f000000000000000000011", title: "CPU at 95%" }]),
    1,
  );
  monitors = spyOnService<Monitor>(
    MonitorService,
    rows(Monitor, [{ _id: "65f000000000000000000021", name: "API" }]),
    3,
  );
  maintenance = spyOnService<ScheduledMaintenance>(
    ScheduledMaintenanceService,
    [],
    0,
  );
  slos = spyOnService<ServiceLevelObjective>(
    ServiceLevelObjectiveService,
    rows(ServiceLevelObjective, [
      {
        _id: "65f000000000000000000041",
        name: "Checkout availability",
        sloStatus: SloStatus.AtRisk,
      },
    ]),
    2,
  );

  incidentStates = jest
    .spyOn(IncidentStateService, "getUnresolvedIncidentStateIds")
    .mockResolvedValue([
      OPEN_INCIDENT_STATE,
      ACKNOWLEDGED_INCIDENT_STATE,
    ]) as unknown as SpyInstance;
  alertStates = jest
    .spyOn(AlertStateService, "getUnresolvedAlertStateIds")
    .mockResolvedValue([OPEN_ALERT_STATE]) as unknown as SpyInstance;
  maintenanceStates = jest
    .spyOn(
      ScheduledMaintenanceStateService,
      "getInProgressScheduledMaintenanceStateIds",
    )
    .mockResolvedValue([ONGOING_MAINTENANCE_STATE]) as unknown as SpyInstance;

  // No read replica: every read is the primary's, as on most installations.
  jest.spyOn(ReadReplicaRouting, "hasReadReplica").mockReturnValue(false);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("what a request asks for", () => {
  test("its parts and totals, each once, in Home's own order", () => {
    expect(
      readDashboardHomeOverviewRequest({
        parts: ["slosNeedingAttention", "activeIncidents", "activeIncidents"],
        totals: ["totalSlos", "totalMonitors"],
      }),
    ).toEqual({
      request: {
        parts: [
          HomeOverviewPart.ActiveIncidents,
          HomeOverviewPart.SlosNeedingAttention,
        ],
        totals: [HomeOverviewTotal.TotalMonitors, HomeOverviewTotal.TotalSlos],
        signals: [],
      },
      unknownNames: [],
    });
  });

  test("nothing asked, nothing read", () => {
    expect(readDashboardHomeOverviewRequest({})).toEqual({
      request: { parts: [], totals: [], signals: [] },
      unknownNames: [],
    });
    expect(readDashboardHomeOverviewRequest(undefined)).toEqual({
      request: { parts: [], totals: [], signals: [] },
      unknownNames: [],
    });
  });

  test("a name it does not know is said, never skipped, so no part is shown as nothing open", () => {
    expect(
      readDashboardHomeOverviewRequest({
        parts: ["activeIncidents", "openEpisodes"],
        totals: "totalMonitors",
      }).unknownNames,
    ).toEqual(["totalMonitors", "openEpisodes"]);
  });

  test("the parts and totals are the ones Home shows", () => {
    expect([...HOME_OVERVIEW_PARTS]).toEqual([
      "activeIncidents",
      "activeAlerts",
      "notOperationalMonitors",
      "ongoingMaintenance",
      "slosNeedingAttention",
    ]);
    expect([...HOME_OVERVIEW_TOTALS]).toEqual(["totalMonitors", "totalSlos"]);
    expect(Object.keys(HOME_OVERVIEW_PART_READS).sort()).toEqual(
      [...HOME_OVERVIEW_PARTS].sort(),
    );
    expect(Object.keys(HOME_OVERVIEW_TOTAL_READS).sort()).toEqual(
      [...HOME_OVERVIEW_TOTALS].sort(),
    );
    expect(HOME_ATTENTION_LIST_LIMIT).toBe(5);
  });
});

describe("the whole batch, in one request", () => {
  test("every part answers its first rows and how many match, and both totals their number", async () => {
    // A part's count and its total share the service's countBy, at once.
    monitors.countBy.mockImplementation((async (read: ReadCall) => {
      return new PositiveNumber(
        (read.query as JSONObject)["currentMonitorStatus"] ? 3 : 40,
      );
    }) as never);
    slos.countBy.mockImplementation((async (read: ReadCall) => {
      return new PositiveNumber(
        (read.query as JSONObject)["sloStatus"] ? 2 : 6,
      );
    }) as never);

    const answer: DashboardHomeOverviewResponse =
      await readDashboardHomeOverview({
        props: readerProps(),
        request: {
          parts: [...HOME_OVERVIEW_PARTS],
          totals: [...HOME_OVERVIEW_TOTALS],
        },
      });

    expect(answer.activeIncidents?.count).toBe(7);
    expect(
      BaseModel.fromJSONArray(answer.activeIncidents!.items, Incident).map(
        (incident: Incident): string => {
          return incident.title || "";
        },
      ),
    ).toEqual(["Checkout is down", "Login is slow"]);
    expect(answer.activeAlerts?.count).toBe(1);
    expect(answer.notOperationalMonitors?.count).toBe(3);
    expect(answer.ongoingMaintenance).toEqual({ items: [], count: 0 });
    expect(answer.slosNeedingAttention?.count).toBe(2);
    expect(answer.totalMonitors).toBe(40);
    expect(answer.totalSlos).toBe(6);
    expect(Object.keys(answer).sort()).toEqual(
      [...HOME_OVERVIEW_PARTS, ...HOME_OVERVIEW_TOTALS].sort(),
    );
  });

  test("every read is the reader's own, in the project asked for: never as root, never across projects", async () => {
    await readDashboardHomeOverview({
      props: readerProps({ isMultiTenantRequest: true }),
      request: {
        parts: [...HOME_OVERVIEW_PARTS],
        totals: [...HOME_OVERVIEW_TOTALS],
      },
    });

    const everyRead: Array<ReadCall> = [
      ...callsOf(incidents.findBy),
      ...callsOf(incidents.countBy),
      ...callsOf(alerts.findBy),
      ...callsOf(alerts.countBy),
      ...callsOf(monitors.findBy),
      ...callsOf(monitors.countBy),
      ...callsOf(maintenance.findBy),
      ...callsOf(maintenance.countBy),
      ...callsOf(slos.findBy),
      ...callsOf(slos.countBy),
    ];

    // Every part's list and count, and both totals.
    expect(everyRead).toHaveLength(2 * 5 + 2);

    for (const read of everyRead) {
      expect(read.props?.userId?.toString()).toBe(USER_ID.toString());
      expect(read.props?.tenantId?.toString()).toBe(PROJECT_ID.toString());
      expect(read.props?.isRoot).toBe(false);
      expect(read.props?.isMultiTenantRequest).toBeUndefined();
      expect(read.props?.userTenantAccessPermission).toEqual(
        readerProps().userTenantAccessPermission,
      );
      expect((read.query as JSONObject)["projectId"]).toEqual(PROJECT_ID);
    }
  });

  test("a request for no project is refused before anything is read", async () => {
    await expect(
      readDashboardHomeOverview({
        props: readerProps({ tenantId: undefined }),
        request: {
          parts: [...HOME_OVERVIEW_PARTS],
          totals: [...HOME_OVERVIEW_TOTALS],
        },
      }),
    ).rejects.toThrow(BadDataException);

    expect(incidents.findBy).not.toHaveBeenCalled();
    expect(incidentStates).not.toHaveBeenCalled();
  });

  test("a part the reader may not read fails the request, as its list's request failed the batch", async () => {
    alerts.findBy.mockRejectedValue(
      new Error("You do not have permission to read Alerts.") as never,
    );

    await expect(
      readDashboardHomeOverview({
        props: readerProps(),
        request: {
          parts: [...HOME_OVERVIEW_PARTS],
          totals: [...HOME_OVERVIEW_TOTALS],
        },
      }),
    ).rejects.toThrow("You do not have permission to read Alerts.");
  });

  test("the monitor and SLO reads never wait behind a part's states", async () => {
    let releaseStates: () => void = (): void => {};
    incidentStates.mockImplementation((() => {
      return new Promise<Array<ObjectID>>(
        (resolve: (ids: Array<ObjectID>) => void) => {
          releaseStates = (): void => {
            resolve([OPEN_INCIDENT_STATE]);
          };
        },
      );
    }) as never);

    const reading: Promise<DashboardHomeOverviewResponse> =
      readDashboardHomeOverview({
        props: readerProps(),
        request: {
          parts: [...HOME_OVERVIEW_PARTS],
          totals: [...HOME_OVERVIEW_TOTALS],
        },
      });

    for (let tick: number = 0; tick < 30; tick++) {
      await Promise.resolve();
    }

    // The incident states are still out; everything else is read already.
    expect(incidents.findBy).not.toHaveBeenCalled();
    expect(monitors.findBy).toHaveBeenCalled();
    expect(slos.findBy).toHaveBeenCalled();
    expect(alerts.findBy).toHaveBeenCalled();

    releaseStates();
    await reading;

    expect(incidents.findBy).toHaveBeenCalledTimes(1);
  });
});

describe("each part, as Home's list of it read it", () => {
  async function readPart(part: HomeOverviewPart): Promise<void> {
    await readDashboardHomeOverview({
      props: readerProps(),
      request: { parts: [part], totals: [] },
    });
  }

  test("open incidents: in a state before the resolved state, newest first, the first five", async () => {
    await readPart(HomeOverviewPart.ActiveIncidents);

    expect(incidentStates).toHaveBeenCalledWith(PROJECT_ID);

    const [find]: Array<ReadCall> = callsOf(incidents.findBy);
    const [count]: Array<ReadCall> = callsOf(incidents.countBy);

    expect(find?.query).toEqual({
      projectId: PROJECT_ID,
      currentIncidentStateId: new Includes([
        OPEN_INCIDENT_STATE,
        ACKNOWLEDGED_INCIDENT_STATE,
      ]),
    });
    expect(find?.select).toEqual({
      _id: true,
      title: true,
      incidentNumber: true,
      incidentNumberWithPrefix: true,
      isPrivate: true,
      declaredAt: true,
      createdAt: true,
      currentIncidentState: { _id: true, name: true, color: true },
      incidentSeverity: { _id: true, name: true, color: true },
    });
    expect(find?.sort).toEqual({ createdAt: SortOrder.Descending });
    expect(find?.limit).toBe(HOME_ATTENTION_LIST_LIMIT);
    expect(find?.skip).toBe(0);
    // The count is of the same incidents, not of the page.
    expect(count?.query).toEqual(find?.query);
  });

  test("open alerts: in a state before the resolved state, newest first", async () => {
    await readPart(HomeOverviewPart.ActiveAlerts);

    expect(alertStates).toHaveBeenCalledWith(PROJECT_ID);

    const [find]: Array<ReadCall> = callsOf(alerts.findBy);

    expect(find?.query).toEqual({
      projectId: PROJECT_ID,
      currentAlertStateId: new Includes([OPEN_ALERT_STATE]),
    });
    expect(find?.select).toEqual({
      _id: true,
      title: true,
      alertNumber: true,
      alertNumberWithPrefix: true,
      createdAt: true,
      currentAlertState: { _id: true, name: true, color: true },
      alertSeverity: { _id: true, name: true, color: true },
    });
    expect(find?.sort).toEqual({ createdAt: SortOrder.Descending });
    expect(find?.limit).toBe(HOME_ATTENTION_LIST_LIMIT);
    expect(callsOf(alerts.countBy)[0]?.query).toEqual(find?.query);
  });

  test("monitors that are checked and not operational, by name", async () => {
    await readPart(HomeOverviewPart.NotOperationalMonitors);

    const [find]: Array<ReadCall> = callsOf(monitors.findBy);

    expect(find?.query).toEqual({
      projectId: PROJECT_ID,
      ...NotOperationalMonitorQuery.getQuery(PROJECT_ID),
    });
    expect(find?.select).toEqual({
      _id: true,
      name: true,
      monitorType: true,
      currentMonitorStatus: { _id: true, name: true, color: true },
    });
    expect(find?.sort).toEqual({ name: SortOrder.Ascending });
    expect(find?.limit).toBe(HOME_ATTENTION_LIST_LIMIT);
    expect(callsOf(monitors.countBy)[0]?.query).toEqual(find?.query);
  });

  test("maintenance in progress, soonest started first", async () => {
    await readPart(HomeOverviewPart.OngoingMaintenance);

    expect(maintenanceStates).toHaveBeenCalledWith(PROJECT_ID);

    const [find]: Array<ReadCall> = callsOf(maintenance.findBy);

    expect(find?.query).toEqual({
      projectId: PROJECT_ID,
      currentScheduledMaintenanceStateId: new Includes([
        ONGOING_MAINTENANCE_STATE,
      ]),
    });
    expect(find?.select).toEqual({
      _id: true,
      title: true,
      startsAt: true,
      endsAt: true,
      currentScheduledMaintenanceState: { _id: true, name: true, color: true },
    });
    expect(find?.sort).toEqual({ startsAt: SortOrder.Ascending });
    expect(find?.limit).toBe(HOME_ATTENTION_LIST_LIMIT);
  });

  test("turned-on SLOs at risk or out of budget, the least budget left first", async () => {
    await readPart(HomeOverviewPart.SlosNeedingAttention);

    const [find]: Array<ReadCall> = callsOf(slos.findBy);

    expect(find?.query).toEqual({
      projectId: PROJECT_ID,
      isEnabled: true,
      isArchived: false,
      sloStatus: new Includes([...SLO_STATUSES_AT_RISK]),
    });
    expect(SLO_STATUSES_AT_RISK).toEqual([
      SloStatus.AtRisk,
      SloStatus.BudgetExhausted,
    ]);
    expect(find?.select).toEqual({
      _id: true,
      name: true,
      sloStatus: true,
      targetPercentage: true,
      currentSliPercentage: true,
      errorBudgetRemainingPercentage: true,
    });
    expect(find?.sort).toEqual({
      errorBudgetRemainingPercentage: SortOrder.Ascending,
    });
    expect(find?.limit).toBe(HOME_ATTENTION_LIST_LIMIT);
  });

  test.each([
    [HomeOverviewPart.ActiveIncidents, "incidents"],
    [HomeOverviewPart.ActiveAlerts, "alerts"],
    [HomeOverviewPart.OngoingMaintenance, "maintenance"],
  ])(
    "%s with no state to be in: nothing, without asking the database",
    async (part: HomeOverviewPart, kind: string) => {
      incidentStates.mockResolvedValue([] as never);
      alertStates.mockResolvedValue([] as never);
      maintenanceStates.mockResolvedValue([] as never);

      const answer: DashboardHomeOverviewResponse =
        await readDashboardHomeOverview({
          props: readerProps(),
          request: { parts: [part], totals: [] },
        });

      expect(answer[part]).toEqual({ items: [], count: 0 });

      const spies: ServiceSpies = (
        { incidents, alerts, maintenance } as Record<string, ServiceSpies>
      )[kind]!;

      expect(spies.findBy).not.toHaveBeenCalled();
      expect(spies.countBy).not.toHaveBeenCalled();
    },
  );

  test("a part asked alone is read alone: no other part, no total, no other state", async () => {
    const answer: DashboardHomeOverviewResponse =
      await readDashboardHomeOverview({
        props: readerProps(),
        request: { parts: [HomeOverviewPart.ActiveAlerts], totals: [] },
      });

    expect(Object.keys(answer)).toEqual(["activeAlerts"]);
    expect(alerts.findBy).toHaveBeenCalledTimes(1);
    expect(alerts.countBy).toHaveBeenCalledTimes(1);

    for (const spies of [incidents, monitors, maintenance, slos]) {
      expect(spies.findBy).not.toHaveBeenCalled();
      expect(spies.countBy).not.toHaveBeenCalled();
    }

    expect(incidentStates).not.toHaveBeenCalled();
    expect(maintenanceStates).not.toHaveBeenCalled();
  });

  test("a part with its total, as a change of its kind asks while there are none: one request", async () => {
    const answer: DashboardHomeOverviewResponse =
      await readDashboardHomeOverview({
        props: readerProps(),
        request: {
          parts: [HomeOverviewPart.NotOperationalMonitors],
          totals: [HomeOverviewTotal.TotalMonitors],
        },
      });

    expect(Object.keys(answer).sort()).toEqual([
      "notOperationalMonitors",
      "totalMonitors",
    ]);
    expect(slos.countBy).not.toHaveBeenCalled();
  });
});

describe("the two totals", () => {
  test("every monitor and every SLO that is not archived, counted", async () => {
    await readDashboardHomeOverview({
      props: readerProps(),
      request: { parts: [], totals: [...HOME_OVERVIEW_TOTALS] },
    });

    expect(callsOf(monitors.countBy)[0]?.query).toEqual({
      projectId: PROJECT_ID,
      isArchived: false,
    });
    expect(callsOf(slos.countBy)[0]?.query).toEqual({
      projectId: PROJECT_ID,
      isArchived: false,
    });
    expect(monitors.findBy).not.toHaveBeenCalled();
    expect(slos.findBy).not.toHaveBeenCalled();
  });
});

describe("a page and its count, read as BaseAPI's get-list reads them", () => {
  const PAGE: {
    modelType: { new (): Alert };
    query: JSONObject;
    select: JSONObject;
    sort: JSONObject;
  } = {
    modelType: Alert,
    query: { projectId: PROJECT_ID } as unknown as JSONObject,
    select: { _id: true, title: true },
    sort: { createdAt: SortOrder.Descending } as unknown as JSONObject,
  };

  function readAlertsPage(): Promise<unknown> {
    return readPage<Alert>({
      service: AlertService,
      modelType: PAGE.modelType,
      query: PAGE.query as never,
      select: PAGE.select as never,
      sort: PAGE.sort as never,
      props: readerProps(),
    });
  }

  test("at once, where the service's list and count apply the same filters", async () => {
    const supports: boolean = AlertService.supportsParallelListCount;
    AlertService.supportsParallelListCount = true;
    let countStartedBeforeListEnded: boolean = false;
    let listDone: boolean = false;

    alerts.findBy.mockImplementation((async () => {
      await Promise.resolve();
      await Promise.resolve();
      listDone = true;
      return [];
    }) as never);
    alerts.countBy.mockImplementation((async () => {
      countStartedBeforeListEnded = !listDone;
      return new PositiveNumber(0);
    }) as never);

    try {
      await readAlertsPage();
    } finally {
      AlertService.supportsParallelListCount = supports;
    }

    expect(countStartedBeforeListEnded).toBe(true);
  });

  test("one after the other, where they may not", async () => {
    const supports: boolean = AlertService.supportsParallelListCount;
    AlertService.supportsParallelListCount = false;
    let countStartedBeforeListEnded: boolean = false;
    let listDone: boolean = false;

    alerts.findBy.mockImplementation((async () => {
      await Promise.resolve();
      listDone = true;
      return [];
    }) as never);
    alerts.countBy.mockImplementation((async () => {
      countStartedBeforeListEnded = !listDone;
      return new PositiveNumber(0);
    }) as never);

    try {
      await readAlertsPage();
    } finally {
      AlertService.supportsParallelListCount = supports;
    }

    expect(countStartedBeforeListEnded).toBe(false);
  });

  test("the list's failure first when both fail, and neither read left unhandled", async () => {
    const supports: boolean = AlertService.supportsParallelListCount;
    AlertService.supportsParallelListCount = true;

    alerts.findBy.mockRejectedValue(new Error("the list failed") as never);
    alerts.countBy.mockRejectedValue(new Error("the count failed") as never);

    try {
      await expect(readAlertsPage()).rejects.toThrow("the list failed");
    } finally {
      AlertService.supportsParallelListCount = supports;
    }
  });

  test("each read gets copies of the query and props, so neither read's hooks reach the other's", async () => {
    await readAlertsPage();

    const [find]: Array<ReadCall> = callsOf(alerts.findBy);
    const [count]: Array<ReadCall> = callsOf(alerts.countBy);

    expect(find?.query).toEqual(count?.query);
    expect(find?.query).not.toBe(count?.query);
    expect(find?.props).not.toBe(count?.props);
  });

  test("the count from the read replica where it may serve it, and the page only for a table it serves pages of", async () => {
    jest.spyOn(ReadReplicaRouting, "hasReadReplica").mockReturnValue(true);
    const mayRead: SpyInstance = jest
      .spyOn(ReadReplicaRouting, "mayReadFromReplica")
      .mockResolvedValue(true) as unknown as SpyInstance;
    const listsFromReplica: SpyInstance = jest
      .spyOn(ReadReplicaRouting, "readsListsFromReplica")
      .mockReturnValue(false) as unknown as SpyInstance;

    await readAlertsPage();

    expect(mayRead).toHaveBeenCalledWith({
      props: expect.objectContaining({ tenantId: PROJECT_ID }),
      tableName: "Alert",
    });
    expect(listsFromReplica).toHaveBeenCalledWith("Alert");
    expect(callsOf(alerts.countBy)[0]?.useReadReplica).toBe(true);
    expect(callsOf(alerts.findBy)[0]?.useReadReplica).toBeUndefined();

    listsFromReplica.mockReturnValue(true);
    await readAlertsPage();

    expect(callsOf(alerts.findBy)[1]?.useReadReplica).toBe(true);
  });

  test("the primary's, where the replica may not serve the reader, or there is none", async () => {
    jest.spyOn(ReadReplicaRouting, "hasReadReplica").mockReturnValue(true);
    jest
      .spyOn(ReadReplicaRouting, "mayReadFromReplica")
      .mockResolvedValue(false);
    jest
      .spyOn(ReadReplicaRouting, "readsListsFromReplica")
      .mockReturnValue(true);

    await readAlertsPage();

    expect(callsOf(alerts.countBy)[0]?.useReadReplica).toBeUndefined();
    expect(callsOf(alerts.findBy)[0]?.useReadReplica).toBeUndefined();

    jest.spyOn(ReadReplicaRouting, "hasReadReplica").mockReturnValue(false);
    // The same spy as above: only what follows is counted.
    const mayRead: SpyInstance = jest
      .spyOn(ReadReplicaRouting, "mayReadFromReplica")
      .mockResolvedValue(true) as unknown as SpyInstance;
    mayRead.mockClear();

    await readAlertsPage();

    // Without a replica, nothing more is awaited.
    expect(mayRead).not.toHaveBeenCalled();
    expect(callsOf(alerts.countBy)[1]?.useReadReplica).toBeUndefined();
  });

  test("a total is counted from the read replica where it may serve it, as BaseAPI's count is", async () => {
    jest.spyOn(ReadReplicaRouting, "hasReadReplica").mockReturnValue(true);
    jest
      .spyOn(ReadReplicaRouting, "mayReadFromReplica")
      .mockResolvedValue(true);

    await readDashboardHomeOverview({
      props: readerProps(),
      request: { parts: [], totals: [HomeOverviewTotal.TotalMonitors] },
    });

    expect(callsOf(monitors.countBy)[0]?.useReadReplica).toBe(true);
  });
});

/*
 * THE PRODUCT SIGNALS, IN THE SAME REQUEST (#12726).
 *
 * The open work of the products a project uses was up to six more requests
 * on every load. Each is read here now, as Home's own read of it was - and
 * kept apart from the rest: one its reader may not read, or that fails, is
 * none; one still being read once the parts are, plus the grace, is late,
 * never holding Home back.
 */

const OPEN_CASE_STATUS: string = "66666666-6666-4666-8666-666666666661";
const CLOSED_CASE_STATUS: string = "66666666-6666-4666-8666-666666666662";

interface SignalSpies {
  statuses: SpyInstance;
  cases: ServiceSpies;
  runs: ServiceSpies;
  dataSecurityIssues: ServiceSpies;
  // What needs someone in Data Observability, as its reader works it out (#12739).
  dataObservability: SpyInstance;
  exceptions: ServiceSpies;
  insights: ServiceSpies;
}

// What needs someone in Data Observability: late tables, worst first.
const dataObservabilityItems: (count: number) => Array<DataAttentionItem> = (
  count: number,
): Array<DataAttentionItem> => {
  return Array.from(
    { length: count },
    (_value: unknown, index: number): DataAttentionItem => {
      return {
        kind: DataAttentionKind.TableLate,
        name: `public.table_${index}`,
        where: "warehouse",
        message: null,
        overdueBySeconds: 3600 - index,
        since: null,
        dataStoreId: null,
        dataAssetId: `55555555-5555-4555-8555-${String(index).padStart(12, "0")}`,
        dataPipelineId: null,
        dataCheckId: null,
        dataProductId: null,
        dataReconciliationId: null,
        alert: null,
      };
    },
  );
};

const attentionStateOf: (
  items: Array<DataAttentionItem>,
) => DataObservabilityAttentionState = (
  items: Array<DataAttentionItem>,
): DataObservabilityAttentionState => {
  return {
    scope: DataObservabilityReadScope.wholeProject(PROJECT_ID),
    stores: [],
    lateAssets: [],
    attention: {
      items,
      failingCheckCount: 0,
      checkCount: 0,
      pipelineCount: 0,
      storeIdByCheckId: new Map(),
    },
  };
};

const spyOnSignals: () => SignalSpies = (): SignalSpies => {
  return {
    dataObservability: jest
      .spyOn(DataObservabilityAPI, "readAttentionState")
      .mockResolvedValue(
        attentionStateOf(dataObservabilityItems(7)) as never,
      ) as unknown as SpyInstance,
    statuses: jest.spyOn(SecurityCaseStatusService, "findBy").mockResolvedValue(
      rows(SecurityCaseStatus, [
        {
          _id: OPEN_CASE_STATUS,
          order: 1,
          isNewStatus: true,
          isClosedStatus: false,
          isArchived: false,
        },
        {
          _id: CLOSED_CASE_STATUS,
          order: 2,
          isClosedStatus: true,
          isArchived: false,
        },
      ]) as never,
    ) as unknown as SpyInstance,
    cases: spyOnService<SecurityCase>(
      SecurityCaseService,
      rows(SecurityCase, [
        { _id: "65f000000000000000000051", title: "Impossible travel" },
      ]),
      4,
    ),
    runs: spyOnService<SecurityPlaybookRun>(
      SecurityPlaybookRunService,
      rows(SecurityPlaybookRun, [
        { _id: "65f000000000000000000061", playbookName: "Disable user" },
      ]),
      1,
    ),
    dataSecurityIssues: spyOnService<DataSecurityIssue>(
      DataSecurityIssueService,
      rows(DataSecurityIssue, [
        { _id: "65f000000000000000000071", title: "Public bucket" },
      ]),
      12,
    ),
    exceptions: spyOnService<TelemetryException>(
      TelemetryExceptionService,
      rows(TelemetryException, [
        { _id: "65f000000000000000000081", exceptionType: "TypeError" },
      ]),
      230,
    ),
    insights: spyOnService<AIInsight>(
      AIInsightService,
      rows(AIInsight, [
        { _id: "65f000000000000000000091", title: "Error rate doubled" },
      ]),
      3,
    ),
  };
};

const withSignals: (
  signals: Array<HomeOverviewSignal>,
  parts?: Array<HomeOverviewPart>,
) => Promise<DashboardHomeOverviewResponse> = async (
  signals: Array<HomeOverviewSignal>,
  parts: Array<HomeOverviewPart> = [...HOME_OVERVIEW_PARTS],
): Promise<DashboardHomeOverviewResponse> => {
  return await readDashboardHomeOverview({
    props: readerProps(),
    request: {
      parts: parts,
      totals: parts.length > 0 ? [...HOME_OVERVIEW_TOTALS] : [],
      signals: signals,
    },
  });
};

const signalOf: (
  answer: DashboardHomeOverviewResponse,
  signal: HomeOverviewSignal,
) => DashboardHomeOverviewSignalJSON = (
  answer: DashboardHomeOverviewResponse,
  signal: HomeOverviewSignal,
): DashboardHomeOverviewSignalJSON => {
  return answer[signal] as DashboardHomeOverviewSignalJSON;
};

// A read that never answers: stuck behind a lock, say.
const neverAnswers: () => Promise<never> = (): Promise<never> => {
  return new Promise<never>(() => {});
};

describe("the signals a request asks for (#12726)", () => {
  test("each once, in their own order, beside its parts and totals", () => {
    expect(
      readDashboardHomeOverviewRequest({
        parts: ["activeIncidents"],
        signals: [
          "newAiInsights",
          "openSecurityCases",
          "newAiInsights",
          "unresolvedExceptions",
        ],
      }).request,
    ).toEqual({
      parts: [HomeOverviewPart.ActiveIncidents],
      totals: [],
      signals: [
        HomeOverviewSignal.OpenSecurityCases,
        HomeOverviewSignal.UnresolvedExceptions,
        HomeOverviewSignal.NewAiInsights,
      ],
    });
  });

  test("a signal it does not know is said, never skipped", () => {
    expect(
      readDashboardHomeOverviewRequest({
        signals: ["openSecurityCases", "openDataQualityTickets"],
      }).unknownNames,
    ).toEqual(["openDataQualityTickets"]);
    expect(
      readDashboardHomeOverviewRequest({ signals: "newAiInsights" })
        .unknownNames,
    ).toEqual(["newAiInsights"]);
  });

  test("the signals are the open work of five products, Data Observability's among them (#12739)", () => {
    expect([...HOME_OVERVIEW_SIGNALS]).toEqual([
      "openSecurityCases",
      "pendingSecurityApprovals",
      "openDataSecurityIssues",
      "openDataObservabilityIssues",
      "unresolvedExceptions",
      "newAiInsights",
    ]);
    expect(Object.keys(HOME_OVERVIEW_SIGNAL_READS).sort()).toEqual(
      [...HOME_OVERVIEW_SIGNALS].sort(),
    );
    expect(HOME_OVERVIEW_SIGNAL_PRODUCTS).toEqual({
      openSecurityCases: ProductKey.SecurityEvents,
      pendingSecurityApprovals: ProductKey.SecurityEvents,
      openDataSecurityIssues: ProductKey.DataSecurity,
      openDataObservabilityIssues: ProductKey.DataObservability,
      unresolvedExceptions: ProductKey.Exceptions,
      newAiInsights: ProductKey.AIInsights,
    });

    // Asked for by the products in use, and for none of the others.
    expect(
      getHomeOverviewSignalsOf([
        ProductKey.AIInsights,
        ProductKey.Monitors,
        ProductKey.SecurityEvents,
      ]),
    ).toEqual([
      HomeOverviewSignal.OpenSecurityCases,
      HomeOverviewSignal.PendingSecurityApprovals,
      HomeOverviewSignal.NewAiInsights,
    ]);
    expect(getHomeOverviewSignalsOf([ProductKey.DataObservability])).toEqual([
      HomeOverviewSignal.OpenDataObservabilityIssues,
    ]);
  });
});

describe("each signal, as Home's own read of it was (#12726)", () => {
  let signals: SignalSpies;

  beforeEach(() => {
    signals = spyOnSignals();
  });

  test("open security cases: in an open status, the most recently detected first, the first five", async () => {
    const answer: DashboardHomeOverviewResponse = await withSignals(
      [HomeOverviewSignal.OpenSecurityCases],
      [],
    );

    expect(signalOf(answer, HomeOverviewSignal.OpenSecurityCases)).toEqual({
      items: [
        expect.objectContaining({
          _id: "65f000000000000000000051",
          title: "Impossible travel",
        }),
      ],
      count: 4,
    });

    // The statuses, read as their reader reads them.
    const statusRead: ReadCall = callsOf(signals.statuses)[0]!;
    expect(statusRead.query).toEqual({ projectId: PROJECT_ID });
    expect(statusRead.props?.isRoot).toBe(false);
    expect(statusRead.props?.userId).toEqual(USER_ID);

    const caseRead: ReadCall = callsOf(signals.cases.findBy)[0]!;
    expect(caseRead.query).toEqual({
      projectId: PROJECT_ID,
      securityCaseStatusId: new Includes([new ObjectID(OPEN_CASE_STATUS)]),
    });
    expect(caseRead.select).toEqual({
      _id: true,
      title: true,
      caseNumber: true,
      caseNumberWithPrefix: true,
      lastDetectedAt: true,
      createdAt: true,
      securityCaseStatus: { _id: true, name: true, color: true },
      securityCasePriority: { _id: true, name: true, color: true },
    });
    expect(caseRead.sort).toEqual({ lastDetectedAt: SortOrder.Descending });
    expect(caseRead.limit).toBe(HOME_ATTENTION_LIST_LIMIT);
    expect(caseRead.skip).toBe(0);
    expect(callsOf(signals.cases.countBy)[0]?.query).toEqual(caseRead.query);
  });

  test("with no status open, no case is asked for, and none is open", async () => {
    signals.statuses.mockResolvedValue(
      rows(SecurityCaseStatus, [
        { _id: CLOSED_CASE_STATUS, order: 1, isClosedStatus: true },
      ]) as never,
    );

    const answer: DashboardHomeOverviewResponse = await withSignals(
      [HomeOverviewSignal.OpenSecurityCases],
      [],
    );

    expect(signalOf(answer, HomeOverviewSignal.OpenSecurityCases)).toEqual({
      items: [],
      count: 0,
    });
    expect(signals.cases.findBy).not.toHaveBeenCalled();
    expect(signals.cases.countBy).not.toHaveBeenCalled();
  });

  test("playbook runs waiting for approval, newest first, with of their case what the reader may read through the run", async () => {
    const answer: DashboardHomeOverviewResponse = await withSignals(
      [HomeOverviewSignal.PendingSecurityApprovals],
      [],
    );

    expect(
      signalOf(answer, HomeOverviewSignal.PendingSecurityApprovals).count,
    ).toBe(1);

    const runRead: ReadCall = callsOf(signals.runs.findBy)[0]!;
    expect(runRead.query).toEqual({
      projectId: PROJECT_ID,
      status: SecurityPlaybookRunStatus.WaitingForApproval,
    });
    expect(runRead.sort).toEqual({ createdAt: SortOrder.Descending });
    expect(runRead.limit).toBe(HOME_ATTENTION_LIST_LIMIT);
    /*
     * A project member may read no case: of each run's case they get what a
     * run's reader may read through it - its id and number - and not its
     * title, never the runs refused whole.
     */
    expect(runRead.select).toEqual({
      _id: true,
      playbookName: true,
      securityCaseId: true,
      createdAt: true,
      securityCase: {
        _id: true,
        caseNumber: true,
        caseNumberWithPrefix: true,
      },
    });
  });

  test("a reader who may read cases gets each run's case with its title", async () => {
    await readDashboardHomeOverview({
      props: readerProps({
        userTenantAccessPermission: {
          [PROJECT_ID.toString()]: {
            projectId: PROJECT_ID,
            permissions: [
              {
                permission: Permission.SecurityViewer,
                labelIds: [],
                _type: "UserPermission" as const,
              },
            ],
            _type: "UserTenantAccessPermission" as const,
          },
        },
      }),
      request: {
        parts: [],
        totals: [],
        signals: [HomeOverviewSignal.PendingSecurityApprovals],
      },
    });

    expect(callsOf(signals.runs.findBy)[0]?.select).toEqual({
      _id: true,
      playbookName: true,
      securityCaseId: true,
      createdAt: true,
      securityCase: {
        _id: true,
        title: true,
        caseNumber: true,
        caseNumberWithPrefix: true,
      },
    });
  });

  test("data security issues still open, the riskiest first", async () => {
    await withSignals([HomeOverviewSignal.OpenDataSecurityIssues], []);

    const read: ReadCall = callsOf(signals.dataSecurityIssues.findBy)[0]!;
    expect(read.query).toEqual({
      projectId: PROJECT_ID,
      status: DataSecurityIssueStatus.Open,
    });
    expect(read.select).toEqual({
      _id: true,
      title: true,
      severity: true,
      riskScore: true,
      lastDetectedAt: true,
      createdAt: true,
    });
    expect(read.sort).toEqual({ riskScore: SortOrder.Descending });
    expect(read.limit).toBe(HOME_ATTENTION_LIST_LIMIT);
  });

  test("exceptions nobody resolved, archived or merged, the most recently seen first", async () => {
    const answer: DashboardHomeOverviewResponse = await withSignals(
      [HomeOverviewSignal.UnresolvedExceptions],
      [],
    );

    expect(
      signalOf(answer, HomeOverviewSignal.UnresolvedExceptions).count,
    ).toBe(230);

    const read: ReadCall = callsOf(signals.exceptions.findBy)[0]!;
    expect(read.query).toEqual({
      projectId: PROJECT_ID,
      isResolved: false,
      isArchived: false,
      mergedIntoTelemetryExceptionId: new IsNull(),
    });
    expect(read.select).toEqual({
      _id: true,
      exceptionType: true,
      message: true,
      occuranceCount: true,
      lastSeenAt: true,
      unhandled: true,
    });
    expect(read.sort).toEqual({ lastSeenAt: SortOrder.Descending });
  });

  test("AI insights detected or needing someone, newest first", async () => {
    await withSignals([HomeOverviewSignal.NewAiInsights], []);

    const read: ReadCall = callsOf(signals.insights.findBy)[0]!;
    expect(read.query).toEqual({
      projectId: PROJECT_ID,
      status: new Includes([
        AIInsightStatus.ActionRequired,
        AIInsightStatus.Detected,
      ]),
    });
    expect(read.select).toEqual({
      _id: true,
      title: true,
      severity: true,
      status: true,
      createdAt: true,
    });
    expect(read.sort).toEqual({ createdAt: SortOrder.Descending });
  });

  test("every signal is read with the reader's own permissions, in the project asked for", async () => {
    await withSignals([...HOME_OVERVIEW_SIGNALS], []);

    for (const spy of [
      signals.statuses,
      signals.cases.findBy,
      signals.cases.countBy,
      signals.runs.findBy,
      signals.dataSecurityIssues.findBy,
      signals.exceptions.findBy,
      signals.insights.findBy,
      signals.insights.countBy,
    ]) {
      for (const call of callsOf(spy)) {
        expect(call.props?.isRoot).toBe(false);
        expect(call.props?.tenantId).toEqual(PROJECT_ID);
        expect(call.props?.isMultiTenantRequest).toBeUndefined();
        expect(call.props?.userId).toEqual(USER_ID);
      }
    }
  });

  test("a signal is read only when asked for: the batch alone reads none", async () => {
    await withSignals([]);

    for (const spy of [
      signals.statuses,
      signals.cases.findBy,
      signals.runs.findBy,
      signals.dataSecurityIssues.findBy,
      signals.exceptions.findBy,
      signals.insights.findBy,
    ]) {
      expect(spy).not.toHaveBeenCalled();
    }
  });
});

describe("Data Observability's issues, as its Issues page reads them (#12739)", () => {
  let signals: SignalSpies;
  let loggedErrors: SpyInstance;

  const readIssuesAs: (
    props: DatabaseCommonInteractionProps,
  ) => Promise<DashboardHomeOverviewSignalJSON> = async (
    props: DatabaseCommonInteractionProps,
  ): Promise<DashboardHomeOverviewSignalJSON> => {
    return signalOf(
      await readDashboardHomeOverview({
        props,
        request: {
          parts: [],
          totals: [],
          signals: [HomeOverviewSignal.OpenDataObservabilityIssues],
        },
      }),
      HomeOverviewSignal.OpenDataObservabilityIssues,
    );
  };

  beforeEach(() => {
    signals = spyOnSignals();
    loggedErrors = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {}) as never) as unknown as SpyInstance;
  });

  test("the first five of what needs someone, worst first, and how many there are: worked out for the reader, never as root", async () => {
    expect(await readIssuesAs(readerProps())).toEqual({
      items: dataObservabilityItems(7).slice(0, HOME_ATTENTION_LIST_LIMIT),
      count: 7,
    });

    expect(signals.dataObservability).toHaveBeenCalledTimes(1);

    const read: {
      projectId: ObjectID;
      now: Date;
      reader: DatabaseCommonInteractionProps;
    } = signals.dataObservability.mock.calls[0]![0] as {
      projectId: ObjectID;
      now: Date;
      reader: DatabaseCommonInteractionProps;
    };

    expect(read.projectId).toEqual(PROJECT_ID);
    expect(read.now).toBeInstanceOf(Date);
    expect(read.reader.userId).toEqual(USER_ID);
    expect(read.reader.tenantId).toEqual(PROJECT_ID);
    expect(read.reader.isRoot).toBe(false);
    expect(read.reader.userTenantAccessPermission).toEqual(
      readerProps().userTenantAccessPermission,
    );
  });

  test("nothing that needs someone: none", async () => {
    signals.dataObservability.mockResolvedValue(attentionStateOf([]) as never);

    expect(await readIssuesAs(readerProps())).toEqual({
      items: [],
      count: 0,
    });
  });

  test("someone who may not read Data Observability reads none, and nothing is worked out for them", async () => {
    const answer: DashboardHomeOverviewSignalJSON = await readIssuesAs(
      readerProps({
        userTenantAccessPermission: {
          [PROJECT_ID.toString()]: {
            projectId: PROJECT_ID,
            permissions: [
              {
                permission: Permission.ReadSecurityPlaybookRun,
                labelIds: [],
                _type: "UserPermission" as const,
              },
            ],
            _type: "UserTenantAccessPermission" as const,
          },
        },
      }),
    );

    expect(answer).toEqual({ items: [], count: 0 });
    expect(signals.dataObservability).not.toHaveBeenCalled();
    // A refusal is the reader's, not a fault.
    expect(loggedErrors).not.toHaveBeenCalled();
  });

  test("a server admin who is no member of the project reads none, as the Issues page answers them", async () => {
    const answer: DashboardHomeOverviewSignalJSON = await readIssuesAs(
      readerProps({ isMasterAdmin: true, userTenantAccessPermission: {} }),
    );

    expect(answer).toEqual({ items: [], count: 0 });
    expect(signals.dataObservability).not.toHaveBeenCalled();
    expect(loggedErrors).not.toHaveBeenCalled();
  });

  test("issues that cannot be worked out are none, and the failure is logged", async () => {
    signals.dataObservability.mockRejectedValue(
      new Error("canceling statement due to statement timeout") as never,
    );

    expect(await readIssuesAs(readerProps())).toEqual({
      items: [],
      count: 0,
    });
    expect(loggedErrors).toHaveBeenCalledWith(
      expect.stringContaining("openDataObservabilityIssues"),
    );
  });
});

describe("a signal never holds the rest of Home back (#12726)", () => {
  let signals: SignalSpies;
  let loggedErrors: SpyInstance;

  beforeEach(() => {
    signals = spyOnSignals();
    loggedErrors = jest
      .spyOn(logger, "error")
      .mockImplementation((() => {}) as never) as unknown as SpyInstance;
  });

  test("a signal the reader may not read is none to them, and the rest is read", async () => {
    signals.statuses.mockRejectedValue(
      new NotAuthorizedException(
        "You do not have permission to read security case statuses.",
      ) as never,
    );
    signals.runs.findBy.mockRejectedValue(
      new NotAuthorizedException(
        "You do not have permission to read security playbook runs.",
      ) as never,
    );

    const answer: DashboardHomeOverviewResponse = await withSignals([
      ...HOME_OVERVIEW_SIGNALS,
    ]);

    expect(signalOf(answer, HomeOverviewSignal.OpenSecurityCases)).toEqual({
      items: [],
      count: 0,
    });
    expect(
      signalOf(answer, HomeOverviewSignal.PendingSecurityApprovals),
    ).toEqual({ items: [], count: 0 });
    // The others, and every part and total, answered as ever.
    expect(
      signalOf(answer, HomeOverviewSignal.UnresolvedExceptions).count,
    ).toBe(230);
    expect(answer[HomeOverviewPart.ActiveIncidents]?.count).toBe(7);
    expect(answer[HomeOverviewTotal.TotalMonitors]).toBeDefined();
    // A refusal is the reader's, not a fault: nothing is logged.
    expect(loggedErrors).not.toHaveBeenCalled();
  });

  test("a signal that fails is none, and the failure is logged", async () => {
    signals.exceptions.findBy.mockRejectedValue(
      new Error("canceling statement due to statement timeout") as never,
    );

    const answer: DashboardHomeOverviewResponse = await withSignals([
      HomeOverviewSignal.UnresolvedExceptions,
      HomeOverviewSignal.NewAiInsights,
    ]);

    expect(signalOf(answer, HomeOverviewSignal.UnresolvedExceptions)).toEqual({
      items: [],
      count: 0,
    });
    expect(signalOf(answer, HomeOverviewSignal.NewAiInsights).count).toBe(3);
    expect(answer[HomeOverviewPart.ActiveAlerts]?.count).toBe(1);
    expect(loggedErrors).toHaveBeenCalled();
  });

  test("a signal still being read once the parts are, plus the grace, is answered late, and the rest goes", async () => {
    signals.exceptions.findBy.mockImplementation(neverAnswers as never);

    const startedAt: number = Date.now();
    const answer: DashboardHomeOverviewResponse = await withSignals([
      HomeOverviewSignal.UnresolvedExceptions,
      HomeOverviewSignal.NewAiInsights,
    ]);
    const tookInMs: number = Date.now() - startedAt;

    expect(signalOf(answer, HomeOverviewSignal.UnresolvedExceptions)).toEqual({
      items: [],
      count: 0,
      isLate: true,
    });
    // The one in time, and every part and total, answered.
    expect(signalOf(answer, HomeOverviewSignal.NewAiInsights).count).toBe(3);
    expect(answer[HomeOverviewPart.ActiveIncidents]?.count).toBe(7);
    expect(answer[HomeOverviewTotal.TotalSlos]).toBeDefined();
    // Held back by the grace at most, however long the stuck one takes.
    expect(tookInMs).toBeGreaterThanOrEqual(
      HOME_OVERVIEW_SIGNAL_GRACE_IN_MS - 20,
    );
    expect(tookInMs).toBeLessThan(HOME_OVERVIEW_SIGNAL_GRACE_IN_MS + 1500);
  });

  test("signals in time are not waited on: the answer goes as soon as the last is read", async () => {
    const startedAt: number = Date.now();
    const answer: DashboardHomeOverviewResponse = await withSignals([
      ...HOME_OVERVIEW_SIGNALS,
    ]);

    for (const signal of HOME_OVERVIEW_SIGNALS) {
      expect(signalOf(answer, signal).isLate).toBeUndefined();
    }

    expect(Date.now() - startedAt).toBeLessThan(
      HOME_OVERVIEW_SIGNAL_GRACE_IN_MS,
    );
  });

  test("signals asked for alone are each waited for, however long they take", async () => {
    signals.exceptions.findBy.mockImplementation((async () => {
      await new Promise((resolve: (value: unknown) => void) => {
        setTimeout(resolve, HOME_OVERVIEW_SIGNAL_GRACE_IN_MS + 150);
      });
      return rows(TelemetryException, [
        { _id: "65f000000000000000000082", exceptionType: "RangeError" },
      ]);
    }) as never);

    const answer: DashboardHomeOverviewResponse = await withSignals(
      [HomeOverviewSignal.UnresolvedExceptions],
      [],
    );

    expect(signalOf(answer, HomeOverviewSignal.UnresolvedExceptions)).toEqual({
      items: [
        expect.objectContaining({
          _id: "65f000000000000000000082",
          exceptionType: "RangeError",
        }),
      ],
      count: 230,
    });
    // Asked alone: no part, no total, no state is read.
    expect(incidents.findBy).not.toHaveBeenCalled();
    expect(monitors.countBy).not.toHaveBeenCalled();
    expect(incidentStates).not.toHaveBeenCalled();
  });

  test("the signals set out at once, beside the parts, never behind them", async () => {
    let releaseStates: () => void = (): void => {};
    incidentStates.mockImplementation((() => {
      return new Promise((resolve: (value: Array<ObjectID>) => void) => {
        releaseStates = (): void => {
          resolve([OPEN_INCIDENT_STATE]);
        };
      });
    }) as never);

    const reading: Promise<DashboardHomeOverviewResponse> = withSignals([
      ...HOME_OVERVIEW_SIGNALS,
    ]);

    // The open incidents wait for their states; every signal is being read meanwhile.
    await new Promise((resolve: (value: unknown) => void) => {
      setTimeout(resolve, 20);
    });

    expect(signals.statuses).toHaveBeenCalled();
    expect(signals.runs.findBy).toHaveBeenCalled();
    expect(signals.dataSecurityIssues.findBy).toHaveBeenCalled();
    expect(signals.exceptions.findBy).toHaveBeenCalled();
    expect(signals.insights.findBy).toHaveBeenCalled();
    expect(incidents.findBy).not.toHaveBeenCalled();

    releaseStates();
    const answer: DashboardHomeOverviewResponse = await reading;

    expect(answer[HomeOverviewPart.ActiveIncidents]?.count).toBe(7);
    expect(signalOf(answer, HomeOverviewSignal.NewAiInsights).count).toBe(3);
  });

  test("a part the reader may not read still fails the request, signals or none", async () => {
    alerts.findBy.mockRejectedValue(
      new NotAuthorizedException(
        "You do not have permission to read alerts.",
      ) as never,
    );

    await expect(
      withSignals([HomeOverviewSignal.NewAiInsights]),
    ).rejects.toThrow("You do not have permission to read alerts.");
  });
});

describe("who may read a project's Home (#12726)", () => {
  /*
   * The user middleware lets a request through with whatever project it
   * names. Every part's read refuses someone with no access - but a
   * signal's refusal is kept apart as none, so the request itself refuses
   * them first, before anything is read.
   */
  test("someone with no access to the project is refused, before anything is read", async () => {
    const signals: SignalSpies = spyOnSignals();

    await expect(
      readDashboardHomeOverview({
        props: readerProps({ userTenantAccessPermission: {} }),
        request: {
          parts: [],
          totals: [],
          signals: [...HOME_OVERVIEW_SIGNALS],
        },
      }),
    ).rejects.toThrow(NotAuthorizedException);

    expect(signals.statuses).not.toHaveBeenCalled();
    expect(signals.insights.findBy).not.toHaveBeenCalled();
    expect(incidents.findBy).not.toHaveBeenCalled();
  });

  test("and so is a request nobody signed in to", async () => {
    await expect(
      readDashboardHomeOverview({
        props: { tenantId: PROJECT_ID },
        request: {
          parts: [...HOME_OVERVIEW_PARTS],
          totals: [],
          signals: [],
        },
      }),
    ).rejects.toThrow();

    expect(incidents.findBy).not.toHaveBeenCalled();
  });

  test("a server admin reads it, as the header's counts let them", async () => {
    const answer: DashboardHomeOverviewResponse =
      await readDashboardHomeOverview({
        props: readerProps({
          isMasterAdmin: true,
          userTenantAccessPermission: {},
        }),
        request: {
          parts: [HomeOverviewPart.ActiveIncidents],
          totals: [],
        },
      });

    expect(answer[HomeOverviewPart.ActiveIncidents]?.count).toBe(7);
  });
});
