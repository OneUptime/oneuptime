import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorService from "Common/Server/Services/MonitorService";
import logger from "Common/Server/Utils/Logger";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import { logMonitorEvaluationError } from "Common/Server/Utils/Monitor/NonActionableIngestError";
import ProbeStatusMonitorEvaluator from "Common/Server/Utils/Monitor/ProbeStatusMonitorEvaluator";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import IncomingEmailMonitorRequest from "Common/Types/Monitor/IncomingEmailMonitor/IncomingEmailMonitorRequest";
import IncomingMonitorRequest from "Common/Types/Monitor/IncomingMonitor/IncomingMonitorRequest";
import ServerMonitorResponse from "Common/Types/Monitor/ServerMonitor/ServerMonitorResponse";
import ObjectID from "Common/Types/ObjectID";
import { MonitorSweepEvaluationJobData } from "../../Telemetry/Services/Queue/TelemetryQueueService";

function toDateOrNow(value: unknown): Date {
  if (value instanceof Date && !isNaN(value.getTime())) {
    return value;
  }
  if (typeof value === "string" || typeof value === "number") {
    const parsed: Date = new Date(value);
    if (!isNaN(parsed.getTime())) {
      return parsed;
    }
  }
  return OneUptimeDate.getCurrentDate();
}

function toOptionalDate(value: unknown): Date | undefined {
  if (value === undefined || value === null) {
    return undefined;
  }
  if (value instanceof Date && !isNaN(value.getTime())) {
    return value;
  }
  if (typeof value === "string" || typeof value === "number") {
    const parsed: Date = new Date(value);
    if (!isNaN(parsed.getTime())) {
      return parsed;
    }
  }
  return undefined;
}

/**
 * Processes a sweep-dispatched monitor evaluation job off
 * `QueueName.MonitorIngest`, enabling horizontal fan-out across all worker
 * pods instead of bottlenecking on a single sweep pod at concurrency 10
 * (#11746).
 */
export async function processMonitorSweepEvaluationFromQueue(
  data: MonitorSweepEvaluationJobData,
): Promise<void> {
  const monitorId: ObjectID = new ObjectID(data.monitorId);
  const projectId: ObjectID = new ObjectID(data.projectId);

  try {
    if (data.kind === "probe-status") {
      const monitor: Monitor | null = await MonitorService.findOneById({
        id: monitorId,
        select: ProbeStatusMonitorEvaluator.MONITOR_SELECT,
        props: {
          isRoot: true,
        },
      });

      if (!monitor) {
        logger.debug(
          `Probe status monitor ${data.monitorId} not found during queued sweep evaluation. Skipping.`,
        );
        return;
      }

      await ProbeStatusMonitorEvaluator.evaluateMonitor(monitor);
      return;
    }

    const payload: JSONObject = data.payload || {};

    if (data.kind === "server-monitor") {
      const serverResponse: ServerMonitorResponse = {
        monitorId: monitorId,
        projectId: projectId,
        onlyCheckRequestReceivedAt: true,
        requestReceivedAt: toDateOrNow(payload["requestReceivedAt"]),
        hostname: String(payload["hostname"] || ""),
        timeNow: toDateOrNow(payload["timeNow"]),
      };

      await MonitorResourceUtil.monitorResource(serverResponse);
      return;
    }

    if (data.kind === "incoming-request") {
      const incomingRequest: IncomingMonitorRequest = {
        ...(payload as unknown as IncomingMonitorRequest),
        monitorId: monitorId,
        projectId: projectId,
        onlyCheckForIncomingRequestReceivedAt: true,
        incomingRequestReceivedAt: toDateOrNow(
          payload["incomingRequestReceivedAt"],
        ),
        checkedAt: toOptionalDate(payload["checkedAt"]),
      };

      await MonitorResourceUtil.monitorResource(incomingRequest);
      return;
    }

    if (data.kind === "incoming-email") {
      const incomingEmailRequest: IncomingEmailMonitorRequest = {
        ...(payload as unknown as IncomingEmailMonitorRequest),
        monitorId: monitorId,
        projectId: projectId,
        onlyCheckForIncomingEmailReceivedAt: true,
        emailReceivedAt: toDateOrNow(payload["emailReceivedAt"]),
        checkedAt: toOptionalDate(payload["checkedAt"]),
        emailFrom: String(payload["emailFrom"] || ""),
        emailTo: String(payload["emailTo"] || ""),
        emailSubject: String(payload["emailSubject"] || ""),
        emailBody: String(payload["emailBody"] || ""),
      };

      await MonitorResourceUtil.monitorResource(incomingEmailRequest);
      return;
    }
  } catch (error) {
    logMonitorEvaluationError({
      error: error,
      message: `Error in queued monitor sweep evaluation (${data.kind}) for monitorId: ${data.monitorId}`,
      attributes: { projectId: data.projectId },
    });
  }
}
