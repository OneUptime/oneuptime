import { RealtimeRoute } from "../../ServiceRoute";
import type { ManagerOptions, SocketOptions } from "socket.io-client";

export type RealtimeConnectionOptions = Partial<ManagerOptions & SocketOptions>;

/*
 * How a page opens its live connection (#12173): straight over a
 * WebSocket. That takes one request, the upgrade, and the connection then
 * stays with the App server that answered it, so nothing has to keep a
 * page's requests on one App server.
 *
 * socket.io's default opens with HTTP long-polling and upgrades to a
 * WebSocket later. Its handshake, its CONNECT, its polls and its upgrade
 * each have to reach the App server that holds the session. With several
 * App servers behind the ingress, which sends each request to any of
 * them, a share reached another one, were answered "Session ID unknown",
 * and the page tried again 1 to 5 seconds later: as it loaded, and at
 * every renewal of every open page's session. Even when it worked, it
 * took 3 or 4 requests.
 *
 * Long-polling stays as the fallback, tried at once when a WebSocket
 * cannot open, on a network that blocks them. Across several App servers
 * it works only behind sticky routing.
 *
 * A new object each time: socket.io writes into the options it is given.
 */
export function getRealtimeConnectionOptions(): RealtimeConnectionOptions {
  return {
    path: RealtimeRoute.toString(),
    transports: ["websocket", "polling"],
    tryAllTransports: true,
  };
}
