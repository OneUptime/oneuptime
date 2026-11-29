import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import { ONEUPTIME_BASE_URL } from "../Config";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/Utils/API";
import logger from "Common/Server/Utils/Logger";
import RunnerAPIRequest from "../Utils/RunnerAPIRequest";
import RunnerCapabilities from "../Utils/RunnerCapabilities";

const router: ExpressRouter = Express.getRouter();

export const QUEUE_SIZE_CACHE_TTL_MS: number = 10_000;

interface CachedQueueSize {
  value: number;
  expiresAt: number;
}

let cachedQueueSize: CachedQueueSize | null = null;
let inFlightQueueSizeFetch: Promise<number> | null = null;

export function resetQueueSizeCache(): void {
  cachedQueueSize = null;
  inFlightQueueSizeFetch = null;
}

async function fetchPendingQueueSize(): Promise<number> {
  const pendingTaskCountUrl: URL = URL.fromString(
    ONEUPTIME_BASE_URL.toString(),
  ).addRoute("/api/ai-agent-task/get-pending-task-count");

  logger.debug(
    "Fetching pending task count from OneUptime API for KEDA scaling",
  );

  // Use AI Agent authentication (AI Agent key and AI Agent ID)
  const requestBody: JSONObject = RunnerAPIRequest.getDefaultRequestBody();

  const result: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.fetch<JSONObject>({
      method: HTTPMethod.POST,
      url: pendingTaskCountUrl,
      data: requestBody,
      headers: {},
      options: RunnerAPIRequest.getDefaultRequestOptions(),
    });

  if (result instanceof HTTPErrorResponse) {
    logger.error("Error fetching pending task count from OneUptime API");
    logger.error(result);
    throw result;
  }

  logger.debug("Pending task count fetched successfully from OneUptime API");
  logger.debug(result.data);

  // Extract count from the response - this is the number of tasks pending to be processed
  let queueSize: number = (result.data["count"] as number) || 0;

  // if string then convert to number
  if (typeof queueSize === "string") {
    const parsedQueueSize: number = parseInt(queueSize, 10);
    if (!isNaN(parsedQueueSize)) {
      queueSize = parsedQueueSize;
    } else {
      logger.warn("Pending task count is not a valid number, defaulting to 0");
      queueSize = 0;
    }
  }

  return queueSize;
}

/*
 * Metrics endpoint for Keda autoscaling
 * Returns the number of pending AI agent tasks (cached for 10s with
 * single-flight deduplication so rapid KEDA scrapes don't hammer the API).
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
       * A Runner that takes no AI code fixes now - one the server grants
       * none (a global Runner a master admin turned them off for, a
       * project's Runner no repository works on), or whose host turned them
       * off - has none waiting for it: 0, without asking OneUptime, whose
       * code-fix routes refuse its key while it takes none. KEDA then scales
       * it on nothing, rather than on an error.
       */
      if (!RunnerCapabilities.resolve().canRunCodeFixTasks) {
        cachedQueueSize = null;
        return Response.sendJsonObjectResponse(req, res, {
          queueSize: 0,
        });
      }

      const now: number = Date.now();
      if (cachedQueueSize && now < cachedQueueSize.expiresAt) {
        return Response.sendJsonObjectResponse(req, res, {
          queueSize: cachedQueueSize.value,
        });
      }

      if (!inFlightQueueSizeFetch) {
        inFlightQueueSizeFetch = fetchPendingQueueSize()
          .then((value: number): number => {
            cachedQueueSize = {
              value,
              expiresAt: Date.now() + QUEUE_SIZE_CACHE_TTL_MS,
            };
            return value;
          })
          .finally((): void => {
            inFlightQueueSizeFetch = null;
          });
      }

      const queueSize: number = await inFlightQueueSizeFetch;

      logger.debug(`Pending task count for KEDA: ${queueSize}`);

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

export default router;
