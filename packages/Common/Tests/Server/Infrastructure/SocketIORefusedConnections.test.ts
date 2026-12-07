import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { EventEmitter } from "events";

/*
 * THE SOCKET.IO SERVER COUNTS THE LIVE UPDATES CONNECTIONS IT REFUSES (#12776).
 *
 * engine.io answers a WebSocket request a proxy took the Upgrade header
 * off, or a long-polling request for a session another App server holds,
 * with a 400 and a `connection_error` event; nothing else hears of it. The
 * server every App process starts (IO.init) hands its engine to the count
 * the doctor reads (Server/Utils/Realtime/RealtimeConnectionErrors).
 */

interface FakeServer {
  engine: EventEmitter;
}

const mockServers: Array<FakeServer> = [];

jest.mock("socket.io", () => {
  const { EventEmitter: Emitter } = jest.requireActual("events") as {
    EventEmitter: typeof EventEmitter;
  };

  class Server {
    public engine: EventEmitter = new Emitter();

    public constructor() {
      mockServers.push(this);
    }

    public of(): unknown {
      return {
        adapter: {
          close: (): void => {
            return undefined;
          },
        },
      };
    }
  }

  return { __esModule: true, default: { Server: Server }, Server: Server };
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
      getHttpServer: (): unknown => {
        return {};
      },
    },
  };
});

jest.mock("../../../Server/Utils/GracefulShutdown", () => {
  return {
    __esModule: true,
    ShutdownPriority: { Workers: 1 },
    default: {
      registerHandler: (): void => {
        return undefined;
      },
    },
  };
});

import IO from "../../../Server/Infrastructure/SocketIO";
import Redis from "../../../Server/Infrastructure/Redis";
import RealtimeConnectionErrors from "../../../Server/Utils/Realtime/RealtimeConnectionErrors";

describe("the Socket.IO server every App process starts", () => {
  afterEach(() => {
    RealtimeConnectionErrors.stop();
    jest.restoreAllMocks();
  });

  test("counts each connection its engine refuses", () => {
    jest
      .spyOn(Redis, "getClient")
      .mockReturnValue({} as ReturnType<typeof Redis.getClient>);

    const before: number = RealtimeConnectionErrors.getPendingCount();

    IO.init();

    expect(mockServers).toHaveLength(1);

    mockServers[0]!.engine.emit("connection_error", {
      code: 3,
      message: "Bad request",
      context: { name: "TRANSPORT_HANDSHAKE_ERROR" },
    });
    mockServers[0]!.engine.emit("connection_error", {
      code: 1,
      message: "Session ID unknown",
      context: { sid: "abc" },
    });

    expect(RealtimeConnectionErrors.getPendingCount() - before).toBe(2);
  });
});
