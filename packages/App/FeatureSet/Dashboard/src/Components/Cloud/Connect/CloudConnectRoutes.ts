import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import Route from "Common/Types/API/Route";

/*
 * Where Cloud > Connect opens, from a link elsewhere in the Dashboard:
 *
 *   ?cloud=aws (azure, gcp)    that cloud's form, to connect an account
 *   ?connection=<id>           that connection's form, to edit it - what a
 *                              security case's step links to, to turn
 *                              Security case checks on (#11039) - or, for
 *                              a reader who may only see connections, the
 *                              list on that one connection, named (#11553)
 *   ?logs=<id>                 that connection's streaming dialog, on its
 *                              logs - what an App Service app's Logs row
 *                              and a cloud resource's empty Logs tab link
 *                              to (#12549) - or, for a reader who may only
 *                              see connections, the list on that one
 *                              connection, as ?connection= opens it
 */

export const CLOUD_CONNECT_CLOUD_QUERY_PARAM: string = "cloud";
export const CLOUD_CONNECT_CONNECTION_QUERY_PARAM: string = "connection";
export const CLOUD_CONNECT_LOGS_QUERY_PARAM: string = "logs";

// A connection's id, as a link carries one: a UUID, and nothing else.
const CONNECTION_ID: RegExp =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export function isCloudConnectionIdInLink(
  value: string | null | undefined,
): value is string {
  return Boolean(value && CONNECTION_ID.test(value));
}

function getCloudConnectPageRoute(): Route {
  return RouteUtil.populateRouteParams(
    RouteMap[PageMap.CLOUD_CONNECT] as Route,
  );
}

// Cloud > Connect, on a connection's form when its id is given.
export function getCloudConnectRoute(connectionId?: string | undefined): Route {
  const route: Route = getCloudConnectPageRoute();

  return isCloudConnectionIdInLink(connectionId)
    ? route.addQueryParams({
        [CLOUD_CONNECT_CONNECTION_QUERY_PARAM]: connectionId,
      })
    : route;
}

// Cloud > Connect, on the streaming dialog of a connection, to set up its logs.
export function getCloudConnectLogsRoute(
  connectionId: string | null | undefined,
): Route {
  const route: Route = getCloudConnectPageRoute();

  return isCloudConnectionIdInLink(connectionId)
    ? route.addQueryParams({
        [CLOUD_CONNECT_LOGS_QUERY_PARAM]: connectionId,
      })
    : route;
}
