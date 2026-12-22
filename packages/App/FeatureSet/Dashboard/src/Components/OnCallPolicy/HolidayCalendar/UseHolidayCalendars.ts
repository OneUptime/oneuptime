import Holiday from "Common/Models/DatabaseModels/Holiday";
import HolidayCalendar from "Common/Models/DatabaseModels/HolidayCalendar";
import GreaterThanOrEqual from "Common/Types/BaseDatabase/GreaterThanOrEqual";
import Query from "Common/Types/BaseDatabase/Query";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import HolidayCalendarUtil, {
  HolidayDates,
} from "Common/Types/OnCallDutyPolicy/HolidayCalendar";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import { useEffect, useState } from "react";

/*
 * THE PROJECT'S HOLIDAY CALENDARS, FOR A SCHEDULE'S LAYERS (#12639): their
 * names, for the Holidays menu of a layer's form, and their holidays, so the
 * previews draw a layer off on them as the server pages it - nobody on call
 * on Christmas Day, the layers below taking over.
 *
 * Read once, as the reader may read them. While they are read - and when
 * they cannot be - no calendar is known: a layer off on one is drawn as on
 * every day, and its menu still names the calendar it has.
 *
 * Only the holidays that end on or after a year ago: the previews draw the
 * weeks around today, and a calendar followed for years would otherwise
 * crowd the newest holidays out of the read.
 */

// How far back the previews may need a holiday, in days.
export const HOLIDAYS_READ_BACK_IN_DAYS: number = 366;

// The holidays of each calendar, by the calendar's id in lower case.
export type HolidaysByCalendar = Map<string, Array<HolidayDates>>;

// A calendar a layer can be off on.
export interface HolidayCalendarChoice {
  id: string;
  name: string;
}

export interface HolidayCalendars {
  // The project's calendars, by name; null while they are read.
  choices: Array<HolidayCalendarChoice> | null;
  holidaysByCalendar: HolidaysByCalendar;
}

const NONE_YET: HolidayCalendars = {
  choices: null,
  holidaysByCalendar: new Map<string, Array<HolidayDates>>(),
};

// The holidays a layer is off on: those of its calendar, when it has one.
export const getHolidaysOfLayer: (
  holidayCalendarId: ObjectID | string | null | undefined,
  holidaysByCalendar: HolidaysByCalendar | null | undefined,
) => Array<HolidayDates> | undefined = (
  holidayCalendarId: ObjectID | string | null | undefined,
  holidaysByCalendar: HolidaysByCalendar | null | undefined,
): Array<HolidayDates> | undefined => {
  const id: string = holidayCalendarId
    ? holidayCalendarId.toString().trim().toLowerCase()
    : "";

  if (!id || !holidaysByCalendar) {
    return undefined;
  }

  return holidaysByCalendar.get(id) || [];
};

// The name of a layer's calendar, for its card; null when it has none.
export const getHolidayCalendarName: (
  holidayCalendarId: ObjectID | string | null | undefined,
  choices: Array<HolidayCalendarChoice> | null | undefined,
) => string | null = (
  holidayCalendarId: ObjectID | string | null | undefined,
  choices: Array<HolidayCalendarChoice> | null | undefined,
): string | null => {
  const id: string = holidayCalendarId
    ? holidayCalendarId.toString().trim().toLowerCase()
    : "";

  if (!id || !choices) {
    return null;
  }

  const choice: HolidayCalendarChoice | undefined = choices.find(
    (candidate: HolidayCalendarChoice): boolean => {
      return candidate.id.toLowerCase() === id;
    },
  );

  return choice ? choice.name : null;
};

// The first day whose holidays the previews read: a year before today.
export const getFirstDayOfHolidaysRead: (now: Date) => string = (
  now: Date,
): string => {
  return HolidayCalendarUtil.addDays(
    HolidayCalendarUtil.getDateAt(now, null),
    -HOLIDAYS_READ_BACK_IN_DAYS,
  );
};

// The holidays read, by calendar.
export const groupHolidaysByCalendar: (
  holidays: Array<Holiday>,
) => HolidaysByCalendar = (holidays: Array<Holiday>): HolidaysByCalendar => {
  const byCalendar: HolidaysByCalendar = new Map<string, Array<HolidayDates>>();

  for (const holiday of holidays) {
    const calendarId: string =
      holiday.holidayCalendarId?.toString().toLowerCase() || "";

    if (!calendarId || !holiday.startsOn) {
      continue;
    }

    const list: Array<HolidayDates> = byCalendar.get(calendarId) || [];

    list.push({
      startsOn: holiday.startsOn,
      endsOn: holiday.endsOn || holiday.startsOn,
    });

    byCalendar.set(calendarId, list);
  }

  return byCalendar;
};

const useHolidayCalendars: () => HolidayCalendars = (): HolidayCalendars => {
  const [calendars, setCalendars] = useState<HolidayCalendars>(NONE_YET);

  useEffect(() => {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      return;
    }

    let isCancelled: boolean = false;

    const read: () => Promise<void> = async (): Promise<void> => {
      const calendarList: ListResult<HolidayCalendar> =
        await ModelAPI.getList<HolidayCalendar>({
          modelType: HolidayCalendar,
          query: {
            projectId: projectId,
          } as Query<HolidayCalendar>,
          select: { _id: true, name: true },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          sort: { name: SortOrder.Ascending },
        });

      const choices: Array<HolidayCalendarChoice> = calendarList.data
        .map((calendar: HolidayCalendar): HolidayCalendarChoice => {
          return {
            id: calendar.id?.toString() || "",
            name: calendar.name?.toString() || "",
          };
        })
        .filter((choice: HolidayCalendarChoice): boolean => {
          return Boolean(choice.id);
        });

      // A project with no calendar has no holidays to read.
      const holidays: Array<Holiday> =
        choices.length === 0
          ? []
          : (
              await ModelAPI.getList<Holiday>({
                modelType: Holiday,
                query: {
                  projectId: projectId,
                  endsOn: new GreaterThanOrEqual<string>(
                    getFirstDayOfHolidaysRead(new Date()),
                  ),
                } as Query<Holiday>,
                select: {
                  _id: true,
                  holidayCalendarId: true,
                  startsOn: true,
                  endsOn: true,
                },
                limit: LIMIT_PER_PROJECT,
                skip: 0,
                sort: { startsOn: SortOrder.Ascending },
              })
            ).data;

      if (!isCancelled) {
        setCalendars({
          choices: choices,
          holidaysByCalendar: groupHolidaysByCalendar(holidays),
        });
      }
    };

    read().catch(() => {
      // Not known: every layer is drawn as on every day, as before it had a calendar.
      if (!isCancelled) {
        setCalendars({
          choices: [],
          holidaysByCalendar: new Map<string, Array<HolidayDates>>(),
        });
      }
    });

    return () => {
      isCancelled = true;
    };
  }, []);

  return calendars;
};

export default useHolidayCalendars;
