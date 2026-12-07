import Alert from "../../../Models/DatabaseModels/Alert";
import DataAlert from "../../../Models/DatabaseModels/DataAlert";
import DataAsset from "../../../Models/DatabaseModels/DataAsset";
import DataCheck from "../../../Models/DatabaseModels/DataCheck";
import DataPipeline from "../../../Models/DatabaseModels/DataPipeline";
import DataProduct from "../../../Models/DatabaseModels/DataProduct";
import DataReconciliation from "../../../Models/DatabaseModels/DataReconciliation";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Includes from "../../../Types/BaseDatabase/Includes";
import Query from "../../../Types/BaseDatabase/Query";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../Types/Date";
import {
  DataAssetFreshness,
  DataAssetFreshnessResult,
  getDataAssetFreshness,
  getDataAssetLateBefore,
} from "../../../Types/DataObservability/DataAssetFreshness";
import {
  DATA_CHECK_RUN_STATUSES_NEEDING_ATTENTION,
  DataAttentionAlert,
  DataAttentionItem,
  DataAttentionKind,
  DataCheckHealth,
  DataCheckHealthAnswer,
  getDataCheckHealth,
  sortDataAttentionItems,
} from "../../../Types/DataObservability/DataObservabilityAttention";
import {
  DataObservabilityOverviewAsset,
  DataObservabilityStoreSummary,
} from "../../../Types/DataObservability/DataObservabilityApiTypes";
import { DataCheckType } from "../../../Types/DataObservability/DataCheckType";
import {
  DataCircuitBreakerReason,
  describeDataCircuitBreakerReason,
  readDataCircuitBreakerReasons,
} from "../../../Types/DataObservability/DataCircuitBreaker";
import {
  DataPipelineLateness,
  DataPipelineTimeliness,
  MAX_LATENESS_WATCH_IN_SECONDS,
  getDataPipelineLateness,
} from "../../../Types/DataObservability/DataPipelineSchedule";
import { DataProductStatus } from "../../../Types/DataObservability/DataProductFreshness";
import { DataReconciliationStatus } from "../../../Types/DataObservability/DataReconciliation";
import { DATA_STORE_ID_SCOPE_ATTRIBUTE } from "../../../Types/Monitor/DataObservabilityAlertTemplates";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import AlertService from "../../Services/AlertService";
import AlertStateService from "../../Services/AlertStateService";
import DataAlertService from "../../Services/DataAlertService";
import DataAssetService from "../../Services/DataAssetService";
import DataAssetOwnerRuleService from "../../Services/DataAssetOwnerRuleService";
import DataAssetOwnerTeamService from "../../Services/DataAssetOwnerTeamService";
import DataAssetOwnerUserService from "../../Services/DataAssetOwnerUserService";
import DataCheckService from "../../Services/DataCheckService";
import DataPipelineService from "../../Services/DataPipelineService";
import DataProductService from "../../Services/DataProductService";
import DataReconciliationService from "../../Services/DataReconciliationService";
import MonitorService from "../../Services/MonitorService";
import { AggregateRow } from "../../Types/Database/AggregateBy";
import AggregateResultUtil from "../../Types/Database/AggregateResultUtil";
import QueryHelper from "../../Types/Database/QueryHelper";
import { applyAlertSelfPrivacyFilter } from "../Alert/AlertPrivacyFilter";
import logger from "../Logger";
import { DataAlertScope, getDataAlertScope } from "./DataAlertCause";
import DataObservabilityReadScope, {
  DataObservabilityScope,
  withConditions,
} from "./DataObservabilityReadScope";
import { isFailedState } from "./OpenLineageIngest";

/*
 * WHAT NEEDS SOMEONE, READ FOR THE OVERVIEW (DataObservabilityAttention).
 *
 * Every source is read as OneUptime, as the rest of the Overview is, and
 * hands back only names, states and times. The alerts are the exception:
 * an alert is named only when its reader may see it - a private alert is
 * seen by its owners and the project's owners and admins alone
 * (Utils/Alert/AlertPrivacyFilter) - so a check whose only open alert is
 * private to others is not called failing to them.
 *
 * Each source is extra to the others: one that cannot be read is left out,
 * and logged, and the Overview still says what the rest found. They are
 * read side by side, and the late tables by the index on DataAsset.lateAt
 * (readLateTables) - never every table the reader may read - so the read
 * takes tens of milliseconds for a project of 20,000 tables (#12739).
 */

// The most of each record one Overview reads: far more than a project watches.
export const MAX_ATTENTION_RECORDS_READ: number = 5_000;

// The most open alerts one Overview names.
const MAX_ALERTS_READ: number = 2_000;

/*
 * The most late tables one read lists, the most overdue kept: as many as
 * the read of every table it replaced held (#12739).
 */
export const MAX_LATE_TABLES_READ: number = 50_000;

function timeOf(value: string | null): number {
  const time: number = value ? new Date(value).getTime() : NaN;

  return Number.isFinite(time) ? time : Number.MAX_SAFE_INTEGER;
}

/*
 * The most overdue first; then what has been so longest, then by name - as
 * Needs Attention orders them (sortDataAttentionItems).
 */
export function sortLateTables(
  tables: Array<DataObservabilityOverviewAsset>,
): Array<DataObservabilityOverviewAsset> {
  return [...tables].sort(
    (
      a: DataObservabilityOverviewAsset,
      b: DataObservabilityOverviewAsset,
    ): number => {
      return (
        b.overdueBySeconds - a.overdueBySeconds ||
        timeOf(a.lastChangedAt) - timeOf(b.lastChangedAt) ||
        a.assetKey.localeCompare(b.assetKey)
      );
    },
  );
}

export interface DataObservabilityAttention {
  // Every item, worst first.
  items: Array<DataAttentionItem>;
  failingCheckCount: number;
  // Checks a person made (a reconciliation's own two are not counted), and pipelines seen.
  checkCount: number;
  pipelineCount: number;
  /*
   * The database of each check told of, by the check's id: what Issues'
   * database filter matches a check by. Kept off the item, whose database
   * says whose alerts would tell of it - a check's own alert is its monitor.
   */
  storeIdByCheckId: Map<string, string>;
}

function toIso(value: Date | string | undefined | null): string | null {
  if (!value) {
    return null;
  }

  const date: Date = OneUptimeDate.fromString(value);

  return Number.isFinite(date.getTime()) ? date.toISOString() : null;
}

function emptyItem(kind: DataAttentionKind, name: string): DataAttentionItem {
  return {
    kind,
    name,
    where: null,
    message: null,
    overdueBySeconds: 0,
    since: null,
    dataStoreId: null,
    dataAssetId: null,
    dataPipelineId: null,
    dataCheckId: null,
    dataProductId: null,
    dataReconciliationId: null,
    alert: null,
  };
}

function toAttentionAlert(alert: Alert): DataAttentionAlert {
  return {
    alertId: alert.id!.toString(),
    number: alert.alertNumberWithPrefix || null,
    title: alert.title || "",
  };
}

/*
 * A stopped pipeline's message: its first reason, in a sentence, and how
 * many more there are - of the reasons its reader may read. Null when
 * there is none of those: the kind's own sentence says what a stop means.
 */
function describeStop(reasons: Array<DataCircuitBreakerReason>): string | null {
  if (reasons.length === 0) {
    return null;
  }

  const first: string = describeDataCircuitBreakerReason(reasons[0]!);

  if (reasons.length === 1) {
    return first;
  }

  return `${first} ${
    reasons.length === 2
      ? "1 more reason."
      : `${reasons.length - 1} more reasons.`
  }`;
}

// A count that cannot be read counts none, and says why in the log.
async function countOrNothing(
  what: string,
  count: () => Promise<number>,
): Promise<number> {
  try {
    return await count();
  } catch (error) {
    logger.error(`Data Observability: could not count ${what}: ${error}`);
    return 0;
  }
}

// A source that cannot be read is left out of the answer, never the reason it fails.
async function readOrNothing<T>(
  what: string,
  read: () => Promise<Array<T>>,
): Promise<Array<T>> {
  try {
    return await read();
  } catch (error) {
    logger.error(`Data Observability: could not read ${what}: ${error}`);
    return [];
  }
}

export default class DataObservabilityAttentionReader {
  public static async read(data: {
    projectId: ObjectID;
    now: Date;
    // Whoever asked: the alerts they may see are the ones named.
    reader: DatabaseCommonInteractionProps;
    /*
     * The databases, and every late table its reader may read, most overdue
     * first (readLateTables) - or the reads bringing them, which the other
     * sources are read beside.
     */
    stores:
      | Array<DataObservabilityStoreSummary>
      | Promise<Array<DataObservabilityStoreSummary>>;
    lateAssets:
      | Array<DataObservabilityOverviewAsset>
      | Promise<Array<DataObservabilityOverviewAsset>>;
    /*
     * What the reader may read of checks and pipelines (#6553): their
     * reads narrowed as the generic routes narrow them. The whole project
     * when left out.
     */
    scope?: DataObservabilityScope | undefined;
  }): Promise<DataObservabilityAttention> {
    const items: Array<DataAttentionItem> = [];
    const scope: DataObservabilityScope =
      data.scope || DataObservabilityReadScope.wholeProject(data.projectId);

    /*
     * The sources are read side by side, and beside the databases and the
     * late tables: none waits on another, so the read takes as long as the
     * slowest of them, not all of them in a row (#12739). The items are
     * told in the same order as ever.
     */
    const [
      stores,
      lateAssets,
      pipelinesRead,
      checksRead,
      products,
      reconciliations,
    ]: [
      Array<DataObservabilityStoreSummary>,
      Array<DataObservabilityOverviewAsset>,
      {
        pipelines: Array<DataPipeline>;
        readableStopTables: Set<string> | null;
      },
      {
        checks: Array<DataCheck>;
        checkHealth: Map<string, DataCheckHealthAnswer>;
        checkCount: number;
      },
      Array<DataProduct>,
      Array<DataReconciliation>,
    ] = await Promise.all([
      data.stores,
      data.lateAssets,
      this.readPipelines(scope),
      this.readChecks({
        projectId: data.projectId,
        reader: data.reader,
        scope,
      }),
      readOrNothing("data products", async () => {
        return await DataProductService.findBy({
          query: { projectId: data.projectId, status: DataProductStatus.Late },
          select: {
            _id: true,
            name: true,
            lateTableCount: true,
            statusChangedAt: true,
          },
          skip: 0,
          limit: MAX_ATTENTION_RECORDS_READ,
          props: { isRoot: true },
        });
      }),
      readOrNothing("reconciliations", async () => {
        return await DataReconciliationService.findBy({
          query: {
            projectId: data.projectId,
            status: new Includes([
              DataReconciliationStatus.Drifted,
              DataReconciliationStatus.Failed,
            ]),
          },
          select: {
            _id: true,
            name: true,
            status: true,
            statusMessage: true,
            statusChangedAt: true,
          },
          skip: 0,
          limit: MAX_ATTENTION_RECORDS_READ,
          props: { isRoot: true },
        });
      }),
    ]);
    const { pipelines } = pipelinesRead;
    const { checks, checkHealth } = checksRead;

    for (const store of stores) {
      if (store.isTableHealthEnabled && store.status === "Failed") {
        items.push({
          ...emptyItem(DataAttentionKind.CollectionFailed, store.name),
          where: store.kind || null,
          message: store.message,
          since: store.collectedAt,
          dataStoreId: store.dataStoreId,
        });
      }
    }

    for (const asset of lateAssets) {
      items.push({
        ...emptyItem(DataAttentionKind.TableLate, asset.assetKey),
        where: asset.dataStoreName || null,
        overdueBySeconds: asset.overdueBySeconds,
        since: asset.lastChangedAt,
        dataAssetId: asset.dataAssetId,
        dataStoreId: asset.dataStoreId || null,
      });
    }

    items.push(
      ...this.getPipelineItems(
        pipelines,
        data.now,
        pipelinesRead.readableStopTables,
      ),
    );

    let failingCheckCount: number = 0;
    const storeIdByCheckId: Map<string, string> = new Map();

    for (const check of checks) {
      const answer: DataCheckHealthAnswer | undefined = checkHealth.get(
        check.id?.toString() || "",
      );

      if (!answer) {
        continue;
      }

      if (check.id && check.dataStoreId) {
        storeIdByCheckId.set(check.id.toString(), check.dataStoreId.toString());
      }

      if (answer.health === DataCheckHealth.Failing) {
        failingCheckCount++;
      }

      if (
        answer.health === DataCheckHealth.Failing ||
        answer.health === DataCheckHealth.CouldNotRun
      ) {
        items.push({
          ...emptyItem(
            answer.health === DataCheckHealth.Failing
              ? DataAttentionKind.CheckFailing
              : DataAttentionKind.CheckCouldNotRun,
            check.name || "",
          ),
          where: check.dataAsset?.assetKey || null,
          message: check.lastRunMessage || null,
          since: toIso(check.lastRunAt),
          dataCheckId: check.id!.toString(),
          dataAssetId: check.dataAssetId?.toString() || null,
          alert: answer.alert,
        });
      }
    }

    for (const product of products) {
      items.push({
        ...emptyItem(DataAttentionKind.DataProductLate, product.name || ""),
        since: toIso(product.statusChangedAt),
        dataProductId: product.id!.toString(),
      });
    }

    for (const reconciliation of reconciliations) {
      items.push({
        ...emptyItem(
          reconciliation.status === DataReconciliationStatus.Drifted
            ? DataAttentionKind.ReconciliationDrifted
            : DataAttentionKind.ReconciliationCouldNotRun,
          reconciliation.name || "",
        ),
        message: reconciliation.statusMessage || null,
        since: toIso(reconciliation.statusChangedAt),
        dataReconciliationId: reconciliation.id!.toString(),
      });
    }

    await this.addOpenAlerts({
      projectId: data.projectId,
      reader: data.reader,
      items,
    });

    return {
      items: sortDataAttentionItems(items),
      failingCheckCount,
      checkCount: checksRead.checkCount,
      pipelineCount: pipelines.length,
      storeIdByCheckId,
    };
  }

  /*
   * The pipelines its reader may read, and of the tables their stops name,
   * the ones they may read.
   */
  private static async readPipelines(scope: DataObservabilityScope): Promise<{
    pipelines: Array<DataPipeline>;
    readableStopTables: Set<string> | null;
  }> {
    const pipelines: Array<DataPipeline> = await readOrNothing(
      "pipelines",
      async () => {
        return await DataPipelineService.findBy({
          query: scope.pipelineQuery,
          select: {
            _id: true,
            jobName: true,
            jobNamespace: true,
            lastRunState: true,
            lastRunStartedAt: true,
            lastRunEndedAt: true,
            lastFailureAt: true,
            lastErrorMessage: true,
            expectedRunIntervalInSeconds: true,
            circuitBreakerStoppedAt: true,
            circuitBreakerReasons: true,
          },
          skip: 0,
          limit: MAX_ATTENTION_RECORDS_READ,
          props: { isRoot: true },
        });
      },
    );

    return {
      pipelines,
      readableStopTables: await this.getReadableStopTables({
        pipelines,
        scope,
      }),
    };
  }

  /*
   * The checks its reader may read that can need someone, how each stands
   * now, and how many checks a person made. Only a check with an alert - its
   * monitor - or whose last run failed or errored can be failing or unable
   * to run (canDataCheckNeedAttention), so only those are read (#12988): the
   * rest are passing, waiting or off for every reader, and are counted.
   */
  private static async readChecks(data: {
    projectId: ObjectID;
    reader: DatabaseCommonInteractionProps;
    scope: DataObservabilityScope;
  }): Promise<{
    checks: Array<DataCheck>;
    checkHealth: Map<string, DataCheckHealthAnswer>;
    checkCount: number;
  }> {
    // A reconciliation's two checks are told of as the reconciliation.
    const readCandidates: (
      conditions: Query<DataCheck>,
    ) => Promise<Array<DataCheck>> = async (
      conditions: Query<DataCheck>,
    ): Promise<Array<DataCheck>> => {
      return await readOrNothing("checks", async () => {
        return await DataCheckService.findBy({
          query: withConditions<DataCheck>(data.scope.checkQuery, {
            dataReconciliationId: QueryHelper.isNull(),
            ...conditions,
          }),
          select: {
            _id: true,
            name: true,
            checkType: true,
            dataAssetId: true,
            dataStoreId: true,
            dataAsset: { assetKey: true },
            isEnabled: true,
            lastRunAt: true,
            lastRunStatus: true,
            lastRunMessage: true,
            monitorId: true,
          },
          skip: 0,
          limit: MAX_ATTENTION_RECORDS_READ,
          props: { isRoot: true },
        });
      });
    };

    const [withAlert, withFailedRun, checkCount]: [
      Array<DataCheck>,
      Array<DataCheck>,
      number,
    ] = await Promise.all([
      readCandidates({ monitorId: QueryHelper.notNull() }),
      readCandidates({
        monitorId: QueryHelper.isNull(),
        lastRunStatus: new Includes([
          ...DATA_CHECK_RUN_STATUSES_NEEDING_ATTENTION,
        ]),
      }),
      // The checks a person made, for the Overview's setup: dbt's tests are dbt's.
      countOrNothing("checks", async () => {
        return (
          await DataCheckService.countBy({
            query: withConditions<DataCheck>(data.scope.checkQuery, {
              dataReconciliationId: QueryHelper.isNull(),
              checkType: QueryHelper.notEquals(DataCheckType.DbtTest),
            }),
            props: { isRoot: true },
          })
        ).toNumber();
      }),
    ]);
    // In the order one read of every check had them: by id.
    const checks: Array<DataCheck> = [...withAlert, ...withFailedRun].sort(
      (a: DataCheck, b: DataCheck): number => {
        const left: string = a.id?.toString().toLowerCase() || "";
        const right: string = b.id?.toString().toLowerCase() || "";

        return left < right ? -1 : left > right ? 1 : 0;
      },
    );

    return {
      checks,
      checkHealth: await this.getCheckHealth({
        projectId: data.projectId,
        reader: data.reader,
        checks,
      }),
      checkCount,
    };
  }

  /*
   * THE LATE TABLES ITS READER MAY READ, MOST OVERDUE FIRST (#12739).
   *
   * Each table keeps when it goes late (DataAsset.lateAt, written with its
   * last change and its usual interval), so the late ones are asked for by
   * the index on it - the tables a whole second past their lateAt, not
   * dropped - and none of the rest is read: 2,000 rows of a project of
   * 20,000 tables, where every table was read before. How late each is is
   * worked out from its own last change and interval, by the rule its page
   * shows (getDataAssetFreshness).
   */
  public static async readLateTables(data: {
    scope: DataObservabilityScope;
    now: Date;
  }): Promise<Array<DataObservabilityOverviewAsset>> {
    const assets: Array<DataAsset> = await DataAssetService.findBy({
      query: withConditions<DataAsset>(data.scope.assetQuery, {
        isDropped: false,
        lateAt: QueryHelper.lessThanEqualTo(getDataAssetLateBefore(data.now)),
      }),
      select: {
        _id: true,
        assetKey: true,
        assetKind: true,
        dataStoreId: true,
        dataStoreName: true,
        lastChangedAt: true,
        updateIntervalInSeconds: true,
      },
      // The most overdue first: what a read of the most keeps.
      sort: { lateAt: SortOrder.Ascending },
      skip: 0,
      limit: MAX_LATE_TABLES_READ,
      props: { isRoot: true },
    });
    const lateTables: Array<DataObservabilityOverviewAsset> = [];

    for (const asset of assets) {
      if (!asset.id) {
        continue;
      }

      const result: DataAssetFreshnessResult = getDataAssetFreshness({
        kind: asset.assetKind,
        lastChangedAt: asset.lastChangedAt,
        updateIntervalInSeconds: asset.updateIntervalInSeconds,
        now: data.now,
      });

      if (result.freshness !== DataAssetFreshness.Late) {
        continue;
      }

      lateTables.push({
        dataAssetId: asset.id.toString(),
        assetKey: asset.assetKey || "",
        dataStoreId: asset.dataStoreId?.toString() || null,
        dataStoreName: asset.dataStoreName || "",
        lastChangedAt: asset.lastChangedAt
          ? OneUptimeDate.fromString(asset.lastChangedAt).toISOString()
          : null,
        updateIntervalInSeconds: asset.updateIntervalInSeconds ?? null,
        overdueBySeconds: result.overdueBySeconds,
      });
    }

    return sortLateTables(lateTables);
  }

  /*
   * How many late tables each database holds, of the ones its reader may
   * read: counted by the same index, without reading a table (#12739).
   */
  public static async countLateTablesByStore(data: {
    scope: DataObservabilityScope;
    now: Date;
  }): Promise<Map<string, number>> {
    const rows: Array<AggregateRow> = await DataAssetService.aggregateBy({
      query: withConditions<DataAsset>(data.scope.assetQuery, {
        isDropped: false,
        lateAt: QueryHelper.lessThanEqualTo(getDataAssetLateBefore(data.now)),
      }),
      select: [{ expression: "COUNT(*)", alias: "lateTableCount" }],
      groupBy: [
        { expression: `"DataAsset"."dataStoreId"`, alias: "dataStoreId" },
      ],
      props: { isRoot: true },
    });
    const counts: Map<string, number> = new Map();

    for (const row of rows) {
      const storeId: string | null = AggregateResultUtil.toStringOrNull(
        row,
        "dataStoreId",
      );

      if (storeId) {
        counts.set(
          storeId.toLowerCase(),
          AggregateResultUtil.toNumber(row, "lateTableCount"),
        );
      }
    }

    return counts;
  }

  /*
   * A pipeline whose last run failed, or that has not started when it
   * usually has - or, before either, one its circuit breaker stopped
   * (#6548): the stop explains a run that failed or did not start, so the
   * pipeline is told of once, as stopped. A stop, like a failure, is no
   * longer told of a month on. The stop's message names a reason about a
   * table its reader may read - the tables of `readableStopTables`, or
   * every one when it is null - and never one they may not.
   */
  public static getPipelineItems(
    pipelines: Array<DataPipeline>,
    now: Date,
    readableStopTables?: Set<string> | null | undefined,
  ): Array<DataAttentionItem> {
    const items: Array<DataAttentionItem> = [];

    for (const pipeline of pipelines) {
      if (!pipeline.id) {
        continue;
      }

      const name: string = pipeline.jobName || pipeline.jobNamespace || "";
      const where: string | null =
        pipeline.jobName && pipeline.jobNamespace
          ? pipeline.jobNamespace
          : null;
      const startedAt: Date | null = pipeline.lastRunStartedAt
        ? OneUptimeDate.fromString(pipeline.lastRunStartedAt)
        : null;
      const stoppedAt: Date | null = pipeline.circuitBreakerStoppedAt
        ? OneUptimeDate.fromString(pipeline.circuitBreakerStoppedAt)
        : null;

      if (stoppedAt && Number.isFinite(stoppedAt.getTime())) {
        if (
          now.getTime() - stoppedAt.getTime() <=
          MAX_LATENESS_WATCH_IN_SECONDS * 1000
        ) {
          items.push({
            ...emptyItem(DataAttentionKind.PipelineStopped, name),
            where,
            message: describeStop(
              readDataCircuitBreakerReasons(
                pipeline.circuitBreakerReasons,
              ).filter((reason: DataCircuitBreakerReason): boolean => {
                return (
                  !readableStopTables ||
                  readableStopTables.has(reason.dataAssetId)
                );
              }),
            ),
            since: stoppedAt.toISOString(),
            dataPipelineId: pipeline.id.toString(),
          });
        }

        continue;
      }

      if (isFailedState(pipeline.lastRunState)) {
        // A pipeline nobody has run for a month is retired, as lateness is: no longer told of.
        if (
          startedAt &&
          now.getTime() - startedAt.getTime() >
            MAX_LATENESS_WATCH_IN_SECONDS * 1000
        ) {
          continue;
        }

        items.push({
          ...emptyItem(DataAttentionKind.PipelineFailed, name),
          where,
          message: pipeline.lastErrorMessage || null,
          since: toIso(
            pipeline.lastFailureAt ||
              pipeline.lastRunEndedAt ||
              pipeline.lastRunStartedAt,
          ),
          dataPipelineId: pipeline.id.toString(),
        });
        continue;
      }

      const lateness: DataPipelineLateness = getDataPipelineLateness({
        lastRunStartedAt: startedAt,
        expectedRunIntervalInSeconds: pipeline.expectedRunIntervalInSeconds,
        now,
      });

      if (lateness.timeliness === DataPipelineTimeliness.Late) {
        items.push({
          ...emptyItem(DataAttentionKind.PipelineLate, name),
          where,
          overdueBySeconds: lateness.overdueBySeconds,
          since: toIso(lateness.lateAt),
          dataPipelineId: pipeline.id.toString(),
        });
      }
    }

    return items;
  }

  /*
   * Of the tables the stopped pipelines' reasons name, those the reader may
   * read; null when they may read every one.
   */
  public static async getReadableStopTables(data: {
    pipelines: Array<DataPipeline>;
    scope: DataObservabilityScope;
  }): Promise<Set<string> | null> {
    if (data.scope.isWholeProject) {
      return null;
    }

    const ids: Set<string> = new Set();

    for (const pipeline of data.pipelines) {
      if (!pipeline.circuitBreakerStoppedAt) {
        continue;
      }

      for (const reason of readDataCircuitBreakerReasons(
        pipeline.circuitBreakerReasons,
      )) {
        ids.add(reason.dataAssetId);
      }
    }

    if (ids.size === 0) {
      return new Set();
    }

    // A read that fails names no table: never one the reader may not read.
    return new Set(
      await readOrNothing("the tables of stopped pipelines", async () => {
        return Array.from(
          await DataObservabilityReadScope.getReadableIds({
            service: DataAssetService,
            query: data.scope.assetQuery,
            ids: Array.from(ids),
          }),
        );
      }),
    );
  }

  /*
   * How each check stands now: failing when an alert of its monitor is open
   * that the reader may see, else as its last run went.
   */
  public static async getCheckHealth(data: {
    projectId: ObjectID;
    reader: DatabaseCommonInteractionProps;
    checks: Array<DataCheck>;
    /*
     * For a caller that keeps the answer (DataCheckHealthSync): alerts that
     * cannot be read throw, rather than reading as none open - a failing
     * check is never written as passing because a read failed.
     */
    throwsWhenAlertsUnreadable?: boolean | undefined;
  }): Promise<Map<string, DataCheckHealthAnswer>> {
    const monitorIds: Array<string> = Array.from(
      new Set(
        data.checks
          .map((check: DataCheck): string => {
            return check.monitorId?.toString() || "";
          })
          .filter(Boolean),
      ),
    );
    const openByMonitor: Map<string, Alert> = new Map();
    const read: <T>(
      what: string,
      reader: () => Promise<Array<T>>,
    ) => Promise<Array<T>> = data.throwsWhenAlertsUnreadable
      ? async <T>(_what: string, reader: () => Promise<Array<T>>) => {
          return await reader();
        }
      : readOrNothing;

    if (monitorIds.length > 0) {
      const alerts: Array<Alert> = await read(
        "the open alerts of checks",
        async () => {
          return await AlertService.findBy({
            query: applyAlertSelfPrivacyFilter(
              {
                projectId: data.projectId,
                monitorId: QueryHelper.any(monitorIds),
                currentAlertStateId: QueryHelper.any(
                  await AlertStateService.getUnresolvedAlertStateIds(
                    data.projectId,
                  ),
                ),
              },
              this.getPrivacyReader(data.reader),
            ),
            select: {
              _id: true,
              title: true,
              alertNumberWithPrefix: true,
              monitorId: true,
            },
            // The oldest open one first: what was told of first.
            sort: { createdAt: SortOrder.Ascending },
            skip: 0,
            limit: MAX_ALERTS_READ,
            props: { isRoot: true },
          });
        },
      );

      for (const alert of alerts) {
        const monitorId: string = alert.monitorId?.toString() || "";

        if (alert.id && monitorId && !openByMonitor.has(monitorId)) {
          openByMonitor.set(monitorId, alert);
        }
      }
    }

    const answers: Map<string, DataCheckHealthAnswer> = new Map();

    for (const check of data.checks) {
      if (!check.id) {
        continue;
      }

      const open: Alert | undefined = check.monitorId
        ? openByMonitor.get(check.monitorId.toString())
        : undefined;

      answers.set(check.id.toString(), {
        health: getDataCheckHealth({
          isEnabled: check.isEnabled,
          lastRunAt: check.lastRunAt,
          lastRunStatus: check.lastRunStatus,
          isDbtTest: check.checkType === DataCheckType.DbtTest,
          hasAlert: Boolean(check.monitorId),
          hasOpenAlert: Boolean(open),
        }),
        alert: open ? toAttentionAlert(open) : null,
      });
    }

    return answers;
  }

  /*
   * The open alert about each table, pipeline and database told of, as the
   * data alerts record what each alert is about (DataAlert): a table's
   * alert, whether from its database's monitors or a check of it; a
   * pipeline's; a database's own. Only one its reader may see.
   */
  public static async addOpenAlerts(data: {
    projectId: ObjectID;
    reader: DatabaseCommonInteractionProps;
    items: Array<DataAttentionItem>;
  }): Promise<void> {
    const wanted: Array<DataAttentionItem> = data.items.filter(
      (item: DataAttentionItem): boolean => {
        return (
          !item.alert &&
          (item.kind === DataAttentionKind.TableLate ||
            item.kind === DataAttentionKind.PipelineFailed ||
            item.kind === DataAttentionKind.PipelineLate ||
            item.kind === DataAttentionKind.CollectionFailed)
        );
      },
    );

    if (wanted.length === 0) {
      return;
    }

    const assetIds: Array<string> = [];
    const pipelineIds: Array<string> = [];
    const storeIds: Array<string> = [];

    for (const item of wanted) {
      if (item.kind === DataAttentionKind.TableLate && item.dataAssetId) {
        assetIds.push(item.dataAssetId);
      } else if (item.dataPipelineId) {
        pipelineIds.push(item.dataPipelineId);
      } else if (item.dataStoreId) {
        storeIds.push(item.dataStoreId);
      }
    }

    const subjects: Array<Query<DataAlert>> = [];

    if (assetIds.length > 0) {
      subjects.push({ dataAssetId: QueryHelper.any(assetIds) });
    }

    if (pipelineIds.length > 0) {
      subjects.push({ dataPipelineId: QueryHelper.any(pipelineIds) });
    }

    // A database's own alert: not one about a table of it.
    if (storeIds.length > 0) {
      subjects.push({
        dataStoreId: QueryHelper.any(storeIds),
        dataAssetId: QueryHelper.isNull(),
      });
    }

    // Each kind of subject read side by side, their rows kept in this order.
    const rows: Array<DataAlert> = (
      await Promise.all(
        subjects.map(
          async (subject: Query<DataAlert>): Promise<Array<DataAlert>> => {
            return await readOrNothing("data alerts", async () => {
              return await DataAlertService.findBy({
                query: { projectId: data.projectId, ...subject },
                select: {
                  alertId: true,
                  dataAssetId: true,
                  dataPipelineId: true,
                  dataStoreId: true,
                },
                sort: { createdAt: SortOrder.Descending },
                skip: 0,
                limit: MAX_ALERTS_READ,
                props: { isRoot: true },
              });
            });
          },
        ),
      )
    ).flat();

    const alertIds: Array<string> = Array.from(
      new Set(
        rows
          .map((row: DataAlert): string => {
            return row.alertId?.toString() || "";
          })
          .filter(Boolean),
      ),
    );

    if (alertIds.length === 0) {
      return;
    }

    const open: Array<Alert> = await readOrNothing("open alerts", async () => {
      return await AlertService.findBy({
        query: applyAlertSelfPrivacyFilter(
          {
            projectId: data.projectId,
            _id: QueryHelper.any(alertIds),
            currentAlertStateId: QueryHelper.any(
              await AlertStateService.getUnresolvedAlertStateIds(
                data.projectId,
              ),
            ),
          },
          this.getPrivacyReader(data.reader),
        ),
        select: { _id: true, title: true, alertNumberWithPrefix: true },
        sort: { createdAt: SortOrder.Ascending },
        skip: 0,
        limit: alertIds.length,
        props: { isRoot: true },
      });
    });
    const openById: Map<string, Alert> = new Map();

    for (const alert of open) {
      if (alert.id) {
        openById.set(alert.id.toString(), alert);
      }
    }

    // The oldest open alert about each subject: what was told of first.
    const bySubject: Map<string, Alert> = new Map();

    for (const row of [...rows].reverse()) {
      const alert: Alert | undefined = openById.get(
        row.alertId?.toString() || "",
      );

      if (!alert) {
        continue;
      }

      for (const key of [
        row.dataAssetId ? `asset:${row.dataAssetId.toString()}` : "",
        row.dataPipelineId ? `pipeline:${row.dataPipelineId.toString()}` : "",
        row.dataStoreId && !row.dataAssetId
          ? `store:${row.dataStoreId.toString()}`
          : "",
      ]) {
        if (key && !bySubject.has(key)) {
          bySubject.set(key, alert);
        }
      }
    }

    for (const item of wanted) {
      const key: string =
        item.kind === DataAttentionKind.TableLate
          ? `asset:${item.dataAssetId}`
          : item.dataPipelineId
            ? `pipeline:${item.dataPipelineId}`
            : `store:${item.dataStoreId}`;
      const alert: Alert | undefined = bySubject.get(key);

      if (alert) {
        item.alert = toAttentionAlert(alert);
      }
    }
  }

  /*
   * How many monitors each database has on, scoped to the whole database
   * (its recommended alerts, or ones made like them) - not a check's or a
   * pipeline's. The steps are read only of the project's Metrics monitors
   * that name a database at all.
   */
  public static async getAlertMonitorCountByStore(
    projectId: ObjectID,
  ): Promise<Map<string, number>> {
    const counts: Map<string, number> = new Map();
    const monitors: Array<Monitor> = await readOrNothing(
      "the monitors of databases",
      async () => {
        return await MonitorService.findBy({
          query: {
            projectId,
            monitorType: MonitorType.Metrics,
            disableActiveMonitoring: false,
            monitorSteps: QueryHelper.textContainsAnyOf([
              DATA_STORE_ID_SCOPE_ATTRIBUTE,
            ]),
          },
          select: { _id: true, monitorSteps: true },
          skip: 0,
          limit: MAX_ATTENTION_RECORDS_READ,
          props: { isRoot: true },
        });
      },
    );

    for (const monitor of monitors) {
      const scope: DataAlertScope | null = getDataAlertScope(
        monitor.monitorSteps,
      );

      if (!scope?.dataStoreId || scope.dataCheckId || scope.dataPipelineId) {
        continue;
      }

      counts.set(scope.dataStoreId, (counts.get(scope.dataStoreId) || 0) + 1);
    }

    return counts;
  }

  // The owners named on tables, people and teams, and the project's owner rules.
  public static async getOwnerCounts(projectId: ObjectID): Promise<{
    tableOwnerCount: number;
    ownerRuleCount: number;
  }> {
    const count: (
      what: string,
      read: () => Promise<number>,
    ) => Promise<number> = async (
      what: string,
      read: () => Promise<number>,
    ): Promise<number> => {
      try {
        return await read();
      } catch (error) {
        logger.error(`Data Observability: could not count ${what}: ${error}`);
        return 0;
      }
    };

    const [users, teams, rules]: [number, number, number] = await Promise.all([
      count("table owners", async () => {
        return (
          await DataAssetOwnerUserService.countBy({
            query: { projectId },
            props: { isRoot: true },
          })
        ).toNumber();
      }),
      count("table owner teams", async () => {
        return (
          await DataAssetOwnerTeamService.countBy({
            query: { projectId },
            props: { isRoot: true },
          })
        ).toNumber();
      }),
      count("owner rules", async () => {
        return (
          await DataAssetOwnerRuleService.countBy({
            query: { projectId },
            props: { isRoot: true },
          })
        ).toNumber();
      }),
    ]);

    return { tableOwnerCount: users + teams, ownerRuleCount: rules };
  }

  /*
   * The reader whose privacy clause the alerts are read with: the person who
   * asked, or for a run of OneUptime's own, read as root, a reader who is no
   * one - the alerts that are not private (as DataTableAnswer reads them).
   */
  private static getPrivacyReader(
    reader: DatabaseCommonInteractionProps,
  ): DatabaseCommonInteractionProps {
    return reader && !reader.isRoot ? reader : {};
  }
}
