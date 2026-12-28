import {
  CHECK_IN_LOG_LINES_MAX,
  DEFAULT_FLEET_LOG_QUERY,
  FLEET_LOG_KEPT_FOR_MS,
  FLEET_LOG_MAX_LINES_SHOWN,
  FLEET_LOG_MAX_MESSAGE_LENGTH,
  FLEET_LOG_MAX_STACK_LENGTH,
  FleetLogLevelFilter,
  FleetLogQuery,
  FleetLogRecord,
  compareFleetLogRecords,
  matchesFleetLogQuery,
  parseCheckInLogLines,
  parseFleetLogRecord,
  readFleetLogLevel,
  readFleetLogQuery,
  truncateFleetLogText,
  CheckInLogLines,
} from "../../../Types/Fleet/FleetLog";
import {
  FLEET_ROLES,
  FLEET_ROLE_TITLES,
  FleetRole,
  SERVER_FLEET_ROLES,
  fleetRoleOfAppRole,
  isFleetRole,
} from "../../../Types/Fleet/FleetRole";
import { describe, expect, test } from "@jest/globals";

/*
 * What a line of OneUptime Health > Diagnostic Logs is, what a global
 * probe's or the global Runner's check-in sends of its lines, and how a
 * reader's filters pick them (#12827).
 */

const NOW_MS: number = Date.parse("2026-12-04T12:00:00.000Z");

const record: (patch?: Partial<FleetLogRecord>) => FleetLogRecord = (
  patch?: Partial<FleetLogRecord>,
): FleetLogRecord => {
  return {
    id: "worker-1764849600000-0",
    time: "2026-12-04T11:59:00.000Z",
    level: "ERROR",
    role: FleetRole.Worker,
    replica: "oneuptime-worker-7d9f8-abcde",
    reference: "1a2b3c4d",
    message: "Could not send the SMS for incident 42",
    stack: "Error: Twilio answered 503\n    at send (Sms.ts:10:5)",
    ...patch,
  };
};

const query: (patch?: Partial<FleetLogQuery>) => FleetLogQuery = (
  patch?: Partial<FleetLogQuery>,
): FleetLogQuery => {
  return { ...DEFAULT_FLEET_LOG_QUERY, ...patch };
};

describe("FleetRole", () => {
  test("an App-image process's role is its APP_ROLE's, and the app for any other", () => {
    expect(fleetRoleOfAppRole("worker")).toBe(FleetRole.Worker);
    expect(fleetRoleOfAppRole(" Ingest ")).toBe(FleetRole.Ingest);
    expect(fleetRoleOfAppRole("telemetry-writer")).toBe(
      FleetRole.TelemetryWriter,
    );
    expect(fleetRoleOfAppRole("status-page")).toBe(FleetRole.StatusPage);
    expect(fleetRoleOfAppRole("all")).toBe(FleetRole.App);
    expect(fleetRoleOfAppRole(undefined)).toBe(FleetRole.App);
    expect(fleetRoleOfAppRole("something-new")).toBe(FleetRole.App);
  });

  test("every role has a title, and the server's roles are the App image's", () => {
    for (const role of FLEET_ROLES) {
      expect(FLEET_ROLE_TITLES[role]).toBeTruthy();
      expect(isFleetRole(role)).toBe(true);
    }

    expect(SERVER_FLEET_ROLES).not.toContain(FleetRole.Probe);
    expect(SERVER_FLEET_ROLES).not.toContain(FleetRole.Runner);
    expect(isFleetRole("database")).toBe(false);
  });
});

describe("a line, as kept or sent", () => {
  test("reads every field, and an id it is kept under", () => {
    const line: FleetLogRecord = record();

    expect(parseFleetLogRecord({ ...line })).toEqual(line);
  });

  test("is not one without its id, time, level, role, replica or message", () => {
    for (const field of ["id", "time", "level", "role", "replica"]) {
      const value: Record<string, unknown> = { ...record() };
      delete value[field];

      expect(parseFleetLogRecord(value)).toBeNull();
    }

    expect(parseFleetLogRecord({ ...record(), message: 42 })).toBeNull();
    expect(parseFleetLogRecord({ ...record(), role: "db" })).toBeNull();
    expect(parseFleetLogRecord({ ...record(), level: "LOUD" })).toBeNull();
    expect(parseFleetLogRecord("a line")).toBeNull();
    expect(parseFleetLogRecord(null)).toBeNull();
  });

  test("keeps a reference only when it is one, and leaves out an empty stack", () => {
    expect(
      parseFleetLogRecord({ ...record(), reference: "not-a-ref", stack: "" }),
    ).toEqual({ ...record(), reference: null, stack: null });
  });

  test("bounds its message and its stack, and says so", () => {
    const parsed: FleetLogRecord | null = parseFleetLogRecord({
      ...record(),
      message: "m".repeat(FLEET_LOG_MAX_MESSAGE_LENGTH + 10),
      stack: "s".repeat(FLEET_LOG_MAX_STACK_LENGTH + 10),
    });

    expect(parsed!.message).toBe(
      truncateFleetLogText(
        "m".repeat(FLEET_LOG_MAX_MESSAGE_LENGTH + 10),
        FLEET_LOG_MAX_MESSAGE_LENGTH,
      ),
    );
    expect(parsed!.message.endsWith("… (truncated)")).toBe(true);
    expect(parsed!.stack!.length).toBe(
      FLEET_LOG_MAX_STACK_LENGTH + "… (truncated)".length,
    );
  });

  test("a level reads in any case, and TRACE is DEBUG", () => {
    expect(readFleetLogLevel("warn")).toBe("WARN");
    expect(readFleetLogLevel("TRACE")).toBe("DEBUG");
    expect(readFleetLogLevel("verbose")).toBeNull();
  });
});

describe("what a check-in sends of its lines", () => {
  const sent: (lines: Array<unknown>) => unknown = (
    lines: Array<unknown>,
  ): unknown => {
    return { hostname: "oneuptime-probe-1-6c9d", lines };
  };

  const line: Record<string, unknown> = {
    time: "2026-12-04T11:58:00.000Z",
    level: "ERROR",
    reference: null,
    message: "Could not reach the ingest endpoint",
    stack: null,
  };

  test("keeps its warnings and errors, under the host it names", () => {
    const parsed: CheckInLogLines | null = parseCheckInLogLines(
      sent([line, { ...line, level: "WARN", message: "Slow check" }]),
      NOW_MS,
    );

    expect(parsed).toEqual({
      hostname: "oneuptime-probe-1-6c9d",
      lines: [{ ...line }, { ...line, level: "WARN", message: "Slow check" }],
    });
  });

  test("leaves out lines below WARN, older than a day, from the future, or not lines at all", () => {
    const parsed: CheckInLogLines | null = parseCheckInLogLines(
      sent([
        { ...line, level: "INFO" },
        {
          ...line,
          time: new Date(NOW_MS - FLEET_LOG_KEPT_FOR_MS - 1000).toISOString(),
        },
        { ...line, time: new Date(NOW_MS + 60 * 60 * 1000).toISOString() },
        "not a line",
        { ...line, message: "kept" },
      ]),
      NOW_MS,
    );

    expect(
      parsed!.lines.map((kept: { message: string }): string => {
        return kept.message;
      }),
    ).toEqual(["kept"]);
  });

  test("keeps the latest lines only, at most CHECK_IN_LOG_LINES_MAX", () => {
    const many: Array<unknown> = [];

    for (let i: number = 0; i < CHECK_IN_LOG_LINES_MAX + 5; i++) {
      many.push({ ...line, message: `line ${i}` });
    }

    const parsed: CheckInLogLines | null = parseCheckInLogLines(
      sent(many),
      NOW_MS,
    );

    expect(parsed!.lines).toHaveLength(CHECK_IN_LOG_LINES_MAX);
    expect(parsed!.lines[0]!.message).toBe("line 5");
  });

  test("is nothing without a host, without lines, or from an older probe that sends none", () => {
    expect(parseCheckInLogLines(undefined, NOW_MS)).toBeNull();
    expect(parseCheckInLogLines({ lines: [line] }, NOW_MS)).toBeNull();
    expect(
      parseCheckInLogLines({ hostname: "  ", lines: [line] }, NOW_MS),
    ).toBeNull();
    expect(parseCheckInLogLines(sent([]), NOW_MS)).toBeNull();
  });
});

describe("a reader's filters", () => {
  test("read from a request's query, and the default for what they do not say", () => {
    expect(readFleetLogQuery({})).toEqual(DEFAULT_FLEET_LOG_QUERY);
    expect(readFleetLogQuery(undefined)).toEqual(DEFAULT_FLEET_LOG_QUERY);

    expect(
      readFleetLogQuery({
        level: "errors",
        role: "worker,probe,nonsense",
        replica: " oneuptime-worker-1 ",
        minutes: "60",
        search: " 1A2B3C4D ",
        limit: "50",
      }),
    ).toEqual({
      levelFilter: FleetLogLevelFilter.Errors,
      roles: [FleetRole.Worker, FleetRole.Probe],
      replica: "oneuptime-worker-1",
      windowInMinutes: 60,
      search: "1A2B3C4D",
      limit: 50,
    });
  });

  test("never ask for more than a page shows, nor a window it does not offer", () => {
    expect(
      readFleetLogQuery({ minutes: "7", limit: "999999", level: "loud" }),
    ).toEqual({
      ...DEFAULT_FLEET_LOG_QUERY,
      limit: FLEET_LOG_MAX_LINES_SHOWN,
    });
    expect(readFleetLogQuery({ limit: "-3" }).limit).toBe(
      FLEET_LOG_MAX_LINES_SHOWN,
    );
  });

  test("pick lines by level", () => {
    expect(matchesFleetLogQuery(record(), query())).toBe(true);
    expect(matchesFleetLogQuery(record({ level: "WARN" }), query())).toBe(true);
    expect(
      matchesFleetLogQuery(
        record({ level: "WARN" }),
        query({ levelFilter: FleetLogLevelFilter.Errors }),
      ),
    ).toBe(false);
    expect(matchesFleetLogQuery(record({ level: "DEBUG" }), query())).toBe(
      false,
    );
    expect(
      matchesFleetLogQuery(
        record({ level: "DEBUG" }),
        query({ levelFilter: FleetLogLevelFilter.Everything }),
      ),
    ).toBe(true);
  });

  test("pick lines by role and replica", () => {
    expect(
      matchesFleetLogQuery(record(), query({ roles: [FleetRole.App] })),
    ).toBe(false);
    expect(
      matchesFleetLogQuery(
        record(),
        query({ roles: [FleetRole.App, FleetRole.Worker] }),
      ),
    ).toBe(true);
    expect(
      matchesFleetLogQuery(record(), query({ replica: "oneuptime-app-1" })),
    ).toBe(false);
  });

  test("find the lines of an error's reference, in any case, and words in a message, a stack or a replica", () => {
    expect(matchesFleetLogQuery(record(), query({ search: "1A2B3C4D" }))).toBe(
      true,
    );
    expect(
      matchesFleetLogQuery(
        record({ reference: "ffffffff" }),
        query({ search: "1a2b3c4d" }),
      ),
    ).toBe(false);
    expect(matchesFleetLogQuery(record(), query({ search: "sms" }))).toBe(true);
    expect(matchesFleetLogQuery(record(), query({ search: "Sms.ts" }))).toBe(
      true,
    );
    expect(matchesFleetLogQuery(record(), query({ search: "abcde" }))).toBe(
      true,
    );
    expect(matchesFleetLogQuery(record(), query({ search: "email" }))).toBe(
      false,
    );
  });

  test("lines read newest first, the one kept later first for one time", () => {
    const older: FleetLogRecord = record({
      id: "a-1",
      time: "2026-12-04T11:00:00.000Z",
    });
    const newer: FleetLogRecord = record({
      id: "a-2",
      time: "2026-12-04T11:30:00.000Z",
    });
    const sameTimeLater: FleetLogRecord = record({
      id: "a-3",
      time: "2026-12-04T11:30:00.000Z",
    });

    expect([older, newer, sameTimeLater].sort(compareFleetLogRecords)).toEqual([
      sameTimeLater,
      newer,
      older,
    ]);
  });
});
