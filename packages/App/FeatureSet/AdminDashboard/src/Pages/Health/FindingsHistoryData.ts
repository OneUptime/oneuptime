import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import OneUptimeDate from "Common/Types/Date";
import { InstallationHealthLevel } from "Common/Types/InstallationHealth/InstallationHealth";
import {
  getInstallationHealthPeriodEnd,
  getInstallationHealthPeriodSeconds,
  InstallationHealthHistoryAnswer,
  InstallationHealthHistoryPeriod,
  parseInstallationHealthHistoryAnswer,
} from "Common/Types/InstallationHealth/InstallationHealthHistory";
import { JSONObject } from "Common/Types/JSON";
import { translationKey } from "Common/Types/Translator";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import { writeReaderMoment } from "Common/UI/Utils/ReaderMoments";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * WHAT NEEDED ATTENTION, AND WHEN, AS THE ADMIN DASHBOARD READS IT (#12786).
 *
 * The record the Workers keep every 5 minutes
 * (GET /admin/health/findings-history): the card at the top of OneUptime
 * Health reads its last 7 days - since when each finding has been there,
 * how often it was there before, what cleared in the last 24 hours - and
 * the History page its last 30. Its days are the reader's: the zone they
 * picked, else the browser's.
 */

export const FINDINGS_HISTORY_API_ROUTE: string =
  "/admin/health/findings-history";

export const FINDINGS_HISTORY_COPY: {
  since: string;
  // INSTALLATION_HEALTH_ALSO_SEEN_DAYS days.
  alsoSeen: { one: string; other: string };
  // INSTALLATION_HEALTH_CLEARED_RECENTLY_HOURS hours.
  clearedRecently: string;
  // A period that ended, and one still open, by its worst level.
  neededFixing: string;
  wasWarning: string;
  needsFixing: string;
  isWarning: string;
  notRecordedSince: string;
  seeHistory: string;
  loadError: string;
} = {
  since: translationKey("Since {{time}} ({{duration}})"),
  alsoSeen: {
    one: "Also seen once in the last 7 days",
    other: "Also seen {{count}} times in the last 7 days",
  },
  clearedRecently: translationKey("Cleared in the last 24 hours"),
  neededFixing: translationKey(
    "Needed fixing from {{start}} to {{end}} ({{duration}}).",
  ),
  wasWarning: translationKey(
    "A warning from {{start}} to {{end}} ({{duration}}).",
  ),
  needsFixing: translationKey("Needs fixing since {{start}} ({{duration}})."),
  isWarning: translationKey("A warning since {{start}} ({{duration}})."),
  notRecordedSince: translationKey(
    "No check has been recorded since {{time}}. The Workers may have stopped.",
  ),
  seeHistory: translationKey("See the last 30 days"),
  loadError: translationKey(
    "The history could not be read. Reload the page to try again.",
  ),
};

export type FindingsHistoryState =
  | { kind: "loading" }
  | { kind: "answer"; history: InstallationHealthHistoryAnswer }
  | { kind: "failed"; message: string };

// The record's last `days` days, its days counted in the reader's zone.
export const readFindingsHistory: (
  days: number,
) => Promise<FindingsHistoryState> = async (
  days: number,
): Promise<FindingsHistoryState> => {
  try {
    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await API.get<JSONObject>({
        url: URL.fromString(APP_API_URL.toString())
          .addRoute(FINDINGS_HISTORY_API_ROUTE)
          .addQueryParam("days", String(days))
          .addQueryParam(
            "timezone",
            OneUptimeDate.getCurrentTimezone().toString(),
            true,
          ),
      });

    if (response instanceof HTTPErrorResponse) {
      return { kind: "failed", message: API.getFriendlyMessage(response) };
    }

    const history: InstallationHealthHistoryAnswer | null =
      parseInstallationHealthHistoryAnswer(response.data);

    return history
      ? { kind: "answer", history: history }
      : { kind: "failed", message: FINDINGS_HISTORY_COPY.loadError };
  } catch (err) {
    return { kind: "failed", message: API.getFriendlyMessage(err) };
  }
};

// A moment of the record: in the reader's zone, on their clock.
export const formatHistoryMoment: (iso: string) => string = (
  iso: string,
): string => {
  return writeReaderMoment(OneUptimeDate.fromString(iso));
};

// How long a finding was there: "2 hours 40 mins", in the reader's language.
export const formatHistoryDuration: (seconds: number) => string = (
  seconds: number,
): string => {
  return OneUptimeDate.secondsToFormattedFriendlyTimeString(
    Math.max(0, Math.floor(seconds)),
    { maxUnits: 2, writesZero: true },
  );
};

/*
 * When a period was there, and for how long, by its worst level: "Needed
 * fixing from 02:10 to 02:30 (20 mins)." once it ended, "Needs fixing since
 * 02:10 (20 mins)." while it is open.
 */
export const getHistoryPeriodSentence: (data: {
  period: InstallationHealthHistoryPeriod;
  now: Date;
  translator: Translator;
}) => string = (data: {
  period: InstallationHealthHistoryPeriod;
  now: Date;
  translator: Translator;
}): string => {
  const isFix: boolean = data.period.level === InstallationHealthLevel.Fix;
  const end: string | null = getInstallationHealthPeriodEnd(data.period);
  const duration: string = formatHistoryDuration(
    getInstallationHealthPeriodSeconds({ period: data.period, now: data.now }),
  );
  const start: string = formatHistoryMoment(data.period.openedAt);

  if (end) {
    return data.translator.translateTemplate(
      isFix
        ? FINDINGS_HISTORY_COPY.neededFixing
        : FINDINGS_HISTORY_COPY.wasWarning,
      { start: start, end: formatHistoryMoment(end), duration: duration },
    );
  }

  return data.translator.translateTemplate(
    isFix ? FINDINGS_HISTORY_COPY.needsFixing : FINDINGS_HISTORY_COPY.isWarning,
    { start: start, duration: duration },
  );
};
