import OneUptimeDate from "Common/Types/Date";
import ScheduleOnCallHours from "Common/Types/OnCallDutyPolicy/ScheduleOnCallHours";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * A SCHEDULE IN ITS OFF HOURS, WHERE A POLICY PAGES IT (#12654).
 *
 * A schedule that covers only its layers' active hours has nobody on call
 * outside them, and nobody is meant to be: that is off hours, not a
 * coverage gap. Its roster says so (rosterOffHoursUntil), and an escalation
 * level that pages it draws it as a plain fact - "Off hours" beside its
 * name - not in amber as a schedule that would page no one. A page that
 * reaches nobody then waits until the on-call hours begin, so it is never
 * lost.
 *
 * Kept free of React, so App/Tests can read it.
 */

export const SCHEDULE_OFF_HOURS_TOOLTIP: string = translationKey(
  "Nobody is meant to be on call in this schedule now. A page that reaches nobody waits until its on-call hours begin.",
);

// What a policy reads of a schedule's roster.
export interface ScheduleRosterRead {
  currentUserIdOnRoster?: unknown;
  rosterOffHoursUntil?: Date | string | null | undefined;
}

/*
 * Whether nobody is on call in the schedule because it is in its off hours,
 * as its roster has it at `now`. A moment the roster gives that has passed
 * says nothing, so a gap never shows as off hours while the roster catches
 * up (ScheduleOnCallHours.getRosterOffHoursUntil).
 */
export const isScheduleOffHoursNow: (
  schedule: ScheduleRosterRead,
  now?: Date | undefined,
) => boolean = (
  schedule: ScheduleRosterRead,
  now?: Date | undefined,
): boolean => {
  if (schedule.currentUserIdOnRoster) {
    return false;
  }

  return (
    ScheduleOnCallHours.getRosterOffHoursUntil(
      schedule.rosterOffHoursUntil,
      now || OneUptimeDate.getCurrentDate(),
    ) !== null
  );
};
