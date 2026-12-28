import { describe, expect, test } from "@jest/globals";
import RealtimeConnectionErrorsUtil, {
  REALTIME_CONNECTION_ERRORS_WARN_COUNT,
  RealtimeConnectionErrorCounts,
  RealtimeConnectionErrorKind,
} from "../../../Types/Realtime/RealtimeConnectionErrors";

/*
 * WHY A LIVE UPDATES CONNECTION WAS REFUSED (#12776), from engine.io's
 * `connection_error` event: { code, message, context }. engine.io's codes:
 * 0 Transport unknown, 1 Session ID unknown, 2 Bad handshake method,
 * 3 Bad request, 4 Forbidden, 5 Unsupported protocol version.
 */

describe("the kind of a refused connection", () => {
  test("a WebSocket request that arrived without its Upgrade header", () => {
    expect(
      RealtimeConnectionErrorsUtil.getKind({
        code: 3,
        message: "Bad request",
        context: { name: "TRANSPORT_HANDSHAKE_ERROR" },
      }),
    ).toBe(RealtimeConnectionErrorKind.UpgradeNotForwarded);
  });

  test("a transport that failed to start is a bad request, not a proxy's doing", () => {
    expect(
      RealtimeConnectionErrorsUtil.getKind({
        code: 3,
        context: {
          name: "TRANSPORT_HANDSHAKE_ERROR",
          error: new Error("boom"),
        },
      }),
    ).toBe(RealtimeConnectionErrorKind.BadRequest);
    expect(
      RealtimeConnectionErrorsUtil.getKind({
        code: 3,
        context: { name: "INVALID_ORIGIN" },
      }),
    ).toBe(RealtimeConnectionErrorKind.BadRequest);
    expect(
      RealtimeConnectionErrorsUtil.getKind({
        code: 3,
        context: { name: "TRANSPORT_MISMATCH" },
      }),
    ).toBe(RealtimeConnectionErrorKind.BadRequest);
  });

  test("a long-polling request for a session this App server does not hold", () => {
    expect(
      RealtimeConnectionErrorsUtil.getKind({
        code: 1,
        message: "Session ID unknown",
        context: { sid: "abc" },
      }),
    ).toBe(RealtimeConnectionErrorKind.UnknownSession);
  });

  test("a transport this server does not offer", () => {
    expect(
      RealtimeConnectionErrorsUtil.getKind({
        code: 0,
        context: { transport: "flashsocket" },
      }),
    ).toBe(RealtimeConnectionErrorKind.UnknownTransport);
  });

  test("anything else, and anything unreadable, is other", () => {
    for (const event of [
      { code: 2, context: { method: "POST" } },
      { code: 4, context: { message: "no" } },
      { code: 5, context: { protocol: 3 } },
      { code: "3" },
      null,
      "Bad request",
      42,
    ]) {
      expect({
        event,
        kind: RealtimeConnectionErrorsUtil.getKind(event),
      }).toEqual({ event, kind: RealtimeConnectionErrorKind.Other });
    }
  });
});

describe("the counts of the last hour", () => {
  test("add up every App server's windows, by kind, and leave out what is not a count", () => {
    const counts: RealtimeConnectionErrorCounts =
      RealtimeConnectionErrorsUtil.add([
        { "upgrade-not-forwarded": "40", "unknown-session": "2" },
        { "upgrade-not-forwarded": 30, other: "1", "not-a-kind": "99" },
        { "unknown-session": "-4", "bad-request": "abc" },
        {},
      ]);

    expect(counts).toEqual({
      windowMinutes: 60,
      total: 73,
      byKind: {
        [RealtimeConnectionErrorKind.UpgradeNotForwarded]: 70,
        [RealtimeConnectionErrorKind.UnknownSession]: 2,
        [RealtimeConnectionErrorKind.Other]: 1,
      },
    });
    expect(RealtimeConnectionErrorsUtil.getMostCommonKind(counts)).toBe(
      RealtimeConnectionErrorKind.UpgradeNotForwarded,
    );
  });

  test("none: no kind behind them, and nothing to say", () => {
    const none: RealtimeConnectionErrorCounts =
      RealtimeConnectionErrorsUtil.add([]);

    expect(none.total).toBe(0);
    expect(RealtimeConnectionErrorsUtil.getMostCommonKind(none)).toBeNull();
    expect(RealtimeConnectionErrorsUtil.isTooMany(none)).toBe(false);
    expect(RealtimeConnectionErrorsUtil.isTooMany(null)).toBe(false);
  });

  test("over a hundred in an hour is too many; a hundred is not", () => {
    expect(REALTIME_CONNECTION_ERRORS_WARN_COUNT).toBe(100);
    expect(
      RealtimeConnectionErrorsUtil.isTooMany(
        RealtimeConnectionErrorsUtil.add([{ other: 100 }]),
      ),
    ).toBe(false);
    expect(
      RealtimeConnectionErrorsUtil.isTooMany(
        RealtimeConnectionErrorsUtil.add([{ other: 101 }]),
      ),
    ).toBe(true);
  });
});
