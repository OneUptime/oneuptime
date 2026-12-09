import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "Common/Models/DatabaseModels/InstanceHealthLog";
import {
  runWithInstanceHealthLease,
  INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
  INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
} from "./InstanceHealthLock";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import InstanceHealthLogService from "Common/Server/Services/InstanceHealthLogService";
import {
  buildClickhousePruningPlan,
  ClickhouseDiskSnapshot,
  ClickhousePartitionCandidate,
  ClickhousePartitionReclaimState,
  ClickhousePlannedPartition,
  ClickhousePruningPlan,
  dropClickhousePartition,
  getClickhouseDiskSnapshots,
  getClickhousePartitionReclaimState,
  getClickhousePrunablePartitions,
  getMaxClickhouseDiskUtilization,
} from "Common/Server/Utils/AnalyticsDatabase/ClickhouseCapacity";
import logger from "Common/Server/Utils/Logger";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";

/*
 * AUTOMATIC PRUNING OF CLICKHOUSE'S OLDEST TELEMETRY, WHEN A MASTER ADMIN
 * TURNS IT ON.
 *
 * Telling the master admins that ClickHouse's disk is filling is the
 * capacity check's now (#12783): EvaluateInstanceCapacity emails them at
 * the ClickHouse page's threshold, and again at 90%, on every server unless
 * Notify on high capacity is turned off, and ServerAlerts sends the Master
 * Admin Alert. It keeps the stream this job's notification kept
 * (ClickHouseCapacityNotification), so a notification open on upgrade is
 * not sent again. This job prunes, and only once pruning is turned on.
 */

const JOB_NAME: string = "InstanceHealth:EvaluateClickhouseCapacity";
const LEASE_KEY: string = "oneuptime:instance-health:clickhouse-capacity";
const MAX_PARTITIONS_PER_BATCH: number = 25;
const RECLAIM_CHECK_DELAY_IN_MINUTES: number = 10;
const RETRY_COOLDOWN_IN_MINUTES: number = 60;

export interface ClickhouseCapacitySettings {
  pruningEnabled: boolean;
  pruningThresholdPercent: number;
  pruningTargetPercent: number;
}

function getErrorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function serializeForMetadata(value: unknown): JSONValue {
  return JSON.parse(
    JSON.stringify(value, (_key: string, currentValue: unknown): unknown => {
      return typeof currentValue === "bigint"
        ? currentValue.toString()
        : currentValue;
    }),
  ) as JSONValue;
}

function mergeMetadata(
  current: JSONObject | undefined,
  additions: JSONObject,
): JSONObject {
  return Object.assign({}, current || {}, additions);
}

function getWorstDisk(
  disks: Array<ClickhouseDiskSnapshot>,
): ClickhouseDiskSnapshot | null {
  if (disks.length === 0) {
    return null;
  }

  return disks.reduce(
    (
      worst: ClickhouseDiskSnapshot,
      disk: ClickhouseDiskSnapshot,
    ): ClickhouseDiskSnapshot => {
      return disk.utilizationPercent > worst.utilizationPercent ? disk : worst;
    },
  );
}

async function getSettings(): Promise<ClickhouseCapacitySettings> {
  const config: GlobalConfig | null = await GlobalConfigService.findOneById({
    id: ObjectID.getZeroObjectID(),
    select: {
      clickhouseDataPruningEnabled: true,
      clickhouseDataPruningThresholdPercent: true,
      clickhouseDataPruningTargetPercent: true,
    },
    props: {
      isRoot: true,
    },
  });

  return {
    pruningEnabled: config?.clickhouseDataPruningEnabled ?? false,
    pruningThresholdPercent:
      config?.clickhouseDataPruningThresholdPercent ?? 90,
    pruningTargetPercent: config?.clickhouseDataPruningTargetPercent ?? 80,
  };
}

async function getLatestLog(
  eventType: InstanceHealthLogEventType,
): Promise<InstanceHealthLog | null> {
  return await InstanceHealthLogService.findOneBy({
    query: {
      eventType,
    },
    select: {
      _id: true,
      eventType: true,
      status: true,
      message: true,
      createdAt: true,
      completedAt: true,
      nextCheckAt: true,
      capacityBeforePercent: true,
      capacityAfterPercent: true,
      thresholdPercent: true,
      targetPercent: true,
      estimatedFreedBytes: true,
      metadata: true,
    },
    sort: {
      createdAt: SortOrder.Descending,
    },
    props: {
      isRoot: true,
    },
  });
}

async function createLog(data: {
  eventType: InstanceHealthLogEventType;
  status: InstanceHealthLogStatus;
  message: string;
  completedAt?: Date | undefined;
  nextCheckAt?: Date | undefined;
  capacityBeforePercent?: number | undefined;
  capacityAfterPercent?: number | undefined;
  thresholdPercent?: number | undefined;
  targetPercent?: number | undefined;
  estimatedFreedBytes?: number | undefined;
  metadata?: JSONObject | undefined;
}): Promise<InstanceHealthLog> {
  const log: InstanceHealthLog = new InstanceHealthLog();
  log.eventType = data.eventType;
  log.status = data.status;
  log.message = data.message;

  if (data.completedAt !== undefined) {
    log.completedAt = data.completedAt;
  }
  if (data.nextCheckAt !== undefined) {
    log.nextCheckAt = data.nextCheckAt;
  }
  if (data.capacityBeforePercent !== undefined) {
    log.capacityBeforePercent = data.capacityBeforePercent;
  }
  if (data.capacityAfterPercent !== undefined) {
    log.capacityAfterPercent = data.capacityAfterPercent;
  }
  if (data.thresholdPercent !== undefined) {
    log.thresholdPercent = data.thresholdPercent;
  }
  if (data.targetPercent !== undefined) {
    log.targetPercent = data.targetPercent;
  }
  if (data.estimatedFreedBytes !== undefined) {
    log.estimatedFreedBytes = data.estimatedFreedBytes;
  }
  if (data.metadata !== undefined) {
    log.metadata = data.metadata;
  }

  return await InstanceHealthLogService.create({
    data: log,
    props: {
      isRoot: true,
    },
  });
}

async function updateInstanceHealthLog(data: {
  id: ObjectID;
  data: Partial<InstanceHealthLog>;
  props: { isRoot: boolean };
}): Promise<void> {
  await InstanceHealthLogService.updateOneById(data as never);
}

async function markWaitingLogComplete(data: {
  log: InstanceHealthLog;
  status: InstanceHealthLogStatus.Succeeded | InstanceHealthLogStatus.Partial;
  capacityPercent: number;
  message: string;
}): Promise<void> {
  if (!data.log.id) {
    return;
  }

  await updateInstanceHealthLog({
    id: data.log.id,
    data: {
      status: data.status,
      message: data.message,
      capacityAfterPercent: data.capacityPercent,
      completedAt: OneUptimeDate.getCurrentDate(),
      nextCheckAt: null as unknown as Date,
    },
    props: {
      isRoot: true,
    },
  });
}

async function recoverInterruptedPruningLog(
  log: InstanceHealthLog,
  cancelAfterReclaim: boolean,
): Promise<void> {
  if (!log.id) {
    return;
  }

  const nextCheckAt: Date = OneUptimeDate.getSomeMinutesAfter(
    RECLAIM_CHECK_DELAY_IN_MINUTES,
  );

  await updateInstanceHealthLog({
    id: log.id,
    data: {
      status: InstanceHealthLogStatus.WaitingForReclaim,
      message:
        "The pruning worker stopped before recording the DDL result. Waiting before another destructive batch while ClickHouse state is reconciled.",
      nextCheckAt,
      metadata: mergeMetadata(log.metadata, {
        recoveredInterruptedBatchAt: OneUptimeDate.getCurrentDate(),
        ...(cancelAfterReclaim ? { cancelAfterReclaim: true } : {}),
      }),
    },
    props: {
      isRoot: true,
    },
  });
}

function getPartitionsToReconcile(
  log: InstanceHealthLog,
): Array<ClickhousePlannedPartition> {
  const metadata: JSONObject = log.metadata || {};
  const droppedPartitions: unknown = metadata["droppedPartitions"];
  const unconfirmedPartitions: unknown = metadata["unconfirmedPartitions"];

  /*
   * Reconcile every partition whose DDL was ISSUED, not only the ones confirmed
   * dropped. An issued drop whose outcome is unknown may still be removing
   * parts, and ignoring it would let the next batch be planned against space
   * that is about to disappear anyway.
   */
  const issuedPartitions: Array<unknown> = [
    ...(Array.isArray(droppedPartitions) ? droppedPartitions : []),
    ...(Array.isArray(unconfirmedPartitions) ? unconfirmedPartitions : []),
  ];

  /*
   * A worker that died mid-batch recorded neither list, so fall back to the
   * whole plan: anything it planned might have been issued.
   */
  const rawPartitions: unknown =
    issuedPartitions.length > 0 ? issuedPartitions : metadata["partitions"];

  if (!Array.isArray(rawPartitions)) {
    return [];
  }

  return rawPartitions.flatMap(
    (value: unknown): Array<ClickhousePlannedPartition> => {
      if (!value || typeof value !== "object" || Array.isArray(value)) {
        return [];
      }

      const partition: Record<string, unknown> = value as Record<
        string,
        unknown
      >;
      const tableName: string = String(partition["tableName"] || "");
      const partitionId: string = String(partition["partitionId"] || "");

      if (!tableName || !partitionId) {
        return [];
      }

      const estimatedFreedBytes: number = Number(
        partition["estimatedFreedBytes"] || 0,
      );

      return [
        {
          tableName,
          partitionId,
          estimatedFreedBytes: Number.isFinite(estimatedFreedBytes)
            ? estimatedFreedBytes
            : 0,
        },
      ];
    },
  );
}

/*
 * Return true when the current tick must remain in WaitingForReclaim. A DROP
 * can leave inactive parts on disk beyond the nominal delay; advancing while
 * those bytes are still present can over-prune once delayed cleanup catches up.
 * Missing metadata or a failed reconciliation query therefore fails closed.
 */
async function shouldKeepWaitingForReclaim(
  log: InstanceHealthLog,
): Promise<boolean> {
  if (!log.id) {
    logger.error(
      `${JOB_NAME}: Cannot reconcile a pruning batch without an InstanceHealthLog id.`,
    );
    return true;
  }

  const partitions: Array<ClickhousePlannedPartition> =
    getPartitionsToReconcile(log);

  if (partitions.length === 0) {
    const nextCheckAt: Date = OneUptimeDate.getSomeMinutesAfter(
      RETRY_COOLDOWN_IN_MINUTES,
    );
    await updateInstanceHealthLog({
      id: log.id,
      data: {
        status: InstanceHealthLogStatus.WaitingForReclaim,
        message:
          "Waiting to continue pruning because the prior batch has no partition metadata to reconcile safely.",
        nextCheckAt,
        metadata: mergeMetadata(log.metadata, {
          reclaimReconciliationError: "PartitionMetadataMissing",
          reclaimCheckedAt: OneUptimeDate.getCurrentDate().toISOString(),
        }),
      },
      props: {
        isRoot: true,
      },
    });
    return true;
  }

  try {
    const reclaimState: ClickhousePartitionReclaimState =
      await getClickhousePartitionReclaimState(partitions);

    if (
      reclaimState.inactivePartCount === 0 &&
      reclaimState.inactiveBytes === 0
    ) {
      return false;
    }

    const nextCheckAt: Date = OneUptimeDate.getSomeMinutesAfter(
      RECLAIM_CHECK_DELAY_IN_MINUTES,
    );
    await updateInstanceHealthLog({
      id: log.id,
      data: {
        status: InstanceHealthLogStatus.WaitingForReclaim,
        message:
          `Waiting for ${reclaimState.inactivePartCount} inactive ClickHouse ` +
          `part(s) (${reclaimState.inactiveBytes} bytes) from the prior pruning batch to leave disk.`,
        nextCheckAt,
        metadata: mergeMetadata(log.metadata, {
          remainingInactivePartCount: reclaimState.inactivePartCount,
          remainingInactiveBytes: reclaimState.inactiveBytes,
          reclaimCheckedAt: OneUptimeDate.getCurrentDate().toISOString(),
        }),
      },
      props: {
        isRoot: true,
      },
    });
    return true;
  } catch (error) {
    const nextCheckAt: Date = OneUptimeDate.getSomeMinutesAfter(
      RETRY_COOLDOWN_IN_MINUTES,
    );
    const errorMessage: string = getErrorMessage(error);
    await updateInstanceHealthLog({
      id: log.id,
      data: {
        status: InstanceHealthLogStatus.WaitingForReclaim,
        message:
          "Waiting to continue pruning because ClickHouse reclaim state could not be verified safely.",
        nextCheckAt,
        metadata: mergeMetadata(log.metadata, {
          reclaimReconciliationError: errorMessage,
          reclaimCheckedAt: OneUptimeDate.getCurrentDate().toISOString(),
        }),
      },
      props: {
        isRoot: true,
      },
    });
    logger.error(`${JOB_NAME}: Reclaim reconciliation failed: ${errorMessage}`);
    return true;
  }
}

function getFailedBatchMessage(data: {
  droppedCount: number;
  unconfirmedCount: number;
  errorMessage: string;
}): string {
  // The batch failed on its first drop, so there is no "more" to speak of.
  if (data.unconfirmedCount > 0 && data.droppedCount === 0) {
    return (
      `Issued ${data.unconfirmedCount} ClickHouse partition drop(s) whose outcome ` +
      `is unknown. Waiting for reclaim to establish what actually left disk before ` +
      `evaluating another batch. Error: ${data.errorMessage}`
    );
  }

  if (data.unconfirmedCount > 0) {
    return (
      `Dropped ${data.droppedCount} ClickHouse partition(s) and issued ` +
      `${data.unconfirmedCount} more whose outcome is unknown. Waiting for reclaim ` +
      `to establish what actually left disk before evaluating another batch. ` +
      `Error: ${data.errorMessage}`
    );
  }

  if (data.droppedCount > 0) {
    return (
      `Dropped ${data.droppedCount} ClickHouse partition(s), but the batch then ` +
      `failed. Waiting for reclaim before evaluating another batch. ` +
      `Error: ${data.errorMessage}`
    );
  }

  return `ClickHouse pruning failed before any partition drop was issued. Error: ${data.errorMessage}`;
}

export async function evaluatePruning(data: {
  settings: ClickhouseCapacitySettings;
  latestLog: InstanceHealthLog | null;
  disks: Array<ClickhouseDiskSnapshot>;
  capacityPercent: number;
  worstDisk: ClickhouseDiskSnapshot;
}): Promise<void> {
  let latestLog: InstanceHealthLog | null = data.latestLog;
  const now: Date = OneUptimeDate.getCurrentDate();

  if (
    latestLog?.status === InstanceHealthLogStatus.Partial &&
    data.capacityPercent <= data.settings.pruningTargetPercent
  ) {
    await markWaitingLogComplete({
      log: latestLog,
      status: InstanceHealthLogStatus.Succeeded,
      capacityPercent: data.capacityPercent,
      message:
        `ClickHouse capacity reached ${data.capacityPercent.toFixed(2)}%, ` +
        `at or below the ${data.settings.pruningTargetPercent}% target after a partial pruning batch.`,
    });
    return;
  }

  let shouldContinueTowardTarget: boolean =
    data.capacityPercent > data.settings.pruningTargetPercent &&
    latestLog?.status === InstanceHealthLogStatus.Partial;

  if (latestLog?.status === InstanceHealthLogStatus.Running) {
    await recoverInterruptedPruningLog(
      latestLog,
      !data.settings.pruningEnabled,
    );
    return;
  }

  if (
    (latestLog?.status === InstanceHealthLogStatus.TargetUnreachable ||
      latestLog?.status === InstanceHealthLogStatus.Failed) &&
    latestLog.nextCheckAt &&
    latestLog.nextCheckAt.getTime() > now.getTime()
  ) {
    return;
  }

  if (latestLog?.status === InstanceHealthLogStatus.WaitingForReclaim) {
    let cancelAfterReclaim: boolean =
      latestLog.metadata?.["cancelAfterReclaim"] === true;

    if (!data.settings.pruningEnabled && !cancelAfterReclaim && latestLog.id) {
      latestLog.metadata = mergeMetadata(latestLog.metadata, {
        cancelAfterReclaim: true,
      });
      await updateInstanceHealthLog({
        id: latestLog.id,
        data: {
          metadata: latestLog.metadata,
          message:
            "Automatic pruning was disabled. Waiting for the already-issued batch to reclaim before cancelling this pruning cycle.",
        },
        props: {
          isRoot: true,
        },
      });
      cancelAfterReclaim = true;
    }

    if (
      latestLog.nextCheckAt &&
      latestLog.nextCheckAt.getTime() > now.getTime()
    ) {
      return;
    }

    if (await shouldKeepWaitingForReclaim(latestLog)) {
      return;
    }

    if (data.capacityPercent <= data.settings.pruningTargetPercent) {
      await markWaitingLogComplete({
        log: latestLog,
        status: InstanceHealthLogStatus.Succeeded,
        capacityPercent: data.capacityPercent,
        message:
          `ClickHouse reclaimed capacity after pruning. Current capacity is ` +
          `${data.capacityPercent.toFixed(2)}%, at or below the ` +
          `${data.settings.pruningTargetPercent}% target.`,
      });
      return;
    }

    await markWaitingLogComplete({
      log: latestLog,
      status: InstanceHealthLogStatus.Partial,
      capacityPercent: data.capacityPercent,
      message:
        `ClickHouse reclaimed some capacity after pruning, but remains at ` +
        `${data.capacityPercent.toFixed(2)}%, above the ` +
        `${data.settings.pruningTargetPercent}% target.`,
    });

    if (cancelAfterReclaim) {
      await createLog({
        eventType: InstanceHealthLogEventType.ClickHouseDataPruning,
        status: InstanceHealthLogStatus.Resolved,
        message:
          "The incomplete ClickHouse pruning cycle was cancelled after reclaim because automatic pruning was disabled.",
        completedAt: OneUptimeDate.getCurrentDate(),
        capacityAfterPercent: data.capacityPercent,
        thresholdPercent: data.settings.pruningThresholdPercent,
        targetPercent: data.settings.pruningTargetPercent,
        metadata: {
          resolutionReason: "PruningDisabled",
        },
      });
      return;
    }

    shouldContinueTowardTarget = true;
    latestLog = null;
  }

  if (
    !data.settings.pruningEnabled ||
    (!shouldContinueTowardTarget &&
      data.capacityPercent < data.settings.pruningThresholdPercent)
  ) {
    return;
  }

  if (
    data.settings.pruningTargetPercent >= data.settings.pruningThresholdPercent
  ) {
    logger.error(
      `${JOB_NAME}: Refusing to prune because the target must be below the threshold.`,
    );
    return;
  }

  let runningLog: InstanceHealthLog | null = null;
  const droppedPartitions: Array<ClickhousePlannedPartition> = [];
  let inFlightPartition: ClickhousePlannedPartition | null = null;

  try {
    const candidates: Array<ClickhousePartitionCandidate> =
      await getClickhousePrunablePartitions();
    const plan: ClickhousePruningPlan = buildClickhousePruningPlan({
      disks: data.disks,
      candidates,
      targetPercent: data.settings.pruningTargetPercent,
      maxPartitions: MAX_PARTITIONS_PER_BATCH,
    });

    if (plan.partitions.length === 0) {
      await createLog({
        eventType: InstanceHealthLogEventType.ClickHouseDataPruning,
        status: InstanceHealthLogStatus.TargetUnreachable,
        message:
          `ClickHouse capacity is ${data.capacityPercent.toFixed(2)}%, but no ` +
          "safe historical partition is available to prune. The newest partition of each table is protected.",
        completedAt: OneUptimeDate.getCurrentDate(),
        nextCheckAt: OneUptimeDate.getSomeMinutesAfter(
          RETRY_COOLDOWN_IN_MINUTES,
        ),
        capacityBeforePercent: data.capacityPercent,
        thresholdPercent: data.settings.pruningThresholdPercent,
        targetPercent: data.settings.pruningTargetPercent,
        metadata: {
          candidateCount: candidates.length,
          worstDisk: serializeForMetadata(data.worstDisk),
          plan: serializeForMetadata(plan),
        },
      });
      return;
    }

    runningLog = await createLog({
      eventType: InstanceHealthLogEventType.ClickHouseDataPruning,
      status: InstanceHealthLogStatus.Running,
      message:
        `Starting a bounded ClickHouse pruning batch of ${plan.partitions.length} ` +
        `partition(s) at ${data.capacityPercent.toFixed(2)}% capacity.`,
      capacityBeforePercent: data.capacityPercent,
      thresholdPercent: data.settings.pruningThresholdPercent,
      targetPercent: data.settings.pruningTargetPercent,
      estimatedFreedBytes: plan.estimatedFreedBytes,
      metadata: {
        maxPartitionsPerBatch: MAX_PARTITIONS_PER_BATCH,
        targetReachableInBatch: plan.targetReachable,
        projectedMaxUtilizationPercent: plan.projectedMaxUtilizationPercent,
        worstDisk: serializeForMetadata(data.worstDisk),
        partitions: serializeForMetadata(plan.partitions),
      },
    });

    for (const partition of plan.partitions) {
      /*
       * Mark the partition in-flight BEFORE issuing the DDL. An ON CLUSTER drop
       * is committed to Keeper before the client can see a result, so it goes on
       * to execute on every replica even when the client errors or times out.
       * The client cannot distinguish a pre-commit rejection from a post-commit
       * abort, so any error leaves this partition's outcome UNKNOWN. Recording
       * it only on success would let the batch report that nothing was dropped
       * while ClickHouse is deleting the data.
       */
      inFlightPartition = partition;
      await dropClickhousePartition({
        tableName: partition.tableName,
        partitionId: partition.partitionId,
      });
      inFlightPartition = null;
      droppedPartitions.push(partition);
    }

    if (!runningLog.id) {
      throw new Error("The running InstanceHealthLog has no id.");
    }

    const nextCheckAt: Date = OneUptimeDate.getSomeMinutesAfter(
      RECLAIM_CHECK_DELAY_IN_MINUTES,
    );

    await updateInstanceHealthLog({
      id: runningLog.id,
      data: {
        status: InstanceHealthLogStatus.WaitingForReclaim,
        message:
          `Dropped ${droppedPartitions.length} ClickHouse partition(s). ` +
          `Waiting until ${nextCheckAt.toISOString()} for inactive parts and filesystem space to be reclaimed.`,
        nextCheckAt,
        metadata: mergeMetadata(runningLog.metadata, {
          droppedPartitionCount: droppedPartitions.length,
          droppedPartitions: serializeForMetadata(droppedPartitions),
        }),
      },
      props: {
        isRoot: true,
      },
    });
  } catch (error) {
    const errorMessage: string = getErrorMessage(error);
    /*
     * The loop clears inFlightPartition only after a drop resolves, so a
     * non-null value here is a partition whose DDL was issued but whose outcome
     * this worker never learned. It must be reconciled against ClickHouse, not
     * assumed undone.
     */
    const unconfirmedPartitions: Array<ClickhousePlannedPartition> =
      inFlightPartition ? [inFlightPartition] : [];
    const issuedPartitionCount: number =
      droppedPartitions.length + unconfirmedPartitions.length;
    /*
     * Cadence keys on CONFIRMED drops, status on issued ones. A confirmed drop
     * means real reclaim is under way, so re-check soon. A batch whose only
     * issued drop is unconfirmed may have accomplished nothing: a pre-commit
     * rejection (ACCESS_DENIED, TABLE_IS_READ_ONLY) is indistinguishable from a
     * post-commit abort at the client, and an error that never clears would
     * otherwise re-issue destructive DDL every RECLAIM_CHECK_DELAY_IN_MINUTES
     * forever. Hold the long cooldown instead.
     */
    const nextCheckAt: Date = OneUptimeDate.getSomeMinutesAfter(
      droppedPartitions.length > 0
        ? RECLAIM_CHECK_DELAY_IN_MINUTES
        : RETRY_COOLDOWN_IN_MINUTES,
    );

    if (runningLog?.id) {
      await updateInstanceHealthLog({
        id: runningLog.id,
        data: {
          status:
            issuedPartitionCount > 0
              ? InstanceHealthLogStatus.WaitingForReclaim
              : InstanceHealthLogStatus.Failed,
          message: getFailedBatchMessage({
            droppedCount: droppedPartitions.length,
            unconfirmedCount: unconfirmedPartitions.length,
            errorMessage,
          }),
          completedAt:
            issuedPartitionCount > 0
              ? (null as unknown as Date)
              : OneUptimeDate.getCurrentDate(),
          nextCheckAt,
          metadata: mergeMetadata(runningLog.metadata, {
            error: errorMessage,
            droppedPartitionCount: droppedPartitions.length,
            droppedPartitions: serializeForMetadata(droppedPartitions),
            unconfirmedPartitionCount: unconfirmedPartitions.length,
            unconfirmedPartitions: serializeForMetadata(unconfirmedPartitions),
          }),
        },
        props: {
          isRoot: true,
        },
      });
    } else {
      await createLog({
        eventType: InstanceHealthLogEventType.ClickHouseDataPruning,
        status: InstanceHealthLogStatus.Failed,
        message: `ClickHouse pruning planning failed: ${errorMessage}`,
        completedAt: OneUptimeDate.getCurrentDate(),
        nextCheckAt,
        capacityBeforePercent: data.capacityPercent,
        thresholdPercent: data.settings.pruningThresholdPercent,
        targetPercent: data.settings.pruningTargetPercent,
        metadata: {
          error: errorMessage,
          worstDisk: serializeForMetadata(data.worstDisk),
        },
      });
    }

    logger.error(`${JOB_NAME}: ${errorMessage}`);
  }
}

export async function evaluateClickhouseCapacity(): Promise<void> {
  const settings: ClickhouseCapacitySettings = await getSettings();
  const latestPruningLog: InstanceHealthLog | null = await getLatestLog(
    InstanceHealthLogEventType.ClickHouseDataPruning,
  );

  if (
    !settings.pruningEnabled &&
    latestPruningLog?.status === InstanceHealthLogStatus.Partial
  ) {
    /*
     * A Partial row carries the X-to-Y hysteresis state. End that cycle
     * durably when pruning is disabled so re-enabling months later cannot
     * resume destructive work below the newly configured trigger.
     */
    await createLog({
      eventType: InstanceHealthLogEventType.ClickHouseDataPruning,
      status: InstanceHealthLogStatus.Resolved,
      message:
        "The incomplete ClickHouse pruning cycle was cancelled because automatic pruning was disabled.",
      completedAt: OneUptimeDate.getCurrentDate(),
      thresholdPercent: settings.pruningThresholdPercent,
      targetPercent: settings.pruningTargetPercent,
      metadata: {
        resolutionReason: "PruningDisabled",
      },
    });
  }

  const hasOutstandingPruningWork: boolean =
    latestPruningLog?.status === InstanceHealthLogStatus.Running ||
    latestPruningLog?.status === InstanceHealthLogStatus.WaitingForReclaim;

  if (!settings.pruningEnabled && !hasOutstandingPruningWork) {
    return;
  }

  const disks: Array<ClickhouseDiskSnapshot> =
    await getClickhouseDiskSnapshots();
  const capacityPercent: number | null = getMaxClickhouseDiskUtilization(disks);
  const worstDisk: ClickhouseDiskSnapshot | null = getWorstDisk(disks);

  if (capacityPercent === null || !worstDisk) {
    logger.debug(
      `${JOB_NAME}: No writable local ClickHouse disk was available for evaluation.`,
    );
    return;
  }

  await evaluatePruning({
    settings,
    latestLog: latestPruningLog,
    disks,
    capacityPercent,
    worstDisk,
  });
}

/*
 * Runs on every edition. Automatic pruning is a Community Edition feature: a
 * self-hosted instance whose ClickHouse disk fills stops ingesting telemetry
 * whatever edition it runs, so the safety net must not depend on the edition
 * or a license. It stays opt-in: the pruning toggle in the global config
 * defaults to off.
 */
export async function runEvaluateClickhouseCapacityWithLock(): Promise<void> {
  /*
   * This job used to carry its own copy of the advisory-lock helper. It was the
   * worst offender for the pattern described in InstanceHealthLock.ts: the
   * partition-drop loop issues `ON CLUSTER` DDL that blocks on distributed-DDL
   * acknowledgement from every replica, so the lock-holder transaction stayed
   * open for minutes at a time.
   */
  await runWithInstanceHealthLease({
    jobName: JOB_NAME,
    lockLabel: LEASE_KEY,
    leaseTtlInSeconds: INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
    run: evaluateClickhouseCapacity,
  });
}

RunCron(
  JOB_NAME,
  {
    schedule: EVERY_FIVE_MINUTE,
    runOnStartup: false,
    timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(
      INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
    ),
  },
  async (): Promise<void> => {
    try {
      await runEvaluateClickhouseCapacityWithLock();
    } catch (error) {
      logger.error(`${JOB_NAME}: ${getErrorMessage(error)}`);
      throw error;
    }
  },
);
