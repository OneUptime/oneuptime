import ProbeAuthorization from "../../Middleware/ProbeAuthorization";
import { PROBE_COLLECTION_MIDDLEWARES } from "../../Middleware/ProbeCollectionRequest";
import ProbeSchedulingMiddleware from "../../Middleware/ProbeScheduling";
import TelemetryQueueService from "../../Services/Queue/TelemetryQueueService";
import { ProbeExpressRequest } from "../../Types/Request";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import HostConnectionTestService from "Common/Server/Services/HostConnectionTestService";
import HostService from "Common/Server/Services/HostService";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import HostProbeMetrics, {
  HostProbeMetricsPayload,
} from "Common/Server/Utils/HostCollection/HostProbeMetrics";
import { HostCollectionReportOutcome } from "Common/Server/Utils/HostCollection/HostProbeCollectionStore";
import ProbePendingWorkHints from "Common/Server/Utils/Probe/ProbePendingWorkHints";
import Response from "Common/Server/Utils/Response";
import OneUptimeDate from "Common/Types/Date";
import BadDataException from "Common/Types/Exception/BadDataException";
import {
  HOST_PROBE_COLLECTION_CONCURRENCY,
  HOST_PROBE_TEST_BATCH_SIZE,
  HostCollectionJob,
  HostCollectionReport,
  HostConnectionTestJob,
  HostConnectionTestReport,
} from "Common/Types/HostCollection/HostProbeCollection";
import { JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import ProbeCapability from "Common/Types/Probe/ProbeCapability";
import { ProbePendingWorkFeature } from "Common/Types/Probe/ProbePendingWork";

/*
 * ProbeIngest routes for agentless host monitoring (#13570), mirroring
 * VMwareCollection, OpenStackCollection, StorageArrayCollection, and
 * XcpNgCollection:
 *
 *   POST /probe/host/work        claims due agentless hosts + pending tests
 *   POST /probe/host/collection  records collection outcome & queues OTLP metrics
 *   POST /probe/host/test        records connection test outcome
 *
 * Every route derives the probe solely from the authenticated probe request
 * (never from the request body). /probe/host/collection authenticates headers
 * before body inflation via PROBE_COLLECTION_MIDDLEWARES.
 */

const router: ExpressRouter = Express.getRouter();

const MAX_RUNNING_IDS_PER_REQUEST: number = 200;

function readBody(req: ProbeExpressRequest): JSONObject {
  return req.body && typeof req.body === "object" && !Array.isArray(req.body)
    ? (req.body as JSONObject)
    : {};
}

function getProbeId(req: ProbeExpressRequest): ObjectID | null {
  return req.probe?.id || null;
}

export function readRunningHostIds(value: unknown): Array<string> {
  if (!Array.isArray(value)) {
    return [];
  }

  return value
    .filter((id: unknown): id is string => {
      return typeof id === "string" && ObjectID.isValidUUID(id.trim());
    })
    .map((id: string): string => {
      return id.trim();
    })
    .slice(0, MAX_RUNNING_IDS_PER_REQUEST);
}

export function getHostCollectionClaimLimit(runningCount: number): number {
  return Math.max(0, HOST_PROBE_COLLECTION_CONCURRENCY - runningCount);
}

router.post(
  "/probe/host/work",
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  ProbeSchedulingMiddleware.limit(
    (req: ExpressRequest, res: ExpressResponse): void => {
      return Response.sendJsonObjectResponse(req, res, {
        collections: [],
        tests: [],
      });
    },
    { retriesWhenBusy: ProbeCapability.RetryAllWorkWhenBusy },
  ),
  async (
    req: ProbeExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const probeId: ObjectID | null = getProbeId(req);

      if (!probeId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "OneUptime does not know this probe. Check the probe key and probe ID it runs with.",
          ),
        );
      }

      const runningIds: Array<string> = readRunningHostIds(
        readBody(req)["runningHostIds"],
      );
      const collectionClaimLimit: number = getHostCollectionClaimLimit(
        runningIds.length,
      );
      const pollStartedAt: Date = OneUptimeDate.getCurrentDate();

      const collections: Array<HostCollectionJob> =
        TelemetryIngestionDisabled.isDisabled()
          ? []
          : await HostService.claimForProbeCollection({
              probeId,
              runningHostIds: runningIds,
              limit: collectionClaimLimit,
            });

      const tests: Array<HostConnectionTestJob> =
        await HostConnectionTestService.claimPendingTests({
          probeId,
          limit: HOST_PROBE_TEST_BATCH_SIZE,
        });

      const hasWork: boolean = collections.length > 0 || tests.length > 0;

      if (hasWork || TelemetryIngestionDisabled.isDisabled()) {
        ProbePendingWorkHints.recordPollOutcome(
          probeId,
          ProbePendingWorkFeature.HostCollection,
          hasWork,
          { pollStartedAt },
        ).catch(() => {});
      } else if (collectionClaimLimit > 0) {
        ProbePendingWorkHints.recordEmptyPoll({
          probeId,
          feature: ProbePendingWorkFeature.HostCollection,
          pollStartedAt,
          readNextDueAt: async (): Promise<Date | null> => {
            return await HostService.getNextProbeCollectionDueAt({
              probeId,
              after: pollStartedAt,
            });
          },
        }).catch(() => {});
      }

      return Response.sendJsonObjectResponse(req, res, {
        collections: collections as unknown as Array<JSONObject>,
        tests: tests as unknown as Array<JSONObject>,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/probe/host/collection",
  ...PROBE_COLLECTION_MIDDLEWARES,
  async (
    req: ProbeExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const probeId: ObjectID | null = getProbeId(req);

      if (!probeId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "OneUptime does not know this probe. Check the probe key and probe ID it runs with.",
          ),
        );
      }

      const report: HostCollectionReport = readBody(
        req,
      ) as unknown as HostCollectionReport;

      if (
        !report ||
        typeof report.hostId !== "string" ||
        typeof report.succeeded !== "boolean"
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "A host collection report must include hostId and succeeded.",
          ),
        );
      }

      const outcome: HostCollectionReportOutcome =
        await HostService.recordProbeCollectionReport({
          probeId,
          report,
        });

      if (!outcome.accepted || !outcome.projectId || !outcome.hostIdentifier) {
        return Response.sendJsonObjectResponse(req, res, {
          accepted: false,
          reason:
            outcome.reason || "The host collection report was not accepted.",
        });
      }

      let queuedResourceCount: number = 0;
      let queuedDatapointCount: number = 0;

      if (
        report.succeeded &&
        !TelemetryIngestionDisabled.isDisabled() &&
        Array.isArray(report.resourceMetrics) &&
        report.resourceMetrics.length > 0
      ) {
        const payload: HostProbeMetricsPayload = HostProbeMetrics.prepare({
          resourceMetrics: report.resourceMetrics,
          hostIdentifier: outcome.hostIdentifier,
          osType: outcome.osType,
        });

        if (payload.resourceCount > 0) {
          await TelemetryQueueService.addMetricIngestJob({
            projectId: outcome.projectId,
            body: { resourceMetrics: payload.resourceMetrics },
            headers: {},
            productType: ProductType.Metrics,
            bodyIsPlainJson: true,
          } as unknown as TelemetryRequest);

          queuedResourceCount = payload.resourceCount;
          queuedDatapointCount = payload.datapointCount;
        }
      }

      return Response.sendJsonObjectResponse(req, res, {
        accepted: true,
        queuedResourceCount,
        queuedDatapointCount,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/probe/host/test",
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ProbeExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const probeId: ObjectID | null = getProbeId(req);

      if (!probeId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "OneUptime does not know this probe. Check the probe key and probe ID it runs with.",
          ),
        );
      }

      const report: HostConnectionTestReport = readBody(
        req,
      ) as unknown as HostConnectionTestReport;

      if (
        !report ||
        typeof report.hostConnectionTestId !== "string" ||
        typeof report.succeeded !== "boolean"
      ) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            "A host connection test report must include hostConnectionTestId and succeeded.",
          ),
        );
      }

      const accepted: boolean =
        await HostConnectionTestService.recordTestReport({
          probeId,
          report,
        });

      return Response.sendJsonObjectResponse(req, res, {
        accepted,
      });
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
