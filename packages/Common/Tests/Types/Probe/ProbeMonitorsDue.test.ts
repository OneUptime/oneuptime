import ProbeMonitorsDue, {
  NO_MONITOR_DUE,
  PROBE_MONITORS_DUE_IN_HEADER,
} from "../../../Types/Probe/ProbeMonitorsDue";
import { MAX_PROBE_PENDING_WORK_DUE_IN_MS } from "../../../Types/Probe/ProbePendingWork";
import Dictionary from "../../../Types/Dictionary";
import { describe, expect, test } from "@jest/globals";

/*
 * WHEN A PROBE'S NEXT MONITOR COMES DUE, ON THE ANSWER TO ITS ASK (#12311).
 *
 * The server says it only when its claim handed out every monitor that was
 * due; an answer without it - a full batch, an older server - leaves the
 * probe asking at every moment, as it always did. So what the probe reads
 * from an answer that does not say must never be a due time.
 */

const NOW: Date = new Date("2026-12-03T10:00:00.000Z");

function secondsFromNow(seconds: number): Date {
  return new Date(NOW.getTime() + seconds * 1000);
}

describe("ProbeMonitorsDue.buildHeader", () => {
  test("the milliseconds until the next monitor comes due", () => {
    expect(
      ProbeMonitorsDue.buildHeader({
        nextDueAt: secondsFromNow(45.5),
        now: NOW,
      }),
    ).toEqual({ [PROBE_MONITORS_DUE_IN_HEADER]: "45500" });
  });

  test("0 once it is due, never a negative wait", () => {
    expect(ProbeMonitorsDue.buildHeader({ nextDueAt: NOW, now: NOW })).toEqual({
      [PROBE_MONITORS_DUE_IN_HEADER]: "0",
    });
    expect(
      ProbeMonitorsDue.buildHeader({
        nextDueAt: secondsFromNow(-30),
        now: NOW,
      }),
    ).toEqual({ [PROBE_MONITORS_DUE_IN_HEADER]: "0" });
  });

  test("never further ahead than a day", () => {
    expect(
      ProbeMonitorsDue.buildHeader({
        nextDueAt: secondsFromNow(30 * 24 * 60 * 60),
        now: NOW,
      }),
    ).toEqual({
      [PROBE_MONITORS_DUE_IN_HEADER]: String(MAX_PROBE_PENDING_WORK_DUE_IN_MS),
    });
  });

  test('"none" when no monitor the probe may be handed comes due', () => {
    expect(ProbeMonitorsDue.buildHeader({ nextDueAt: null, now: NOW })).toEqual(
      { [PROBE_MONITORS_DUE_IN_HEADER]: NO_MONITOR_DUE },
    );
  });

  test("no header at all when the server cannot say", () => {
    expect(
      ProbeMonitorsDue.buildHeader({ nextDueAt: undefined, now: NOW }),
    ).toEqual({});
    expect(
      ProbeMonitorsDue.buildHeader({
        nextDueAt: new Date(Number.NaN),
        now: NOW,
      }),
    ).toEqual({});
  });
});

describe("ProbeMonitorsDue.readDueInMs", () => {
  test("reads back what the server built", () => {
    for (const seconds of [0, 1, 59.5, 600, 86399]) {
      const headers: Dictionary<string> = ProbeMonitorsDue.buildHeader({
        nextDueAt: secondsFromNow(seconds),
        now: NOW,
      });

      expect(ProbeMonitorsDue.readDueInMs(headers)).toBe(
        Math.floor(seconds * 1000),
      );
    }

    expect(
      ProbeMonitorsDue.readDueInMs(
        ProbeMonitorsDue.buildHeader({ nextDueAt: null, now: NOW }),
      ),
    ).toBeNull();
  });

  test("whatever the case of the header's name, and as the first of several values", () => {
    expect(
      ProbeMonitorsDue.readDueInMs({
        "X-OneUptime-Monitors-Due-In-Ms": "1500",
      }),
    ).toBe(1500);
    expect(
      ProbeMonitorsDue.readDueInMs({
        [PROBE_MONITORS_DUE_IN_HEADER]: ["2500", "9000"],
      }),
    ).toBe(2500);
    expect(
      ProbeMonitorsDue.readDueInMs({
        [PROBE_MONITORS_DUE_IN_HEADER]: ` ${NO_MONITOR_DUE} `,
      }),
    ).toBeNull();
  });

  test("an answer without the header says nothing: an older server, or a claim that may have left monitors due", () => {
    expect(ProbeMonitorsDue.readDueInMs(undefined)).toBeUndefined();
    expect(ProbeMonitorsDue.readDueInMs(null)).toBeUndefined();
    expect(ProbeMonitorsDue.readDueInMs({})).toBeUndefined();
    expect(
      ProbeMonitorsDue.readDueInMs({
        "x-oneuptime-synthetic-limit-applied": "3",
        "content-type": "application/json",
      }),
    ).toBeUndefined();
  });

  test("a value that is no whole number of milliseconds says nothing either", () => {
    for (const value of [
      "",
      " ",
      "-5",
      "1.5",
      "1e3",
      "soon",
      "NaN",
      "Infinity",
      "0x10",
      "None",
    ]) {
      expect(
        ProbeMonitorsDue.readDueInMs({ [PROBE_MONITORS_DUE_IN_HEADER]: value }),
      ).toBeUndefined();
    }

    expect(
      ProbeMonitorsDue.readDueInMs({
        [PROBE_MONITORS_DUE_IN_HEADER]: [] as Array<string>,
      }),
    ).toBeUndefined();
    expect(
      ProbeMonitorsDue.readDueInMs({
        [PROBE_MONITORS_DUE_IN_HEADER]: undefined,
      }),
    ).toBeUndefined();
  });

  test("never further ahead than a day, whatever it is told", () => {
    expect(
      ProbeMonitorsDue.readDueInMs({
        [PROBE_MONITORS_DUE_IN_HEADER]: "999999999999999999999",
      }),
    ).toBe(MAX_PROBE_PENDING_WORK_DUE_IN_MS);
  });
});
