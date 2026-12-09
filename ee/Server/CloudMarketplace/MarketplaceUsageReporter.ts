import MarketplaceCharge from "Common/Models/DatabaseModels/MarketplaceCharge";
import MarketplaceSubscription from "Common/Models/DatabaseModels/MarketplaceSubscription";
import MarketplaceUsageReport from "Common/Models/DatabaseModels/MarketplaceUsageReport";
import Project from "Common/Models/DatabaseModels/Project";
import TelemetryUsageBilling from "Common/Models/DatabaseModels/TelemetryUsageBilling";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { ACTIVE_MONITOR_PRICE_IN_USD_PER_MONTH } from "Common/Types/Billing/PayAsYouGoPricing";
import ProjectBalanceType from "Common/Types/Billing/ProjectBalanceType";
import SubscriptionPlan from "Common/Types/Billing/SubscriptionPlan";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import RecordActorType from "Common/Types/Database/RecordActor";
import OneUptimeDate from "Common/Types/Date";
import MarketplaceSubscriptionStatus from "Common/Types/Marketplace/MarketplaceSubscriptionStatus";
import MarketplaceUsageReportStatus from "Common/Types/Marketplace/MarketplaceUsageReportStatus";
import ObjectID from "Common/Types/ObjectID";
import { getAllEnvVars } from "Common/Server/EnvironmentConfig";
import Semaphore, {
  SemaphoreLockTimeoutError,
  SemaphoreMutex,
} from "Common/Server/Infrastructure/Semaphore";
import RunLockUnavailableError from "App/FeatureSet/Workers/Utils/RunLockUnavailableError";
import MarketplaceChargeService, {
  ClaimedMarketplaceCharge,
} from "Common/Server/Services/MarketplaceChargeService";
import MarketplaceSubscriptionService from "Common/Server/Services/MarketplaceSubscriptionService";
import MarketplaceUsageReportService from "Common/Server/Services/MarketplaceUsageReportService";
import ProjectService from "Common/Server/Services/ProjectService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import TelemetryUsageBillingService, {
  ClaimedUsageBilling,
} from "Common/Server/Services/TelemetryUsageBillingService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import ActiveMonitorLimit from "Common/Server/Utils/Billing/ActiveMonitorLimit";
import JobRotation, {
  JobRotationResult,
  JobRun,
} from "Common/Server/Utils/JobRotation";
import logger from "Common/Server/Utils/Logger";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import MarketplaceAdapter, {
  MarketplaceStatus,
  MarketplaceUsageHour,
  MarketplaceUsageResult,
} from "./MarketplaceAdapter";
import MarketplaceAdapters from "./MarketplaceAdapters";
import MarketplaceUsageCalculator, {
  MarketplaceUsageCharge,
} from "./MarketplaceUsageCalculator";
import MarketplacePurchases from "./MarketplacePurchases";
/*
 * Common's EntityManager, the one its services take: "typeorm" imported here
 * can resolve to another copy, whose EntityManager is not Common's.
 */
import { EntityManager } from "Common/Server/Services/DatabaseService";

/*
 * Reports what each marketplace-billed project owes to the marketplace that
 * bills it, every hour (Workers: Marketplace:ReportUsage), and once more when
 * a purchase ends or its project is deleted.
 *
 * For each purchase in force, the period since the last report - normally
 * the last whole hour - is priced by MarketplaceUsageCalculator, written down
 * as a MarketplaceUsageReport, and only then sent. The record carries
 * everything the marketplace deduplicates on (the hour, the timestamp, the
 * operation ID), so a send that fails, times out, or whose answer is lost is
 * sent again as exactly the same record, and is counted once:
 *
 *   - AWS answers an identical BatchMeterUsage record as it did the first
 *     time;
 *   - Azure accepts one event per hour per dimension and answers a second
 *     with "Duplicate" and the event it kept - this one, sent again;
 *   - Google Cloud's Service Control counts an operation ID once.
 *
 * A report also bills the project's balance top-ups since the last one
 * (MarketplaceCharge): they ride in the hour's report, never as a record of
 * their own, because Microsoft Marketplace takes one event per hour per
 * dimension and would refuse a second as a duplicate.
 *
 * What a report bills - the period, the telemetry rows, the charges - is
 * claimed for it in the transaction that writes the report, so no later
 * report bills it again. A report that cannot be written, or a crash part
 * way through, claims nothing: the next report bills it all, and nothing is
 * billed twice.
 *
 * AWS and Microsoft keep one record per purchase and hour, and refuse any
 * other in that hour as a duplicate: each report is filed in the hour its
 * usage ends in (MarketplaceUsageHour), and never in an hour another report
 * of the purchase is filed in (isHourTaken).
 *
 * A report the marketplace will not take any more (it is a day old - their
 * deadline - or refused for good, including as a duplicate of a different
 * report in its hour) is marked Failed and logged loudly: that is revenue
 * someone has to look at.
 */

const REPORT_LOCK_NAMESPACE: string = "marketplace-usage-report";
// Every marketplace stops accepting a usage record about a day after its time.
const MAX_REPORT_AGE_IN_HOURS: number = 23;
/*
 * TelemetryUsageBilling.day, as the staging writes it in UTC ("Oct 15, 2026",
 * TelemetryUsageBillingService.getUsageDayString), and as the model's comment
 * describes it ("15-10-2026").
 */
const STAGED_DAY_PATTERN: RegExp = /^([A-Za-z]{3}) (\d{1,2}), (\d{4})$/;
const NUMERIC_DAY_PATTERN: RegExp = /^(\d{2})-(\d{2})-(\d{4})$/;
const MONTH_ABBREVIATIONS: Array<string> = [
  "jan",
  "feb",
  "mar",
  "apr",
  "may",
  "jun",
  "jul",
  "aug",
  "sep",
  "oct",
  "nov",
  "dec",
];

/*
 * How a run of reportAll went (#13242): the purchases whose report was
 * started, how many of them an error stopped - Valkey not reached for one's
 * lock (RunLockUnavailableError), the database, a marketplace - and the
 * first of the errors. The job's run ends as failed, saying how many.
 */
export interface MarketplaceUsageRunResult {
  started: number;
  failed: number;
  firstError: unknown;
}

export default class MarketplaceUsageReporter {
  /*
   * The hourly job: every purchase that bills a project now, and every
   * purchase - whatever has happened to it since - with a report still
   * waiting to be confirmed.
   *
   * The job's run (Marketplace:ReportUsage) starts no purchase once its
   * deadline has passed, and its next run starts with the purchases this one
   * did not reach (JobRotation, #12556). A purchase passed over loses
   * nothing: its next report sends the reports still waiting first, then
   * bills all the time since its last one (usageReportedUntil), with the
   * telemetry and top-ups no report has claimed. So the hour it missed is
   * billed an hour late, in the next hour's report, well inside the day AWS
   * and Microsoft take usage for. Google Cloud counts a report by its
   * operation ID, whatever its hour. Called without a job's run (by a test,
   * say), it goes through every purchase in the order read, and keeps no
   * place.
   *
   * A purchase whose report failed does not stop the others; the run is
   * told how many failed, and ends as failed (#13242).
   */
  public static async reportAll(
    jobRun?: JobRun | undefined,
  ): Promise<MarketplaceUsageRunResult> {
    const purchases: Array<MarketplaceSubscription> =
      await MarketplaceSubscriptionService.findBy({
        query: {
          projectId: QueryHelper.notNull(),
          status: MarketplaceSubscriptionStatus.Active,
        },
        select: MarketplaceSubscriptionService.getPurchaseSelect(),
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });

    const seen: Set<string> = new Set(
      purchases.map((purchase: MarketplaceSubscription): string => {
        return purchase.id!.toString();
      }),
    );

    const pendingReports: Array<MarketplaceUsageReport> =
      await MarketplaceUsageReportService.findBy({
        query: { status: MarketplaceUsageReportStatus.Pending },
        select: { marketplaceSubscriptionId: true },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });

    for (const report of pendingReports) {
      const purchaseId: string | undefined =
        report.marketplaceSubscriptionId?.toString();

      if (!purchaseId || seen.has(purchaseId)) {
        continue;
      }

      seen.add(purchaseId);

      const purchase: MarketplaceSubscription | null =
        await MarketplaceSubscriptionService.findPurchaseById(
          new ObjectID(purchaseId),
        );

      if (purchase) {
        purchases.push(purchase);
      }
    }

    const failures: { first: unknown; count: number } = {
      first: undefined,
      count: 0,
    };

    const rotation: JobRotationResult = await JobRotation.forEach({
      jobName: jobRun?.jobName || "MarketplaceUsageReporter",
      keepPlace: Boolean(jobRun),
      deadline: jobRun?.deadline,
      items: purchases,
      getKey: (purchase: MarketplaceSubscription): string | undefined => {
        return purchase.id?.toString();
      },
      work: async (purchase: MarketplaceSubscription): Promise<void> => {
        await MarketplaceUsageReporter.reportForPurchase(purchase);
      },
      onError: (purchase: MarketplaceSubscription, err: unknown): void => {
        if (failures.count === 0) {
          failures.first = err;
        }

        failures.count++;
        logger.error(
          `Marketplace usage report failed for purchase ${purchase.id?.toString()} (${purchase.marketplace}).`,
        );
        logger.error(err);
      },
    });

    return {
      started: rotation.started,
      failed: rotation.failed,
      firstError: failures.first,
    };
  }

  /*
   * The purchase is ending: bill what was used up to now, while the
   * marketplace still accepts it (AWS gives an hour after it deprovisions a
   * license; Google takes usage stamped before the cancellation). Best
   * effort - an ending must never wait on, or fail because of, a report.
   */
  public static async reportFinalUsage(
    purchase: MarketplaceSubscription,
  ): Promise<void> {
    try {
      await MarketplaceUsageReporter.reportForPurchase(purchase, {
        isFinal: true,
      });
    } catch (err) {
      logger.error(
        `Final marketplace usage report failed for purchase ${purchase.id?.toString()} (${purchase.marketplace}).`,
      );
      logger.error(err);
    }
  }

  /*
   * The project is about to be deleted (ProjectService.onBeforeDelete): bill
   * what it used since its last hourly report, and the balance top-ups bought
   * since, while it is still there to be priced - the report reads its plan,
   * its seats and its monitors. Once it is gone, its purchase is unlinked
   * (MarketplacePurchases.unlinkProject), and no report would ever
   * bill that time.
   *
   * The report is written before this returns, and sent after, so the delete
   * never waits on a marketplace: a report the marketplace does not take now
   * stays Pending, and the hourly job sends it again - reportAll reads every
   * purchase with a report waiting, linked to a project or not, and a report
   * is sent from itself and its purchase alone. Best effort, as
   * reportFinalUsage is: a delete never fails because of a report.
   */
  public static async reportFinalUsageOfProject(
    projectId: ObjectID,
  ): Promise<void> {
    try {
      const purchase: MarketplaceSubscription | null =
        await MarketplaceSubscriptionService.findPurchaseForProject(projectId);

      // A purchase that bills the project now, as the hourly job reads it.
      const isBilling: (purchase: MarketplaceSubscription) => boolean = (
        purchase: MarketplaceSubscription,
      ): boolean => {
        return (
          purchase.projectId?.toString() === projectId.toString() &&
          purchase.status === MarketplaceSubscriptionStatus.Active
        );
      };

      if (
        !purchase ||
        !isBilling(purchase) ||
        !MarketplaceAdapters.get(purchase.marketplace!).isConfigured()
      ) {
        return;
      }

      const written: { report: MarketplaceUsageReport | null } = {
        report: null,
      };

      let isLocked: boolean;

      try {
        isLocked = await MarketplaceUsageReporter.underLock(
          purchase,
          async (
            current: MarketplaceSubscription,
            adapter: MarketplaceAdapter,
          ): Promise<void> => {
            // Read again under the lock: a webhook may have just ended it.
            if (!isBilling(current)) {
              return;
            }

            written.report = await MarketplaceUsageReporter.writeNextReport(
              current,
              adapter,
              {
                isFinal: true,
                chargesOnly: current.isUsageMetered === false,
              },
            );
          },
        );
      } catch (err) {
        if (!(err instanceof RunLockUnavailableError)) {
          throw err;
        }

        // Not another report: Valkey could not be asked for the lock (#13242).
        logger.error(
          `Marketplace usage of project ${projectId.toString()} since its last report was NOT billed: Valkey could not be reached for the report lock of purchase ${purchase.id?.toString()} (${purchase.marketplace}) when the project was deleted: ${err.reason}`,
        );
        return;
      }

      if (!isLocked) {
        logger.error(
          `Marketplace usage of project ${projectId.toString()} since its last report was NOT billed: another report of purchase ${purchase.id?.toString()} (${purchase.marketplace}) was running when the project was deleted.`,
        );
        return;
      }

      if (written.report) {
        // Not awaited: the delete goes on while the marketplace answers.
        void MarketplaceUsageReporter.sendWaitingReports(purchase);
      }
    } catch (err) {
      logger.error(
        `Final marketplace usage report failed for project ${projectId.toString()}, which is being deleted.`,
      );
      logger.error(err);
    }
  }

  public static async reportForPurchase(
    purchase: MarketplaceSubscription,
    options?: { isFinal?: boolean | undefined },
  ): Promise<void> {
    await MarketplaceUsageReporter.underLock(
      purchase,
      async (
        current: MarketplaceSubscription,
        adapter: MarketplaceAdapter,
      ): Promise<void> => {
        await MarketplaceUsageReporter.resendPendingReports(current, adapter);

        if (
          !current.projectId ||
          current.status !== MarketplaceSubscriptionStatus.Active
        ) {
          return;
        }

        const report: MarketplaceUsageReport | null =
          await MarketplaceUsageReporter.writeNextReport(current, adapter, {
            isFinal: Boolean(options?.isFinal),
            /*
             * A deal whose fee the marketplace already charges in full (a
             * flat private offer) meters no usage - but a balance top-up is
             * bought on top of it, and is still billed.
             */
            chargesOnly: current.isUsageMetered === false,
          });

        if (report) {
          await MarketplaceUsageReporter.send(current, report, adapter);
        }
      },
    );
  }

  /*
   * Sends the purchase's reports still waiting, as the hourly job would -
   * the final report of a project being deleted, after the delete has moved
   * on. What the marketplace does not take now, the hourly job sends again.
   */
  private static async sendWaitingReports(
    purchase: MarketplaceSubscription,
  ): Promise<void> {
    try {
      await MarketplaceUsageReporter.underLock(
        purchase,
        async (
          current: MarketplaceSubscription,
          adapter: MarketplaceAdapter,
        ): Promise<void> => {
          await MarketplaceUsageReporter.resendPendingReports(current, adapter);
        },
      );
    } catch (err) {
      logger.error(
        `Marketplace usage reports of purchase ${purchase.id?.toString()} (${purchase.marketplace}) could not be sent now; the hourly job sends them again.`,
      );
      logger.error(err);
    }
  }

  /*
   * Runs `work` on the purchase as it stands now - read again under the
   * purchase's report lock, as the period moves with every report - and its
   * marketplace's adapter. Returns false without running it when this server
   * is not set up for the marketplace, or another report of the purchase
   * holds the lock. Throws RunLockUnavailableError when Valkey could not be
   * asked for the lock (#13242): then nobody reports the purchase, which
   * "already running" would have said.
   */
  private static async underLock(
    purchase: MarketplaceSubscription,
    work: (
      current: MarketplaceSubscription,
      adapter: MarketplaceAdapter,
    ) => Promise<void>,
  ): Promise<boolean> {
    const adapter: MarketplaceAdapter = MarketplaceAdapters.get(
      purchase.marketplace!,
    );

    if (!adapter.isConfigured()) {
      return false;
    }

    let mutex: SemaphoreMutex | null = null;

    try {
      mutex = await Semaphore.lock({
        key: purchase.id!.toString(),
        namespace: REPORT_LOCK_NAMESPACE,
        lockTimeout: 120_000,
        acquireTimeout: 30_000,
      });
    } catch (error) {
      if (error instanceof SemaphoreLockTimeoutError) {
        // Another report for this purchase is running.
        logger.debug(
          `Marketplace usage report for ${purchase.id?.toString()} is already running.`,
        );
        return false;
      }

      throw new RunLockUnavailableError({
        lock: `the report lock of purchase ${purchase.id?.toString()}`,
        left: "its usage was not reported",
        error: error,
      });
    }

    try {
      const current: MarketplaceSubscription | null =
        await MarketplaceSubscriptionService.findPurchaseById(purchase.id!);

      if (current) {
        await work(current, adapter);
      }

      return true;
    } finally {
      if (mutex) {
        try {
          await Semaphore.release(mutex);
        } catch (err) {
          logger.error(err);
        }
      }
    }
  }

  /*
   * Price the period since the last report, and the balance top-ups made
   * since, and write it down. Returns the report to send, or null when there
   * is nothing to bill yet - a regular report waits for the hour to end; the
   * period still moves on, carrying any fraction of a cent.
   *
   * What the report bills is claimed for it, and the report written, in one
   * transaction (#12575):
   *   - the telemetry rows it read are marked reported under its id, in one
   *     statement however many there are;
   *   - the top-ups are given its id, in one more;
   *   - the period and the carried fraction move on;
   *   - the report is inserted.
   * It is priced from what the two claims answer, so a row or a top-up that
   * another report took meanwhile is billed once, by that report. All of it
   * commits, or none of it does. A report that cannot be written, or a crash
   * part way through, leaves the period, the rows and the top-ups for the
   * next report, and nothing is billed twice.
   */
  private static async writeNextReport(
    purchase: MarketplaceSubscription,
    adapter: MarketplaceAdapter,
    options: { isFinal: boolean; chargesOnly: boolean },
  ): Promise<MarketplaceUsageReport | null> {
    const now: Date = OneUptimeDate.getCurrentDate();
    const periodStart: Date =
      purchase.usageReportedUntil || purchase.linkedAt || now;
    const periodEnd: Date = options.isFinal
      ? now
      : MarketplaceUsageReporter.getStartOfHour(now);

    if (periodEnd.getTime() <= periodStart.getTime()) {
      return null;
    }

    /*
     * The hour this report would be filed in already holds one of the
     * purchase's reports - a final one, which ended part way through it, and
     * after which the purchase went on being billed: a project delete that
     * failed, or the purchase linked to another project within the hour. AWS
     * and Microsoft would refuse a second as a duplicate, unbilled, so nothing
     * is claimed: an hourly report waits for the hour after, and bills the
     * whole time since then. A final report cannot wait, and says so loudly;
     * its time and top-ups stay for a later report, if the purchase is billed
     * again.
     */
    if (
      adapter.keepsOneReportPerHour &&
      (await MarketplaceUsageReporter.isHourTaken(
        purchase,
        periodStart,
        periodEnd,
      ))
    ) {
      if (options.isFinal) {
        logger.error(
          `Marketplace usage of purchase ${purchase.id?.toString()} (${purchase.marketplace}, project ${purchase.projectId?.toString()}) for ${OneUptimeDate.toString(periodStart)} - ${OneUptimeDate.toString(periodEnd)} was NOT billed: another report of the purchase is filed in the same hour, and ${purchase.marketplace} keeps one report per hour.`,
        );
      } else {
        logger.debug(
          `Marketplace usage of purchase ${purchase.id?.toString()} waits for the next hour: another report of the purchase is filed in this one.`,
        );
      }

      return null;
    }

    const projectId: ObjectID = purchase.projectId!;

    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        _id: true,
        paymentProviderPlanId: true,
        trialEndsAt: true,
        currentActiveMonitorsCount: true,
      },
      props: { isRoot: true },
    });

    if (!project) {
      return null;
    }

    let seats: number = 0;
    let activeMonitors: number = 0;
    let telemetryRows: Array<TelemetryUsageBilling> = [];

    if (!options.chargesOnly) {
      seats =
        await TeamMemberService.getUniqueTeamMemberCountInProject(projectId);

      activeMonitors =
        project.currentActiveMonitorsCount ??
        (await ActiveMonitorLimit.refreshCount(projectId));

      // The rows to claim, and their days: the claim answers what each costs.
      telemetryRows = await TelemetryUsageBillingService.findBy({
        query: {
          projectId: projectId,
          isReportedToBillingProvider: false,
          totalCostInUSD: QueryHelper.greaterThan(0),
        },
        select: { _id: true, day: true },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });
    }

    const trialEndsAt: Date | null = project.trialEndsAt || null;

    const charges: Array<MarketplaceCharge> =
      await MarketplaceChargeService.findUnbilled(purchase.id!);

    // The report's id, given before anything is claimed for it.
    const reportId: ObjectID = ObjectID.generate();

    let report: MarketplaceUsageReport | null = null;

    try {
      report = await MarketplaceUsageReportService.executeTransaction(
        async (
          manager: EntityManager,
        ): Promise<MarketplaceUsageReport | null> => {
          // The telemetry is this report's (or in the carried fraction).
          const claimedRows: Array<ClaimedUsageBilling> =
            await TelemetryUsageBillingService.claimUnreportedUsageBilling({
              projectId: projectId,
              ids: telemetryRows.map((row: TelemetryUsageBilling): ObjectID => {
                return row.id!;
              }),
              billingReportId: reportId,
              manager: manager,
            });

          // The top-ups are this report's.
          const claimedCharges: Array<ClaimedMarketplaceCharge> =
            await MarketplaceChargeService.claimUnbilled({
              marketplaceSubscriptionId: purchase.id!,
              ids: charges.map((each: MarketplaceCharge): ObjectID => {
                return each.id!;
              }),
              marketplaceUsageReportId: reportId,
              manager: manager,
            });

          const telemetry: { billedInUSD: number; trialInUSD: number } =
            MarketplaceUsageReporter.priceClaimedTelemetry({
              claimedRows: claimedRows,
              rowsRead: telemetryRows,
              trialEndsAt: trialEndsAt,
            });

          let smsOrCallBalanceInUSD: number = 0;
          let aiBalanceInUSD: number = 0;

          for (const each of claimedCharges) {
            const amount: number = each.amountInUSD;

            if (!Number.isFinite(amount) || amount <= 0) {
              continue;
            }

            if (each.balanceType === ProjectBalanceType.AI) {
              aiBalanceInUSD += amount;
            } else {
              smsOrCallBalanceInUSD += amount;
            }
          }

          const charge: MarketplaceUsageCharge =
            MarketplaceUsageCalculator.calculate({
              periodStart: periodStart,
              periodEnd: periodEnd,
              seats: seats,
              seatPricePerMonthInUSD: options.chargesOnly
                ? 0
                : MarketplaceUsageReporter.getSeatPricePerMonth(
                    project.paymentProviderPlanId,
                  ),
              trialEndsAt: trialEndsAt,
              activeMonitors: activeMonitors,
              activeMonitorPricePerMonthInUSD:
                ACTIVE_MONITOR_PRICE_IN_USD_PER_MONTH,
              telemetryInUSD: telemetry.billedInUSD,
              chargesInUSD: smsOrCallBalanceInUSD + aiBalanceInUSD,
              carriedInUSD: Number(purchase.unreportedUsageInUSD?.value || 0),
            });

          await MarketplaceSubscriptionService.moveUsageReportedUntil({
            id: purchase.id!,
            usageReportedUntil: periodEnd,
            unreportedUsageInUSD: charge.carriedOutInUSD,
            manager: manager,
          });

          if (charge.quantity <= 0) {
            return null;
          }

          const newReport: MarketplaceUsageReport =
            new MarketplaceUsageReport();
          newReport.id = reportId;
          newReport.marketplaceSubscriptionId = purchase.id!;
          newReport.projectId = projectId;
          newReport.marketplace = purchase.marketplace!;
          newReport.periodStart = periodStart;
          newReport.periodEnd = periodEnd;
          newReport.quantity = charge.quantity;
          newReport.status = MarketplaceUsageReportStatus.Pending;
          newReport.attempts = 0;
          // As a create OneUptime makes itself stamps it.
          newReport.createdByActorType = RecordActorType.System;
          newReport.breakdown = {
            ...charge.breakdown,
            planId: project.paymentProviderPlanId || null,
            trialEndsAt: trialEndsAt
              ? OneUptimeDate.toString(trialEndsAt)
              : null,
            trialTelemetryWaivedInUSD: telemetry.trialInUSD,
            telemetryRows: claimedRows.length,
            smsOrCallBalanceInUSD: smsOrCallBalanceInUSD,
            aiBalanceInUSD: aiBalanceInUSD,
            charges: claimedCharges.length,
            isUsageMetered: !options.chargesOnly,
            isFinal: options.isFinal,
          };

          const written: Array<MarketplaceUsageReport> =
            await MarketplaceUsageReportService.createMany({
              items: [newReport],
              props: { isRoot: true },
              manager: manager,
            });

          return written[0] || newReport;
        },
      );
    } catch (err) {
      logger.error(
        `Marketplace usage of purchase ${purchase.id?.toString()} (${purchase.marketplace}, project ${projectId.toString()}) for ${OneUptimeDate.toString(periodStart)} - ${OneUptimeDate.toString(periodEnd)} was NOT billed: its report ${reportId.toString()} could not be written, so nothing was claimed for it. ${
          options.isFinal
            ? "The purchase is ending, so only a later report of the purchase, if it is billed again, bills the period, its telemetry and its top-ups."
            : "The next report bills the period, its telemetry and its top-ups."
        }`,
      );
      throw err;
    }

    if (!options.chargesOnly) {
      // What the Billing page shows as the project's seats.
      await ProjectService.updateOneById({
        id: projectId,
        data: { paymentProviderSubscriptionSeats: seats },
        props: { isRoot: true, ignoreHooks: true },
      });
    }

    return report;
  }

  /*
   * What the telemetry rows a report claimed cost: billed, and waived for
   * the days of the plan's trial, as card billing waives them. Each row's
   * cost is the claim's answer; its day is the read's, by id - a row's day
   * never changes.
   */
  private static priceClaimedTelemetry(data: {
    claimedRows: Array<ClaimedUsageBilling>;
    rowsRead: Array<TelemetryUsageBilling>;
    trialEndsAt: Date | null;
  }): { billedInUSD: number; trialInUSD: number } {
    const dayOfRow: Map<string, string | undefined> = new Map();

    for (const row of data.rowsRead) {
      dayOfRow.set(String(row.id?.toString()).toLowerCase(), row.day);
    }

    let billedInUSD: number = 0;
    let trialInUSD: number = 0;

    for (const row of data.claimedRows) {
      const cost: number = row.totalCostInUSD;

      if (!Number.isFinite(cost) || cost <= 0) {
        continue;
      }

      if (
        MarketplaceUsageReporter.isTrialDay(
          dayOfRow.get(row.id.toString().toLowerCase()),
          data.trialEndsAt,
        )
      ) {
        trialInUSD += cost;
        continue;
      }

      billedInUSD += cost;
    }

    return { billedInUSD: billedInUSD, trialInUSD: trialInUSD };
  }

  /*
   * Whether one of the purchase's reports is already filed in the hour a
   * report for this period would be (MarketplaceUsageHour). Only a report
   * that ended part way through that hour can be, so the reports are read
   * only when the period starts part way through it: the first report after
   * the purchase was linked, or after a final one.
   */
  private static async isHourTaken(
    purchase: MarketplaceSubscription,
    periodStart: Date,
    periodEnd: Date,
  ): Promise<boolean> {
    const hour: Date = MarketplaceUsageHour.getHour(periodEnd);

    if (periodStart.getTime() <= hour.getTime()) {
      return false;
    }

    const last: MarketplaceUsageReport | null =
      await MarketplaceUsageReportService.findOneBy({
        query: { marketplaceSubscriptionId: purchase.id! },
        select: { _id: true, periodEnd: true },
        sort: { periodEnd: SortOrder.Descending },
        props: { isRoot: true },
      });

    return Boolean(
      last?.periodEnd &&
        MarketplaceUsageHour.getHour(last.periodEnd).getTime() ===
          hour.getTime(),
    );
  }

  /*
   * Reports written down but not yet confirmed - a send that failed, or the
   * process stopped between writing and sending - go out again first, as
   * they are. Past the marketplace's deadline they are marked Failed.
   */
  private static async resendPendingReports(
    purchase: MarketplaceSubscription,
    adapter: MarketplaceAdapter,
  ): Promise<void> {
    const pending: Array<MarketplaceUsageReport> =
      await MarketplaceUsageReportService.findBy({
        query: {
          marketplaceSubscriptionId: purchase.id!,
          status: MarketplaceUsageReportStatus.Pending,
        },
        select: {
          _id: true,
          projectId: true,
          periodStart: true,
          periodEnd: true,
          quantity: true,
          attempts: true,
        },
        sort: { periodEnd: SortOrder.Ascending },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });

    for (const report of pending) {
      await MarketplaceUsageReporter.send(purchase, report, adapter);
    }
  }

  private static recordUsageReportMetric(
    provider: string,
    outcome: "expired" | "accepted" | "retry" | "failed",
  ): void {
    if (
      typeof Telemetry.isMetricsEnabled !== "function" ||
      !Telemetry.isMetricsEnabled() ||
      typeof AppMetrics.getMarketplaceUsageReportCounter !== "function"
    ) {
      return;
    }

    try {
      AppMetrics.getMarketplaceUsageReportCounter().add(1, {
        "marketplace.provider": provider || "unknown",
        outcome,
      });
    } catch {
      // Ignore metrics errors.
    }
  }

  private static async send(
    purchase: MarketplaceSubscription,
    report: MarketplaceUsageReport,
    adapter: MarketplaceAdapter,
  ): Promise<void> {
    const provider: string = String(purchase.marketplace || "unknown");
    const ageInHours: number =
      (OneUptimeDate.getCurrentDate().getTime() - report.periodEnd!.getTime()) /
      (60 * 60 * 1000);

    if (ageInHours > MAX_REPORT_AGE_IN_HOURS) {
      await MarketplaceUsageReporter.markFailed(
        purchase,
        report,
        "Not accepted before the marketplace's 24-hour deadline.",
      );
      MarketplaceUsageReporter.recordUsageReportMetric(provider, "expired");
      return;
    }

    let result: MarketplaceUsageResult;

    try {
      result = await adapter.reportUsage(purchase, {
        reportId: report.id!.toString(),
        quantity: report.quantity!,
        periodStart: report.periodStart!,
        periodEnd: report.periodEnd!,
        projectId: report.projectId!.toString(),
      });
    } catch (err) {
      result = { outcome: "retry", error: (err as Error).message };
    }

    const attempts: number = (report.attempts || 0) + 1;

    if (result.outcome === "accepted") {
      await MarketplaceUsageReportService.updateOneById({
        id: report.id!,
        data: {
          status: MarketplaceUsageReportStatus.Reported,
          reportedAt: OneUptimeDate.getCurrentDate(),
          externalReportId: result.externalReportId || null,
          attempts: attempts,
          lastError: null,
        },
        props: { isRoot: true },
      });
      MarketplaceUsageReporter.recordUsageReportMetric(provider, "accepted");
      return;
    }

    if (result.outcome === "retry") {
      await MarketplaceUsageReportService.updateOneById({
        id: report.id!,
        data: {
          attempts: attempts,
          lastError: MarketplaceUsageReporter.clip(result.error || ""),
        },
        props: { isRoot: true },
      });
      MarketplaceUsageReporter.recordUsageReportMetric(provider, "retry");
      return;
    }

    await MarketplaceUsageReporter.markFailed(
      purchase,
      report,
      result.error || "Refused by the marketplace.",
      attempts,
    );
    MarketplaceUsageReporter.recordUsageReportMetric(provider, "failed");

    if (result.isPurchaseInactive) {
      await MarketplaceUsageReporter.refreshStatus(purchase, adapter);
    }
  }

  private static async markFailed(
    purchase: MarketplaceSubscription,
    report: MarketplaceUsageReport,
    error: string,
    attempts?: number | undefined,
  ): Promise<void> {
    logger.error(
      `Marketplace usage report ${report.id?.toString()} for purchase ${purchase.id?.toString()} (${purchase.marketplace}, project ${report.projectId?.toString()}) was NOT billed: ${report.quantity} units for ${OneUptimeDate.toString(report.periodStart!)} - ${OneUptimeDate.toString(report.periodEnd!)}. ${error}`,
    );

    await MarketplaceUsageReportService.updateOneById({
      id: report.id!,
      data: {
        status: MarketplaceUsageReportStatus.Failed,
        lastError: MarketplaceUsageReporter.clip(error),
        ...(attempts !== undefined ? { attempts: attempts } : {}),
      },
      props: { isRoot: true },
    });
  }

  /*
   * The marketplace refused a report because the purchase is no longer
   * billable: read where it stands now, so the project stops being served
   * (or keeps being served) on the marketplace's word, not on a guess.
   */
  private static async refreshStatus(
    purchase: MarketplaceSubscription,
    adapter: MarketplaceAdapter,
  ): Promise<void> {
    try {
      const status: MarketplaceStatus | null =
        await adapter.fetchStatus(purchase);

      if (status) {
        await MarketplacePurchases.updatePurchase(purchase, status);
      }
    } catch (err) {
      logger.error(err);
    }
  }

  /*
   * The plan's per-user monthly price. The monthly price whatever plan ID the
   * project is on: a marketplace bills month to month, and a yearly price is
   * for a yearly commitment, which on a marketplace is a private offer. A
   * plan priced by agreement (Enterprise) has no list price, and is billed as
   * the agreement says.
   */
  public static getSeatPricePerMonth(planId: string | undefined): number {
    if (!planId) {
      return 0;
    }

    const plan: SubscriptionPlan | undefined =
      SubscriptionPlan.getSubscriptionPlanById(planId, getAllEnvVars());

    if (!plan || plan.isCustomPricing()) {
      return 0;
    }

    const price: number = plan.getMonthlySubscriptionAmountInUSD();

    return Number.isFinite(price) && price > 0 ? price : 0;
  }

  /*
   * Whether a day of staged telemetry falls in the plan's trial. The day the
   * trial ends counts as a trial day: its usage is not split by the hour,
   * and the buyer gets the benefit of the doubt. A day that cannot be read
   * is billed.
   */
  public static isTrialDay(
    day: string | undefined,
    trialEndsAt: Date | null,
  ): boolean {
    if (!trialEndsAt || !day) {
      return false;
    }

    const dayStart: number | null = MarketplaceUsageReporter.readStagedDay(
      day.trim(),
    );

    return dayStart !== null && dayStart < trialEndsAt.getTime();
  }

  // The start (UTC, in ms) of a staged telemetry day, or null.
  public static readStagedDay(day: string): number | null {
    let year: number;
    let month: number;
    let dayOfMonth: number;

    const staged: RegExpMatchArray | null = day.match(STAGED_DAY_PATTERN);
    const numeric: RegExpMatchArray | null = staged
      ? null
      : day.match(NUMERIC_DAY_PATTERN);

    if (staged) {
      month = MONTH_ABBREVIATIONS.indexOf(staged[1]!.toLowerCase()) + 1;
      dayOfMonth = Number(staged[2]);
      year = Number(staged[3]);
    } else if (numeric) {
      dayOfMonth = Number(numeric[1]);
      month = Number(numeric[2]);
      year = Number(numeric[3]);
    } else {
      return null;
    }

    if (month < 1 || month > 12 || dayOfMonth < 1 || dayOfMonth > 31) {
      return null;
    }

    return Date.UTC(year, month - 1, dayOfMonth);
  }

  public static getStartOfHour(date: Date): Date {
    const start: Date = new Date(date.getTime());
    start.setUTCMinutes(0, 0, 0);
    return start;
  }

  private static clip(message: string): string {
    return message.length > 480 ? `${message.substring(0, 480)}...` : message;
  }
}
