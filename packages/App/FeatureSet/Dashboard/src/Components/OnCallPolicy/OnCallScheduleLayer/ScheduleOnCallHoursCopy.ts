import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * A SCHEDULE'S ON-CALL HOURS, IN PLAIN WORDS (#12654).
 *
 * A schedule covers around the clock unless it says otherwise: any time
 * nobody is on call in it is a coverage gap. A team on call only in office
 * hours - every layer active Monday to Friday, 08:00 to 16:00 - saw every
 * evening and weekend called a gap: "No one is currently on call", "23%
 * covered", amber across the Schedule Timeline, and Setup health saying the
 * schedule had nobody on call.
 *
 * One switch on the schedule's Overview, "Only during the layers' active
 * hours", says the schedule is meant to have somebody on call only then.
 * Outside them is off hours: calm everywhere, never a gap, and a page that
 * finds nobody on call then waits until the hours begin. A gap inside them
 * is warned of exactly as before. It saves the moment it is flipped, and the
 * Final Schedule above it reads the schedule again at once.
 *
 * Where a schedule around the clock shows gaps outside its layers' active
 * hours, the Final Schedule and the Layers page say once, beside the gaps,
 * how to cover only those hours, with a link to the switch.
 *
 * Kept free of React, so App/Tests can read it.
 */

export const ScheduleOnCallHoursCopy: {
  cardTitle: string;
  cardDescription: string;
  switchTitle: string;
  // Under the switch while it is on.
  switchOnDescription: string;
  // Under it while it is off.
  switchOffDescription: string;
  /*
   * Beside gaps outside the layers' active hours of a schedule that covers
   * around the clock, and the link in it to the switch.
   */
  suggestion: string;
  suggestionLink: string;
} = {
  cardTitle: translationKey("On-Call Hours"),
  cardDescription: translationKey(
    "When somebody is meant to be on call in this schedule.",
  ),
  switchTitle: translationKey("Only during the layers' active hours"),
  switchOnDescription: translationKey(
    "Outside them is off hours, not a coverage gap. A page that finds nobody on call then waits until they begin.",
  ),
  switchOffDescription: translationKey(
    "Around the clock: any time nobody is on call is a coverage gap.",
  ),
  suggestion: translationKey(
    "If nobody is meant to be on call outside the layers' active hours, {{link}}.",
  ),
  suggestionLink: translationKey("cover only those hours"),
};

// The column the switch writes.
export type ScheduleOnCallHoursColumn = "coversOnlyActiveHours";

export const SCHEDULE_ON_CALL_HOURS_COLUMN: ScheduleOnCallHoursColumn =
  "coversOnlyActiveHours";

/*
 * The card's place on the Overview (Utils/PageAnchor): the suggestion's link
 * lands on it, from the Final Schedule above it or from the Layers page.
 */
export const SCHEDULE_ON_CALL_HOURS_PLACE: string = "on-call-hours";

// The data-testid of the switch.
export const SCHEDULE_ON_CALL_HOURS_TEST_ID: string = "schedule-on-call-hours";

// The data-testid of the suggestion beside the gaps.
export const SCHEDULE_ON_CALL_HOURS_SUGGESTION_TEST_ID: string =
  "schedule-on-call-hours-suggestion";
