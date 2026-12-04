import Port from "../../../Types/Port";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import http from "http";
import { AddressInfo } from "net";
import timers from "timers";

/*
 * #12920: the App listens before it connects to its datastores, so its
 * status routes answer meanwhile (BootStatus), and StartServer.init then
 * finds it listening already: launchApplication listens once per process.
 * A port another process holds now fails the start with its reason, rather
 * than as an uncaught 'error' event, with a start that never ends.
 */

interface ExpressShape {
  launchApplication: (appName: string, port?: Port) => Promise<unknown>;
  getHttpServer: () => http.Server;
}

async function loadExpress(): Promise<ExpressShape> {
  jest.resetModules();

  const gracefulShutdown: { default: { registerHandler: unknown } } =
    (await import("../../../Server/Utils/GracefulShutdown")) as unknown as {
      default: { registerHandler: unknown };
    };

  // No signal listeners in a test process.
  jest
    .spyOn(gracefulShutdown.default as never, "registerHandler" as never)
    .mockImplementation((() => {
      return undefined;
    }) as never);

  const loggerModule: { default: Record<string, unknown> } = (await import(
    "../../../Server/Utils/Logger"
  )) as unknown as { default: Record<string, unknown> };

  jest
    .spyOn(loggerModule.default as never, "debug" as never)
    .mockImplementation((() => {
      return undefined;
    }) as never);

  return (
    (await import("../../../Server/Utils/Express")) as unknown as {
      default: ExpressShape;
    }
  ).default;
}

function freePort(): Promise<number> {
  return new Promise<number>((resolve: (port: number) => void) => {
    const server: http.Server = http.createServer();
    server.listen(0, "127.0.0.1", () => {
      const port: number = (server.address() as AddressInfo).port;
      server.close(() => {
        resolve(port);
      });
    });
  });
}

function close(server: http.Server | undefined): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    if (!server || !server.listening) {
      resolve();
      return;
    }

    server.close(() => {
      resolve();
    });
  });
}

describe("Express.launchApplication", () => {
  const jsdomSetTimeout: typeof globalThis.setTimeout = globalThis.setTimeout;
  let launched: http.Server | undefined;
  let blocker: http.Server | undefined;

  afterEach(async () => {
    await close(launched);
    await close(blocker);
    launched = undefined;
    blocker = undefined;
    globalThis.setTimeout = jsdomSetTimeout;
    jest.restoreAllMocks();
  });

  test("listens once: a second call finds the same server listening", async () => {
    // http.Server unrefs its timers, which jsdom's setTimeout cannot do.
    globalThis.setTimeout = timers.setTimeout as typeof globalThis.setTimeout;

    const Express: ExpressShape = await loadExpress();
    const port: number = await freePort();

    const first: Promise<unknown> = Express.launchApplication(
      "api",
      new Port(port),
    );
    const second: Promise<unknown> = Express.launchApplication(
      "api",
      new Port(port),
    );

    const app: unknown = await first;
    launched = Express.getHttpServer();

    // A second listen() would have failed (ERR_SERVER_ALREADY_LISTEN).
    await expect(second).resolves.toBe(app);
    await expect(Express.launchApplication("api")).resolves.toBe(app);
    expect(Express.getHttpServer()).toBe(launched);
    expect((launched.address() as AddressInfo).port).toBe(port);
  });

  test("a port another process holds fails the start, with its reason", async () => {
    globalThis.setTimeout = timers.setTimeout as typeof globalThis.setTimeout;

    const port: number = await freePort();
    blocker = http.createServer();
    await new Promise<void>((resolve: () => void) => {
      blocker!.listen(port, resolve);
    });

    const Express: ExpressShape = await loadExpress();

    await expect(
      Express.launchApplication("api", new Port(port)),
    ).rejects.toMatchObject({ code: "EADDRINUSE" });
  });
});
