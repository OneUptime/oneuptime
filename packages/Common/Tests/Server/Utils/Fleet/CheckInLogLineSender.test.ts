import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { CheckInLogLineSender } from "../../../../Server/Utils/Fleet/CheckInLogLineSender";
import logger, { RecentLogEntry } from "../../../../Server/Utils/Logger";
import {
  CHECK_IN_LOG_LINES_FIELD,
  CHECK_IN_LOG_LINES_MAX,
  CheckInLogLines,
  FLEET_LOG_MAX_MESSAGE_LENGTH,
  parseCheckInLogLines,
} from "../../../../Types/Fleet/FleetLog";
import { JSONObject } from "../../../../Types/JSON";

/*
 * WHAT A GLOBAL PROBE'S OR THE GLOBAL RUNNER'S CHECK-IN SAYS OF ITS OWN
 * WARNINGS AND ERRORS (#12827): those it logged since the last check-in
 * the server answered, read from its logger's ring buffer - none twice,
 * none lost to a check-in that failed.
 */

const NOW_MS: number = Date.parse("2026-12-04T12:00:00.000Z");

// The probe's logger: the lines it kept, and how many it ever kept.
let kept: Array<RecentLogEntry> = [];
let recorded: number = 0;

const log: (entry: Partial<RecentLogEntry>) => void = (
  entry: Partial<RecentLogEntry>,
): void => {
  kept.push({
    time: "2026-12-04T11:59:00.000Z",
    level: "ERROR",
    message: `line ${recorded}`,
    ...entry,
  });
  recorded++;
};

const messagesOf: (body: JSONObject) => Array<string> = (
  body: JSONObject,
): Array<string> => {
  const sent: CheckInLogLines | null = parseCheckInLogLines(
    body[CHECK_IN_LOG_LINES_FIELD],
    NOW_MS,
  );

  return (sent?.lines || []).map((line: { message: string }): string => {
    return line.message;
  });
};

beforeEach((): void => {
  kept = [];
  recorded = 0;
  jest.spyOn(logger, "getRecordedCount").mockImplementation((): number => {
    return recorded;
  });
  jest
    .spyOn(logger, "getRecentLogsSince")
    .mockImplementation((count: number): Array<RecentLogEntry> => {
      const since: number = Math.max(0, recorded - count);

      return since === 0 ? [] : kept.slice(-since);
    });
});

afterEach((): void => {
  jest.restoreAllMocks();
});

describe("CheckInLogLineSender", () => {
  test("sends the warnings and errors logged since the last check-in the server answered, under the host's name", () => {
    const sender: CheckInLogLineSender = new CheckInLogLineSender();

    log({
      level: "ERROR",
      message: "Could not reach the ingest endpoint",
      reference: "1a2b3c4d",
      stack: "Error: socket hang up\n    at connect (net.js:1:1)",
    });
    log({ level: "INFO", message: "an info line" });
    log({ level: "WARN", message: "slow check" });

    expect(sender.read(" oneuptime-probe-1-6c9d ")).toEqual({
      [CHECK_IN_LOG_LINES_FIELD]: {
        hostname: "oneuptime-probe-1-6c9d",
        lines: [
          {
            time: "2026-12-04T11:59:00.000Z",
            level: "ERROR",
            reference: "1a2b3c4d",
            message: "Could not reach the ingest endpoint",
            stack: "Error: socket hang up\n    at connect (net.js:1:1)",
          },
          {
            time: "2026-12-04T11:59:00.000Z",
            level: "WARN",
            reference: null,
            message: "slow check",
            stack: null,
          },
        ],
      },
    });
  });

  test("a check-in the server answered is never sent again; one that failed is sent with the next", () => {
    const sender: CheckInLogLineSender = new CheckInLogLineSender();

    log({ message: "first" });
    expect(messagesOf(sender.read("probe-host"))).toEqual(["first"]);

    // The check-in failed: nothing is marked sent.
    log({ message: "second" });
    expect(messagesOf(sender.read("probe-host"))).toEqual(["first", "second"]);
    sender.markSent();

    log({ message: "third" });
    expect(messagesOf(sender.read("probe-host"))).toEqual(["third"]);
    sender.markSent();

    // Nothing new: the check-in carries nothing of it.
    expect(sender.read("probe-host")).toEqual({});

    // A second markSent with nothing read in between changes nothing.
    sender.markSent();
    log({ message: "fourth" });
    expect(messagesOf(sender.read("probe-host"))).toEqual(["fourth"]);
  });

  test("sends at most CHECK_IN_LOG_LINES_MAX lines, the latest, each bounded", () => {
    const sender: CheckInLogLineSender = new CheckInLogLineSender();

    for (let i: number = 0; i < CHECK_IN_LOG_LINES_MAX + 10; i++) {
      log({ message: `error ${i}` });
    }

    log({ message: "x".repeat(FLEET_LOG_MAX_MESSAGE_LENGTH + 50) });

    const sent: Array<string> = messagesOf(sender.read("probe-host"));

    expect(sent).toHaveLength(CHECK_IN_LOG_LINES_MAX);
    expect(sent[0]).toBe("error 11");
    expect(sent[sent.length - 1]!.endsWith("… (truncated)")).toBe(true);
  });

  test("sends nothing without a warning or an error, without a host name, or when the logger cannot be read", () => {
    const sender: CheckInLogLineSender = new CheckInLogLineSender();

    log({ level: "INFO" });
    log({ level: "DEBUG" });
    expect(sender.read("probe-host")).toEqual({});

    log({ level: "ERROR" });
    expect(sender.read("   ")).toEqual({});

    jest.spyOn(logger, "getRecordedCount").mockImplementation((): number => {
      throw new Error("no logger");
    });
    expect(sender.read("probe-host")).toEqual({});
  });
});
