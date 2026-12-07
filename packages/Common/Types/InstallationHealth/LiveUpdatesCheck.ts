import InstallationHealthUtil, {
  INSTALLATION_HEALTH_SECONDS,
  INSTALLATION_HEALTH_WORDS,
  InstallationHealthFinding,
  InstallationHealthFindingId,
  InstallationHealthLevel,
} from "./InstallationHealth";
import { REALTIME_PATH } from "../Realtime/RealtimeConnectionErrors";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";

/*
 * LIVE UPDATES, TESTED FROM THE ADMIN'S BROWSER (#12776).
 *
 * A page's live updates are a Socket.IO connection to /realtime/socket: a
 * WebSocket, or long-polling where a WebSocket cannot open. Both depend on
 * every proxy between the browser and OneUptime: one that does not pass on
 * the Upgrade header stops WebSockets, one that closes connections that
 * stay open cuts them, and the server never hears of either.
 *
 * So the OneUptime Health page opens a connection of its own, as every page
 * does, to the same address, over a WebSocket only
 * (Common/UI/Utils/LiveUpdatesCheck): whether it opens, how long the
 * server's first message takes, and whether it stays open for
 * LIVE_UPDATES_CHECK_HOLD_MS - longer than the 60 seconds after which many
 * proxies close an idle connection. When the WebSocket does not open, it
 * tries long-polling, to tell a proxy that stops WebSockets from one that
 * does not pass live updates on at all. The connection asks for nothing:
 * it joins no room and starts no session.
 *
 * What went wrong is a finding on What needs attention; a connection that
 * opened and stayed open is none.
 *
 * Pure, with no Node or browser APIs.
 */

export enum LiveUpdatesCheckOutcome {
  // The WebSocket opened and stayed open: nothing to say.
  Working = "working",
  // The WebSocket did not open; long-polling did.
  WebSocketBlocked = "websocket-blocked",
  // The WebSocket opened, and something closed it before the hold ended.
  CutOff = "cut-off",
  // Neither a WebSocket nor long-polling opened.
  Unreachable = "unreachable",
}

// How long the test connection is held open: past 60 seconds.
export const LIVE_UPDATES_CHECK_HOLD_MS: number = 70 * 1000;

// How long each connection may take to open.
export const LIVE_UPDATES_CHECK_CONNECT_TIMEOUT_MS: number = 10 * 1000;

export interface LiveUpdatesCheckResult {
  outcome: LiveUpdatesCheckOutcome;
  // Where it connected: "https://oneuptime.example.com/realtime/socket".
  address: string;
  // How long the server's first message took over the WebSocket; null when none came.
  firstMessageInMs: number | null;
  // How long the WebSocket stayed open before it was closed; null when it was not.
  closedAfterMs: number | null;
  // Socket.IO's reason, in its words: "websocket error", "transport close".
  reason: string | null;
}

export default class LiveUpdatesCheckUtil {
  /*
   * What the test found, as What needs attention says it, with the guide to
   * the proxy of this install (installKind, the page's own): Docker
   * Compose's reverse proxy, or the ingress controller on Kubernetes.
   */
  public static getFindings(
    result: LiveUpdatesCheckResult | null,
    installKind?: ServerInstallKind | null | undefined,
  ): Array<InstallationHealthFinding> {
    if (!result) {
      return [];
    }

    const finding: (
      id: InstallationHealthFindingId,
      data?: {
        values?: Record<string, string> | undefined;
        seconds?: number | undefined;
      },
    ) => InstallationHealthFinding = (
      id: InstallationHealthFindingId,
      data?: {
        values?: Record<string, string> | undefined;
        seconds?: number | undefined;
      },
    ): InstallationHealthFinding => {
      const words: { title: string; words: string; fix: string } =
        INSTALLATION_HEALTH_WORDS[id];

      return InstallationHealthUtil.finding({
        id: id,
        level: InstallationHealthLevel.Warn,
        title: words.title,
        words: words.words,
        fix: words.fix,
        values: { path: REALTIME_PATH, ...(data?.values || {}) },
        plurals:
          data?.seconds !== undefined
            ? {
                duration: {
                  count: data.seconds,
                  ...INSTALLATION_HEALTH_SECONDS,
                },
              }
            : undefined,
        guidePath: InstallationHealthUtil.getGuide(id, installKind),
      });
    };

    switch (result.outcome) {
      case LiveUpdatesCheckOutcome.WebSocketBlocked:
        return [
          finding(InstallationHealthFindingId.LiveUpdatesWebSocketBlocked),
        ];
      case LiveUpdatesCheckOutcome.CutOff:
        return [
          finding(InstallationHealthFindingId.LiveUpdatesCutOff, {
            seconds: Math.max(
              1,
              Math.round((result.closedAfterMs || 0) / 1000),
            ),
          }),
        ];
      case LiveUpdatesCheckOutcome.Unreachable:
        return [
          finding(InstallationHealthFindingId.LiveUpdatesUnreachable, {
            values: { address: result.address },
          }),
        ];
      default:
        return [];
    }
  }
}
