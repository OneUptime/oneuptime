import { ProbeConnectionRefusals } from "Common/Types/Probe/ProbeConnectionRefusals";
import ProbeAuthorization from "../../Middleware/ProbeAuthorization";
import ProbeSchedulingMiddleware from "../../Middleware/ProbeScheduling";
import { ProbeExpressRequest } from "../../Types/Request";
import MonitorUtil from "../../Utils/Monitor";
import ProbeStepGate, { ItemForProbeKind } from "../../Utils/ProbeStepGate";
import PROBE_STEP_NEEDS from "../../Utils/ProbeStepNeeds";
import NetworkDeviceHydrationUtil from "Common/Server/Utils/Monitor/NetworkDeviceHydrationUtil";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import ProbeCapability from "Common/Types/Probe/ProbeCapability";
import { ProbePendingWorkFeature } from "Common/Types/Probe/ProbePendingWork";
import ProbeSyntheticClaimLimit, {
  PROBE_SYNTHETIC_LIMIT_FIELD,
} from "Common/Types/Probe/ProbeSyntheticClaimLimit";
import ProbeMonitorsDue from "Common/Types/Probe/ProbeMonitorsDue";
import ProbePendingWorkHints from "Common/Server/Utils/Probe/ProbePendingWorkHints";
import MonitorProbeService, {
  ClaimedMonitorProbe,
  MonitorsDueAfterClaim,
} from "Common/Server/Services/MonitorProbeService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import Express, {
  ExpressRequest,
  ExpressResponse,
  ExpressRouter,
  NextFunction,
} from "Common/Server/Utils/Express";
import logger, {
  getLogAttributesFromRequest,
} from "Common/Server/Utils/Logger";
import Response from "Common/Server/Utils/Response";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorTest from "Common/Models/DatabaseModels/MonitorTest";
import MonitorTestService from "Common/Server/Services/MonitorTestService";
import MonitorSecret from "Common/Models/DatabaseModels/MonitorSecret";
import ClaimedMonitor from "Common/Server/Utils/Probe/ClaimedMonitor";
import ProbePendingCount from "Common/Server/Utils/Probe/ProbePendingCount";
import ProbePendingWorkCount from "../../Utils/ProbePendingWorkCount";
import ProbeSchedulingLane from "Common/Server/Utils/Probe/ProbeSchedulingLane";
import {
  PROBE_SCHEDULING_BUSY_RETRY_AFTER_SECONDS,
  ProbeSchedulingBusyError,
} from "Common/Server/Utils/Probe/ProbeSchedulingLimiter";

const router: ExpressRouter = Express.getRouter();

/*
 * This API returns the count of monitors pending to be probed for the authenticated probe.
 * Used by KEDA for autoscaling probes based on pending monitor count.
 */
router.post(
  "/monitor/pending-count",
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      if (
        !(req as ProbeExpressRequest).probe ||
        !(req as ProbeExpressRequest).probe?.id
      ) {
        logger.error(
          "Probe not found for pending-count request",
          getLogAttributesFromRequest(req as any),
        );

        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      const probeId: ObjectID = (req as ProbeExpressRequest).probe!.id!;

      if (!probeId) {
        logger.error(
          "Probe ID not found for pending-count request",
          getLogAttributesFromRequest(req as any),
        );

        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      /*
       * The monitors and network-device polls waiting for this probe, by each
       * claim's own rule, up to PENDING_PROBE_WORK_COUNT_CAP - far more than
       * autoscaling reads (ProbePendingWorkCount.countDueForProbe). Counted
       * under the probe scheduling limit; while this server is too busy to
       * count in time, the probe's last count, never 0 (ProbePendingCount).
       */
      let pendingCount: number;

      try {
        pendingCount = await ProbePendingCount.get(
          probeId.toString(),
          (): Promise<number> => {
            return ProbePendingWorkCount.countDueForProbe({
              probeId: probeId,
              dueAt: OneUptimeDate.getCurrentDate(),
            });
          },
        );
      } catch (err) {
        if (err instanceof ProbeSchedulingBusyError) {
          /*
           * Busy, and no last count to give: an error, which the autoscaler
           * reads as "no reading" and keeps the replicas it has, never a 0
           * that would scale the probe down.
           */
          res.setHeader(
            "Retry-After",
            String(PROBE_SCHEDULING_BUSY_RETRY_AFTER_SECONDS),
          );
          res.status(429).send({ message: err.message });
          return;
        }

        throw err;
      }

      logger.debug(
        `Pending monitor count for probe ${probeId.toString()}: ${pendingCount}`,
        getLogAttributesFromRequest(req as any),
      );

      return Response.sendJsonObjectResponse(req, res, {
        count: pendingCount,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/monitor/list",
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  /*
   * Under the probe scheduling limit, isolated in its own MonitorList lane
   * so auxiliary feature polls can never starve core monitor check dispatch
   * (#11745); a refused request claims nothing and is answered busy.
   */
  ProbeSchedulingMiddleware.limit(
    (req: ExpressRequest, res: ExpressResponse): void => {
      return Response.sendEntityArrayResponse(
        req,
        res,
        [],
        new PositiveNumber(0),
        Monitor,
      );
    },
    { lane: ProbeSchedulingLane.MonitorList },
  ),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    logger.debug(
      "Monitor list API called",
      getLogAttributesFromRequest(req as any),
    );

    try {
      const data: JSONObject = req.body;
      const limit: number = (data["limit"] as number) || 100;

      logger.debug(
        "Monitor list API called with limit: " + limit,
        getLogAttributesFromRequest(req as any),
      );
      logger.debug("Data:", getLogAttributesFromRequest(req as any));
      logger.debug(data, getLogAttributesFromRequest(req as any));

      if (
        !(req as ProbeExpressRequest).probe ||
        !(req as ProbeExpressRequest).probe?.id
      ) {
        logger.error(
          "Probe not found",
          getLogAttributesFromRequest(req as any),
        );

        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      const probeId: ObjectID = (req as ProbeExpressRequest).probe!.id!;

      if (!probeId) {
        logger.error(
          "Probe not found",
          getLogAttributesFromRequest(req as any),
        );

        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      //get list of monitors to be monitored

      logger.debug(
        "Fetching monitor list for probes",
        getLogAttributesFromRequest(req as any),
      );

      /*
       * Claim monitors for this probe instance: one statement that takes the
       * oldest due ones nobody else holds (FOR NO KEY UPDATE SKIP LOCKED, see
       * claimMonitorProbesForProbing). Instances of the same probe never
       * pick up the same monitors, and claims made at once each get the
       * next ones, never nothing (#10819). The same statement hands back
       * each claimed monitor as the probe is handed it, oldest due first:
       * the answer takes no second read (#11120). Each one's next check is
       * written by the claim too.
       *
       * A probe that sends the room its synthetic lane has is handed no
       * more synthetic monitors than that, and the answer says the claim
       * was held to it, so the probe asks on while its lane is full
       * (#12299). An older probe sends none and is handed monitors as
       * before.
       */
      const syntheticLimit: number | undefined =
        ProbeSyntheticClaimLimit.readFromRequest(
          data[PROBE_SYNTHETIC_LIMIT_FIELD],
        );

      /*
       * Before the claim reads anything: monitors marked pending since then
       * are not cleared by what this poll does not find (#12300, #12311).
       */
      const pollStartedAt: Date = OneUptimeDate.getCurrentDate();

      const claimed: Array<ClaimedMonitorProbe> =
        await MonitorProbeService.claimMonitorProbesForProbing({
          probeId: probeId,
          limit: limit,
          syntheticLimit: syntheticLimit,
        });

      if (syntheticLimit !== undefined) {
        for (const [name, value] of Object.entries(
          ProbeSyntheticClaimLimit.buildAppliedHeader(syntheticLimit),
        )) {
          res.setHeader(name, value);
        }
      }

      /*
       * A claim that handed out every monitor that was due says when the
       * probe's next one comes due, so its workers ask then and not at
       * every moment of every minute (#12311); and the probe's hints say
       * whether monitors may be waiting, which is how one made due early -
       * added, switched back on, its interval changed - reaches a probe
       * that is waiting (MonitorProbeService.markProbesPending). A full
       * batch says nothing, and the probe asks on as it always did.
       *
       * Whatever this does, the claimed monitors go out: the claim has
       * moved each one on to its next check already, so an answer lost
       * here would be a check missed. It does not throw; should it, the
       * answer says nothing, as a full batch's does.
       */
      let monitorsDue: MonitorsDueAfterClaim = {
        handedOutEverythingDue: false,
        nextDueAt: undefined,
      };

      try {
        monitorsDue = await MonitorProbeService.getMonitorsDueAfterClaim({
          probeId: probeId,
          pollStartedAt: pollStartedAt,
          claimed: claimed,
          limit: limit,
          syntheticLimit: syntheticLimit,
        });
      } catch (err) {
        logger.debug(
          `Could not say when the next monitor of probe ${probeId.toString()} comes due: ${err instanceof Error ? err.message : String(err)}`,
          getLogAttributesFromRequest(req as any),
        );
      }

      for (const [name, value] of Object.entries(
        ProbeMonitorsDue.buildHeader({
          nextDueAt: monitorsDue.nextDueAt,
          now: OneUptimeDate.getCurrentDate(),
        }),
      )) {
        res.setHeader(name, value);
      }

      ProbePendingWorkHints.recordPollOutcome(
        probeId,
        ProbePendingWorkFeature.Monitors,
        !monitorsDue.handedOutEverythingDue,
        { pollStartedAt },
      ).catch(() => {});

      logger.debug(
        `Claimed ${claimed.length} monitor probes for probing`,
        getLogAttributesFromRequest(req as any),
      );

      if (claimed.length === 0) {
        logger.debug(
          "No monitors to probe",
          getLogAttributesFromRequest(req as any),
        );
        return Response.sendEntityArrayResponse(
          req,
          res,
          [],
          new PositiveNumber(0),
          Monitor,
        );
      }

      const monitors: Array<Monitor> = claimed
        .map((claimedMonitorProbe: ClaimedMonitorProbe): Monitor => {
          return claimedMonitorProbe.monitor;
        })
        .filter((monitor: Monitor): boolean => {
          return Boolean(monitor?._id);
        });

      /*
       * Network Device monitors reference a NetworkDevice resource; probes
       * need the device's concrete SNMP config injected into the steps.
       */
      await NetworkDeviceHydrationUtil.hydrateNetworkDeviceMonitors(monitors);

      logger.debug(
        "Populating secrets",
        getLogAttributesFromRequest(req as any),
      );
      logger.debug(monitors, getLogAttributesFromRequest(req as any));

      // check if the monitor needs secrets to be filled.

      /*
       * Batch: one MonitorSecret query for every claimed monitor that
       * references {{monitorSecrets.*}} instead of one query per monitor.
       * Monitors whose steps don't reference secrets keep the lazy per-call
       * path (which won't query at all), so a conservative miss here can
       * never drop a secret — it just falls back to the old per-monitor
       * query.
       */
      const monitorIdsNeedingSecrets: Array<ObjectID> = monitors
        .filter((monitor: Monitor) => {
          return Boolean(
            monitor.id &&
              monitor.monitorSteps &&
              MonitorUtil.monitorStepsReferenceSecrets(monitor.monitorSteps),
          );
        })
        .map((monitor: Monitor) => {
          return monitor.id!;
        });

      const secretsByMonitorId: Map<
        string,
        Array<MonitorSecret>
      > = monitorIdsNeedingSecrets.length > 0
        ? await MonitorUtil.loadMonitorSecretsForMonitors(
            monitorIdsNeedingSecrets,
          )
        : new Map();

      const monitorIdsNeedingSecretsSet: Set<string> = new Set(
        monitorIdsNeedingSecrets.map((id: ObjectID) => {
          return id.toString();
        }),
      );

      let monitorsWithSecretPopulated: Array<Monitor> = [];
      const monitorWithSecretsPopulatePromises: Array<Promise<Monitor>> = [];

      /*
       * A probe that hides the values filled into a step in its own log is
       * handed them beside the step (#10875); an older one is handed
       * nothing more than it was.
       */
      const handSecretValuesToHide: boolean = ProbeStepGate.isDeclaredByRequest(
        data,
        ProbeCapability.HideSecretValuesInLogs,
      );

      for (const monitor of monitors) {
        const monitorKey: string | undefined = monitor.id?.toString();

        if (monitorKey && monitorIdsNeedingSecretsSet.has(monitorKey)) {
          monitorWithSecretsPopulatePromises.push(
            MonitorUtil.populateSecrets(
              monitor,
              secretsByMonitorId.get(monitorKey) || [],
              { handSecretValuesToHide: handSecretValuesToHide },
            ),
          );
        } else {
          /*
           * Fast path: no step in this monitor references monitorSecrets.* or
           * getTotpCode. Clear probe-only secret fields directly without
           * running deep secret-population scans or DB lookups (#11745).
           */
          for (const step of monitor.monitorSteps?.data
            ?.monitorStepsInstanceArray || []) {
            if (step?.data) {
              step.data.totpSecrets = undefined;
              step.data.secretValuesToHide = undefined;
            }
          }

          monitorWithSecretsPopulatePromises.push(Promise.resolve(monitor));
        }
      }

      monitorsWithSecretPopulated = await Promise.all(
        monitorWithSecretsPopulatePromises,
      );

      /*
       * A step that needs a one-time code, or a request body only a newer
       * probe sends, goes only to a probe that declares it can; an older
       * probe's (custom or global) is failed, as its own result, with a
       * sentence saying to update the probe (ProbeStepGate, #9759, #10737,
       * #13123).
       */
      monitorsWithSecretPopulated =
        await ProbeStepGate.keepStepsFromProbesTooOld({
          items: monitorsWithSecretPopulated,
          probeId: probeId,
          requestBody: data,
          kind: ItemForProbeKind.Monitor,
          needs: PROBE_STEP_NEEDS,
        });

      /*
       * Strip monitorCriteria (which probes never evaluate) while preserving
       * compact precomputed `useHeadRequest` / `checkDnssec` flags (#11745).
       * The claim hands most monitors' steps out stripped already - kept so
       * on the monitor (#12302) - and those pass through unchanged; this
       * strips the steps it hands out whole.
       */
      for (const monitor of monitorsWithSecretPopulated) {
        ClaimedMonitor.stripCriteriaForProbe(monitor);
      }

      /*
       * A count, never the monitors: they now hold the secrets' values, which
       * the logger's redaction (by field name) cannot all tell apart.
       */
      logger.debug(
        `Populated secrets for ${monitorsWithSecretPopulated.length} monitors`,
        getLogAttributesFromRequest(req as any),
      );

      // return the list of monitors to be monitored

      logger.debug("Sending response", getLogAttributesFromRequest(req as any));

      return Response.sendEntityArrayResponse(
        req,
        res,
        monitorsWithSecretPopulated,
        new PositiveNumber(monitorsWithSecretPopulated.length),
        Monitor,
      );
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/monitor-test/list",
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  /*
   * Under the probe scheduling limit, in the lane of its own Test Monitor
   * runs have: someone is waiting for the answer, and it never waits behind
   * the probe's monitor fetches (#10819).
   */
  ProbeSchedulingMiddleware.limit(
    (req: ExpressRequest, res: ExpressResponse): void => {
      return Response.sendEntityArrayResponse(
        req,
        res,
        [],
        new PositiveNumber(0),
        MonitorTest,
      );
    },
    { lane: ProbeSchedulingLane.MonitorTests },
  ),
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    logger.debug(
      "Monitor test list API called",
      getLogAttributesFromRequest(req as any),
    );

    try {
      const data: JSONObject = req.body;
      const limit: number = (data["limit"] as number) || 100;

      logger.debug(
        "Monitor test list API called with limit: " + limit,
        getLogAttributesFromRequest(req as any),
      );
      logger.debug("Data:", getLogAttributesFromRequest(req as any));
      logger.debug(data, getLogAttributesFromRequest(req as any));

      if (
        !(req as ProbeExpressRequest).probe ||
        !(req as ProbeExpressRequest).probe?.id
      ) {
        logger.error(
          "Probe not found",
          getLogAttributesFromRequest(req as any),
        );

        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      const probeId: ObjectID = (req as ProbeExpressRequest).probe!.id!;

      if (!probeId) {
        logger.error(
          "Probe not found",
          getLogAttributesFromRequest(req as any),
        );

        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      //get list of monitors to be monitored

      logger.debug(
        "Fetching test monitor list",
        getLogAttributesFromRequest(req as any),
      );

      /*
       * Before the claim reads anything: work marked pending since then is
       * not cleared by what this poll does not find (#12300).
       */
      const pollStartedAt: Date = OneUptimeDate.getCurrentDate();

      /*
       * Claim monitor tests in one statement, FOR NO KEY UPDATE SKIP LOCKED,
       * so concurrent probe replicas never run the same test
       * (MonitorTestService.claimMonitorTestsForProbing).
       */
      const claimedMonitorTestIds: Array<ObjectID> =
        await MonitorTestService.claimMonitorTestsForProbing({
          probeId: probeId,
          limit: limit,
        });

      logger.debug(
        `Claimed ${claimedMonitorTestIds.length} monitor tests for probing`,
        getLogAttributesFromRequest(req as any),
      );

      if (claimedMonitorTestIds.length === 0) {
        logger.debug(
          "No monitor tests to probe",
          getLogAttributesFromRequest(req as any),
        );
        ProbePendingWorkHints.recordPollOutcome(
          probeId,
          ProbePendingWorkFeature.MonitorTests,
          false,
          { pollStartedAt },
        ).catch(() => {});
        return Response.sendEntityArrayResponse(
          req,
          res,
          [],
          new PositiveNumber(0),
          MonitorTest,
        );
      }

      ProbePendingWorkHints.recordPollOutcome(
        probeId,
        ProbePendingWorkFeature.MonitorTests,
        true,
        { pollStartedAt },
      ).catch(() => {});

      const monitorTests: Array<MonitorTest> = await MonitorTestService.findBy({
        query: {
          _id: QueryHelper.any(claimedMonitorTestIds),
        },
        sort: {
          createdAt: SortOrder.Ascending,
        },
        skip: 0,
        limit: limit,
        select: {
          monitorType: true,
          monitorSteps: true,
          _id: true,
          projectId: true,
          monitorId: true,
        },
        props: {
          isRoot: true,
        },
      });

      logger.debug(
        "Fetched monitor tests",
        getLogAttributesFromRequest(req as any),
      );
      logger.debug(monitorTests, getLogAttributesFromRequest(req as any));

      // Inject device SNMP config into Network Device monitor test steps.
      await NetworkDeviceHydrationUtil.hydrateNetworkDeviceMonitors(
        monitorTests,
      );

      logger.debug(
        "Populating secrets",
        getLogAttributesFromRequest(req as any),
      );
      logger.debug(monitorTests, getLogAttributesFromRequest(req as any));

      // check if the monitor needs secrets to be filled.

      let monitorTestsWithSecretPopulated: Array<MonitorTest> = [];
      const monitorTestsWithSecretsPopulatePromises: Array<
        Promise<MonitorTest>
      > = [];

      // As for monitors: only to a probe that hides them (#10875).
      const handSecretValuesToHide: boolean = ProbeStepGate.isDeclaredByRequest(
        data,
        ProbeCapability.HideSecretValuesInLogs,
      );

      for (const monitorTest of monitorTests) {
        monitorTestsWithSecretsPopulatePromises.push(
          MonitorUtil.populateSecretsOnMonitorTest(monitorTest, {
            handSecretValuesToHide: handSecretValuesToHide,
          }),
        );
      }

      monitorTestsWithSecretPopulated = await Promise.all(
        monitorTestsWithSecretsPopulatePromises,
      );

      // As for monitors: a test's step a probe cannot run too (#9759, #10737).
      monitorTestsWithSecretPopulated =
        await ProbeStepGate.keepStepsFromProbesTooOld({
          items: monitorTestsWithSecretPopulated,
          probeId: probeId,
          requestBody: data,
          kind: ItemForProbeKind.MonitorTest,
          needs: PROBE_STEP_NEEDS,
        });

      // A count, never the tests: they now hold the secrets' values.
      logger.debug(
        `Populated secrets for ${monitorTestsWithSecretPopulated.length} monitor tests`,
        getLogAttributesFromRequest(req as any),
      );

      // return the list of monitors to be monitored

      logger.debug("Sending response", getLogAttributesFromRequest(req as any));

      return Response.sendEntityArrayResponse(
        req,
        res,
        monitorTestsWithSecretPopulated,
        new PositiveNumber(monitorTestsWithSecretPopulated.length),
        MonitorTest,
      );
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
