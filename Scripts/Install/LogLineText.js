"use strict";

/*
 * A line of a OneUptime service's log as a person reads it (#12829).
 *
 * With LOG_FORMAT=json each line the app, the probes and the runner print
 * is one JSON object (packages/Common/Server/Utils/LogLine.ts): its time,
 * level and message are what the doctor reads and shows, as the text format
 * would print them. Its keys are not words of the line: an "error.class"
 * key is no error. Any other line, LOG_FORMAT=text's and every line of the
 * databases' and the ingress's own logs, is returned as it is.
 */
const readableLogLine = (line) => {
  const text = String(line === undefined || line === null ? "" : line);

  if (!text.startsWith("{")) {
    return text;
  }

  let record = null;

  try {
    record = JSON.parse(text);
  } catch {
    return text;
  }

  if (
    !record ||
    typeof record !== "object" ||
    Array.isArray(record) ||
    typeof record.message !== "string"
  ) {
    return text;
  }

  const parts = [];

  for (const field of ["time", "level"]) {
    if (typeof record[field] === "string" && record[field]) {
      parts.push(record[field]);
    }
  }

  if (typeof record.reference === "string" && record.reference) {
    parts.push(`[ref ${record.reference}]`);
  }

  parts.push(record.message);

  return parts.join(" ");
};

module.exports = { readableLogLine };
