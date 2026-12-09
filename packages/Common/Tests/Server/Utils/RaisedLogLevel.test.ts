import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import ConfigLogLevel from "../../../Server/Types/ConfigLogLevel";
import logger from "../../../Server/Utils/Logger";
import {
  applyRaisedLogLevel,
  getAppliedRaisedLogLevel,
} from "../../../Server/Utils/RaisedLogLevel";
import {
  RAISED_LOG_LEVEL_ANSWER_FIELD,
  RaisedLogLevel,
  RaisedLogLevelName,
  RaisedLogLevelService,
  parseRaisedLogLevel,
  raisedLogLevelAnswer,
  readRaisedLogLevelFromAnswer,
} from "../../../Types/AdminDashboard/RaisedLogLevel";
import {
  levelOfPrintedLine,
  messageOfPrintedLine,
} from "../../Helpers/PrintedLogLine";

/*
 * A LOG LEVEL RAISED FOR A WHILE (#12835), AS ONE PROCESS TAKES IT UP.
 *
 * A master admin raises one kind of service's level in OneUptime Health >
 * Diagnostic Logs. The process logs at it without a restart, says so, and
 * goes back to LOG_LEVEL by itself when the time is up - whether or not it
 * reads the raise again. A raise only ever adds lines: never fewer than
 * LOG_LEVEL logs, and LOG_LEVEL=OFF still prints nothing.
 */

const NOW: number = Date.parse("2026-12-04T10:00:00.000Z");
const MINUTE: number = 60 * 1000;

const raiseOf: (data?: {
  service?: RaisedLogLevelService;
  level?: RaisedLogLevelName;
  minutes?: number;
  startMs?: number;
}) => RaisedLogLevel = (
  data: {
    service?: RaisedLogLevelService;
    level?: RaisedLogLevelName;
    minutes?: number;
    startMs?: number;
  } = {},
): RaisedLogLevel => {
  const startMs: number = data.startMs ?? NOW;

  return {
    service: data.service ?? RaisedLogLevelService.Worker,
    level: data.level ?? "DEBUG",
    raisedAt: new Date(startMs).toISOString(),
    until: new Date(startMs + (data.minutes ?? 15) * MINUTE).toISOString(),
    raisedByUserId: "admin-1",
  };
};

let printed: Array<string>;

const messages: () => Array<string> = (): Array<string> => {
  return printed.map(messageOfPrintedLine);
};

beforeEach(() => {
  jest.useFakeTimers({ now: NOW });
  printed = [];

  const capture: (...args: Array<unknown>) => void = (
    ...args: Array<unknown>
  ): void => {
    printed.push(String(args[0]));
  };

  for (const method of ["info", "debug", "warn", "error"] as const) {
    jest.spyOn(console, method).mockImplementation(capture);
  }

  jest
    .spyOn(logger, "getConfiguredLogLevel")
    .mockReturnValue(ConfigLogLevel.INFO);
});

afterEach(() => {
  applyRaisedLogLevel(null);
  logger.setLogLevelOverride(null);
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("a raise, as stored and as a check-in is answered with it", () => {
  test("is read back as it was written", () => {
    const raise: RaisedLogLevel = raiseOf();

    expect(parseRaisedLogLevel(JSON.parse(JSON.stringify(raise)))).toEqual(
      raise,
    );
  });

  test.each([
    ["no value", null],
    ["a string", "DEBUG"],
    ["a list", [raiseOf()]],
    ["a service there is none of", { ...raiseOf(), service: "ingress" }],
    ["a level a raise never takes", { ...raiseOf(), level: "ERROR" }],
    ["OFF", { ...raiseOf(), level: "OFF" }],
    ["a level in lower case", { ...raiseOf(), level: "debug" }],
    ["no end", { ...raiseOf(), until: undefined }],
    ["an end that is no time", { ...raiseOf(), until: "soon" }],
    [
      "an end before its start",
      { ...raiseOf(), until: new Date(NOW - MINUTE).toISOString() },
    ],
    [
      "one longer than 4 hours",
      { ...raiseOf(), until: new Date(NOW + 241 * MINUTE).toISOString() },
    ],
  ])("raises nothing for %s", (_name: string, value: unknown) => {
    expect(parseRaisedLogLevel(value)).toBeNull();
  });

  test("a check-in's answer carries it without who raised it", () => {
    const raise: RaisedLogLevel = raiseOf();
    const answer: Record<string, unknown> = raisedLogLevelAnswer(raise);

    expect(answer).toEqual({
      [RAISED_LOG_LEVEL_ANSWER_FIELD]: { ...raise, raisedByUserId: null },
    });
    expect(readRaisedLogLevelFromAnswer(answer)).toEqual({
      ...raise,
      raisedByUserId: null,
    });
  });

  test("no raise adds nothing to the answer, and an answer without one means LOG_LEVEL", () => {
    expect(raisedLogLevelAnswer(null)).toEqual({});
    expect(readRaisedLogLevelFromAnswer({})).toBeNull();
    expect(readRaisedLogLevelFromAnswer(undefined)).toBeNull();
    expect(readRaisedLogLevelFromAnswer("")).toBeNull();
    expect(
      readRaisedLogLevelFromAnswer({ pendingWork: { monitors: true } }),
    ).toBeNull();
  });
});

describe("the logger's level", () => {
  test("is LOG_LEVEL's with nothing raised", () => {
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);
  });

  test("is the raised one until its end, and LOG_LEVEL's from then on, with nothing clearing it", () => {
    logger.setLogLevelOverride({
      level: ConfigLogLevel.DEBUG,
      untilMs: NOW + 15 * MINUTE,
    });

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.DEBUG);

    jest.setSystemTime(NOW + 15 * MINUTE - 1);
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.DEBUG);

    jest.setSystemTime(NOW + 15 * MINUTE);
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);
  });

  test("is never less than LOG_LEVEL logs", () => {
    jest
      .spyOn(logger, "getConfiguredLogLevel")
      .mockReturnValue(ConfigLogLevel.DEBUG);
    logger.setLogLevelOverride({
      level: ConfigLogLevel.WARN,
      untilMs: NOW + 15 * MINUTE,
    });

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.DEBUG);
  });

  test("stays OFF with LOG_LEVEL=OFF", () => {
    jest
      .spyOn(logger, "getConfiguredLogLevel")
      .mockReturnValue(ConfigLogLevel.OFF);
    logger.setLogLevelOverride({
      level: ConfigLogLevel.DEBUG,
      untilMs: NOW + 15 * MINUTE,
    });

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.OFF);
  });
});

describe("applyRaisedLogLevel", () => {
  test("a worker raised to DEBUG for 15 minutes logs its debug lines at once, and goes back by itself after 15 minutes", () => {
    const raise: RaisedLogLevel = raiseOf();

    logger.debug("before the raise");
    expect(messages()).toEqual([]);

    applyRaisedLogLevel(raise);

    expect(getAppliedRaisedLogLevel()).toEqual(raise);
    expect(messages()).toEqual([
      `Logging at DEBUG until ${raise.until}, not LOG_LEVEL=INFO: the log level of the worker is raised in OneUptime Health > Diagnostic Logs. It goes back by itself then.`,
    ]);

    logger.debug("while raised");
    expect(messages()).toContain("while raised");
    expect(levelOfPrintedLine(printed[printed.length - 1])).toBe("DEBUG");

    jest.advanceTimersByTime(15 * MINUTE);

    expect(getAppliedRaisedLogLevel()).toBeNull();
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);
    expect(messages()[messages().length - 1]).toBe(
      "Logging at LOG_LEVEL=INFO again: the log level of the worker is no longer raised to DEBUG.",
    );

    printed = [];
    logger.debug("after the raise");
    expect(messages()).toEqual([]);
  });

  test("the same raise read again says nothing more", () => {
    const raise: RaisedLogLevel = raiseOf();

    applyRaisedLogLevel(raise);
    applyRaisedLogLevel({ ...raise });
    applyRaisedLogLevel(JSON.parse(JSON.stringify(raise)));

    expect(printed).toHaveLength(1);
  });

  test("a raise whose time is up raises nothing", () => {
    applyRaisedLogLevel(raiseOf({ startMs: NOW - 16 * MINUTE }));

    expect(getAppliedRaisedLogLevel()).toBeNull();
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);
    expect(printed).toEqual([]);
  });

  test("a raise that ends further off than a timer holds - a clock far behind the server's - waits an hour at a time, never spinning", () => {
    applyRaisedLogLevel(raiseOf({ startMs: NOW + 30 * 24 * 60 * MINUTE }));

    jest.advanceTimersByTime(60 * MINUTE);

    expect(jest.getTimerCount()).toBe(1);
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.DEBUG);
    expect(printed).toHaveLength(1);
  });

  test("a raise ended early goes back at once", () => {
    applyRaisedLogLevel(raiseOf());
    applyRaisedLogLevel(null);

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);
    expect(messages()[1]).toBe(
      "Logging at LOG_LEVEL=INFO again: the log level of the worker is no longer raised to DEBUG.",
    );

    // Its time running out later says nothing a second time.
    jest.advanceTimersByTime(15 * MINUTE);
    expect(printed).toHaveLength(2);
  });

  test("says so at LOG_LEVEL=ERROR too, where its INFO lines are otherwise not printed", () => {
    jest
      .spyOn(logger, "getConfiguredLogLevel")
      .mockReturnValue(ConfigLogLevel.ERROR);

    applyRaisedLogLevel(raiseOf({ level: "WARN" }));

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.WARN);
    expect(messages()[0]).toContain("Logging at WARN until");
    expect(messages()[0]).toContain("not LOG_LEVEL=ERROR");
  });

  test("with LOG_LEVEL already as verbose, says nothing changes", () => {
    jest
      .spyOn(logger, "getConfiguredLogLevel")
      .mockReturnValue(ConfigLogLevel.DEBUG);
    const raise: RaisedLogLevel = raiseOf({ level: "INFO" });

    applyRaisedLogLevel(raise);

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.DEBUG);
    expect(messages()).toEqual([
      `The log level of the worker is raised to INFO until ${raise.until} in OneUptime Health > Diagnostic Logs: LOG_LEVEL=DEBUG logs as much already, so this process logs as it did.`,
    ]);
  });

  test("with LOG_LEVEL=OFF, prints nothing at all", () => {
    jest
      .spyOn(logger, "getConfiguredLogLevel")
      .mockReturnValue(ConfigLogLevel.OFF);

    applyRaisedLogLevel(raiseOf());
    logger.debug("a debug line");
    logger.error("an error");
    jest.advanceTimersByTime(15 * MINUTE);

    expect(printed).toEqual([]);
  });

  test("names the global probes and the global Runner as such", () => {
    applyRaisedLogLevel(raiseOf({ service: RaisedLogLevelService.Probe }));
    applyRaisedLogLevel(raiseOf({ service: RaisedLogLevelService.Runner }));

    expect(messages()[0]).toContain("the log level of the global probes");
    expect(messages()[1]).toContain("the log level of the global Runner");
  });

  test("redacts credentials in the lines it turns on", () => {
    applyRaisedLogLevel(raiseOf());
    printed = [];

    logger.debug({
      message: "calling the provider",
      headers: { authorization: "Bearer abcdef0123456789" },
      password: "hunter2-hunter2",
    });

    expect(printed).toHaveLength(1);
    expect(printed[0]).not.toContain("hunter2-hunter2");
    expect(printed[0]).not.toContain("abcdef0123456789");
  });
});
