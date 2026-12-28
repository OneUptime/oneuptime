/*
 * LIVE UPDATES CONNECTIONS THE SERVER REFUSED, BY WHY (#12776).
 *
 * A page's live updates connection (Socket.IO, over engine.io) fails on the
 * server when what reaches it is not what the browser sent: a WebSocket
 * request whose Upgrade header a proxy dropped, or a long-polling request
 * that a load balancer sent to an App server other than the one that
 * opened it. engine.io answers each with 400 and says why
 * (`connection_error`); the browser tries again, or falls back to
 * long-polling, and nobody hears about it. Each App server counts them by
 * why (Server/Utils/Realtime/RealtimeConnectionErrors), the counts add up
 * across App servers in Valkey, and the doctor says so when there are many.
 *
 * Pure, with no Node or browser APIs.
 */

export enum RealtimeConnectionErrorKind {
  /*
   * A WebSocket request without its Upgrade header: engine.io's "Bad
   * request", TRANSPORT_HANDSHAKE_ERROR. A proxy in front of OneUptime
   * does not pass WebSocket connections on.
   */
  UpgradeNotForwarded = "upgrade-not-forwarded",
  /*
   * "Session ID unknown": a long-polling request reached an App server that
   * did not open its session - no sticky routing across App servers - or
   * one that restarted since.
   */
  UnknownSession = "unknown-session",
  // "Transport unknown": a transport this server does not offer.
  UnknownTransport = "unknown-transport",
  // Every other "Bad request": a bad Origin header, a transport mismatch.
  BadRequest = "bad-request",
  // The rest: a handshake that is not a GET, a refusal, an old client.
  Other = "other",
}

// engine.io's error codes (Server.errors).
const UNKNOWN_TRANSPORT: number = 0;
const UNKNOWN_SID: number = 1;
const BAD_REQUEST: number = 3;

/*
 * The part of OneUptime live updates take, as a proxy in front of it is
 * set up for: Socket.IO's path (RealtimeRoute) is under it.
 */
export const REALTIME_PATH: string = "/realtime/";

// Over this many failed connections in the last hour, the doctor says so.
export const REALTIME_CONNECTION_ERRORS_WARN_COUNT: number = 100;

// How far back the count goes, in minutes.
export const REALTIME_CONNECTION_ERRORS_WINDOW_MINUTES: number = 60;

// The failed connections of the last hour, by why, every App server's added up.
export interface RealtimeConnectionErrorCounts {
  windowMinutes: number;
  total: number;
  byKind: Partial<Record<RealtimeConnectionErrorKind, number>>;
}

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

export default class RealtimeConnectionErrorsUtil {
  /*
   * Why engine.io refused a connection, from its `connection_error` event:
   * { code, message, context }. Anything it cannot read is Other.
   */
  public static getKind(event: unknown): RealtimeConnectionErrorKind {
    if (!isObject(event)) {
      return RealtimeConnectionErrorKind.Other;
    }

    const code: unknown = event["code"];
    const context: Record<string, unknown> = isObject(event["context"])
      ? event["context"]
      : {};

    if (code === UNKNOWN_TRANSPORT) {
      return RealtimeConnectionErrorKind.UnknownTransport;
    }

    if (code === UNKNOWN_SID) {
      return RealtimeConnectionErrorKind.UnknownSession;
    }

    if (code === BAD_REQUEST) {
      /*
       * engine.io names a WebSocket handshake that came without its Upgrade
       * TRANSPORT_HANDSHAKE_ERROR, with nothing else; the same name with an
       * `error` is a transport that failed to start, which is not a proxy's
       * doing.
       */
      return context["name"] === "TRANSPORT_HANDSHAKE_ERROR" &&
        context["error"] === undefined
        ? RealtimeConnectionErrorKind.UpgradeNotForwarded
        : RealtimeConnectionErrorKind.BadRequest;
    }

    return RealtimeConnectionErrorKind.Other;
  }

  // Each kind's count, as a count: a whole number, not below 0.
  public static readCount(value: unknown): number {
    const count: number =
      typeof value === "number" ? value : Number.parseInt(String(value), 10);

    return Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
  }

  // The counts of several App servers' windows, added up.
  public static add(
    counts: Array<Partial<Record<string, unknown>>>,
  ): RealtimeConnectionErrorCounts {
    const byKind: Partial<Record<RealtimeConnectionErrorKind, number>> = {};
    let total: number = 0;

    for (const each of counts) {
      for (const kind of Object.values(RealtimeConnectionErrorKind)) {
        const count: number = RealtimeConnectionErrorsUtil.readCount(
          each[kind],
        );

        if (count > 0) {
          byKind[kind] = (byKind[kind] || 0) + count;
          total += count;
        }
      }
    }

    return {
      windowMinutes: REALTIME_CONNECTION_ERRORS_WINDOW_MINUTES,
      total: total,
      byKind: byKind,
    };
  }

  /*
   * The kind behind most of them: what the doctor names as the cause. Null
   * when there are none.
   */
  public static getMostCommonKind(
    counts: RealtimeConnectionErrorCounts,
  ): RealtimeConnectionErrorKind | null {
    let mostCommon: RealtimeConnectionErrorKind | null = null;
    let mostCount: number = 0;

    for (const kind of Object.values(RealtimeConnectionErrorKind)) {
      const count: number = counts.byKind[kind] || 0;

      if (count > mostCount) {
        mostCommon = kind;
        mostCount = count;
      }
    }

    return mostCommon;
  }

  // Many enough that the doctor says so.
  public static isTooMany(
    counts: RealtimeConnectionErrorCounts | null | undefined,
  ): boolean {
    return Boolean(
      counts && counts.total > REALTIME_CONNECTION_ERRORS_WARN_COUNT,
    );
  }
}
