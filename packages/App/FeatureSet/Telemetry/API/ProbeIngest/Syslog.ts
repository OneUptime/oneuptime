import {
  ProbeConnectionRefusals,
  getUnreadableProbeReport,
} from "Common/Types/Probe/ProbeConnectionRefusals";
import ProbeAuthorization from "../../Middleware/ProbeAuthorization";
import { readProbeBatchBody } from "../../Middleware/ProbeBatchBody";
import { ProbeExpressRequest } from "../../Types/Request";
import ProbeRequest from "../../Utils/ProbeRequest";
import ProbeSyslogIngestService from "../../Services/ProbeSyslogIngestService";
import { ingestMetricsMiddleware } from "../../Middleware/IngestRequestMetrics";
import BadDataException from "Common/Types/Exception/BadDataException";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import logger from "Common/Server/Utils/Logger";

const router: ExpressRouter = Express.getRouter();

export const PROBE_SYSLOG_RETRY_AFTER_SECONDS: number = 5;
export const PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE: string =
  "OneUptime could not store this batch of syslog messages right now. Send it again shortly.";

/*
 * The answer when a batch could not be written: 503 with Retry-After, which
 * the probe's syslog receiver retries (Probe/Services/SyslogReceiver.ts).
 * Nothing of the batch was written - ProbeSyslogIngestService writes a
 * batch to ClickHouse in one insert - so sending it again cannot duplicate
 * any of it.
 */
function sendStorageUnavailableResponse(
  req: ExpressRequest,
  res: ExpressResponse,
): void {
  if (typeof res.setHeader === "function") {
    res.setHeader("Retry-After", String(PROBE_SYSLOG_RETRY_AFTER_SECONDS));
  }

  return Response.sendErrorResponse(
    req,
    res,
    new ServiceUnavailableException(PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE),
  );
}

/*
 * The syslog a probe's receiver heard, a batch at a time. The probe is
 * answered once the batch is written; what happens to each message - whose
 * format it is, whether it is a network event, whose device it is from - is
 * ProbeSyslogIngestService's.
 */
router.post(
  "/probe/syslog",
  TelemetryIngestionDisabled.middleware,
  ingestMetricsMiddleware("logs", "probe-syslog"),
  readProbeBatchBody,
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ProbeExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const rawMessages: unknown = req.body["syslogMessages"];

      if (!Array.isArray(rawMessages) || rawMessages.length === 0) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            getUnreadableProbeReport({
              report: "syslog messages",
              problem: "syslogMessages is missing or empty",
            }),
          ),
        );
      }

      // The probe that heard these messages: the one that authenticated.
      const probeId: ObjectID | null = ProbeRequest.getProbeId(req);

      if (!probeId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      /*
       * Written BEFORE the probe is answered. This answered first and wrote
       * after, so a batch ClickHouse then refused was lost with the probe
       * told it had arrived: it never sent it again, and the device's log
       * lines were simply missing. Now a batch that could not be written is
       * answered 503, and the probe sends it again.
       */
      try {
        await ProbeSyslogIngestService.processSyslogMessages(
          probeId,
          rawMessages as Array<JSONObject>,
        );
      } catch (err) {
        logger.error(
          `Probe syslog ingest: could not write a batch of ${rawMessages.length} message(s) from probe ${probeId.toString()}; answering 503 so the probe sends it again.`,
        );
        logger.error(err);
        return sendStorageUnavailableResponse(req, res);
      }

      return Response.sendJsonObjectResponse(req, res, {
        result: "processing",
      });
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
