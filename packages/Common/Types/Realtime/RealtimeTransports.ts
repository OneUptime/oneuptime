/*
 * WHICH WAY PAGES' LIVE UPDATES CONNECT (#12976).
 *
 * A page opens its live updates connection (Socket.IO, over engine.io) on
 * WebSocket first, and falls back to long-polling when that fails
 * (RealtimeConnectionOptions): a proxy in front of OneUptime that does not
 * pass the Upgrade header on leaves every page on long-polling, which is
 * slower and needs each page's requests to reach the same App server -
 * and nobody notices, because the pages still update. Each App server
 * counts the connections it accepts by the transport they opened on, and
 * those that upgraded to WebSocket afterwards
 * (Server/Utils/Realtime/RealtimeTransports), the counts add up across App
 * servers in Valkey, and OneUptime Health says so when a whole day's
 * connections never had a WebSocket: "A proxy in front of OneUptime blocks
 * WebSockets". One WebSocket connection clears it.
 *
 * Pure, with no Node or browser APIs.
 */

export enum RealtimeTransport {
  WebSocket = "websocket",
  Polling = "polling",
  // A long-polling connection that moved to WebSocket afterwards.
  Upgraded = "upgraded",
}

// How far back the counts go: a day.
export const REALTIME_TRANSPORTS_WINDOW_HOURS: number = 24;

/*
 * Fewer long-polling connections than this in a day say nothing: a page or
 * two, a browser extension that blocks WebSocket, a network that does.
 */
export const REALTIME_TRANSPORTS_MIN_CONNECTIONS: number = 5;

// The connections of the last day, every App server's added up.
export interface RealtimeTransportCounts {
  windowHours: number;
  // Connections that opened on WebSocket.
  websocket: number;
  // Connections that opened on long-polling.
  polling: number;
  // Of those, the ones that upgraded to WebSocket afterwards.
  upgraded: number;
  /*
   * Since when the App servers have counted, as an ISO date: a day of
   * long-polling is a day only once they have counted for one. Null when
   * nothing was counted.
   */
  countingSince: string | null;
  // How many whole hours they have counted for, when it was read.
  countedHours: number;
}

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

export default class RealtimeTransportsUtil {
  /*
   * Hourly counts, as Valkey holds them - { websocket: "3", polling: "12" }
   * - added up. Whatever is not a count is left out.
   */
  public static add(
    windows: Array<Record<string, unknown>>,
    countingSince: string | null,
    now: number,
  ): RealtimeTransportCounts {
    const since: number = countingSince ? Date.parse(countingSince) : NaN;
    const counts: RealtimeTransportCounts = {
      windowHours: REALTIME_TRANSPORTS_WINDOW_HOURS,
      websocket: 0,
      polling: 0,
      upgraded: 0,
      countingSince: Number.isFinite(since) ? countingSince : null,
      countedHours: Number.isFinite(since)
        ? Math.max(0, Math.floor((now - since) / (60 * 60 * 1000)))
        : 0,
    };

    for (const window of windows) {
      if (!isObject(window)) {
        continue;
      }

      for (const transport of Object.values(RealtimeTransport)) {
        const value: number = Number(window[transport]);

        if (Number.isFinite(value) && value > 0) {
          counts[transport] += Math.floor(value);
        }
      }
    }

    return counts;
  }

  /*
   * Whether a whole day of connections never had a WebSocket: the App
   * servers have counted for a day, at least
   * REALTIME_TRANSPORTS_MIN_CONNECTIONS opened on long-polling, and none
   * opened on WebSocket or upgraded to it.
   */
  public static isLongPollingOnly(
    counts: RealtimeTransportCounts | null | undefined,
  ): boolean {
    if (!counts) {
      return false;
    }

    return (
      counts.countedHours >= counts.windowHours &&
      counts.polling >= REALTIME_TRANSPORTS_MIN_CONNECTIONS &&
      counts.websocket === 0 &&
      counts.upgraded === 0
    );
  }
}
