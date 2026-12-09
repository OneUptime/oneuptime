import GracefulShutdown from "./GracefulShutdown";
import { IncomingMessage, Server, ServerResponse } from "http";
import { Socket } from "net";

/*
 * CLOSING AN HTTP SERVER WITHIN A BOUND (#12921).
 *
 * server.close() stops new connections and then waits for every open one to
 * end. Three kinds never end by themselves: a keep-alive connection whose
 * request was running when the close began stays open after its response,
 * for the 75-second keepAliveTimeout; a page's realtime websocket; and a
 * request that runs long. One open dashboard tab held the HttpServer tier of
 * the shutdown for its whole 15 seconds, and the later tiers were killed
 * with it.
 *
 * Here the close answers what is still running with `Connection: close`,
 * closes each keep-alive connection as it goes idle, and gives the requests
 * still running HTTP_SERVER_DRAIN_MS to finish. Then every connection left
 * - a request still running, a websocket - is closed, and the requests cut
 * short are named in the shutdown's last line (GracefulShutdown.noteAbandoned).
 */
export const HTTP_SERVER_DRAIN_MS: number = 5_000;

// The most requests cut short the shutdown's last line names one by one.
const MAX_REQUESTS_NAMED: number = 3;

// The most of a request's path the line keeps.
const MAX_PATH_LENGTH: number = 80;

interface Tracked {
  sockets: Set<Socket>;
  responses: Map<ServerResponse, IncomingMessage>;
  closing: boolean;
}

const TRACKED: WeakMap<Server, Tracked> = new WeakMap<Server, Tracked>();

// "POST /api/incident": no query string, which may hold a token.
function describeRequest(request: IncomingMessage): string {
  const path: string = (request.url || "/").split("?")[0] || "/";

  return `${request.method || "GET"} ${
    path.length > MAX_PATH_LENGTH
      ? `${path.slice(0, MAX_PATH_LENGTH)}...`
      : path
  }`;
}

export default class HttpServerDrain {
  /*
   * Starts following a server's connections and requests. Call it once, as
   * the server is made, before it listens.
   */
  public static track(server: Server): void {
    if (TRACKED.has(server)) {
      return;
    }

    const tracked: Tracked = {
      sockets: new Set<Socket>(),
      responses: new Map<ServerResponse, IncomingMessage>(),
      closing: false,
    };

    TRACKED.set(server, tracked);

    server.on("connection", (socket: Socket) => {
      tracked.sockets.add(socket);
      socket.once("close", () => {
        tracked.sockets.delete(socket);
      });
    });

    server.on(
      "request",
      (request: IncomingMessage, response: ServerResponse) => {
        tracked.responses.set(response, request);

        if (tracked.closing) {
          HttpServerDrain.askToClose(response);
        }

        response.once("finish", () => {
          if (tracked.closing) {
            // Its connection is idle once the response is out.
            setTimeout(() => {
              server.closeIdleConnections();
            }, 0);
          }
        });

        response.once("close", () => {
          tracked.responses.delete(response);
        });
      },
    );
  }

  /*
   * Closes the server: settles once every connection has ended, and at the
   * latest about drainMs from now.
   */
  public static close(
    server: Server,
    drainMs: number = HTTP_SERVER_DRAIN_MS,
  ): Promise<void> {
    return new Promise<void>((resolve: () => void) => {
      if (!server.listening) {
        resolve();
        return;
      }

      const tracked: Tracked | undefined = TRACKED.get(server);

      if (tracked) {
        tracked.closing = true;

        for (const response of tracked.responses.keys()) {
          HttpServerDrain.askToClose(response);
        }
      }

      let cutTimer: ReturnType<typeof setTimeout> | null = null;

      server.close(() => {
        if (cutTimer) {
          clearTimeout(cutTimer);
        }

        resolve();
      });

      server.closeIdleConnections();

      cutTimer = setTimeout(() => {
        cutTimer = null;
        HttpServerDrain.cut(server, tracked, drainMs);
      }, drainMs);
    });
  }

  // A response not started yet closes its connection once it is sent.
  private static askToClose(response: ServerResponse): void {
    try {
      if (!response.headersSent) {
        response.setHeader("Connection", "close");
      }
    } catch {
      // A response that cannot take the header still ends at the cut.
    }
  }

  private static cut(
    server: Server,
    tracked: Tracked | undefined,
    drainMs: number,
  ): void {
    const cutShort: Array<IncomingMessage> = tracked
      ? [...tracked.responses.values()]
      : [];

    if (cutShort.length > 0) {
      const named: string = cutShort
        .slice(0, MAX_REQUESTS_NAMED)
        .map(describeRequest)
        .join(", ");
      const more: number = cutShort.length - MAX_REQUESTS_NAMED;

      GracefulShutdown.noteAbandoned(
        `${cutShort.length} HTTP request(s) still running after ${
          drainMs / 1000
        } s: ${named}${more > 0 ? ` and ${more} more` : ""}`,
      );
    }

    server.closeAllConnections();

    // Websockets: Node no longer counts them among the server's connections.
    for (const socket of tracked?.sockets || []) {
      socket.destroy();
    }
  }
}
