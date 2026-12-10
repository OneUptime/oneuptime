import OnCallDutyPolicyScheduleService, {
  ResolvedShiftSegments,
} from "../../../Server/Services/OnCallDutyPolicyScheduleService";
import EventLoop, {
  EVENT_LOOP_BUDGET_MS,
} from "../../../Server/Utils/EventLoop";
import logger from "../../../Server/Utils/Logger";
import CalendarEvent from "../../../Types/Calendar/CalendarEvent";
import EventInterval from "../../../Types/Events/EventInterval";
import { ExpandedLayers } from "../../../Types/OnCallDutyPolicy/Layer";
import ScheduleResolution from "../../../Types/OnCallDutyPolicy/ScheduleResolution";
import {
  at,
  businessHoursRestriction,
  rotation,
} from "../../Types/OnCallDutyPolicy/CalendarFeedTestFixtures";
import {
  FakeDb,
  emptyDb,
  installFakeDb,
  makeLayer,
  makeLayerUser,
  makeSchedule,
  oid,
} from "../Utils/OnCall/OnCallResolverTestHarness";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * getResolvedShiftSegmentsForSchedules expands one schedule after another,
 * synchronously, on the thread every request shares (#13532). Between two
 * schedules it hands the event loop back once the work since it last did
 * has taken the budget (EventLoopBudget), so a batch never holds the loop
 * for longer than the budget and one schedule - and what it resolves is
 * the same either way.
 *
 * The clock the budget reads (EventLoop.now) is the test's: each schedule's
 * expansion moves it on by as long as the test says that expansion took.
 */

const TZ: string = "America/Los_Angeles";
const PROJECT: string = "project-1";
const SCHEDULES: Array<string> = ["schedule-1", "schedule-2", "schedule-3"];

const WINDOW_START: Date = at("2026-12-10T11:31:00Z");
const WINDOW_END: Date = at("2026-12-11T12:01:00Z");

function threeSchedules(): FakeDb {
  const db: FakeDb = emptyDb();

  SCHEDULES.forEach((scheduleId: string, index: number) => {
    db.schedules.push(
      makeSchedule({ id: scheduleId, projectId: PROJECT, timezone: TZ }),
    );

    const layerId: string = `${scheduleId}-layer`;

    db.layers.push(
      makeLayer({
        id: layerId,
        scheduleId,
        projectId: PROJECT,
        order: 1,
        startsAt: at("2026-09-07T16:00:00Z"),
        handOffTime: at("2026-09-08T16:00:00Z"),
        rotation: rotation(EventInterval.Day, 1),
        restrictionTimes: businessHoursRestriction(TZ),
      }),
    );

    ["A", "B", "C"].forEach((person: string, order: number) => {
      db.layerUsers.push(
        makeLayerUser({
          id: `${layerId}-${person}`,
          scheduleId,
          layerId,
          projectId: PROJECT,
          userId: `${person}-${index + 1}`,
          order: order + 1,
        }),
      );
    });
  });

  return db;
}

function segmentsOf(resolved: Array<ResolvedShiftSegments>): Array<string> {
  return resolved.map((schedule: ResolvedShiftSegments): string => {
    return `${schedule.schedule.id}: ${schedule.segments
      .map((segment: CalendarEvent): string => {
        return `${segment.title} ${segment.start.toISOString()} ${segment.end.toISOString()}`;
      })
      .join(", ")}`;
  });
}

let clock: number = 0;
let steps: Array<string> = [];

/*
 * Each schedule's expansion takes `ms` on the test's clock, and is noted in
 * `steps`, as is each time the loop is handed back.
 */
function expansionsTake(ms: number): void {
  const expand: typeof ScheduleResolution.expand =
    ScheduleResolution.expand.bind(ScheduleResolution);

  jest
    .spyOn(ScheduleResolution, "expand")
    .mockImplementation(
      (
        input: Parameters<typeof ScheduleResolution.expand>[0],
        options: Parameters<typeof ScheduleResolution.expand>[1],
      ): ExpandedLayers => {
        steps.push("expand");
        clock += ms;
        return expand(input, options);
      },
    );
}

async function resolveAll(): Promise<Array<ResolvedShiftSegments>> {
  return OnCallDutyPolicyScheduleService.getResolvedShiftSegmentsForSchedules({
    scheduleIds: SCHEDULES.map((id: string) => {
      return oid(id);
    }),
    windowStart: WINDOW_START,
    windowEnd: WINDOW_END,
  });
}

describe("the batched resolver hands the event loop back between schedules", () => {
  beforeEach(() => {
    clock = 0;
    steps = [];

    jest.spyOn(EventLoop, "now").mockImplementation((): number => {
      return clock;
    });

    const yieldToEventLoop: typeof EventLoop.yieldToEventLoop =
      EventLoop.yieldToEventLoop.bind(EventLoop);

    jest
      .spyOn(EventLoop, "yieldToEventLoop")
      .mockImplementation((): Promise<void> => {
        steps.push("hand back");
        return yieldToEventLoop();
      });

    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });

    installFakeDb(threeSchedules());
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("schedules slower than the budget: the loop is handed back before each next one, and other work runs", async () => {
    expansionsTake(EVENT_LOOP_BUDGET_MS + 5);

    // Work waiting for the loop: it can only run once the batch lets go.
    setTimeout(() => {
      steps.push("other work");
    }, 0);

    const resolved: Array<ResolvedShiftSegments> = await resolveAll();

    expect(
      resolved.map((schedule: ResolvedShiftSegments) => {
        return schedule.schedule.id;
      }),
    ).toEqual(SCHEDULES);

    expect(steps).toEqual([
      "expand",
      "hand back",
      "other work",
      "expand",
      "hand back",
      "expand",
    ]);
  });

  test("schedules faster than the budget together: the loop is not handed back at all", async () => {
    expansionsTake(Math.floor(EVENT_LOOP_BUDGET_MS / 4));

    await resolveAll();

    expect(steps).toEqual(["expand", "expand", "expand"]);
  });

  test("the budget is the batch's: schedules faster than it alone are handed back between once they add up to it", async () => {
    expansionsTake(Math.ceil(EVENT_LOOP_BUDGET_MS / 2));

    await resolveAll();

    expect(steps).toEqual(["expand", "expand", "hand back", "expand"]);
  });

  test("what is resolved is the same whether the loop was handed back or not", async () => {
    expansionsTake(EVENT_LOOP_BUDGET_MS + 5);
    const handedBack: Array<string> = segmentsOf(await resolveAll());

    jest.restoreAllMocks();
    installFakeDb(threeSchedules());

    const inOneGo: Array<string> = segmentsOf(await resolveAll());

    expect(handedBack).toEqual(inOneGo);

    // Somebody on call in each schedule's window: there was something to compare.
    expect(inOneGo).toHaveLength(SCHEDULES.length);

    for (const schedule of inOneGo) {
      expect(schedule).toMatch(/^schedule-\d: [ABC]-\d 2026-12-1/);
    }
  });
});
