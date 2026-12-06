import ProbeClockCheck, {
  ProbeClockReading,
} from "../../Utils/ProbeClockCheck";
import logger, { OPERATOR_NOTICE } from "Common/Server/Utils/Logger";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * WHETHER THIS PROBE'S CLOCK AGREES WITH ONEUPTIME'S, IN ITS OWN LOG (#12967).
 *
 * The Date header of OneUptime's answer to a check-in says OneUptime's time
 * to the second, written between when the check-in left and when the answer
 * came back. Only what is past that window counts. Past 30 seconds the probe
 * warns, at any LOG_LEVEL, once until its clock agrees again.
 */

const SENT_AT_MS: number = Date.parse("2026-12-04T12:00:00.000Z");
const MINUTE: number = 60 * 1000;

// An answer dated `serverMs` to a check-in sent at SENT_AT_MS.
function answerDated(
  serverMs: number,
  answeredAtMs: number = SENT_AT_MS + 400,
): ProbeClockReading {
  return {
    headers: { date: new Date(serverMs).toUTCString() },
    sentAtMs: SENT_AT_MS,
    answeredAtMs: answeredAtMs,
  };
}

let warn: SpyInstance<typeof logger.warn>;

beforeEach(() => {
  ProbeClockCheck.reset();
  warn = jest.spyOn(logger, "warn").mockImplementation((): void => {});
});

afterEach(() => {
  warn.mockRestore();
});

describe("ProbeClockCheck.getProvenSkewMs", () => {
  test("OneUptime's time past the answer is how far behind this probe is, at least", () => {
    expect(
      ProbeClockCheck.getProvenSkewMs(answerDated(SENT_AT_MS + 2 * MINUTE)),
    ).toBe(2 * MINUTE - 400);
  });

  test("OneUptime's time before the check-in left, a second for the header's rounding, is how far ahead", () => {
    expect(
      ProbeClockCheck.getProvenSkewMs(answerDated(SENT_AT_MS - 2 * MINUTE)),
    ).toBe(-(2 * MINUTE - 1000));
  });

  test("a time between the two, however slow the answer, proves nothing apart", () => {
    expect(ProbeClockCheck.getProvenSkewMs(answerDated(SENT_AT_MS))).toBe(0);
    expect(
      ProbeClockCheck.getProvenSkewMs(
        answerDated(SENT_AT_MS + 40 * 1000, SENT_AT_MS + 50 * 1000),
      ),
    ).toBe(0);
  });

  test("an answer that says no time says nothing", () => {
    expect(
      ProbeClockCheck.getProvenSkewMs({
        headers: undefined,
        sentAtMs: SENT_AT_MS,
        answeredAtMs: SENT_AT_MS + 400,
      }),
    ).toBeNull();
    expect(
      ProbeClockCheck.getProvenSkewMs({
        headers: { date: "yesterday" },
        sentAtMs: SENT_AT_MS,
        answeredAtMs: SENT_AT_MS + 400,
      }),
    ).toBeNull();
  });
});

describe("ProbeClockCheck.check", () => {
  test("a clock 2 minutes behind is warned of once, at any LOG_LEVEL, with the fix", () => {
    ProbeClockCheck.check(answerDated(SENT_AT_MS + 2 * MINUTE + 1000));
    ProbeClockCheck.check(answerDated(SENT_AT_MS + 2 * MINUTE + 1000));

    expect(warn).toHaveBeenCalledTimes(1);
    expect(warn.mock.calls[0]![1]).toBe(OPERATOR_NOTICE);

    const message: string = String(warn.mock.calls[0]![0]);

    expect(message).toContain(
      "This probe's clock is 2 minutes behind OneUptime's",
    );
    expect(message).toContain(
      "Turn on NTP (chrony, systemd-timesyncd) on its host.",
    );
  });

  test("a clock ahead is warned of as ahead", () => {
    ProbeClockCheck.check(answerDated(SENT_AT_MS - 46 * 1000));

    expect(String(warn.mock.calls[0]![0])).toContain(
      "This probe's clock is 45 seconds ahead of OneUptime's",
    );
  });

  test("within 30 seconds is no warning; once the clocks agree, a new difference is warned of again", () => {
    ProbeClockCheck.check(answerDated(SENT_AT_MS + 20 * 1000));
    expect(warn).not.toHaveBeenCalled();

    ProbeClockCheck.check(answerDated(SENT_AT_MS + 5 * MINUTE));
    ProbeClockCheck.check(answerDated(SENT_AT_MS));
    ProbeClockCheck.check(answerDated(SENT_AT_MS + 5 * MINUTE));

    expect(warn).toHaveBeenCalledTimes(2);
  });
});
