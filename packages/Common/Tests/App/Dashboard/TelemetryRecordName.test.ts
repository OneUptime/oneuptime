import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  nameException,
  nameTraceOrProfile,
  TELEMETRY_RECORD_NAME_MAX_LENGTH,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/TelemetryRecordName";
import { ClockFormat } from "../../../Types/UserClock";
import OneUptimeDate from "../../../Types/Date";
import {
  forgetRememberedDateTexts,
  setDateDisplayLanguage,
} from "../../../Types/DateLanguage";
import {
  FIRST_STRONG_ISOLATE,
  POP_DIRECTIONAL_ISOLATE,
} from "../../../Types/ReadingDirection";
import Timezone from "../../../Types/Timezone";

/*
 * WHAT A PERSON CALLS AN EXCEPTION, A TRACE OR A PROFILE (#22183).
 *
 * The browser's tab, the trail and the top bar said "Exception", "Trace
 * Details" and "Profile" for every one. Nobody names these three, so they go
 * by what the reader sees of them in a list, in one line.
 */

describe("an exception goes by its type and its message's first line", () => {
  test.each([
    [
      "both, without the stack under the message",
      "TypeError",
      "Cannot read properties of undefined (reading 'id')\n    at checkout.ts:42",
      "TypeError: Cannot read properties of undefined (reading 'id')",
    ],
    [
      "a message that opens on an empty line",
      "KeyError",
      "\n  'cart'\n",
      "KeyError: 'cart'",
    ],
    [
      "the type once, where the message starts with it",
      "ValueError",
      "ValueError: amount must be positive",
      "ValueError: amount must be positive",
    ],
    [
      "the type once, where the message is the type",
      "TimeoutError",
      "TimeoutError",
      "TimeoutError",
    ],
    ["its type alone", "TypeError", "", "TypeError"],
    ["its message alone", "", "socket hang up", "socket hang up"],
  ])(
    "%s",
    (_what: string, exceptionType: string, message: string, name: string) => {
      expect(nameException({ exceptionType, message })).toBe(name);
    },
  );

  test("one with neither, or none, has no name to say", () => {
    expect(nameException({ exceptionType: " ", message: "\n" })).toBeNull();
    expect(nameException({})).toBeNull();
    expect(nameException(null)).toBeNull();
  });

  test("a message as long as a page is cut to a line", () => {
    const name: string = nameException({
      exceptionType: "Error",
      message: "a".repeat(5000),
    })!;

    expect(name).toHaveLength(TELEMETRY_RECORD_NAME_MAX_LENGTH);
    expect(name.startsWith("Error: aaa")).toBe(true);
    expect(name.endsWith("a…")).toBe(true);
  });
});

describe("a trace and a profile go by what they are of, whose, and when they started", () => {
  const STARTED_AT: Date = new Date("2026-12-30T14:31:07.250Z");

  beforeEach(() => {
    OneUptimeDate.setUserTimezone(Timezone.UTC);
    OneUptimeDate.setUserClock(ClockFormat.TwelveHour);
  });

  afterEach(() => {
    OneUptimeDate.setUserTimezone(null);
    OneUptimeDate.setUserClock(null);
    setDateDisplayLanguage(null);
    forgetRememberedDateTexts();
  });

  test("two requests to one endpoint are told apart by their second", () => {
    const nameAt: (startedAt: Date) => string | null = (
      startedAt: Date,
    ): string | null => {
      return nameTraceOrProfile({
        what: "GET /orders",
        source: "checkout-api",
        startedAt,
      });
    };

    expect(nameAt(STARTED_AT)).toBe(
      "GET /orders · checkout-api · Dec 30, 2:31:07 PM",
    );
    expect(nameAt(new Date("2026-12-30T14:31:09Z"))).toBe(
      "GET /orders · checkout-api · Dec 30, 2:31:09 PM",
    );
  });

  test("on the reader's clock", () => {
    OneUptimeDate.setUserClock(ClockFormat.TwentyFourHour);

    expect(
      nameTraceOrProfile({
        what: "CPU time",
        source: "checkout-api",
        startedAt: STARTED_AT,
      }),
    ).toBe("CPU time · checkout-api · Dec 30, 14:31:07");
  });

  test("what is not known is left out, and a time alone is no name", () => {
    expect(
      nameTraceOrProfile({
        what: "GET /orders",
        source: undefined,
        startedAt: STARTED_AT,
      }),
    ).toBe("GET /orders · Dec 30, 2:31:07 PM");
    expect(
      nameTraceOrProfile({
        what: "GET /orders",
        source: "checkout-api",
        startedAt: null,
      }),
    ).toBe("GET /orders · checkout-api");
    expect(
      nameTraceOrProfile({ what: "", source: " ", startedAt: STARTED_AT }),
    ).toBeNull();
  });

  test("a span named by a whole query leaves room for whose it is and when", () => {
    const name: string = nameTraceOrProfile({
      what: `SELECT ${"column, ".repeat(100)}\nFROM orders`,
      source: "checkout-db",
      startedAt: STARTED_AT,
    })!;

    expect(name).toContain("column,… · checkout-db · Dec 30, 2:31:07 PM");
    expect(name).not.toContain("\n");
  });

  test("each part keeps its own order: a Persian date after English names, a Persian service on an English page", () => {
    setDateDisplayLanguage("fa");

    expect(
      nameTraceOrProfile({
        what: "GET /orders",
        source: "checkout-api",
        startedAt: STARTED_AT,
      }),
    ).toMatch(
      new RegExp(
        `^GET /orders · checkout-api · ${FIRST_STRONG_ISOLATE}۳۰ دسامبر.+${POP_DIRECTIONAL_ISOLATE}$`,
      ),
    );

    setDateDisplayLanguage(null);

    expect(
      nameTraceOrProfile({
        what: "GET /orders",
        source: "سرویس پرداخت",
        startedAt: null,
      }),
    ).toBe(
      `GET /orders · ${FIRST_STRONG_ISOLATE}سرویس پرداخت${POP_DIRECTIONAL_ISOLATE}`,
    );
  });
});
