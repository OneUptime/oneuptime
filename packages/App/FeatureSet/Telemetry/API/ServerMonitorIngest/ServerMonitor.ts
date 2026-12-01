import BadDataException from "Common/Types/Exception/BadDataException";
import ExceptionMessages from "Common/Types/Exception/ExceptionMessages";
import { JSONObject } from "Common/Types/JSON";
import MonitorType from "Common/Types/Monitor/MonitorType";
import MonitorService from "Common/Server/Services/MonitorService";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ProjectService from "Common/Server/Services/ProjectService";
import TelemetryQueueService from "../../Services/Queue/TelemetryQueueService";
import { ingestMetricsMiddleware } from "../../Middleware/IngestRequestMetrics";
import OneUptimeDate from "Common/Types/Date";

const router: ExpressRouter = Express.getRouter();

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
          },
          props: {
            isRoot: true,
          },
        });

      if (!monitor) {
        throw new BadDataException(ExceptionMessages.MonitorNotFound);
      }

      return Response.sendEmptySuccessResponse(req, res);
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

      // return the response early.
      Response.sendEmptySuccessResponse(req, res);

      // Add to queue for asynchronous processing
      await TelemetryQueueService.addServerMonitorIngestJob({
        secretKey: monitorSecretKeyAsString,
        serverMonitorResponse: serverMonitorResponse,
        receivedAt: receivedAt,
      });

      return;
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
