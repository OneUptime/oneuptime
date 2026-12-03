import JobDictionary from "App/FeatureSet/Workers/Utils/JobDictionary";
import { QueueJob } from "Common/Server/Infrastructure/Queue";
import { ActiveMonitoringMeteredPlan } from "Common/Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import { ACTIVE_MONITOR_USAGE_REPORT_JOB } from "Common/Server/Utils/Billing/ActiveMonitorUsageReportJob";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * A project's active monitor usage report (ActiveMonitorUsageReportJob,
 * #12372). A monitor created or deleted queues it to run a little later,
 * so a burst of them - a Terraform apply, an import, an auto-import rule -
 * is counted once, under the active monitor limit's lock, and reported to
 * the payment provider once, with the count the project ends up with
 * (ActiveMonitoringMeteredPlan.reportQuantityToBillingProvider): one usage
 * record, not one for each monitor.
 *
 * Queued by monitor changes, never scheduled. A run that fails is tried
 * again by BullMQ, after a backoff; should the last attempt fail too, the
 * daily usage report (ReportTelemetryMeteredPlan) reports the project.
 * Registered only with billing on (registerBillingWorkerJobs), as monitor
 * changes queue it only then.
 */
export async function reportActiveMonitorUsage(job?: QueueJob): Promise<void> {
  const data: JSONObject = (job?.data || {}) as JSONObject;
  const projectIdText: unknown = data["projectId"];

  if (
    typeof projectIdText !== "string" ||
    !ObjectID.isValidUUID(projectIdText)
  ) {
    logger.warn(
      `${ACTIVE_MONITOR_USAGE_REPORT_JOB}: a job that does not say which project it is for was dropped.`,
    );
    return;
  }

  await ActiveMonitoringMeteredPlan.reportQuantityToBillingProvider(
    new ObjectID(projectIdText),
  );
}

JobDictionary.setJobFunction(
  ACTIVE_MONITOR_USAGE_REPORT_JOB,
  reportActiveMonitorUsage,
);
