import User from "../../../Models/DatabaseModels/User";
import { getScheduleReason } from "../../../Server/Services/SetupHealthService";
import CalendarEvent from "../../../Types/Calendar/CalendarEvent";
import OneUptimeDate from "../../../Types/Date";
import EventInterval from "../../../Types/Events/EventInterval";
import { LayerProps } from "../../../Types/OnCallDutyPolicy/Layer";
import ScheduleOnCallHours, {
  ON_CALL_HOURS_LOOKAHEAD_DAYS,
} from "../../../Types/OnCallDutyPolicy/ScheduleOnCallHours";
import ScheduleResolution from "../../../Types/OnCallDutyPolicy/ScheduleResolution";
import ScheduleShiftUtil, {
  OnCallShift,
  ScheduleCoverageState,
  ScheduleCoverageStatus,
} from "../../../Types/OnCallDutyPolicy/ScheduleShiftUtil";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import {
  SCHEDULE_GAP_LOOKAHEAD_IN_DAYS,
  SetupHealthScheduleReason,
} from "../../../Types/SetupHealth/SetupHealth";
import {
  rotation,
  tzInstant,
  user,
} from "../../Types/OnCallDutyPolicy/CalendarFeedTestFixtures";
import { describe, expect, test } from "@jest/globals";

/*
 * SETUP HEALTH READS AN OFFICE-HOURS SCHEDULE AGAINST ITS ON-CALL HOURS
 * (#12654).
 *
 * The customer's Setup health said their schedules had nobody on call, every
 * evening and weekend. Read as Setup health reads a schedule - its shifts
 * over the week ahead (SetupHealthService.readSchedules), against its
 * on-call hours when it covers only its layers' active hours - nobody on
 * call in its off hours is said nowhere, and a real gap inside its hours is
 * still said, with when it starts.
 */

const COPENHAGEN: string = "Europe/Copenhagen";

const ALICE: User = user("alice");
const BOB: User = user("bob");

function layer(data: {
  users: Array<User>;
  from: string;
  to: string;
  id: string;
}): LayerProps {
  return {
    users: data.users,
    startDateTimeOfLayer: tzInstant("2026-11-02 08:00", COPENHAGEN),
    handOffTime: tzInstant("2026-11-09 08:00", COPENHAGEN),
    rotation: rotation(EventInterval.Week, 1),
    restrictionTimes: WorkingHours.fromSimpleHours({
      days: [0, 1, 2, 3, 4],
      from: data.from,
      to: data.to,
      timezone: COPENHAGEN,
    }),
    timezone: COPENHAGEN,
    layerId: data.id,
  };
}

const OFFICE: LayerProps = layer({
  users: [ALICE, BOB],
  from: "08:00",
  to: "16:00",
  id: "office",
});

// As SetupHealthService.readSchedules reads a schedule.
function reasonAt(data: {
  layers: Array<LayerProps>;
  now: string;
  coversOnlyActiveHours: boolean;
}): {
  coverage: ScheduleCoverageState;
  reason: SetupHealthScheduleReason | null;
  gapStartsAt: string | null;
} {
  const now: Date = tzInstant(data.now, COPENHAGEN);
  const windowEnd: Date = OneUptimeDate.addRemoveDurationInDays(
    now,
    SCHEDULE_GAP_LOOKAHEAD_IN_DAYS,
  );

  const events: Array<CalendarEvent> = ScheduleResolution.resolve({
    layers: data.layers,
    calendarStartDate: now,
    calendarEndDate: windowEnd,
    overrides: [],
  }).events;

  const shifts: Array<OnCallShift> =
    ScheduleShiftUtil.groupEventsIntoShifts(events);

  const coverage: ScheduleCoverageState = ScheduleShiftUtil.getCoverageState({
    layerCount: data.layers.length,
    assignedUserCount: 2,
    shifts: shifts,
    now: now,
    windowEnd: windowEnd,
    onCallHours: ScheduleOnCallHours.getWindowsOfSchedule({
      coversOnlyActiveHours: data.coversOnlyActiveHours,
      layers: data.layers,
      from: now,
      until: OneUptimeDate.addRemoveDurationInDays(
        now,
        ON_CALL_HOURS_LOOKAHEAD_DAYS,
      ),
    }),
  });

  return {
    coverage: coverage,
    ...getScheduleReason({ coverage: coverage, isTruncated: false }),
  };
}

describe("an office-hours schedule in Setup health", () => {
  test("REGRESSION (#12654): Friday 20:00, set to cover only its active hours - nothing to say", () => {
    const read: ReturnType<typeof reasonAt> = reasonAt({
      layers: [OFFICE],
      now: "2026-11-20 20:00",
      coversOnlyActiveHours: true,
    });

    expect(read.coverage.status).toBe(ScheduleCoverageStatus.OffHours);
    expect(read.reason).toBeNull();
    expect(read.gapStartsAt).toBeNull();
  });

  test("on a Tuesday afternoon, somebody on call - and no gap all week: nothing to say", () => {
    expect(
      reasonAt({
        layers: [OFFICE],
        now: "2026-11-17 14:00",
        coversOnlyActiveHours: true,
      }).reason,
    ).toBeNull();
  });

  test("the same schedule left to cover around the clock: nobody on call now, as before", () => {
    expect(
      reasonAt({
        layers: [OFFICE],
        now: "2026-11-20 20:00",
        coversOnlyActiveHours: false,
      }).reason,
    ).toBe(SetupHealthScheduleReason.NobodyNow);
  });

  test("around the clock, on a Tuesday afternoon: the gap this evening is said, as before", () => {
    const read: ReturnType<typeof reasonAt> = reasonAt({
      layers: [OFFICE],
      now: "2026-11-17 14:00",
      coversOnlyActiveHours: false,
    });

    expect(read.reason).toBe(SetupHealthScheduleReason.GapAhead);
    expect(read.gapStartsAt).toBe(
      tzInstant("2026-11-17 16:00", COPENHAGEN).toISOString(),
    );
  });

  test("a real gap inside the hours - a layer for the late hours nobody is in - is still said, in off hours too", () => {
    const late: LayerProps = layer({
      users: [],
      from: "16:00",
      to: "18:00",
      id: "late",
    });

    const read: ReturnType<typeof reasonAt> = reasonAt({
      layers: [OFFICE, late],
      now: "2026-11-20 20:00",
      coversOnlyActiveHours: true,
    });

    expect(read.coverage.status).toBe(ScheduleCoverageStatus.OffHours);
    expect(read.reason).toBe(SetupHealthScheduleReason.GapAhead);
    // Monday 16:00, when the late hours begin with nobody in them.
    expect(read.gapStartsAt).toBe(
      tzInstant("2026-11-23 16:00", COPENHAGEN).toISOString(),
    );
  });
});
