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
  HOME_OVERVIEW_TOTAL_READS,
  readDashboardHomeOverview,
  readPage,
  withOwners,
} from "../../../Server/API/DashboardHomeOverviewAPI";
import OwnedByFilter from "../../../Server/Types/Database/OwnedByFilter";
import ReadReplicaRouting from "../../../Server/Infrastructure/Postgres/ReadReplicaRouting";
import AlertService from "../../../Server/Services/AlertService";
import AlertStateService from "../../../Server/Services/AlertStateService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import IncidentService from "../../../Server/Services/IncidentService";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import MonitorService from "../../../Server/Services/MonitorService";
import ScheduledMaintenanceService from "../../../Server/Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "../../../Server/Services/ScheduledMaintenanceStateService";
import ServiceLevelObjectiveService from "../../../Server/Services/ServiceLevelObjectiveService";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Alert from "../../../Models/DatabaseModels/Alert";
import Incident from "../../../Models/DatabaseModels/Incident";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../../Types/BaseDatabase/Includes";
import OwnedBy, {
  OWNED_BY_QUERY_KEY,
  OwnedByMatch,
} from "../../../Types/BaseDatabase/OwnedBy";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  DashboardHomeOverviewResponse,
  HOME_ATTENTION_LIST_LIMIT,
  HOME_OVERVIEW_PARTS,
  HOME_OVERVIEW_TOTALS,
  HomeOverviewPart,
  HomeOverviewTotal,
  readDashboardHomeOverviewOwners,
  readDashboardHomeOverviewRequest,
} from "../../../Types/Dashboard/DashboardHomeOverview";
import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import PositiveNumber from "../../../Types/PositiveNumber";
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
      },
      unknownNames: [],
    });
  });

  test("nothing asked, nothing read", () => {
    expect(readDashboardHomeOverviewRequest({})).toEqual({
      request: { parts: [], totals: [] },
      unknownNames: [],
    });
    expect(readDashboardHomeOverviewRequest(undefined)).toEqual({
      request: { parts: [], totals: [] },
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
 * HOME FILTERED BY OWNER, IN ITS ONE REQUEST (#12701).
 *
 * Home's Owner chip narrows its five parts to what the chip matches: the
 * request carries the chip's filter as a list's query carries it (OwnedBy,
 * under "owners"), and each part's page and count are read with it, in the
 * part's own query - so the services answer it exactly as the list the part
 * opens answers it, held to the owner tables' read permission and with Me
 * and My teams read for the person asking. The totals are never filtered:
 * they say whether the project has monitors and SLOs at all.
 */
describe("filtered by owner", () => {
  const SRE_TEAM: string = "66666666-6666-4666-8666-666666666661";
  const PAYMENTS_TEAM: string = "66666666-6666-4666-8666-666666666662";
  const OTHER_USER: ObjectID = new ObjectID(
    "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
  );

  const bySre: () => OwnedBy = (): OwnedBy => {
    return new OwnedBy({ match: OwnedByMatch.AnyOf, teamIds: [SRE_TEAM] });
  };

  // Every part's page and count, by the service it went to.
  const partReads: () => Array<ReadCall> = (): Array<ReadCall> => {
    return [
      ...callsOf(incidents.findBy),
      ...callsOf(incidents.countBy),
      ...callsOf(alerts.findBy),
      ...callsOf(alerts.countBy),
      ...callsOf(monitors.findBy),
      ...callsOf(maintenance.findBy),
      ...callsOf(maintenance.countBy),
      ...callsOf(slos.findBy),
      ...callsOf(monitors.countBy).filter((read: ReadCall): boolean => {
        return (read.query as JSONObject)["currentMonitorStatus"] !== undefined;
      }),
      ...callsOf(slos.countBy).filter((read: ReadCall): boolean => {
        return (read.query as JSONObject)["sloStatus"] !== undefined;
      }),
    ];
  };

  // The two totals' counts.
  const totalReads: () => Array<ReadCall> = (): Array<ReadCall> => {
    return [
      ...callsOf(monitors.countBy).filter((read: ReadCall): boolean => {
        return (read.query as JSONObject)["currentMonitorStatus"] === undefined;
      }),
      ...callsOf(slos.countBy).filter((read: ReadCall): boolean => {
        return (read.query as JSONObject)["sloStatus"] === undefined;
      }),
    ];
  };

  const ownersOf: (read: ReadCall) => unknown = (read: ReadCall): unknown => {
    return (read.query as unknown as Record<string, unknown>)[
      OWNED_BY_QUERY_KEY
    ];
  };

  const readWhole: (data: {
    owners?: OwnedBy | null | undefined;
    props?: DatabaseCommonInteractionProps | undefined;
  }) => Promise<DashboardHomeOverviewResponse> = (data: {
    owners?: OwnedBy | null | undefined;
    props?: DatabaseCommonInteractionProps | undefined;
  }): Promise<DashboardHomeOverviewResponse> => {
    return readDashboardHomeOverview({
      props: data.props || readerProps(),
      request: {
        parts: [...HOME_OVERVIEW_PARTS],
        totals: [...HOME_OVERVIEW_TOTALS],
        owners: data.owners,
      },
    });
  };

  describe("what a request sends", () => {
    test("the chip's filter, read back as a list's filter is", () => {
      const read: OwnedBy | undefined | null = readDashboardHomeOverviewRequest(
        {
          parts: ["activeIncidents"],
          totals: [],
          owners: bySre().toJSON(),
        },
      ).request.owners;

      expect(read).toBeInstanceOf(OwnedBy);
      expect(read!.toJSON()).toEqual(bySre().toJSON());
    });

    test("every way the chip matches travels as it is", () => {
      for (const ownedBy of [
        new OwnedBy({
          match: OwnedByMatch.NoneOf,
          userIds: [USER_ID.toString()],
          teamIds: [PAYMENTS_TEAM],
        }),
        new OwnedBy({ match: OwnedByMatch.NoOwner }),
        new OwnedBy({ match: OwnedByMatch.AnyOwner }),
        new OwnedBy({ me: true, myTeams: true }),
      ]) {
        // Through JSON, as the browser sends it.
        const sent: JSONObject = JSON.parse(
          JSON.stringify({ owners: ownedBy.toJSON() }),
        ) as JSONObject;

        expect(
          readDashboardHomeOverviewOwners(sent["owners"])!.toJSON(),
        ).toEqual(ownedBy.toJSON());
      }
    });

    test("Me and My teams stay words: the request names no one's ids for them", () => {
      const read: OwnedBy | null = readDashboardHomeOverviewOwners({
        _type: "OwnedBy",
        match: "AnyOf",
        me: true,
        myTeams: true,
      });

      expect(read!.me).toBe(true);
      expect(read!.myTeams).toBe(true);
      expect(read!.userIds).toEqual([]);
      expect(read!.teamIds).toEqual([]);
      expect(read!.isReadForReader).toBe(true);
    });

    test("no filter, none read: an unfiltered request reads as it always has", () => {
      for (const body of [
        { parts: ["activeIncidents"], totals: [] },
        { parts: ["activeIncidents"], totals: [], owners: null },
      ]) {
        expect(readDashboardHomeOverviewRequest(body)).toEqual({
          request: { parts: [HomeOverviewPart.ActiveIncidents], totals: [] },
          unknownNames: [],
        });
        expect(
          OWNED_BY_QUERY_KEY in readDashboardHomeOverviewRequest(body).request,
        ).toBe(false);
      }
    });

    test.each([
      ["a chip key, not a filter", "team:sre"],
      ["a list of ids", [SRE_TEAM]],
      ["a number", 42],
      ["a filter without its type", { match: "AnyOf", teamIds: [SRE_TEAM] }],
      [
        "another type",
        { _type: "Search", match: "AnyOf", teamIds: [SRE_TEAM] },
      ],
      ["a filter that names nobody", { _type: "OwnedBy", match: "AnyOf" }],
      [
        "a match there is not",
        { _type: "OwnedBy", match: "Everyone", teamIds: [SRE_TEAM] },
      ],
      [
        "an id that is not one",
        { _type: "OwnedBy", match: "AnyOf", teamIds: ["sre"] },
      ],
      [
        "nobody, naming somebody",
        { _type: "OwnedBy", match: "NoOwner", teamIds: [SRE_TEAM] },
      ],
    ] as Array<[string, unknown]>)(
      "%s is refused, never read as the whole project",
      (_case: string, owners: unknown) => {
        expect(() => {
          readDashboardHomeOverviewRequest({
            parts: [...HOME_OVERVIEW_PARTS],
            totals: [...HOME_OVERVIEW_TOTALS],
            owners: owners,
          });
        }).toThrow(BadDataException);
      },
    );
  });

  describe("what the server reads", () => {
    test("every part's page and count carry the filter, as the list it opens does", async () => {
      const ownedBy: OwnedBy = bySre();

      await readWhole({ owners: ownedBy });

      const reads: Array<ReadCall> = partReads();

      // Five parts, a page and a count each.
      expect(reads).toHaveLength(2 * 5);

      for (const read of reads) {
        expect(ownersOf(read)).toBe(ownedBy);
      }
    });

    test("the totals never do: they are the project's, whoever owns what", async () => {
      await readWhole({ owners: bySre() });

      const totals: Array<ReadCall> = totalReads();

      expect(totals).toHaveLength(2);

      for (const read of totals) {
        expect(read.query).toEqual({
          projectId: PROJECT_ID,
          isArchived: false,
        });
      }
    });

    test("the filter only adds to a part's query: the rest of it is the unfiltered one", async () => {
      await readWhole({});

      const unfiltered: Array<ReadCall> = partReads();

      jest.clearAllMocks();

      await readWhole({ owners: bySre() });

      const filtered: Array<ReadCall> = partReads();

      expect(filtered).toHaveLength(unfiltered.length);

      filtered.forEach((read: ReadCall, index: number) => {
        const query: Record<string, unknown> = {
          ...(read.query as unknown as Record<string, unknown>),
        };

        delete query[OWNED_BY_QUERY_KEY];

        expect(query).toEqual(unfiltered[index]!.query);
        expect(read.select).toEqual(unfiltered[index]!.select);
        expect(read.sort).toEqual(unfiltered[index]!.sort);
        expect(read.limit).toEqual(unfiltered[index]!.limit);
      });
    });

    test("unfiltered, no read carries a filter at all", async () => {
      for (const owners of [undefined, null]) {
        jest.clearAllMocks();

        await readWhole({ owners: owners });

        for (const read of [...partReads(), ...totalReads()]) {
          expect(OWNED_BY_QUERY_KEY in (read.query as JSONObject)).toBe(false);
        }
      }
    });

    test("filtered, every read is still the reader's own, in the project asked for", async () => {
      await readWhole({
        owners: bySre(),
        props: readerProps({ isMultiTenantRequest: true }),
      });

      for (const read of [...partReads(), ...totalReads()]) {
        expect(read.props?.userId?.toString()).toBe(USER_ID.toString());
        expect(read.props?.tenantId?.toString()).toBe(PROJECT_ID.toString());
        expect(read.props?.isRoot).toBe(false);
        expect(read.props?.isMultiTenantRequest).toBeUndefined();
      }
    });

    test("Me and My teams are read for the person asking, as their list reads them", async () => {
      const meAndMyTeams: OwnedBy = new OwnedBy({ me: true, myTeams: true });

      // The same request, from two people in different teams.
      for (const [userId, teamIds] of [
        [USER_ID, [SRE_TEAM]],
        [OTHER_USER, [PAYMENTS_TEAM, SRE_TEAM]],
      ] as Array<[ObjectID, Array<string>]>) {
        jest.clearAllMocks();

        await readWhole({
          owners: meAndMyTeams,
          props: readerProps({
            userId: userId,
            userTeamIds: teamIds.map((teamId: string): ObjectID => {
              return new ObjectID(teamId);
            }),
          }),
        });

        for (const read of partReads()) {
          // The query keeps the words; the service reads them for its caller.
          expect(ownersOf(read)).toBe(meAndMyTeams);

          const forCaller: OwnedBy = OwnedByFilter.readForCaller(
            read.query as unknown as Record<string, unknown>,
            read.props!,
          )[OWNED_BY_QUERY_KEY] as OwnedBy;

          expect(forCaller.getOwnerUserIds()).toEqual([userId.toString()]);
          expect(forCaller.getOwnerTeamIds()).toEqual(teamIds);
        }
      }
    });

    test("a part with nothing open is not read, filtered or not", async () => {
      incidentStates.mockResolvedValue([] as never);

      const answer: DashboardHomeOverviewResponse = await readWhole({
        owners: bySre(),
      });

      expect(answer.activeIncidents).toEqual({ items: [], count: 0 });
      expect(incidents.findBy).not.toHaveBeenCalled();
      expect(incidents.countBy).not.toHaveBeenCalled();
    });

    test("a part asked alone after a change carries the filter; its total with it does not", async () => {
      const ownedBy: OwnedBy = bySre();

      await readDashboardHomeOverview({
        props: readerProps(),
        request: {
          parts: [HomeOverviewPart.NotOperationalMonitors],
          totals: [HomeOverviewTotal.TotalMonitors],
          owners: ownedBy,
        },
      });

      expect(ownersOf(callsOf(monitors.findBy)[0]!)).toBe(ownedBy);
      expect(
        callsOf(monitors.countBy).map((read: ReadCall): unknown => {
          return ownersOf(read);
        }),
      ).toEqual(expect.arrayContaining([ownedBy, undefined]));
      expect(callsOf(monitors.countBy)).toHaveLength(2);
    });

    test("withOwners adds the filter under owners, and leaves an unfiltered query as it is", () => {
      const query: Record<string, unknown> = { projectId: PROJECT_ID };
      const ownedBy: OwnedBy = bySre();

      expect(withOwners<Incident>(query, null)).toBe(query);
      expect(withOwners<Incident>(query, ownedBy)).toEqual({
        projectId: PROJECT_ID,
        owners: ownedBy,
      });
      // The query it was given is not changed.
      expect(query).toEqual({ projectId: PROJECT_ID });
    });
  });
});
