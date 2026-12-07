import ProbeAuthorization from "../../Middleware/ProbeAuthorization";
import { readProbeBatchBody } from "../../Middleware/ProbeBatchBody";
import { ProbeExpressRequest } from "../../Types/Request";
import ProbeRequest from "../../Utils/ProbeRequest";
import ProbeRaisedLogLevel from "../../Utils/ProbeRaisedLogLevel";
import ProbeCheckInLogLines from "../../Utils/ProbeCheckInLogLines";
import ProbeCheckInProcess from "../../Utils/ProbeCheckInProcess";
import ProbeSelfMonitoring from "../../Utils/ProbeSelfMonitoring";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import BadDataException from "Common/Types/Exception/BadDataException";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";
import {
  ProbeConnectionRefusals,
  getUnreadableProbeReport,
} from "Common/Types/Probe/ProbeConnectionRefusals";
import { JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import ProbeStatusReport from "Common/Types/Probe/ProbeStatusReport";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import MailService from "Common/Server/Services/MailService";
import ProbeService from "Common/Server/Services/ProbeService";
import ProjectService from "Common/Server/Services/ProjectService";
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
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import Probe from "Common/Models/DatabaseModels/Probe";
import User from "Common/Models/DatabaseModels/User";
import TelemetryQueueService from "../../Services/Queue/TelemetryQueueService";
import ProbePendingWorkCount from "../../Utils/ProbePendingWorkCount";
import ProbePendingCount from "Common/Server/Utils/Probe/ProbePendingCount";
import OneUptimeDate from "Common/Types/Date";
import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import ProbeReportIdentity, {
  PROBE_REPORTS_ONLY_ITS_OWN_RESULTS_MESSAGE,
} from "Common/Server/Utils/Probe/ProbeReportIdentity";
import ProbeInterfaceAddressesUtil, {
  PROBE_INTERFACE_ADDRESSES_FIELD,
} from "Common/Types/Probe/ProbeInterfaceAddresses";
import ProbePendingWorkHints from "Common/Server/Utils/Probe/ProbePendingWorkHints";
import ProbePendingWorkState, {
  ProbePendingWork,
} from "Common/Server/Utils/Probe/ProbePendingWorkState";
import {
  PROBE_REPLICA_DIAGNOSTICS_FIELD,
  ProbeReplicaDiagnostics,
  parseProbeReplicaDiagnostics,
} from "Common/Types/Probe/ProbeReplicaDiagnostics";
import ProbeReplicaDiagnosticsStore from "Common/Server/Utils/Probe/ProbeReplicaDiagnosticsStore";
import { PROBE_RECENT_PROBLEMS_FIELD } from "Common/Types/Probe/ProbeRecentProblems";
import ProbeRecentProblemsStore from "Common/Server/Utils/Probe/ProbeRecentProblemsStore";
import ProbeOfflineReport, {
  GLOBAL_PROBE_OFFLINE_EMAIL_REASON,
  PROJECT_PROBE_OFFLINE_EMAIL_REASON,
  ProbeOfflineChecks,
} from "Common/Server/Utils/Probe/ProbeOfflineReport";
import { PROBE_PENDING_WORK_REFRESH_ROUTE } from "Common/Types/Probe/ProbePendingWork";

const router: ExpressRouter = Express.getRouter();

export const MAX_PROBE_RESPONSE_BATCH_SIZE: number = 200;
export const PROBE_INGEST_RETRY_AFTER_SECONDS: number = 5;
export const PROBE_INGEST_QUEUE_UNAVAILABLE_MESSAGE: string =
  "OneUptime's monitoring queue is temporarily unavailable. Retry this probe report shortly.";

/*
 * Backpressure answer when the queue cannot accept a probe report: 503 with
 * Retry-After so the probe backs off with jitter and retries instead of
 * silently losing check results behind a premature HTTP 200 (#11744).
 */
function sendQueueUnavailableResponse(
  req: ExpressRequest,
  res: ExpressResponse,
): void {
  if (typeof res.setHeader === "function") {
    res.setHeader("Retry-After", String(PROBE_INGEST_RETRY_AFTER_SECONDS));
  }

  return Response.sendErrorResponse(
    req,
    res,
    new ServiceUnavailableException(PROBE_INGEST_QUEUE_UNAVAILABLE_MESSAGE),
  );
}

/*
 * The check result a probe sends, as it sent it - a JSON object, or null
 * when there is none. Never deserialized here: results carry response
 * bodies and screenshots, and the queue worker decodes them once.
 */
function readProbeMonitorResponse(req: ExpressRequest): JSONObject | null {
  const probeMonitorResponse: unknown = req.body?.["probeMonitorResponse"];

  if (
    !probeMonitorResponse ||
    typeof probeMonitorResponse !== "object" ||
    Array.isArray(probeMonitorResponse)
  ) {
    return null;
  }

  return probeMonitorResponse as JSONObject;
}

/*
 * The most traps one batch may carry. A probe sends fifty at most
 * (SNMP_TRAP_BATCH_MAX_TRAPS); past this a batch is refused whole, so one
 * request's pushes stay few.
 */
export const MAX_PROBE_SNMP_TRAP_BATCH_SIZE: number = 100;

type SnmpTrapBatch = { snmpTraps: Array<JSONObject> } | { problem: string };

/*
 * The traps of a batch a probe sent, each a JSON object, or what is wrong
 * with the batch. Not read further here: the trap ingest reads each trap.
 */
function readSnmpTrapBatch(req: ExpressRequest): SnmpTrapBatch {
  const snmpTraps: unknown = req.body?.["snmpTraps"];

  if (!Array.isArray(snmpTraps) || snmpTraps.length === 0) {
    return { problem: "snmpTraps is missing or empty" };
  }

  if (snmpTraps.length > MAX_PROBE_SNMP_TRAP_BATCH_SIZE) {
    return {
      problem: `snmpTraps holds ${snmpTraps.length} traps, and a batch holds at most ${MAX_PROBE_SNMP_TRAP_BATCH_SIZE}`,
    };
  }

  for (const snmpTrap of snmpTraps) {
    if (!snmpTrap || typeof snmpTrap !== "object" || Array.isArray(snmpTrap)) {
      return { problem: "a trap in snmpTraps is not an object" };
    }
  }

  return { snmpTraps: snmpTraps as Array<JSONObject> };
}

/*
 * What a probe sends is its own (ProbeReportIdentity): a result that names
 * another probe is refused here, so the probe that sent it hears so, and a
 * result that names none is written down as the sender's. Answers the
 * request and returns null when the result is refused.
 */
function bindResultToSender(data: {
  req: ProbeExpressRequest;
  res: ExpressResponse;
  probeMonitorResponse: JSONObject;
  probeId: ObjectID;
}): JSONObject | null {
  if (
    !ProbeReportIdentity.isResultOf(data.probeMonitorResponse, data.probeId)
  ) {
    logger.warn(
      `Probe ${data.probeId.toString()} sent a result that names a different probe. Refused.`,
      getLogAttributesFromRequest(data.req as any),
    );

    Response.sendErrorResponse(
      data.req,
      data.res,
      new BadDataException(PROBE_REPORTS_ONLY_ITS_OWN_RESULTS_MESSAGE),
    );

    return null;
  }

  return ProbeReportIdentity.bindResultToSender(
    data.probeMonitorResponse,
    data.probeId,
  );
}

/*
 * The addresses on the probe's own network interfaces, as its heartbeat
 * lists them (#10429; Types/Probe/ProbeInterfaceAddresses), kept on the
 * probe: Security Events knows the probe's own polls and checks in the
 * project's flows by them. Scheduled and never awaited, as the liveness
 * stamp is, and written only when they changed (ProbeService). A heartbeat
 * that lists nothing - a probe older than the list - leaves what is kept.
 */
function recordInterfaceAddresses(req: ProbeExpressRequest): void {
  const probeId: ObjectID | null = ProbeRequest.getProbeId(req);
  const addresses: Array<string> | null = ProbeInterfaceAddressesUtil.read(
    (req.body as JSONObject | undefined)?.[PROBE_INTERFACE_ADDRESSES_FIELD],
  );

  if (!probeId || addresses === null) {
    return;
  }

  ProbeService.recordInterfaceAddresses({ probeId, addresses }).catch(
    (err: Error) => {
      logger.error(
        `Failed to keep the interface addresses of probe ${probeId.toString()}`,
        getLogAttributesFromRequest(req as any),
      );
      logger.error(err, getLogAttributesFromRequest(req as any));
    },
  );
}

/*
 * Compact per-replica self-diagnostics sent on POST /alive (#12026), kept
 * ephemerally in Valkey with a short TTL and per-probe replica cap. Validated
 * and bounded before scheduling, never awaited, and best-effort so Valkey
 * latency or errors never slow down or fail /alive.
 */
function recordReplicaDiagnostics(req: ProbeExpressRequest): void {
  const probeId: ObjectID | null = ProbeRequest.getProbeId(req);
  const rawDiagnostics: unknown = (req.body as JSONObject | undefined)?.[
    PROBE_REPLICA_DIAGNOSTICS_FIELD
  ];

  if (!probeId || rawDiagnostics === undefined || rawDiagnostics === null) {
    return;
  }

  const diagnostics: ProbeReplicaDiagnostics | null =
    parseProbeReplicaDiagnostics(rawDiagnostics);

  if (!diagnostics) {
    return;
  }

  ProbeReplicaDiagnosticsStore.recordReplicaDiagnostics({
    probeId,
    diagnostics,
  }).catch((err: unknown) => {
    logger.debug(
      `Failed to keep replica diagnostics for probe ${probeId.toString()}: ${err instanceof Error ? err.message : String(err)}`,
      getLogAttributesFromRequest(req as any),
    );
  });
}

/*
 * What went wrong on the probe since its last check-in OneUptime answered
 * (#12964): its warnings and errors, the times it could not reach
 * OneUptime, and the settings it started with, kept in Valkey for 24 hours
 * for its page (ProbeRecentProblemsStore). Read and bounded there, never
 * awaited: /alive answers whatever Valkey does.
 */
function recordRecentProblems(req: ProbeExpressRequest): void {
  const probeId: ObjectID | null = ProbeRequest.getProbeId(req);
  const report: unknown = (req.body as JSONObject | undefined)?.[
    PROBE_RECENT_PROBLEMS_FIELD
  ];

  if (!probeId || report === undefined || report === null) {
    return;
  }

  ProbeRecentProblemsStore.record({ probeId, report }).catch((err: unknown) => {
    logger.debug(
      `Failed to keep the recent problems of probe ${probeId.toString()}: ${err instanceof Error ? err.message : String(err)}`,
      getLogAttributesFromRequest(req as any),
    );
  });
}

router.post(
  "/alive",
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      /*
       * The auth middleware has already verified this probe AND scheduled
       * the lastAlive stamp (it does so for every authenticated probe
       * request — a request that authenticates IS proof of liveness).
       * Awaiting a second updateLastAlive here would re-couple the
       * heartbeat's response time to Postgres write latency, which is the
       * exact coupling that let a slow database mark healthy probes
       * Disconnected while they were successfully running their checks.
       * The probe's interface addresses are kept the same way: scheduled,
       * never awaited.
       */
      recordInterfaceAddresses(req as ProbeExpressRequest);
      recordReplicaDiagnostics(req as ProbeExpressRequest);
      // A global probe's warnings and errors since its last check-in (#12827).
      ProbeCheckInLogLines.keep(
        ProbeRequest.getProbeId(req as ProbeExpressRequest),
        req.body as JSONObject | undefined,
      );
      // A global probe is a running OneUptime process, with its release (#12796).
      ProbeCheckInProcess.record(
        ProbeRequest.getProbeId(req as ProbeExpressRequest),
        req.body as JSONObject | undefined,
      );
      recordRecentProblems(req as ProbeExpressRequest);

      /*
       * Optionally include lightweight Redis-cached pendingWork hints so idle
       * probes can skip redundant 10s auxiliary feature polls (#11745), and
       * when each feature's next work comes due (#12300). Zero Postgres
       * queries: returns null when Redis has no hints or is unreachable,
       * preserving an empty `{}` response for older probes.
       */
      const probeId: ObjectID | null = ProbeRequest.getProbeId(
        req as ProbeExpressRequest,
      );
      const pendingWork: ProbePendingWork | null = probeId
        ? await ProbePendingWorkHints.getPendingWorkForProbe(probeId)
        : null;

      /*
       * The global probes' log level, while a master admin has raised it
       * (#12835): told to a global probe only, beside the hints or alone.
       */
      const raisedLogLevel: JSONObject = probeId
        ? await ProbeRaisedLogLevel.answerFor(probeId)
        : {};

      /*
       * The key a global probe sends its own telemetry with, while a master
       * admin has Monitor This OneUptime on (#12833): told the same way.
       */
      const selfMonitoring: JSONObject = probeId
        ? await ProbeSelfMonitoring.answerFor(probeId)
        : {};

      if (pendingWork) {
        return Response.sendJsonObjectResponse(req, res, {
          ...ProbePendingWorkState.toResponse(pendingWork, Date.now()),
          ...raisedLogLevel,
          ...selfMonitoring,
        });
      }

      const told: JSONObject = { ...raisedLogLevel, ...selfMonitoring };

      if (Object.keys(told).length > 0) {
        return Response.sendJsonObjectResponse(req, res, told);
      }

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * The pending-work hints alone, between heartbeats (#12300): what /alive
 * answers of them, for a probe /alive told how often to ask
 * (PROBE_PENDING_WORK_REFRESH_FIELD) - one request for every feature, so
 * work created from the dashboard reaches an idle probe in seconds. Read
 * from Redis, not this pod's few-second copy, so work marked moments ago on
 * any pod is seen; no Postgres work, and not held to the probe scheduling
 * limit, which is for the claims this spares. Nothing recorded, or Redis
 * unreachable: an empty answer, and the probe polls every feature, as
 * after such an /alive.
 */
router.post(
  PROBE_PENDING_WORK_REFRESH_ROUTE,
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const probeId: ObjectID | null = ProbeRequest.getProbeId(
        req as ProbeExpressRequest,
      );
      const pendingWork: ProbePendingWork | null = probeId
        ? await ProbePendingWorkHints.getPendingWorkForProbe(probeId, {
            fresh: true,
          })
        : null;

      if (pendingWork) {
        return Response.sendJsonObjectResponse(
          req,
          res,
          ProbePendingWorkState.toResponse(pendingWork, Date.now()),
        );
      }

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/probe/status-report/offline",
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ProbeExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const data: JSONObject = req.body;

      // The probe whose owners are told: the one that sent this report.
      const probeId: ObjectID | null = ProbeRequest.getProbeId(req);

      if (!probeId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      const statusReport: ProbeStatusReport = JSONFunctions.deserialize(
        (data as JSONObject)["statusReport"] as any,
      ) as any;

      if (!statusReport) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.missingStatusReport),
        );
      }

      /*
       * What the probe could not reach when it started. One that only
       * cannot ping checks ping monitors over TCP port 80, and its ICMP
       * self-check shows on its page and in OneUptime Health: nobody is
       * emailed about it, at each start of each replica (#12968).
       */
      const checks: ProbeOfflineChecks =
        ProbeOfflineReport.readChecks(statusReport);

      if (!ProbeOfflineReport.needsEmail(checks) && checks.isPingCheckOffline) {
        logger.debug(
          `Probe ${probeId.toString()} cannot ping, so it checks ping monitors over TCP port 80. Nobody is emailed: its ICMP self-check shows on its page and in OneUptime Health.`,
          getLogAttributesFromRequest(req as any),
        );
      }

      if (ProbeOfflineReport.needsEmail(checks)) {
        // email probe owner.
        const probe: Probe | null = await ProbeService.findOneBy({
          query: {
            _id: probeId.toString(),
          },
          select: {
            _id: true,
            projectId: true,
            name: true,
            description: true,
          },
          props: {
            isRoot: true,
          },
        });

        if (!probe) {
          return Response.sendErrorResponse(
            req,
            res,
            new BadDataException(ProbeConnectionRefusals.wrongIdOrKey),
          );
        }

        /*
         * If global probe offline? If yes, then email master-admin.
         * If not a global probe then them email project owners.
         */

        const isGlobalProbe: boolean = !probe.projectId;
        const emailsToNotify: Email[] = [];
        // Map recipient email -> platform userId (when known)
        const emailToUserIdMap: Map<string, ObjectID> = new Map();

        let emailReason: string = "";

        if (isGlobalProbe) {
          // email master-admin

          const globalConfig: GlobalConfig | null =
            await GlobalConfigService.findOneBy({
              query: {},
              select: {
                _id: true,
                adminNotificationEmail: true,
              },
              props: {
                isRoot: true,
              },
            });

          if (!globalConfig) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(
                "OneUptime could not read its global settings, so nobody was emailed that this probe is offline. Check the OneUptime server's logs: the probe reports again on its next check.",
              ),
            );
          }

          const adminNotificationEmail: Email | undefined =
            globalConfig.adminNotificationEmail;

          if (adminNotificationEmail) {
            // email adminNotificationEmail
            emailsToNotify.push(adminNotificationEmail);

            emailReason = GLOBAL_PROBE_OFFLINE_EMAIL_REASON;
          }
        } else {
          if (!probe.projectId) {
            return Response.sendErrorResponse(
              req,
              res,
              new BadDataException(
                "This probe belongs to no project, so nobody was emailed that it is offline. Add the probe again under Monitors > Settings > Probes.",
              ),
            );
          }

          // email project owners.
          const owners: Array<User> = await ProjectService.getOwners(
            probe.projectId!,
          );

          for (const owner of owners) {
            if (owner.email) {
              emailsToNotify.push(owner.email);
              // Track mapping for attribution when sending email
              if (owner.id) {
                emailToUserIdMap.set(owner.email.toString(), owner.id);
              }
            }
          }

          emailReason = PROJECT_PROBE_OFFLINE_EMAIL_REASON;
        }

        /*
         * now send an email to all the emailsToNotify
         * Skip sending email if billing is enabled
         *
         * At most once a day for each probe, however many of its replicas
         * start and report (#12968).
         */
        if (IsBillingEnabled) {
          logger.debug(
            "Billing is enabled, skipping probe offline email notification",
            getLogAttributesFromRequest(req as any),
          );
        } else if (
          emailsToNotify.length > 0 &&
          !(await ProbeOfflineReport.claimTodaysEmail(probeId))
        ) {
          logger.debug(
            `The people who look after probe ${probeId.toString()} were emailed about it today, so they are not emailed again.`,
            getLogAttributesFromRequest(req as any),
          );
        } else {
          for (const email of emailsToNotify) {
            MailService.sendMail(
              {
                toEmail: email,
                templateType: EmailTemplateType.ProbeOffline,
                subject: ProbeOfflineReport.getSubject({
                  probeName: probe.name,
                  checks: checks,
                }),
                isSubjectLiteral: true,
                vars: ProbeOfflineReport.getEmailVars({
                  probeName: probe.name,
                  probeDescription: probe.description,
                  projectId: probe.projectId,
                  probeId: probe.id,
                  hostname: statusReport["hostname"]?.toString(),
                  emailReason: emailReason,
                  checks: checks,
                }),
              },
              {
                projectId: probe.projectId,
                // Try to attribute email to a known owner
                userId: emailToUserIdMap.get(email.toString()) || undefined,
              },
            ).catch((err: Error) => {
              logger.error(err, getLogAttributesFromRequest(req as any));
            });
          }
        }
      }

      return Response.sendJsonObjectResponse(req, res, {
        message: "Status Report received",
      });
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * One check result from a probe. It is recorded as the result of the probe
 * that sent it, and nobody else's: one that names another probe is refused
 * here, and the queue worker takes it only for a monitor this probe checks
 * (MonitorResource, given the probe as reportingProbeId).
 */
router.post(
  "/probe/response/ingest",
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ProbeExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      /*
       * The moment OneUptime received this report, before any queueing: a
       * page its evaluation starts is timed from it (OnCallPageTiming).
       */
      const receivedAt: Date = OneUptimeDate.getCurrentDate();

      const probeId: ObjectID | null = ProbeRequest.getProbeId(req);

      if (!probeId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      const probeMonitorResponse: JSONObject | null =
        readProbeMonitorResponse(req);

      if (!probeMonitorResponse) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.missingMonitorResponse),
        );
      }

      const ownResult: JSONObject | null = bindResultToSender({
        req,
        res,
        probeMonitorResponse,
        probeId,
      });

      if (!ownResult) {
        return;
      }

      // Enqueue BEFORE answering HTTP 200 so queue saturation triggers 503 backpressure.
      try {
        await TelemetryQueueService.addProbeIngestJob({
          probeId: probeId,
          probeMonitorResponse: ownResult,
          jobType: "probe-response",
          receivedAt: receivedAt,
        });
      } catch (enqueueErr) {
        logger.error(
          `Failed to enqueue probe response from probe ${probeId.toString()}; returning 503 for retry.`,
          getLogAttributesFromRequest(req as any),
        );
        logger.error(enqueueErr, getLogAttributesFromRequest(req as any));
        return sendQueueUnavailableResponse(req, res);
      }

      return Response.sendJsonObjectResponse(req, res, {
        result: "processing",
      });
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * Batched check results from one authenticated probe (#11744). Cuts HTTP,
 * auth, and BullMQ enqueue overhead by 50x-200x while preserving per-probe
 * identity binding and await-before-200 backpressure.
 */
router.post(
  "/probe/response/ingest-batch",
  readProbeBatchBody,
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ProbeExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const receivedAt: Date = OneUptimeDate.getCurrentDate();

      const probeId: ObjectID | null = ProbeRequest.getProbeId(req);

      if (!probeId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      const rawResponses: unknown = req.body?.["probeMonitorResponses"];

      if (!Array.isArray(rawResponses)) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.missingMonitorResponse),
        );
      }

      if (rawResponses.length === 0) {
        return Response.sendJsonObjectResponse(req, res, {
          result: "processing",
          accepted: 0,
        });
      }

      if (rawResponses.length > MAX_PROBE_RESPONSE_BATCH_SIZE) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            `A probe response batch may contain at most ${MAX_PROBE_RESPONSE_BATCH_SIZE} items.`,
          ),
        );
      }

      const boundResults: Array<JSONObject> = [];

      for (const item of rawResponses) {
        if (!item || typeof item !== "object" || Array.isArray(item)) {
          return Response.sendErrorResponse(
            req,
            res,
            new BadDataException(
              ProbeConnectionRefusals.missingMonitorResponse,
            ),
          );
        }

        const ownResult: JSONObject | null = bindResultToSender({
          req,
          res,
          probeMonitorResponse: item as JSONObject,
          probeId,
        });

        if (!ownResult) {
          return;
        }

        boundResults.push(ownResult);
      }

      // Enqueue BEFORE answering HTTP 200 so queue saturation triggers 503 backpressure.
      try {
        await TelemetryQueueService.addProbeIngestBatchJob({
          probeId: probeId,
          probeMonitorResponses: boundResults,
          receivedAt: receivedAt,
        });
      } catch (enqueueErr) {
        logger.error(
          `Failed to enqueue probe response batch (${boundResults.length} items) from probe ${probeId.toString()}; returning 503 for retry.`,
          getLogAttributesFromRequest(req as any),
        );
        logger.error(enqueueErr, getLogAttributesFromRequest(req as any));
        return sendQueueUnavailableResponse(req, res);
      }

      return Response.sendJsonObjectResponse(req, res, {
        result: "processing",
        accepted: boundResults.length,
      });
    } catch (err) {
      return next(err);
    }
  },
);

router.post(
  "/probe/snmp-trap",
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ProbeExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      /*
       * The moment OneUptime received this trap, before any queueing: a
       * page its evaluation starts is timed from it (OnCallPageTiming).
       */
      const receivedAt: Date = OneUptimeDate.getCurrentDate();

      const probeId: ObjectID | null = ProbeRequest.getProbeId(req);

      if (!probeId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      if (!req.body["snmpTrap"]) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.missingSnmpTrap),
        );
      }

      // Enqueue BEFORE answering HTTP 200 so queue errors return 503 instead of dropping traps.
      try {
        // The trap, and the probe that received it - matched to its devices only.
        await TelemetryQueueService.addSnmpTrapIngestJob({
          probeId: probeId,
          snmpTrap: req.body["snmpTrap"] as JSONObject,
          receivedAt: receivedAt,
        });
      } catch (enqueueErr) {
        logger.error(
          `Failed to enqueue SNMP trap from probe ${probeId.toString()}; returning 503 for retry.`,
          getLogAttributesFromRequest(req as any),
        );
        logger.error(enqueueErr, getLogAttributesFromRequest(req as any));
        return sendQueueUnavailableResponse(req, res);
      }

      return Response.sendJsonObjectResponse(req, res, {
        result: "processing",
      });
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * The traps a probe received in the last second or so, together (#12315):
 * a probe gathers them for up to a second, or until it has fifty
 * (Probe/Utils/Snmp/SnmpTrapForwarder), and sends them here, gzip-compressed
 * from 8 KB. Each is queued as /probe/snmp-trap queues one, a sender's in the
 * order the probe took them (TelemetryQueueService.addSnmpTrapIngestJobs),
 * and the probe is answered once all are queued: 503 when they could not
 * be, and it sends them again. Not answered unread with telemetry ingestion
 * off, as /probe/snmp-trap is not (#12637): the monitors watching for a
 * trap still evaluate it.
 */
router.post(
  "/probe/snmp-trap/batch",
  readProbeBatchBody,
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ProbeExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      // When OneUptime received these traps: pages are timed from it.
      const receivedAt: Date = OneUptimeDate.getCurrentDate();

      const probeId: ObjectID | null = ProbeRequest.getProbeId(req);

      if (!probeId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      const batch: SnmpTrapBatch = readSnmpTrapBatch(req);

      if ("problem" in batch) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(
            getUnreadableProbeReport({
              report: "a batch of SNMP traps",
              problem: batch.problem,
            }),
          ),
        );
      }

      const snmpTraps: Array<JSONObject> = batch.snmpTraps;

      try {
        await TelemetryQueueService.addSnmpTrapIngestJobs({
          probeId: probeId,
          snmpTraps: snmpTraps,
          receivedAt: receivedAt,
        });
      } catch (enqueueErr) {
        logger.error(
          `Failed to enqueue a batch of ${snmpTraps.length} SNMP trap(s) from probe ${probeId.toString()}; returning 503 for retry.`,
          getLogAttributesFromRequest(req as any),
        );
        logger.error(enqueueErr, getLogAttributesFromRequest(req as any));
        return sendQueueUnavailableResponse(req, res);
      }

      return Response.sendJsonObjectResponse(req, res, {
        result: "processing",
        accepted: snmpTraps.length,
      });
    } catch (err) {
      return next(err);
    }
  },
);

/*
 * One step's result of a monitor test. Recorded only on a test that was
 * handed to the probe that sent it (MonitorTestService keys the write on
 * the probe), and refused here when the result names another probe.
 */
router.post(
  "/probe/response/monitor-test-ingest/:testId",
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ProbeExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      const testIdInParams: string | undefined = req.params["testId"];

      if (!testIdInParams) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.missingTestId),
        );
      }

      const probeId: ObjectID | null = ProbeRequest.getProbeId(req);

      if (!probeId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      const probeMonitorResponse: JSONObject | null =
        readProbeMonitorResponse(req);

      if (!probeMonitorResponse) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.missingMonitorResponse),
        );
      }

      const ownResult: JSONObject | null = bindResultToSender({
        req,
        res,
        probeMonitorResponse,
        probeId,
      });

      if (!ownResult) {
        return;
      }

      const testId: ObjectID = new ObjectID(testIdInParams);

      // Enqueue BEFORE answering HTTP 200 so queue errors return 503 instead of dropping test results.
      try {
        await TelemetryQueueService.addProbeIngestJob({
          probeId: probeId,
          probeMonitorResponse: ownResult,
          jobType: "monitor-test",
          testId: testId.toString(),
        });
      } catch (enqueueErr) {
        logger.error(
          `Failed to enqueue monitor test response for test ${testId.toString()} from probe ${probeId.toString()}; returning 503 for retry.`,
          getLogAttributesFromRequest(req as any),
        );
        logger.error(enqueueErr, getLogAttributesFromRequest(req as any));
        return sendQueueUnavailableResponse(req, res);
      }

      return Response.sendEmptySuccessResponse(req, res);
    } catch (err) {
      return next(err);
    }
  },
);

// Queue size endpoint for Keda autoscaling (returns pending monitors count for specific probe)
router.post(
  "/metrics/queue-size",
  ProbeAuthorization.isAuthorizedServiceMiddleware,
  async (
    req: ProbeExpressRequest,
    res: ExpressResponse,
    next: NextFunction,
  ): Promise<void> => {
    try {
      /*
       * This endpoint returns the number of monitors pending for the specific probe
       * to be used by Keda for autoscaling probe replicas
       */

      // Get the probe ID from the authenticated request
      const probeId: ObjectID | null = ProbeRequest.getProbeId(req);

      if (!probeId) {
        return Response.sendErrorResponse(
          req,
          res,
          new BadDataException(ProbeConnectionRefusals.unknownProbe),
        );
      }

      /*
       * The monitors and network-device polls this probe has left waiting for
       * more than two minutes, by each claim's own rule and up to its cap
       * (ProbePendingWorkCount.countDueForProbe). Counted under the probe
       * scheduling limit; while this server is too busy to count in time, the
       * last such count, never 0 (ProbePendingCount). A busy server with no
       * last count fails the request, as the count failing did: the autoscaler
       * keeps the replicas it has.
       */
      const pendingCount: number = await ProbePendingCount.get(
        `${probeId.toString()}:overdue`,
        (): Promise<number> => {
          return ProbePendingWorkCount.countDueForProbe({
            probeId: probeId,
            dueAt: OneUptimeDate.getSomeMinutesAgo(2),
          });
        },
      );

      return Response.sendJsonObjectResponse(req, res, {
        queueSize: pendingCount,
      });
    } catch (err) {
      return next(err);
    }
  },
);

export default router;
