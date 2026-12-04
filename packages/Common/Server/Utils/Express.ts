import logger from "./Logger";
import { resolveClientIp } from "./ClientIp";
import type { RequestBodyLimit } from "./RequestBodyLimit";
import GracefulShutdown, { ShutdownPriority } from "./GracefulShutdown";
import ExpressRouterGate from "./ExpressRouterGate";
import ExpressRouterGroup from "./ExpressRouterGroup";
import Dictionary from "../../Types/Dictionary";
import GenericFunction from "../../Types/GenericFunction";
import { JSONObject, JSONObjectOrArray } from "../../Types/JSON";
import JSONWebTokenData from "../../Types/JsonWebTokenData";
import ObjectID from "../../Types/ObjectID";
import {
  UserGlobalAccessPermission,
  UserTenantAccessPermission,
} from "../../Types/Permission";
import Port from "../../Types/Port";
import UserType from "../../Types/UserType";
import "ejs";
import express from "express";
import { Server, createServer } from "http";

export type RequestHandler = express.RequestHandler;
export type NextFunction = express.NextFunction;

export const ExpressStatic: GenericFunction = express.static;
export const ExpressJson: GenericFunction = express.json;
export const ExpressUrlEncoded: GenericFunction = express.urlencoded;
export const ExpressRaw: GenericFunction = express.raw;
export const ExpressText: GenericFunction = express.text;

export const createExpressApp: () => express.Application =
  (): express.Application => {
    return express();
  };

export type ProbeRequest = {
  id: ObjectID;
};

export type ExpressRequest = express.Request;
export type ExpressResponse = express.Response;
export type ExpressApplication = express.Application;
export type ExpressRouter = express.Router;

export interface OneUptimeRequest extends express.Request {
  bearerTokenData?: JSONObject | string | undefined; //  if bearer token is passed then this is populated.
  probe?: ProbeRequest;
  userType?: UserType;
  userAuthorization?: JSONWebTokenData;
  tenantId?: ObjectID;
  requestId?: string;
  userGlobalAccessPermission?: UserGlobalAccessPermission;
  userTenantAccessPermission?: Dictionary<UserTenantAccessPermission>; // tenantId <-> UserTenantAccessPermission;
  /*
   * Teams the user has accepted membership in for the current tenant.
   * Populated at authentication time when tenantId is known. Consumed by
   * the `Owned` permission scope. Absent for non-user callers.
   */
  userTeamIds?: Array<ObjectID>;
  /*
   * WHICH credential made the request, for the audit trail. The permission
   * layer never reads these - who may do what is decided by userType and the
   * permission sets above - they only let an audit entry say more than "an
   * API key" or "this member".
   *
   * `apiKeyId` / `apiKeyName` are set by ProjectMiddleware for a project API
   * key (and the name alone for the instance master key, which has no row).
   * `mcpOAuth` is set by McpDelegationAuthorization when the request is made
   * by the MCP server for a member who connected an MCP client with OAuth.
   *
   * The one field here that IS enforced is `mcpOAuth.isReadOnly`: a client
   * its user authorized as read-only cannot create, update or delete (see
   * DatabaseCommonInteractionProps.isReadOnlyCredential).
   */
  apiKeyId?: ObjectID;
  apiKeyName?: string;
  mcpOAuth?: {
    grantId: ObjectID;
    clientId: string;
    clientName: string;
    isReadOnly: boolean;
  };
  /*
   * The body's text as it came, for the routes that check a signature over
   * it (Slack, Stripe, GitHub, an incoming request monitor's). StartServer
   * keeps the bytes and decodes them the first time one of these is read,
   * so a route that never reads them never holds a second copy of its body.
   */
  rawFormUrlEncodedBody?: string;
  rawBody?: string; // Raw body for signature verification (JSON or URL-encoded)
  /*
   * The body's bytes as they came, where a route keeps them to check a
   * signature over (WebhookRequestBody: a text, +json or signed body).
   */
  rawBodyBytes?: Buffer;
  /*
   * What StartServer held this request's body to, by its path
   * (RequestBodyLimit): its size, and how many JSON values it may hold.
   */
  requestBodyLimit?: RequestBodyLimit;
  /*
   * How many bytes of the body the App's parsers read off the connection
   * (AppBodyParsers, RequestBodyAfterAuthentication), noted by the first to
   * read it (noteBodyBytesRead): a gzip body's as they arrived, compressed
   * (GzipRequestBody); any other's as body-parser read them - inflated
   * already, for a deflate or br body it undid itself. Unset while the
   * body is unread. What OneUptime's own ingest metrics measure a body
   * sent without a Content-Length at (IngestRequestMetrics, #12290).
   */
  bodyBytesRead?: number;
}

export interface OneUptimeResponse extends express.Response {
  logBody: JSONObjectOrArray;
}

export type RequestDeviceInfo = {
  deviceName?: string;
  deviceType?: string;
  deviceOS?: string;
  deviceBrowser?: string;
};

type HeaderValue = string | Array<string> | null | undefined;

class Express {
  private static app: express.Application;
  private static httpServer: Server;
  private static listening: Promise<express.Application> | null = null;

  /*
   * A router that hands a request none of its routes can match straight
   * on, instead of trying it against each of its routes
   * (ExpressRouterGate).
   */
  public static getRouter(): express.Router {
    return ExpressRouterGate.gate(express.Router());
  }

  /*
   * The app: the routers it mounts one after another at one path are one
   * mount, which hands a request only to those that can match it
   * (ExpressRouterGroup, #12196).
   */
  public static setupExpress(): void {
    this.app = ExpressRouterGroup.groupMounts(express());
  }

  public static getHttpServer(): Server {
    return this.httpServer;
  }

  public static getExpressApp(): express.Application {
    if (!this.app) {
      this.setupExpress();
    }

    return this.app;
  }

  public static async launchApplication(
    appName: string,
    port?: Port,
  ): Promise<express.Application> {
    /*
     * Once per process. The App listens before it connects to its datastores,
     * to answer its status routes meanwhile (BootStatus), so StartServer.init
     * finds it listening already.
     */
    if (this.listening) {
      return this.listening;
    }

    if (!this.app) {
      this.setupExpress();
    }

    if (!this.httpServer) {
      this.httpServer = createServer(this.app);

      /*
       * Keep upstream (nginx) connection reuse safe. When the ingress pools
       * idle upstream connections (proxy keepalive), the backend must NOT be
       * the side that closes an idle socket first — otherwise nginx can pick a
       * socket the backend already closed and 502 a request it cannot safely
       * retry (e.g. a POST on the telemetry ingest path). Node's default
       * keepAliveTimeout (~5s) is well below nginx's upstream keepalive_timeout
       * (60s), so raise it above that window. headersTimeout must stay greater
       * than keepAliveTimeout or Node can cut an idle socket mid-request.
       */
      this.httpServer.keepAliveTimeout = 75 * 1000;
      this.httpServer.headersTimeout = 76 * 1000;
    }

    /*
     * On shutdown, stop accepting new connections first (before datastores are
     * drained) so in-flight requests can finish but new ones don't acquire
     * resources we're about to tear down. closeIdleConnections() drops idle
     * keep-alive sockets so server.close() doesn't block waiting on them; the
     * GracefulShutdown per-handler timeout bounds anything still in flight.
     */
    GracefulShutdown.registerHandler(
      "HttpServer",
      ShutdownPriority.HttpServer,
      () => {
        return new Promise<void>((resolve: () => void) => {
          if (!this.httpServer || !this.httpServer.listening) {
            resolve();
            return;
          }

          const server: Server & { closeIdleConnections?: () => void } =
            this.httpServer;

          if (typeof server.closeIdleConnections === "function") {
            server.closeIdleConnections();
          }

          server.close(() => {
            resolve();
          });
        });
      },
    );

    type ResolveFunction = (app: express.Application) => void;
    type RejectFunction = (error: Error) => void;

    this.listening = new Promise<express.Application>(
      (resolve: ResolveFunction, reject: RejectFunction) => {
        /*
         * A port another process holds fails the start, with its reason,
         * rather than as an uncaught exception after it.
         */
        const onListenError: (error: Error) => void = (error: Error): void => {
          reject(error);
        };

        this.httpServer.once("error", onListenError);

        this.httpServer.listen(port?.toNumber() || this.app.get("port"), () => {
          this.httpServer.removeListener("error", onListenError);
          logger.debug(
            `${appName} server started on port: ${port?.toNumber() || this.app.get("port")}`,
          );
          return resolve(this.app);
        });
      },
    );

    return this.listening;
  }
}

export default Express;

/*
 * Notes how many bytes of a request's body its reader read
 * (OneUptimeRequest.bodyBytesRead). The first count stands: a gzip body's
 * compressed bytes are not replaced by a later reader's count of what they
 * inflated to.
 */
export const noteBodyBytesRead: (req: ExpressRequest, bytes: number) => void = (
  req: ExpressRequest,
  bytes: number,
): void => {
  const request: OneUptimeRequest = req as OneUptimeRequest;

  if (
    request.bodyBytesRead === undefined &&
    Number.isFinite(bytes) &&
    bytes >= 0
  ) {
    request.bodyBytesRead = bytes;
  }
};

export const headerValueToString: (value: HeaderValue) => string | undefined = (
  value: HeaderValue,
): string | undefined => {
  if (Array.isArray(value)) {
    return value.length > 0 ? value[0] : undefined;
  }

  if (typeof value === "string" && value.trim().length > 0) {
    return value.trim();
  }

  return undefined;
};

export const extractDeviceInfo: (req: ExpressRequest) => RequestDeviceInfo = (
  req: ExpressRequest,
): RequestDeviceInfo => {
  const body: JSONObject = (req.body || {}) as JSONObject;
  const data: JSONObject = (body["data"] as JSONObject) || {};

  const getValue: (key: string) => string | undefined = (
    key: string,
  ): string | undefined => {
    const headerKey: string = key.toLowerCase();
    const camelKey: string = headerKey
      .split("-")
      .map((part: string, index: number) => {
        if (index === 0) {
          return part;
        }

        return part.charAt(0).toUpperCase() + part.slice(1);
      })
      .join("");

    return (
      headerValueToString(req.headers[`x-${headerKey}`]) ||
      headerValueToString(body[camelKey] as HeaderValue) ||
      headerValueToString(data[camelKey] as HeaderValue) ||
      headerValueToString(body[key] as HeaderValue) ||
      headerValueToString(data[key] as HeaderValue)
    );
  };

  const result: RequestDeviceInfo = {};

  const deviceName: string | undefined = getValue("device-name");
  if (deviceName) {
    result.deviceName = deviceName;
  }

  const deviceType: string | undefined = getValue("device-type");
  if (deviceType) {
    result.deviceType = deviceType;
  }

  const deviceOS: string | undefined = getValue("device-os");
  if (deviceOS) {
    result.deviceOS = deviceOS;
  }

  const deviceBrowser: string | undefined = getValue("device-browser");
  if (deviceBrowser) {
    result.deviceBrowser = deviceBrowser;
  }

  return result;
};

/*
 * The client address for a request.
 *
 * This used to return the leftmost X-Forwarded-For entry, which is the one
 * value in the header that the caller writes themselves -- so every session
 * row and audit record built from it recorded whatever address the caller
 * chose. It now delegates to resolveClientIp, which reads in from the trusted
 * (right-hand) end instead. See Utils/ClientIp for the reasoning and the
 * TRUSTED_PROXY_HOPS knob.
 */
export const getClientIp: (req: ExpressRequest) => string | undefined = (
  req: ExpressRequest,
): string | undefined => {
  return resolveClientIp(req);
};
