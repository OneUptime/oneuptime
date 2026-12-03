import { getAllEnvVars } from "Common/Server/EnvironmentConfig";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import TelemetryUsageBillingService, {
  TelemetryUsageWindow,
} from "Common/Server/Services/TelemetryUsageBillingService";
import SubscriptionPlan, {
  PlanType,
} from "Common/Types/Billing/SubscriptionPlan";
import DatabaseNotConnectedException from "Common/Types/Exception/DatabaseNotConnectedException";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";

/*
 * What the statement runs on: the app's connection, or a test's. Typed by
 * shape, as ee and Common each load their own typeorm.
 */
export interface StatementRunner {
  query: (statement: string, parameters: Array<unknown>) => Promise<unknown>;
}

/*
 * WHICH PROJECTS THE DAILY USAGE REPORT VISITS (#12340).
 *
 * The daily usage report (MeteredReportPass) used to visit every project
 * with a plan and active subscriptions: a live check of its payment setup -
 * payment provider reads, for a project on the Free plan - then each of its
 * seven plans: a ClickHouse read for each telemetry product, and the active
 * monitor count written to the payment provider, 0 or not. Most projects,
 * sign-ups that never set anything up, had nothing for it to report.
 *
 * Now each page of projects is asked first which of them have something to
 * report, and only those are visited. A project is visited when it has:
 *
 *   - telemetry in the week staging looks back over (the 7 complete UTC days
 *     before today): usage staged for one of those days, or else rows a
 *     telemetry product bills, read from ClickHouse for the projects
 *     Postgres found nothing for;
 *   - active monitors: a monitor that is not Manual, or an active monitor
 *     count the project still shows;
 *   - an active monitor count the payment provider was last told that is
 *     not 0 (Project.paymentProviderActiveMonitorsCount): the report writes
 *     0 once the last monitor is gone, if the write made when it went
 *     failed;
 *   - usage that costs something and was never reported, to charge or to
 *     waive;
 *   - no telemetry billing start kept yet (Project.meteredBillingStartsAt),
 *     while it may pay as it goes: a paid plan, or a payment method on file
 *     or not read yet. The start is the day after the first report that
 *     found the project authorized, and usage before it is never billed, so
 *     a project that adds a card is still visited the day after, as it
 *     always was, and not only once its first telemetry arrives.
 *
 * Every other project is passed over: no payment provider read, no
 * ClickHouse read of its own, no plan run. A project wrongly visited costs
 * a visit; one wrongly passed over would not be billed. So each of these
 * reads leans towards visiting, and the pass visits the whole page when
 * they fail.
 */
export default class MeteredReportVisits {
  /*
   * Of a page of projects ($1), the ones Postgres knows have something to
   * report, in one statement. The project's own columns first, then the
   * reads of its rows, each stopping at the first it finds:
   *
   *   - usage staged in the window, $2 to $3, by the usage table's
   *     ("projectId", "createdAt") index (a staged row's createdAt is the
   *     UTC midnight of its day): a project that sends telemetry every day,
   *     however much of it, is found here, and never read in ClickHouse;
   *   - a monitor that is not Manual ($4), by the monitors'
   *     ("projectId", "isArchived", "createdAt") index;
   *   - usage never reported that costs something, by the usage table's
   *     index of exactly those rows.
   *
   * $5 is the ids of the paid plans' prices, for a project that may pay as
   * it goes without a payment method on file.
   */
  public static readonly SOMETHING_TO_REPORT_STATEMENT: string =
    'SELECT p."_id"::text AS "projectId" FROM "Project" p WHERE p."_id" = ANY($1::uuid[]) AND (' +
    'p."currentActiveMonitorsCount" > 0 ' +
    'OR p."paymentProviderActiveMonitorsCount" > 0 ' +
    'OR (p."meteredBillingStartsAt" IS NULL AND p."paymentProviderCustomerId" IS NOT NULL AND (p."paymentProviderPlanId" = ANY($5::text[]) OR p."paymentProviderHasPaymentMethod" IS DISTINCT FROM false)) ' +
    'OR EXISTS (SELECT 1 FROM "TelemetryUsageBilling" u WHERE u."projectId" = p."_id" AND u."createdAt" >= $2 AND u."createdAt" <= $3 AND u."deletedAt" IS NULL) ' +
    'OR EXISTS (SELECT 1 FROM "Monitor" m WHERE m."projectId" = p."_id" AND m."monitorType" <> $4 AND m."deletedAt" IS NULL) ' +
    'OR EXISTS (SELECT 1 FROM "TelemetryUsageBilling" u WHERE u."projectId" = p."_id" AND u."isReportedToBillingProvider" = false AND u."totalCostInUSD" > 0 AND u."deletedAt" IS NULL))';

  /*
   * The projects of a page the report visits, as their ids in lower case:
   * those Postgres knows have something to report, then, of the others,
   * those with telemetry in the window. Throws when a read fails, and the
   * pass then visits the whole page.
   */
  public static async readProjectsToVisit(
    page: Array<ObjectID>,
  ): Promise<Set<string>> {
    const window: TelemetryUsageWindow =
      TelemetryUsageBillingService.getStagingWindow();

    const toVisit: Set<string> = await this.readProjectsWithSomethingToReport({
      projectIds: page,
      window: window,
    });

    const left: Array<ObjectID> = page.filter(
      (projectId: ObjectID): boolean => {
        return !toVisit.has(projectId.toString().toLowerCase());
      },
    );

    if (left.length === 0) {
      return toVisit;
    }

    const withTelemetry: Set<string> =
      await TelemetryUsageBillingService.getProjectIdsWithTelemetry({
        projectIds: left,
        startDate: window.startDate,
        endDate: window.endDate,
      });

    for (const projectId of withTelemetry) {
      toVisit.add(projectId);
    }

    return toVisit;
  }

  // Of `projectIds`, those SOMETHING_TO_REPORT_STATEMENT finds.
  public static async readProjectsWithSomethingToReport(data: {
    projectIds: Array<ObjectID>;
    window: TelemetryUsageWindow;
    runner?: StatementRunner | undefined;
  }): Promise<Set<string>> {
    const projectIds: Array<string> = Array.from(
      new Set(
        data.projectIds.map((projectId: ObjectID): string => {
          return projectId.toString().toLowerCase();
        }),
      ),
    );

    if (projectIds.length === 0) {
      return new Set<string>();
    }

    const runner: StatementRunner = data.runner || this.getRunner();

    const rows: Array<{ projectId: unknown }> = (await runner.query(
      this.SOMETHING_TO_REPORT_STATEMENT,
      [
        projectIds,
        data.window.startDate,
        data.window.endDate,
        MonitorType.Manual,
        this.getPaidPlanIds(),
      ],
    )) as Array<{ projectId: unknown }>;

    const found: Set<string> = new Set<string>();

    for (const row of rows) {
      if (typeof row.projectId === "string" && row.projectId) {
        found.add(row.projectId.toLowerCase());
      }
    }

    return found;
  }

  /*
   * The price ids of every plan but Free, monthly and yearly: a project on
   * one may pay as it goes without a payment method on file
   * (PayAsYouGoBillingService reads its plan the same way).
   */
  public static getPaidPlanIds(): Array<string> {
    const planIds: Set<string> = new Set<string>();

    for (const plan of SubscriptionPlan.getSubscriptionPlans(getAllEnvVars())) {
      if (plan.getName() === PlanType.Free) {
        continue;
      }

      for (const planId of [plan.getMonthlyPlanId(), plan.getYearlyPlanId()]) {
        if (planId) {
          planIds.add(planId);
        }
      }
    }

    return Array.from(planIds);
  }

  private static getRunner(): StatementRunner {
    if (!PostgresAppInstance.isConnected()) {
      throw new DatabaseNotConnectedException();
    }

    const runner: StatementRunner | undefined =
      PostgresAppInstance.getDataSource()?.manager;

    if (!runner) {
      throw new DatabaseNotConnectedException();
    }

    return runner;
  }
}
