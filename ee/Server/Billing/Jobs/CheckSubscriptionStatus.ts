import ObjectID from "Common/Types/ObjectID";
import RunCron from "App/FeatureSet/Workers/Utils/Cron";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import SubscriptionStatus, {
  SubscriptionStatusUtil,
} from "Common/Types/Billing/SubscriptionStatus";
import Sleep from "Common/Types/Sleep";
import { EVERY_DAY, EVERY_MINUTE } from "Common/Utils/CronTime";
import {
  IsBillingEnabled,
  IsDevelopment,
} from "Common/Server/EnvironmentConfig";
import BillingService, { Invoice } from "Common/Server/Services/BillingService";
import ProjectService from "Common/Server/Services/ProjectService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import Project from "Common/Models/DatabaseModels/Project";
import { InvoiceStatus } from "Common/Models/DatabaseModels/BillingInvoice";

const PROJECT_BATCH_SIZE: number = 500;
const DEFAULT_PROJECT_CONCURRENCY: number = 5;
const DEFAULT_STRIPE_PACING_MS: number = 100;

function getProjectConcurrency(): number {
  const configured: string | undefined =
    process.env["BILLING_SUBSCRIPTION_CHECK_CONCURRENCY"];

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

RunCron(
  "PaymentProvider:CheckSubscriptionStatus",
  { schedule: IsDevelopment ? EVERY_MINUTE : EVERY_DAY, runOnStartup: false },
  async (deadline: JobDeadline = JobDeadline.none()) => {
    if (!IsBillingEnabled) {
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
          paymentProviderSubscriptionId: true,
          paymentProviderMeteredSubscriptionId: true,
          paymentProviderCustomerId: true,
        },
        sort: {
          _id: SortOrder.Ascending,
        },
        limit: PROJECT_BATCH_SIZE,
        skip: 0,
        props: {
          isRoot: true,
          ignoreHooks: true,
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

          try {
            let cachedHasUnpaidInvoices: boolean | null = null;

            const hasUnpaidInvoices: () => Promise<boolean> =
              async (): Promise<boolean> => {
                if (cachedHasUnpaidInvoices !== null) {
                  return cachedHasUnpaidInvoices;
                }
                if (!project.paymentProviderCustomerId) {
                  cachedHasUnpaidInvoices = false;
                  return cachedHasUnpaidInvoices;
                }
                const invoices: Array<Invoice> =
                  await BillingService.getInvoices(
                    project.paymentProviderCustomerId,
                  );
                cachedHasUnpaidInvoices = invoices.some((invoice: Invoice) => {
                  return (
                    invoice.status === InvoiceStatus.Open ||
                    invoice.status === InvoiceStatus.Uncollectible
                  );
                });
                return cachedHasUnpaidInvoices;
              };

            if (project.paymentProviderSubscriptionId) {
              let subscriptionState: SubscriptionStatus =
                await BillingService.getSubscriptionStatus(
                  project.paymentProviderSubscriptionId as string,
                );

              /*
               * If Stripe reports an inactive state but no Open/Uncollectible
               * invoices exist, treat as Active to avoid false unpaid banners.
               */
              if (
                SubscriptionStatusUtil.isSubscriptionInactive(
                  subscriptionState,
                ) &&
                !(await hasUnpaidInvoices())
              ) {
                subscriptionState = SubscriptionStatus.Active;
              }

              await ProjectService.updateOneById({
                id: project.id!,
                data: {
                  paymentProviderSubscriptionStatus: subscriptionState,
                },
                props: {
                  isRoot: true,
                  ignoreHooks: true,
                },
              });

              if (pacingMs > 0) {
                await Sleep.sleep(pacingMs);
              }
            }

            if (deadline.hasPassed()) {
              return;
            }

            if (project.paymentProviderMeteredSubscriptionId) {
              let subscriptionState: SubscriptionStatus =
                await BillingService.getSubscriptionStatus(
                  project.paymentProviderMeteredSubscriptionId as string,
                );

              if (
                SubscriptionStatusUtil.isSubscriptionInactive(
                  subscriptionState,
                ) &&
                !(await hasUnpaidInvoices())
              ) {
                subscriptionState = SubscriptionStatus.Active;
              }

              await ProjectService.updateOneById({
                id: project.id!,
                data: {
                  paymentProviderMeteredSubscriptionStatus: subscriptionState,
                },
                props: {
                  isRoot: true,
                  ignoreHooks: true,
                },
              });

              if (pacingMs > 0) {
                await Sleep.sleep(pacingMs);
              }
            }
          } catch (err) {
            logger.error(err);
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
