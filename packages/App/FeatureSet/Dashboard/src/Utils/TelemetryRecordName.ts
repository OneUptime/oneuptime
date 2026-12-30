import TelemetryException from "Common/Models/DatabaseModels/TelemetryException";
import OneUptimeDate from "Common/Types/Date";
import {
  LEFT_TO_RIGHT,
  setApartInSentence,
} from "Common/Types/ReadingDirection";

/*
 * WHAT A PERSON CALLS AN EXCEPTION, A TRACE OR A PROFILE, IN ONE LINE.
 *
 * Nobody names them, so their pages said "Exception", "Trace Details" and
 * "Profile" in the browser's tab, the trail and the top bar, whichever one
 * was open (#22183). They go by what the reader sees of them in a list.
 */

// The longest a name gets: what a line holds.
export const TELEMETRY_RECORD_NAME_MAX_LENGTH: number = 120;

function firstLineOf(value: unknown): string {
  return typeof value === "string"
    ? (value.trim().split("\n", 1)[0] || "").trim()
    : "";
}

function cutToALine(name: string): string {
  return name.length > TELEMETRY_RECORD_NAME_MAX_LENGTH
    ? `${name.slice(0, TELEMETRY_RECORD_NAME_MAX_LENGTH - 1).trimEnd()}…`
    : name;
}

/*
 * "TypeError: x is undefined": its type and its message's first line, the
 * type once where the message starts with it. Null for one with neither.
 */
export function nameException(
  exception:
    | Pick<TelemetryException, "exceptionType" | "message">
    | null
    | undefined,
): string | null {
  const type: string = firstLineOf(exception?.exceptionType);
  const message: string = firstLineOf(exception?.message);
  const isTypeInMessage: boolean =
    message === type || message.startsWith(`${type}:`);

  return (
    cutToALine(
      type && message && !isTypeInMessage
        ? `${type}: ${message}`
        : message || type,
    ) || null
  );
}

/*
 * "GET /orders · checkout-api · Dec 30, 2:31:07 PM", "CPU time ·
 * checkout-api · Dec 30, 2:31:07 PM": what it is of, whose it is, and when it
 * started, since an endpoint has a trace for every request and a service a
 * profile every few seconds. Null for one with nothing but a time to say.
 *
 * Each part keeps its own order: a Persian date after an English name was
 * read into that name, its day before the month's word and its time after it.
 */
export function nameTraceOrProfile(data: {
  what: string | null | undefined;
  source: string | null | undefined;
  startedAt: Date | null | undefined;
}): string | null {
  const parts: Array<string> = [data.what, data.source]
    .map((part: string | null | undefined): string => {
      return cutToALine(firstLineOf(part));
    })
    .filter(Boolean);

  if (parts.length === 0) {
    return null;
  }

  if (data.startedAt) {
    parts.push(
      OneUptimeDate.getDateAsLocalShortDateTimeString(data.startedAt, {
        includeSeconds: true,
      }),
    );
  }

  return parts
    .map((part: string): string => {
      return setApartInSentence(part, LEFT_TO_RIGHT);
    })
    .join(" · ");
}
