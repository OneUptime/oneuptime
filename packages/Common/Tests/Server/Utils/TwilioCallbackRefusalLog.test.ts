import ConfigLogLevel from "../../../Server/Types/ConfigLogLevel";
import logger, { RecentLogEntry } from "../../../Server/Utils/Logger";
import TwilioCallbackRefusalLog, {
  TWILIO_CALLBACK_REFUSAL_LOG_INTERVAL_MS,
  TwilioCallbackKind,
  TwilioCallbackRefusalCounter,
} from "../../../Server/Utils/TwilioCallbackRefusalLog";
import { TWILIO_CALLBACK_REFUSED } from "../../../Server/Utils/TwilioWebhookSignature";
import TwilioCallbackHealth from "../../../Server/Utils/TwilioCallbackHealth";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import { messageOfPrintedLine } from "../../Helpers/PrintedLogLine";

/*
 * A Twilio callback OneUptime refused is a line the Twilio guide tells
 * operators to look for (#9979). It is printed, and kept for the support
 * bundle, at every LOG_LEVEL but OFF - Docker Compose installs made before
 * #12762 run at ERROR - and at most once a minute for each kind of callback,
 * with how many were refused, so a proxy that breaks every callback does
 * not flood the log.
 */

const T0: number = Date.parse("2026-12-04T10:00:00.000Z");
const REASON: string = "It carries no X-Twilio-Signature header.";

let nowMs: number = T0;
let counter: TwilioCallbackRefusalCounter;
let warnSpy: ReturnType<typeof jest.spyOn>;
let debugSpy: ReturnType<typeof jest.spyOn>;
let otherConsoleSpies: Array<ReturnType<typeof jest.spyOn>>;

function setLevel(level: ConfigLogLevel): void {
  jest.spyOn(logger, "getLogLevel").mockReturnValue(level);
}

function refuseSms(logId: string = "log-1"): void {
  counter.record({
    kind: TwilioCallbackKind.SmsStatus,
    callback: `the SMS status callback for log ${logId}`,
    reason: REASON,
  });
}

// Each warn line's message, after the time and level it starts with.
function warnLines(): Array<string> {
  return warnSpy.mock.calls.map((call: Array<unknown>): string => {
    return messageOfPrintedLine(call[0]);
  });
}

beforeEach(() => {
  nowMs = T0;
  counter = new TwilioCallbackRefusalCounter((): number => {
    return nowMs;
  });
  (logger as unknown as { recentLogs: Array<RecentLogEntry> }).recentLogs = [];
  warnSpy = jest.spyOn(console, "warn").mockImplementation((): void => {});
  debugSpy = jest.spyOn(console, "debug").mockImplementation((): void => {});
  otherConsoleSpies = [
    jest.spyOn(console, "error").mockImplementation((): void => {}),
    jest.spyOn(console, "info").mockImplementation((): void => {}),
    jest.spyOn(console, "log").mockImplementation((): void => {}),
  ];
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a refused Twilio callback, at LOG_LEVEL=ERROR", () => {
  test("a refused SMS status callback prints one line that starts with 'Twilio callback refused', with why and a count", () => {
    setLevel(ConfigLogLevel.ERROR);

    refuseSms();

    expect(warnLines()).toEqual([
      `${TWILIO_CALLBACK_REFUSED}: the SMS status callback for log log-1. ${REASON} (1 SMS status callback refused. Each kind of callback refused is logged at most once a minute, with how many were refused.)`,
    ]);
    expect(warnLines()[0]!.startsWith(TWILIO_CALLBACK_REFUSED)).toBe(true);

    for (const spy of otherConsoleSpies) {
      expect(spy).not.toHaveBeenCalled();
    }
  });

  test("the line is in the recent logs the support bundle reads, as a warning", () => {
    setLevel(ConfigLogLevel.ERROR);

    refuseSms();

    const kept: Array<RecentLogEntry> = logger.getRecentLogs();

    expect(kept).toHaveLength(1);
    expect(kept[0]!.level).toBe("WARN");
    expect(kept[0]!.message.startsWith(TWILIO_CALLBACK_REFUSED)).toBe(true);
  });

  test("1,000 refusals in one minute print one line; the next minute's first says how many came since", () => {
    setLevel(ConfigLogLevel.ERROR);

    for (let i: number = 0; i < 1000; i++) {
      nowMs = T0 + i * 50;
      refuseSms(`log-${i}`);
    }

    expect(warnLines()).toHaveLength(1);
    expect(counter.getCounts().get(TwilioCallbackKind.SmsStatus)).toBe(999);

    nowMs = T0 + TWILIO_CALLBACK_REFUSAL_LOG_INTERVAL_MS;
    refuseSms("log-1000");

    expect(warnLines()).toHaveLength(2);
    expect(warnLines()[1]).toBe(
      `${TWILIO_CALLBACK_REFUSED}: the SMS status callback for log log-1000. ${REASON} (1000 SMS status callbacks refused since 2026-12-04T10:00:00.000Z, this the last of them. Each kind of callback refused is logged at most once a minute, with how many were refused.)`,
    );
    expect(counter.getCounts().size).toBe(0);
  });

  test("an hour of refusals every second prints a line a minute", () => {
    setLevel(ConfigLogLevel.ERROR);

    for (let second: number = 0; second < 3600; second++) {
      nowMs = T0 + second * 1000;
      refuseSms();
    }

    expect(warnLines()).toHaveLength(60);

    for (const line of warnLines()) {
      expect(line).toMatch(/\(\d+ SMS status callbacks? refused/);
    }
  });

  test("each kind of callback is counted, and logged, on its own", () => {
    setLevel(ConfigLogLevel.ERROR);

    refuseSms();
    counter.record({
      kind: TwilioCallbackKind.CallStatus,
      callback: "the call status callback for log call-1",
      reason: REASON,
    });
    counter.record({
      kind: TwilioCallbackKind.Keypad,
      callback: "the keypad callback for on-call notification item-1",
      reason: REASON,
    });
    refuseSms("log-2");

    expect(warnLines()).toHaveLength(3);
    expect(warnLines()[1]).toContain("(1 call status callback refused.");
    expect(warnLines()[2]).toContain("(1 keypad callback refused.");
    expect(counter.getCounts()).toEqual(
      new Map([[TwilioCallbackKind.SmsStatus, 1]]),
    );
  });
});

describe("at the other levels", () => {
  test("LOG_LEVEL=OFF prints and keeps nothing", () => {
    setLevel(ConfigLogLevel.OFF);

    refuseSms();

    expect(warnSpy).not.toHaveBeenCalled();
    expect(debugSpy).not.toHaveBeenCalled();
    expect(logger.getRecentLogs()).toEqual([]);
  });

  test("LOG_LEVEL=DEBUG also prints each refusal the minute's line does not", () => {
    setLevel(ConfigLogLevel.DEBUG);

    refuseSms("log-1");
    refuseSms("log-2");
    refuseSms("log-3");

    expect(warnLines()).toHaveLength(1);
    expect(
      debugSpy.mock.calls.map((call: Array<unknown>): string => {
        return messageOfPrintedLine(call[0]);
      }),
    ).toEqual([
      `${TWILIO_CALLBACK_REFUSED}: the SMS status callback for log log-2. ${REASON}`,
      `${TWILIO_CALLBACK_REFUSED}: the SMS status callback for log log-3. ${REASON}`,
    ]);
  });
});

describe("TwilioCallbackRefusalLog", () => {
  test("logs through one counter for the process, which tests can clear", () => {
    setLevel(ConfigLogLevel.ERROR);
    TwilioCallbackRefusalLog.counter.clear();

    TwilioCallbackRefusalLog.record({
      kind: TwilioCallbackKind.CallAnsweringMachine,
      callback: "the call answering machine callback for log call-1",
      reason: REASON,
    });
    TwilioCallbackRefusalLog.record({
      kind: TwilioCallbackKind.CallAnsweringMachine,
      callback: "the call answering machine callback for log call-2",
      reason: REASON,
    });

    expect(warnLines()).toHaveLength(1);
    expect(
      TwilioCallbackRefusalLog.counter
        .getCounts()
        .get(TwilioCallbackKind.CallAnsweringMachine),
    ).toBe(1);

    TwilioCallbackRefusalLog.counter.clear();
    expect(TwilioCallbackRefusalLog.counter.getCounts().size).toBe(0);
  });
});

// What Admin Health says of the refusals is counted beside the log (#12940).
describe("TwilioCallbackRefusalLog, for OneUptime Health", () => {
  afterEach(() => {
    TwilioCallbackHealth.clear();
    TwilioCallbackRefusalLog.counter.clear();
  });

  test("every refusal is counted for OneUptime Health, by kind and with why - even those the log leaves to debug", () => {
    setLevel(ConfigLogLevel.ERROR);
    TwilioCallbackHealth.clear();
    TwilioCallbackRefusalLog.counter.clear();

    const counted: SpyInstance<typeof TwilioCallbackHealth.recordRefused> =
      jest.spyOn(TwilioCallbackHealth, "recordRefused");

    for (const callback of ["call-1", "call-2", "call-3"]) {
      TwilioCallbackRefusalLog.record({
        kind: TwilioCallbackKind.Keypad,
        callback: `the keypad callback for on-call notification ${callback}`,
        reason: REASON,
      });
    }

    // One line in the log; three refusals counted.
    expect(warnLines()).toHaveLength(1);
    expect(counted).toHaveBeenCalledTimes(3);
    expect(counted).toHaveBeenCalledWith({
      kind: TwilioCallbackKind.Keypad,
      reason: REASON,
    });
    expect(TwilioCallbackHealth.getPendingCount()).toBe(3);
  });
});
