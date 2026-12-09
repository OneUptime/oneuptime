import OnCallDutyPolicyEscalationRuleScheduleService from "../../../../Server/Services/OnCallDutyPolicyEscalationRuleScheduleService";
import OnCallDutyPolicyScheduleService from "../../../../Server/Services/OnCallDutyPolicyScheduleService";
import logger from "../../../../Server/Utils/Logger";
import OnCallPolicyOffHours from "../../../../Server/Utils/OnCall/OnCallPolicyOffHours";
import ObjectID from "../../../../Types/ObjectID";
import { OffHoursAt } from "../../../../Types/OnCallDutyPolicy/ScheduleOnCallHours";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * WHICH OF A POLICY'S SCHEDULES IN THEIR OFF HOURS BEGINS ITS HOURS FIRST
 * (#12654) - what a page that reached nobody waits for.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12654000-0000-4000-8000-000000000201",
);
const POLICY_ID: ObjectID = new ObjectID(
  "12654000-0000-4000-8000-000000000202",
);
const OFFICE: ObjectID = new ObjectID("12654000-0000-4000-8000-0000000002a1");
const EARLY: ObjectID = new ObjectID("12654000-0000-4000-8000-0000000002a2");
const AROUND_THE_CLOCK: ObjectID = new ObjectID(
  "12654000-0000-4000-8000-0000000002a3",
);

const AT: Date = new Date("2026-12-04T20:00:00.000Z");
const MONDAY_0800: Date = new Date("2026-12-07T07:00:00.000Z");
const MONDAY_0600: Date = new Date("2026-12-07T05:00:00.000Z");

const NAMES: Record<string, string> = {
  [OFFICE.toString()]: "Office hours",
  [EARLY.toString()]: "Early shift",
  [AROUND_THE_CLOCK.toString()]: "24/7",
};

let offHoursOf: Record<string, OffHoursAt>;
let reads: Array<string>;
let errors: Array<string>;

function rows(scheduleIds: Array<ObjectID>): Array<unknown> {
  return scheduleIds.map((id: ObjectID) => {
    return {
      onCallDutyPolicyScheduleId: id,
      onCallDutyPolicySchedule: {
        name: NAMES[id.toString()],
        timezone: "Europe/Copenhagen",
      },
    };
  });
}

beforeEach(() => {
  offHoursOf = {
    [OFFICE.toString()]: { isOffHours: true, onCallHoursBeginAt: MONDAY_0800 },
    [EARLY.toString()]: { isOffHours: true, onCallHoursBeginAt: MONDAY_0600 },
    [AROUND_THE_CLOCK.toString()]: {
      isOffHours: false,
      onCallHoursBeginAt: null,
    },
  };
  reads = [];
  errors = [];

  jest.spyOn(logger, "error").mockImplementation(((message: unknown) => {
    errors.push(String(message));
  }) as never);

  jest
    .spyOn(OnCallDutyPolicyScheduleService, "getOffHoursInSchedule")
    .mockImplementation((async (scheduleId: ObjectID) => {
      reads.push(scheduleId.toString());
      return offHoursOf[scheduleId.toString()]!;
    }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("OnCallPolicyOffHours.getFirstToBegin", () => {
  test("reads the policy's own schedules, and names the one in its off hours", async () => {
    const findBy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockResolvedValue(rows([OFFICE]) as never);

    const first: Awaited<
      ReturnType<typeof OnCallPolicyOffHours.getFirstToBegin>
    > = await OnCallPolicyOffHours.getFirstToBegin({
      projectId: PROJECT_ID,
      onCallDutyPolicyId: POLICY_ID,
      at: AT,
    });

    expect(
      (findBy.mock.calls[0]![0] as { query: Record<string, unknown> }).query,
    ).toEqual({ projectId: PROJECT_ID, onCallDutyPolicyId: POLICY_ID });
    expect(first).toEqual({
      scheduleId: OFFICE,
      scheduleName: "Office hours",
      timezone: "Europe/Copenhagen",
      onCallHoursBeginAt: MONDAY_0800,
    });
  });

  test("of several in their off hours, the first whose hours begin", async () => {
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockResolvedValue(rows([OFFICE, AROUND_THE_CLOCK, EARLY]) as never);

    const first: Awaited<
      ReturnType<typeof OnCallPolicyOffHours.getFirstToBegin>
    > = await OnCallPolicyOffHours.getFirstToBegin({
      projectId: PROJECT_ID,
      onCallDutyPolicyId: POLICY_ID,
      at: AT,
    });

    expect(first?.scheduleName).toBe("Early shift");
    expect(first?.onCallHoursBeginAt).toEqual(MONDAY_0600);
  });

  test("a schedule several rules page is read once", async () => {
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockResolvedValue(rows([OFFICE, OFFICE, OFFICE]) as never);

    await OnCallPolicyOffHours.getFirstToBegin({
      projectId: PROJECT_ID,
      onCallDutyPolicyId: POLICY_ID,
      at: AT,
    });

    expect(reads).toEqual([OFFICE.toString()]);
  });

  test("none in its off hours: nothing to wait for", async () => {
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockResolvedValue(rows([AROUND_THE_CLOCK]) as never);

    await expect(
      OnCallPolicyOffHours.getFirstToBegin({
        projectId: PROJECT_ID,
        onCallDutyPolicyId: POLICY_ID,
        at: AT,
      }),
    ).resolves.toBeNull();
  });

  test("hours that begin at the moment, or before it, are not waited for", async () => {
    offHoursOf[OFFICE.toString()] = {
      isOffHours: true,
      onCallHoursBeginAt: AT,
    };
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockResolvedValue(rows([OFFICE]) as never);

    await expect(
      OnCallPolicyOffHours.getFirstToBegin({
        projectId: PROJECT_ID,
        onCallDutyPolicyId: POLICY_ID,
        at: AT,
      }),
    ).resolves.toBeNull();
  });

  test("never throws: rules that cannot be read are no off hours, and say so in the log", async () => {
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockRejectedValue(new Error("the database is away") as never);

    await expect(
      OnCallPolicyOffHours.getFirstToBegin({
        projectId: PROJECT_ID,
        onCallDutyPolicyId: POLICY_ID,
        at: AT,
      }),
    ).resolves.toBeNull();
    expect(errors[0]).toContain("to tell whether they are in their off hours");
  });

  test("one schedule that cannot be read is skipped; the others still count", async () => {
    jest
      .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
      .mockResolvedValue(rows([EARLY, OFFICE]) as never);
    jest
      .spyOn(OnCallDutyPolicyScheduleService, "getOffHoursInSchedule")
      .mockImplementation((async (scheduleId: ObjectID) => {
        if (scheduleId.toString() === EARLY.toString()) {
          throw new Error("layers unreadable");
        }
        return offHoursOf[scheduleId.toString()]!;
      }) as never);

    const first: Awaited<
      ReturnType<typeof OnCallPolicyOffHours.getFirstToBegin>
    > = await OnCallPolicyOffHours.getFirstToBegin({
      projectId: PROJECT_ID,
      onCallDutyPolicyId: POLICY_ID,
      at: AT,
    });

    expect(first?.scheduleName).toBe("Office hours");
  });
});
