// Connect common api's.
import CommonAPI from "../API/Index";
import { StatusAPIOptions } from "../API/StatusAPI";
import {
  AppVersion,
  EncryptionSecretWarning,
  getEnvironmentConfigWarnings,
  GoogleTagManagerEnabled,
  TrustedProxyHops,
} from "../EnvironmentConfig";
import LocalCache from "../Infrastructure/LocalCache";
import HttpMetricsMiddleware from "../Middleware/HttpMetricsMiddleware";
import TraceContextPropagation from "./Telemetry/TraceContextPropagation";
import AppBodyParsers, {
  BodyParserOptions,
  BodyParserVerify,
  createJsonBodyParserOptions,
  createUrlEncodedBodyParserOptions,
  isProtobufContentType,
  jsonBodyParserOptions,
  keepRawBody,
  PROTOBUF_CONTENT_TYPES,
  RawBodyField,
  urlEncodedBodyParserOptions,
} from "../Middleware/AppBodyParsers";
import UnreadRequestBody from "../Middleware/UnreadRequestBody";
import NoStoreByDefault from "../Middleware/NoStoreByDefault";
import RequestId, { resolveRequestId } from "../Middleware/RequestId";
import {
  CORS_EXPOSED_HEADERS,
  CORS_PREFLIGHT_MAX_AGE_SECONDS,
} from "./CorsOptions";
import CorsMiddleware from "./CorsMiddleware";
import "./Environment";
import { sendFrontendEnvironmentResponse } from "./FrontendEnvironment";
import Express, {
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  ExpressStatic,
  NextFunction,
  OneUptimeRequest,
  RequestHandler,
} from "./Express";
import logger, {
  getLogAttributesFromRequest,
  type LogAttributes,
} from "./Logger";
import "./Process";
import ClientRefusalLog, { isClientRefusal } from "./ClientRefusalLog";
import Response from "./Response";
import SpanUtil from "./Telemetry/SpanUtil";
import Telemetry from "./Telemetry";
import TelemetryContext from "./Telemetry/TelemetryContext";
import {
  COMPONENT_ATTRIBUTE_KEY,
  TelemetryComponent,
  UNIT_OF_WORK_ATTRIBUTE_KEY,
  UnitOfWork,
} from "../../Types/Telemetry/UnitOfWork";
import mountVendorAssets from "./VendorAssets";
import {
  createFrontendEntryScriptLocator,
  FrontendEntryScriptLocator,
} from "./FrontendEntryScript";
import RequestTransport from "./RequestTransport";
import StartupGate from "./StartupGate";
import BootStatus from "./BootStatus";
import StatusCode from "../../Types/API/StatusCode";
import HTTPErrorResponse from "../../Types/API/HTTPErrorResponse";
import {
  isCloudStreamPath,
  isIngestRequestPath,
  isVercelLogDrainPath,
} from "./IngestRequestPath";
import { getErrorDetails } from "../../Types/Exception/BadDataExceptionWithDetails";
import { isEmptyErrorPhrase } from "../../Types/Exception/ErrorMessageRule";
import Exception from "../../Types/Exception/Exception";
import NotFoundException from "../../Types/Exception/NotFoundException";
import { sendUnexplainedError } from "./UnexplainedServerError";
import { withServerErrorReference } from "./ServerErrorReference";
import {
  RequestBodyRefusal,
  readRequestBodyRefusal,
} from "./RequestBodyRefusal";
import { getRequestBodyLimit } from "./RequestBodyLimit";
import { PromiseVoidFunction } from "../../Types/FunctionTypes";
import { JSONObject } from "../../Types/JSON";
import JSONFunctions from "../../Types/JSONFunctions";
import Port from "../../Types/Port";
import Typeof from "../../Types/Typeof";
import CookieParser from "cookie-parser";
import path from "path";
import "ejs";
// Cap stack trace depth in production to avoid unbounded V8 frame capture on every 4xx/exception.
const DEFAULT_ERROR_STACK_TRACE_LIMIT: number = 25;
const configuredStackTraceLimit: string | undefined =
  process.env["ERROR_STACK_TRACE_LIMIT"];
if (configuredStackTraceLimit === "Infinity") {
  Error.stackTraceLimit = Infinity;
} else if (configuredStackTraceLimit) {
  const parsed: number = Number(configuredStackTraceLimit);
  Error.stackTraceLimit =
    Number.isFinite(parsed) && parsed > 0
      ? parsed
      : DEFAULT_ERROR_STACK_TRACE_LIMIT;
} else {
  Error.stackTraceLimit = DEFAULT_ERROR_STACK_TRACE_LIMIT;
}

const CORS_PREFLIGHT_MAX_AGE_HEADER: string = String(
  CORS_PREFLIGHT_MAX_AGE_SECONDS,
);
const CORS_EXPOSED_HEADERS_HEADER: string = CORS_EXPOSED_HEADERS.join(", ");
/*
 * x-oneuptime-token and x-oneuptime-app-identifier are listed explicitly
 * because the session-replay recorder runs on a customer's own origin and
 * its POSTs are cross-origin and preflighted.
 */
const CORS_ALLOWED_HEADERS_HEADER: string =
  "X-Requested-With, X-HTTP-Method-Override, Content-Type, Accept, Authorization, DNT, X-CustomHeader, Keep-Alive, User-Agent, If-Modified-Since, Cache-Control, x-oneuptime-token, x-oneuptime-app-identifier";

const BODY_PARSER_BYPASSED: unique symbol = Symbol(
  "oneuptime.bodyParserBypassed",
);

const app: ExpressApplication = Express.getExpressApp();

app.disable("x-powered-by");
/*
 * API responses are overwhelmingly POST CRUD payloads where browsers never send
 * If-None-Match; disabling Express's default weak-ETag middleware avoids hashing
 * every serialized JSON response with SHA-1. Static/OpenAPI routes set explicit
 * ETag headers where caching applies.
 */
app.set("etag", false);
app.set("port", process.env["PORT"]);
app.set("view engine", "ejs");
/*
 * Trust exactly the proxies we run, and no more, so req.protocol and req.ip
 * are correct behind our Nginx gateway.
 *
 * This was `true`, meaning "trust every hop". Under that setting Express
 * resolves req.ip to the LEFTMOST X-Forwarded-For entry -- the end of the
 * header the caller writes -- so req.ip was whatever the caller said it was.
 * A number instead means "the nth hop in from the right is the client", which
 * is the entry one of our own proxies wrote. Express's numeric semantics and
 * resolveClientIp's hop counting are the same count, so req.ip and
 * getClientIp() agree.
 */
app.set("trust proxy", TrustedProxyHops);
/*
 * First middleware, so the SERVER span that continues the caller's trace is
 * active for everything the request does — see TraceContextPropagation. The
 * outgoing half is installed here too, because every OneUptime process that
 * talks to another one starts through this module. Both are no-ops unless
 * span export is configured.
 */
app.use(TraceContextPropagation.incomingRequestMiddleware);
TraceContextPropagation.installOutgoingRequestTracer();
/*
 * Before anything can answer: the request's id - the one the ingress sent
 * in X-Request-Id, or a new one - and its answer says it, in X-Request-Id
 * (RequestId, #12828).
 */
app.use(RequestId.middleware);
app.use(CookieParser());
/*
 * Before anything can answer: a response sent while its request's body is
 * left unread - a type no parser reads, a key refused before the body is
 * read - closes the connection once it is sent, rather than have Node read
 * the rest of the body off it (UnreadRequestBody, #10598).
 */
app.use(UnreadRequestBody.closeConnectionInstead);

/*
 * The App's body parsers (AppBodyParsers): exported here as they always
 * were, for the modules and tests that build a parser as the App's.
 */
export {
  createJsonBodyParserOptions,
  createUrlEncodedBodyParserOptions,
  isProtobufContentType,
  jsonBodyParserOptions,
  keepRawBody,
  PROTOBUF_CONTENT_TYPES,
  urlEncodedBodyParserOptions,
};
export type { BodyParserOptions, BodyParserVerify, RawBodyField };

// The ingest routes that read their bodies raw (IngestRequestPath).
export { isCloudStreamPath, isVercelLogDrainPath };

export const setDefaultHeaders: RequestHandler = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
): void => {
  if (typeof req.body === Typeof.String) {
    req.body = JSONFunctions.parse(req.body);
  }

  /*
   * CorsMiddleware (registered ahead of this handler) already sets
   * Access-Control-Allow-Origin and Access-Control-Expose-Headers on every
   * request and answers OPTIONS preflights directly (with
   * Access-Control-Allow-Methods, Access-Control-Allow-Headers, and
   * Access-Control-Max-Age). Avoid duplicating those header writes on every
   * request when CorsMiddleware already handled CORS, while keeping fallback
   * headers when setDefaultHeaders runs standalone or after a bypassed
   * CloudEvents validation OPTIONS request.
   */
  const corsHandled: boolean =
    typeof res.getHeader === "function" &&
    Boolean(res.getHeader("Access-Control-Allow-Origin"));

  /*
   * Never emit Access-Control-Allow-Credentials: true globally alongside a
   * wildcard Access-Control-Allow-Origin: *. Browsers reject that pair per the
   * Fetch spec, and setting Allow-Credentials unconditionally turns any future
   * or proxy-level Origin reflection into immediate credentialed cross-origin
   * read access across cookie-authenticated APIs.
   */
  if (!corsHandled) {
    res.header("Access-Control-Allow-Origin", "*");
    res.header("Access-Control-Expose-Headers", CORS_EXPOSED_HEADERS_HEADER);
  }

  if (!corsHandled || req.method === "OPTIONS") {
    res.header("Access-Control-Allow-Methods", "GET,PUT,POST,DELETE,OPTIONS");
    res.header("Access-Control-Allow-Headers", CORS_ALLOWED_HEADERS_HEADER);
    res.header("Access-Control-Max-Age", CORS_PREFLIGHT_MAX_AGE_HEADER);
  }

  /*
   * Content sniffing turns "the server declared a boring type" into "the
   * browser guessed an interesting one", which is how an upload becomes a
   * document. nginx sets this on the static app locations but not on /api or
   * /file, so set it here for everything the app itself serves.
   */
  res.header("X-Content-Type-Options", "nosniff");

  /*
   * An installation served over HTTPS tells browsers to reach its own
   * address over HTTPS only (RequestTransport says when, and for how long),
   * so a browser that has been here never sends a request - or the cookies
   * that go with it - over plain HTTP again.
   */
  const strictTransportSecurity: string | null =
    RequestTransport.getStrictTransportSecurity(req);

  if (strictTransportSecurity) {
    res.header("Strict-Transport-Security", strictTransportSecurity);
  }

  next();
};

app.use(CorsMiddleware);
app.use((req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
  if (!Telemetry.isMetricsEnabled()) {
    next();
    return;
  }

  HttpMetricsMiddleware(req, res, next);
});
app.use(setDefaultHeaders);

/*
 * An answer under /api that says nothing about caching is kept by nothing:
 * no-store, unless its route says what may be kept (NoStoreByDefault,
 * #12732). Ahead of every route, so it sees every answer.
 */
app.use("/api", NoStoreByDefault.middleware);

/*
 * Add limit of 10 MB to avoid "Request Entity too large error"
 * https://stackoverflow.com/questions/19917401/error-request-entity-too-large
 */

// Handle SCIM content type before JSON middleware
app.use((req: ExpressRequest, _res: ExpressResponse, next: NextFunction) => {
  const contentType: string | undefined = req.headers["content-type"];
  if (contentType && contentType.includes("application/scim+json")) {
    // Set content type to application/json so express.json() can parse it
    req.headers["content-type"] = "application/json";
  }
  next();
});

app.use((req: OneUptimeRequest, res: ExpressResponse, next: NextFunction) => {
  /*
   * The ingest routes read their own bodies (IngestRequestPath says which,
   * and why each): OTLP and session replay under every prefix they are
   * mounted on, the Vercel log drain and the cloud streams raw, the
   * compatible endpoints in their own formats, and the routes that check
   * their caller's key before they read a byte of the body.
   */
  if (isIngestRequestPath(req.path)) {
    (req as unknown as Record<symbol, boolean>)[BODY_PARSER_BYPASSED] = true;
    return next();
  }

  /*
   * What this route takes (RequestBodyLimit): 1 MB and 100,000 JSON values
   * on almost every route, 50 MiB on the routes that are listed as taking
   * more. Kept on the request (AppBodyParsers.read): the parsers' verify,
   * the form parser below and a route that parses an inflated body itself
   * count against it.
   */
  AppBodyParsers.read(req, res, next, getRequestBodyLimit(req.path));
});

app.use((req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
  /*
   * The urlencoded twin of the bypass above. Reuses the bypass flag computed
   * in the JSON middleware above to avoid re-running all six path matchers on
   * every request.
   */
  if ((req as unknown as Record<symbol, boolean>)[BODY_PARSER_BYPASSED]) {
    next();
  } else {
    // A gzip body was read above, as its bytes.
    AppBodyParsers.readForm(
      req,
      res,
      next,
      (req as OneUptimeRequest).requestBodyLimit ||
        getRequestBodyLimit(req.path),
    );
  }
});

/*
 * Open a telemetry-context scope for the entire request. Do NOT pre-stamp
 * SpanStatusCode.OK on the active HTTP SERVER span: in OpenTelemetry, OK is
 * immutable once set and silently suppresses TraceContextPropagation's
 * SpanStatusCode.ERROR for 5xx responses (leaving every 500 exported as OK).
 */
app.use((req: ExpressRequest, _res: ExpressResponse, next: NextFunction) => {
  // The id RequestId gave the request, ahead of everything else.
  const requestId: string =
    (req as OneUptimeRequest).requestId || resolveRequestId(undefined);
  (req as OneUptimeRequest).requestId = requestId;

  const componentName: string =
    LocalCache.getString("app", "name") || TelemetryComponent.Api;

  /*
   * Open a telemetry-context scope for the entire request. requestId is seeded
   * here; projectId/userId are added later by the auth middleware. Because
   * ContextSpanProcessor and Logger read this ambient context, every span and
   * log produced downstream inherits it automatically.
   */
  TelemetryContext.runWithContext(
    {
      requestId: requestId,
      /*
       * Seed the unit of work EXPLICITLY. ErrorClassResolver honours a
       * user-error / expected-denial classification only inside an HTTP
       * request — everywhere else there is no client to blame, so those
       * classes are promoted back to code-fault. runWithContext inherits the
       * enclosing scope, so leaving this unset would let a request's marker
       * leak into background work started from inside the request.
       */
      [UNIT_OF_WORK_ATTRIBUTE_KEY]: UnitOfWork.HttpRequest,
      /*
       * Which deployment role served this. service.name cannot answer it: the
       * Helm chart runs the worker from the same image and entrypoint as the
       * API, so worker pods also report service.name="api".
       */
      [COMPONENT_ATTRIBUTE_KEY]: componentName,
    },
    () => {
      if (Telemetry.isSpanExportEnabled()) {
        SpanUtil.addAttributesToCurrentSpan({
          requestId: requestId,
          [UNIT_OF_WORK_ATTRIBUTE_KEY]: UnitOfWork.HttpRequest,
          [COMPONENT_ATTRIBUTE_KEY]: componentName,
        });
      }

      next();
    },
  );
});

export interface InitFuctionOptions {
  appName: string;
  port?: Port | undefined;
  isFrontendApp?: boolean;
  statusOptions: StatusAPIOptions;
  /*
   * Answer 503 with Retry-After for every route mounted after this call
   * until StartupGate.open() is called - for a service that keeps mounting
   * routes for a while after it starts listening (the App). The status
   * routes are mounted first and keep answering. See StartupGate.
   */
  useStartupGate?: boolean | undefined;
  /*
   * Whether this process reads or writes data protected by ENCRYPTION_SECRET.
   * The Runner does not: it reaches the server over its API and is never
   * handed the secret, so it passes false and does not repeat a warning about
   * a value it never holds (one setting the secret would not silence there).
   */
  usesEncryptionSecret?: boolean | undefined;
  getVariablesToRenderIndexPage?: (
    req: ExpressRequest,
    res: ExpressResponse,
  ) => Promise<JSONObject>;
}

type InitFunction = (
  options: InitFuctionOptions,
) => Promise<ExpressApplication>;

const init: InitFunction = async (
  data: InitFuctionOptions,
): Promise<ExpressApplication> => {
  const { appName, port, isFrontendApp = false } = data;

  logger.info(`App Version: ${AppVersion.toString()}`);

  /*
   * Said once per process at boot, where an operator reading the startup log
   * will see it. EnvironmentConfig computes the message but cannot log it
   * (Logger depends on EnvironmentConfig), so the entrypoint does.
   */
  if (data.usesEncryptionSecret !== false) {
    if (EncryptionSecretWarning) {
      logger.warn(EncryptionSecretWarning);
    }
  }

  for (const configWarning of getEnvironmentConfigWarnings()) {
    logger.warn(configWarning.message);
  }

  await Express.launchApplication(appName, port);
  LocalCache.setString("app", "name", appName);

  CommonAPI({
    appName,
    statusOptions: data.statusOptions,
  });

  /*
   * Ahead of the frontend static mounts and every catch-all below them, so a
   * service that answers "/*" with its index page cannot swallow a request for
   * a stylesheet.
   */
  mountVendorAssets(app);

  /*
   * After the status routes and the vendor assets, before everything the
   * service mounts later: those answer "starting" until the service opens
   * the gate.
   */
  if (data.useStartupGate) {
    app.use(StartupGate.middleware);
  }

  /*
   * The status routes above answer from now on, in place of those that
   * answered while the process connected to its datastores (BootStatus).
   */
  BootStatus.handOver();

  if (isFrontendApp) {
    // The entry script its page loads, as its build named it (FrontendEntryScript.ts).
    const getEntryScriptSrc: FrontendEntryScriptLocator =
      createFrontendEntryScriptLocator({
        distDirectory: path.resolve(process.cwd(), "public", "dist"),
        srcPrefix: `/${appName}/dist/`,
      });

    app.use(ExpressStatic("/usr/src/app/public"));

    app.get(
      [`/${appName}/env.js`, "/env.js"],
      async (req: ExpressRequest, res: ExpressResponse, next: NextFunction) => {
        try {
          sendFrontendEnvironmentResponse(req, res);
        } catch (err) {
          return next(err);
        }
      },
    );

    app.use(
      `/${appName}`,
      ExpressStatic(path.resolve(process.cwd(), "public")),
    );

    app.get(
      `/${appName}/dist/Index.js`,
      (_req: ExpressRequest, res: ExpressResponse) => {
        res.sendFile(path.resolve(process.cwd(), "public/dist/Index.js"));
      },
    );

    /*
     * Return 404 for missing static assets instead of falling through to SPA catch-all.
     * Without this, missing JS/CSS chunks get served as HTML (index.ejs),
     * which causes "Failed to fetch dynamically imported module" errors.
     */
    app.get(
      [`/${appName}/dist/*`, `/${appName}/assets/*`],
      (_req: ExpressRequest, res: ExpressResponse) => {
        res.status(404).send("Not found");
      },
    );

    app.get(
      ["/*", `/${appName}/*`],
      async (
        _req: ExpressRequest,
        res: ExpressResponse,
        next: NextFunction,
      ) => {
        try {
          const renderLogAttributes: LogAttributes =
            getLogAttributesFromRequest(_req as OneUptimeRequest);

          logger.debug("Rendering index page", renderLogAttributes);

          let variables: JSONObject = {};

          if (data.getVariablesToRenderIndexPage) {
            logger.debug(
              "Getting variables to render index page",
              renderLogAttributes,
            );
            try {
              const variablesToRenderIndexPage: JSONObject =
                await data.getVariablesToRenderIndexPage(_req, res);
              variables = {
                ...variables,
                ...variablesToRenderIndexPage,
              };
            } catch (error) {
              logger.error(error, renderLogAttributes);
            }
          }

          logger.debug(
            "Rendering index page with variables: ",
            renderLogAttributes,
          );
          logger.debug(variables, renderLogAttributes);

          if (res.headersSent) {
            logger.debug(
              "Response already sent while preparing index page. Skipping render.",
              renderLogAttributes,
            );
            return;
          }

          return res.render(path.resolve(process.cwd(), "views/index.ejs"), {
            enableGoogleTagManager: GoogleTagManagerEnabled,
            entryScriptSrc: getEntryScriptSrc(),
            ...variables,
          });
        } catch (err) {
          return next(err);
        }
      },
    );
  }

  return app;
};

const addDefaultRoutes: PromiseVoidFunction = async (): Promise<void> => {
  app.post("*", (req: ExpressRequest, res: ExpressResponse) => {
    return Response.sendErrorResponse(
      req,
      res,
      new NotFoundException(`Page not found - ${req.url}`),
    );
  });

  app.put("*", (req: ExpressRequest, res: ExpressResponse) => {
    return Response.sendErrorResponse(
      req,
      res,
      new NotFoundException(`Page not found - ${req.url}`),
    );
  });

  app.delete("*", (req: ExpressRequest, res: ExpressResponse) => {
    return Response.sendErrorResponse(
      req,
      res,
      new NotFoundException(`Page not found - ${req.url}`),
    );
  });

  app.get("*", (req: ExpressRequest, res: ExpressResponse) => {
    return Response.sendErrorResponse(
      req,
      res,
      new NotFoundException(`Page not found - ${req.url}`),
    );
  });

  // Attach Error Handler.
  app.use(expressErrorHandler);
};

// The status an Exception is answered with: its code, or 500 for one that is no status.
const statusOf: (exception: Exception) => number = (
  exception: Exception,
): number => {
  return StatusCode.isValidStatusCode(exception.code) ? exception.code : 500;
};

/*
 * A refusal of what the client sent - a route's next(err) with a
 * BadDataException, a NotAuthenticatedException and the rest of the 4xx
 * that say the fault is the client's - is logged at debug and counted by
 * its route, as Response.sendErrorResponse logs one (#10768): it comes from
 * anyone. Everything else, every 5xx, is logged at error, with the
 * request's attributes: its line carries the request's reference, which
 * the answer names (#12828).
 */
const logHandledError: (req: ExpressRequest, err: unknown) => void = (
  req: ExpressRequest,
  err: unknown,
): void => {
  if (err instanceof Exception && isClientRefusal(err, statusOf(err))) {
    ClientRefusalLog.log(req, err, statusOf(err));
    return;
  }

  logger.error(err, getLogAttributesFromRequest(req as OneUptimeRequest));
};

/**
 * The last-resort error handler: whatever it writes is what the browser reads,
 * so its job is to preserve the diagnosis rather than flatten it.
 *
 * Exported so the status-code handling can be asserted directly — see
 * Common/Tests/Server/Utils/StartServerErrorStatus.test.ts.
 */
export const expressErrorHandler: (
  err: Error | Exception | HTTPErrorResponse,
  _req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void = (
  err: Error | Exception | HTTPErrorResponse,
  _req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
): void => {
  /*
   * A body a body parser refused - over its route's limit (RequestBodyLimit),
   * JSON with more values than the route reads, JSON that does not parse -
   * is the client's: answered with its own 4xx and a sentence that says what
   * to do, never as a fault the server could not explain (#8419, #10183,
   * RequestBodyRefusal). Logged at debug, as GzipRequestBody logs its own
   * 413s: it is reached before anyone signs in, so a level the log sink
   * keeps by default would hand anyone a way to fill it, and it is nothing
   * for the on-call person to fix.
   */
  const bodyRefusal: RequestBodyRefusal | null = readRequestBodyRefusal(err);

  if (bodyRefusal) {
    logger.debug(
      `Refused a request body (${bodyRefusal.type}): answered ${bodyRefusal.status}.`,
      getLogAttributesFromRequest(_req as OneUptimeRequest),
    );

    if (res.headersSent) {
      next(err);
      return;
    }

    res.status(bodyRefusal.status);
    res.send({ error: bodyRefusal.message });
    return;
  }

  /*
   * A promise is logged once it settles, as what it was rejected with
   * (below): logged as it was handed on, its line held no error and no
   * stack to find by the answer's reference (#12828).
   */
  if (!(err instanceof Promise)) {
    logHandledError(_req, err);
  }

  // The id of the request, whose reference a 5xx answer names (#12828).
  const requestId: string | undefined = (_req as OneUptimeRequest | undefined)
    ?.requestId;

  /*
   * Deliberately does NOT record the exception on a span.
   *
   * There is no HTTP instrumentation (Telemetry.init passes an empty
   * `instrumentations` array) and nothing creates a request-scoped span, so at
   * this point the ambient span is either absent or an already-ENDED
   * @CaptureSpan span — and addEvent no-ops on an ended span. On the whole
   * BaseAPI CRUD surface this emitted exactly zero events while looking like
   * it emitted one.
   *
   * Where it DID fire was the handful of @CaptureSpan-decorated middleware
   * that swallow an error and call next(err) from inside their own still-open
   * span. There it wrote to a span the request does not own, and — because the
   * raw error was passed to span.recordException, and the SDK reads
   * `exception.code` before `exception.name` — it typed the event with the
   * HTTP status ("400", "422") instead of the class name. Those middleware now
   * rethrow instead of swallowing, so CaptureSpan's normalized recorder does
   * the right thing on the right span.
   */

  if (res.headersSent) {
    next(err);
    return;
  }

  if (err instanceof Promise) {
    err.catch((exception: Exception) => {
      logHandledError(_req, exception);

      const isStatus: boolean = StatusCode.isValidStatusCode(
        (exception as Exception)?.code,
      );

      if (isStatus && !isEmptyErrorPhrase((exception as Exception)?.message)) {
        res.status((exception as Exception).code);
        res.send(
          withServerErrorReference(
            {
              ...getErrorDetails(exception),
              error: (exception as Exception).message,
            },
            { status: (exception as Exception).code, requestId: requestId },
          ),
        );
      } else {
        sendUnexplainedError(_req, res, {
          status: isStatus ? (exception as Exception).code : 500,
          errorField: "error",
        });
      }
    });
  } else if (err instanceof HTTPErrorResponse) {
    const errorStatusCode: number = StatusCode.isValidStatusCode(err.statusCode)
      ? err.statusCode
      : 500;

    /*
     * Another service's answer is passed on as it came - with its own
     * reference, when it could not explain itself either - unless it says
     * nothing at all. A failure's answer that names no reference names
     * this request's, whose line above logged it (#12828).
     */
    if (isEmptyErrorPhrase(err.message)) {
      sendUnexplainedError(_req, res, {
        status: errorStatusCode,
        errorField: "error",
      });
      return;
    }

    const payload: unknown = err.jsonData ?? {
      error: err.message,
    };

    res.status(errorStatusCode);
    res.send(
      withServerErrorReference(payload, {
        status: errorStatusCode,
        requestId: requestId,
      }),
    );
  } else if (err instanceof Exception) {
    /*
     * ExceptionCode is not a status-code enum: NotImplementedException is 0,
     * GeneralException 1, APIException 2, BadOperationException 5,
     * WebRequestException 6. Handing one of those to res.status() makes Node's
     * writeHead throw ERR_HTTP_INVALID_STATUS_CODE, and Express's finalhandler
     * then answers with a bare HTML 500 — discarding the message this branch
     * exists to deliver. That is not hypothetical: an LLM provider that times
     * out or refuses the connection surfaces as an APIException (code 2), so
     * the operator's real diagnosis was being replaced by "Server Error".
     * Both sibling branches already guard; this one was the outlier.
     */
    const exception: Exception = err as Exception;

    const status: number = statusOf(exception);

    // A 503 that says when to try again carries Retry-After (#12925).
    Response.setRetryAfterOf(res, exception);

    /*
     * An Exception thrown with no message, or with only "Server Error"
     * (ServerException's default), explains as little as a TypeError.
     */
    if (isEmptyErrorPhrase(exception.message)) {
      sendUnexplainedError(_req, res, { status: status, errorField: "error" });
      return;
    }

    /*
     * Anything the exception adds goes beside its message, never over it,
     * as Response.sendErrorResponse sends it: a refusal's code, which a
     * program reads where the sentence may be reworded (NameTakenException,
     * #9855), reaches a client through a route's next(err) too. A failure's
     * answer names the request's reference beside them (#12828).
     */
    res.status(status);
    res.send(
      withServerErrorReference(
        { ...getErrorDetails(exception), error: exception.message },
        { status: status, requestId: requestId },
      ),
    );
  } else {
    /*
     * Not one of OneUptime's exceptions: a TypeError, a lost database
     * connection. Its message is a developer's, so it stays in the log.
     */
    sendUnexplainedError(_req, res, { status: 500, errorField: "error" });
  }
};

export default { init, addDefaultRoutes };
