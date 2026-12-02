import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import { PROBE_INGEST_URL } from "../Config";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/Utils/API";
import logger from "Common/Server/Utils/Logger";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import ProbeAPIRequest from "../Utils/ProbeAPIRequest";
import {
  getNetworkDevicePollConcurrencyStatus,
  NetworkDevicePollConcurrencyStatus,
} from "../Jobs/NetworkDevice/FetchList";

const router: ExpressRouter = Express.getRouter();

/*
 * Metrics endpoint for KEDA autoscaling.
 * Returns the combined count of pending monitors and due network-device polls
 * waiting for this probe (ProbePendingWorkCount on the control plane).
 */
router.get(
  "/queue-size",
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      /*
       * Get the pending work count (monitors + network devices) for this
       * specific probe from the ProbeIngest API.
       */

      // If the probe hasn't registered yet, return 0 so KEDA doesn't error out
      const probeId: string | undefined =
        LocalCache.getString("PROBE", "PROBE_ID") || process.env["PROBE_ID"];

      if (!probeId) {
        logger.debug(
          "Probe not yet registered, returning queue size 0 for KEDA",
        );
        return Response.sendJsonObjectResponse(req, res, {
          queueSize: 0,
        });
      }

      const pendingWorkUrl: URL = URL.fromString(
        PROBE_INGEST_URL.toString(),
      ).addRoute("/monitor/pending-count");

      logger.debug(
        "Fetching pending work count (monitors and network devices) from ProbeIngest API for KEDA scaling",
      );

      // Use probe authentication (probe key and probe ID)
      const requestBody: JSONObject = ProbeAPIRequest.getDefaultRequestBody();

      const result: HTTPResponse<JSONObject> | HTTPErrorResponse =
        await API.fetch<JSONObject>({
          method: HTTPMethod.POST,
          url: pendingWorkUrl,
          data: requestBody,
          headers: {},
          options: ProbeAPIRequest.getDefaultRequestOptions(pendingWorkUrl),
        });

      if (result instanceof HTTPErrorResponse) {
        logger.error("Error fetching pending work count from ProbeIngest API");
        logger.error(result);
        throw result;
      }

      logger.debug(
        "Pending work count fetched successfully from ProbeIngest API",
      );
      logger.debug(result.data);

      // Extract combined pending work count (monitors + due network devices)
      let queueSize: number = (result.data["count"] as number) || 0;

      // if string then convert to number
      if (typeof queueSize === "string") {
        const parsedQueueSize: number = parseInt(queueSize, 10);
        if (!isNaN(parsedQueueSize)) {
          queueSize = parsedQueueSize;
        } else {
          logger.warn(
            "Pending work count is not a valid number, defaulting to 0",
          );
          queueSize = 0;
        }
      }

      logger.debug(`Pending work count for KEDA: ${queueSize}`);

      return Response.sendJsonObjectResponse(req, res, {
        queueSize: queueSize,
      });
    } catch (err) {
      logger.error("Error in metrics queue-size endpoint");
      logger.error(err);
      return next(err);
    }
  },
);

/*
 * Live network-device polling concurrency snapshot for this probe replica:
 * lets operators inspect directly whether PROBE_NETWORK_DEVICE_POLL_CONCURRENCY
 * slots are saturated without waiting for or grepping periodic warn logs.
 */
router.get(
  "/network-device-poll",
  (req: ExpressRequest, res: ExpressResponse, next: NextFunction): void => {
    try {
      const status: NetworkDevicePollConcurrencyStatus =
        getNetworkDevicePollConcurrencyStatus();

      return Response.sendJsonObjectResponse(
        req,
        res,
        status as unknown as JSONObject,
      );
    } catch (err) {
      logger.error("Error in metrics network-device-poll endpoint");
      logger.error(err);
      return next(err);
    }
  },
);

export default router;
