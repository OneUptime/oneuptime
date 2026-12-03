/**
 * @jest-environment-options {"customExportConditions": ["node", "node-addons"]}
 */
import { RealtimeRoute } from "../../../ServiceRoute";
import {
  getRealtimeConnectionOptions,
  RealtimeConnectionOptions,
} from "../../../UI/Utils/RealtimeConnectionOptions";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  test,
} from "@jest/globals";
import http from "http";
import net, { AddressInfo } from "net";
import { Server as SocketIOServer, Socket as ServerSocket } from "socket.io";
import { io as connectTo, Socket as ClientSocket } from "socket.io-client";

/*
 * A PAGE'S LIVE CONNECTION, ACROSS SEVERAL APP SERVERS (#12173).
 *
 * Each App server holds the engine.io sessions of the pages connected to
 * it: its cluster adapter shares rooms and events, not sessions. The
 * ingress sends each request on to any App server - nginx takes whichever
 * pooled connection is free, and kube-proxy held each to some pod - so a
 * connection that takes several requests, as socket.io's default does
 * (HTTP long-polling first, a WebSocket later), fails whenever one of them
 * reaches an App server that did not open it.
 *
 * Here three App servers - socket.io servers on the realtime route, as
 * Server/Infrastructure/SocketIO makes them - stand behind an ingress that
 * sends every request to one of them, drawn at random, and pages connect
 * through it as the Dashboard's Realtime connects: a real socket.io client
 * each, with the same options, trying once.
 *
 * The suite runs in Common's jsdom (its jest.setup.ts needs a window), with
 * packages resolved as Node resolves them (the docblock at the top): the
 * client's WebSocket and long-polling transports, and the servers'
 * WebSocket engine, are then Node's, which open real connections, where
 * jsdom's resolution would load `ws`'s browser stub.
 */

const APP_SERVER_NAMES: Array<string> = ["app-1", "app-2", "app-3"];

// How long a page waits for its first attempt to end, either way.
const FIRST_ATTEMPT_TIMEOUT_MS: number = 10_000;

// How long a page waits for an App server to answer what it asked.
const ANSWER_TIMEOUT_MS: number = 5_000;

interface AppServer {
  name: string;
  port: number;
  // Why the App server refused requests: "Session ID unknown", ...
  refusals: Array<string>;
  stop: () => Promise<void>;
}

type StartAppServerFunction = (name: string) => Promise<AppServer>;

const startAppServer: StartAppServerFunction = async (
  name: string,
): Promise<AppServer> => {
  const server: http.Server = http.createServer();
  const io: SocketIOServer = new SocketIOServer(server, {
    path: RealtimeRoute.toString(),
  });
  const refusals: Array<string> = [];

  io.engine.on("connection_error", (error: { message: string }): void => {
    refusals.push(error.message);
  });

  // A page asks which App server holds its connection.
  io.on("connection", (socket: ServerSocket): void => {
    socket.on("which", (answer: (appServer: string) => void): void => {
      answer(name);
    });
  });

  await new Promise<void>((resolve: () => void): void => {
    server.listen(0, "127.0.0.1", resolve);
  });

  return {
    name: name,
    port: (server.address() as AddressInfo).port,
    refusals: refusals,
    /*
     * io.close() ends every session at once. A disconnectSockets() before
     * it would leave a long-polling session whose page is gone closing on
     * its own, waiting for a poll that never comes, and holding the
     * process for its 45 s heartbeat.
     */
    stop: async (): Promise<void> => {
      await new Promise<void>((resolve: () => void): void => {
        void io.close((): void => {
          resolve();
        });
      });
    },
  };
};

interface IngressRequest {
  // The page that sent it, as the test's own query parameter names it.
  page: string | null;
  isUpgrade: boolean;
  // The App server it went on to, by its place in the list.
  appServer: number;
}

interface Ingress {
  url: string;
  requestsOf: (page: number) => Array<IngressRequest>;
  stop: () => Promise<void>;
}

type StartIngressFunction = (data: {
  appServers: Array<AppServer>;
  // The App server a request goes on to.
  pick: () => number;
  // A network that blocks WebSockets: it refuses every upgrade.
  refusesWebSockets?: boolean;
}) => Promise<Ingress>;

/*
 * The ingress, as far as a page's connection can tell: every request,
 * upgrades included, goes on to the App server `pick` names, on a
 * connection of its own, so nothing keeps a page's requests together.
 */
const startIngress: StartIngressFunction = async (data: {
  appServers: Array<AppServer>;
  pick: () => number;
  refusesWebSockets?: boolean;
}): Promise<Ingress> => {
  const requests: Array<IngressRequest> = [];
  const upgraded: Set<net.Socket> = new Set<net.Socket>();

  const sendOn: (
    request: http.IncomingMessage,
    isUpgrade: boolean,
  ) => number = (request: http.IncomingMessage, isUpgrade: boolean): number => {
    const appServer: number = data.pick();

    requests.push({
      page: new URL(request.url || "/", "http://ingress").searchParams.get(
        "page",
      ),
      isUpgrade: isUpgrade,
      appServer: appServer,
    });

    return appServer;
  };

  const server: http.Server = http.createServer(
    (request: http.IncomingMessage, response: http.ServerResponse): void => {
      const appServer: number = sendOn(request, false);
      const forwarded: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port: data.appServers[appServer]!.port,
          method: request.method,
          path: request.url,
          headers: request.headers,
          agent: false,
        },
        (answer: http.IncomingMessage): void => {
          response.writeHead(answer.statusCode || 502, answer.headers);
          answer.pipe(response);
        },
      );

      forwarded.on("error", (): void => {
        response.destroy();
      });
      request.pipe(forwarded);
    },
  );

  server.on(
    "upgrade",
    (request: http.IncomingMessage, socket: net.Socket, head: Buffer): void => {
      const appServer: number = sendOn(request, true);

      upgraded.add(socket);
      socket.on("error", (): void => {
        socket.destroy();
      });
      socket.on("close", (): void => {
        upgraded.delete(socket);
      });

      if (data.refusesWebSockets) {
        socket.end(
          "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        return;
      }

      const upstream: net.Socket = net.connect(
        data.appServers[appServer]!.port,
        "127.0.0.1",
        (): void => {
          const lines: Array<string> = [
            `${request.method} ${request.url} HTTP/1.1`,
          ];

          for (
            let index: number = 0;
            index < request.rawHeaders.length;
            index += 2
          ) {
            lines.push(
              `${request.rawHeaders[index]}: ${request.rawHeaders[index + 1]}`,
            );
          }

          upstream.write(`${lines.join("\r\n")}\r\n\r\n`);
          upstream.write(head);
          upstream.pipe(socket);
          socket.pipe(upstream);
        },
      );

      upgraded.add(upstream);
      upstream.on("error", (): void => {
        upstream.destroy();
      });
      upstream.on("close", (): void => {
        upgraded.delete(upstream);
        socket.destroy();
      });
      socket.on("close", (): void => {
        upstream.destroy();
      });
    },
  );

  await new Promise<void>((resolve: () => void): void => {
    server.listen(0, "127.0.0.1", resolve);
  });

  return {
    url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    requestsOf: (page: number): Array<IngressRequest> => {
      return requests.filter((request: IngressRequest): boolean => {
        return request.page === String(page);
      });
    },
    stop: async (): Promise<void> => {
      for (const socket of upgraded) {
        socket.destroy();
      }

      server.closeAllConnections();

      await new Promise<void>((resolve: () => void): void => {
        server.close((): void => {
          resolve();
        });
      });
    },
  };
};

interface Page {
  socket: ClientSocket;
  // Why the first attempt failed, or null when it connected.
  failure: string | null;
}

type OpenPageFunction = (
  ingress: Ingress,
  page: number,
  options: RealtimeConnectionOptions,
) => Promise<Page>;

/*
 * A page connecting through the ingress with `options`, once: a page that
 * would have to try again failed its first attempt. Each page is its own
 * connection (forceNew), as each tab is, and names itself in a query
 * parameter only so the ingress can tell whose requests are whose.
 */
const openPage: OpenPageFunction = (
  ingress: Ingress,
  page: number,
  options: RealtimeConnectionOptions,
): Promise<Page> => {
  return new Promise<Page>((resolve: (opened: Page) => void): void => {
    const socket: ClientSocket = connectTo(ingress.url, {
      ...options,
      forceNew: true,
      reconnection: false,
      query: { page: String(page) },
    });

    const timer: ReturnType<typeof setTimeout> = setTimeout((): void => {
      resolve({ socket: socket, failure: "no answer" });
    }, FIRST_ATTEMPT_TIMEOUT_MS);

    socket.once("connect", (): void => {
      clearTimeout(timer);
      resolve({ socket: socket, failure: null });
    });

    socket.once("connect_error", (error: Error): void => {
      clearTimeout(timer);
      resolve({ socket: socket, failure: error.message });
    });
  });
};

type AskWhichFunction = (page: Page) => Promise<string>;

// Which App server holds a page's connection, as that App server answers.
const askWhich: AskWhichFunction = async (page: Page): Promise<string> => {
  return (await page.socket
    .timeout(ANSWER_TIMEOUT_MS)
    .emitWithAck("which")) as string;
};

type TransportOfFunction = (page: Page) => string;

const transportOf: TransportOfFunction = (page: Page): string => {
  return page.socket.io.engine.transport.name;
};

describe("a page's live connection, across three App servers behind an ingress that keeps no page on one", () => {
  let appServers: Array<AppServer> = [];
  let ingress: Ingress | null = null;
  let pages: Array<Page> = [];

  beforeAll(async () => {
    appServers = await Promise.all(APP_SERVER_NAMES.map(startAppServer));
  });

  afterEach(async () => {
    for (const page of pages) {
      page.socket.close();
    }

    pages = [];
    await ingress?.stop();
    ingress = null;

    for (const appServer of appServers) {
      appServer.refusals.length = 0;
    }
  });

  afterAll(async () => {
    await Promise.all(
      appServers.map((appServer: AppServer): Promise<void> => {
        return appServer.stop();
      }),
    );
  });

  test("100 of 100 pages connect at their first attempt, each with one request - its WebSocket's upgrade - and each connection holds", async () => {
    const random: SeededRandom = seededRandom(12173);
    const through: Ingress = await startIngress({
      appServers: appServers,
      pick: (): number => {
        return random(appServers.length);
      },
    });
    ingress = through;

    pages = await Promise.all(
      Array.from({ length: 100 }, (_: unknown, page: number): Promise<Page> => {
        return openPage(through, page, getRealtimeConnectionOptions());
      }),
    );

    expect(
      pages
        .map((page: Page): string | null => {
          return page.failure;
        })
        .filter((failure: string | null): boolean => {
          return failure !== null;
        }),
    ).toEqual([]);

    pages.forEach((page: Page, index: number): void => {
      expect(
        through.requestsOf(index).map((request: IngressRequest): boolean => {
          return request.isUpgrade;
        }),
      ).toEqual([true]);
      expect(transportOf(page)).toBe("websocket");
    });

    // Each connection holds: the App server its upgrade reached answers it.
    const answered: Array<string> = await Promise.all(pages.map(askWhich));

    answered.forEach((appServer: string, index: number): void => {
      expect(appServer).toBe(
        appServers[through.requestsOf(index)[0]!.appServer]!.name,
      );
    });

    // Nothing kept the pages on one App server: all three hold some.
    expect(new Set(answered).size).toBe(APP_SERVER_NAMES.length);

    expect(
      appServers.flatMap((appServer: AppServer): Array<string> => {
        return appServer.refusals;
      }),
    ).toEqual([]);
  });

  test("socket.io's default - long-polling first, a WebSocket later - is what failed: most first attempts reach an App server that does not know their session", async () => {
    const random: SeededRandom = seededRandom(12173);
    const through: Ingress = await startIngress({
      appServers: appServers,
      pick: (): number => {
        return random(appServers.length);
      },
    });
    ingress = through;

    // One page at a time, as pages load, with what the page connected with before.
    for (let page: number = 0; page < 30; page++) {
      pages.push(
        await openPage(through, page, { path: RealtimeRoute.toString() }),
      );
    }

    const failed: Array<Page> = pages.filter((page: Page): boolean => {
      return page.failure !== null;
    });

    expect(failed.length).toBeGreaterThan(pages.length / 2);
    expect(
      appServers.flatMap((appServer: AppServer): Array<string> => {
        return appServer.refusals;
      }),
    ).toContain("Session ID unknown");

    // Even a page that did connect took more than one request.
    pages.forEach((_: Page, index: number): void => {
      expect(through.requestsOf(index).length).toBeGreaterThan(1);
    });
  });

  test("on a network that blocks WebSockets, a page still connects at its first attempt, over long-polling, to an App server that gets all its requests", async () => {
    const through: Ingress = await startIngress({
      appServers: [appServers[0]!],
      pick: (): number => {
        return 0;
      },
      refusesWebSockets: true,
    });
    ingress = through;

    const page: Page = await openPage(
      through,
      0,
      getRealtimeConnectionOptions(),
    );
    pages.push(page);

    expect(page.failure).toBeNull();
    expect(transportOf(page)).toBe("polling");

    // It tried a WebSocket first, then long-polling at once: no second attempt.
    expect(through.requestsOf(0)[0]!.isUpgrade).toBe(true);
    expect(await askWhich(page)).toBe("app-1");

    // Without the fallback, that page would have had no live updates.
    const websocketOnly: Page = await openPage(through, 1, {
      path: RealtimeRoute.toString(),
      transports: ["websocket"],
    });
    pages.push(websocketOnly);

    expect(websocketOnly.failure).not.toBeNull();
  });

  test("renewing the session - a disconnect, then a connect, as Realtime renews it - takes one request again, each time", async () => {
    const random: SeededRandom = seededRandom(12174);
    const through: Ingress = await startIngress({
      appServers: appServers,
      pick: (): number => {
        return random(appServers.length);
      },
    });
    ingress = through;

    const page: Page = await openPage(
      through,
      0,
      getRealtimeConnectionOptions(),
    );
    pages.push(page);

    expect(page.failure).toBeNull();

    const renewals: number = 10;

    for (let renewal: number = 0; renewal < renewals; renewal++) {
      page.socket.disconnect();

      await new Promise<void>(
        (resolve: () => void, reject: (error: Error) => void): void => {
          page.socket.once("connect", (): void => {
            resolve();
          });
          page.socket.once("connect_error", (error: Error): void => {
            reject(error);
          });
          page.socket.connect();
        },
      );

      expect(await askWhich(page)).toBe(
        appServers[through.requestsOf(0)[renewal + 1]!.appServer]!.name,
      );
    }

    expect(
      through.requestsOf(0).map((request: IngressRequest): boolean => {
        return request.isUpgrade;
      }),
    ).toEqual(new Array<boolean>(renewals + 1).fill(true));
  });
});
