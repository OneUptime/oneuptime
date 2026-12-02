import http from "http";
import net from "net";
import { EventEmitter } from "events";
import { Duplex } from "stream";
import type { Aedes } from "aedes";
import WebSocket from "ws";
import {
  MqttTcpListenerHandle,
  MqttWebSocketListenerHandle,
  shutdownMqttServer,
  startMqttServer,
  startWebSocketListener,
} from "../../FeatureSet/Telemetry/MqttServer";
import {
  MQTT_MAX_CONNECTIONS,
  MQTT_WEBSOCKET_PATH,
} from "../../FeatureSet/Telemetry/Config";
import Express from "Common/Server/Utils/Express";
import GracefulShutdown, {
  ShutdownPriority,
} from "Common/Server/Utils/GracefulShutdown";
import logger from "Common/Server/Utils/Logger";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const mockCreateBroker: jest.Mock = jest.fn();

jest.mock("aedes", () => {
  return {
    __esModule: true,
    Aedes: {
      createBroker: (...args: Array<unknown>): unknown => {
        return mockCreateBroker(...args);
      },
    },
  };
});

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {},
    QueueName: { Telemetry: "Telemetry" },
  };
});

beforeEach(() => {
  jest.clearAllMocks();
  jest.spyOn(logger, "info").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "error").mockImplementation(() => {
    return undefined;
  });
  jest.spyOn(logger, "debug").mockImplementation(() => {
    return undefined;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("MqttServer graceful shutdown and maxConnections enforcement (#12030)", () => {
  test("startMqttServer sets TCP maxConnections and registers GracefulShutdown at HttpServer priority", async () => {
    const fakeTcpServer: {
      on: jest.Mock;
      listen: jest.Mock;
      close: jest.Mock;
      maxConnections?: number | undefined;
    } = {
      on: jest.fn(),
      listen: jest.fn(),
      close: jest.fn((cb?: () => void) => {
        cb?.();
      }),
    };

    const fakeBroker: {
      on: jest.Mock;
      close: jest.Mock;
      handle: jest.Mock;
    } = {
      on: jest.fn(),
      close: jest.fn((cb?: () => void) => {
        cb?.();
      }),
      handle: jest.fn(),
    };

    mockCreateBroker.mockResolvedValue(fakeBroker as unknown as Aedes);
    jest
      .spyOn(net, "createServer")
      .mockReturnValue(fakeTcpServer as unknown as net.Server);
    jest
      .spyOn(Express, "getHttpServer")
      .mockReturnValue(undefined as unknown as http.Server);

    const registerSpy: jest.SpyInstance = jest
      .spyOn(GracefulShutdown, "registerHandler")
      .mockImplementation(() => {
        return undefined;
      });

    await startMqttServer();

    expect(MQTT_MAX_CONNECTIONS).toBe(5000);
    expect(fakeTcpServer.maxConnections).toBe(MQTT_MAX_CONNECTIONS);
    expect(registerSpy).toHaveBeenCalledWith(
      "MqttServer",
      ShutdownPriority.HttpServer,
      expect.any(Function),
    );

    // Executing the registered shutdown callback closes both broker and TCP server.
    const shutdownCallback: () => Promise<void> = registerSpy.mock
      .calls[0]![2] as () => Promise<void>;
    await shutdownCallback();

    expect(fakeBroker.close).toHaveBeenCalledTimes(1);
    expect(fakeTcpServer.close).toHaveBeenCalledTimes(1);
  });

  test("WebSocket listener rejects /mqtt upgrades with 503 Retry-After once maxConnections is reached and ignores other paths", async () => {
    const fakeHttpServer: EventEmitter = new EventEmitter();
    jest
      .spyOn(Express, "getHttpServer")
      .mockReturnValue(fakeHttpServer as unknown as http.Server);

    const fakeBroker: { handle: jest.Mock; close: jest.Mock } = {
      handle: jest.fn(),
      close: jest.fn((cb?: () => void) => {
        cb?.();
      }),
    };

    const wsHandle: MqttWebSocketListenerHandle | null = startWebSocketListener(
      fakeBroker as unknown as Aedes,
      2,
    );

    expect(wsHandle).not.toBeNull();
    const handleUpgradeSpy: jest.SpyInstance = jest
      .spyOn(wsHandle!.wss, "handleUpgrade")
      .mockImplementation(() => {
        return undefined;
      });

    // Simulate 2 active WebSocket clients already connected (at cap).
    const clients: Set<unknown> = wsHandle!.wss.clients as unknown as Set<unknown>;
    const clientA: { terminate: jest.Mock } = {
      terminate: jest.fn(() => {
        clients.delete(clientA);
      }),
    };
    const clientB: { terminate: jest.Mock } = {
      terminate: jest.fn(() => {
        clients.delete(clientB);
      }),
    };
    clients.add(clientA);
    clients.add(clientB);

    // Upgrade to /mqtt must be rejected with 503 + Retry-After and destroyed.
    const mqttSocket: { write: jest.Mock; destroy: jest.Mock } = {
      write: jest.fn(),
      destroy: jest.fn(),
    };
    fakeHttpServer.emit(
      "upgrade",
      { url: `${MQTT_WEBSOCKET_PATH}?token=ignored` },
      mqttSocket as unknown as Duplex,
      Buffer.alloc(0),
    );

    expect(handleUpgradeSpy).not.toHaveBeenCalled();
    expect(mqttSocket.write).toHaveBeenCalledWith(
      expect.stringContaining("503 Service Unavailable"),
    );
    expect(mqttSocket.write).toHaveBeenCalledWith(
      expect.stringContaining("Retry-After: 5"),
    );
    expect(mqttSocket.destroy).toHaveBeenCalledTimes(1);

    // Upgrade to another path (e.g. /realtime) must be left untouched.
    const otherSocket: { write: jest.Mock; destroy: jest.Mock } = {
      write: jest.fn(),
      destroy: jest.fn(),
    };
    fakeHttpServer.emit(
      "upgrade",
      { url: "/realtime/socket.io/" },
      otherSocket as unknown as Duplex,
      Buffer.alloc(0),
    );
    expect(otherSocket.write).not.toHaveBeenCalled();
    expect(otherSocket.destroy).not.toHaveBeenCalled();

    // Dropping below the cap permits upgrade again.
    clients.delete(clientB);
    const allowedSocket: { write: jest.Mock; destroy: jest.Mock } = {
      write: jest.fn(),
      destroy: jest.fn(),
    };
    fakeHttpServer.emit(
      "upgrade",
      { url: MQTT_WEBSOCKET_PATH },
      allowedSocket as unknown as Duplex,
      Buffer.alloc(0),
    );
    expect(handleUpgradeSpy).toHaveBeenCalledTimes(1);
    expect(allowedSocket.destroy).not.toHaveBeenCalled();

    // Clean up via shutdownMqttServer (emits close once last client closes).
    const closePromise: Promise<void> = shutdownMqttServer({
      broker: fakeBroker as unknown as Aedes,
      wsListener: wsHandle,
    });
    // Real ws clients emit 'close' on wss when the last client disconnects; mimic that here.
    await Promise.resolve();
    wsHandle!.wss.emit("close");
    await closePromise;
    expect(clientA.terminate).toHaveBeenCalledTimes(1);
    expect(fakeHttpServer.listenerCount("upgrade")).toBe(0);
  });

  test("shutdownMqttServer closes broker, detaches upgrade listener, destroys idle TCP sockets, and closes TCP + WS servers", async () => {
    const idleSocket: { destroyed: boolean; destroy: jest.Mock } = {
      destroyed: false,
      destroy: jest.fn(),
    };
    const closedSocket: { destroyed: boolean; destroy: jest.Mock } = {
      destroyed: true,
      destroy: jest.fn(),
    };

    const tcpClose: jest.Mock = jest.fn((cb?: () => void) => {
      cb?.();
    });
    const tcpListener: MqttTcpListenerHandle = {
      server: { close: tcpClose } as unknown as net.Server,
      activeSockets: new Set([
        idleSocket as unknown as net.Socket,
        closedSocket as unknown as net.Socket,
      ]),
    };

    const wsClient: { terminate: jest.Mock } = { terminate: jest.fn() };
    const wsClose: jest.Mock = jest.fn((cb?: () => void) => {
      cb?.();
    });
    const removeListener: jest.Mock = jest.fn();
    const onUpgrade: (
      req: http.IncomingMessage,
      socket: Duplex,
      head: Buffer,
    ) => void = (): void => {
      return undefined;
    };

    const wsListener: MqttWebSocketListenerHandle = {
      wss: {
        close: wsClose,
        clients: new Set([wsClient as unknown as WebSocket]),
      } as unknown as MqttWebSocketListenerHandle["wss"],
      httpServer: { removeListener } as unknown as http.Server,
      onUpgrade,
    };

    const brokerClose: jest.Mock = jest.fn((cb?: () => void) => {
      cb?.();
    });

    await shutdownMqttServer({
      broker: { close: brokerClose } as unknown as Aedes,
      tcpListener,
      wsListener,
    });

    expect(removeListener).toHaveBeenCalledWith("upgrade", onUpgrade);
    expect(brokerClose).toHaveBeenCalledTimes(1);
    expect(tcpClose).toHaveBeenCalledTimes(1);
    expect(wsClose).toHaveBeenCalledTimes(1);
    expect(idleSocket.destroy).toHaveBeenCalledTimes(1);
    expect(closedSocket.destroy).not.toHaveBeenCalled();
    expect(wsClient.terminate).toHaveBeenCalledTimes(1);
  });
});
