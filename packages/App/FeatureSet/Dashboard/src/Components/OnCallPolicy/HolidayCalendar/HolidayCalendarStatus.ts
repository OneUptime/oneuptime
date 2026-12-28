import {
  EXTERNAL_CALENDAR_LINK_PROBLEM_TEXT,
  EXTERNAL_CALENDAR_READ_ERROR_TEXT,
} from "../../ScheduledMaintenance/ExternalCalendarStatus";
import HolidayCalendar from "Common/Models/DatabaseModels/HolidayCalendar";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { Gray500, Green, Red, Yellow } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  ExternalCalendarLinkResult,
  isExternalCalendarReadError,
  normalizeExternalCalendarLink,
} from "Common/Types/ScheduledMaintenance/ExternalCalendar";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * A holiday calendar's link as its pages show it (#12639), worked out
 * without React: how its reads are going - no link, waiting for the first
 * read, working, or not working and why, in the words the maintenance
 * calendar's links use - and Read now. Every sentence here is an English
 * translation key; the page translates it.
 */

export interface HolidayCalendarLinkHealth {
  key: "none" | "waiting" | "working" | "failing";
  label: string;
  color: Color;
  // A translation key, with {{status}} for an HTTP status where it has one.
  reason: string;
  reasonValues: Record<string, string>;
}

export const HOLIDAY_CALENDAR_API_PATH: string = "/holiday-calendar";

export function getHolidayCalendarReadNowPath(
  calendarId: ObjectID | string,
): string {
  return `${HOLIDAY_CALENDAR_API_PATH}/${calendarId.toString()}/read-now`;
}

/*
 * Reads the calendar's link at once (HolidayCalendarAPI) and answers when
 * the read is over, so the page shows its holidays the moment it reloads.
 * Refused for a calendar with no link, or one read moments ago, with a
 * sentence saying so: an error answer is thrown for the caller to show.
 */
export async function readHolidayCalendarNow(
  calendarId: ObjectID | string,
): Promise<void> {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromURL(APP_API_URL).addRoute(
        getHolidayCalendarReadNowPath(calendarId),
      ),
      headers: ModelAPI.getCommonHeaders(),
      data: {},
    });

  if (response instanceof HTTPErrorResponse) {
    throw response;
  }
}

function hasTime(value: Date | string | undefined | null): boolean {
  if (!value) {
    return false;
  }

  return Number.isFinite(OneUptimeDate.fromString(value).getTime());
}

export function getHolidayCalendarLinkHealth(
  calendar: HolidayCalendar,
): HolidayCalendarLinkHealth {
  if (!calendar.calendarHost) {
    return {
      key: "none",
      label: translationKey("No link"),
      color: Gray500,
      reason: translationKey(
        "It follows no calendar link: its holidays are the ones typed in.",
      ),
      reasonValues: {},
    };
  }

  const error: unknown = calendar.lastReadError;

  if (isExternalCalendarReadError(error)) {
    return {
      key: "failing",
      label: translationKey("Not working"),
      color: Red,
      reason: EXTERNAL_CALENDAR_READ_ERROR_TEXT[error],
      reasonValues: {
        status:
          calendar.lastReadHttpStatus !== undefined &&
          calendar.lastReadHttpStatus !== null
            ? String(calendar.lastReadHttpStatus)
            : "",
      },
    };
  }

  if (hasTime(calendar.lastReadAt)) {
    return {
      key: "working",
      label: translationKey("Working"),
      color: Green,
      reason: translationKey(
        "Its last read finished without a problem. OneUptime reads it again every day.",
      ),
      reasonValues: {},
    };
  }

  return {
    key: "waiting",
    label: translationKey("Waiting for the first read"),
    color: Yellow,
    reason: translationKey(
      "OneUptime reads it within a minute of it being added.",
    ),
    reasonValues: {},
  };
}

/*
 * The link field's own check, as the server checks it: a translation key,
 * or null for a link it takes. Empty is fine where the link is optional.
 */
export function getHolidayCalendarLinkProblem(
  value: unknown,
  options: { isRequired: boolean },
): string | null {
  const text: string = typeof value === "string" ? value.trim() : "";

  if (!text && !options.isRequired) {
    return null;
  }

  const result: ExternalCalendarLinkResult =
    normalizeExternalCalendarLink(text);

  if ("problem" in result) {
    return EXTERNAL_CALENDAR_LINK_PROBLEM_TEXT[result.problem];
  }

  return null;
}
