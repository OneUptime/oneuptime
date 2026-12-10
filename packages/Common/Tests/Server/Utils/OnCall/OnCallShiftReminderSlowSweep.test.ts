import OnCallShiftReminderRunner, {
  SHIFT_REMINDER_JOB_NAME,
  SHIFT_REMINDER_SLOW_SWEEP_MS,
  ShiftReminderSweepStats,
} from "../../../../Server/Utils/OnCall/OnCallShiftReminderRunner";
import OnCallShiftMaterializer from "../../../../Server/Utils/OnCall/OnCallShiftMaterializer";
import UserOnCallShiftReminderLogService from "../../../../Server/Services/UserOnCallShiftReminderLogService";
import EventLoop from "../../../../Server/Utils/EventLoop";
import logger from "../../../../Server/Utils/Logger";
import ObjectID from "../../../../Types/ObjectID";
import {
  DEFAULT_POLICY,
  at,
  shift,
} from "../../../Types/OnCallDutyPolicy/CalendarFeedTestFixtures";
import {
  ReminderHarness,
  emptyHarness,
  grantSettings,
  installReminderHarness,
  scheduleInfo,
} from "./OnCallShiftReminderTestHarness";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";

/*
 * A shift reminders' sweep says how long it took (#13532). It used to say
 * nothing above debug, so a sweep that held the server for seconds every
 * five minutes was found only by watching the event loop. Now a sweep that
 * took SHIFT_REMINDER_SLOW_SWEEP_MS or longer is logged with its duration
 * and how much of it went into resolving the schedules' shifts: at info,
 * and at warn when resolving them was that slow on its own. A faster sweep
 * is logged at debug, with its duration, as before.
 *
 * The clock the sweep reads (EventLoop.now) is the test's, moved on by the
 * stand-ins the harness puts in place of the materializer and the ledger.
 */

const PROJECT: ObjectID = new ObjectID("project-1");
const USER_A: ObjectID = new ObjectID("user-a");
const SCHEDULE: string = "schedule-1";

const NOW: Date = at("2026-09-03T15:00:00Z");

let clock: number = 0;

function harnessWithOneReminder(): ReminderHarness {
  const harness: ReminderHarness = emptyHarness();

  harness.users = [
    {
      userId: USER_A.toString(),
      userName: "Alice Andersson",
      email: "alice@example.com",
      timezone: "Europe/Berlin",
    },
  ];
  harness.schedules.set(
    SCHEDULE,
    scheduleInfo({
      scheduleId: SCHEDULE,
      scheduleName: "Payments",
      projectId: PROJECT.toString(),
      attachedPolicies: [{ ...DEFAULT_POLICY }],
    }),
  );
  harness.scheduleProjects.set(SCHEDULE, PROJECT);
  harness.reminders = [
    { projectId: PROJECT, userId: USER_A, minutesBeforeShift: 60 },
  ];
  harness.shifts = [
    shift({
      scheduleId: SCHEDULE,
      scheduleName: "Payments",
      projectId: PROJECT.toString(),
      userId: USER_A.toString(),
      userName: "Alice Andersson",
      start: at("2026-09-03T16:00:00Z"),
      end: at("2026-09-04T16:00:00Z"),
    }),
  ];

  grantSettings(harness, { userId: USER_A, projectId: PROJECT });

  return harness;
}

// Each call of `target.method` takes `ms` on the test's clock.
function takes(target: unknown, method: string, ms: number): void {
  const spy: SpyInstance<(...args: Array<unknown>) => unknown> = jest.spyOn(
    target as Record<string, (...args: Array<unknown>) => unknown>,
    method,
  );
  const standIn: ((...args: Array<unknown>) => unknown) | undefined =
    spy.getMockImplementation();

  spy.mockImplementation((...args: Array<unknown>): unknown => {
    clock += ms;
    return standIn!(...args);
  });
}

function messages(level: "debug" | "info" | "warn"): Array<string> {
  const spy: SpyInstance<(...args: Array<unknown>) => unknown> = jest.spyOn(
    logger as unknown as Record<string, (...args: Array<unknown>) => unknown>,
    level,
  );

  return spy.mock.calls
    .map((call: Array<unknown>): string => {
      return String(call[0]);
    })
    .filter((message: string): boolean => {
      return (
        message.startsWith(`${SHIFT_REMINDER_JOB_NAME}: `) &&
        message.includes("sweep")
      );
    });
}

describe("a shift reminders' sweep says how long it took", () => {
  let harness: ReminderHarness;

  beforeEach(() => {
    clock = 1000;
    harness = harnessWithOneReminder();
    installReminderHarness(harness);
    OnCallShiftReminderRunner.resetMissingSettingsWarnings();

    jest.spyOn(EventLoop, "now").mockImplementation((): number => {
      return clock;
    });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a quick sweep: at debug, with how long it took", async () => {
    takes(OnCallShiftMaterializer, "materializeForSchedules", 12);

    const stats: ShiftReminderSweepStats =
      await OnCallShiftReminderRunner.runSweep({ now: NOW });

    expect(stats.sent).toBe(1);
    expect(stats.durationMs).toBe(12);
    expect(stats.resolvingMs).toBe(12);
    expect(stats.schedulesResolved).toBe(1);

    expect(messages("debug")).toEqual([
      `${SHIFT_REMINDER_JOB_NAME}: sweep complete in 12 ms, 12 ms of it resolving the shifts of 1 schedule(s) in 1 project(s) — 1 sent, 0 skipped (late), 0 claim retries, 0 claim collisions, 0 send failures, 0 errors.`,
    ]);
    expect(messages("info")).toEqual([]);
    expect(messages("warn")).toEqual([]);
  });

  test("a slow sweep, slow in resolving the shifts: at warn", async () => {
    takes(
      OnCallShiftMaterializer,
      "materializeForSchedules",
      SHIFT_REMINDER_SLOW_SWEEP_MS + 1200,
    );

    const stats: ShiftReminderSweepStats =
      await OnCallShiftReminderRunner.runSweep({ now: NOW });

    expect(stats.durationMs).toBe(SHIFT_REMINDER_SLOW_SWEEP_MS + 1200);
    expect(stats.resolvingMs).toBe(SHIFT_REMINDER_SLOW_SWEEP_MS + 1200);

    expect(messages("warn")).toEqual([
      `${SHIFT_REMINDER_JOB_NAME}: slow sweep, complete in ${SHIFT_REMINDER_SLOW_SWEEP_MS + 1200} ms, ${SHIFT_REMINDER_SLOW_SWEEP_MS + 1200} ms of it resolving the shifts of 1 schedule(s) in 1 project(s) — 1 sent, 0 skipped (late), 0 claim retries, 0 claim collisions, 0 send failures, 0 errors.`,
    ]);
    expect(messages("info")).toEqual([]);
    expect(messages("debug")).toEqual([]);
  });

  test("a slow sweep, slow elsewhere (its reads and sends): at info", async () => {
    takes(OnCallShiftMaterializer, "materializeForSchedules", 30);
    takes(
      UserOnCallShiftReminderLogService,
      "findBy",
      SHIFT_REMINDER_SLOW_SWEEP_MS,
    );

    const stats: ShiftReminderSweepStats =
      await OnCallShiftReminderRunner.runSweep({ now: NOW });

    expect(stats.resolvingMs).toBe(30);
    expect(stats.durationMs).toBeGreaterThanOrEqual(
      SHIFT_REMINDER_SLOW_SWEEP_MS + 30,
    );

    const info: Array<string> = messages("info");

    expect(info).toHaveLength(1);
    expect(info[0]).toContain(
      `slow sweep, complete in ${Math.round(stats.durationMs)} ms, 30 ms of it resolving the shifts of 1 schedule(s) in 1 project(s)`,
    );
    expect(messages("warn")).toEqual([]);
  });

  test("resolving that fails is timed as well", async () => {
    harness.materializeErrorForSchedules.add(SCHEDULE);
    takes(
      OnCallShiftMaterializer,
      "materializeForSchedules",
      SHIFT_REMINDER_SLOW_SWEEP_MS,
    );

    const stats: ShiftReminderSweepStats =
      await OnCallShiftReminderRunner.runSweep({ now: NOW });

    expect(stats.errors).toBe(1);
    expect(stats.schedulesResolved).toBe(1);
    expect(stats.resolvingMs).toBe(SHIFT_REMINDER_SLOW_SWEEP_MS);
    expect(messages("warn").join("\n")).toContain("slow sweep");
  });

  test("a sweep with no reminders to send takes no time worth saying", async () => {
    harness.reminders = [];

    const stats: ShiftReminderSweepStats =
      await OnCallShiftReminderRunner.runSweep({ now: NOW });

    expect(stats.projects).toBe(0);
    expect(stats.durationMs).toBe(0);
    expect(stats.schedulesResolved).toBe(0);
    expect(messages("info")).toEqual([]);
    expect(messages("warn")).toEqual([]);
  });
});
