import BadDataException from "Common/Types/Exception/BadDataException";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";
import ExceptionMessages from "Common/Types/Exception/ExceptionMessages";
import { JSONObject } from "Common/Types/JSON";
import MonitorType from "Common/Types/Monitor/MonitorType";
import MonitorService from "Common/Server/Services/MonitorService";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
  headerValueToString,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import Response from "Common/Server/Utils/Response";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ProjectService from "Common/Server/Services/ProjectService";
import TelemetryQueueService from "../../Services/Queue/TelemetryQueueService";
import { ingestMetricsMiddleware } from "../../Middleware/IngestRequestMetrics";
import OneUptimeDate from "Common/Types/Date";
import ServerProcessWatch from "Common/Utils/Monitor/ServerProcessWatch";

const router: ExpressRouter = Express.getRouter();

export const SERVER_MONITOR_INGEST_RETRY_AFTER_SECONDS: number = 5;
export const SERVER_MONITOR_INGEST_QUEUE_UNAVAILABLE_MESSAGE: string =
  "OneUptime's monitoring queue is temporarily unavailable. Retry this server monitor report shortly.";
export const SERVER_MONITOR_AGENT_VERSION_HEADER: string =
  "x-oneuptime-agent-version";

const MAX_AGENT_VERSION_LENGTH: number = 128;

/*
 * Backpressure answer when the queue cannot accept a server monitor report:
 * 503 with Retry-After so the InfrastructureAgent backs off and retries
 * instead of silently losing heartbeats behind a premature HTTP 200 (#12030).
 */
function sendQueueUnavailableResponse(
  req: ExpressRequest,
  res: ExpressResponse,
): void {
  if (typeof res.setHeader === "function") {
    res.setHeader(
      "Retry-After",
      String(SERVER_MONITOR_INGEST_RETRY_AFTER_SECONDS),
    );
  }

  return Response.sendErrorResponse(
    req,
    res,
    new ServiceUnavailableException(
      SERVER_MONITOR_INGEST_QUEUE_UNAVAILABLE_MESSAGE,
    ),
  );
}

function readAgentVersionHeader(req: ExpressRequest): string | undefined {
  const rawHeader: string | undefined = headerValueToString(
    req.headers?.[SERVER_MONITOR_AGENT_VERSION_HEADER],
  );

  if (!rawHeader) {
    return undefined;
  }

  const trimmed: string = rawHeader.trim();

  if (!trimmed) {
    return undefined;
  }

  return trimmed.slice(0, MAX_AGENT_VERSION_LENGTH);
}

/*
 * Capture agentVersion from the X-OneUptime-Agent-Version header onto the
 * nested serverMonitorResponse object when not already populated in the body,
 * leaving older agents that send neither header nor field untouched.
 */
function withAgentVersion(
  serverMonitorResponse: JSONObject,
  headerAgentVersion: string | undefined,
): JSONObject {
  if (!headerAgentVersion) {
    return serverMonitorResponse;
  }

  const nested: unknown = serverMonitorResponse["serverMonitorResponse"];

  if (!nested || typeof nested !== "object" || Array.isArray(nested)) {
    return serverMonitorResponse;
  }

  const nestedRecord: JSONObject = nested as JSONObject;
  const existingVersion: unknown = nestedRecord["agentVersion"];

  if (typeof existingVersion === "string" && existingVersion.trim()) {
    return serverMonitorResponse;
  }

  return {
    ...serverMonitorResponse,
    serverMonitorResponse: {
      ...nestedRecord,
      agentVersion: headerAgentVersion,
    },
  };
}

// an api to see if secret key is valid
router.get(
  "/server-monitor/secret-key/verify/:secretkey",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const monitorSecretKeyAsString: string | undefined =
        req.params["secretkey"];

      if (!monitorSecretKeyAsString) {
        throw new BadDataException("Invalid Secret Key");
      }

      // Found by the key's lookup hash: the key is kept encrypted (#9012).
      const monitor: Monitor | null =
        await MonitorService.findOneByPresentedKey({
          column: "serverMonitorSecretKey",
          presentedKey: monitorSecretKeyAsString,
          query: {
            monitorType: MonitorType.Server,
            project: {
              ...ProjectService.getActiveProjectStatusQuery(),
            },
          },
          select: {
            _id: true,
            monitorSteps: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (!monitor) {
        throw new BadDataException(ExceptionMessages.MonitorNotFound);
      }

      /*
       * With the answer, what the monitor's process filters name: the agent
       * looks for them among every process, not only the 100 it details,
       * from now until it asks again, 5 minutes on (#12655). An older agent
       * reads only the status.
       */
      return Response.sendJsonObjectResponse(req, res, {
        watchedProcesses: ServerProcessWatch.fromMonitorSteps(
          monitor.monitorSteps,
        ) as JSONObject,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/server-monitor/response/ingest/:secretkey",
  ingestMetricsMiddleware("server-monitor", "server-monitor"),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      /*
       * The moment OneUptime received this report, before any queueing: a
       * page its evaluation starts is timed from it (OnCallPageTiming).
       */
      const receivedAt: Date = OneUptimeDate.getCurrentDate();

      const monitorSecretKeyAsString: string | undefined =
        req.params["secretkey"];

      if (!monitorSecretKeyAsString) {
        throw new BadDataException("Invalid Secret Key");
      }

      let serverMonitorResponse: JSONObject;
      if (Buffer.isBuffer(req.body)) {
        /*
         * GzipRequestBodyMiddleware inflates Content-Encoding: gzip payloads
         * from the InfrastructureAgent into a Buffer on req.body. Parse it
         * back into a JSON object before sending the early 200 response so
         * malformed payloads fail fast with 400 and valid payloads enter the
         * queue in the same shape as uncompressed JSON.
         */
        try {
          const parsed: unknown = JSON.parse(req.body.toString("utf8"));
          if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
            throw new BadDataException("Request body must be a JSON object.");
          }
          serverMonitorResponse = parsed as JSONObject;
        } catch (parseErr: unknown) {
          if (parseErr instanceof BadDataException) {
            throw parseErr;
          }
          throw new BadDataException("Invalid JSON payload.");
        }
      } else {
        serverMonitorResponse = req.body as JSONObject;
      }

      serverMonitorResponse = withAgentVersion(
        serverMonitorResponse,
        readAgentVersionHeader(req),
      );

      /*
       * Await queue admission BEFORE sending HTTP 200 so queue/Valkey errors
       * return 503 with Retry-After and the agent retries instead of silently
       * dropping heartbeats behind a premature success (#12030).
       */
      try {
        await TelemetryQueueService.addServerMonitorIngestJob({
          secretKey: monitorSecretKeyAsString,
          serverMonitorResponse: serverMonitorResponse,
          receivedAt: receivedAt,
        });
      } catch (enqueueErr) {
        logger.error(
          "Failed to enqueue server monitor report; returning 503 for retry.",
          { service: "telemetry" },
        );
        logger.error(enqueueErr, { service: "telemetry" });
        return sendQueueUnavailableResponse(req, res);
      }

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
