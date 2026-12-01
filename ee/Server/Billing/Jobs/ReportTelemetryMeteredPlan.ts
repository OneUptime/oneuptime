import ObjectID from "Common/Types/ObjectID";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import RunCron from "App/FeatureSet/Workers/Utils/Cron";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Sleep from "Common/Types/Sleep";
import { EVERY_DAY, EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import {
  IsBillingEnabled,
  IsDevelopment,
} from "Common/Server/EnvironmentConfig";
import ProjectService from "Common/Server/Services/ProjectService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import {
  ActiveMonitoringMeteredPlan,
  LogDataIngestMeteredPlan,
  MetricsDataIngestMeteredPlan,
  TracesDataIngestMetredPlan,
  ProfilesDataIngestMeteredPlan,
  SessionReplayDataIngestMeteredPlan,
  SecurityEventsDataIngestMeteredPlan,
} from "Common/Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import ServerMeteredPlan from "Common/Server/Types/Billing/MeteredPlan/ServerMeteredPlan";
import logger from "Common/Server/Utils/Logger";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import Project from "Common/Models/DatabaseModels/Project";

const PROJECT_BATCH_SIZE: number = 500;
const DEFAULT_PROJECT_CONCURRENCY: number = 5;
const DEFAULT_STRIPE_PACING_MS: number = 100;

function getProjectConcurrency(): number {
  const configured: string | undefined =
    process.env["BILLING_METERED_REPORT_CONCURRENCY"];

  if (configured !== undefined && configured.trim() !== "") {
    const parsed: number = Number.parseInt(configured, 10);

    if (Number.isFinite(parsed) && parsed > 0) {
      return parsed;
    }
  }

  if (process.env["NODE_ENV"] === "test") {
    return 1;
  }

  return DEFAULT_PROJECT_CONCURRENCY;
}

function getStripePacingIntervalMs(): number {
  const configured: string | undefined =
    process.env["BILLING_STRIPE_MIN_INTERVAL_MS"];

  if (configured !== undefined && configured.trim() !== "") {
    const parsed: number = Number.parseInt(configured, 10);

    if (Number.isFinite(parsed) && parsed >= 0) {
      return parsed;
    }
  }

  if (process.env["NODE_ENV"] === "test") {
    return 0;
  }

  return DEFAULT_STRIPE_PACING_MS;
}

/*
 * Each plan is reported on its own. They used to share one try/catch per
 * project, so the first one to fail - a Stripe error, a usage scan over its
 * time cap - skipped every plan after it, and with staging targeting only
 * yesterday, that day of those products was never billed.
 */
const METERED_PLANS_IN_REPORT_ORDER: Array<ServerMeteredPlan> = [
  LogDataIngestMeteredPlan,
  MetricsDataIngestMeteredPlan,
  TracesDataIngestMetredPlan,
  ActiveMonitoringMeteredPlan,
  ProfilesDataIngestMeteredPlan,
  SessionReplayDataIngestMeteredPlan,
  SecurityEventsDataIngestMeteredPlan,
];

RunCron(
  "MeteredPlan:ReportTelemetryMeteredPlan",
  {
    schedule: IsDevelopment ? EVERY_FIVE_MINUTE : EVERY_DAY,
    runOnStartup: false,
  },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    if (!IsBillingEnabled) {
      logger.debug(
        "MeteredPlan:ReportTelemetryMeteredPlan Billing is not enabled. Skipping job.",
      );
      return;
    }

    const concurrency: number = getProjectConcurrency();
    const pacingMs: number = getStripePacingIntervalMs();
    let afterId: string | null = null;

    while (!deadline.hasPassed()) {
      const projects: Array<Project> = await ProjectService.findAllBy({
        query: afterId
          ? { _id: QueryHelper.greaterThan(new ObjectID(afterId)) }
          : {},
        select: {
          _id: true,
        },
        sort: {
          _id: SortOrder.Ascending,
        },
        limit: PROJECT_BATCH_SIZE,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      if (projects.length === 0) {
        break;
      }

      const batchState: { nextIndex: number } = { nextIndex: 0 };

      const runWorker: () => Promise<void> = async (): Promise<void> => {
        while (batchState.nextIndex < projects.length) {
          if (deadline.hasPassed()) {
            return;
          }

          const project: Project = projects[batchState.nextIndex++]!;

          if (!project.id) {
            continue;
          }

          let plan: {
            plan: PlanType | null;
            isSubscriptionUnpaid: boolean;
          };

          try {
            plan = await ProjectService.getCurrentPlan(project.id);
          } catch (error) {
            logger.error(
              `MeteredPlan:ReportTelemetryMeteredPlan Error while reading the plan of project ${project.id}: ${error}`,
            );
            continue;
          }

          if (plan.isSubscriptionUnpaid) {
            // ignore and report when subscription is active.
            continue;
          }

          for (const meteredPlan of METERED_PLANS_IN_REPORT_ORDER) {
            if (deadline.hasPassed()) {
              return;
            }

            const productAttr: string = String(meteredPlan.getProductType());
            try {
              await meteredPlan.reportQuantityToBillingProvider(project.id, {});
              if (
                typeof Telemetry.isMetricsEnabled === "function" &&
                Telemetry.isMetricsEnabled() &&
                typeof AppMetrics.getBillingMeteredReportCounter === "function"
              ) {
                try {
                  AppMetrics.getBillingMeteredReportCounter().add(1, {
                    "billing.product": productAttr,
                    outcome: "success",
                  });
                } catch {
                  // Ignore metrics errors.
                }
              }
            } catch (error) {
              if (
                typeof Telemetry.isMetricsEnabled === "function" &&
                Telemetry.isMetricsEnabled() &&
                typeof AppMetrics.getBillingMeteredReportCounter === "function"
              ) {
                try {
                  AppMetrics.getBillingMeteredReportCounter().add(1, {
                    "billing.product": productAttr,
                    outcome: "error",
                  });
                } catch {
                  // Ignore metrics errors.
                }
              }
              logger.error(
                `MeteredPlan:ReportTelemetryMeteredPlan Error while reporting ${meteredPlan.getProductType()} for project ${project.id}: ${error}`,
              );
            }

            if (pacingMs > 0) {
              await Sleep.sleep(pacingMs);
            }
          }
        }
      };

      const workerCount: number = Math.min(concurrency, projects.length);
      await Promise.all(
        Array.from({ length: workerCount }, (): Promise<void> => {
          return runWorker();
        }),
      );

      const lastId: string | undefined =
        projects[projects.length - 1]?.id?.toString() ||
        projects[projects.length - 1]?._id?.toString();

      if (projects.length < PROJECT_BATCH_SIZE || !lastId) {
        break;
      }

      afterId = lastId;
    }
  },
);
