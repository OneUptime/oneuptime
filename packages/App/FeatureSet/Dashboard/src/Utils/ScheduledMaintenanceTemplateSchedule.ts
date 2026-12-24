import type ScheduledMaintenanceTemplate from "Common/Models/DatabaseModels/ScheduledMaintenanceTemplate";
import OneUptimeDate from "Common/Types/Date";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * WHEN A SCHEDULED MAINTENANCE TEMPLATE'S NEXT EVENT COMES, AS THE
 * DASHBOARD SAYS IT.
 *
 * A template with Recurring Event on holds the time its next event is
 * created (scheduleNextEventAt): ScheduledMaintenanceTemplateService works
 * it out when the template is saved, and the job that creates the events
 * (Workers, ScheduleRecurringEvents) moves it on by one interval each time.
 * The job reads only templates whose switch is on, so a template turned off
 * creates no more events - but it used to keep the time it last had, and the
 * templates list said "Next event will be scheduled at ..." for it. The
 * service clears that time now, and a migration cleared it on the templates
 * stored that way; the Dashboard still reads a next event the way the job
 * does, the switch on and a time set, so the templates list and a template's
 * page never promise an event the job would not create.
 *
 * The time moves on together with the event that is created for it. One that
 * stays in the past belongs to an event that could not be created yet, and
 * the list and the page say that instead.
 *
 * React-free, so App's tests can read it.
 */
export type ScheduledMaintenanceTemplateSchedule = Pick<
  ScheduledMaintenanceTemplate,
  "isRecurringEvent" | "scheduleNextEventAt"
>;

/*
 * The time a template's next event is created, or null when it creates
 * none: Recurring Event off, or no time worked out.
 */
export const getTemplateNextEventAt: (
  template: ScheduledMaintenanceTemplateSchedule,
) => Date | null = (
  template: ScheduledMaintenanceTemplateSchedule,
): Date | null => {
  if (!template.isRecurringEvent || !template.scheduleNextEventAt) {
    return null;
  }

  return template.scheduleNextEventAt;
};

// The job looks every minute, so an event is there well within this time.
const MINUTES_UNTIL_AN_EVENT_IS_LATE: number = 5;

// What is said of a late event, with the time it was due.
export const LATE_TEMPLATE_EVENT: string = translationKey(
  "An event should have been created at {{date}} but has not been yet. OneUptime tries again every minute.",
);

// Whether the template's next event should have been created by now.
export const isTemplateEventLate: (
  template: ScheduledMaintenanceTemplateSchedule,
) => boolean = (template: ScheduledMaintenanceTemplateSchedule): boolean => {
  const nextEventAt: Date | null = getTemplateNextEventAt(template);

  return (
    nextEventAt !== null &&
    OneUptimeDate.getMinutesBetweenTwoDates(
      nextEventAt,
      OneUptimeDate.getCurrentDate(),
    ) >= MINUTES_UNTIL_AN_EVENT_IS_LATE
  );
};
