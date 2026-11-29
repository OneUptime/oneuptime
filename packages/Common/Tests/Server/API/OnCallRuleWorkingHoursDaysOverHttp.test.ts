import BaseAPI from "../../../Server/API/BaseAPI";
import CommonAPI from "../../../Server/API/CommonAPI";
import AlertEpisodeOnCallRuleService, {
  Service as AlertEpisodeOnCallRuleServiceType,
} from "../../../Server/Services/AlertEpisodeOnCallRuleService";
import AlertOnCallRuleService, {
  Service as AlertOnCallRuleServiceType,
} from "../../../Server/Services/AlertOnCallRuleService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import IncidentEpisodeOnCallRuleService, {
  Service as IncidentEpisodeOnCallRuleServiceType,
} from "../../../Server/Services/IncidentEpisodeOnCallRuleService";
import IncidentOnCallRuleService, {
  Service as IncidentOnCallRuleServiceType,
} from "../../../Server/Services/IncidentOnCallRuleService";
import ProjectReferenceCheck from "../../../Server/Utils/Database/ProjectReferenceCheck";
import AlertEpisodeOnCallRule from "../../../Models/DatabaseModels/AlertEpisodeOnCallRule";
import AlertOnCallRule from "../../../Models/DatabaseModels/AlertOnCallRule";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import IncidentEpisodeOnCallRule from "../../../Models/DatabaseModels/IncidentEpisodeOnCallRule";
import IncidentOnCallRule from "../../../Models/DatabaseModels/IncidentOnCallRule";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import OnCallRuleWhenToPage from "../../../Types/OnCallDutyPolicy/OnCallRuleWhenToPage";
import RestrictionTimes from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import WeeklyWindowDays from "../../../Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import Permission from "../../../Types/Permission";
import { customDomainCaller } from "./CustomDomainCallers";
import DashboardRequestsOverHttp, {
  SentRequest,
} from "../TestingUtils/DashboardRequestsOverHttp";
import {
  InMemoryTable,
  StoredRow,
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
 * #11522 OVER HTTP: AN ON-CALL RULE'S WORKING HOURS ARE ON THE DAYS THEY
 * NAME, THROUGH THE API AND TERRAFORM'S WRITES.
 *
 * Through the server's own routes for the four kinds of on-call rule, and
 * their services, with the rows in memory:
 *
 *   - the issue's write - a window named Monday, dated on a Wednesday - is
 *     refused with a 400 that names it, by every kind of rule, and nothing
 *     is written; on the old code it was a 200, and the rule waited for
 *     Wednesday;
 *   - Terraform's writes - JSON, both spellings of the type, times with an
 *     offset - are stored exactly as sent when on their days, a day they
 *     leave out filled in;
 *   - an update that sends back a window the rule holds is taken; one that
 *     writes the issue's window over others is refused, and the rule keeps
 *     its hours;
 *   - a new time zone written alone keeps the hours on the clock.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11522000-0000-4000-8000-000000000001",
);
const RULE_ID: string = "11522000-0000-4000-8000-0000000000a1";
const STALE_RULE_ID: string = "11522000-0000-4000-8000-0000000000a2";

const WARSAW: string = "Europe/Warsaw";
const NEW_YORK: string = "America/New_York";

const ALERT_RULE_ROUTE: string = "/api/alert-on-call-rule";

function dateTime(iso: string): JSONObject {
  return { _type: ObjectType.DateTime, value: iso };
}

function wall(text: string, zone: string): string {
  return moment.tz(text, "YYYY-MM-DD HH:mm", zone).toDate().toISOString();
}

function hoursOf(
  windows: Array<JSONObject>,
  type: JSONObject = { restrictionType: "Weekly" },
): JSONObject {
  return {
    _type: ObjectType.RestrictionTimes,
    value: {
      ...type,
      dayRestrictionTimes: null,
      weeklyRestrictionTimes: windows,
    },
  };
}

// As the database transformer hands a stored value to the service.
function stored(value: JSONObject): RestrictionTimes {
  return (
    RestrictionTimes.getDatabaseTransformer() as unknown as {
      from: (value: JSONObject) => RestrictionTimes;
    }
  ).from(value);
}

// A stored row's hours, as written to the table.
function storedHours(row: StoredRow | undefined): JSONObject {
  const value: unknown = row?.["workingHours"];
  return value instanceof RestrictionTimes
    ? value.toDatabaseJSON()
    : (value as JSONObject);
}

function spansOf(hours: unknown, zone: string): string {
  return WorkingHours.getSpans({
    hours: hours as JSONObject,
    timezone: zone,
  })
    .map((span: { days: Array<number>; from: string; to: string }): string => {
      return `${span.days.join(",")} ${span.from}-${span.to}`;
    })
    .join("; ");
}

// The issue's window: Monday 09:00 to 17:00 in Warsaw, dated on a Wednesday.
const MONDAY_DATED_ON_A_WEDNESDAY: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime("2026-01-07T08:00:00.000Z"),
  endTime: dateTime("2026-01-07T16:00:00.000Z"),
};

const ISSUE_REFUSAL: string =
  "workingHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T08:00:00.000Z, a Wednesday in Europe/Warsaw, the rule's time zone, but its startDay is Monday. A window of working hours is on the days it names: date its startTime on a Monday, such as 2026-01-05T08:00:00.000Z, or set its startDay to Wednesday.";

// Monday to Friday, 09:00 to 17:00 in Warsaw, as Terraform writes them.
function terraformWeek(): Array<JSONObject> {
  return ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"].map(
    (day: string, index: number): JSONObject => {
      const date: string = `2026-01-${String(12 + index).padStart(2, "0")}`;
      return {
        startDay: day,
        endDay: day,
        startTime: dateTime(`${date}T09:00:00+01:00`),
        endTime: dateTime(`${date}T17:00:00+01:00`),
      };
    },
  );
}

// A window the migration left as it pages: Monday 01:00 in Warsaw, a Sunday in New York.
const TO_CHECK_IN_NEW_YORK: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime(wall("2026-01-12 01:00", WARSAW)),
  endTime: dateTime(wall("2026-01-12 09:00", WARSAW)),
};

let server: DashboardRequestsOverHttp;
let caller: DatabaseCommonInteractionProps;
let rules: InMemoryTable;

function refusalOf(sent: SentRequest): string {
  const answer: JSONObject = (sent.answer || {}) as JSONObject;
  return String(answer["error"] || answer["message"] || "");
}

function ruleWrite(data: JSONObject): JSONObject {
  return {
    name: "Low alerts in working hours",
    isEnabled: true,
    whenToPage: OnCallRuleWhenToPage.WorkingHours,
    ...data,
  };
}

beforeAll(async () => {
  server = new DashboardRequestsOverHttp();
  await server.start([
    new BaseAPI<AlertOnCallRule, AlertOnCallRuleServiceType>(
      AlertOnCallRule,
      AlertOnCallRuleService,
    ).getRouter(),
    new BaseAPI<IncidentOnCallRule, IncidentOnCallRuleServiceType>(
      IncidentOnCallRule,
      IncidentOnCallRuleService,
    ).getRouter(),
    new BaseAPI<AlertEpisodeOnCallRule, AlertEpisodeOnCallRuleServiceType>(
      AlertEpisodeOnCallRule,
      AlertEpisodeOnCallRuleService,
    ).getRouter(),
    new BaseAPI<
      IncidentEpisodeOnCallRule,
      IncidentEpisodeOnCallRuleServiceType
    >(IncidentEpisodeOnCallRule, IncidentEpisodeOnCallRuleService).getRouter(),
  ]);
});

afterAll(async () => {
  await server.stop();
});

beforeEach(() => {
  server.requests.length = 0;
  caller = {
    ...customDomainCaller({
      permissions: [Permission.ProjectAdmin],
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

  // What a rule names is checked by suites of its own.
  jest
    .spyOn(ProjectReferenceCheck, "validateCreate")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(ProjectReferenceCheck, "validateUpdate")
    .mockResolvedValue(undefined as never);

  rules = useInMemoryTable(
    AlertOnCallRuleService as unknown as DatabaseService<BaseModel>,
    [
      {
        _id: RULE_ID,
        projectId: PROJECT_ID.toString(),
        name: "Low alerts in working hours",
        isEnabled: true,
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHours: stored(
          WorkingHours.fromSimpleHours({
            days: [0, 1, 2, 3, 4],
            from: "09:00",
            to: "17:00",
            timezone: WARSAW,
          }).toDatabaseJSON(),
        ),
        workingHoursTimezone: WARSAW,
      },
      {
        _id: STALE_RULE_ID,
        projectId: PROJECT_ID.toString(),
        name: "Early Mondays",
        isEnabled: true,
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHours: stored(hoursOf([TO_CHECK_IN_NEW_YORK])),
        workingHoursTimezone: NEW_YORK,
      },
    ],
  );

  for (const service of [
    IncidentOnCallRuleService,
    AlertEpisodeOnCallRuleService,
    IncidentEpisodeOnCallRuleService,
  ]) {
    useInMemoryTable(service as unknown as DatabaseService<BaseModel>, []);
  }
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("POST: a new rule's working hours", () => {
  test.each([
    ["an alert rule", ALERT_RULE_ROUTE],
    ["an incident rule", "/api/incident-on-call-rule"],
    ["an alert episode rule", "/api/alert-episode-on-call-rule"],
    ["an incident episode rule", "/api/incident-episode-on-call-rule"],
  ])(
    "REGRESSION #11522: %s naming Monday with a Wednesday-dated time is refused with a 400 that names the window",
    async (_name: string, route: string) => {
      const sent: SentRequest = await server.request("POST", route, {
        data: ruleWrite({
          workingHours: hoursOf([MONDAY_DATED_ON_A_WEDNESDAY]),
          workingHoursTimezone: WARSAW,
        }),
      });

      expect({ status: sent.status, refusal: refusalOf(sent) }).toEqual({
        status: 400,
        refusal: ISSUE_REFUSAL,
      });
    },
  );

  test("nothing is written for the refused rule", async () => {
    await server.request("POST", ALERT_RULE_ROUTE, {
      data: ruleWrite({
        workingHours: hoursOf([MONDAY_DATED_ON_A_WEDNESDAY]),
        workingHoursTimezone: WARSAW,
      }),
    });

    expect(rules.inserts).toHaveLength(0);
  });

  test("Terraform's write of Monday to Friday - both spellings, times with an offset - keeps every key, day and moment it sent", async () => {
    const sent: JSONObject = hoursOf(terraformWeek(), {
      restrictionType: "Weekly",
      restictionType: "Weekly",
    });

    const written: SentRequest = await server.request(
      "POST",
      ALERT_RULE_ROUTE,
      { data: ruleWrite({ workingHours: sent, workingHoursTimezone: WARSAW }) },
    );

    expect({ status: written.status, refusal: refusalOf(written) }).toEqual({
      status: 200,
      refusal: "",
    });

    /*
     * The API reads a DateTime into a moment before the service sees it,
     * so what Terraform compares - each key, each day and each moment, as
     * its subset check does - is what is held to.
     */
    const kept: JSONObject = storedHours(rules.inserts[0]);
    const keptValue: JSONObject = kept["value"] as JSONObject;

    expect(Object.keys(keptValue).sort()).toEqual(
      Object.keys(sent["value"] as JSONObject).sort(),
    );
    expect(keptValue["restictionType"]).toBe("Weekly");
    expect(
      (keptValue["weeklyRestrictionTimes"] as Array<JSONObject>).map(
        (window: JSONObject): Array<unknown> => {
          return [
            window["startDay"],
            WeeklyWindowDays.readTime(window["startTime"])?.toISOString(),
            window["endDay"],
            WeeklyWindowDays.readTime(window["endTime"])?.toISOString(),
          ];
        },
      ),
    ).toEqual(
      terraformWeek().map((window: JSONObject): Array<unknown> => {
        return [
          window["startDay"],
          WeeklyWindowDays.readTime(window["startTime"])?.toISOString(),
          window["endDay"],
          WeeklyWindowDays.readTime(window["endTime"])?.toISOString(),
        ];
      }),
    );
    expect(spansOf(kept, WARSAW)).toBe("0,1,2,3,4 09:00-17:00");
  });

  test("a write that leaves a window's days out has them filled in from its times", async () => {
    const written: SentRequest = await server.request(
      "POST",
      ALERT_RULE_ROUTE,
      {
        data: ruleWrite({
          workingHours: hoursOf([
            {
              startTime: dateTime(wall("2026-01-09 17:00", WARSAW)),
              endTime: dateTime(wall("2026-01-12 09:00", WARSAW)),
            },
          ]),
          workingHoursTimezone: WARSAW,
        }),
      },
    );

    expect(written.status).toBe(200);
    expect(
      (
        (storedHours(rules.inserts[0])["value"] as JSONObject)[
          "weeklyRestrictionTimes"
        ] as Array<JSONObject>
      ).map((window: JSONObject): string => {
        return `${String(window["startDay"])}-${String(window["endDay"])}`;
      }),
    ).toEqual(["Friday-Monday"]);
  });
});

describe("PUT: an update of a rule's working hours", () => {
  test("the issue's window written over a rule's hours is refused, and the rule keeps them", async () => {
    const sent: SentRequest = await server.request(
      "PUT",
      `${ALERT_RULE_ROUTE}/${RULE_ID}`,
      {
        data: {
          workingHours: hoursOf([MONDAY_DATED_ON_A_WEDNESDAY]),
        },
      },
    );

    expect({ status: sent.status, refusal: refusalOf(sent) }).toEqual({
      status: 400,
      refusal: ISSUE_REFUSAL,
    });
    expect(spansOf(storedHours(rules.get(RULE_ID)), WARSAW)).toBe(
      "0,1,2,3,4 09:00-17:00",
    );
  });

  test("a save that sends back a window to check as the rule holds it is taken", async () => {
    const sent: SentRequest = await server.request(
      "PUT",
      `${ALERT_RULE_ROUTE}/${STALE_RULE_ID}`,
      {
        data: {
          name: "Early Mondays, renamed",
          whenToPage: OnCallRuleWhenToPage.WorkingHours,
          workingHours: hoursOf([TO_CHECK_IN_NEW_YORK]),
          workingHoursTimezone: NEW_YORK,
        },
      },
    );

    expect({ status: sent.status, refusal: refusalOf(sent) }).toEqual({
      status: 200,
      refusal: "",
    });
    expect(rules.get(STALE_RULE_ID)?.["name"]).toBe("Early Mondays, renamed");
  });

  test("a new time zone written alone keeps the hours on the clock: Monday to Friday, 09:00 to 17:00 in New York", async () => {
    const sent: SentRequest = await server.request(
      "PUT",
      `${ALERT_RULE_ROUTE}/${RULE_ID}`,
      { data: { workingHoursTimezone: NEW_YORK } },
    );

    expect({ status: sent.status, refusal: refusalOf(sent) }).toEqual({
      status: 200,
      refusal: "",
    });

    const row: StoredRow | undefined = rules.get(RULE_ID);

    expect(row?.["workingHoursTimezone"]).toBe(NEW_YORK);
    expect(spansOf(storedHours(row), NEW_YORK)).toBe("0,1,2,3,4 09:00-17:00");

    // And on their days there: each window names the day it is on.
    for (const window of (storedHours(row)["value"] as JSONObject)[
      "weeklyRestrictionTimes"
    ] as Array<JSONObject>) {
      expect(
        WeeklyWindowDays.readTimeOnClock(window["startTime"], NEW_YORK)?.day,
      ).toBe(window["startDay"]);
    }
  });
});
