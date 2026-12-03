import RunCron from "../../Utils/Cron";
import JobDictionary from "../../Utils/JobDictionary";
import { QueueJob } from "Common/Server/Infrastructure/Queue";
import DataObservabilityRunner from "Common/Server/Utils/DataObservability/DataObservabilityRunner";
import DataPipelineScheduleCheck from "Common/Server/Utils/DataObservability/DataPipelineScheduleCheck";
import DataProductCheck from "Common/Server/Utils/DataObservability/DataProductCheck";
import DataBiSync from "Common/Server/Utils/DataObservability/Bi/DataBiSync";
import DataBiRefreshCheck from "Common/Server/Utils/DataObservability/Bi/DataBiRefreshCheck";
import DataReconciliationCompare from "Common/Server/Utils/DataObservability/DataReconciliationCompare";
import {
  DATA_OBSERVABILITY_COLLECT_STORE_JOB,
  DATA_OBSERVABILITY_DISCOVER_TABLE_USAGE_JOB,
  queueTableUsageDiscoveryForEach,
} from "Common/Server/Utils/DataObservability/DataObservabilityJobs";
import TableUsageDiscovery from "Common/Server/Utils/DataObservability/TableUsageDiscovery";
import SpanDiscovery from "Common/Server/Utils/DataObservability/SpanDiscovery";
import OneUptimeDate from "Common/Types/Date";
import {
  EVERY_DAY,
  EVERY_FIFTEEN_MINUTE,
  EVERY_FIVE_MINUTE,
  EVERY_HOUR,
} from "Common/Utils/CronTime";
import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import { WatchedTableMeteredPlan } from "Common/Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import WatchedTableMeteredPlanType from "Common/Server/Types/Billing/MeteredPlan/WatchedTableMeteredPlan";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";

/*
 * DATA OBSERVABILITY'S SCHEDULE.
 *
 * Every five minutes, claim the stores whose table health is due on a
 * worker, oldest due first, and queue one collection per store - every
 * store due, a claim of 500 at a time, up to 10,000 a run (#12367,
 * DataObservabilityRunner.claimAndQueueDueStores). Stores a probe collects
 * are claimed by their probe's own poll instead
 * (ProbeIngest/DataObservability).
 *
 * Every fifteen minutes, queue one table usage discovery per project whose
 * databases are read: which services read and write each table, from the
 * last hour of their database spans, and which jobs ran, from their traces
 * (SpanDiscovery).
 *
 * Every five minutes, check every pipeline's schedule: how late its next
 * run is, and how long its running run has taken (DataPipelineScheduleCheck).
 *
 * Every five minutes, check every data product's tables against its SLA:
 * which are late, and what its data is as of (DataProductCheck).
 *
 * Every fifteen minutes, reconcile every reconciliation's two sides - also
 * done as each side is recorded - so a side that stopped being read is
 * noticed (DataReconciliationCompare).
 *
 * Every five minutes, every Power BI dataset whose last refresh failed - as
 * the hourly read of its BI tool left it - says so, for its tool's alerts on
 * failed refreshes (DataBiRefreshCheck).
 */

// How long one store's collection may run: a handful of catalog statements, each bounded.
const COLLECT_STORE_TIMEOUT_IN_MS: number = 5 * 60 * 1000;

function readId(job: QueueJob | undefined, key: string): ObjectID | null {
  const data: JSONObject = (job?.data || {}) as JSONObject;
  const value: unknown = data[key];

  return typeof value === "string" && ObjectID.isValidUUID(value)
    ? new ObjectID(value)
    : null;
}

RunCron(
  "DataObservability:CollectDueStores",
  {
    schedule: EVERY_FIVE_MINUTE,
    runOnStartup: false,
    timeoutInMS: 4 * 60 * 1000,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    await DataObservabilityRunner.claimAndQueueDueStores(deadline);
  },
);

JobDictionary.setJobFunction(
  DATA_OBSERVABILITY_COLLECT_STORE_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");
    const dataStoreId: ObjectID | null = readId(job, "dataStoreId");

    if (projectId && dataStoreId) {
      await DataObservabilityRunner.collectStore(projectId, dataStoreId);
    }
  },
);
JobDictionary.setTimeoutInMs(
  DATA_OBSERVABILITY_COLLECT_STORE_JOB,
  COLLECT_STORE_TIMEOUT_IN_MS,
);

// How long one project's discovery may run: one ClickHouse read, then its writes.
const DISCOVER_TABLE_USAGE_TIMEOUT_IN_MS: number = 5 * 60 * 1000;

/*
 * The tables each project has under watch, counted for the bill, which charges
 * nothing for them until the plan has a price (WatchedTableMeteredPlan).
 *
 * Only the projects with a watched table, and those whose last report had
 * some - to report, once, that they now owe nothing - found in one statement
 * (WatchedTableMeteredPlan.getProjectIdsToCount, #12370). It used to read
 * every row of DataStore, the stores Data Security keeps for every service's
 * telemetry included, to visit every project with one.
 */
RunCron(
  "DataObservability:CountWatchedTables",
  {
    schedule: EVERY_DAY,
    runOnStartup: false,
    timeoutInMS: 30 * 60 * 1000,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    if (!IsBillingEnabled) {
      return;
    }

    const projectIds: Array<ObjectID> =
      await WatchedTableMeteredPlanType.getProjectIdsToCount();

    for (const projectId of projectIds) {
      if (deadline.hasPassed()) {
        logger.warn(
          "Data Observability: the daily watched tables count ran out of time before every project was counted.",
        );
        break;
      }

      try {
        await WatchedTableMeteredPlan.reportQuantityToBillingProvider(
          projectId,
        );
      } catch (error) {
        logger.error(
          `Data Observability: could not count the watched tables of project ${projectId.toString()}.`,
        );
        logger.error(error);
      }
    }
  },
);

RunCron(
  "DataObservability:DiscoverTableUsageForProjects",
  {
    schedule: EVERY_FIFTEEN_MINUTE,
    runOnStartup: false,
    timeoutInMS: 4 * 60 * 1000,
  },
  async () => {
    await queueTableUsageDiscoveryForEach(
      await TableUsageDiscovery.getProjectIds(),
    );
  },
);

JobDictionary.setJobFunction(
  DATA_OBSERVABILITY_DISCOVER_TABLE_USAGE_JOB,
  async (job?: QueueJob): Promise<void> => {
    const projectId: ObjectID | null = readId(job, "projectId");

    if (projectId) {
      await SpanDiscovery.discoverProject(projectId);
    }
  },
);
JobDictionary.setTimeoutInMs(
  DATA_OBSERVABILITY_DISCOVER_TABLE_USAGE_JOB,
  DISCOVER_TABLE_USAGE_TIMEOUT_IN_MS,
);

RunCron(
  "DataObservability:CheckPipelineSchedules",
  {
    schedule: EVERY_FIVE_MINUTE,
    runOnStartup: false,
    timeoutInMS: 4 * 60 * 1000,
  },
  async () => {
    await DataPipelineScheduleCheck.checkAll(OneUptimeDate.getCurrentDate());
  },
);

RunCron(
  "DataObservability:CheckDataProducts",
  {
    schedule: EVERY_FIVE_MINUTE,
    runOnStartup: false,
    timeoutInMS: 4 * 60 * 1000,
  },
  async () => {
    await DataProductCheck.checkAll(OneUptimeDate.getCurrentDate());
  },
);

RunCron(
  "DataObservability:CompareReconciliations",
  {
    schedule: EVERY_FIFTEEN_MINUTE,
    runOnStartup: false,
    timeoutInMS: 10 * 60 * 1000,
  },
  async () => {
    await DataReconciliationCompare.compareAll(OneUptimeDate.getCurrentDate());
  },
);

RunCron(
  "DataObservability:CheckBiRefreshes",
  {
    schedule: EVERY_FIVE_MINUTE,
    runOnStartup: false,
    timeoutInMS: 4 * 60 * 1000,
  },
  async () => {
    await DataBiRefreshCheck.checkAll(OneUptimeDate.getCurrentDate());
  },
);

// Every BI tool's dashboards, and the tables behind them, once an hour.
RunCron(
  "DataObservability:SyncBiDashboards",
  {
    schedule: EVERY_HOUR,
    runOnStartup: false,
    timeoutInMS: 50 * 60 * 1000,
  },
  async () => {
    await DataBiSync.syncAll();
  },
);
