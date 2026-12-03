import { ProbeConnectionRefusals } from "Common/Types/Probe/ProbeConnectionRefusals";
import ProbeAuthorization from "../../Middleware/ProbeAuthorization";
import ProbeSchedulingMiddleware from "../../Middleware/ProbeScheduling";
import TelemetryQueueService from "../../Services/Queue/TelemetryQueueService";
import { ProbeExpressRequest } from "../../Types/Request";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import { AppVersion } from "Common/Server/EnvironmentConfig";
import OpenStackCloudCheckService from "Common/Server/Services/OpenStackCloudCheckService";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import { OpenStackCheckReportOutcome } from "Common/Server/Utils/OpenStack/OpenStackCheckStore";
import OpenStackProbeMetrics, {
  OpenStackProbeMetricsPayload,
} from "Common/Server/Utils/OpenStack/OpenStackProbeMetrics";
import Response from "Common/Server/Utils/Response";
import ProbePendingWorkHints from "Common/Server/Utils/Probe/ProbePendingWorkHints";
import OneUptimeDate from "Common/Types/Date";
import { ProbePendingWorkFeature } from "Common/Types/Probe/ProbePendingWork";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import ProbeCapability from "Common/Types/Probe/ProbeCapability";
import {
  OPENSTACK_PROBE_API_CHECK_CONCURRENCY,
  OPENSTACK_PROBE_LIFECYCLE_CHECK_CONCURRENCY,
  OpenStackApiCheckJob,
  OpenStackCheckReport,
  OpenStackLifecycleCheckJob,
} from "Common/Types/OpenStack/OpenStackCheck";
import { readRunningOpenStackCloudIds } from "./OpenStackCollection";

/*
 * The probe's side of checking clouds from outside (see Types/OpenStack/OpenStackCheck for the
 * conversation):
 *
 *   POST /probe/openstack/checks/work    the checks due for this probe
 *   POST /probe/openstack/checks/report  what one check found
 *
 * As with collections, each route takes the probe from the AUTHENTICATED request and never from the
 * body, and every read and write is keyed on it. What a check found goes through the same ingest as
 * everything else a cloud sends, stamped with the cloud's name by the server, so monitors read it as
 * they read the rest.
 */

// What these routes need of the database: OpenStackCloudCheckService, over OpenStackCheckStore.
export interface OpenStackCheckWorkStore {
  claimApiChecks: (data: {
    probeId: ObjectID;
    runningIds: Array<string>;
    limit: number;
  }) => Promise<Array<OpenStackApiCheckJob>>;
  claimLifecycleChecks: (data: {
    probeId: ObjectID;
    runningIds: Array<string>;
    limit: number;
  }) => Promise<Array<OpenStackLifecycleCheckJob>>;
  recordReport: (data: {
    probeId: ObjectID;
    report: OpenStackCheckReport;
    scopeVersion: string;
  }) => Promise<OpenStackCheckReportOutcome>;
  // When the probe's next check comes due, after a claim found none (#12300).
  getNextCheckDueAt?: (data: {
    probeId: ObjectID;
    after: Date;
  }) => Promise<Date | null>;
}

export const OPENSTACK_CHECK_WORK_STORE: OpenStackCheckWorkStore = {
  claimApiChecks: async (data: {
    probeId: ObjectID;
    runningIds: Array<string>;
    limit: number;
  }): Promise<Array<OpenStackApiCheckJob>> => {
    return await OpenStackCloudCheckService.claimApiChecks(data);
  },
  claimLifecycleChecks: async (data: {
    probeId: ObjectID;
    runningIds: Array<string>;
    limit: number;
  }): Promise<Array<OpenStackLifecycleCheckJob>> => {
    return await OpenStackCloudCheckService.claimLifecycleChecks(data);
  },
  recordReport: async (data: {
    probeId: ObjectID;
    report: OpenStackCheckReport;
    scopeVersion: string;
  }): Promise<OpenStackCheckReportOutcome> => {
    return await OpenStackCloudCheckService.recordReport(data);
  },
  getNextCheckDueAt: async (data: {
    probeId: ObjectID;
    after: Date;
  }): Promise<Date | null> => {
    return await OpenStackCloudCheckService.getNextCheckDueAt(data);
  },
};

function readBody(req: ProbeExpressRequest): JSONObject {
  return req.body && typeof req.body === "object" && !Array.isArray(req.body)
    ? (req.body as JSONObject)
    : {};
}

export function createOpenStackCheckRouter(
  store: OpenStackCheckWorkStore,
): ExpressRouter {
  const router: ExpressRouter = Express.getRouter();

  router.post(
    "/probe/openstack/checks/work",
    ProbeAuthorization.isAuthorizedServiceMiddleware,
    /*
     * Under the probe scheduling limit (issue #8051); a refused request claims nothing and is
     * answered busy (ProbeSchedulingMiddleware): the checks stay due for the probe's next tick.
     * The ones it is running carry on; their reports are not held to the limit.
     */
    ProbeSchedulingMiddleware.limit(
      (req: ExpressRequest, res: ExpressResponse): void => {
        return Response.sendJsonObjectResponse(req, res, {
          apiChecks: [],
          lifecycleChecks: [],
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
        const probeId: ObjectID | undefined | null = req.probe?.id;

        if (!probeId) {
          return Response.sendErrorResponse(
            req,
            res,
            new BadDataException(ProbeConnectionRefusals.unknownProbe),
          );
        }

        /*
         * With telemetry ingestion switched off, what a check found could only be thrown away, and
         * a run that writes to someone's cloud should not happen for nothing.
         */
        if (TelemetryIngestionDisabled.isDisabled()) {
          ProbePendingWorkHints.recordPollOutcome(
            probeId,
            ProbePendingWorkFeature.OpenStackChecks,
            false,
          ).catch(() => {});
          return Response.sendJsonObjectResponse(req, res, {
            apiChecks: [],
            lifecycleChecks: [],
          });
        }

        const body: JSONObject = readBody(req);
        const runningApiIds: Array<string> = readRunningOpenStackCloudIds(
          body["runningApiCheckIds"],
        );
        const runningLifecycleIds: Array<string> = readRunningOpenStackCloudIds(
          body["runningLifecycleCheckIds"],
        );

        const apiLimit: number = Math.max(
          0,
          OPENSTACK_PROBE_API_CHECK_CONCURRENCY - runningApiIds.length,
        );
        const lifecycleLimit: number = Math.max(
          0,
          OPENSTACK_PROBE_LIFECYCLE_CHECK_CONCURRENCY -
            runningLifecycleIds.length,
        );

        // Before the claims read anything: see ProbePendingWorkState.
        const pollStartedAt: Date = OneUptimeDate.getCurrentDate();

        const apiChecks: Array<OpenStackApiCheckJob> =
          await store.claimApiChecks({
            probeId: probeId,
            runningIds: runningApiIds,
            limit: apiLimit,
          });

        const lifecycleChecks: Array<OpenStackLifecycleCheckJob> =
          await store.claimLifecycleChecks({
            probeId: probeId,
            runningIds: runningLifecycleIds,
            limit: lifecycleLimit,
          });

        const hasWork: boolean =
          apiChecks.length > 0 || lifecycleChecks.length > 0;
        if (hasWork) {
          ProbePendingWorkHints.recordPollOutcome(
            probeId,
            ProbePendingWorkFeature.OpenStackChecks,
            true,
            { pollStartedAt: pollStartedAt },
          ).catch(() => {});
        } else if (apiLimit > 0 && lifecycleLimit > 0) {
          /*
           * Nothing to run: the hints say when the next check comes due, so the probe asks
           * then, not only at its fallback poll (#12300).
           */
          const getNextCheckDueAt: OpenStackCheckWorkStore["getNextCheckDueAt"] =
            store.getNextCheckDueAt;

          ProbePendingWorkHints.recordEmptyPoll({
            probeId: probeId,
            feature: ProbePendingWorkFeature.OpenStackChecks,
            pollStartedAt: pollStartedAt,
            readNextDueAt: async (): Promise<Date | null> => {
              return getNextCheckDueAt
                ? await getNextCheckDueAt({
                    probeId: probeId,
                    after: pollStartedAt,
                  })
                : null;
            },
          }).catch(() => {});
        }

        return Response.sendJsonObjectResponse(req, res, {
          apiChecks: apiChecks as unknown as Array<JSONObject>,
          lifecycleChecks: lifecycleChecks as unknown as Array<JSONObject>,
        });
      } catch (err) {
        return next(err);
      }
    },
  );

  router.post(
    "/probe/openstack/checks/report",
    ProbeAuthorization.isAuthorizedServiceMiddleware,
    async (
      req: ProbeExpressRequest,
      res: ExpressResponse,
      next: NextFunction,
    ): Promise<void> => {
      try {
        const probeId: ObjectID | undefined | null = req.probe?.id;

        if (!probeId) {
          return Response.sendErrorResponse(
            req,
            res,
            new BadDataException(ProbeConnectionRefusals.unknownProbe),
          );
        }

        const report: OpenStackCheckReport = readBody(
          req,
        ) as unknown as OpenStackCheckReport;

        const outcome: OpenStackCheckReportOutcome = await store.recordReport({
          probeId: probeId,
          report: report,
          scopeVersion: AppVersion,
        });

        if (!outcome.accepted || !outcome.projectId) {
          return Response.sendJsonObjectResponse(req, res, {
            accepted: false,
            reason: outcome.reason || "The report was not accepted.",
          });
        }

        let queuedResourceCount: number = 0;

        if (!TelemetryIngestionDisabled.isDisabled()) {
          const payload: OpenStackProbeMetricsPayload =
            OpenStackProbeMetrics.prepare({
              resourceMetrics: outcome.resourceMetrics,
              cloudName: outcome.cloudName || "",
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
          }
        }

        logger.debug(
          `OpenStack check ${report.openStackCloudCheckId} by probe ${probeId.toString()}: ${report.kind}, ${queuedResourceCount} resource(s) queued for ingest.`,
        );

        return Response.sendJsonObjectResponse(req, res, {
          accepted: true,
          queuedResourceCount: queuedResourceCount,
        });
      } catch (err) {
        return next(err);
      }
    },
  );

  return router;
}

export default createOpenStackCheckRouter(OPENSTACK_CHECK_WORK_STORE);
