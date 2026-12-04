import OnCallDutyPolicyEscalationRule from "../../../../Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyExecutionLog from "../../../../Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import User from "../../../../Models/DatabaseModels/User";
import OnCallDutyPolicyEscalationRuleScheduleService from "../../../../Server/Services/OnCallDutyPolicyEscalationRuleScheduleService";
import OnCallDutyPolicyExecutionLogService from "../../../../Server/Services/OnCallDutyPolicyExecutionLogService";
import OnCallDutyPolicyScheduleService, {
  ScheduleLayerProps,
} from "../../../../Server/Services/OnCallDutyPolicyScheduleService";
import EventInterval from "../../../../Types/Events/EventInterval";
import ObjectID from "../../../../Types/ObjectID";
import { LayerProps } from "../../../../Types/OnCallDutyPolicy/Layer";
import {
  getOnCallPolicyRunWaitingMessage,
  OnCallPolicyRunWaitReason,
  readOnCallPolicyRunWaitReason,
} from "../../../../Types/OnCallDutyPolicy/OnCallDutyPolicyRunWait";
import { ON_CALL_POLICY_RUN_NOBODY_NOTIFIED_MESSAGE } from "../../../../Types/OnCallDutyPolicy/OnCallDutyPolicyRunEnding";
import OnCallDutyPolicyStatus from "../../../../Types/OnCallDutyPolicy/OnCallDutyPolicyStatus";
import WorkingHours from "../../../../Types/OnCallDutyPolicy/WorkingHours";
import UserNotificationEventType from "../../../../Types/UserNotification/UserNotificationEventType";
import {
  rotation,
  tzInstant,
} from "../../../Types/OnCallDutyPolicy/CalendarFeedTestFixtures";
import EmptyLevelWorld, {
  PRIMARY,
  SECONDARY,
  Trigger,
} from "./EmptyLevelWorld";
import { ANA, BOB, PROJECT_ID } from "./PassOnWorld";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A PAGE THAT FINDS A SCHEDULE IN ITS OFF HOURS WAITS FOR ITS ON-CALL HOURS
 * (#12654) - THE ENGINE, END TO END, ON A CLOCK THAT ONLY MOVES WHEN TOLD.
 *
 * The customer's team is on call Monday to Friday, 08:00 to 16:00 in
 * Copenhagen. An alert at 20:00 on a Friday went through the policy's levels,
 * found nobody on call in the schedule, and ended "No One Notified": the page
 * was never sent, not even on Monday morning. A schedule set to cover only
 * its layers' active hours is meant to have nobody on call then - and a page
 * that reaches nobody in its off hours waits for its on-call hours to begin,
 * then pages again from the first level: at 08:00 on Monday, Ana is paged.
 *
 * The real code runs: the run started as OneUptime starts one, its levels
 * paging, the pass ending, the schedule's on-call hours worked out from its
 * layers (ScheduleOnCallHours), the run held, and started again as the
 * worker starts a waiting run (startWaitingRun). Only storage is in memory
 * (EmptyLevelWorld).
 */

const COPENHAGEN: string = "Europe/Copenhagen";

// Friday 16 October 2026, 20:00 in Copenhagen (CEST): off hours.
const FRIDAY_EVENING: Date = new Date("2026-10-16T18:00:00.000Z");
// Monday 19 October 2026, 08:00 in Copenhagen: the hours begin.
const MONDAY_MORNING: Date = new Date("2026-10-19T06:00:00.000Z");

let world: EmptyLevelWorld;

// Whether each schedule covers only its layers' active hours, by id.
let coversOnlyActiveHours: Record<string, boolean>;
// Each schedule's layers, by id: office hours unless a test says.
let layersOf: Record<string, Array<LayerProps>>;
// The rows the atomic hold wrote, in order.
let holds: Array<Record<string, unknown>>;

function officeHours(users: Array<ObjectID> = [ANA]): LayerProps {
  return {
    users: users.map((id: ObjectID): User => {
      const user: User = new User();
      user.id = id;
      return user;
    }),
    startDateTimeOfLayer: tzInstant("2026-01-05 08:00", COPENHAGEN),
    handOffTime: tzInstant("2026-01-12 08:00", COPENHAGEN),
    rotation: rotation(EventInterval.Week, 1),
    restrictionTimes: WorkingHours.fromSimpleHours({
      days: [0, 1, 2, 3, 4],
      from: "08:00",
      to: "16:00",
      timezone: COPENHAGEN,
    }),
    timezone: COPENHAGEN,
    layerId: "office-hours",
  };
}

beforeEach(() => {
  world = new EmptyLevelWorld();
  world.install();
  world.clock = new Date(FRIDAY_EVENING);

  coversOnlyActiveHours = {
    [PRIMARY.toString()]: true,
    [SECONDARY.toString()]: true,
  };
  layersOf = {
    [PRIMARY.toString()]: [officeHours()],
    [SECONDARY.toString()]: [officeHours([BOB])],
  };
  holds = [];

  /*
   * The rows of the policy's rules that page a schedule: by rule, as the
   * world reads them, and for the whole policy, with each schedule's name
   * and zone - what OnCallPolicyOffHours reads.
   */
  jest
    .spyOn(OnCallDutyPolicyEscalationRuleScheduleService, "findBy")
    .mockImplementation((async (data: { query: Record<string, unknown> }) => {
      const ruleId: unknown = data.query["onCallDutyPolicyEscalationRuleId"];

      const rows: Array<{
        ruleId: string;
        scheduleId: ObjectID;
        pageNextInRotation: boolean;
      }> = Object.entries(world.ruleSchedules).flatMap(
        ([id, schedules]: [
          string,
          Array<{ scheduleId: ObjectID; pageNextInRotation: boolean }>,
        ]) => {
          return schedules.map(
            (row: { scheduleId: ObjectID; pageNextInRotation: boolean }) => {
              return { ruleId: id, ...row };
            },
          );
        },
      );

      return rows
        .filter((row: { ruleId: string }) => {
          return ruleId === undefined || row.ruleId === String(ruleId);
        })
        .map((row: { scheduleId: ObjectID; pageNextInRotation: boolean }) => {
          return {
            onCallDutyPolicyScheduleId: row.scheduleId,
            pageNextInRotation: row.pageNextInRotation,
            onCallDutyPolicySchedule: {
              name:
                row.scheduleId.toString() === PRIMARY.toString()
                  ? "Office hours"
                  : "Second line",
              timezone: COPENHAGEN,
            },
          };
        });
    }) as never);

  // The schedule's layers and its setting, as the roster reads them.
  jest
    .spyOn(OnCallDutyPolicyScheduleService, "getScheduleLayerProps")
    .mockImplementation((async (data: { scheduleId: ObjectID }) => {
      const key: string = data.scheduleId.toString();

      return {
        layerProps: layersOf[key] || [],
        projectId: PROJECT_ID,
        scheduleUserIds: [],
        coversOnlyActiveHours: coversOnlyActiveHours[key] === true,
      } as ScheduleLayerProps;
    }) as never);

  // The hold's one atomic UPDATE ... WHERE status = Executing.
  jest
    .spyOn(OnCallDutyPolicyExecutionLogService as never, "getRepository")
    .mockReturnValue({
      update: async (
        criteria: Record<string, unknown>,
        data: Record<string, unknown>,
      ) => {
        const run: OnCallDutyPolicyExecutionLog | undefined = world.runs.find(
          (row: OnCallDutyPolicyExecutionLog) => {
            return (
              row.id?.toString() === String(criteria["_id"]) &&
              row.status === criteria["status"]
            );
          },
        );

        if (!run) {
          return { affected: 0 };
        }

        holds.push(data);
        Object.assign(run, data);
        world.runStatuses.push(data["status"] as OnCallDutyPolicyStatus);

        return { affected: 1 };
      },
    } as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the customer's alert at 20:00 on a Friday, to a team on call 08:00 to 16:00", () => {
  let level1: OnCallDutyPolicyEscalationRule;

  beforeEach(async () => {
    world.repeatsAllowed = 2;
    world.onCall[PRIMARY.toString()] = null;
    level1 = world.addLevel({ order: 1, schedules: [{ scheduleId: PRIMARY }] });

    await world.startAsOneUptimeDoes(Trigger.Alert);
  });

  test("REGRESSION (#12654): the run does not end having notified nobody - it waits", () => {
    expect(world.pagedNames()).toEqual([]);
    expect(world.run.status).toBe(OnCallDutyPolicyStatus.Waiting);
    expect(world.run.statusMessage).not.toBe(
      ON_CALL_POLICY_RUN_NOBODY_NOTIFIED_MESSAGE,
    );
    expect(world.runStatuses).not.toContain(
      OnCallDutyPolicyStatus.CompletedWithNoNotifications,
    );
  });

  test("it waits until the schedule's on-call hours begin: Monday 08:00 in Copenhagen", () => {
    expect(world.run.pagingStartsAt?.toISOString()).toBe(
      MONDAY_MORNING.toISOString(),
    );
  });

  test("its message says why and until when, in the schedule's zone - and reads back as waiting for on-call hours", () => {
    expect(world.run.statusMessage).toBe(
      getOnCallPolicyRunWaitingMessage({
        pagingStartsAt: MONDAY_MORNING,
        timezone: COPENHAGEN,
        now: FRIDAY_EVENING,
        isWaitingForWorkingHours: false,
        isWaitingForOnCallHours: true,
      }),
    );
    expect(world.run.statusMessage).toMatch(
      /^Waiting for on-call hours\. Paging starts .*08:00.*\(Europe\/Copenhagen\)\.$/,
    );
    expect(readOnCallPolicyRunWaitReason(world.run.statusMessage)).toBe(
      OnCallPolicyRunWaitReason.OnCallHours,
    );
  });

  test("its place in the levels is cleared, so it starts again from the first; its pass is kept", () => {
    expect(holds).toHaveLength(1);
    expect(holds[0]).toMatchObject({
      status: OnCallDutyPolicyStatus.Waiting,
      lastExecutedEscalationRuleId: null,
      lastExecutedEscalationRuleOrder: null,
      lastEscalationRuleExecutedAt: null,
      executeNextEscalationRuleInMinutes: 0,
    });
    expect(world.run.onCallPolicyExecutionRepeatCount).toBe(1);
  });

  test("the level still says it found nobody on call, as it always did", () => {
    expect(
      world.linesAbout(level1).map((line: { message: string }) => {
        return line.message;
      }),
    ).toContain("Skipped because no active users are found in this schedule.");
  });

  test("the worker's escalation ticks leave it alone over the weekend: it is not executing", async () => {
    expect(await world.tick(60)).toBeNull();
    expect(await world.tick(24 * 60)).toBeNull();
    expect(world.pagedNames()).toEqual([]);
    expect(world.run.status).toBe(OnCallDutyPolicyStatus.Waiting);
  });

  test("REGRESSION (#12654): Monday at 08:00, the worker starts it and Ana is paged at the first level", async () => {
    world.clock = new Date(MONDAY_MORNING.getTime() + 30 * 1000);
    world.onCall[PRIMARY.toString()] = { userId: ANA, coveredUserId: null };

    expect(await world.startWaitingRun()).toBe(true);

    expect(world.pagedNames()).toEqual(["Ana Lopez"]);
    expect(world.pagedBy(level1)).toEqual(["Ana Lopez"]);
    expect(world.run.status).toBe(OnCallDutyPolicyStatus.Executing);
  });

  test("Monday at 08:00 with still nobody on call - a gap inside the hours - the run ends as it always did, and does not wait again", async () => {
    world.clock = new Date(MONDAY_MORNING.getTime() + 60 * 1000);

    expect(await world.startWaitingRun()).toBe(true);

    expect(world.pagedNames()).toEqual([]);
    expect(world.run.status).toBe(
      OnCallDutyPolicyStatus.CompletedWithNoNotifications,
    );
    expect(holds).toHaveLength(1);
  });
});

describe("what is held, and what is not", () => {
  test("a schedule that covers around the clock: the run ends having notified nobody, exactly as before", async () => {
    coversOnlyActiveHours[PRIMARY.toString()] = false;
    world.onCall[PRIMARY.toString()] = null;
    world.addLevel({ order: 1, schedules: [{ scheduleId: PRIMARY }] });

    await world.startAsOneUptimeDoes();

    expect(world.run.status).toBe(
      OnCallDutyPolicyStatus.CompletedWithNoNotifications,
    );
    expect(world.run.statusMessage).toBe(
      ON_CALL_POLICY_RUN_NOBODY_NOTIFIED_MESSAGE,
    );
    expect(holds).toEqual([]);
  });

  test("inside the on-call hours, nobody on call is a gap: the run ends, and does not wait", async () => {
    // Monday 10:00 in Copenhagen.
    world.clock = new Date("2026-10-19T08:00:00.000Z");
    world.onCall[PRIMARY.toString()] = null;
    world.addLevel({ order: 1, schedules: [{ scheduleId: PRIMARY }] });

    await world.startAsOneUptimeDoes();

    expect(world.run.status).toBe(
      OnCallDutyPolicyStatus.CompletedWithNoNotifications,
    );
    expect(holds).toEqual([]);
  });

  test("a pass that reached somebody is not held: a 24/7 person on a later level is paged at once", async () => {
    world.onCall[PRIMARY.toString()] = null;
    world.addLevel({ order: 1, schedules: [{ scheduleId: PRIMARY }] });
    world.addLevel({ order: 2, users: [BOB] });

    await world.startAsOneUptimeDoes();

    expect(world.pagedNames()).toEqual(["Bob Smith"]);
    expect(world.run.status).toBe(OnCallDutyPolicyStatus.Executing);
    expect(holds).toEqual([]);
  });

  test("a policy with no schedule in it - only empty levels - ends as before", async () => {
    world.addLevel({ order: 1 });

    await world.startAsOneUptimeDoes();

    expect(world.run.status).toBe(
      OnCallDutyPolicyStatus.CompletedWithNoNotifications,
    );
    expect(holds).toEqual([]);
  });

  test("two schedules in their off hours: it waits for the first whose hours begin", async () => {
    // The second line is on call from 06:00 on Monday.
    layersOf[SECONDARY.toString()] = [
      {
        ...officeHours([BOB]),
        restrictionTimes: WorkingHours.fromSimpleHours({
          days: [0, 1, 2, 3, 4],
          from: "06:00",
          to: "16:00",
          timezone: COPENHAGEN,
        }),
      },
    ];
    world.onCall[PRIMARY.toString()] = null;
    world.onCall[SECONDARY.toString()] = null;
    world.addLevel({ order: 1, schedules: [{ scheduleId: PRIMARY }] });
    world.addLevel({ order: 2, schedules: [{ scheduleId: SECONDARY }] });

    await world.startAsOneUptimeDoes();

    expect(world.run.status).toBe(OnCallDutyPolicyStatus.Waiting);
    expect(world.run.pagingStartsAt?.toISOString()).toBe(
      "2026-10-19T04:00:00.000Z",
    );
  });

  test("one schedule in its off hours and one around the clock with a gap: it waits for the one with hours", async () => {
    coversOnlyActiveHours[SECONDARY.toString()] = false;
    world.onCall[PRIMARY.toString()] = null;
    world.onCall[SECONDARY.toString()] = null;
    world.addLevel({ order: 1, schedules: [{ scheduleId: SECONDARY }] });
    world.addLevel({ order: 2, schedules: [{ scheduleId: PRIMARY }] });

    await world.startAsOneUptimeDoes();

    expect(world.run.status).toBe(OnCallDutyPolicyStatus.Waiting);
    expect(world.run.pagingStartsAt?.toISOString()).toBe(
      MONDAY_MORNING.toISOString(),
    );
  });

  test("a schedule whose layers cannot be read is not in its off hours: the run ends as before, and says why in the log", async () => {
    jest
      .spyOn(OnCallDutyPolicyScheduleService, "getScheduleLayerProps")
      .mockRejectedValue(new Error("the database is away") as never);
    world.onCall[PRIMARY.toString()] = null;
    world.addLevel({ order: 1, schedules: [{ scheduleId: PRIMARY }] });

    await world.startAsOneUptimeDoes();

    expect(world.run.status).toBe(
      OnCallDutyPolicyStatus.CompletedWithNoNotifications,
    );
    expect(holds).toEqual([]);
    expect(
      world.errors.some((message: string) => {
        return message.includes("is in its off hours; taking it as not");
      }),
    ).toBe(true);
  });

  test("a test page says what a page does now: it ends, and does not wait for Monday", async () => {
    world.onCall[PRIMARY.toString()] = null;
    world.addLevel({ order: 1, schedules: [{ scheduleId: PRIMARY }] });

    const run: OnCallDutyPolicyExecutionLog = world.newRun();
    run.userNotificationEventType = UserNotificationEventType.TestPage;

    await (
      OnCallDutyPolicyExecutionLogService as unknown as Record<
        string,
        (run: OnCallDutyPolicyExecutionLog) => Promise<void>
      >
    )["startFirstEscalationRule"]!.call(
      OnCallDutyPolicyExecutionLogService,
      run,
    );

    expect(world.run.status).not.toBe(OnCallDutyPolicyStatus.Waiting);
    expect(world.run.pagingStartsAt).toBeUndefined();
    expect(holds).toEqual([]);
  });

  test("a run acknowledged as it was about to wait is left as it is: the hold claims nothing", async () => {
    world.onCall[PRIMARY.toString()] = null;
    world.addLevel({ order: 1, schedules: [{ scheduleId: PRIMARY }] });

    jest
      .spyOn(OnCallDutyPolicyExecutionLogService as never, "getRepository")
      .mockReturnValue({
        update: async () => {
          // Acknowledged meanwhile: the run is no longer executing.
          world.run.status = OnCallDutyPolicyStatus.Completed;
          return { affected: 0 };
        },
      } as never);

    await world.startAsOneUptimeDoes();

    expect(world.run.status).toBe(OnCallDutyPolicyStatus.Completed);
    expect(world.run.pagingStartsAt).toBeUndefined();
  });
});
