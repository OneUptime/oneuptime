import { MeteredPlanUtil } from "../Types/Billing/MeteredPlan/AllMeteredPlans";
import TelemetryMeteredPlan from "../Types/Billing/MeteredPlan/TelemetryMeteredPlan";
import DatabaseService from "./DatabaseService";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import OneUptimeDate from "../../Types/Date";
import Decimal from "../../Types/Decimal";
import BadDataException from "../../Types/Exception/BadDataException";
import ProductType from "../../Types/MeteredPlan/ProductType";
import ObjectID from "../../Types/ObjectID";
import Model, {
  DEFAULT_RETENTION_IN_DAYS,
} from "../../Models/DatabaseModels/TelemetryUsageBilling";
import TelemetryRetentionLimits from "../Utils/Telemetry/TelemetryRetentionLimits";
import {
  ProjectTelemetryRetentionLimitsAnswer,
  clampTelemetryRetentionDays,
} from "../../Types/Telemetry/TelemetryRetentionLimits";
import ServiceService from "./ServiceService";
import ProjectService from "./ProjectService";
import Project from "../../Models/DatabaseModels/Project";
import SpanService from "./SpanService";
import LogService from "./LogService";
import SecurityEventService from "./SecurityEventService";
import MetricService from "./MetricService";
import ExceptionInstanceService from "./ExceptionInstanceService";
import ProfileService from "./ProfileService";
import RumSessionService from "./RumSessionService";
import ProfileSampleService from "./ProfileSampleService";
import DiskSize from "../../Types/DiskSize";
import logger from "../Utils/Logger";
import JobDeadline from "../Utils/JobDeadline";
import ServiceModel from "../../Models/DatabaseModels/Service";
import HostService from "./HostService";
import DockerHostService from "./DockerHostService";
import PodmanHostService from "./PodmanHostService";
import KubernetesClusterService from "./KubernetesClusterService";
import ProxmoxClusterService from "./ProxmoxClusterService";
import OpenStackCloudService from "./OpenStackCloudService";
import VMwareVCenterService from "./VMwareVCenterService";
import XcpNgPoolService from "./XcpNgPoolService";
import CephClusterService from "./CephClusterService";
import StorageArrayService from "./StorageArrayService";
import DatabaseServerService from "./DatabaseServerService";
import IoTFleetService from "./IoTFleetService";
import Host from "../../Models/DatabaseModels/Host";
import DockerHost from "../../Models/DatabaseModels/DockerHost";
import PodmanHost from "../../Models/DatabaseModels/PodmanHost";
import KubernetesCluster from "../../Models/DatabaseModels/KubernetesCluster";
import ProxmoxCluster from "../../Models/DatabaseModels/ProxmoxCluster";
import OpenStackCloud from "../../Models/DatabaseModels/OpenStackCloud";
import VMwareVCenter from "../../Models/DatabaseModels/VMwareVCenter";
import XcpNgPool from "../../Models/DatabaseModels/XcpNgPool";
import IoTFleet from "../../Models/DatabaseModels/IoTFleet";
import CephCluster from "../../Models/DatabaseModels/CephCluster";
import StorageArray from "../../Models/DatabaseModels/StorageArray";
import DatabaseServer from "../../Models/DatabaseModels/DatabaseServer";
import RumApplicationService from "./RumApplicationService";
import RumApplication from "../../Models/DatabaseModels/RumApplication";
import { getApplicationSessionReplayRetentionInDays } from "../Utils/SessionReplay/SessionReplayRetention";
import ServiceType from "../../Types/Telemetry/ServiceType";
import SessionReplayBudgetMetricTypeUtil from "../../Utils/SessionReplay/SessionReplayBudgetMetricType";
import { PRODUCT_ANALYTICS_DERIVED_METRICS } from "../../Types/Rum/ProductAnalyticsEvents";
import { KUBERNETES_COST_METRICS } from "../../Types/Kubernetes/KubernetesCostMetrics";
import { VMWARE_SWAP_RATE_METRICS } from "../../Types/VMware/VMwareSwapRates";
import { SESSION_REPLAY_SIGNAL_SESSIONS_METRIC } from "../../Types/Rum/SessionReplaySignalMetric";
import TelemetryIngestionBudgetMetricTypeUtil from "../../Utils/Telemetry/TelemetryIngestionBudgetMetricType";
import TelemetryUsageMetricTypeUtil from "../../Utils/Telemetry/TelemetryUsageMetricType";
import {
  AverageSpanRowSizeInBytes,
  AverageLogRowSizeInBytes,
  AverageMetricRowSizeInBytes,
  AverageExceptionRowSizeInBytes,
  AverageProfileRowSizeInBytes,
  AverageSessionReplaySessionSizeInBytes,
  AverageProfileSampleRowSizeInBytes,
  AverageSecurityEventRowSizeInBytes,
  IsBillingEnabled,
} from "../EnvironmentConfig";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ProjectLimitLock from "../Utils/Database/ProjectLimitLock";
import { EntityManager } from "typeorm";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";
import GlobalConfigService from "./GlobalConfigService";
import GlobalConfig from "../../Models/DatabaseModels/GlobalConfig";
import {
  TELEMETRY_USAGE_DEFAULT_RETENTION_IN_DAYS,
  getTelemetryUsageRetentionInDays,
} from "../../Types/Telemetry/TelemetryUsage";
import PayAsYouGoBillingService, {
  MeteredReportAuthorization,
} from "./PayAsYouGoBillingService";
import { TelemetryUsageAttributeFilter } from "./AnalyticsDatabaseService";
import {
  EXCEPTION_SOURCE_ATTRIBUTE,
  ExceptionSource,
  getExceptionSourceBilledBy,
  isExceptionBillingProductType,
} from "../../Types/Telemetry/ExceptionSource";

/*
 * Primary entity types whose telemetry rows are never billed as ingested
 * volume. Monitor telemetry is billed via the Active Monitoring plan, and
 * Alert / Incident / SLO / Data Observability rows are OneUptime's own operational
 * data written into the project's metric tables: an SLO evaluation posts its
 * oneuptime.slo.* readings every few minutes, and Data Observability its
 * oneuptime.data.table.* readings for every table it watches. Billing those
 * as customer telemetry would charge a project for creating an SLO, or for
 * connecting a database.
 */
export const TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES: ReadonlyArray<ServiceType> =
  [
    ServiceType.Monitor,
    ServiceType.Alert,
    ServiceType.Incident,
    ServiceType.ServiceLevelObjective,
    ServiceType.DataStore,
    ServiceType.DataPipeline,
    ServiceType.DataProduct,
    ServiceType.DataReconciliation,
    ServiceType.DataBiConnection,
    // An Esper connection's readings of its devices' check-ins (#9835).
    ServiceType.DeviceManagementConnection,
  ];

export type IsTelemetryBillingExcludedEntityTypeFunction = (
  primaryEntityType: string | null | undefined,
) => boolean;

/*
 * Legacy rows with no primaryEntityType are real Services (see the staging
 * loop below), so a missing type is always billable.
 */
export const isTelemetryBillingExcludedEntityType: IsTelemetryBillingExcludedEntityTypeFunction =
  (primaryEntityType: string | null | undefined): boolean => {
    if (!primaryEntityType) {
      return false;
    }

    return TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES.includes(
      primaryEntityType as ServiceType,
    );
  };

/*
 * Metric names whose rows are never billed as ingested volume. The session
 * replay budget sweep posts its oneuptime.rum.session.replay.budget.*
 * readings every five minutes: OneUptime's own operational data about the
 * customer's replay budget, like the SLO rows above, and billing them would
 * charge a project for having recorded a replay.
 *
 * Left out by NAME, not by type: the rows keep primaryEntityType =
 * RealUserMonitor, keyed to the application, so monitors scoped to that
 * application see them - and the application's real web-vitals rows share
 * that id and type, so an entity-type exclusion would stop billing those
 * too. That is only safe because nothing but the budget sweep can write a
 * name under the session replay prefix (isReservedMetricName in
 * Common/Utils/SessionReplay/SessionReplayBudgetMetricType): OTLP ingest drops them,
 * and a metric or trace recording rule cannot be saved with one as its
 * output. So no customer telemetry can be stored under one of these names to
 * be kept for free.
 *
 * The telemetry ingestion budget sweep's oneuptime.telemetry.budget.* readings
 * are left out the same way and for the same reasons: they report on a
 * project's budget, so counting them as usage would spend the budget they
 * report on, and only the sweep can write them
 * (TelemetryIngestionBudgetMetricTypeUtil.isReservedMetricName).
 *
 * The product analytics event counts (oneuptime.rum.product.*, issue #6444)
 * are left out too: they are counted from events the project already sent,
 * and only the event pipeline can write them
 * (isProductAnalyticsDerivedMetricName). The application's own metric()
 * points are ordinary metrics and are billed like any other.
 *
 * So are the Kubernetes cost metrics (oneuptime.kubernetes.cost.*, issue
 * #9548): the cost ingest works them out from the allocation rows a cluster
 * already sent, and only it can write them (isKubernetesCostMetricName).
 * The cost engine's own metrics the agent's collector scrapes
 * (node_total_hourly_cost and the rest) are ordinary metrics.
 *
 * And the VMware swap rates (oneuptime.vmware.*, issue #11468): the VMware
 * ingest writes them from the reports a vCenter already sent - vSphere's
 * own counters where a probe read them, else worked out from the swapped
 * amount - and only it can write them (isVMwareSwapRateMetricName). The
 * probe's vcenter.vm.memory.swap_out.rate and the rest are what it sent, and
 * are billed like any other metric.
 *
 * And the count of sessions that hit each of an application's own signals
 * (oneuptime.rum.session.replay.signal.sessions, issue #6518): the replay
 * ingest counts it from recordings the project already sent, under the
 * session replay prefix only it can write.
 *
 * And the telemetry usage readings (oneuptime.telemetry.usage.*, issue
 * #6355): they report on the usage the project already sent, keyed to each
 * service or resource, and only the usage sweep can write them
 * (TelemetryUsageMetricTypeUtil.isReservedMetricName).
 */
export const TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES: ReadonlyArray<string> = [
  ...SessionReplayBudgetMetricTypeUtil.getAll(),
  ...TelemetryIngestionBudgetMetricTypeUtil.getAll(),
  ...TelemetryUsageMetricTypeUtil.getAll(),
  ...PRODUCT_ANALYTICS_DERIVED_METRICS,
  ...KUBERNETES_COST_METRICS,
  ...VMWARE_SWAP_RATE_METRICS,
  SESSION_REPLAY_SIGNAL_SESSIONS_METRIC,
];

/*
 * How many complete UTC days back each billing run looks for usage it never
 * staged. Staging used to target only "yesterday", so a day the run did not
 * reach - a deploy or crash mid-run, a run still going past midnight UTC, a
 * usage scan over its time cap - was never billed. Each run now stages every
 * day in this window that has telemetry and no staged usage yet.
 */
export const TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS: number = 7;

// A span of time usage is read over, both ends included.
export interface TelemetryUsageWindow {
  startDate: Date;
  endDate: Date;
}

// A page of projects, and the window their telemetry is read over.
export interface ProjectsInWindow extends TelemetryUsageWindow {
  projectIds: Array<ObjectID>;
}

/*
 * How long a usage row billing has yet to charge - one that costs something
 * and has not been reported to the payment provider - is kept, whatever the
 * usage retention says: the 120 days every row was kept for before the
 * retention could be set (deleteUsageOlderThanRetention).
 */
export const TELEMETRY_USAGE_UNREPORTED_BILLING_RETENTION_IN_DAYS: number =
  TELEMETRY_USAGE_DEFAULT_RETENTION_IN_DAYS;

/*
 * What one resource sent of one product in a window, as metering counts it:
 * the estimated bytes, and what kind of resource the id names.
 */
export interface TelemetryResourceUsage {
  primaryEntityType: ServiceType;
  /*
   * Everything the product bills: for Traces, the spans and the exceptions
   * found in them; for Logs, the log records and the exceptions found in
   * them (ExceptionSource).
   */
  bytes: number;
  /*
   * For Traces and Logs only: how many of those bytes were exception rows,
   * so the usage pages can show exceptions apart (issues #6356, #6590).
   * Already inside `bytes` - never to be added to it.
   */
  exceptionBytes?: number | undefined;
}

/*
 * The exception rows a product bills, as its usage scan reads them: Logs
 * the ones found in logs, Traces every other one - the ones found in spans,
 * and any row written without a source, as every row was before exceptions
 * were found in logs (ExceptionSource). So each row is billed by exactly one
 * of them. Undefined for a product that bills no exceptions.
 */
export const getBilledExceptionsFilter: (
  productType: ProductType,
) => TelemetryUsageAttributeFilter | undefined = (
  productType: ProductType,
): TelemetryUsageAttributeFilter | undefined => {
  if (!isExceptionBillingProductType(productType)) {
    return undefined;
  }

  return {
    key: EXCEPTION_SOURCE_ATTRIBUTE,
    value: ExceptionSource.Log,
    isEqual: getExceptionSourceBilledBy(productType) === ExceptionSource.Log,
  };
};

/*
 * The lock a project's staging of one product is written under
 * (ProjectLimitLock: one transaction, one advisory lock a name and
 * project). Two stagers of the same day - the daily usage report and a plan
 * change, which reports every plan at once - each read the day's rows
 * before either wrote, so both wrote every resource's row, and the day was
 * billed twice. Under the lock, the second reads the rows the first wrote,
 * and writes none.
 */
export const getTelemetryUsageStagingLockName: (
  productType: ProductType,
) => string = (productType: ProductType): string => {
  return `telemetry-usage-staging-${productType}`;
};

/*
 * The resources a day of one product already has usage rows for, read under
 * the staging lock: the rows the day's earlier staging wrote, reported to
 * the payment provider or not.
 */
export const STAGED_RESOURCES_OF_DAY_STATEMENT: string =
  'SELECT DISTINCT "primaryEntityId" FROM "TelemetryUsageBilling" WHERE "projectId" = $1 AND "productType" = $2 AND "day" = $3 AND "deletedAt" IS NULL';

// A row a usage report claimed (claimUnreportedUsageBilling), and its cost.
export interface ClaimedUsageBilling {
  id: ObjectID;
  totalCostInUSD: number;
}

/*
 * Claims a report's rows: the ones of $3, in project $4, that cost
 * something and nobody has reported. The check and the write are one
 * statement, so two reports never claim the same row. The UPDATE sits in a
 * CTE so the statement reads as the rows it wrote (as
 * DatabaseService.compareAndSetColumnsByIdWithoutHooks does): a bare
 * UPDATE ... RETURNING comes back through TypeORM with the count beside
 * the rows.
 */
export const CLAIM_UNREPORTED_USAGE_STATEMENT: string =
  'WITH "claimed" AS (UPDATE "TelemetryUsageBilling" SET "isReportedToBillingProvider" = true, "reportedToBillingProviderAt" = $1, "billingReportId" = $2, "updatedAt" = $1 WHERE "_id" = ANY($3::uuid[]) AND "projectId" = $4 AND "isReportedToBillingProvider" = false AND "totalCostInUSD" > 0 AND "deletedAt" IS NULL RETURNING "_id", "totalCostInUSD") SELECT "_id"::text AS "_id", "totalCostInUSD"::text AS "totalCostInUSD" FROM "claimed"';

// Gives back the rows of $3, in project $4, that report $2 claimed.
export const RELEASE_CLAIMED_USAGE_STATEMENT: string =
  'WITH "released" AS (UPDATE "TelemetryUsageBilling" SET "isReportedToBillingProvider" = false, "reportedToBillingProviderAt" = NULL, "billingReportId" = NULL, "updatedAt" = $1 WHERE "_id" = ANY($3::uuid[]) AND "projectId" = $4 AND "billingReportId" = $2 AND "isReportedToBillingProvider" = true RETURNING "_id") SELECT "_id"::text AS "_id" FROM "released"';

// One resource's usage of one product on one day, as a usage row records it.
export interface TelemetryUsageRowData {
  projectId: ObjectID;
  productType: ProductType;
  primaryEntityId: ObjectID;
  primaryEntityType?: ServiceType | undefined;
  /*
   * Everything the row is billed for. For Traces, the spans and the
   * exceptions found in them together, and for Logs the log records and
   * the exceptions found in them: the cost is worked out from this alone.
   */
  dataIngestedInGB: number;
  /*
   * For Traces and Logs only: how much of dataIngestedInGB was exceptions,
   * kept on the row for the usage pages to show apart (issues #6356,
   * #6590). It is a part of dataIngestedInGB, never added to it, and
   * nothing is charged for it - the cost above already covers it. Ignored
   * for any other product.
   */
  exceptionDataIngestedInGB?: number | undefined;
  retentionInDays: number;
  usageDate?: Date;
  /*
   * False for usage metered where billing is off: the row is staged at no
   * cost (meterTelemetryUsageForProject). Left out, or true, the cost is
   * the product's metered price, as billing stages it.
   */
  isBillable?: boolean | undefined;
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
    /*
     * No fixed retention here: the rows are kept for the instance's telemetry
     * usage retention (GlobalConfig.telemetryUsageRetentionInDays, 120 days
     * unless changed), with billing on or off, by
     * deleteUsageOlderThanRetention - the TelemetryUsage:DeleteOldTelemetryUsage
     * worker job. The 120 days used to be scheduled here, and only where
     * billing was on.
     */
  }

  @CaptureSpan()
  public async getUnreportedUsageBilling(data: {
    projectId: ObjectID;
    productType: ProductType;
  }): Promise<Model[]> {
    return await this.findBy({
      query: {
        projectId: data.projectId,
        productType: data.productType,
        isReportedToBillingProvider: false,
        totalCostInUSD: QueryHelper.greaterThan(0),
      },
      skip: 0,
      limit: LIMIT_MAX, /// because a project can have MANY telemetry services.
      select: {
        _id: true,
        totalCostInUSD: true,
      },
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * Claims a usage report's rows: of `ids`, the project's rows that cost
   * something and are not reported yet are marked reported, for
   * `billingReportId`, and answered with what each costs. One statement,
   * however many rows: a report that lost a row to another one meanwhile
   * is told so by the answer, and never charges it.
   *
   * A report claims its rows BEFORE it writes the usage record to the
   * payment provider (TelemetryMeteredPlan). It used to write first and
   * then mark the rows one by one - a read, a permission check and an
   * UPDATE each - so a crash, a deploy or a lost connection part way
   * through left rows unmarked after the provider had counted them, and
   * the next run charged them again (#12373).
   */
  @CaptureSpan()
  public async claimUnreportedUsageBilling(data: {
    projectId: ObjectID;
    ids: Array<ObjectID>;
    billingReportId: ObjectID;
    /*
     * The transaction to claim in, when the caller holds one. A
     * marketplace report claims its rows in the transaction that writes
     * the report, so the two commit together or not at all
     * (MarketplaceUsageReporter, #12575).
     */
    manager?: EntityManager | undefined;
  }): Promise<Array<ClaimedUsageBilling>> {
    if (data.ids.length === 0) {
      return [];
    }

    const claimedAt: Date = OneUptimeDate.getCurrentDate();

    const manager: EntityManager = data.manager || this.getRepository().manager;

    const rows: unknown = await manager.query(
      CLAIM_UNREPORTED_USAGE_STATEMENT,
      [
        claimedAt,
        data.billingReportId.toString(),
        data.ids.map((id: ObjectID): string => {
          return id.toString();
        }),
        data.projectId.toString(),
      ],
    );

    return (Array.isArray(rows) ? rows : []).map(
      (row: {
        _id?: unknown;
        totalCostInUSD?: unknown;
      }): ClaimedUsageBilling => {
        const totalCostInUSD: number = Number(row?.totalCostInUSD);

        return {
          id: new ObjectID(String(row?._id)),
          totalCostInUSD: Number.isFinite(totalCostInUSD) ? totalCostInUSD : 0,
        };
      },
    );
  }

  /*
   * Gives a report's claimed rows back, unreported, when the payment
   * provider refused its usage record: nothing was charged, and the next
   * report charges them. Answers how many it gave back. Never called when
   * the provider may have counted the record (an outcome not known): those
   * rows stay claimed, and are never charged twice.
   */
  @CaptureSpan()
  public async releaseClaimedUsageBilling(data: {
    projectId: ObjectID;
    ids: Array<ObjectID>;
    billingReportId: ObjectID;
  }): Promise<number> {
    if (data.ids.length === 0) {
      return 0;
    }

    const rows: unknown = await this.getRepository().manager.query(
      RELEASE_CLAIMED_USAGE_STATEMENT,
      [
        OneUptimeDate.getCurrentDate(),
        data.billingReportId.toString(),
        data.ids.map((id: ObjectID): string => {
          return id.toString();
        }),
        data.projectId.toString(),
      ],
    );

    return Array.isArray(rows) ? rows.length : 0;
  }

  /*
   * Zero the cost of a project's usage that was never reported: of one
   * product, or of every product when none is named - what the daily report
   * does in one statement for a project that may not incur usage charges,
   * instead of one a product (#12351). Usage before `before` only, when it
   * is given.
   */
  public async waiveUnreportedUsageBilling(data: {
    projectId: ObjectID;
    productType?: ProductType | undefined;
    before?: Date | undefined;
  }): Promise<void> {
    let updated: number;
    do {
      updated = await this.updateBy({
        query: {
          projectId: data.projectId,
          ...(data.productType ? { productType: data.productType } : {}),
          isReportedToBillingProvider: false,
          totalCostInUSD: QueryHelper.greaterThan(0),
          ...(data.before
            ? { createdAt: QueryHelper.lessThan(data.before) }
            : {}),
        },
        data: { totalCostInUSD: new Decimal(0) },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true, ignoreHooks: true },
      });
    } while (updated === LIMIT_MAX);
  }

  /*
   * Stage every complete UTC day of the last
   * TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS that has telemetry for this
   * product and no staged usage yet, oldest first - for billing, where
   * billing is on.
   *
   * A day counts as staged once it has any usage row; staging a day again
   * would only skip the resources already staged for it. Only days that hold
   * telemetry the product bills are scanned (getDaysWithTelemetry asks each
   * unstaged day for its first such row), so a project with nothing to bill
   * costs one cheap query per table rather than a usage scan per day, and a
   * project that sends a lot costs no more to ask about than one that sends
   * a little.
   *
   * A day that fails stays unstaged for the next run to retry, and the other
   * days still stage. The first failure is thrown once the loop is done, so
   * the caller can bill what did stage and then report it.
   */
  @CaptureSpan()
  public async stageUnstagedTelemetryUsageForProject(data: {
    projectId: ObjectID;
    productType: ProductType;
    /*
     * The report's live check of the project's payment setup and the
     * billing cutoff read with it (MeteredReportAuthorization). While it
     * answers for the project, days before the cutoff are dropped here, and
     * each day is staged on it instead of reading both again: the cutoff
     * used to be read from the payment provider once more for every day
     * staged (#12351). stageTelemetryUsageForProject enforces both either
     * way.
     */
    authorization?: MeteredReportAuthorization | undefined;
  }): Promise<void> {
    if (!IsBillingEnabled) {
      return;
    }

    const authorization: MeteredReportAuthorization | undefined =
      PayAsYouGoBillingService.isMeteredReportAuthorizationFor(
        data.authorization,
        data.projectId,
      )
        ? data.authorization
        : undefined;

    await this.stageUnstagedDays({
      projectId: data.projectId,
      productType: data.productType,
      earliestDay: authorization?.telemetryBillingStartsAt,
      stageDay: async (usageDay: Date): Promise<void> => {
        await this.stageTelemetryUsageForProject({
          projectId: data.projectId,
          productType: data.productType,
          usageDate: usageDay,
          authorization: authorization,
        });
      },
    });
  }

  /*
   * Metering where billing is off: the same catch-up as
   * stageUnstagedTelemetryUsageForProject - every complete UTC day of the
   * last week that has telemetry and no usage yet, oldest first, one failing
   * day stopping none of the others - with every day staged at no cost
   * (meterTelemetryUsageForProject). Run for each project by the
   * TelemetryUsage:MeterTelemetryUsage worker job, so a server without
   * billing - Community Edition included - shows what each project and
   * service sends.
   *
   * Nothing at all where billing is on: billing stages usage itself
   * (stageUnstagedTelemetryUsageForProject), for the projects that pay for
   * it, and a free project's days are left to it - counted here, a day with
   * a row would never be billed once the project starts paying.
   */
  @CaptureSpan()
  public async meterUnstagedTelemetryUsageForProject(data: {
    projectId: ObjectID;
    productType: ProductType;
  }): Promise<void> {
    if (IsBillingEnabled) {
      return;
    }

    await this.stageUnstagedDays({
      projectId: data.projectId,
      productType: data.productType,
      earliestDay: undefined,
      stageDay: async (usageDay: Date): Promise<void> => {
        await this.meterTelemetryUsageForProject({
          projectId: data.projectId,
          productType: data.productType,
          usageDate: usageDay,
        });
      },
    });
  }

  /*
   * The catch-up both staging paths share: the days of the window from
   * `earliestDay` on that have telemetry and no usage row, each handed to
   * `stageDay`, oldest first.
   */
  private async stageUnstagedDays(data: {
    projectId: ObjectID;
    productType: ProductType;
    earliestDay: Date | undefined;
    stageDay: (usageDay: Date) => Promise<void>;
  }): Promise<void> {
    const usageDays: Array<Date> = this.getStagingWindowDays().filter(
      (usageDay: Date): boolean => {
        return (
          !data.earliestDay || usageDay.getTime() >= data.earliestDay.getTime()
        );
      },
    );

    if (usageDays.length === 0) {
      return;
    }

    const stagedRows: Array<Model> = await this.findBy({
      query: {
        projectId: data.projectId,
        productType: data.productType,
        day: QueryHelper.any(
          usageDays.map((usageDay: Date): string => {
            return this.getUsageDayString(usageDay);
          }),
        ),
      },
      select: {
        day: true,
      },
      skip: 0,
      limit: LIMIT_MAX,
      props: {
        isRoot: true,
      },
    });

    const stagedDays: Set<string> = new Set(
      stagedRows
        .map((row: Model) => {
          return row.day;
        })
        .filter((day: string | undefined): day is string => {
          return Boolean(day);
        }),
    );

    const unstagedDays: Array<Date> = usageDays.filter(
      (usageDay: Date): boolean => {
        return !stagedDays.has(this.getUsageDayString(usageDay));
      },
    );

    if (unstagedDays.length === 0) {
      return;
    }

    // Only the unstaged days: never the staged ones between them.
    const daysWithTelemetry: Set<string> = await this.getDaysWithTelemetry({
      projectId: data.projectId,
      productType: data.productType,
      days: unstagedDays,
    });

    let firstFailure: unknown = null;

    for (const usageDay of unstagedDays) {
      if (!daysWithTelemetry.has(this.getUtcDateKey(usageDay))) {
        continue;
      }

      try {
        await data.stageDay(usageDay);
      } catch (error) {
        logger.error(
          `Failed to stage ${data.productType} usage of ${this.getUsageDayString(usageDay)} for project ${data.projectId.toString()}; the next run retries it.`,
        );
        logger.error(error as Error);
        firstFailure = firstFailure || error;
      }
    }

    if (firstFailure) {
      throw firstFailure;
    }
  }

  /*
   * The complete UTC days of the catch-up window as their UTC midnights,
   * oldest first, ending yesterday. Today is still being written, so it is
   * never staged.
   */
  private getStagingWindowDays(): Array<Date> {
    const now: Date = OneUptimeDate.getCurrentDate();
    const usageDays: Array<Date> = [];

    for (
      let daysBack: number = TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS;
      daysBack >= 1;
      daysBack--
    ) {
      usageDays.push(
        new Date(
          Date.UTC(
            now.getUTCFullYear(),
            now.getUTCMonth(),
            now.getUTCDate() - daysBack,
          ),
        ),
      );
    }

    return usageDays;
  }

  /*
   * The staging window as one span of time: from the UTC midnight of its
   * first day to the last moment of yesterday, UTC. The daily usage report
   * asks which projects have telemetry in it (ee MeteredReportVisits).
   */
  public getStagingWindow(): TelemetryUsageWindow {
    const usageDays: Array<Date> = this.getStagingWindowDays();

    return {
      startDate: OneUptimeDate.getStartOfDay(usageDays[0]!, "UTC"),
      endDate: OneUptimeDate.getEndOfDay(
        usageDays[usageDays.length - 1]!,
        "UTC",
      ),
    };
  }

  /*
   * Of `projectIds`, the ones with rows a telemetry product bills in a
   * window, as their ids in lower case: the projects the daily usage report
   * may have telemetry to stage for (ee MeteredReportVisits, #12340). One
   * read of each table staging reads, each for the projects not found yet,
   * until every one is found.
   *
   * Exception rows are read whole, without the attribute filter that tells
   * the ones logs bill from the ones traces bill: a project with either is
   * found. Rows never billed - metric names
   * (TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES) and resource types
   * (TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES) - are left out, as staging
   * leaves them out: a project whose only rows are its monitors' readings
   * has no telemetry to stage. A read that fails throws: it is never taken
   * for no telemetry.
   */
  @CaptureSpan()
  public async getProjectIdsWithTelemetry(
    data: ProjectsInWindow,
  ): Promise<Set<string>> {
    const found: Set<string> = new Set<string>();
    let left: Array<ObjectID> = data.projectIds;

    for (const readTable of this.getBilledTelemetryTableReads()) {
      if (left.length === 0) {
        break;
      }

      const withRows: Set<string> = await readTable({
        projectIds: left,
        startDate: data.startDate,
        endDate: data.endDate,
      });

      for (const projectId of withRows) {
        found.add(projectId.toLowerCase());
      }

      left = left.filter((projectId: ObjectID): boolean => {
        return !found.has(projectId.toString().toLowerCase());
      });
    }

    return found;
  }

  /*
   * Each table staging reads (getDaysWithTelemetry), asked which of a page
   * of projects have rows in a window: logs first, where most projects with
   * telemetry have it.
   */
  private getBilledTelemetryTableReads(): Array<
    (window: ProjectsInWindow) => Promise<Set<string>>
  > {
    const excludeEntityTypes: Array<string> = [
      ...TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES,
    ];

    return [
      (window: ProjectsInWindow): Promise<Set<string>> => {
        return LogService.getProjectIdsWithRows({
          ...window,
          timestampColumnName: "time",
          excludeEntityTypes: excludeEntityTypes,
        });
      },
      (window: ProjectsInWindow): Promise<Set<string>> => {
        return SpanService.getProjectIdsWithRows({
          ...window,
          timestampColumnName: "startTime",
          excludeEntityTypes: excludeEntityTypes,
        });
      },
      (window: ProjectsInWindow): Promise<Set<string>> => {
        return MetricService.getProjectIdsWithRows({
          ...window,
          timestampColumnName: "time",
          excludeNames: [...TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES],
          excludeEntityTypes: excludeEntityTypes,
        });
      },
      (window: ProjectsInWindow): Promise<Set<string>> => {
        return ExceptionInstanceService.getProjectIdsWithRows({
          ...window,
          timestampColumnName: "time",
          excludeEntityTypes: excludeEntityTypes,
        });
      },
      (window: ProjectsInWindow): Promise<Set<string>> => {
        return SecurityEventService.getProjectIdsWithRows({
          ...window,
          timestampColumnName: "time",
          excludeEntityTypes: excludeEntityTypes,
        });
      },
      (window: ProjectsInWindow): Promise<Set<string>> => {
        return RumSessionService.getProjectIdsWithRows({
          ...window,
          timestampColumnName: "startTime",
          excludeEntityTypes: excludeEntityTypes,
        });
      },
      (window: ProjectsInWindow): Promise<Set<string>> => {
        return ProfileService.getProjectIdsWithRows({
          ...window,
          timestampColumnName: "startTime",
          excludeEntityTypes: excludeEntityTypes,
        });
      },
      (window: ProjectsInWindow): Promise<Set<string>> => {
        return ProfileSampleService.getProjectIdsWithRows({
          ...window,
          timestampColumnName: "time",
          excludeEntityTypes: excludeEntityTypes,
        });
      },
    ];
  }

  // A UTC day as getDaysWithRows names it: YYYY-MM-DD.
  private getUtcDateKey(usageDay: Date): string {
    return usageDay.toISOString().slice(0, 10);
  }

  /*
   * Which of `days` (as UTC days, YYYY-MM-DD) a project has rows on that
   * this product bills, read from the same tables
   * stageTelemetryUsageForProject scans, with the same rows left out: the
   * metric names and the resource types never billed. Each day is asked on
   * its own, and answered by the first such row of it (getDaysWithRows), so
   * the answer costs the same however much a project sends.
   *
   * A day whose rows are all ones billing leaves out - the readings of a
   * project's monitors, incidents and SLOs, which every project with a
   * monitor writes - has nothing to stage. It is not scanned: it used to
   * be, every run while it was in the window, and the scan staged nothing,
   * so the day was never staged and was scanned again the next run.
   */
  private async getDaysWithTelemetry(data: {
    projectId: ObjectID;
    productType: ProductType;
    days: Array<Date>;
  }): Promise<Set<string>> {
    const ask: {
      projectId: ObjectID;
      days: Array<Date>;
      excludeEntityTypes: Array<string>;
    } = {
      projectId: data.projectId,
      days: data.days,
      excludeEntityTypes: [...TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES],
    };

    let dayLists: Array<Array<string>> = [];

    if (data.productType === ProductType.Traces) {
      dayLists = [
        await SpanService.getDaysWithRows({
          ...ask,
          timestampColumnName: "startTime",
        }),
        await ExceptionInstanceService.getDaysWithRows({
          ...ask,
          timestampColumnName: "time",
          attributeFilter: getBilledExceptionsFilter(ProductType.Traces),
        }),
      ];
    } else if (data.productType === ProductType.Logs) {
      dayLists = [
        await LogService.getDaysWithRows({
          ...ask,
          timestampColumnName: "time",
        }),
        await ExceptionInstanceService.getDaysWithRows({
          ...ask,
          timestampColumnName: "time",
          attributeFilter: getBilledExceptionsFilter(ProductType.Logs),
        }),
      ];
    } else if (data.productType === ProductType.Metrics) {
      dayLists = [
        await MetricService.getDaysWithRows({
          ...ask,
          timestampColumnName: "time",
          excludeNames: [...TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES],
        }),
      ];
    } else if (data.productType === ProductType.SecurityEvents) {
      dayLists = [
        await SecurityEventService.getDaysWithRows({
          ...ask,
          timestampColumnName: "time",
        }),
      ];
    } else if (data.productType === ProductType.SessionReplay) {
      dayLists = [
        await RumSessionService.getDaysWithRows({
          ...ask,
          timestampColumnName: "startTime",
        }),
      ];
    } else if (data.productType === ProductType.Profiles) {
      dayLists = [
        await ProfileService.getDaysWithRows({
          ...ask,
          timestampColumnName: "startTime",
        }),
        await ProfileSampleService.getDaysWithRows({
          ...ask,
          timestampColumnName: "time",
        }),
      ];
    }

    return new Set(dayLists.flat());
  }

  /*
   * Stage one day of a product's usage for billing, where billing is on:
   * only for a project that may pay as it goes (anything else is waived),
   * and never for a day before its billing cutoff.
   */
  @CaptureSpan()
  public async stageTelemetryUsageForProject(data: {
    projectId: ObjectID;
    productType: ProductType;
    usageDate?: Date;
    authorization?: MeteredReportAuthorization | undefined;
  }): Promise<void> {
    if (!IsBillingEnabled) {
      return;
    }

    /*
     * A report that has just authorized this project live, and read its
     * billing cutoff with it, passes both down instead of having them read
     * again. Anything else - a direct call, an authorization made for
     * another project, one that has aged out - checks live and reads the
     * cutoff, exactly as every staging call did before.
     */
    const authorization: MeteredReportAuthorization | undefined =
      PayAsYouGoBillingService.isMeteredReportAuthorizationFor(
        data.authorization,
        data.projectId,
      )
        ? data.authorization
        : undefined;

    const isAuthorized: boolean = authorization
      ? Boolean(authorization.liveAuthorization)
      : await PayAsYouGoBillingService.canUsePayAsYouGo(data.projectId, {
          useCache: false,
        });

    if (!isAuthorized) {
      await this.waiveUnreportedUsageBilling({
        projectId: data.projectId,
        productType: data.productType,
      });
      return;
    }

    const usageDate: Date = data.usageDate
      ? OneUptimeDate.fromString(data.usageDate)
      : OneUptimeDate.addRemoveDurationInDays(
          OneUptimeDate.getCurrentDate(),
          -1,
        );

    const billingStartsAt: Date | undefined = authorization
      ? authorization.telemetryBillingStartsAt
      : await PayAsYouGoBillingService.getTelemetryBillingStartDate(
          data.projectId,
        );
    if (
      billingStartsAt &&
      OneUptimeDate.getStartOfDay(usageDate, "UTC").getTime() <
        billingStartsAt.getTime()
    ) {
      return;
    }

    await this.stageUsageOfDay({
      projectId: data.projectId,
      productType: data.productType,
      usageDate: usageDate,
      isBillable: true,
    });
  }

  /*
   * Meter one day of a product's usage where billing is off: the same scan,
   * the same rows and the same retention as billing stages, at no cost.
   *
   * Nothing here asks a payment provider - there is none - and nothing here
   * can ever be charged. Each row is staged with a total cost of 0, and every
   * path that charges for usage takes only rows that cost something
   * (getUnreportedUsageBilling, the marketplace usage reports). A day with a
   * row counts as staged, so if billing is turned on later it never stages
   * that day again: what was metered without billing is never charged
   * retroactively.
   */
  @CaptureSpan()
  public async meterTelemetryUsageForProject(data: {
    projectId: ObjectID;
    productType: ProductType;
    usageDate: Date;
  }): Promise<void> {
    if (IsBillingEnabled) {
      return;
    }

    await this.stageUsageOfDay({
      projectId: data.projectId,
      productType: data.productType,
      usageDate: OneUptimeDate.fromString(data.usageDate),
      isBillable: false,
    });
  }

  /*
   * How many bytes of a product each resource of a project sent in a window:
   * the usage both billing and metering stage, for one UTC day at a time.
   *
   * Enumerated from ClickHouse by (primaryEntityId, primaryEntityType) in a
   * single aggregation scan per analytics table. Unlike the old
   * per-Service-row loop, this surfaces EVERY resource that emitted
   * telemetry — real Services AND Hosts / Docker hosts / Kubernetes
   * clusters / unattributed (primaryEntityId = projectId) — so infrastructure
   * telemetry is no longer ingested for free. `byteSize(*)` gives the
   * estimated ingested bytes per group; the configured average row size
   * is only a fallback if the engine returns 0. Each scan keeps the
   * analytics service's time cap, and fails rather than counting part of a
   * day.
   *
   * OneUptime's own operational rows - monitor, alert, incident, SLO and
   * Data Observability telemetry, the session replay budget series - are
   * left out (TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES and _METRIC_NAMES), as
   * they are left out of billing. A resource with a legacy row of no type is
   * a real Service (OpenTelemetry).
   *
   * Traces are billed for their spans and the exceptions found in them
   * together, and Logs for their log records and the exceptions found in
   * them (ExceptionSource, issue #6590), so a resource's traces or logs bytes
   * are both tables' - and, apart, how many of them the exception rows were
   * (exceptionBytes), for the usage pages to show exceptions on their own.
   * That part is inside the bytes, not added to them.
   */
  @CaptureSpan()
  public async getTelemetryUsageByResource(data: {
    projectId: ObjectID;
    productType: ProductType;
    startDate: Date;
    endDate: Date;
  }): Promise<Map<string, TelemetryResourceUsage>> {
    const usageByResource: Map<string, TelemetryResourceUsage> = new Map();

    const averageRowSizeInBytes: number = this.getAverageRowSizeForProduct(
      data.productType,
    );
    const averageExceptionRowSizeInBytes: number =
      this.getAverageExceptionRowSize();

    const averageProfileSampleRowSizeInBytes: number =
      this.getAverageProfileSampleRowSize();

    /*
     * Session replay is exempt from the average-row-size precondition. The
     * other pillars fall back to an average when byteSize(*) returns 0, but
     * replay sums an exact payloadBytes recorded at ingest, so a zero average
     * is not a reason to skip the day.
     */
    if (
      !isExceptionBillingProductType(data.productType) &&
      data.productType !== ProductType.Profiles &&
      data.productType !== ProductType.SessionReplay &&
      averageRowSizeInBytes <= 0
    ) {
      return usageByResource;
    }

    if (
      isExceptionBillingProductType(data.productType) &&
      averageRowSizeInBytes <= 0 &&
      averageExceptionRowSizeInBytes <= 0
    ) {
      return usageByResource;
    }

    if (
      data.productType === ProductType.Profiles &&
      averageRowSizeInBytes <= 0 &&
      averageProfileSampleRowSizeInBytes <= 0
    ) {
      return usageByResource;
    }

    type ServiceUsage = {
      primaryEntityType: string | null;
      bytes: number;
      // Of `bytes`, those of exception rows (Traces only).
      exceptionBytes: number;
    };
    const usageByServiceId: Map<string, ServiceUsage> = new Map();

    const addUsage: (
      rows: Array<{
        primaryEntityId: string;
        primaryEntityType: string | null;
        rowCount: number;
        estimatedBytes: number;
      }>,
      fallbackRowSizeInBytes: number,
      options?: { isExceptions: boolean },
    ) => void = (
      rows: Array<{
        primaryEntityId: string;
        primaryEntityType: string | null;
        rowCount: number;
        estimatedBytes: number;
      }>,
      fallbackRowSizeInBytes: number,
      options?: { isExceptions: boolean },
    ): void => {
      for (const row of rows) {
        const bytes: number =
          row.estimatedBytes > 0
            ? row.estimatedBytes
            : row.rowCount * fallbackRowSizeInBytes;
        /*
         * The same bytes go into the total and, for exception rows, into
         * the exceptions' part of it: the part is a share of the total,
         * never more on top of it.
         */
        const exceptionBytes: number = options?.isExceptions ? bytes : 0;
        const existing: ServiceUsage | undefined = usageByServiceId.get(
          row.primaryEntityId,
        );
        if (existing) {
          existing.bytes += bytes;
          existing.exceptionBytes += exceptionBytes;
          if (!existing.primaryEntityType && row.primaryEntityType) {
            existing.primaryEntityType = row.primaryEntityType;
          }
        } else {
          usageByServiceId.set(row.primaryEntityId, {
            primaryEntityType: row.primaryEntityType,
            bytes,
            exceptionBytes,
          });
        }
      }
    };

    const window: { projectId: ObjectID; startDate: Date; endDate: Date } = {
      projectId: data.projectId,
      startDate: data.startDate,
      endDate: data.endDate,
    };

    try {
      if (data.productType === ProductType.Traces) {
        addUsage(
          await SpanService.groupTelemetryUsageByService({
            ...window,
            timestampColumnName: "startTime",
          }),
          averageRowSizeInBytes,
        );
        // The exceptions found in spans (ExceptionSource).
        addUsage(
          await ExceptionInstanceService.groupTelemetryUsageByService({
            ...window,
            timestampColumnName: "time",
            attributeFilter: getBilledExceptionsFilter(ProductType.Traces),
          }),
          averageExceptionRowSizeInBytes,
          { isExceptions: true },
        );
      } else if (data.productType === ProductType.Logs) {
        addUsage(
          await LogService.groupTelemetryUsageByService({
            ...window,
            timestampColumnName: "time",
          }),
          averageRowSizeInBytes,
        );
        /*
         * And the exceptions found in those logs (issue #6590): billed with
         * the logs they were found in, as a span's are with its traces.
         */
        addUsage(
          await ExceptionInstanceService.groupTelemetryUsageByService({
            ...window,
            timestampColumnName: "time",
            attributeFilter: getBilledExceptionsFilter(ProductType.Logs),
          }),
          averageExceptionRowSizeInBytes,
          { isExceptions: true },
        );
      } else if (data.productType === ProductType.Metrics) {
        /*
         * The session replay budget rows share their RUM application's
         * (primaryEntityId, primaryEntityType) with its web vitals, so they
         * can only be told apart - and left out - inside the scan.
         */
        addUsage(
          await MetricService.groupTelemetryUsageByService({
            ...window,
            timestampColumnName: "time",
            excludeNames: [...TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES],
          }),
          averageRowSizeInBytes,
        );
      } else if (data.productType === ProductType.SecurityEvents) {
        addUsage(
          await SecurityEventService.groupTelemetryUsageByService({
            ...window,
            timestampColumnName: "time",
          }),
          averageRowSizeInBytes,
        );
      } else if (data.productType === ProductType.SessionReplay) {
        /*
         * One table only, and a bespoke aggregation - see
         * RumSessionService.groupSessionReplayUsageByEntity for why metering
         * must not touch the chunk table or use byteSize(*).
         */
        addUsage(
          await RumSessionService.groupSessionReplayUsageByEntity(window),
          averageRowSizeInBytes,
        );
      } else if (data.productType === ProductType.Profiles) {
        addUsage(
          await ProfileService.groupTelemetryUsageByService({
            ...window,
            timestampColumnName: "startTime",
          }),
          averageRowSizeInBytes,
        );
        addUsage(
          await ProfileSampleService.groupTelemetryUsageByService({
            ...window,
            timestampColumnName: "time",
          }),
          averageProfileSampleRowSizeInBytes,
        );
      }
    } catch (error) {
      logger.error(
        `Failed to aggregate telemetry usage for project ${data.projectId.toString()} (${data.productType}):`,
      );
      logger.error(error as Error);
      /*
       * Rethrow so the failure is loud: nothing has been staged for this
       * day yet (staging below is skipped entirely), so the next run's
       * catch-up (stageUnstagedDays) re-stages the full day. Swallowing here
       * would silently count the day as zero.
       */
      throw error;
    }

    for (const [primaryEntityId, usage] of usageByServiceId) {
      /*
       * Monitor telemetry is billed via the Active Monitoring plan, and
       * Alert / Incident / SLO telemetry is OneUptime's own operational
       * data — none of it is charged as ingested telemetry volume.
       */
      if (isTelemetryBillingExcludedEntityType(usage.primaryEntityType)) {
        continue;
      }

      /*
       * Legacy rows (pre-discriminator) and any null primaryEntityType are
       * treated as OpenTelemetry — historically every billed primaryEntityId
       * was a real Service.
       */
      const resourceUsage: TelemetryResourceUsage = {
        primaryEntityType:
          (usage.primaryEntityType as ServiceType | null) ??
          ServiceType.OpenTelemetry,
        bytes: usage.bytes,
      };

      /*
       * Traces and Logs say how much of their bytes were exceptions - none,
       * for a resource that recorded no exception, which is a part counted
       * all the same.
       */
      if (isExceptionBillingProductType(data.productType)) {
        resourceUsage.exceptionBytes = Math.min(
          usage.exceptionBytes,
          usage.bytes,
        );
      }

      usageByResource.set(primaryEntityId, resourceUsage);
    }

    return usageByResource;
  }

  /*
   * One UTC day of a product's usage, one row per resource that sent any:
   * billed (isBillable) where billing stages it, at no cost where metering
   * does. Resources already staged for the day are skipped, so a re-run
   * never counts one twice.
   *
   * The rows are built here and written together (insertUnstagedRowsOfDay):
   * a multi-row INSERT for every few hundred resources, where each row used
   * to be a read and a create of its own - some 1,000 round trips a product
   * a day for a project with 500 services (#12373).
   */
  private async stageUsageOfDay(data: {
    projectId: ObjectID;
    productType: ProductType;
    usageDate: Date;
    isBillable: boolean;
  }): Promise<void> {
    const usageDayString: string = this.getUsageDayString(data.usageDate);

    const usageByResource: Map<string, TelemetryResourceUsage> =
      await this.getTelemetryUsageByResource({
        projectId: data.projectId,
        productType: data.productType,
        startDate: OneUptimeDate.getStartOfDay(data.usageDate, "UTC"),
        endDate: OneUptimeDate.getEndOfDay(data.usageDate, "UTC"),
      });

    if (usageByResource.size === 0) {
      return;
    }

    /*
     * Resolve retention per resource (Service / Host / DockerHost /
     * KubernetesCluster overrides), defaulting to the project default for
     * everything else — including the unattributed bucket. Retention
     * scales the billed cost, so we honor per-resource overrides.
     *
     * Session replay is the exception: ingest keeps recordings for the RUM
     * application's replay retention and never for the telemetry retention
     * above, so replay is billed at that (7 days unless changed) rather than
     * at the project's telemetry default.
     */
    const isSessionReplay: boolean =
      data.productType === ProductType.SessionReplay;
    const retentionByServiceId: Map<string, number> = isSessionReplay
      ? await this.buildSessionReplayRetentionMap(data.projectId)
      : await this.buildTelemetryRetentionMap(data.projectId);
    const defaultRetentionInDays: number = isSessionReplay
      ? getApplicationSessionReplayRetentionInDays(undefined)
      : await this.getProjectDefaultRetentionInDays(data.projectId);

    const rows: Array<Model> = [];

    for (const [serviceIdStr, usage] of usageByResource) {
      const estimatedGigabytes: number = DiskSize.byteSizeToGB(usage.bytes);
      if (!Number.isFinite(estimatedGigabytes) || estimatedGigabytes <= 0) {
        continue;
      }

      const retentionInDays: number =
        retentionByServiceId.get(serviceIdStr) ?? defaultRetentionInDays;

      rows.push(
        this.buildUsageBillingRow({
          projectId: data.projectId,
          productType: data.productType,
          primaryEntityId: new ObjectID(serviceIdStr),
          primaryEntityType: usage.primaryEntityType,
          // What the row is billed for: for Traces, spans and exceptions.
          dataIngestedInGB: estimatedGigabytes,
          // Of that, the exceptions' part - shown apart, never billed apart.
          exceptionDataIngestedInGB:
            usage.exceptionBytes === undefined
              ? undefined
              : DiskSize.byteSizeToGB(usage.exceptionBytes),
          retentionInDays: retentionInDays,
          usageDate: data.usageDate,
          isBillable: data.isBillable,
        }),
      );
    }

    await this.insertUnstagedRowsOfDay({
      projectId: data.projectId,
      productType: data.productType,
      day: usageDayString,
      rows: rows,
    });
  }

  /*
   * Writes the rows of the resources a day of one product has no row for
   * yet, and returns how many it wrote. The day's staged resources are read
   * and the rows inserted in one transaction holding the project's staging
   * lock for the product (getTelemetryUsageStagingLockName), so a resource
   * staged meanwhile by another stager is never written - nor billed - a
   * second time. The INSERT is DatabaseService.createMany's: a statement
   * for every CREATE_MANY_DEFAULT_CHUNK_SIZE rows, with no hooks - this
   * service has none - and no audit entry: usage rows are OneUptime's own
   * bookkeeping, which nobody writes but staging.
   */
  private async insertUnstagedRowsOfDay(data: {
    projectId: ObjectID;
    productType: ProductType;
    day: string;
    rows: Array<Model>;
  }): Promise<number> {
    if (data.rows.length === 0) {
      return 0;
    }

    return await ProjectLimitLock.run({
      limitName: getTelemetryUsageStagingLockName(data.productType),
      projectId: data.projectId,
      run: async (manager: EntityManager): Promise<number> => {
        const stagedRows: unknown = await manager.query(
          STAGED_RESOURCES_OF_DAY_STATEMENT,
          [data.projectId.toString(), data.productType, data.day],
        );

        // A uuid as Postgres writes it is lower case; ClickHouse may not.
        const stagedResourceIds: Set<string> = new Set(
          (Array.isArray(stagedRows) ? stagedRows : []).map(
            (row: { primaryEntityId?: unknown }): string => {
              return String(row?.primaryEntityId ?? "").toLowerCase();
            },
          ),
        );

        const unstagedRows: Array<Model> = data.rows.filter(
          (row: Model): boolean => {
            return !stagedResourceIds.has(
              String(row.primaryEntityId?.toString() ?? "").toLowerCase(),
            );
          },
        );

        if (unstagedRows.length === 0) {
          return 0;
        }

        await this.createMany({
          items: unstagedRows,
          props: {
            isRoot: true,
          },
          manager: manager,
        });

        return unstagedRows.length;
      },
    });
  }

  /*
   * How many days usage rows are kept: the instance's telemetry usage
   * retention (Admin Dashboard > Settings > Data Retention), held to its
   * bounds, 120 days when it is empty (getTelemetryUsageRetentionInDays).
   */
  @CaptureSpan()
  public async getUsageRetentionInDays(): Promise<number> {
    const globalConfig: GlobalConfig | null =
      await GlobalConfigService.findOneById({
        id: ObjectID.getZeroObjectID(),
        select: {
          telemetryUsageRetentionInDays: true,
        },
        props: {
          isRoot: true,
        },
      });

    return getTelemetryUsageRetentionInDays(
      globalConfig?.telemetryUsageRetentionInDays,
    );
  }

  /*
   * Delete the usage rows of the days past the retention, with billing on or
   * off. A row's createdAt is the UTC day its usage is for, so a day is kept
   * for the whole retention after it ended. Never a day of the staging
   * window: the retention is at least TELEMETRY_USAGE_MIN_RETENTION_IN_DAYS,
   * well past TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS, and a day deleted
   * inside the window would be staged - and billed - again.
   *
   * A batch at a time, none started once `deadline` has passed: what is
   * left is the next run's (#12154).
   */
  @CaptureSpan()
  public async deleteUsageOlderThanRetention(
    deadline: JobDeadline = JobDeadline.none(),
  ): Promise<{
    deleted: number;
    cutoff: Date;
    retentionInDays: number;
  }> {
    const retentionInDays: number = await this.getUsageRetentionInDays();
    // On the clock staging reads (getStagingWindowDays), whole days back.
    const daysAgo: (days: number) => Date = (days: number): Date => {
      return OneUptimeDate.addRemoveSeconds(
        OneUptimeDate.getCurrentDate(),
        -days * 24 * 60 * 60,
      );
    };
    const cutoff: Date = daysAgo(retentionInDays);

    if (
      retentionInDays >= TELEMETRY_USAGE_UNREPORTED_BILLING_RETENTION_IN_DAYS
    ) {
      return {
        deleted: await this.hardDeleteAllWhere((): Query<Model> => {
          return { createdAt: QueryHelper.lessThan(cutoff) };
        }, deadline),
        cutoff: cutoff,
        retentionInDays: retentionInDays,
      };
    }

    /*
     * A shorter retention deletes only what nothing is owed for: a row
     * reported to the payment provider, or one that costs nothing (all of
     * them where billing is off). A row billing has yet to charge is kept
     * for the 120 days every row was kept for before the setting existed,
     * so turning the retention down never deletes revenue still to be
     * reported.
     */
    let deleted: number = await this.hardDeleteAllWhere((): Query<Model> => {
      return {
        createdAt: QueryHelper.lessThan(cutoff),
        isReportedToBillingProvider: true,
      };
    }, deadline);

    deleted += await this.hardDeleteAllWhere((): Query<Model> => {
      return {
        createdAt: QueryHelper.lessThan(cutoff),
        totalCostInUSD: QueryHelper.lessThanEqualTo(0),
      };
    }, deadline);

    const unreportedCutoff: Date = daysAgo(
      TELEMETRY_USAGE_UNREPORTED_BILLING_RETENTION_IN_DAYS,
    );

    deleted += await this.hardDeleteAllWhere((): Query<Model> => {
      return { createdAt: QueryHelper.lessThan(unreportedCutoff) };
    }, deadline);

    return {
      deleted: deleted,
      cutoff: cutoff,
      retentionInDays: retentionInDays,
    };
  }

  /*
   * Every row the query matches, deleted a batch at a time, until the
   * deadline passes; how many.
   */
  private async hardDeleteAllWhere(
    getQuery: () => Query<Model>,
    deadline: JobDeadline,
  ): Promise<number> {
    let deleted: number = 0;
    let deletedInBatch: number = 0;

    do {
      if (deadline.hasPassed()) {
        break;
      }

      deletedInBatch = await this.hardDeleteBy({
        query: getQuery(),
        props: {
          isRoot: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
      });

      deleted += deletedInBatch;
    } while (deletedInBatch > 0);

    return deleted;
  }

  /*
   * Map of resourceId -> retainTelemetryDataForDays for every resource in
   * the project that can own telemetry (Service, Host, DockerHost,
   * KubernetesCluster, ProxmoxCluster, VMwareVCenter, XcpNgPool,
   * CephCluster, StorageArray, DatabaseServer). Used to scale billed
   * cost by the actual retention applied to each resource's telemetry.
   * Resources without an override (and the unattributed bucket) fall back
   * to the project default.
   */
  @CaptureSpan()
  private async buildTelemetryRetentionMap(
    projectId: ObjectID,
  ): Promise<Map<string, number>> {
    const retentionByServiceId: Map<string, number> = new Map();

    const services: Array<ServiceModel> = await ServiceService.findBy({
      query: { projectId: projectId },
      select: { _id: true, retainTelemetryDataForDays: true },
      skip: 0,
      limit: LIMIT_MAX,
      props: { isRoot: true },
    });
    for (const service of services) {
      if (service.id && service.retainTelemetryDataForDays) {
        retentionByServiceId.set(
          service.id.toString(),
          service.retainTelemetryDataForDays,
        );
      }
    }

    const hosts: Array<Host> = await HostService.findBy({
      query: { projectId: projectId },
      select: { _id: true, retainTelemetryDataForDays: true },
      skip: 0,
      limit: LIMIT_MAX,
      props: { isRoot: true },
    });
    for (const host of hosts) {
      if (host.id && host.retainTelemetryDataForDays) {
        retentionByServiceId.set(
          host.id.toString(),
          host.retainTelemetryDataForDays,
        );
      }
    }

    const dockerHosts: Array<DockerHost> = await DockerHostService.findBy({
      query: { projectId: projectId },
      select: { _id: true, retainTelemetryDataForDays: true },
      skip: 0,
      limit: LIMIT_MAX,
      props: { isRoot: true },
    });
    for (const dockerHost of dockerHosts) {
      if (dockerHost.id && dockerHost.retainTelemetryDataForDays) {
        retentionByServiceId.set(
          dockerHost.id.toString(),
          dockerHost.retainTelemetryDataForDays,
        );
      }
    }

    const podmanHosts: Array<PodmanHost> = await PodmanHostService.findBy({
      query: { projectId: projectId },
      select: { _id: true, retainTelemetryDataForDays: true },
      skip: 0,
      limit: LIMIT_MAX,
      props: { isRoot: true },
    });
    for (const podmanHost of podmanHosts) {
      if (podmanHost.id && podmanHost.retainTelemetryDataForDays) {
        retentionByServiceId.set(
          podmanHost.id.toString(),
          podmanHost.retainTelemetryDataForDays,
        );
      }
    }

    const clusters: Array<KubernetesCluster> =
      await KubernetesClusterService.findBy({
        query: { projectId: projectId },
        select: { _id: true, retainTelemetryDataForDays: true },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });
    for (const cluster of clusters) {
      if (cluster.id && cluster.retainTelemetryDataForDays) {
        retentionByServiceId.set(
          cluster.id.toString(),
          cluster.retainTelemetryDataForDays,
        );
      }
    }

    const proxmoxClusters: Array<ProxmoxCluster> =
      await ProxmoxClusterService.findBy({
        query: { projectId: projectId },
        select: { _id: true, retainTelemetryDataForDays: true },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });

    const openStackClouds: Array<OpenStackCloud> =
      await OpenStackCloudService.findBy({
        query: { projectId: projectId },
        select: { _id: true, retainTelemetryDataForDays: true },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });
    for (const proxmoxCluster of proxmoxClusters) {
      if (proxmoxCluster.id && proxmoxCluster.retainTelemetryDataForDays) {
        retentionByServiceId.set(
          proxmoxCluster.id.toString(),
          proxmoxCluster.retainTelemetryDataForDays,
        );
      }
    }

    for (const openStackCloud of openStackClouds) {
      if (openStackCloud.id && openStackCloud.retainTelemetryDataForDays) {
        retentionByServiceId.set(
          openStackCloud.id.toString(),
          openStackCloud.retainTelemetryDataForDays,
        );
      }
    }

    const vmwareVCenters: Array<VMwareVCenter> =
      await VMwareVCenterService.findBy({
        query: { projectId: projectId },
        select: { _id: true, retainTelemetryDataForDays: true },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });
    for (const vmwareVCenter of vmwareVCenters) {
      if (vmwareVCenter.id && vmwareVCenter.retainTelemetryDataForDays) {
        retentionByServiceId.set(
          vmwareVCenter.id.toString(),
          vmwareVCenter.retainTelemetryDataForDays,
        );
      }
    }

    const xcpNgPools: Array<XcpNgPool> = await XcpNgPoolService.findBy({
      query: { projectId: projectId },
      select: { _id: true, retainTelemetryDataForDays: true },
      skip: 0,
      limit: LIMIT_MAX,
      props: { isRoot: true },
    });
    for (const xcpNgPool of xcpNgPools) {
      if (xcpNgPool.id && xcpNgPool.retainTelemetryDataForDays) {
        retentionByServiceId.set(
          xcpNgPool.id.toString(),
          xcpNgPool.retainTelemetryDataForDays,
        );
      }
    }

    const cephClusters: Array<CephCluster> = await CephClusterService.findBy({
      query: { projectId: projectId },
      select: { _id: true, retainTelemetryDataForDays: true },
      skip: 0,
      limit: LIMIT_MAX,
      props: { isRoot: true },
    });
    for (const cephCluster of cephClusters) {
      if (cephCluster.id && cephCluster.retainTelemetryDataForDays) {
        retentionByServiceId.set(
          cephCluster.id.toString(),
          cephCluster.retainTelemetryDataForDays,
        );
      }
    }

    const storageArrays: Array<StorageArray> = await StorageArrayService.findBy(
      {
        query: { projectId: projectId },
        select: { _id: true, retainTelemetryDataForDays: true },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      },
    );
    for (const storageArray of storageArrays) {
      if (storageArray.id && storageArray.retainTelemetryDataForDays) {
        retentionByServiceId.set(
          storageArray.id.toString(),
          storageArray.retainTelemetryDataForDays,
        );
      }
    }

    /*
     * Databases are mostly auto-discovered (collector, client spans,
     * Kubernetes / Docker / Podman), so a project can hold hundreds of
     * them. Only rows carrying an override matter here — read just those.
     */
    const databaseServers: Array<DatabaseServer> =
      await DatabaseServerService.findBy({
        query: {
          projectId: projectId,
          retainTelemetryDataForDays: QueryHelper.notNull(),
        },
        select: { _id: true, retainTelemetryDataForDays: true },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });
    for (const databaseServer of databaseServers) {
      if (databaseServer.id && databaseServer.retainTelemetryDataForDays) {
        retentionByServiceId.set(
          databaseServer.id.toString(),
          databaseServer.retainTelemetryDataForDays,
        );
      }
    }

    const iotFleets: Array<IoTFleet> = await IoTFleetService.findBy({
      query: { projectId: projectId },
      select: { _id: true, retainTelemetryDataForDays: true },
      skip: 0,
      limit: LIMIT_MAX,
      props: { isRoot: true },
    });
    for (const iotFleet of iotFleets) {
      if (iotFleet.id && iotFleet.retainTelemetryDataForDays) {
        retentionByServiceId.set(
          iotFleet.id.toString(),
          iotFleet.retainTelemetryDataForDays,
        );
      }
    }

    const limits: ProjectTelemetryRetentionLimitsAnswer =
      await TelemetryRetentionLimits.getEffectiveProjectMax(projectId);

    if (limits.effectiveMaxInDays !== null) {
      for (const [id, days] of retentionByServiceId.entries()) {
        retentionByServiceId.set(
          id,
          clampTelemetryRetentionDays(days, limits.effectiveMaxInDays),
        );
      }
    }

    return retentionByServiceId;
  }

  /*
   * Map of RUM application id -> the days its session replays are kept, by
   * the same rule the session replay gate stamps them with
   * (getApplicationSessionReplayRetentionInDays). An application missing
   * from the map - deleted since it recorded - is billed at the replay
   * default.
   */
  @CaptureSpan()
  private async buildSessionReplayRetentionMap(
    projectId: ObjectID,
  ): Promise<Map<string, number>> {
    const retentionByApplicationId: Map<string, number> = new Map();

    const applications: Array<RumApplication> =
      await RumApplicationService.findBy({
        query: { projectId: projectId },
        select: { _id: true, sessionReplayRetentionInDays: true },
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });

    for (const application of applications) {
      if (application.id) {
        retentionByApplicationId.set(
          application.id.toString(),
          getApplicationSessionReplayRetentionInDays(
            application.sessionReplayRetentionInDays,
          ),
        );
      }
    }

    return retentionByApplicationId;
  }

  @CaptureSpan()
  private async getProjectDefaultRetentionInDays(
    projectId: ObjectID,
  ): Promise<number> {
    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        defaultTelemetryRetentionInDays: true,
        maxTelemetryRetentionInDays: true,
      },
      props: { isRoot: true },
    });
    const limits: ProjectTelemetryRetentionLimitsAnswer =
      await TelemetryRetentionLimits.getEffectiveProjectMax(projectId, {
        hasProjectOverride: true,
        projectMaxOverrideInDays: project?.maxTelemetryRetentionInDays ?? null,
      });
    const baseDays: number =
      project?.defaultTelemetryRetentionInDays || DEFAULT_RETENTION_IN_DAYS;

    return clampTelemetryRetentionDays(baseDays, limits.effectiveMaxInDays);
  }

  /*
   * Adds a resource's usage of a day to the day's unreported row, or writes
   * the row when it has none. Staging writes a whole day at once instead
   * (stageUsageOfDay); the row is built the same way here and there
   * (buildUsageBillingRow).
   */
  @CaptureSpan()
  public async updateUsageBilling(data: TelemetryUsageRowData): Promise<void> {
    const row: Model = this.buildUsageBillingRow(data);

    const usageBilling: Model | null = await this.findOneBy({
      query: {
        projectId: data.projectId,
        productType: data.productType,
        primaryEntityId: data.primaryEntityId,
        isReportedToBillingProvider: false,
        day: row.day!,
      },
      select: {
        _id: true,
        dataIngestedInGB: true,
        exceptionDataIngestedInGB: true,
        totalCostInUSD: true,
      },
      props: {
        isRoot: true,
      },
      sort: {
        createdAt: SortOrder.Descending,
      },
    });

    if (!usageBilling || !usageBilling.id) {
      await this.create({
        data: row,
        props: {
          isRoot: true,
        },
      });
      return;
    }

    let totalCostInUSD: number = usageBilling.totalCostInUSD?.value || 0;

    if (
      isNaN(totalCostInUSD) ||
      totalCostInUSD === undefined ||
      totalCostInUSD === null ||
      (typeof totalCostInUSD === "string" && totalCostInUSD === "NaN")
    ) {
      totalCostInUSD = 0;
    }

    // What this usage costs, and its exceptions' part: as the row records them.
    const totalCostOfThisOperationInUSD: number =
      row.totalCostInUSD?.value || 0;
    const exceptionDataIngestedInGB: number | undefined =
      row.exceptionDataIngestedInGB instanceof Decimal
        ? row.exceptionDataIngestedInGB.value
        : undefined;

    /*
     * The exceptions' part of the row once this is added: both parts
     * summed when each is known, and none once either is not - a part
     * that covered only some of the row's bytes would show some of its
     * exceptions as spans. (Staging never adds to a row it counted: it
     * skips the resources a day has rows for.)
     */
    const existingExceptionDataIngestedInGB: number | null =
      usageBilling.exceptionDataIngestedInGB instanceof Decimal &&
      Number.isFinite(usageBilling.exceptionDataIngestedInGB.value)
        ? usageBilling.exceptionDataIngestedInGB.value
        : null;

    await this.updateOneById({
      id: usageBilling.id,
      data: {
        dataIngestedInGB: new Decimal(
          (usageBilling.dataIngestedInGB?.value || 0) + data.dataIngestedInGB,
        ),
        ...(isExceptionBillingProductType(data.productType)
          ? {
              exceptionDataIngestedInGB:
                existingExceptionDataIngestedInGB !== null &&
                exceptionDataIngestedInGB !== undefined
                  ? new Decimal(
                      existingExceptionDataIngestedInGB +
                        exceptionDataIngestedInGB,
                    )
                  : (null as unknown as Decimal),
            }
          : {}),
        totalCostInUSD: new Decimal(
          totalCostInUSD + totalCostOfThisOperationInUSD,
        ),
        retainTelemetryDataForDays: data.retentionInDays,
      },
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * A resource's usage row of a day, not yet written: what it sent, how
   * long it is kept and - where it is billable - what that costs, on the
   * UTC day it is for (its createdAt and its day).
   */
  private buildUsageBillingRow(data: TelemetryUsageRowData): Model {
    if (
      data.productType !== ProductType.Traces &&
      data.productType !== ProductType.Metrics &&
      data.productType !== ProductType.Logs &&
      data.productType !== ProductType.Profiles &&
      data.productType !== ProductType.SessionReplay &&
      data.productType !== ProductType.SecurityEvents
    ) {
      throw new BadDataException(
        "This product type is not a telemetry product type.",
      );
    }

    const serverMeteredPlan: TelemetryMeteredPlan =
      MeteredPlanUtil.getMeteredPlanByProductType(
        data.productType,
      ) as TelemetryMeteredPlan;

    const usageDate: Date = data.usageDate
      ? OneUptimeDate.fromString(data.usageDate)
      : OneUptimeDate.getCurrentDate();

    /*
     * The cost is the product's price for everything the row is billed for
     * (dataIngestedInGB) - exactly what it was before the exceptions were
     * counted apart. Their part is never priced on its own.
     */
    const totalCostOfThisOperationInUSD: number =
      data.isBillable === false
        ? 0
        : serverMeteredPlan.getTotalCostInUSD({
            dataIngestedInGB: data.dataIngestedInGB,
            retentionInDays: data.retentionInDays,
          });

    const exceptionDataIngestedInGB: number | undefined =
      this.getExceptionPartInGB(data);

    const usageBilling: Model = new Model();
    usageBilling.projectId = data.projectId;
    usageBilling.productType = data.productType;
    usageBilling.dataIngestedInGB = new Decimal(data.dataIngestedInGB);
    if (exceptionDataIngestedInGB !== undefined) {
      usageBilling.exceptionDataIngestedInGB = new Decimal(
        exceptionDataIngestedInGB,
      );
    }
    usageBilling.primaryEntityId = data.primaryEntityId;
    if (data.primaryEntityType) {
      usageBilling.primaryEntityType = data.primaryEntityType;
    }
    usageBilling.retainTelemetryDataForDays = data.retentionInDays;
    usageBilling.isReportedToBillingProvider = false;
    usageBilling.createdAt = usageDate;
    usageBilling.day = this.getUsageDayString(usageDate);
    usageBilling.totalCostInUSD = new Decimal(totalCostOfThisOperationInUSD);

    return usageBilling;
  }

  /*
   * The exceptions' part a row records: only a Traces or Logs row's (the
   * products exceptions are billed with, ExceptionSource), a finite number
   * of GB, and never more than all the row is billed for (nor less than
   * none). Undefined - no part at all - for every other product.
   */
  private getExceptionPartInGB(data: {
    productType: ProductType;
    dataIngestedInGB: number;
    exceptionDataIngestedInGB?: number | undefined;
  }): number | undefined {
    if (
      !isExceptionBillingProductType(data.productType) ||
      typeof data.exceptionDataIngestedInGB !== "number" ||
      !Number.isFinite(data.exceptionDataIngestedInGB)
    ) {
      return undefined;
    }

    return Math.min(
      Math.max(0, data.exceptionDataIngestedInGB),
      Math.max(0, data.dataIngestedInGB),
    );
  }

  /*
   * The usage row's `day`: a stored key, not text for a reader. Staging
   * skips the days and services it finds under it and adds a day's usage
   * to the row it finds, so its shape stays "Sep 09, 2026" - written in
   * any other shape, the rows already stored would not be found and their
   * usage would be staged, and billed, twice.
   */
  private getUsageDayString(usageDate: Date): string {
    return OneUptimeDate.getDateAsCustomFormattedStringInTimezone({
      date: usageDate,
      timezone: "UTC",
      format: "MMM DD, YYYY",
    });
  }

  private getAverageRowSizeForProduct(productType: ProductType): number {
    const fallbackSize: number = 1024;

    // Narrow to telemetry product types before indexing to satisfy TypeScript
    if (
      productType !== ProductType.Traces &&
      productType !== ProductType.Logs &&
      productType !== ProductType.Metrics &&
      productType !== ProductType.Profiles &&
      productType !== ProductType.SessionReplay &&
      productType !== ProductType.SecurityEvents
    ) {
      return fallbackSize;
    }

    const value: number =
      {
        [ProductType.Traces]: AverageSpanRowSizeInBytes,
        [ProductType.Logs]: AverageLogRowSizeInBytes,
        [ProductType.Metrics]: AverageMetricRowSizeInBytes,
        [ProductType.Profiles]: AverageProfileRowSizeInBytes,
        /*
         * Dead code by design: replay sums an exact payloadBytes, so this
         * fallback is only reachable if a session somehow recorded zero bytes.
         * Present so the narrowed lookup above stays exhaustive.
         */
        [ProductType.SessionReplay]: AverageSessionReplaySessionSizeInBytes,
        [ProductType.SecurityEvents]: AverageSecurityEventRowSizeInBytes,
      }[productType] ?? fallbackSize;

    if (!Number.isFinite(value) || value <= 0) {
      return fallbackSize;
    }

    return value;
  }

  private getAverageExceptionRowSize(): number {
    const fallbackSize: number = 1024;

    if (!Number.isFinite(AverageExceptionRowSizeInBytes)) {
      return fallbackSize;
    }

    if (AverageExceptionRowSizeInBytes <= 0) {
      return fallbackSize;
    }

    return AverageExceptionRowSizeInBytes;
  }

  private getAverageProfileSampleRowSize(): number {
    const fallbackSize: number = 512;

    if (!Number.isFinite(AverageProfileSampleRowSizeInBytes)) {
      return fallbackSize;
    }

    if (AverageProfileSampleRowSizeInBytes <= 0) {
      return fallbackSize;
    }

    return AverageProfileSampleRowSizeInBytes;
  }
}

export default new Service();
