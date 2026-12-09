import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Mock, SpyInstance } from "jest-mock";
import IO from "../../../Server/Infrastructure/SocketIO";
import GracefulShutdown, {
  ShutdownCallback,
  ShutdownPriority,
} from "../../../Server/Utils/GracefulShutdown";

/*
 * #12921: socket.io's websockets and long-polls were never closed on
 * shutdown - only the cluster adapter was, in the Workers tier - so one open
 * dashboard tab held the HTTP server's close, and the HttpServer tier, for
 * its whole timeout. The pages' connections to this process are now closed
 * as the shutdown begins, by the engine (the pages then reconnect), while
 * the adapter still tells the other servers until the Workers tier.
 */

const mockEngineClose: Mock<() => void> = jest.fn<() => void>();
const mockAdapterClose: Mock<() => void> = jest.fn<() => void>();

jest.mock("socket.io", () => {
  class MockServer {
    public engine: { close: () => void } = {
      close: (): void => {
        mockEngineClose();
      },
    };

    public of(): { adapter: { close: () => void } } {
      return {
        adapter: {
          close: (): void => {
            mockAdapterClose();
          },
        },
      };
    }
  }

  return { __esModule: true, default: { Server: MockServer } };
});

jest.mock("../../../Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: (): Record<string, unknown> => {
        return {};
      },
    },
  };
});

jest.mock("../../../Server/Infrastructure/SocketIOCluster", () => {
  return {
    __esModule: true,
    ValkeySocketIOClusterBus: class {},
    createSocketIOClusterAdapter: (): unknown => {
      return class {};
    },
  };
});

jest.mock("../../../Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getHttpServer: (): Record<string, unknown> => {
        return {};
      },
    },
  };
});

describe("IO.init: the realtime connections on shutdown", () => {
  let registerHandler: SpyInstance<typeof GracefulShutdown.registerHandler>;

  afterEach(() => {
    registerHandler.mockRestore();
    mockEngineClose.mockClear();
    mockAdapterClose.mockClear();
  });

  test("closes this process's realtime connections as the shutdown begins, and the adapter in the Workers tier", async () => {
    registerHandler = jest
      .spyOn(GracefulShutdown, "registerHandler")
      .mockImplementation((): void => {
        return undefined;
      });

    IO.init();

    const handlers: Map<
      string,
      { priority: ShutdownPriority; callback: ShutdownCallback }
    > = new Map();

    for (const call of registerHandler.mock.calls) {
      handlers.set(call[0], { priority: call[1], callback: call[2] });
    }

    expect(handlers.get("SocketIOConnections")?.priority).toBe(
      ShutdownPriority.HttpServer,
    );
    expect(handlers.get("SocketIOAdapter")?.priority).toBe(
      ShutdownPriority.Workers,
    );

    await handlers.get("SocketIOConnections")!.callback();

    expect(mockEngineClose).toHaveBeenCalledTimes(1);
    // The other servers still hear what this one writes while its jobs finish.
    expect(mockAdapterClose).not.toHaveBeenCalled();

    await handlers.get("SocketIOAdapter")!.callback();

    expect(mockAdapterClose).toHaveBeenCalledTimes(1);
  });
});
