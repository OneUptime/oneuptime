import {
  LIVE_UPDATES_CHECK_CONNECT_TIMEOUT_MS,
  LIVE_UPDATES_CHECK_HOLD_MS,
  LiveUpdatesCheckOutcome,
  LiveUpdatesCheckResult,
} from "../../Types/InstallationHealth/LiveUpdatesCheck";
import { RealtimeConnectionOptions } from "./RealtimeConnectionOptions";
import SocketIO from "socket.io-client";

/*
 * A LIVE UPDATES CONNECTION OF ITS OWN, FROM THIS BROWSER (#12776).
 *
 * Opens a Socket.IO connection to where every page opens its live updates
 * (Realtime, RealtimeConnectionOptions), over a WebSocket only, and holds it
 * open (Types/InstallationHealth/LiveUpdatesCheck says why). When it does
 * not open, a second connection tries long-polling. Each is a connection of
 * its own (forceNew), never the page's: it reconnects never, emits nothing,
 * joins no room, and is closed when the test ends or is cancelled.
 */

// A page's own live updates connection's options (RealtimeConnectionOptions).
export type LiveUpdatesCheckSocketOptions = RealtimeConnectionOptions;

// The part of a Socket.IO client socket the test uses.
export interface LiveUpdatesCheckSocket {
  on(event: string, listener: (...args: Array<unknown>) => void): unknown;
  disconnect(): unknown;
}

export interface LiveUpdatesCheckOptions {
  // Where pages open their live updates: HTTP_PROTOCOL://HOST.
  url: string;
  // Socket.IO's path: RealtimeRoute.
  path: string;
  holdForMs?: number | undefined;
  connectTimeoutMs?: number | undefined;
  // Opens a socket: Socket.IO's, unless a test gives its own.
  open?:
    | ((
        url: string,
        options: LiveUpdatesCheckSocketOptions,
      ) => LiveUpdatesCheckSocket)
    | undefined;
  now?: (() => number) | undefined;
}

export interface LiveUpdatesCheck {
  // What it found; null once cancelled.
  result: Promise<LiveUpdatesCheckResult | null>;
  cancel: () => void;
}

// How one connection went.
interface Attempt {
  opened: boolean;
  openedInMs: number | null;
  closedAfterMs: number | null;
  reason: string | null;
}

// A little longer than Socket.IO's own timeout: for a socket that says nothing at all.
const SILENCE_GRACE_MS: number = 2000;

const reasonOf: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (value instanceof Error) {
    return value.message || value.name || null;
  }

  return typeof value === "string" && value ? value : null;
};

const openSocket: (
  url: string,
  options: LiveUpdatesCheckSocketOptions,
) => LiveUpdatesCheckSocket = (
  url: string,
  options: LiveUpdatesCheckSocketOptions,
): LiveUpdatesCheckSocket => {
  return SocketIO(url, options) as unknown as LiveUpdatesCheckSocket;
};

export const runLiveUpdatesCheck: (
  options: LiveUpdatesCheckOptions,
) => LiveUpdatesCheck = (
  options: LiveUpdatesCheckOptions,
): LiveUpdatesCheck => {
  const open: (
    url: string,
    options: LiveUpdatesCheckSocketOptions,
  ) => LiveUpdatesCheckSocket = options.open || openSocket;
  const now: () => number =
    options.now ||
    ((): number => {
      return Date.now();
    });
  const holdForMs: number = options.holdForMs ?? LIVE_UPDATES_CHECK_HOLD_MS;
  const connectTimeoutMs: number =
    options.connectTimeoutMs ?? LIVE_UPDATES_CHECK_CONNECT_TIMEOUT_MS;
  const address: string = `${options.url.replace(/\/+$/, "")}${options.path}`;

  let isCancelled: boolean = false;
  let stopCurrent: (() => void) | null = null;

  const attempt: (
    transport: "websocket" | "polling",
    holdFor: number,
  ) => Promise<Attempt> = (
    transport: "websocket" | "polling",
    holdFor: number,
  ): Promise<Attempt> => {
    return new Promise<Attempt>((resolve: (value: Attempt) => void) => {
      const startedAt: number = now();
      let openedAt: number | null = null;
      let isSettled: boolean = false;
      let socket: LiveUpdatesCheckSocket | null = null;
      let holdTimer: ReturnType<typeof setTimeout> | null = null;
      let silenceTimer: ReturnType<typeof setTimeout> | null = null;

      const settle: (result: Attempt) => void = (result: Attempt): void => {
        if (isSettled) {
          return;
        }

        isSettled = true;
        stopCurrent = null;

        if (holdTimer) {
          clearTimeout(holdTimer);
        }

        if (silenceTimer) {
          clearTimeout(silenceTimer);
        }

        try {
          socket?.disconnect();
        } catch {
          // Closing is best effort: the socket never reconnects.
        }

        resolve(result);
      };

      const failed: (reason: string | null) => Attempt = (
        reason: string | null,
      ): Attempt => {
        return {
          opened: false,
          openedInMs: null,
          closedAfterMs: null,
          reason: reason,
        };
      };

      stopCurrent = (): void => {
        settle(failed("cancelled"));
      };

      try {
        socket = open(options.url, {
          path: options.path,
          transports: [transport],
          tryAllTransports: false,
          reconnection: false,
          forceNew: true,
          multiplex: false,
          timeout: connectTimeoutMs,
        });
      } catch (err) {
        settle(failed(reasonOf(err)));
        return;
      }

      silenceTimer = setTimeout((): void => {
        if (openedAt === null) {
          settle(failed("timeout"));
        }
      }, connectTimeoutMs + SILENCE_GRACE_MS);

      socket.on("connect", (): void => {
        if (isSettled || openedAt !== null) {
          return;
        }

        openedAt = now();

        if (silenceTimer) {
          clearTimeout(silenceTimer);
          silenceTimer = null;
        }

        const opened: Attempt = {
          opened: true,
          openedInMs: Math.max(0, openedAt - startedAt),
          closedAfterMs: null,
          reason: null,
        };

        if (holdFor <= 0) {
          settle(opened);
          return;
        }

        holdTimer = setTimeout((): void => {
          settle(opened);
        }, holdFor);
      });

      socket.on("connect_error", (err: unknown): void => {
        if (openedAt === null) {
          settle(failed(reasonOf(err)));
        }
      });

      socket.on("disconnect", (reason: unknown): void => {
        if (openedAt === null) {
          settle(failed(reasonOf(reason)));
          return;
        }

        /*
         * Closed only once the hold was over - its timer came late, in a
         * tab in the background or on a computer that slept - is a
         * connection that stayed open.
         */
        const openForMs: number = Math.max(0, now() - openedAt);
        const isCutOff: boolean = openForMs < holdFor;

        settle({
          opened: true,
          openedInMs: Math.max(0, openedAt - startedAt),
          closedAfterMs: isCutOff ? openForMs : null,
          reason: isCutOff ? reasonOf(reason) : null,
        });
      });
    });
  };

  const run: () => Promise<LiveUpdatesCheckResult | null> =
    async (): Promise<LiveUpdatesCheckResult | null> => {
      const webSocket: Attempt = await attempt("websocket", holdForMs);

      if (isCancelled) {
        return null;
      }

      if (webSocket.opened) {
        return {
          outcome:
            webSocket.closedAfterMs === null
              ? LiveUpdatesCheckOutcome.Working
              : LiveUpdatesCheckOutcome.CutOff,
          address: address,
          firstMessageInMs: webSocket.openedInMs,
          closedAfterMs: webSocket.closedAfterMs,
          reason: webSocket.reason,
        };
      }

      const polling: Attempt = await attempt("polling", 0);

      if (isCancelled) {
        return null;
      }

      return {
        outcome: polling.opened
          ? LiveUpdatesCheckOutcome.WebSocketBlocked
          : LiveUpdatesCheckOutcome.Unreachable,
        address: address,
        firstMessageInMs: null,
        closedAfterMs: null,
        reason: webSocket.reason,
      };
    };

  return {
    result: run(),
    cancel: (): void => {
      isCancelled = true;
      stopCurrent?.();
    },
  };
};
