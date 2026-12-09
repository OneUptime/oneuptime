import { describe, expect, test } from "@jest/globals";
import RealtimeTransportsUtil, {
  REALTIME_TRANSPORTS_MIN_CONNECTIONS,
  REALTIME_TRANSPORTS_WINDOW_HOURS,
  RealtimeTransportCounts,
} from "../../../Types/Realtime/RealtimeTransports";

/*
 * WHICH WAY PAGES' LIVE UPDATES CONNECT, ADDED UP (#12976).
 *
 * Every App server counts the connections it accepts by the transport they
 * opened on, into the hour they fell in; the last day's hours add up to
 * one count. A whole day of them on long-polling, none on WebSocket - none
 * opened on one, none upgraded to one - says a proxy in front blocks
 * WebSockets: only once the App servers have counted for a whole day, and
 * only for more than a page or two.
 */

const NOW: number = Date.UTC(2026, 11, 6, 10, 0, 0);
const HOUR: number = 60 * 60 * 1000;

const countsOf: (
  overrides: Partial<RealtimeTransportCounts>,
) => RealtimeTransportCounts = (
  overrides: Partial<RealtimeTransportCounts>,
): RealtimeTransportCounts => {
  return {
    windowHours: REALTIME_TRANSPORTS_WINDOW_HOURS,
    websocket: 0,
    polling: 0,
    upgraded: 0,
    countingSince: new Date(NOW - 30 * HOUR).toISOString(),
    countedHours: 30,
    ...overrides,
  };
};

describe("the live updates connections of the last day", () => {
  test("adds up every hour's counts, as Valkey holds them, and leaves out what is not a count", () => {
    const since: string = new Date(NOW - 25 * HOUR - 1000).toISOString();

    expect(
      RealtimeTransportsUtil.add(
        [
          { websocket: "3", polling: "12" },
          { polling: "4", upgraded: "2" },
          { polling: "-1", websocket: "many", other: "9" },
          null as unknown as Record<string, unknown>,
        ],
        since,
        NOW,
      ),
    ).toEqual({
      windowHours: 24,
      websocket: 3,
      polling: 16,
      upgraded: 2,
      countingSince: since,
      countedHours: 25,
    });
  });

  test("nothing counted yet is no day counted", () => {
    expect(RealtimeTransportsUtil.add([], null, NOW)).toEqual(
      countsOf({ countingSince: null, countedHours: 0 }),
    );
    expect(
      RealtimeTransportsUtil.add([], "not a date", NOW).countingSince,
    ).toBeNull();
  });

  test("a whole day on long-polling, with none on WebSocket, is a proxy that blocks it", () => {
    expect(
      RealtimeTransportsUtil.isLongPollingOnly(countsOf({ polling: 40 })),
    ).toBe(true);
    expect(
      RealtimeTransportsUtil.isLongPollingOnly(
        countsOf({ polling: REALTIME_TRANSPORTS_MIN_CONNECTIONS }),
      ),
    ).toBe(true);
  });

  test("one connection on WebSocket, or one that upgraded to it, clears it", () => {
    expect(
      RealtimeTransportsUtil.isLongPollingOnly(
        countsOf({ polling: 40, websocket: 1 }),
      ),
    ).toBe(false);
    expect(
      RealtimeTransportsUtil.isLongPollingOnly(
        countsOf({ polling: 40, upgraded: 1 }),
      ),
    ).toBe(false);
  });

  test("less than a day counted, a page or two, or nothing read, says nothing", () => {
    expect(
      RealtimeTransportsUtil.isLongPollingOnly(
        countsOf({ polling: 40, countedHours: 23 }),
      ),
    ).toBe(false);
    expect(
      RealtimeTransportsUtil.isLongPollingOnly(
        countsOf({ polling: REALTIME_TRANSPORTS_MIN_CONNECTIONS - 1 }),
      ),
    ).toBe(false);
    expect(RealtimeTransportsUtil.isLongPollingOnly(null)).toBe(false);
    expect(RealtimeTransportsUtil.isLongPollingOnly(undefined)).toBe(false);
  });
});
