jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      getLogLevel: jest.fn().mockReturnValue("INFO"),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

jest.mock("isolated-vm", () => {
  return {};
});

import CommonAPI from "../../../Server/API/CommonAPI";
import MonitorAPI from "../../../Server/API/MonitorAPI";
import DatabaseService from "../../../Server/Services/DatabaseService";
import MonitorFeedService from "../../../Server/Services/MonitorFeedService";
import MonitorProbeService from "../../../Server/Services/MonitorProbeService";
import MonitorService from "../../../Server/Services/MonitorService";
import MonitorStatusService from "../../../Server/Services/MonitorStatusService";
import MonitorTemplateService from "../../../Server/Services/MonitorTemplateService";
import InfrastructureResourceBinding from "../../../Server/Utils/Monitor/InfrastructureResourceBinding";
import MonitorStepsProjectValidator from "../../../Server/Utils/Monitor/MonitorStepsProjectValidator";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import { JSONObject } from "../../../Types/JSON";
import { CheckOn, FilterType } from "../../../Types/Monitor/CriteriaFilter";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import RestrictionTimes, {
  WeeklyResctriction,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import WeeklyWindowDays from "../../../Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import Permission from "../../../Types/Permission";
import { customDomainCaller } from "./CustomDomainCallers";
import DashboardRequestsOverHttp, {
  SentRequest,
} from "../TestingUtils/DashboardRequestsOverHttp";
import {
  InMemoryTable,
  useInMemoryTable,
} from "../TestingUtils/InMemoryRepository";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";
import { ON_HIGHEST_PLAN } from "../TestingUtils/RequestPlan";
import { everyServerProductIsOn } from "../TestingUtils/ServerProductsOn";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import moment from "moment-timezone";

/*
 * #11522 OVER HTTP: A MONITOR CRITERIA'S ACTIVE HOURS ARE ON THE DAYS THEY
 * NAME.
 *
 * Through PUT /api/monitor/:id, as the Dashboard, the API, Terraform and
 * the MCP server write a monitor's steps, and the monitor's own read:
 *
 *   - the issue's criteria - judged Monday, dated on a Wednesday - is
 *     refused with a 400 that names the criteria and the window, and the
 *     steps stay as they were (on the old code it was a 200, and the
 *     criteria was judged on Wednesdays);
 *   - the hours the criteria form and Terraform write are taken, and a day
 *     left out is filled in;
 *   - a save that sends back a window the monitor holds - one the upgrade
 *     left as it pages, to be checked - is taken, and so is one that only
 *     its template holds, the template read for it;
 *   - each criteria is judged in its own zone.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11522000-0000-4000-8000-000000000002",
);
const MONITOR_ID: string = "11522000-0000-4000-8000-0000000000c1";
const TEMPLATE_ID: string = "11522000-0000-4000-8000-0000000000d1";
const OPERATIONAL_STATUS_ID: string = "11522000-0000-4000-8000-0000000000e1";

const BAD_DATA: number = 400;

const OSLO: string = "Europe/Oslo";
const NEW_YORK: string = "America/New_York";
const WARSAW: string = "Europe/Warsaw";

function dateTime(iso: string): JSONObject {
  return { _type: "DateTime", value: iso };
}

function weeklyJSON(windows: Array<JSONObject>): JSONObject {
  return {
    _type: "RestrictionTimes",
    value: {
      restrictionType: "Weekly",
      dayRestrictionTimes: null,
      weeklyRestrictionTimes: windows,
    },
  };
}

// The issue's window: Monday 08:00 to 18:00 in Oslo, dated on a Wednesday.
const MONDAY_DATED_ON_A_WEDNESDAY: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime("2026-01-07T07:00:00.000Z"),
  endTime: dateTime("2026-01-07T17:00:00.000Z"),
};

// Left as it pages by the upgrade: Monday 01:00 in Warsaw, a Sunday in New York.
const TO_CHECK_IN_NEW_YORK: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime(moment.tz("2026-01-12 01:00", WARSAW).toISOString()),
  endTime: dateTime(moment.tz("2026-01-12 09:00", WARSAW).toISOString()),
};

const ISSUE_REFUSAL: string =
  'The active hours of criteria "Access point is unstable" were not saved. activeHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T07:00:00.000Z, a Wednesday in Europe/Oslo, the criteria\'s time zone, but its startDay is Monday. A window of active hours is on the days it names: date its startTime on a Monday, such as 2026-01-05T07:00:00.000Z, or set its startDay to Wednesday.';

function criteriaJSON(data: {
  id?: string;
  name?: string;
  activeHours?: JSONObject;
  activeHoursTimezone?: string;
}): JSONObject {
  return {
    _type: "MonitorCriteriaInstance",
    value: {
      id: data.id || "access-point-unstable",
      name: data.name || "Access point is unstable",
      description: "",
      monitorStatusId: { _type: "ObjectID", value: OPERATIONAL_STATUS_ID },
      filterCondition: FilterCondition.All,
      filters: [{ checkOn: CheckOn.IsOnline, filterType: FilterType.False }],
      incidents: [],
      alerts: [],
      changeMonitorStatus: true,
      createIncidents: false,
      createAlerts: false,
      isEnabled: true,
      ...(data.activeHours
        ? {
            activeHours: data.activeHours,
            activeHoursTimezone: data.activeHoursTimezone,
          }
        : {}),
    },
  };
}

// A Ping monitor's steps, as the Dashboard sends them.
function stepsWith(...criteria: Array<JSONObject>): JSONObject {
  return {
    _type: "MonitorSteps",
    value: {
      monitorStepsInstanceArray: [
        {
          _type: "MonitorStep",
          value: {
            id: "step-1",
            monitorDestination: "10.0.0.20",
            monitorCriteria: {
              _type: "MonitorCriteria",
              value: { monitorCriteriaInstanceArray: criteria },
            },
          },
        },
      ],
      defaultMonitorStatusId: {
        _type: "ObjectID",
        value: OPERATIONAL_STATUS_ID,
      },
    },
  };
}

let server: DashboardRequestsOverHttp;
let caller: DatabaseCommonInteractionProps;
let monitors: InMemoryTable;
let templates: InMemoryTable;

function refusalOf(sent: SentRequest): string {
  const answer: JSONObject = (sent.answer || {}) as JSONObject;
  return String(answer["error"] || answer["message"] || "");
}

async function writeSteps(monitorSteps: JSONObject): Promise<SentRequest> {
  return await server.request("PUT", `/api/monitor/${MONITOR_ID}`, {
    data: { monitorSteps: monitorSteps },
  });
}

// The stored criteria, by id.
function storedCriteria(): Map<string, MonitorCriteriaInstance> {
  const steps: MonitorSteps = MonitorSteps.fromJSON(
    monitors.get(MONITOR_ID)!["monitorSteps"] as JSONObject,
  );
  const criteria: Map<string, MonitorCriteriaInstance> = new Map();

  for (const instance of steps.data!.monitorStepsInstanceArray[0]!.data!
    .monitorCriteria.data!.monitorCriteriaInstanceArray) {
    criteria.set(instance.data!.id, instance);
  }

  return criteria;
}

function windowsOf(hours: unknown): Array<Array<unknown>> {
  return (
    RestrictionTimes.fromJSON(hours as JSONObject).weeklyRestrictionTimes || []
  ).map((window: WeeklyResctriction): Array<unknown> => {
    return [
      window.startDay,
      WeeklyWindowDays.readTime(window.startTime)?.toISOString(),
      window.endDay,
      WeeklyWindowDays.readTime(window.endTime)?.toISOString(),
    ];
  });
}

beforeAll(async () => {
  server = new DashboardRequestsOverHttp();
  await server.start([new MonitorAPI().getRouter()]);
});

afterAll(async () => {
  await server.stop();
});

beforeEach(() => {
  server.requests.length = 0;
  caller = {
    ...customDomainCaller({
      permissions: [Permission.ProjectMember],
      projectId: PROJECT_ID,
    }),
    ...ON_HIGHEST_PLAN,
  };

  stubProjectDirectory({});
  everyServerProductIsOn();

  jest
    .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
    .mockImplementation(async (): Promise<DatabaseCommonInteractionProps> => {
      return caller;
    });

  monitors = useInMemoryTable(
    MonitorService as unknown as DatabaseService<BaseModel>,
    [
      {
        _id: MONITOR_ID,
        projectId: PROJECT_ID.toString(),
        name: "Office access point",
        monitorType: MonitorType.Ping,
        isArchived: false,
        labels: [],
        monitorTemplateId: TEMPLATE_ID,
        monitorSteps: stepsWith(
          criteriaJSON({
            id: "early-mondays",
            name: "Early Mondays",
            activeHours: weeklyJSON([TO_CHECK_IN_NEW_YORK]),
            activeHoursTimezone: NEW_YORK,
          }),
        ),
      },
    ],
  );

  templates = useInMemoryTable(
    MonitorTemplateService as unknown as DatabaseService<BaseModel>,
    [
      {
        _id: TEMPLATE_ID,
        projectId: PROJECT_ID.toString(),
        name: "Office access points",
        monitorType: MonitorType.Ping,
        monitorSteps: stepsWith(
          criteriaJSON({
            id: "late-mondays",
            name: "Late Mondays",
            activeHours: weeklyJSON([
              {
                ...TO_CHECK_IN_NEW_YORK,
                startTime: dateTime(
                  moment.tz("2026-01-12 02:00", WARSAW).toISOString(),
                ),
              },
            ]),
            activeHoursTimezone: NEW_YORK,
          }),
        ),
      },
    ],
  );

  jest
    .spyOn(MonitorStatusService, "findOneBy")
    .mockImplementation(async (): Promise<MonitorStatus> => {
      const status: MonitorStatus = new MonitorStatus();
      status.id = new ObjectID(OPERATIONAL_STATUS_ID);
      return status;
    });

  // Reference ownership is pinned by its own suite.
  jest
    .spyOn(MonitorStepsProjectValidator, "validateMonitorStepsBelongToProject")
    .mockResolvedValue(undefined);

  // An infrastructure step's resource binding is pinned by its own suite.
  jest
    .spyOn(InfrastructureResourceBinding, "bindMonitorSteps")
    .mockResolvedValue(false);

  // What a write of steps sets off after it is stored has suites of its own.
  jest
    .spyOn(MonitorProbeService, "pruneStaleLastMonitoringLogEntries")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(MonitorFeedService, "createMonitorFeedItem")
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("PUT /api/monitor/:id: a criteria's active hours", () => {
  test("REGRESSION #11522: Monday dated on a Wednesday is refused with a 400 that names the criteria and the window, and the steps stay as they were", async () => {
    const written: SentRequest = await writeSteps(
      stepsWith(
        criteriaJSON({
          activeHours: weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]),
          activeHoursTimezone: OSLO,
        }),
      ),
    );

    expect({ status: written.status, refusal: refusalOf(written) }).toEqual({
      status: BAD_DATA,
      refusal: ISSUE_REFUSAL,
    });
    expect(Array.from(storedCriteria().keys())).toEqual(["early-mondays"]);
  });

  test("the hours the criteria form writes are taken, and read back on their days", async () => {
    const hours: JSONObject = WorkingHours.fromSimpleHours({
      days: [0, 1, 2, 3, 4],
      from: "08:00",
      to: "18:00",
      timezone: OSLO,
    }).toJSON();

    const written: SentRequest = await writeSteps(
      stepsWith(
        criteriaJSON({ activeHours: hours, activeHoursTimezone: OSLO }),
      ),
    );

    expect({ status: written.status, refusal: refusalOf(written) }).toEqual({
      status: 200,
      refusal: "",
    });
    expect(
      WorkingHours.toSimpleHours({
        hours: storedCriteria().get("access-point-unstable")!.data!
          .activeHours as JSONObject,
        timezone: OSLO,
      }),
    ).toEqual({ days: [0, 1, 2, 3, 4], from: "08:00", to: "18:00" });
  });

  test("a window that leaves its days out is stored with them filled in", async () => {
    const written: SentRequest = await writeSteps(
      stepsWith(
        criteriaJSON({
          activeHours: weeklyJSON([
            {
              startTime: dateTime("2026-01-09T21:00:00.000Z"),
              endTime: dateTime("2026-01-10T05:00:00.000Z"),
            },
          ]),
          activeHoursTimezone: OSLO,
        }),
      ),
    );

    expect(written.status).toBe(200);
    expect(
      windowsOf(
        storedCriteria().get("access-point-unstable")!.data!.activeHours,
      ),
    ).toEqual([
      [
        "Friday",
        "2026-01-09T21:00:00.000Z",
        "Saturday",
        "2026-01-10T05:00:00.000Z",
      ],
    ]);
  });

  test("a save that sends back the monitor's window to check, as it holds it, is taken", async () => {
    const written: SentRequest = await writeSteps(
      stepsWith(
        criteriaJSON({
          id: "early-mondays",
          name: "Early Mondays, renamed",
          activeHours: weeklyJSON([TO_CHECK_IN_NEW_YORK]),
          activeHoursTimezone: NEW_YORK,
        }),
      ),
    );

    expect({ status: written.status, refusal: refusalOf(written) }).toEqual({
      status: 200,
      refusal: "",
    });
    expect(storedCriteria().get("early-mondays")!.data!.name).toBe(
      "Early Mondays, renamed",
    );
  });

  test("a window only its template holds - a sync of the template's criteria - is taken, the template read for it", async () => {
    const template: JSONObject = templates.get(TEMPLATE_ID)![
      "monitorSteps"
    ] as JSONObject;

    const written: SentRequest = await writeSteps(template);

    expect({ status: written.status, refusal: refusalOf(written) }).toEqual({
      status: 200,
      refusal: "",
    });
    expect(Array.from(storedCriteria().keys())).toEqual(["late-mondays"]);
  });

  test("the same window in a zone where neither holds it is refused", async () => {
    const written: SentRequest = await writeSteps(
      stepsWith(
        criteriaJSON({
          activeHours: weeklyJSON([TO_CHECK_IN_NEW_YORK]),
          activeHoursTimezone: "America/Chicago",
        }),
      ),
    );

    expect(written.status).toBe(BAD_DATA);
    expect(refusalOf(written)).toContain(
      "a Sunday in America/Chicago, the criteria's time zone, but its startDay is Monday",
    );
  });
});
