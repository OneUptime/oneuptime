/*
 * A line the logger printed, read back (#12829).
 *
 * With LOG_FORMAT=text, the default, each line starts with the time it was
 * logged, its level and, inside a request, the request's reference:
 *
 *   2026-12-04T03:12:09.120Z ERROR [ref 1a2b3c4d] Queue job failed: ...
 *
 * A test of what a line says compares its message, after that prefix; a test
 * of the prefix itself reads it whole (LoggerLineFormat.test.ts).
 */

const PREFIX: RegExp =
  /^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z) (TRACE|DEBUG|INFO|WARN|ERROR) (?:\[ref ([0-9a-f]{8})\] )?/;

// The message of a printed line: the line without its time, level and reference.
export const messageOfPrintedLine: (line: unknown) => string = (
  line: unknown,
): string => {
  return String(line).replace(PREFIX, "");
};

// The level a printed line names, or null for a line with no prefix.
export const levelOfPrintedLine: (line: unknown) => string | null = (
  line: unknown,
): string | null => {
  const match: RegExpExecArray | null = PREFIX.exec(String(line));

  return match ? match[2]! : null;
};
