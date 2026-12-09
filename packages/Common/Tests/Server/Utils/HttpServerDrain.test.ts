import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import http, { IncomingMessage, Server, ServerResponse } from "http";
import { AddressInfo, Socket } from "net";
import timers from "timers";
import GracefulShutdown from "../../../Server/Utils/GracefulShutdown";
import HttpServerDrain from "../../../Server/Utils/HttpServerDrain";

/*
 * #12921: the HttpServer tier of the shutdown waited for every open
 * connection. A keep-alive connection whose request was running when the
 * close began stayed open after its response (for the 75-second
 * keepAliveTimeout), and a page's websocket never closed, so one open
 * dashboard tab held the tier for its whole 15 seconds. HttpServerDrain
 * closes within a bound: answered requests close their connections, and
 * what is left after the drain is cut, the requests among it named.
 *
 * Real servers on real sockets. Common's jest environment is jsdom, whose
 * timers are a browser shim; the suite uses Node's for the duration.
 */

jest.mock("../../../Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

type RequestHandler = (
  request: IncomingMessage,
  response: ServerResponse,
) => void;

let servers: Array<Server> = [];
let agents: Array<http.Agent> = [];
let noteAbandoned: SpyInstance<(description: string) => void>;
let jsdomSetTimeout: typeof globalThis.setTimeout;
let jsdomClearTimeout: typeof globalThis.clearTimeout;

async function startServer(handler: RequestHandler): Promise<{
  server: Server;
  port: number;
}> {
  const server: Server = http.createServer(handler);
  server.keepAliveTimeout = 75_000;
  HttpServerDrain.track(server);
  servers.push(server);

  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  return { server, port: (server.address() as AddressInfo).port };
}

function keepAliveAgent(): http.Agent {
  const agent: http.Agent = new http.Agent({ keepAlive: true });
  agents.push(agent);
  return agent;
}

function get(data: {
  port: number;
  path: string;
  agent: http.Agent;
}): Promise<{ status: number; connection: string | undefined }> {
  return new Promise(
    (
      resolve: (value: {
        status: number;
        connection: string | undefined;
      }) => void,
      reject: (error: Error) => void,
    ) => {
      http
        .get(
          {
            host: "127.0.0.1",
            port: data.port,
            path: data.path,
            agent: data.agent,
          },
          (response: IncomingMessage) => {
            response.resume();
            response.on("end", () => {
              resolve({
                status: response.statusCode || 0,
                connection: response.headers.connection,
              });
            });
          },
        )
        .on("error", reject);
    },
  );
}

function wait(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

async function timed(promise: Promise<void>): Promise<number> {
  const startedAt: number = Date.now();
  await promise;
  return Date.now() - startedAt;
}

describe("HttpServerDrain.close", () => {
  beforeEach(() => {
    jsdomSetTimeout = globalThis.setTimeout;
    jsdomClearTimeout = globalThis.clearTimeout;
    globalThis.setTimeout = timers.setTimeout as typeof globalThis.setTimeout;
    globalThis.clearTimeout =
      timers.clearTimeout as typeof globalThis.clearTimeout;

    noteAbandoned = jest
      .spyOn(GracefulShutdown, "noteAbandoned")
      .mockImplementation((): void => {
        return undefined;
      });
  });

  afterEach(async () => {
    noteAbandoned.mockRestore();

    for (const agent of agents) {
      agent.destroy();
    }

    for (const server of servers) {
      server.closeAllConnections();

      if (server.listening) {
        await new Promise<void>((resolve: () => void) => {
          server.close(() => {
            resolve();
          });
        });
      }
    }

    servers = [];
    agents = [];
    globalThis.setTimeout = jsdomSetTimeout;
    globalThis.clearTimeout = jsdomClearTimeout;
  });

  test("a request running as the close begins is answered with Connection: close, and the server closes once it is out", async () => {
    const { server, port } = await startServer(
      (_request: IncomingMessage, response: ServerResponse) => {
        setTimeout(() => {
          response.end("done");
        }, 200);
      },
    );

    const answer: Promise<{ status: number; connection: string | undefined }> =
      get({ port, path: "/api/slow", agent: keepAliveAgent() });

    await wait(50);

    const tookMs: number = await timed(HttpServerDrain.close(server, 5_000));

    await expect(answer).resolves.toEqual({ status: 200, connection: "close" });
    // Not the 5-second drain, nor the 75-second keep-alive.
    expect(tookMs).toBeLessThan(1_000);
    expect(noteAbandoned).not.toHaveBeenCalled();
  });

  test("an idle keep-alive connection does not hold the close", async () => {
    const { server, port } = await startServer(
      (_request: IncomingMessage, response: ServerResponse) => {
        response.end("ok");
      },
    );

    await expect(
      get({ port, path: "/", agent: keepAliveAgent() }),
    ).resolves.toEqual({ status: 200, connection: "keep-alive" });

    const tookMs: number = await timed(HttpServerDrain.close(server, 5_000));

    expect(tookMs).toBeLessThan(500);
  });

  test("a websocket and a request that runs long are cut after the drain, and the request is named in the shutdown's last line", async () => {
    const { server, port } = await startServer(
      (_request: IncomingMessage, _response: ServerResponse) => {
        // Never answers.
      },
    );

    // A page's realtime websocket: an upgraded connection Node no longer counts.
    server.on("upgrade", (_request: IncomingMessage, socket: Socket) => {
      socket.write(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
      );
    });

    const upgraded: Socket = await new Promise<Socket>(
      (resolve: (socket: Socket) => void) => {
        http
          .request({
            host: "127.0.0.1",
            port,
            path: "/realtime/socket",
            headers: { Connection: "Upgrade", Upgrade: "websocket" },
          })
          .on("upgrade", (_response: IncomingMessage, socket: Socket) => {
            resolve(socket);
          })
          .end();
      },
    );
    const websocketClosed: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        upgraded.on("close", () => {
          resolve();
        });
      },
    );

    const longRequest: Promise<unknown> = get({
      port,
      path: "/api/report?token=secret",
      agent: keepAliveAgent(),
    }).catch((error: Error) => {
      return error;
    });

    await wait(50);

    const tookMs: number = await timed(HttpServerDrain.close(server, 300));

    expect(tookMs).toBeGreaterThanOrEqual(250);
    expect(tookMs).toBeLessThan(1_500);
    await websocketClosed;
    // "socket hang up": its connection closed with no answer.
    await expect(longRequest).resolves.toMatchObject({ code: "ECONNRESET" });
    expect(noteAbandoned).toHaveBeenCalledTimes(1);
    expect(noteAbandoned).toHaveBeenCalledWith(
      "1 HTTP request(s) still running after 0.3 s: GET /api/report",
    );
  });

  test("a server not listening closes at once", async () => {
    const server: Server = http.createServer();
    HttpServerDrain.track(server);

    await expect(HttpServerDrain.close(server)).resolves.toBeUndefined();
  });
});
