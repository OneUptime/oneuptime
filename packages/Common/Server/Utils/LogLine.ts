import ConfigLogFormat, {
  parseConfigLogFormat,
} from "../Types/ConfigLogFormat";
import { inspect } from "util";

/*
 * THE LINE A LOG RECORD IS PRINTED AS (#12829)
 *
 * A record used to reach stdout as its message alone: no time, no level, no
 * request. `npm run logs`, `docker compose logs` and `kubectl logs` could not
 * say when a line was written, an error read like an info line, and the
 * lines of one failing request could not be told from the rest of a busy
 * server's.
 *
 * LOG_FORMAT=text, the default, puts the time (ISO-8601, in UTC), the level
 * and, inside a request, the request's reference before the message, which
 * reads as it always did, so a grep for it still matches:
 *
 *   2026-12-04T03:12:09.120Z ERROR [ref 1a2b3c4d] Queue job failed: ...
 *
 * The reference is the one a person whose request failed is shown
 * (toErrorReference, #6836), so `grep 1a2b3c4d` finds every line of their
 * request. LOG_FORMAT=json prints a record as one JSON object instead: time,
 * level, service, message, the reference, the attributes OpenTelemetry gets
 * (requestId, projectId, monitorId, error.class ...) and an Error's stack
 * trace in one field, for a log collector that would split a stack of many
 * lines into a record a line.
 *
 * Pure: the logger hands it a record already redacted, with attributes
 * redacted as OpenTelemetry's record has them.
 */

export type LogLineAttributes = Record<string, string | number | boolean>;

export interface LogLineRecord {
  // When it was logged, ISO-8601 in UTC: the time the recent logs keep.
  time: string;
  // The level it was logged at: DEBUG, INFO, WARN, ERROR or TRACE.
  level: string;
  // The redacted body, as console printed it before #12829.
  body: unknown;
  // The body as one string: the recent logs' and OpenTelemetry's message.
  message: string;
  // The request's reference, when it was logged inside one.
  reference?: string | null | undefined;
  // JSON only: the service, as OpenTelemetry names it.
  service?: string | null | undefined;
  // JSON only: the record's attributes, redacted.
  attributes?: LogLineAttributes | null | undefined;
}

// The fields a JSON line starts with. An attribute never replaces one.
const OWN_FIELDS: ReadonlyArray<string> = [
  "time",
  "level",
  "service",
  "message",
  "reference",
];

// As much of a stack trace as OpenTelemetry's record keeps.
const MAX_STACKTRACE_CHARACTERS: number = 8000;

// `2026-12-04T03:12:09.120Z ERROR [ref 1a2b3c4d] ` and the body after it.
export const formatTextLogLine: (record: LogLineRecord) => string = (
  record: LogLineRecord,
): string => {
  const reference: string = record.reference
    ? ` [ref ${record.reference}]`
    : "";

  // A string as it is; anything else as console prints it.
  const body: string =
    typeof record.body === "string" ? record.body : inspect(record.body);

  return `${record.time} ${record.level}${reference} ${body}`;
};

// One JSON object, on one line whatever the message holds.
export const formatJsonLogLine: (record: LogLineRecord) => string = (
  record: LogLineRecord,
): string => {
  const line: Record<string, unknown> = {
    time: record.time,
    level: record.level,
  };

  if (record.service) {
    line["service"] = record.service;
  }

  line["message"] = record.message;

  if (record.reference) {
    line["reference"] = record.reference;
  }

  for (const key of Object.keys(record.attributes || {})) {
    if (!OWN_FIELDS.includes(key)) {
      line[key] = record.attributes![key];
    }
  }

  // An Error's stack as one field: the one thing that spans lines.
  if (record.body instanceof Error) {
    const error: Error = record.body;

    if (line["exception.type"] === undefined) {
      line["exception.type"] =
        error.name && error.name !== "Error"
          ? error.name
          : error.constructor?.name || "Error";
    }

    if (line["exception.stacktrace"] === undefined && error.stack) {
      line["exception.stacktrace"] = error.stack.substring(
        0,
        MAX_STACKTRACE_CHARACTERS,
      );
    }
  }

  try {
    return JSON.stringify(line);
  } catch {
    // A value JSON cannot hold must not lose the line.
    return JSON.stringify({
      time: record.time,
      level: record.level,
      message: record.message,
    });
  }
};

export const formatLogLine: (
  format: ConfigLogFormat,
  record: LogLineRecord,
) => string = (format: ConfigLogFormat, record: LogLineRecord): string => {
  return format === ConfigLogFormat.JSON
    ? formatJsonLogLine(record)
    : formatTextLogLine(record);
};

/*
 * A line for the few printed where the logger cannot be used: by
 * EnvironmentConfig, which the logger reads, and by OpenTelemetry's export
 * queue, which the logger feeds. The shape of a logged line, in the format
 * LOG_FORMAT names, with no request and no attributes.
 */
export const formatPlainLogLine: (
  level: string,
  message: string,
  env?: NodeJS.ProcessEnv,
) => string = (
  level: string,
  message: string,
  env: NodeJS.ProcessEnv = process.env,
): string => {
  return formatLogLine(
    parseConfigLogFormat(env["LOG_FORMAT"]) || ConfigLogFormat.TEXT,
    {
      time: new Date().toISOString(),
      level: level,
      body: message,
      message: message,
    },
  );
};
