import { ReceivesIngressTraffic } from "../EnvironmentConfig";
import Express from "../Utils/Express";
import GracefulShutdown, { ShutdownPriority } from "../Utils/GracefulShutdown";
import RealtimeConnectionErrors from "../Utils/Realtime/RealtimeConnectionErrors";
import RealtimeTransports from "../Utils/Realtime/RealtimeTransports";
import Redis from "./Redis";
import {
  ValkeySocketIOClusterBus,
  createSocketIOClusterAdapter,
} from "./SocketIOCluster";
import { RealtimeRoute } from "../../ServiceRoute";
import DatabaseNotConnectedException from "../../Types/Exception/DatabaseNotConnectedException";
import http from "http";
import SocketIO from "socket.io";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";

export type Socket = SocketIO.Socket;
export type SocketServer = SocketIO.Server;

export default abstract class IO {
  private static socketServer: SocketIO.Server | null = null;

  /*
   * This process's socket.io server, one member of every App process's
   * (#8662): its adapter (SocketIOCluster) joins them over Valkey, so a
   * record written on any process - another replica, a worker - reaches the
   * pages connected to this one, as Realtime decides who may hear it.
   */
  @CaptureSpan()
  public static init(): void {
    if (!Redis.getClient()) {
      throw new DatabaseNotConnectedException(
        "Redis is not connected. Please connect to Redis before connecting to SocketIO.",
      );
    }

    const server: http.Server = Express.getHttpServer();
    const bus: ValkeySocketIOClusterBus = new ValkeySocketIOClusterBus();

    this.socketServer = new SocketIO.Server(server, {
      path: RealtimeRoute.toString(),
      // A constructor of the namespace, as socket.io makes its adapters.
      adapter: createSocketIOClusterAdapter({
        bus,
        advertiseMember: ReceivesIngressTraffic,
      }) as unknown as SocketIO.ServerOptions["adapter"],
    });

    /*
     * As the shutdown begins, close the pages' realtime connections to this
     * process, websockets and long-polls (#12921): left open, they held the
     * HTTP server's close until it gave up. The engine's close, not
     * disconnectSockets(true): a page the server disconnects does not
     * reconnect, and one whose connection closed does - to another server,
     * or to this one once it is back. Only this process's: the engine is
     * its own, where the adapter would tell every server.
     */
    GracefulShutdown.registerHandler(
      "SocketIOConnections",
      ShutdownPriority.HttpServer,
      (): Promise<void> => {
        try {
          this.socketServer?.engine.close();
        } catch {
          // Best effort on shutdown: the HTTP server's close cuts them.
        }
        return Promise.resolve();
      },
    );

    /*
     * The live updates connections this server refuses, by why (#12776): a
     * proxy that drops WebSockets' Upgrade header, a load balancer that
     * sends long-polling requests to another App server. The doctor says so
     * when there are many.
     */
    RealtimeConnectionErrors.watch(this.socketServer.engine);

    /*
     * The transport each connection it accepts opened on, and those that
     * upgrade to WebSocket after (#12976): OneUptime Health says when a
     * whole day of them never had a WebSocket.
     */
    RealtimeTransports.watch(this.socketServer);

    /*
     * Broadcast ADAPTER_CLOSE immediately on SIGTERM so peers drop this pod
     * from their nodesMap right away instead of hitting 2-5s ACK timeouts.
     */
    GracefulShutdown.registerHandler(
      "SocketIOAdapter",
      ShutdownPriority.Workers,
      (): Promise<void> => {
        try {
          this.socketServer?.of("/").adapter.close();
        } catch {
          // Best effort on shutdown.
        }
        return Promise.resolve();
      },
    );
  }

  public static getSocketServer(): SocketIO.Server | null {
    if (!this.socketServer) {
      this.init();
    }

    return this.socketServer;
  }
}
