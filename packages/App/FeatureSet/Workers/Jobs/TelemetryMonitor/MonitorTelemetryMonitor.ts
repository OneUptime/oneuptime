import OneUptimeDate from "Common/Types/Date";
import InfrastructureResourceBinding from "Common/Server/Utils/Monitor/InfrastructureResourceBinding";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import MonitorService from "Common/Server/Services/MonitorService";
import OpenStackMachinesSeen from "Common/Server/Utils/OpenStack/OpenStackMachinesSeen";
import HostService from "Common/Server/Services/HostService";
import {
  HOST_ABSENCE_EXPECTED_WINDOW_MINUTES,
  buildAbsentEntitySeries,
  buildAbsentHostSeries,
  getEntityAbsenceGroupByKey,
  getHostAbsenceGroupByKey,
  monitorStepOptsIntoNoDataDetection,
  queriesScopeHostSubset,
} from "Common/Server/Utils/Monitor/HostAbsenceSeries";
import {
  INFRA_FLEET_STEP_META,
  InfraFleetStepMeta,
} from "Common/Types/Monitor/FleetMonitorScope";
import { DATABASE_SERVER_ID_SCOPE_ATTRIBUTE } from "Common/Types/Monitor/DatabaseAlertTemplates";
import DatabaseServerService from "Common/Server/Services/DatabaseServerService";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import {
  buildAbsentIoTDeviceSeries,
  getIoTDeviceAbsenceGroupByKey,
} from "Common/Server/Utils/Monitor/IoTDeviceAbsenceSeries";
import IoTDeviceCredentialService from "Common/Server/Services/IoTDeviceCredentialService";
import IoTFleetService from "Common/Server/Services/IoTFleetService";
import IoTFleet from "Common/Models/DatabaseModels/IoTFleet";
import logger, { LogAttributes } from "Common/Server/Utils/Logger";
import LazyPlatformResourceBreakdownLoader from "Common/Server/Utils/Monitor/LazyPlatformResourceBreakdownLoader";
import ExceptionMonitorTemplateExceptions from "Common/Server/Utils/Monitor/ExceptionMonitorTemplateExceptions";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import MonitorEvaluationClock from "Common/Server/Utils/Monitor/MonitorEvaluationClock";
import GroupedSeriesGone from "Common/Server/Utils/Monitor/GroupedSeriesGone";
import ReceivingCoverage, {
  TelemetryEvaluationPlan,
} from "Common/Server/Utils/Telemetry/ReceivingCoverage";
import TelemetryMonitorWindow from "Common/Utils/Monitor/TelemetryMonitorWindow";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorPauseState, {
  MONITOR_PAUSE_FLAGS_SELECT,
} from "Common/Utils/Monitor/MonitorPauseState";
import TelemetryMonitorSchedule from "Common/Server/Utils/Monitor/TelemetryMonitorSchedule";
import {
  TelemetryMonitorStamp,
  returnTelemetryMonitorsNotQueued,
  stampTelemetryMonitorsScheduled,
} from "Common/Server/Utils/Monitor/TelemetryMonitorStamps";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import LogMonitorResponse from "Common/Types/Monitor/LogMonitor/LogMonitorResponse";
import SecurityEventsMonitorResponse from "Common/Types/Monitor/SecurityEventsMonitor/SecurityEventsMonitorResponse";
import MonitorStepSecurityEventsMonitor, {
  MonitorStepSecurityEventsMonitorUtil,
} from "Common/Types/Monitor/MonitorStepSecurityEventsMonitor";
import SecurityEventService from "Common/Server/Services/SecurityEventService";
import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import MonitorStepLogMonitor, {
  MonitorStepLogMonitorUtil,
} from "Common/Types/Monitor/MonitorStepLogMonitor";
import BadDataException from "Common/Types/Exception/BadDataException";
import LogService, {
  LogAttributeGroupCountResult,
  LogAttributeGroupCount,
  LogUnresolvedAttributeGroupResult,
} from "Common/Server/Services/LogService";
import LogMonitorGroupResult from "Common/Types/Monitor/LogMonitor/LogMonitorGroupResult";
import { MaxEntitiesPerCriteria } from "Common/Server/Utils/Monitor/PerEntityCriteriaFanOut";
import Query from "Common/Server/Types/AnalyticsDatabase/Query";
import Log from "Common/Models/AnalyticsModels/Log";
import PositiveNumber from "Common/Types/PositiveNumber";
import JSONFunctions from "Common/Types/JSONFunctions";
import DatabaseQueryHelper from "Common/Server/Types/Database/QueryHelper";
import ObjectID from "Common/Types/ObjectID";
import TraceMonitorResponse from "Common/Types/Monitor/TraceMonitor/TraceMonitorResponse";
import LlmMonitorResponse, {
  LlmMonitorResponseUtil,
} from "Common/Types/Monitor/LlmMonitor/LlmMonitorResponse";
import MonitorStepLlmMonitor, {
  LlmBadAnswerRule,
  MonitorStepLlmMonitorUtil,
} from "Common/Types/Monitor/MonitorStepLlmMonitor";
import LlmConversationService, {
  LlmAnswerCounts,
} from "Common/Server/Services/LlmConversationService";
import MonitorStepTraceMonitor, {
  MonitorStepTraceMonitorUtil,
} from "Common/Types/Monitor/MonitorStepTraceMonitor";
import SpanService, {
  SpanAttributeGroup,
  SpanAttributeGroupCount,
  SpanAttributeGroupCountResult,
} from "Common/Server/Services/SpanService";
import Span from "Common/Models/AnalyticsModels/Span";
import {
  ExpectedTraceGroup,
  TRACE_GROUP_EXPECTED_LIMIT,
  TRACE_GROUP_EXPECTED_LOOKBACK_DAYS,
  TraceGroupBreakdown,
  TraceGroupContextLabel,
  TraceGroupExpectedCache,
  WindowTraceGroup,
  getTraceGroupContextAttributes,
  getTraceGroupContextLabels,
  mergeQuietGroups,
  toGroupContext,
  traceStepCountsQuietGroups,
} from "Common/Server/Utils/Monitor/TraceGroupAbsence";
import MetricMonitorResponse, {
  KubernetesResourceBreakdown,
  KubernetesAffectedResource,
  ProxmoxResourceBreakdown,
  OpenStackResourceBreakdown,
  ProxmoxAffectedResource,
  OpenStackAffectedResource,
  VMwareResourceBreakdown,
  VMwareAffectedResource,
  CephResourceBreakdown,
  CephAffectedResource,
  StorageArrayResourceBreakdown,
  StorageArrayAffectedResource,
  XcpNgResourceBreakdown,
  XcpNgAffectedResource,
  DockerSwarmResourceBreakdown,
  DockerSwarmAffectedResource,
  PlatformResourceBreakdownSource,
} from "Common/Types/Monitor/MetricMonitor/MetricMonitorResponse";
import PlatformResourceIdentity from "Common/Utils/Monitor/PlatformResourceIdentity";
import PlatformMetricUnitUtil from "Common/Utils/Monitor/PlatformMetricUnitUtil";
import MonitorStepMetricMonitor, {
  MonitorStepMetricMonitorUtil,
} from "Common/Types/Monitor/MonitorStepMetricMonitor";
import AggregationInterval from "Common/Types/BaseDatabase/AggregationInterval";
import MetricWholeWindow from "Common/Utils/Metrics/MetricWholeWindow";
import MetricLatestReading from "Common/Utils/Metrics/MetricLatestReading";
import TelemetryCheckWindow from "Common/Types/Monitor/TelemetryCheckWindow";
import RollingTime from "Common/Types/RollingTime/RollingTime";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import MetricService from "Common/Server/Services/MetricService";
import MetricTypeService from "Common/Server/Services/MetricTypeService";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import MetricsAggregationType from "Common/Types/Metrics/MetricsAggregationType";
import Dictionary from "Common/Types/Dictionary";
import MetricFormulaConfigData from "Common/Types/Metrics/MetricFormulaConfigData";
import MetricsViewConfig from "Common/Types/Metrics/MetricsViewConfig";
import MetricFormulaEvaluator from "Common/Utils/Metrics/MetricFormulaEvaluator";
import MetricZeroFill, {
  MetricZeroFillOptions,
} from "Common/Utils/Metrics/MetricZeroFill";
import MetricResultUnitConverter from "Common/Utils/Metrics/MetricResultUnitConverter";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import Metric from "Common/Models/AnalyticsModels/Metric";
import AggregatedModel from "Common/Types/BaseDatabase/AggregatedModel";
import MetricSeriesResult from "Common/Types/Monitor/MetricMonitor/MetricSeriesResult";
import MetricSeriesFingerprint, {
  MetricSeriesIdentity,
} from "Common/Utils/Metrics/MetricSeriesFingerprint";
import SlicedWork, { SlicedWorkSteps } from "Common/Utils/SlicedWork";
import EventLoop, { EventLoopBudget } from "Common/Server/Utils/EventLoop";
import MetricSeriesArrival from "Common/Types/Monitor/MetricMonitor/MetricSeriesArrival";
import ExceptionMonitorResponse from "Common/Types/Monitor/ExceptionMonitor/ExceptionMonitorResponse";
import MonitorStepExceptionMonitor, {
  MonitorStepExceptionMonitorUtil,
} from "Common/Types/Monitor/MonitorStepExceptionMonitor";
import ExceptionInstanceService from "Common/Server/Services/ExceptionInstanceService";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import ExceptionMonitorMeasureReader, {
  ExceptionMonitorMeasures,
} from "Common/Server/Utils/Monitor/ExceptionMonitorMeasures";
import ExceptionMonitorExclusion, {
  ExcludedExceptions,
} from "Common/Server/Utils/Monitor/ExceptionMonitorExclusion";
import IncludesNone from "Common/Types/BaseDatabase/IncludesNone";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import KubernetesFinishedPods, {
  POD_UID_ATTRIBUTE as FINISHED_POD_UID_ATTRIBUTE,
} from "Common/Server/Utils/Monitor/KubernetesFinishedPods";
import Includes from "Common/Types/BaseDatabase/Includes";
import MetricQueryServices from "Common/Utils/Metrics/MetricQueryServices";
import Wildcard from "Common/Types/BaseDatabase/Wildcard";
import ProfileMonitorResponse, {
  ProfileFunctionShareReading,
} from "Common/Types/Monitor/ProfileMonitor/ProfileMonitorResponse";
import ProfileMonitorShare from "Common/Server/Utils/Profile/ProfileMonitorShare";
import MonitorStepProfileMonitor, {
  MonitorStepProfileMonitorUtil,
} from "Common/Types/Monitor/MonitorStepProfileMonitor";
import ProfileService from "Common/Server/Services/ProfileService";
import Profile from "Common/Models/AnalyticsModels/Profile";
import MonitorStepKubernetesMonitor, {
  KubernetesResourceFilters,
  MonitorStepKubernetesMonitorUtil,
} from "Common/Types/Monitor/MonitorStepKubernetesMonitor";
import MonitorStepDockerMonitor, {
  DockerContainerFilters,
} from "Common/Types/Monitor/MonitorStepDockerMonitor";
import MonitorStepHostMonitor from "Common/Types/Monitor/MonitorStepHostMonitor";
import MonitorStepPodmanMonitor, {
  PodmanContainerFilters,
} from "Common/Types/Monitor/MonitorStepPodmanMonitor";
import MonitorStepProxmoxMonitor, {
  ProxmoxResourceFilters,
  ProxmoxResourceScope,
} from "Common/Types/Monitor/MonitorStepProxmoxMonitor";
import MonitorStepOpenStackMonitor, {
  OPENSTACK_CLOUD_RESOURCE_ATTRIBUTE,
  alignOpenStackSeriesLabels,
  getOpenStackFilterAttributes,
  getOpenStackGroupByKeysForMetric,
} from "Common/Types/Monitor/MonitorStepOpenStackMonitor";
import { OPENSTACK_ANCHOR_METRIC_ALIAS } from "Common/Types/Monitor/OpenStackAlertTemplates";
import MonitorStepVMwareMonitor from "Common/Types/Monitor/MonitorStepVMwareMonitor";
import MonitorStepCephMonitor, {
  CephResourceFilters,
} from "Common/Types/Monitor/MonitorStepCephMonitor";
import MonitorStepStorageArrayMonitor from "Common/Types/Monitor/MonitorStepStorageArrayMonitor";
import MonitorStepXcpNgMonitor from "Common/Types/Monitor/MonitorStepXcpNgMonitor";
import MonitorStepDockerSwarmMonitor, {
  DockerSwarmResourceFilters,
  MonitorStepDockerSwarmMonitorUtil,
  SWARM_TASK_SERVICE_ATTRIBUTE,
} from "Common/Types/Monitor/MonitorStepDockerSwarmMonitor";
import MonitorStepIoTMonitor, {
  IoTDeviceFilters,
  MonitorStepIoTMonitorUtil,
} from "Common/Types/Monitor/MonitorStepIoTMonitor";
import { escapeWildcards } from "Common/Types/BaseDatabase/WildcardPattern";
import {
  StorageArrayResourceFilterScopes,
  VMwareResourceFilterAttributeKeys,
  XCP_NG_POOL_RESOURCE_ATTRIBUTE,
  XcpNgResourceFilterAttributeKeys,
  applyStorageArrayResourceFilters,
  applyVMwareResourceFilters,
  applyXcpNgResourceFilters,
  getXcpNgStepPoolIdentifier,
} from "Common/Utils/Monitor/MonitorStepMetricQueries";
import { getKubernetesMetricByMetricName } from "Common/Types/Monitor/KubernetesMetricCatalog";
import { getProxmoxMetricByMetricName } from "Common/Types/Monitor/ProxmoxMetricCatalog";
import { getOpenStackMetricByMetricName } from "Common/Types/Monitor/OpenStackMetricCatalog";
import { getVMwareMetricByMetricName } from "Common/Types/Monitor/VMwareMetricCatalog";
import { getCephMetricByMetricName } from "Common/Types/Monitor/CephMetricCatalog";
import { getStorageArrayMetric } from "Common/Types/Monitor/StorageArrayMetricCatalog";
import { getXcpNgMetricByMetricName } from "Common/Types/Monitor/XcpNgMetricCatalog";
import { getDockerSwarmMetricByMetricName } from "Common/Types/Monitor/DockerSwarmMetricCatalog";
import { JSONObject } from "Common/Types/JSON";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import {
  KeysetPagesResult,
  forEachKeysetPage,
  forEachWithConcurrency,
} from "../../Utils/BatchedWork";
import CronRunReport from "../../Utils/CronRunReport";
import TelemetryQueueService, {
  TelemetryMonitorEvaluationJobData,
} from "../../../Telemetry/Services/Queue/TelemetryQueueService";
import {
  QueryArrivals,
  QueryArrivalsReads,
  getSlotArrivals,
  readQueryArrivals,
  stepJudgesFreshness,
} from "./MetricSeriesArrivals";
import { readResourceStillReporting } from "./ResourceStillReporting";
import { monitorPromQLMetric } from "./PromQLMetricMonitor";
import { getPromQLMonitorExpressionProblem } from "Common/Utils/PromQL/PromQLMonitorExpression";

/*
 * How a VMware, Storage Array or XCP-ng step's resource filters become
 * attribute equalities: shared with the dashboard's charts of a monitor's
 * metrics, so both read a step the same way. Re-exported for the worker's
 * tests.
 */
export {
  StorageArrayResourceFilterScopes,
  VMwareResourceFilterAttributeKeys,
  XCP_NG_POOL_RESOURCE_ATTRIBUTE,
  XcpNgResourceFilterAttributeKeys,
  applyStorageArrayResourceFilters,
  applyVMwareResourceFilters,
  applyXcpNgResourceFilters,
};

type TelemetryMonitorResponse =
  | LogMonitorResponse
  | SecurityEventsMonitorResponse
  | LlmMonitorResponse
  | TraceMonitorResponse
  | MetricMonitorResponse
  | ExceptionMonitorResponse
  | ProfileMonitorResponse;

/*
 * How many due telemetry monitors one page of the scheduler reads, and how
 * many of a step's evaluation jobs are queued at once.
 */
export const TELEMETRY_SCHEDULE_PAGE_SIZE: number = 500;
export const TELEMETRY_SCHEDULE_ENQUEUE_CONCURRENCY: number = 25;

/*
 * How often the scheduler runs (ScheduleTelemetryMonitorEvaluations,
 * EVERY_TEN_SECONDS): each run queues the evaluations due before the next
 * one, each at the moment it is due.
 */
export const TELEMETRY_SCHEDULE_TICK_MS: number = 10 * 1000;

/*
 * How long before the next run's tick a run stops queueing, so it has
 * finished and let go of its lock (CronLock) when the next run starts:
 * what is due in that last half second, the next run queues as it starts.
 */
export const TELEMETRY_SCHEDULE_DISPATCH_MARGIN_MS: number = 500;

/*
 * How close together due times are queued as one step: one UPDATE stamps a
 * step, and its jobs are queued together, at the latest due time in it -
 * never before any of them is due.
 */
export const TELEMETRY_SCHEDULE_DISPATCH_STEP_MS: number = 100;

/*
 * When a telemetry monitor is next due: its first run after `after`, at its
 * own moment of its interval (TelemetryMonitorSchedule) - the same moment
 * of every interval, on every replica and after every restart.
 */
export const getTelemetryMonitorNextMonitorAt: (data: {
  monitor: Monitor;
  after: Date;
}) => Date = (data: { monitor: Monitor; after: Date }): Date => {
  return TelemetryMonitorSchedule.getNextRunAt({
    monitorId: data.monitor.id!,
    monitoringInterval: data.monitor.monitoringInterval,
    after: data.after,
    /*
     * Same reading of the column as the probe scheduler uses, so a
     * telemetry monitor storing a human cadence ("5m") is not quietly
     * pinned to a 1-minute poll the way probe monitors were.
     */
    onUnreadable: (): void => {
      logger.error(
        `MonitorTelemetryMonitor: monitoringInterval "${data.monitor.monitoringInterval}" cannot be read as a schedule; falling back to a 1-minute cadence.`,
        {
          service: "workers",
          projectId: data.monitor.projectId?.toString(),
        },
      );
    },
  });
};

/*
 * Where a run that started at `runStartedAt` stops queueing: just before
 * the next run's tick. Never before the run started, so a run that starts
 * late still queues what is due by then.
 */
export const getTelemetryDispatchWindowEnd: (runStartedAt: Date) => Date = (
  runStartedAt: Date,
): Date => {
  const startedAtMs: number = runStartedAt.getTime();
  const nextTickMs: number =
    (Math.floor(startedAtMs / TELEMETRY_SCHEDULE_TICK_MS) + 1) *
    TELEMETRY_SCHEDULE_TICK_MS;

  return new Date(
    Math.max(startedAtMs, nextTickMs - TELEMETRY_SCHEDULE_DISPATCH_MARGIN_MS),
  );
};

// A due monitor, and when its evaluation is to be queued.
interface TelemetryDispatch {
  monitor: Monitor;
  /*
   * When its evaluation is queued: its next due time; the run's start for
   * one never scheduled, or due before the run started (the scheduler was
   * stopped, a run died, the queue refused its job).
   */
  queueAtMs: number;
  // Its next due time as it was read; null when it was never scheduled.
  nextMonitorAtMs: number | null;
}

/*
 * When a due monitor's evaluation was due (issue #11248): the end of the
 * window it judges, carried on its job, so the window is the same however
 * late the job runs and a monitor's windows follow on from one another
 * exactly. Also the time it is stamped against (still due by then) and made
 * due again at when the queue refuses its job.
 *
 *   - Its next due time, as it was read, while that is still its latest
 *     run: on time, or late by less than its interval - a run that died
 *     before queueing it, a job the queue refused (made due again at that
 *     time), a run that started late.
 *   - Otherwise the run's start (`queueAtMs`): a monitor never scheduled (a
 *     new one), or one whose runs went by while it was not checked (it was
 *     turned off, or the scheduler was stopped). Its check judges the window
 *     that ends as it is queued, and its next is at its own moment after
 *     that.
 *
 * `runAfterNextMonitorAtMs` is the run after its next due time
 * (getTelemetryMonitorNextMonitorAt), which says whether another has gone
 * by since.
 */
export const getTelemetryEvaluationDueAt: (data: {
  nextMonitorAtMs: number | null;
  queueAtMs: number;
  runAfterNextMonitorAtMs: number | null;
  dispatchedAt: Date;
}) => number = (data: {
  nextMonitorAtMs: number | null;
  queueAtMs: number;
  runAfterNextMonitorAtMs: number | null;
  dispatchedAt: Date;
}): number => {
  if (
    data.nextMonitorAtMs === null ||
    data.runAfterNextMonitorAtMs === null ||
    data.runAfterNextMonitorAtMs <= data.dispatchedAt.getTime()
  ) {
    return data.queueAtMs;
  }

  return data.nextMonitorAtMs;
};

/*
 * Waits until `atMs` on the wall clock (Date.now), or until the deadline
 * passes, whichever is first. Returns at once for a time already past.
 * Loops until Date.now() reaches `atMs` because Node's setTimeout schedules
 * on libuv's monotonic millisecond clock, which can wake up 1 ms before
 * Date.now() reaches `atMs` when the two clocks' sub-millisecond phases
 * differ (or NTP slews): dispatching 1 ms early would let
 * getTelemetryEvaluationWindowEnd clamp dueAt back by 1 ms and break
 * window tiling (#11248).
 */
const waitUntil: (data: {
  atMs: number;
  deadline: JobDeadline;
}) => Promise<void> = async (data: {
  atMs: number;
  deadline: JobDeadline;
}): Promise<void> => {
  while (!data.deadline.hasPassed()) {
    const waitMs: number = data.atMs - OneUptimeDate.getCurrentDate().getTime();

    if (waitMs <= 0) {
      return;
    }

    await new Promise<void>((resolve: () => void) => {
      let stopListening: () => void = (): void => {
        // Replaced once the deadline is listened to, below.
      };

      const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
        stopListening();
        resolve();
      }, waitMs);

      stopListening = data.deadline.onPassed((): void => {
        clearTimeout(timer);
        resolve();
      });
    });
  }
};

/*
 * Queues one step's evaluations: stamps its monitors (those another run
 * has queued since are left out), queues the evaluation of each one
 * stamped, and makes due again any whose job the queue refused. Those are
 * told to the run's report: the run ends as failed (#13052), and a queue
 * that refuses every evaluation is not a scheduler that runs fine.
 */
const dispatchTelemetryStep: (
  step: Array<TelemetryDispatch>,
  report: CronRunReport,
) => Promise<number> = async (
  step: Array<TelemetryDispatch>,
  report: CronRunReport,
): Promise<number> => {
  const dispatchedAt: Date = OneUptimeDate.getCurrentDate();

  const stamps: Map<string, TelemetryMonitorStamp> = new Map();

  for (const entry of step) {
    const runAfterNextMonitorAtMs: number | null =
      entry.nextMonitorAtMs === null
        ? null
        : getTelemetryMonitorNextMonitorAt({
            monitor: entry.monitor,
            after: new Date(entry.nextMonitorAtMs),
          }).getTime();

    const dueAtMs: number = getTelemetryEvaluationDueAt({
      nextMonitorAtMs: entry.nextMonitorAtMs,
      queueAtMs: entry.queueAtMs,
      runAfterNextMonitorAtMs: runAfterNextMonitorAtMs,
      dispatchedAt: dispatchedAt,
    });

    stamps.set(entry.monitor.id!.toString().toLowerCase(), {
      id: entry.monitor.id!,
      dueAt: new Date(dueAtMs),
      /*
       * The run after the one being queued, so the window it judges next
       * starts where this one ends - and never a time already past: when
       * that run has gone by, the run after now.
       */
      nextMonitorAt:
        dueAtMs === entry.nextMonitorAtMs && runAfterNextMonitorAtMs !== null
          ? new Date(runAfterNextMonitorAtMs)
          : getTelemetryMonitorNextMonitorAt({
              monitor: entry.monitor,
              after: new Date(Math.max(dispatchedAt.getTime(), dueAtMs)),
            }),
    });
  }

  const stamped: Set<string> = await stampTelemetryMonitorsScheduled({
    lastMonitorAt: dispatchedAt,
    monitors: Array.from(stamps.values()),
  });

  const toQueue: Array<TelemetryDispatch> = step.filter(
    (entry: TelemetryDispatch): boolean => {
      return stamped.has(entry.monitor.id!.toString().toLowerCase());
    },
  );

  const notQueued: Array<TelemetryMonitorStamp> = [];

  /*
   * Prefer BullMQ `addBulk` (1 Redis pipeline per page/step instead of 500
   * individual EVALSHA round-trips, #11746). Fall back to bounded per-monitor
   * enqueueing if `addBulk` is unavailable (e.g. partial unit test mocks) or
   * throws so individual monitors that succeed stay queued and only failed
   * ones are returned to due.
   */
  let bulkEnqueued: boolean = false;
  if (
    toQueue.length > 0 &&
    typeof TelemetryQueueService.addTelemetryMonitorEvaluationJobsBulk ===
      "function"
  ) {
    try {
      await TelemetryQueueService.addTelemetryMonitorEvaluationJobsBulk(
        toQueue.map((entry: TelemetryDispatch) => {
          return {
            monitorId: entry.monitor.id!,
            projectId: entry.monitor.projectId!,
            dueAt: stamps.get(entry.monitor.id!.toString().toLowerCase())!
              .dueAt,
          };
        }),
      );
      bulkEnqueued = true;
    } catch (error) {
      logger.error(
        `Bulk enqueue failed for ${toQueue.length} telemetry monitor evaluations; falling back to per-monitor enqueue.`,
        { service: "workers" },
      );
      logger.error(error, { service: "workers" });
    }
  }

  if (!bulkEnqueued) {
    // The evaluation job skips a monitor without steps (see the select below).
    await forEachWithConcurrency<TelemetryDispatch>({
      items: toQueue,
      concurrency: TELEMETRY_SCHEDULE_ENQUEUE_CONCURRENCY,
      report: report,
      what: "telemetry monitor evaluations to queue",
      work: (entry: TelemetryDispatch): Promise<void> => {
        return TelemetryQueueService.addTelemetryMonitorEvaluationJob({
          monitorId: entry.monitor.id!,
          projectId: entry.monitor.projectId!,
          // The end of the window it judges, however late it runs.
          dueAt: stamps.get(entry.monitor.id!.toString().toLowerCase())!.dueAt,
        });
      },
      onError: (entry: TelemetryDispatch, error: unknown): void => {
        const attrs: LogAttributes = {
          projectId: entry.monitor.projectId?.toString(),
        };
        logger.error(
          `Error while enqueueing telemetry monitor evaluation: ${entry.monitor.id?.toString()}`,
          attrs,
        );
        logger.error(error, attrs);

        const stamp: TelemetryMonitorStamp | undefined = stamps.get(
          entry.monitor.id!.toString().toLowerCase(),
        );

        if (stamp) {
          notQueued.push(stamp);
        }
      },
    });
  }

  if (notQueued.length > 0) {
    try {
      await returnTelemetryMonitorsNotQueued(notQueued);
    } catch (error) {
      logger.error(
        `Could not make ${notQueued.length} telemetry monitors due again after their evaluations could not be queued; each is evaluated at its next due time.`,
        { service: "workers" },
      );
      logger.error(error, { service: "workers" });
    }
  }

  return toQueue.length - notQueued.length;
};

/*
 * THE TELEMETRY MONITOR SCHEDULER, every 10 seconds: every telemetry
 * monitor due before the next run has its evaluation queued
 * (processTelemetryMonitorEvaluationFromQueue) at the moment it is due -
 * its own moment of its interval (TelemetryMonitorSchedule), so the
 * evaluations of an installation start spread over each minute instead of
 * all in its first seconds (issue #11060) - and is stamped with when it is
 * next due as it is queued. The job carries when the evaluation was due
 * (getTelemetryEvaluationDueAt): the end of the window it judges, however
 * late it runs (issue #11248).
 *
 * The due monitors are read a page at a time, in _id order
 * (forEachKeysetPage), then queued in the order they are due, a step at a
 * time (TELEMETRY_SCHEDULE_DISPATCH_STEP_MS): each step stamped with one
 * UPDATE and its jobs queued a few at a time, at the latest due time in it.
 * A monitor never scheduled, or due before the run started, is queued at
 * once. The run stops before the next run's tick, and at its deadline: the
 * monitors it did not reach are still due, and the next run starts with
 * them.
 *
 * Nothing waits in the queue for its time: a job is added when its
 * evaluation is due, so the queue's backlog - which KEDA scales workers on
 * and which says how far behind ingest is (TelemetryIngestBacklog) - holds
 * no evaluation that is merely waiting for its moment.
 */
export const enqueueDueTelemetryMonitorEvaluationJobs: (
  deadline?: JobDeadline,
  report?: CronRunReport,
) => Promise<void> = async (
  deadline: JobDeadline = JobDeadline.none(),
  report: CronRunReport = new CronRunReport(),
): Promise<void> => {
  logger.debug("Checking TelemetryMonitor:MonitorTelemetryMonitor", {
    service: "workers",
  });

  const runStartedAt: Date = OneUptimeDate.getCurrentDate();
  const dispatchUntil: Date = getTelemetryDispatchWindowEnd(runStartedAt);
  /*
   * Future-due monitors within this 10-second tick window (queueAtMs > now)
   * are buffered so they still fire in chronological spread order (#11060).
   * Monitors already due / overdue / never scheduled (queueAtMs <= now) are
   * stream-stamped and bulk-dispatched per 500-row page as each page is read
   * — eliminating the livelock cliff where a large backlog hit the job
   * deadline during scanning and queued zero monitors (#11746).
   */
  const upcomingDue: Array<TelemetryDispatch> = [];
  let totalDueRead: number = 0;
  let queued: number = 0;
  let steps: number = 0;

  const result: KeysetPagesResult = await forEachKeysetPage<Monitor>({
    jobName: "TelemetryMonitor:MonitorTelemetryMonitor",
    pageSize: TELEMETRY_SCHEDULE_PAGE_SIZE,
    deadline: deadline,
    getId: (monitor: Monitor): ObjectID | null => {
      return monitor.id;
    },
    readPage: (afterId: ObjectID | null): Promise<Array<Monitor>> => {
      return MonitorService.findBy({
        query: {
          ...MonitorService.getEnabledMonitorQuery(),

          monitorType: DatabaseQueryHelper.any(
            MonitorTypeHelper.getTelemetryMonitorTypes(),
          ),
          // Due before this run stops queueing, or never scheduled.
          telemetryMonitorNextMonitorAt:
            DatabaseQueryHelper.lessThanEqualToOrNull(dispatchUntil),
          /*
           * Not a project a master admin blocked: its monitors wait, due,
           * until it is unblocked (MonitorResource refuses any that slip
           * through).
           */
          project: {
            isBlocked: false,
          },
          ...(afterId ? { _id: DatabaseQueryHelper.greaterThan(afterId) } : {}),
        },
        props: {
          isRoot: true,
        },
        /*
         * What scheduling needs, and not the monitor's steps. The sweep used
         * to read every due monitor's monitorSteps - its whole JSON from
         * Postgres, and 25 to 35 microseconds to turn into a MonitorSteps
         * each - every minute, only to leave a monitor without steps
         * unqueued, and the evaluation job reads the same steps again and
         * skips such a monitor itself
         * (processTelemetryMonitorEvaluationFromQueue). So every due monitor
         * is queued, and a monitor without steps (made through the API
         * without any, as the Dashboard never makes one) costs one job an
         * interval that ends at its first check.
         */
        select: {
          _id: true,
          monitoringInterval: true,
          monitorType: true,
          projectId: true,
          telemetryMonitorNextMonitorAt: true,
        },
        sort: {
          _id: SortOrder.Ascending,
        },
        skip: 0,
        limit: TELEMETRY_SCHEDULE_PAGE_SIZE,
      });
    },
    onPage: async (telemetryMonitors: Array<Monitor>): Promise<void> => {
      /*
       * If the deadline passed while this page was being read from Postgres,
       * another run may already hold the scheduler lock — stop before stamping.
       */
      if (deadline.hasPassed()) {
        return;
      }

      const pageNowMs: number = OneUptimeDate.getCurrentDate().getTime();
      const readyNow: Array<TelemetryDispatch> = [];

      for (const monitor of telemetryMonitors) {
        const nextMonitorAtMs: number = monitor.telemetryMonitorNextMonitorAt
          ? new Date(monitor.telemetryMonitorNextMonitorAt).getTime()
          : Number.NaN;

        const entry: TelemetryDispatch = {
          monitor: monitor,
          queueAtMs: Number.isFinite(nextMonitorAtMs)
            ? Math.max(nextMonitorAtMs, runStartedAt.getTime())
            : runStartedAt.getTime(),
          nextMonitorAtMs: Number.isFinite(nextMonitorAtMs)
            ? nextMonitorAtMs
            : null,
        };

        totalDueRead++;

        if (entry.queueAtMs <= pageNowMs) {
          readyNow.push(entry);
        } else {
          upcomingDue.push(entry);
        }
      }

      if (readyNow.length > 0) {
        readyNow.sort((a: TelemetryDispatch, b: TelemetryDispatch): number => {
          return a.queueAtMs - b.queueAtMs;
        });
        queued += await dispatchTelemetryStep(readyNow, report);
        steps++;
      }
    },
  });

  // A run whose deadline passed may have lost its lock to another: it stops.
  if (result.stoppedAtDeadline || deadline.hasPassed()) {
    logger.debug(
      `Stream-queued ${queued} of ${totalDueRead} due telemetry monitors across ${steps} steps (${result.pages} pages read) before stopping at the job's deadline.`,
      { service: "workers" },
    );
    return;
  }

  upcomingDue.sort((a: TelemetryDispatch, b: TelemetryDispatch): number => {
    return a.queueAtMs - b.queueAtMs;
  });

  let index: number = 0;

  while (index < upcomingDue.length) {
    const stepStartsAtMs: number = upcomingDue[index]!.queueAtMs;
    const step: Array<TelemetryDispatch> = [];

    /*
     * At most a page of monitors a step, so a step's UPDATE stays the size
     * of a page's however many are due at once (a run after the scheduler
     * was stopped, the first run after an upgrade).
     */
    while (
      index < upcomingDue.length &&
      step.length < TELEMETRY_SCHEDULE_PAGE_SIZE &&
      upcomingDue[index]!.queueAtMs <
        stepStartsAtMs + TELEMETRY_SCHEDULE_DISPATCH_STEP_MS
    ) {
      step.push(upcomingDue[index]!);
      index++;
    }

    // Never before any monitor of the step is due.
    await waitUntil({
      atMs: step[step.length - 1]!.queueAtMs,
      deadline: deadline,
    });

    if (deadline.hasPassed()) {
      break;
    }

    queued += await dispatchTelemetryStep(step, report);
    steps++;
  }

  logger.debug(
    `Queued ${queued} of ${totalDueRead} due telemetry monitor evaluations in ${steps} steps (read in ${result.pages} pages)${
      deadline.hasPassed() ? ", stopped at the job's deadline" : ""
    }`,
    { service: "workers" },
  );
};

/*
 * Where a queued check's window ends (issue #11248): when the check was due,
 * as the scheduler carried it on the job, however late the job runs - its
 * workers were busy, the queue refused it and the next run queued it, it
 * failed and was tried again - so a monitor's windows follow on from one
 * another exactly. Never later than now: a due time to come is another
 * server's clock running ahead.
 *
 * A job queued before the due time was carried has none: its window ends
 * when it was queued (queuedAt), which the scheduler does at the moment the
 * check is due (#11060), and a job with neither ends now, as every check
 * once did. A date that cannot be read is not one.
 */
export const getTelemetryEvaluationWindowEnd: (data: {
  job: TelemetryMonitorEvaluationJobData;
  now: Date;
}) => Date = (data: {
  job: TelemetryMonitorEvaluationJobData;
  now: Date;
}): Date => {
  for (const value of [data.job.dueAt, data.job.queuedAt]) {
    const atMs: number =
      value === undefined || value === null || value === ""
        ? Number.NaN
        : new Date(value).getTime();

    if (Number.isFinite(atMs) && atMs > 0) {
      return new Date(Math.min(atMs, data.now.getTime()));
    }
  }

  return data.now;
};

/*
 * Resolves a safe MetricsViewConfig for any metric-backed monitor step.
 * Persisted step JSON is not schema-checked, so a step written by the API,
 * Terraform, or an older build can carry a config whose `metricViewConfig`
 * or `queryConfigs` is missing or null. Normalizing here prevents uncaught
 * TypeErrors inside every metric-backed evaluator.
 */
const getNormalizedMetricViewConfig: (
  metricViewConfig: MetricsViewConfig | undefined | null,
) => MetricsViewConfig = (
  metricViewConfig: MetricsViewConfig | undefined | null,
): MetricsViewConfig => {
  if (
    metricViewConfig &&
    Array.isArray(metricViewConfig.queryConfigs) &&
    Array.isArray(metricViewConfig.formulaConfigs) &&
    metricViewConfig.queryConfigs.every(Boolean) &&
    metricViewConfig.formulaConfigs.every(Boolean)
  ) {
    return metricViewConfig;
  }

  return {
    queryConfigs: Array.isArray(metricViewConfig?.queryConfigs)
      ? metricViewConfig.queryConfigs.filter(
          (
            queryConfig: MetricQueryConfigData | null | undefined,
          ): queryConfig is MetricQueryConfigData => {
            return Boolean(queryConfig);
          },
        )
      : [],
    formulaConfigs: Array.isArray(metricViewConfig?.formulaConfigs)
      ? metricViewConfig.formulaConfigs.filter(
          (
            formulaConfig: MetricFormulaConfigData | null | undefined,
          ): formulaConfig is MetricFormulaConfigData => {
            return Boolean(formulaConfig);
          },
        )
      : [],
  };
};

/*
 * Checks whether a telemetry monitor step has a permanently un-evaluable
 * configuration problem — e.g. a metric-backed monitor saved without its
 * type-specific sub-config (issue #13009), or a PromQL step saved with an
 * empty or unparseable expression. Signal types with meaningful default
 * queries (Logs, Traces, Exceptions, Profiles, SecurityEvents, Llm) fall back
 * to their defaults inside their evaluators and always return null here.
 *
 * Used by processTelemetryMonitorEvaluationFromQueue to skip cleanly instead
 * of throwing, retrying 3 times every evaluation cycle, and filling the
 * TelemetryMonitorEvaluation failed queue with unrecoverable errors.
 */
export const getTelemetryMonitorStepConfigProblem: (data: {
  monitorType: MonitorType;
  monitorStep: MonitorStep;
}) => string | null = (data: {
  monitorType: MonitorType;
  monitorStep: MonitorStep;
}): string | null => {
  const stepData: MonitorStep["data"] = data.monitorStep.data;

  switch (data.monitorType) {
    case MonitorType.Logs:
    case MonitorType.SecurityEvents:
    case MonitorType.Llm:
    case MonitorType.Traces:
    case MonitorType.Exceptions:
    case MonitorType.Profiles:
      return null;
    case MonitorType.Metrics: {
      const metricMonitorConfig: MonitorStepMetricMonitor | undefined =
        stepData?.metricMonitor;

      if (!metricMonitorConfig) {
        return "Metric config is missing";
      }

      if (MonitorStepMetricMonitorUtil.isPromQL(metricMonitorConfig)) {
        return getPromQLMonitorExpressionProblem(
          MonitorStepMetricMonitorUtil.getPromQLQuery(metricMonitorConfig),
        );
      }

      return null;
    }
    case MonitorType.Kubernetes:
      return stepData?.kubernetesMonitor
        ? null
        : "Kubernetes monitor config is missing";
    case MonitorType.Docker:
      return stepData?.dockerMonitor
        ? null
        : "Docker monitor config is missing";
    case MonitorType.Host:
      return stepData?.hostMonitor ? null : "Host monitor config is missing";
    case MonitorType.Podman:
      return stepData?.podmanMonitor
        ? null
        : "Podman monitor config is missing";
    case MonitorType.Proxmox:
      return stepData?.proxmoxMonitor
        ? null
        : "Proxmox monitor config is missing";
    case MonitorType.OpenStack:
      return stepData?.openstackMonitor
        ? null
        : "OpenStack monitor config is missing";
    case MonitorType.VMware:
      return stepData?.vmwareMonitor
        ? null
        : "VMware monitor config is missing";
    case MonitorType.XcpNg:
      return stepData?.xcpNgMonitor
        ? null
        : "This XCP-ng monitor step has no XCP-ng settings. Edit the monitor and pick its XCP-ng pool.";
    case MonitorType.IoTDevice:
      return stepData?.iotMonitor ? null : "IoT monitor config is missing";
    case MonitorType.DockerSwarm:
      return stepData?.dockerSwarmMonitor
        ? null
        : "Docker Swarm monitor config is missing";
    case MonitorType.Ceph:
      return stepData?.cephMonitor ? null : "Ceph monitor config is missing";
    case MonitorType.StorageArray:
      return stepData?.storageArrayMonitor
        ? null
        : "Storage Array monitor config is missing";
    default:
      return "Monitor type is not supported";
  }
};

export const processTelemetryMonitorEvaluationFromQueue: (
  data: TelemetryMonitorEvaluationJobData,
) => Promise<void> = async (
  data: TelemetryMonitorEvaluationJobData,
): Promise<void> => {
  /*
   * The evaluation begins with its reads, which come before
   * monitorResource: its log entry's time counts them (#10317).
   */
  const evaluationStartedAtMs: number = MonitorEvaluationClock.now();
  const monitorId: ObjectID = new ObjectID(data.monitorId);
  const monitor: Monitor | null = await MonitorService.findOneById({
    id: monitorId,
    select: {
      _id: true,
      monitorSteps: true,
      monitorType: true,
      projectId: true,
      ...MONITOR_PAUSE_FLAGS_SELECT,
    },
    props: {
      isRoot: true,
    },
  });

  if (!monitor || !monitor.id) {
    logger.debug(`Telemetry monitor ${data.monitorId} not found. Skipping.`);
    return;
  }

  // Archived or disabled since the job was queued.
  if (MonitorPauseState.isPaused(monitor)) {
    logger.debug(
      `Telemetry monitor ${data.monitorId} is archived or disabled. Skipping evaluation.`,
    );
    return;
  }

  if (!monitor.projectId) {
    logger.warn(
      `Telemetry monitor ${data.monitorId} has no projectId. Skipping evaluation.`,
      {
        service: "workers",
        monitorId: monitor.id.toString(),
      },
    );
    return;
  }

  // Monitor type changed to a non-telemetry type (or is missing) since the job was queued.
  if (
    !monitor.monitorType ||
    !MonitorTypeHelper.isTelemetryMonitor(monitor.monitorType)
  ) {
    logger.debug(
      `Telemetry monitor ${data.monitorId} has unsupported telemetry monitor type "${String(monitor.monitorType)}". Skipping evaluation.`,
      {
        service: "workers",
        projectId: monitor.projectId.toString(),
        monitorId: monitor.id.toString(),
      },
    );
    return;
  }

  const firstStep: MonitorStep | undefined =
    monitor.monitorSteps?.data?.monitorStepsInstanceArray?.[0];

  if (!firstStep || !firstStep.data) {
    logger.debug(`Telemetry monitor ${data.monitorId} has no steps. Skipping.`);
    return;
  }

  /*
   * A metric-backed monitor saved without its type-specific sub-config (or
   * a PromQL monitor saved with an empty/unparseable expression) has nothing
   * valid to evaluate. Throwing here would fail the BullMQ job, retry it 3
   * times every interval, and fill the TelemetryMonitorEvaluation failed
   * queue indefinitely (issue #13009). Skip cleanly and leave the monitor's
   * status and open records untouched until the monitor is configured.
   */
  const configProblem: string | null = getTelemetryMonitorStepConfigProblem({
    monitorType: monitor.monitorType,
    monitorStep: firstStep,
  });

  if (configProblem) {
    logger.warn(
      `Telemetry monitor ${data.monitorId} (${monitor.monitorType}) cannot be evaluated: ${configProblem}. Skipping evaluation until the monitor is configured.`,
      {
        service: "workers",
        projectId: monitor.projectId.toString(),
        monitorId: monitor.id.toString(),
      },
    );
    return;
  }

  /*
   * An infrastructure step is evaluated on its resource's current value: a
   * renamed cluster or vCenter, or a host whose host name was corrected,
   * keeps its monitor (InfrastructureResourceBinding).
   */
  const monitorStep: MonitorStep =
    await InfrastructureResourceBinding.resolveForEvaluation({
      projectId: monitor.projectId,
      monitorType: monitor.monitorType,
      monitorStep: firstStep,
    });

  /*
   * The window this check judges ends when it was due, however late it runs
   * (issue #11248): its windows follow on from one another exactly.
   *
   * OneUptime's own downtime is never a resource's silence (issue #2825).
   * While the window this check judges holds time OneUptime was not
   * receiving - it was restarting, upgrading or its datastores were
   * unreachable, or it had only just come back - the check waits: no status
   * change, nothing opened, nothing resolved. While the ingest queue is more
   * than a minute behind the window's end, the window ends where the queue
   * is, so the check judges data that has been read rather than data still
   * waiting to be.
   */
  const windowInMs: number = TelemetryMonitorWindow.getWindowInMs({
    monitorType: monitor.monitorType!,
    monitorStep,
  });

  const plan: TelemetryEvaluationPlan =
    await ReceivingCoverage.planTelemetryEvaluation({
      windowInMs: windowInMs,
      windowEndsAt: getTelemetryEvaluationWindowEnd({
        job: data,
        now: OneUptimeDate.getCurrentDate(),
      }),
    });

  if (!plan.evaluate) {
    logger.debug(
      `Telemetry monitor ${data.monitorId} waits: its window holds time this instance was not receiving data (${plan.deferredBecause}).`,
      {
        service: "workers",
        projectId: monitor.projectId?.toString(),
      },
    );
    return;
  }

  const response: TelemetryMonitorResponse = await monitorTelemetryMonitor({
    monitorStep,
    monitorType: monitor.monitorType!,
    monitorId: monitor.id,
    projectId: monitor.projectId!,
    evaluateUntil: plan.evaluateUntil,
    /*
     * Defer raw ClickHouse `scanAffectedResources` reads until a criterion
     * actually breaches and needs incident/alert decoration (#11746).
     */
    lazyAffectedResources: true,
  });

  /*
   * A grouped check with no series cannot say by itself whether every series
   * is gone or nothing arrived at all, and a criteria that counts a missing
   * series as zero matches only on the first (GroupedSeriesGone). The
   * resource's heartbeat over the same window tells them apart.
   */
  if (
    GroupedSeriesGone.needsResourceReport({
      monitorType: monitor.monitorType,
      monitorStep,
      dataToProcess: response,
    })
  ) {
    const metricResponse: MetricMonitorResponse =
      response as MetricMonitorResponse;

    metricResponse.resourceStillReporting = await readResourceStillReporting({
      monitorStep,
      projectId: monitor.projectId!,
      startAndEndDate: metricResponse.startAndEndDate,
    });
  }

  /*
   * Its log entry and the root cause of what it opens say which window it
   * judged, and that it held its start and not its end, as every read of
   * the check did (TelemetryCheckWindow, #11334).
   */
  const judgedWindow: InBetween<Date> = TelemetryCheckWindow.from(
    new Date(plan.evaluateUntil.getTime() - Math.max(0, windowInMs)),
    plan.evaluateUntil,
  );

  await MonitorResourceUtil.monitorResource(response, {
    evaluationStartedAtMs: evaluationStartedAtMs,
    judgedWindow: {
      startsAt: judgedWindow.startValue,
      endsAt: judgedWindow.endValue,
      includesEnd: judgedWindow.includesEnd,
    },
  });
};

type MonitorTelemetryMonitorFunction = (data: {
  monitorStep: MonitorStep;
  monitorType: MonitorType;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}) => Promise<TelemetryMonitorResponse>;

/**
 * The metric name each query config reads, in query order. Queries
 * without one are skipped.
 */
const getQueryMetricNames: (
  queryConfigs: Array<MetricQueryConfigData>,
) => Array<string> = (
  queryConfigs: Array<MetricQueryConfigData>,
): Array<string> => {
  const names: Array<string> = [];

  for (const queryConfig of queryConfigs) {
    const name: string | undefined =
      queryConfig.metricQueryData?.filterData?.metricName?.toString();

    if (name) {
      names.push(name);
    }
  }

  return names;
};

/*
 * What the metric catalog (MetricType) says of the metrics a step's queries
 * read: each one's native unit, as reported by OpenTelemetry - a
 * lowercase-keyed map so lookups are case-insensitive - and the catalog
 * entries themselves, whose counter semantics say how the step's formulas
 * read a query with no point in a step (getFormulaZeroFill).
 */
interface QueryMetricCatalog {
  nativeUnitsByMetricName: Map<string, string>;
  metricTypes: Array<MetricType>;
}

/**
 * Fetch the catalog entry of each metric name a query config references:
 * one read for the units and the counter semantics both.
 */
const loadQueryMetricCatalog: (input: {
  queryConfigs: Array<MetricQueryConfigData>;
  projectId: ObjectID;
}) => Promise<QueryMetricCatalog> = async (input: {
  queryConfigs: Array<MetricQueryConfigData>;
  projectId: ObjectID;
}): Promise<QueryMetricCatalog> => {
  const names: Set<string> = new Set<string>(
    getQueryMetricNames(input.queryConfigs),
  );

  if (names.size === 0) {
    return {
      nativeUnitsByMetricName: new Map<string, string>(),
      metricTypes: [],
    };
  }

  const metricTypes: Array<MetricType> =
    typeof MetricTypeService.getCatalogByNames === "function"
      ? await MetricTypeService.getCatalogByNames({
          projectId: input.projectId,
          names: Array.from(names),
        })
      : await MetricTypeService.findBy({
          query: {
            projectId: input.projectId,
            name: DatabaseQueryHelper.any(Array.from(names)),
          },
          select: {
            name: true,
            unit: true,
            isMonotonic: true,
            aggregationTemporality: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

  const unitsByName: Map<string, string> = new Map<string, string>();
  for (const metricType of metricTypes) {
    if (metricType.name && metricType.unit) {
      unitsByName.set(metricType.name.toLowerCase(), metricType.unit);
    }
  }

  return {
    nativeUnitsByMetricName: unitsByName,
    metricTypes: metricTypes,
  };
};

/*
 * How a step's formulas read a query with no point in a step
 * (MetricZeroFill): a query counting what happened is 0 there, in a step
 * that has been over for a minute by the end of the window - which is where
 * the ingest queue is while it is behind (ReceivingCoverage). Its steps are
 * the ones the read cut the window into: a minute each up to three hours,
 * or the whole window for a step read as one value, which ends at the
 * window's end and so is never read as 0 - its ungrouped counts already are
 * (MetricWholeWindow).
 */
export const getFormulaZeroFill: (input: {
  metricTypes: Array<MetricType>;
  startAndEndDate: InBetween<Date>;
  aggregatesWholeWindow?: boolean | undefined;
}) => MetricZeroFillOptions = (input: {
  metricTypes: Array<MetricType>;
  startAndEndDate: InBetween<Date>;
  aggregatesWholeWindow?: boolean | undefined;
}): MetricZeroFillOptions => {
  const endDate: Date =
    (input.startAndEndDate?.endValue as Date) || OneUptimeDate.getCurrentDate();
  const startDate: Date =
    (input.startAndEndDate?.startValue as Date) || endDate;

  return MetricZeroFill.getOptions({
    metricTypes: input.metricTypes.map((metricType: MetricType) => {
      return {
        name: metricType.name,
        isMonotonic: metricType.isMonotonic,
        aggregationTemporality: metricType.aggregationTemporality,
      };
    }),
    window: { startDate: startDate, endDate: endDate },
    // The steps the read cut: the window decides them, as it did the read's.
    readsWholeWindow: input.aggregatesWholeWindow,
    readAt: endDate,
  });
};

/**
 * The unit map a monitor hands the criteria evaluator as
 * `nativeUnitsByMetricName`: the unit each query's stored values are in,
 * keyed by lowercased metric name.
 *
 * Kept apart from `declaredUnitsByMetricName` on purpose. The declared
 * (MetricType) map is what MetricResultUnitConverter converts query
 * results FROM when a query sets a legendUnit, and must stay exactly that.
 * This map only answers "what unit is a query WITHOUT a legendUnit in",
 * and for a platform monitor its catalog answers that better than the
 * exporter does: docker_stats declares container.cpu.utilization as "1"
 * but sends 0–100, and kubeletstats declares k8s.node.cpu.utilization as
 * "1" but sends cores. A generic Metrics monitor has no catalog
 * (platform null) and gets the declared units back unchanged.
 *
 * A plain dictionary rather than the Map, so it survives the JSON
 * boundaries the response crosses (queue payloads, persisted evaluation
 * data).
 */
const buildNativeUnitsByMetricName: (input: {
  monitorType: MonitorType;
  queryConfigs: Array<MetricQueryConfigData>;
  declaredUnitsByMetricName: Map<string, string>;
}) => Dictionary<string> = (input: {
  monitorType: MonitorType;
  queryConfigs: Array<MetricQueryConfigData>;
  declaredUnitsByMetricName: Map<string, string>;
}): Dictionary<string> => {
  return PlatformMetricUnitUtil.buildUnitsByMetricName({
    platform: PlatformMetricUnitUtil.getPlatformForMonitorType(
      input.monitorType,
    ),
    metricNames: getQueryMetricNames(input.queryConfigs),
    declaredUnitsByMetricName: input.declaredUnitsByMetricName,
    attributesByMetricName: getQueryAttributesByMetricName(input.queryConfigs),
  });
};

/**
 * Each queried metric's attribute filters, keyed by lowercased metric name
 * (the first query wins when two filter one name). The storage array
 * catalog needs them to name a unit: Pure puts several quantities on one
 * metric name and tells them apart by a label. Every other catalog ignores
 * them.
 */
const getQueryAttributesByMetricName: (
  queryConfigs: Array<MetricQueryConfigData>,
) => Map<string, Dictionary<unknown>> = (
  queryConfigs: Array<MetricQueryConfigData>,
): Map<string, Dictionary<unknown>> => {
  const attributesByMetricName: Map<string, Dictionary<unknown>> = new Map<
    string,
    Dictionary<unknown>
  >();

  for (const queryConfig of queryConfigs) {
    const name: string | undefined =
      queryConfig.metricQueryData?.filterData?.metricName?.toString();
    const attributes: unknown =
      queryConfig.metricQueryData?.filterData?.attributes;

    if (
      !name ||
      attributesByMetricName.has(name.toLowerCase()) ||
      !attributes ||
      typeof attributes !== "object"
    ) {
      continue;
    }

    attributesByMetricName.set(
      name.toLowerCase(),
      attributes as Dictionary<unknown>,
    );
  }

  return attributesByMetricName;
};

// What a query was read with, as the response says it.
const getReadAttributes: (
  query: Query<Metric>,
) => Dictionary<unknown> | undefined = (
  query: Query<Metric>,
): Dictionary<unknown> | undefined => {
  return query.attributes as unknown as Dictionary<unknown> | undefined;
};

/*
 * A platform resource as the raw scan saw it: its identity plus the
 * highest and lowest sample it reported in the window.
 */
type ScannedAffectedResource<TIdentity> = TIdentity & {
  metricValue: number;
  lowestMetricValue: number;
};

/*
 * Registers deferred `scanAffectedResources` scans on a platform monitor
 * response so healthy evaluations skip raw ClickHouse metric scans completely
 * and only run them when a criterion actually breaches and needs incident /
 * alert decoration (#11746).
 */
const attachLazyPlatformBreakdowns: <
  TBreakdown extends {
    metricName: string;
    metricUnit?: string | undefined;
  },
>(input: {
  response: MetricMonitorResponse;
  scans: Array<() => Promise<TBreakdown | undefined>>;
  unitsByMetricName: Dictionary<string>;
  assign: (
    response: MetricMonitorResponse,
    breakdowns: Array<TBreakdown>,
  ) => void;
}) => void = <
  TBreakdown extends {
    metricName: string;
    metricUnit?: string | undefined;
  },
>(input: {
  response: MetricMonitorResponse;
  scans: Array<() => Promise<TBreakdown | undefined>>;
  unitsByMetricName: Dictionary<string>;
  assign: (
    response: MetricMonitorResponse,
    breakdowns: Array<TBreakdown>,
  ) => void;
}): void => {
  if (input.scans.length === 0) {
    return;
  }

  LazyPlatformResourceBreakdownLoader.register(
    input.response,
    async (): Promise<void> => {
      const breakdowns: Array<TBreakdown> = [];
      for (const scan of input.scans) {
        const entry: TBreakdown | undefined = await scan();
        if (entry) {
          breakdowns.push(entry);
        }
      }
      tagBreakdownsWithMetricUnit({
        breakdowns: breakdowns,
        unitsByMetricName: input.unitsByMetricName,
      });
      if (breakdowns.length > 0) {
        input.assign(input.response, breakdowns);
      }
    },
  );
};

/**
 * Name the platform resources behind one query's datapoints, for the
 * "Affected Resources" list on the incident.
 *
 * Scans the query's most recent raw rows (limit 100), maps each row's
 * attributes to a resource identity, and keeps one entry per identity
 * key with both the highest (`metricValue`) and lowest
 * (`lowestMetricValue`) sample seen. The evaluator reads whichever one
 * the matched criteria breached on: the highest for "> N" criteria, the
 * lowest for criteria that fire when the metric falls. Keeping only the
 * highest hid a node that was NotReady (0) at any sample behind its
 * Ready (1) samples.
 *
 * Returns undefined when the scan found no rows. Best effort: a failure
 * is logged and also returns undefined, because the breakdown only
 * decorates the notification and must never fail the evaluation — nor,
 * on a multi-query monitor, cost the other queries their breakdowns.
 */
const scanAffectedResources: <TIdentity>(input: {
  query: Query<Metric>;
  projectId: ObjectID;
  platformName: string;
  getIdentity: (attributes: JSONObject) => TIdentity;
  getIdentityKey: (identity: TIdentity) => string;
}) => Promise<Array<ScannedAffectedResource<TIdentity>> | undefined> = async <
  TIdentity,
>(input: {
  query: Query<Metric>;
  projectId: ObjectID;
  platformName: string;
  getIdentity: (attributes: JSONObject) => TIdentity;
  getIdentityKey: (identity: TIdentity) => string;
}): Promise<Array<ScannedAffectedResource<TIdentity>> | undefined> => {
  try {
    const rawMetrics: Array<Metric> = await MetricService.findBy({
      query: input.query,
      select: {
        attributes: true,
        value: true,
        time: true,
      },
      sort: {
        time: SortOrder.Descending,
      },
      limit: 100,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    if (rawMetrics.length === 0) {
      return undefined;
    }

    const resourcesByKey: Map<
      string,
      ScannedAffectedResource<TIdentity>
    > = new Map();

    for (const metric of rawMetrics) {
      const identity: TIdentity = input.getIdentity(
        (metric.attributes as JSONObject) || {},
      );
      const resourceKey: string = input.getIdentityKey(identity);

      const metricValue: number =
        typeof metric.value === "number"
          ? metric.value
          : Number(metric.value) || 0;

      const existing: ScannedAffectedResource<TIdentity> | undefined =
        resourcesByKey.get(resourceKey);

      if (!existing) {
        resourcesByKey.set(resourceKey, {
          ...identity,
          metricValue: metricValue,
          lowestMetricValue: metricValue,
        });
        continue;
      }

      existing.lowestMetricValue = Math.min(
        existing.lowestMetricValue,
        metricValue,
      );
      existing.metricValue = Math.max(existing.metricValue, metricValue);
    }

    return Array.from(resourcesByKey.values());
  } catch (err) {
    logger.error(`Failed to fetch ${input.platformName} resource breakdown`, {
      service: "workers",
      projectId: input.projectId.toString(),
    });
    logger.error(err, {
      service: "workers",
      projectId: input.projectId.toString(),
    });
    return undefined;
  }
};

/**
 * Tag each breakdown with the unit its scanned values are in, once the
 * monitor's units are known (they are loaded after the query loop).
 *
 * Read from the very map the monitor returns as `nativeUnitsByMetricName`
 * so a breakdown and the criteria sentence above it can never disagree
 * about a metric's unit. The raw scan never passes through
 * MetricResultUnitConverter, so this is the metric's own unit even when
 * its query sets a legendUnit.
 */
const tagBreakdownsWithMetricUnit: (input: {
  breakdowns: Array<PlatformResourceBreakdownSource & { metricName: string }>;
  unitsByMetricName: Dictionary<string>;
}) => void = (input: {
  breakdowns: Array<PlatformResourceBreakdownSource & { metricName: string }>;
  unitsByMetricName: Dictionary<string>;
}): void => {
  for (const breakdown of input.breakdowns) {
    breakdown.metricUnit =
      input.unitsByMetricName[breakdown.metricName.toLowerCase()];
  }
};

/**
 * Collect the union of attribute keys the user asked to group by
 * across every queryConfig on the monitor step.
 *
 * Delegates to MonitorStep so that "is this monitor grouped?" has
 * exactly one answer. The criteria evaluator asks the same question to
 * decide whether a criteria must fan out per series, and the two
 * answers disagreeing is what let a grouped monitor quietly open a
 * single whole-monitor alert that then blocked every other host.
 */
const collectGroupByAttributeKeys: (
  queryConfigs: Array<MetricQueryConfigData>,
) => Array<string> = (
  queryConfigs: Array<MetricQueryConfigData>,
): Array<string> => {
  return MonitorStep.getGroupByAttributeKeysFromQueryConfigs(queryConfigs);
};

/**
 * Bucket a single query's aggregated rows by the fingerprint derived
 * from the requested attribute keys. Returns a map from fingerprint to
 * an AggregatedResult containing only the rows that belong to that
 * series (preserving the original row shape so downstream unit
 * conversion and criteria evaluation keep working unchanged).
 */
// How many rows the series breakdown buckets between two pauses.
const BREAKDOWN_ROWS_PER_STEP: number = 1024;

function* bucketAggregatedResultBySeriesInSteps(input: {
  aggregatedResult: AggregatedResult;
  // A row's series (MetricSeriesFingerprint.createSeriesReader).
  readSeries: (row: AggregatedModel) => MetricSeriesIdentity;
}): SlicedWorkSteps<
  Map<string, { labels: JSONObject; aggregatedResult: AggregatedResult }>
> {
  const buckets: Map<
    string,
    { labels: JSONObject; aggregatedResult: AggregatedResult }
  > = new Map();
  let index: number = 0;

  for (const row of input.aggregatedResult.data) {
    // A pause every so many rows.
    if (++index % BREAKDOWN_ROWS_PER_STEP === 0) {
      yield;
    }

    const series: MetricSeriesIdentity = input.readSeries(row);
    const labels: JSONObject = series.labels;
    const fingerprint: string = series.fingerprint;

    const existing:
      | { labels: JSONObject; aggregatedResult: AggregatedResult }
      | undefined = buckets.get(fingerprint);

    if (existing) {
      existing.aggregatedResult.data.push(row);
    } else {
      buckets.set(fingerprint, {
        labels,
        /*
         * A read cut at its row limit lacks the oldest buckets of every
         * series it has: each series says so, so its formulas never read
         * what was cut as 0 (MetricZeroFill).
         */
        aggregatedResult: {
          data: [row],
          ...(input.aggregatedResult.truncated === true
            ? { truncated: true }
            : {}),
        },
      });
    }
  }

  return buckets;
}

/*
 * The most rows one grouped read of a monitor returns: a row per series and
 * time bucket (a minute over any window up to three hours), aggregated by
 * ClickHouse. Five times LIMIT_PER_PROJECT, which the reads of a single
 * series keep: a grouped read used to fetch LIMIT_PER_PROJECT RAW rows and
 * aggregate them in code, so a Kubernetes monitor grouped by pod, over a
 * cluster of a few hundred pods reporting every 30 seconds, read only the
 * newest few minutes of its window - and "All Values" over the window
 * waited for data it would never read (follow-up of #4912). A row is a
 * series' bucket now, never a raw data point, so this many rows cover
 * 3,333 series over a 15-minute window, at whatever rate they report.
 */
export const GROUPED_READ_ROW_LIMIT: number = 5 * LIMIT_PER_PROJECT;

/**
 * Where a read cut at its row limit becomes complete, or null when the read
 * was whole.
 *
 * A monitor's reads return their newest rows first, up to their limit
 * (LIMIT_PER_PROJECT, or GROUPED_READ_ROW_LIMIT for a grouped read). A read
 * that returns that many was cut, and holds only the newest
 * rows: every series in it seems to begin at its oldest row, whatever it
 * did before. That is where the data becomes complete, and "All Values"
 * judges a series' coverage from there (MetricWindowCoverage) - otherwise a
 * grouped monitor over enough series would see every one of them begin part
 * way through the window and never fire again.
 */
export const getCutReadCompleteFrom: (input: {
  times: Array<Date | string | undefined>;
  limit: number;
}) => Date | null = (input: {
  times: Array<Date | string | undefined>;
  limit: number;
}): Date | null => {
  if (input.times.length < input.limit) {
    return null;
  }

  let oldestMs: number | null = null;

  for (const time of input.times) {
    if (!time) {
      continue;
    }

    const timeMs: number = OneUptimeDate.fromString(time).getTime();

    if (Number.isFinite(timeMs) && (oldestMs === null || timeMs < oldestMs)) {
      oldestMs = timeMs;
    }
  }

  return oldestMs === null ? null : new Date(oldestMs);
};

// The later of two dates, either of which may be absent.
const getLaterDate: (
  current: Date | undefined,
  candidate: Date | null,
) => Date | undefined = (
  current: Date | undefined,
  candidate: Date | null,
): Date | undefined => {
  if (!candidate) {
    return current;
  }

  if (!current || candidate.getTime() > current.getTime()) {
    return candidate;
  }

  return current;
};

/*
 * One query's data points over a monitor's window, and where the read was
 * cut at its row limit, if it was.
 */
export interface QueryDataPoints {
  aggregatedResult: AggregatedResult;
  completeFrom: Date | null;
  /*
   * When the query's series got their data (MetricSeriesArrivals), read
   * only for a step whose criteria judge freshness and a read that looks
   * behind; null otherwise.
   */
  arrivals: QueryArrivals | null;
}

/**
 * Read one query of an infrastructure monitor (Kubernetes, Docker, Host,
 * Podman, Proxmox, VMware, IoT, Docker Swarm, Ceph, storage arrays) over its
 * window, aggregated by ClickHouse per time bucket - and, for a grouped
 * query, per series: GROUP BY the query's attribute keys, which returns one
 * row per series and bucket, the shape buildSeriesBreakdown reads. It is
 * the Metrics monitor's read, so a series' buckets are the ones its chart
 * draws.
 *
 * A grouped row's `attributes` hold the grouped keys and every other
 * attribute of the bucket's newest datapoint (includeSampleAttributes), as
 * the raw rows' did: Affected Resources names a pod's node and workload,
 * or whether a Proxmox id is a node or a guest, from them
 * (MonitorCriteriaEvaluator's series context).
 *
 * A grouped query used to read raw rows - up to LIMIT_PER_PROJECT of them,
 * newest first - and aggregate them per series and minute in code, because
 * a GROUP BY on the whole `attributes` Map returned no rows through the
 * client's parameter binding. Grouping by each key's value
 * (MetricService's groupByAttributeKeys) never touches the Map as a whole.
 * Moving the grouping into SQL also reads histograms by their
 * distribution and percentiles as ClickHouse computes them, as the Metrics
 * monitor and the charts do.
 */
export const readQueryDataPoints: (input: {
  query: Query<Metric>;
  aggregationType: MetricsAggregationType;
  groupByAttributeKeys: Array<string>;
  groupBy: MetricQueryConfigData["metricQueryData"]["groupBy"];
  startAndEndDate: InBetween<Date>;
  /*
   * The step has a criteria that judges whether data is fresh
   * (stepJudgesFreshness): the read then says when its series got their
   * data, when it looks behind.
   */
  judgesFreshness?: boolean | undefined;
}) => Promise<QueryDataPoints> = async (input: {
  query: Query<Metric>;
  aggregationType: MetricsAggregationType;
  groupByAttributeKeys: Array<string>;
  groupBy: MetricQueryConfigData["metricQueryData"]["groupBy"];
  startAndEndDate: InBetween<Date>;
  judgesFreshness?: boolean | undefined;
}): Promise<QueryDataPoints> => {
  const isGrouped: boolean = input.groupByAttributeKeys.length > 0;
  const limit: number = isGrouped ? GROUPED_READ_ROW_LIMIT : LIMIT_PER_PROJECT;

  const aggregatedResult: AggregatedResult = await MetricService.aggregateBy({
    query: input.query,
    aggregationType: input.aggregationType,
    aggregateColumnName: "value",
    aggregationTimestampColumnName: "time",
    startTimestamp:
      (input.startAndEndDate?.startValue as Date) ||
      OneUptimeDate.getCurrentDate(),
    endTimestamp:
      (input.startAndEndDate?.endValue as Date) ||
      OneUptimeDate.getCurrentDate(),
    limit: limit,
    skip: 0,
    groupBy: input.groupBy,
    groupByAttributeKeys: isGrouped ? input.groupByAttributeKeys : undefined,
    // A resource's context for Affected Resources, besides its labels.
    includeSampleAttributes: isGrouped ? true : undefined,
    // Alerting path: fail loud on timeout, never score partial buckets.
    timeoutOverflowMode: "throw",
    props: {
      isRoot: true,
    },
  });

  return {
    aggregatedResult: aggregatedResult,
    completeFrom: getCutReadCompleteFrom({
      times: aggregatedResult.data.map((row: AggregatedModel): Date => {
        return row.timestamp;
      }),
      limit: limit,
    }),
    arrivals: await readQueryArrivals({
      query: input.query,
      groupByAttributeKeys: input.groupByAttributeKeys,
      aggregatedResult: aggregatedResult,
      startAndEndDate: input.startAndEndDate,
      judgesFreshness: Boolean(input.judgesFreshness),
      projectId:
        input.query.projectId instanceof ObjectID
          ? input.query.projectId
          : undefined,
    }),
  };
};

/**
 * Build the per-series breakdown for a monitor step. Each entry in the
 * returned array has `aggregatedResults` aligned with the provided
 * `queryConfigs.length + formulaConfigs.length` so formula evaluation
 * can reuse the same index scheme (queryIndex, queryCount+formulaIndex)
 * that the ungrouped path uses.
 *
 * When a series has no rows for a given query (because that series
 * didn't appear in that query's results), the aggregated result for
 * that slot is empty — the criteria evaluator already treats an empty
 * series as "no data" per the configured NoDataPolicy.
 */
export interface SeriesBreakdownInput {
  queryConfigs: Array<MetricQueryConfigData>;
  formulaConfigs: Array<MetricFormulaConfigData>;
  perQueryResults: Array<AggregatedResult>;
  attributeKeys: Array<string>;
  projectId: ObjectID;
  // When each query's series got their data, in query order, where read.
  perQueryArrivals?: Array<QueryArrivals | null> | undefined;
  // How a count with no point in a step is read (getFormulaZeroFill).
  zeroFill?: MetricZeroFillOptions | undefined;
  /*
   * A row's series, read once per series for the whole evaluation
   * (MetricSeriesFingerprint.createSeriesReader): one is made when absent.
   */
  readSeries?: ((row: AggregatedModel) => MetricSeriesIdentity) | undefined;
}

export const buildSeriesBreakdown: (
  input: SeriesBreakdownInput,
) => Array<MetricSeriesResult> = (
  input: SeriesBreakdownInput,
): Array<MetricSeriesResult> => {
  return SlicedWork.runToEnd(buildSeriesBreakdownInSteps(input));
};

/*
 * buildSeriesBreakdown, handing the event loop back between series once
 * the work has taken its budget (#10108): 16,000 series were most of a
 * second of it in one block, with every query's rows bucketed and every
 * series' formulas worked out.
 */
export const buildSeriesBreakdownInSlices: (
  input: SeriesBreakdownInput,
  budget?: EventLoopBudget | undefined,
) => Promise<Array<MetricSeriesResult>> = (
  input: SeriesBreakdownInput,
  budget?: EventLoopBudget | undefined,
): Promise<Array<MetricSeriesResult>> => {
  return EventLoop.runInSlices(buildSeriesBreakdownInSteps(input), budget);
};

function* buildSeriesBreakdownInSteps(
  input: SeriesBreakdownInput,
): SlicedWorkSteps<Array<MetricSeriesResult>> {
  const readSeries: (row: AggregatedModel) => MetricSeriesIdentity =
    input.readSeries ||
    MetricSeriesFingerprint.createSeriesReader(input.attributeKeys);

  /*
   * Bucket every query's results by fingerprint first. Each query
   * produces its own fingerprint → rows map; we then take the union of
   * fingerprints seen across queries so a formula like `a + b` still
   * yields a row even if one side has no samples for that series.
   */
  const perQueryBuckets: Array<
    Map<string, { labels: JSONObject; aggregatedResult: AggregatedResult }>
  > = [];

  for (const aggregatedResult of input.perQueryResults) {
    perQueryBuckets.push(
      yield* bucketAggregatedResultBySeriesInSteps({
        aggregatedResult,
        readSeries: readSeries,
      }),
    );
  }

  const fingerprintToLabels: Map<string, JSONObject> = new Map();
  for (const buckets of perQueryBuckets) {
    for (const [fingerprint, entry] of buckets) {
      if (!fingerprintToLabels.has(fingerprint)) {
        fingerprintToLabels.set(fingerprint, entry.labels);
      }
    }
  }

  const breakdown: Array<MetricSeriesResult> = [];

  for (const [fingerprint, labels] of fingerprintToLabels) {
    const perQueryForSeries: Array<AggregatedResult> = perQueryBuckets.map(
      (
        bucket: Map<
          string,
          { labels: JSONObject; aggregatedResult: AggregatedResult }
        >,
        queryIndex: number,
      ) => {
        return (
          bucket.get(fingerprint)?.aggregatedResult || {
            data: [],
            // A series a cut read lacks may only have been cut.
            ...(input.perQueryResults[queryIndex]?.truncated === true
              ? { truncated: true }
              : {}),
          }
        );
      },
    );

    /*
     * A series a counting query has no rows for - a service with requests
     * and no failure - reads that query as 0 in it (MetricZeroFill), so its
     * failure share is 0% rather than no data.
     */
    const seriesWithFormulas: Array<AggregatedResult> = appendFormulaResults({
      queryConfigs: input.queryConfigs,
      formulaConfigs: input.formulaConfigs,
      aggregatedResults: perQueryForSeries,
      projectId: input.projectId,
      zeroFill: input.zeroFill,
    });

    const arrivals: Array<MetricSeriesArrival | null> | undefined =
      getSlotArrivals({
        perQueryArrivals: input.perQueryArrivals,
        queryConfigs: input.queryConfigs,
        formulaConfigs: input.formulaConfigs,
        fingerprint: fingerprint,
        zeroFill: input.zeroFill,
      });

    breakdown.push({
      fingerprint,
      labels,
      aggregatedResults: seriesWithFormulas,
      ...(arrivals ? { arrivals } : {}),
    });

    // A pause between two series.
    yield;
  }

  return breakdown;
}

/**
 * Reconstruct the "expected" host set and seed an empty "no data" series
 * for every expected host missing from the current window's breakdown, so
 * the criteria evaluator's per-series NoDataPolicy fires one correctly-
 * labeled alert per host that has gone silent.
 *
 * A group-by-host query only returns series for hosts that reported, so an
 * absent host is otherwise never evaluated and the no-data trigger fires
 * only on a total fleet blackout (via the single monitor-level synthetic
 * series). Injection is intentionally skipped when the current window is
 * empty: a totally silent window is ambiguous (whole pipeline down vs.
 * every host down) and is already covered by that monitor-level trigger. A
 * non-empty window proves the pipeline is live, so a host missing from it
 * is genuinely silent. Self-gates (via HostAbsenceSeries) to a pure
 * single-key host group-by, a criteria that opts into no-data detection,
 * and queries without host-scoping attribute filters — otherwise returns
 * the breakdown unchanged.
 */
const injectExpectedAbsentHostSeries: (input: {
  monitorStep: MonitorStep;
  seriesBreakdown: Array<MetricSeriesResult> | undefined;
  groupByAttributeKeys: Array<string>;
  queryConfigs: Array<MetricQueryConfigData>;
  formulaConfigs: Array<MetricFormulaConfigData>;
  projectId: ObjectID;
}) => Promise<Array<MetricSeriesResult> | undefined> = async (input: {
  monitorStep: MonitorStep;
  seriesBreakdown: Array<MetricSeriesResult> | undefined;
  groupByAttributeKeys: Array<string>;
  queryConfigs: Array<MetricQueryConfigData>;
  formulaConfigs: Array<MetricFormulaConfigData>;
  projectId: ObjectID;
}): Promise<Array<MetricSeriesResult> | undefined> => {
  const seriesBreakdown: Array<MetricSeriesResult> | undefined =
    input.seriesBreakdown;

  if (!seriesBreakdown || seriesBreakdown.length === 0) {
    return seriesBreakdown;
  }

  const hostKey: string | null = getHostAbsenceGroupByKey(
    input.groupByAttributeKeys,
  );
  if (!hostKey) {
    return seriesBreakdown;
  }

  if (!monitorStepOptsIntoNoDataDetection(input.monitorStep)) {
    return seriesBreakdown;
  }

  if (queriesScopeHostSubset(input.queryConfigs)) {
    return seriesBreakdown;
  }

  const expectedHostIdentifiers: Array<string> =
    await HostService.getExpectedHostIdentifiers({
      projectId: input.projectId,
      seenWithinMinutes: HOST_ABSENCE_EXPECTED_WINDOW_MINUTES,
    });

  if (expectedHostIdentifiers.length === 0) {
    return seriesBreakdown;
  }

  const absentSeries: Array<MetricSeriesResult> = buildAbsentHostSeries({
    presentSeries: seriesBreakdown,
    expectedHostIdentifiers,
    hostKey,
    slotCount: input.queryConfigs.length + input.formulaConfigs.length,
  });

  if (absentSeries.length === 0) {
    return seriesBreakdown;
  }

  logger.debug(
    `Seeded ${absentSeries.length} absent-host no-data series (expected ${expectedHostIdentifiers.length}, present ${seriesBreakdown.length})`,
    {
      service: "workers",
      projectId: input.projectId.toString(),
    },
  );

  return [...seriesBreakdown, ...absentSeries];
};

/*
 * Fleet-wide analogue of injectExpectedAbsentHostSeries for every other
 * infrastructure monitor type (Kubernetes, Docker, Podman, Docker Swarm,
 * Proxmox, VMware, XCP-ng, OpenStack, Ceph, Storage Array): seeds synthetic
 * "no data" series for active resources missing from the current window so
 * a single fleet-scoped "Stopped Reporting" monitor catches any individual
 * cluster / host / vCenter / pool going silent (#11672).
 */
const injectExpectedAbsentFleetEntitySeries: (input: {
  monitorStep: MonitorStep;
  monitorType: MonitorType;
  seriesBreakdown: Array<MetricSeriesResult> | undefined;
  groupByAttributeKeys: Array<string>;
  queryConfigs: Array<MetricQueryConfigData>;
  formulaConfigs: Array<MetricFormulaConfigData>;
  projectId: ObjectID;
}) => Promise<Array<MetricSeriesResult> | undefined> = async (input: {
  monitorStep: MonitorStep;
  monitorType: MonitorType;
  seriesBreakdown: Array<MetricSeriesResult> | undefined;
  groupByAttributeKeys: Array<string>;
  queryConfigs: Array<MetricQueryConfigData>;
  formulaConfigs: Array<MetricFormulaConfigData>;
  projectId: ObjectID;
}): Promise<Array<MetricSeriesResult> | undefined> => {
  const seriesBreakdown: Array<MetricSeriesResult> | undefined =
    input.seriesBreakdown;

  if (!seriesBreakdown || seriesBreakdown.length === 0) {
    return seriesBreakdown;
  }

  const meta: InfraFleetStepMeta | undefined =
    INFRA_FLEET_STEP_META[input.monitorType];
  if (!meta) {
    return seriesBreakdown;
  }

  const entityKey: string | null = getEntityAbsenceGroupByKey(
    input.groupByAttributeKeys,
    meta.acceptedFleetGroupByKeys,
  );
  if (!entityKey) {
    return seriesBreakdown;
  }

  if (!monitorStepOptsIntoNoDataDetection(input.monitorStep)) {
    return seriesBreakdown;
  }

  if (queriesScopeHostSubset(input.queryConfigs)) {
    return seriesBreakdown;
  }

  const expectedEntityIdentifiers: Array<string> =
    await InfrastructureResourceBinding.getExpectedFleetEntityIdentifiers({
      projectId: input.projectId,
      monitorType: input.monitorType,
      seenWithinMinutes: HOST_ABSENCE_EXPECTED_WINDOW_MINUTES,
    });

  if (expectedEntityIdentifiers.length === 0) {
    return seriesBreakdown;
  }

  const isCanonicalHostName: boolean = Boolean(
    InfrastructureResourceBinding.getResourceKey(input.monitorType)
      ?.isCanonicalHostName,
  );

  const absentSeries: Array<MetricSeriesResult> = buildAbsentEntitySeries({
    presentSeries: seriesBreakdown,
    expectedEntityIdentifiers,
    entityKey,
    slotCount: input.queryConfigs.length + input.formulaConfigs.length,
    canonicalize: isCanonicalHostName,
  });

  if (absentSeries.length === 0) {
    return seriesBreakdown;
  }

  logger.debug(
    `Seeded ${absentSeries.length} absent-${input.monitorType} no-data series (expected ${expectedEntityIdentifiers.length}, present ${seriesBreakdown.length})`,
    {
      service: "workers",
      projectId: input.projectId.toString(),
    },
  );

  return [...seriesBreakdown, ...absentSeries];
};

/*
 * Database fleet analogue: seeds synthetic "no data" series for DatabaseServer
 * rows whose collector metrics stopped arriving when a Metrics monitor groups
 * solely by `oneuptime.database.server.id` and opts into no-data detection.
 */
const injectExpectedAbsentDatabaseSeries: (input: {
  monitorStep: MonitorStep;
  seriesBreakdown: Array<MetricSeriesResult> | undefined;
  groupByAttributeKeys: Array<string>;
  queryConfigs: Array<MetricQueryConfigData>;
  formulaConfigs: Array<MetricFormulaConfigData>;
  projectId: ObjectID;
}) => Promise<Array<MetricSeriesResult> | undefined> = async (input: {
  monitorStep: MonitorStep;
  seriesBreakdown: Array<MetricSeriesResult> | undefined;
  groupByAttributeKeys: Array<string>;
  queryConfigs: Array<MetricQueryConfigData>;
  formulaConfigs: Array<MetricFormulaConfigData>;
  projectId: ObjectID;
}): Promise<Array<MetricSeriesResult> | undefined> => {
  const seriesBreakdown: Array<MetricSeriesResult> | undefined =
    input.seriesBreakdown;

  if (!seriesBreakdown || seriesBreakdown.length === 0) {
    return seriesBreakdown;
  }

  const entityKey: string | null = getEntityAbsenceGroupByKey(
    input.groupByAttributeKeys,
    [
      DATABASE_SERVER_ID_SCOPE_ATTRIBUTE,
      `resource.${DATABASE_SERVER_ID_SCOPE_ATTRIBUTE}`,
    ],
  );
  if (!entityKey) {
    return seriesBreakdown;
  }

  if (!monitorStepOptsIntoNoDataDetection(input.monitorStep)) {
    return seriesBreakdown;
  }

  if (queriesScopeHostSubset(input.queryConfigs)) {
    return seriesBreakdown;
  }

  let expectedDatabaseIds: Array<string> = [];
  try {
    const cutoff: Date = OneUptimeDate.addRemoveMinutes(
      OneUptimeDate.getCurrentDate(),
      -HOST_ABSENCE_EXPECTED_WINDOW_MINUTES,
    );
    const databases: Array<DatabaseServer> = await DatabaseServerService.findBy(
      {
        query: {
          projectId: input.projectId,
          collectorLastSeenAt: DatabaseQueryHelper.greaterThanEqualTo(cutoff),
        },
        select: {
          _id: true,
          isArchived: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      },
    );
    expectedDatabaseIds = databases
      .filter((db: DatabaseServer): boolean => {
        return !db.isArchived && Boolean(db._id);
      })
      .map((db: DatabaseServer): string => {
        return db._id!.toString();
      });
  } catch (err) {
    logger.warn(
      `Failed to read expected databases for absence detection: ${
        err instanceof Error ? err.message : String(err)
      }`,
    );
    return seriesBreakdown;
  }

  if (expectedDatabaseIds.length === 0) {
    return seriesBreakdown;
  }

  const absentSeries: Array<MetricSeriesResult> = buildAbsentEntitySeries({
    presentSeries: seriesBreakdown,
    expectedEntityIdentifiers: expectedDatabaseIds,
    entityKey,
    slotCount: input.queryConfigs.length + input.formulaConfigs.length,
    canonicalize: false,
  });

  if (absentSeries.length === 0) {
    return seriesBreakdown;
  }

  return [...seriesBreakdown, ...absentSeries];
};

/*
 * IoT analogue of injectExpectedAbsentHostSeries: seed synthetic
 * "no data" series for REGISTERED devices (IoTDeviceCredential rows,
 * the explicit expected-list) that are silent in the current window,
 * so a per-device-grouped IoT monitor detects an individual device
 * going dark. Same gates as the host path: non-empty breakdown (an
 * entirely silent window is ambiguous — pipeline down vs everything
 * down — and is handled by the whole-monitor no-data path), group-by
 * exactly device.id, a criteria filter opting into no-data detection,
 * and no query-level attribute subset scoping. The expected set is
 * FLEET-scoped: the fleet name is resolved to its id case-insensitively
 * (matching fleet find-or-create), best-effort — an unresolvable fleet
 * returns the breakdown unchanged.
 */
const injectExpectedAbsentIoTDeviceSeries: (input: {
  monitorStep: MonitorStep;
  seriesBreakdown: Array<MetricSeriesResult> | undefined;
  groupByAttributeKeys: Array<string>;
  queryConfigs: Array<MetricQueryConfigData>;
  formulaConfigs: Array<MetricFormulaConfigData>;
  projectId: ObjectID;
  fleetIdentifier: string;
}) => Promise<Array<MetricSeriesResult> | undefined> = async (input: {
  monitorStep: MonitorStep;
  seriesBreakdown: Array<MetricSeriesResult> | undefined;
  groupByAttributeKeys: Array<string>;
  queryConfigs: Array<MetricQueryConfigData>;
  formulaConfigs: Array<MetricFormulaConfigData>;
  projectId: ObjectID;
  fleetIdentifier: string;
}): Promise<Array<MetricSeriesResult> | undefined> => {
  const seriesBreakdown: Array<MetricSeriesResult> | undefined =
    input.seriesBreakdown;

  if (!seriesBreakdown || seriesBreakdown.length === 0) {
    return seriesBreakdown;
  }

  const deviceKey: string | null = getIoTDeviceAbsenceGroupByKey(
    input.groupByAttributeKeys,
  );
  if (!deviceKey) {
    return seriesBreakdown;
  }

  if (!monitorStepOptsIntoNoDataDetection(input.monitorStep)) {
    return seriesBreakdown;
  }

  if (queriesScopeHostSubset(input.queryConfigs)) {
    return seriesBreakdown;
  }

  const fleetIdentifier: string = input.fleetIdentifier?.trim() || "";
  if (!fleetIdentifier) {
    return seriesBreakdown;
  }

  let expectedDeviceExternalIds: Array<string> = [];
  try {
    const fleet: IoTFleet | null = await IoTFleetService.findOneBy({
      query: {
        projectId: input.projectId,
        name: DatabaseQueryHelper.findWithSameText(fleetIdentifier),
      },
      select: {
        _id: true,
      },
      props: { isRoot: true },
    });

    if (!fleet?._id) {
      return seriesBreakdown;
    }

    expectedDeviceExternalIds =
      await IoTDeviceCredentialService.getExpectedDeviceExternalIds({
        projectId: input.projectId,
        iotFleetId: new ObjectID(fleet._id.toString()),
      });
  } catch (err) {
    // Best-effort: never fail an evaluation over the expected-set lookup.
    logger.error(
      `Failed to resolve expected IoT devices for fleet "${fleetIdentifier}": ${err instanceof Error ? err.message : String(err)}`,
    );
    return seriesBreakdown;
  }

  if (expectedDeviceExternalIds.length === 0) {
    return seriesBreakdown;
  }

  const absentSeries: Array<MetricSeriesResult> = buildAbsentIoTDeviceSeries({
    presentSeries: seriesBreakdown,
    expectedDeviceExternalIds,
    deviceKey,
    slotCount: input.queryConfigs.length + input.formulaConfigs.length,
  });

  if (absentSeries.length === 0) {
    return seriesBreakdown;
  }

  logger.debug(
    `Seeded ${absentSeries.length} absent-device no-data series for fleet "${fleetIdentifier}" (registered ${expectedDeviceExternalIds.length}, present ${seriesBreakdown.length})`,
    {
      service: "workers",
      projectId: input.projectId.toString(),
    },
  );

  return [...seriesBreakdown, ...absentSeries];
};

/**
 * Evaluate all formulas and append their results to the aggregated
 * results array, in the order they appear in formulaConfigs. Criteria
 * evaluation (MetricMonitorCriteria) resolves formulas via
 * `aliasIndex = queryConfigs.length + formulaIndex`, so preserving order
 * is load-bearing.
 */
export interface FormulaResultsInput {
  queryConfigs: Array<MetricQueryConfigData>;
  formulaConfigs: Array<MetricFormulaConfigData>;
  aggregatedResults: Array<AggregatedResult>;
  projectId: ObjectID;
  // How a count with no point in a step is read (getFormulaZeroFill).
  zeroFill?: MetricZeroFillOptions | undefined;
}

export const appendFormulaResults: (
  input: FormulaResultsInput,
) => Array<AggregatedResult> = (
  input: FormulaResultsInput,
): Array<AggregatedResult> => {
  return SlicedWork.runToEnd(appendFormulaResultsInSteps(input));
};

/*
 * appendFormulaResults, handing the event loop back between groups of
 * rows once the work has taken its budget: the formula of a grouped
 * monitor's whole check reads every series' rows (#10108).
 */
export const appendFormulaResultsInSlices: (
  input: FormulaResultsInput,
  budget?: EventLoopBudget | undefined,
) => Promise<Array<AggregatedResult>> = (
  input: FormulaResultsInput,
  budget?: EventLoopBudget | undefined,
): Promise<Array<AggregatedResult>> => {
  return EventLoop.runInSlices(appendFormulaResultsInSteps(input), budget);
};

function* appendFormulaResultsInSteps(
  input: FormulaResultsInput,
): SlicedWorkSteps<Array<AggregatedResult>> {
  const results: Array<AggregatedResult> = [...input.aggregatedResults];

  for (
    let index: number = 0;
    index < (input.formulaConfigs || []).length;
    index++
  ) {
    const formulaConfig: MetricFormulaConfigData = input.formulaConfigs[index]!;
    const formula: string =
      formulaConfig.metricFormulaData?.metricFormula || "";

    if (!formula.trim()) {
      results.push({ data: [] });
      continue;
    }

    try {
      const formulaResult: AggregatedResult =
        yield* MetricFormulaEvaluator.evaluateFormulaInSteps({
          formula,
          queryConfigs: input.queryConfigs,
          formulaConfigs: input.formulaConfigs.slice(0, index),
          results,
          zeroFill: input.zeroFill,
        });
      results.push(formulaResult);
    } catch (err) {
      logger.error("Failed to evaluate metric formula", {
        service: "workers",
        projectId: input.projectId.toString(),
      });
      logger.error(err, {
        service: "workers",
        projectId: input.projectId.toString(),
      });
      results.push({ data: [] });
    }
  }

  return results;
}

const monitorTelemetryMonitor: MonitorTelemetryMonitorFunction = async (data: {
  monitorStep: MonitorStep;
  monitorType: MonitorType;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}): Promise<TelemetryMonitorResponse> => {
  const { monitorStep, monitorType, monitorId, projectId, evaluateUntil } =
    data;

  if (monitorType === MonitorType.Logs) {
    return monitorLogs({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
    });
  }

  if (monitorType === MonitorType.SecurityEvents) {
    return monitorSecurityEvents({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
    });
  }

  if (monitorType === MonitorType.Llm) {
    return monitorLlm({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
    });
  }

  if (monitorType === MonitorType.Traces) {
    return monitorTrace({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
    });
  }

  if (monitorType === MonitorType.Metrics) {
    return monitorMetric({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
    });
  }

  if (monitorType === MonitorType.Exceptions) {
    return monitorException({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
    });
  }

  if (monitorType === MonitorType.Profiles) {
    return monitorProfile({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
    });
  }

  if (monitorType === MonitorType.Kubernetes) {
    return monitorKubernetes({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
      lazyAffectedResources: data.lazyAffectedResources,
    });
  }

  if (monitorType === MonitorType.Docker) {
    return monitorDocker({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
    });
  }

  if (monitorType === MonitorType.Host) {
    return monitorHost({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
    });
  }

  if (monitorType === MonitorType.Podman) {
    return monitorPodman({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
    });
  }

  if (monitorType === MonitorType.Proxmox) {
    return monitorProxmox({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
      lazyAffectedResources: data.lazyAffectedResources,
    });
  }

  if (monitorType === MonitorType.OpenStack) {
    return monitorOpenStack({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
      lazyAffectedResources: data.lazyAffectedResources,
    });
  }

  if (monitorType === MonitorType.VMware) {
    return monitorVMware({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
      lazyAffectedResources: data.lazyAffectedResources,
    });
  }

  if (monitorType === MonitorType.XcpNg) {
    return monitorXcpNg({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
      lazyAffectedResources: data.lazyAffectedResources,
    });
  }

  if (monitorType === MonitorType.DockerSwarm) {
    return monitorDockerSwarm({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
      lazyAffectedResources: data.lazyAffectedResources,
    });
  }

  if (monitorType === MonitorType.Ceph) {
    return monitorCeph({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
      lazyAffectedResources: data.lazyAffectedResources,
    });
  }

  if (monitorType === MonitorType.StorageArray) {
    return monitorStorageArray({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
      lazyAffectedResources: data.lazyAffectedResources,
    });
  }

  if (monitorType === MonitorType.IoTDevice) {
    return monitorIoT({
      monitorStep,
      monitorId,
      projectId,
      evaluateUntil,
    });
  }

  throw new BadDataException("Monitor type is not supported");
};

type MonitorLlmFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}) => Promise<LlmMonitorResponse>;

/*
 * One check of an AI / LLM monitor: the answers the project's AI gave in
 * the step's window, in the apps it watches, and how many were bad.
 * Counted in one ClickHouse read (LlmConversationService.countAnswers) as
 * root - the monitor's own scope is the step's apps, not a member's.
 */
export const monitorLlm: MonitorLlmFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}): Promise<LlmMonitorResponse> => {
  /*
   * A step saved without its config still runs, on the defaults (every
   * problem counts, the last 15 minutes, every app), rather than throwing
   * every cycle and leaving the monitor inert.
   */
  const config: MonitorStepLlmMonitor = MonitorStepLlmMonitorUtil.fromJSON(
    (data.monitorStep.data?.llmMonitor ||
      MonitorStepLlmMonitorUtil.getDefault()) as unknown as JSONObject,
  );

  const rule: LlmBadAnswerRule =
    MonitorStepLlmMonitorUtil.getBadAnswerRule(config);
  const window: InBetween<Date> = MonitorStepLlmMonitorUtil.getWindow(
    config,
    data.evaluateUntil,
  );

  const counts: LlmAnswerCounts = await LlmConversationService.countAnswers({
    projectId: data.projectId,
    startTime: window.startValue,
    endTime: window.endValue,
    // Its start and not its end, as every check's window (TelemetryCheckWindow).
    includesEnd: window.includesEnd,
    serviceIds:
      config.telemetryServiceIds.length > 0
        ? config.telemetryServiceIds
        : undefined,
    issues: rule.issues,
    slowAnswerMs: rule.slowAnswerMs,
    model: config.model || undefined,
  });

  return {
    projectId: data.projectId,
    llmAnswerCount: counts.answerCount,
    llmBadAnswerCount: counts.badAnswerCount,
    llmBadAnswerPercent: LlmMonitorResponseUtil.getBadAnswerPercent(counts),
    /*
     * Kept as a query object, like the trace monitor's spanQuery: the
     * incident or alert it is saved with serializes it.
     */
    llmSpanQuery: MonitorStepLlmMonitorUtil.toSpanQuery(
      config,
      data.evaluateUntil,
    ),
    monitorId: data.monitorId,
  };
};

type MonitorTraceFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}) => Promise<TraceMonitorResponse>;

export const monitorTrace: MonitorTraceFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}): Promise<TraceMonitorResponse> => {
  /*
   * Fall back to the default config when the step was saved without a
   * traceMonitor sub-config (see the equivalent note in monitorLogs). A
   * missing config previously threw every cycle and left the monitor inert.
   */
  const traceQuery: MonitorStepTraceMonitor =
    data.monitorStep.data?.traceMonitor ||
    MonitorStepTraceMonitorUtil.getDefault();

  // One clock read: the window counted is the window an anomaly compares.
  const evaluateUntil: Date =
    data.evaluateUntil || OneUptimeDate.getCurrentDate();

  const query: Query<Log> = MonitorStepTraceMonitorUtil.toQuery(
    traceQuery,
    evaluateUntil,
  );

  query.projectId = data.projectId;

  const groupByAttributes: Array<string> =
    MonitorStepTraceMonitorUtil.getGroupByAttributes(traceQuery);

  if (groupByAttributes.length > 0) {
    return monitorTraceGroups({
      monitorStep: data.monitorStep,
      traceQuery: traceQuery,
      query: query as unknown as Query<Span>,
      groupByAttributes: groupByAttributes,
      monitorId: data.monitorId,
      projectId: data.projectId,
      evaluateUntil: evaluateUntil,
    });
  }

  const countTraces: PositiveNumber = await SpanService.countBy({
    query: query,
    limit: LIMIT_PER_PROJECT,
    skip: 0,
    props: {
      isRoot: true,
    },
  });

  return {
    projectId: data.projectId,
    spanCount: countTraces.toNumber(),
    spanQuery: query,
    monitorId: data.monitorId,
    evaluatedUntil: evaluateUntil,
  };
};

/*
 * The grouped half of monitorTrace (#9711): one span count per combination
 * of the step's group-by attributes' values - one per install of a mobile
 * app - so the criteria raise one alert per group, as a grouped Logs
 * monitor's do (monitorLogGroups).
 *
 * When a criteria can match a group with no span ("fewer than 1"), the
 * groups the monitor's spans were in over the week before the window and
 * not in it are counted too, as 0 (TraceGroupAbsence): a device that
 * stopped reporting has no span to make a group of. Those come first, so
 * the per-evaluation cap never cuts one for a busy group. And when none of
 * the groups sent a span, the whole app went quiet: no group is judged,
 * and the monitor keeps its status until spans arrive (isQuietWindow).
 */
const monitorTraceGroups: (data: {
  monitorStep: MonitorStep;
  traceQuery: MonitorStepTraceMonitor;
  query: Query<Span>;
  groupByAttributes: Array<string>;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil: Date;
}) => Promise<TraceMonitorResponse> = async (data: {
  monitorStep: MonitorStep;
  traceQuery: MonitorStepTraceMonitor;
  query: Query<Span>;
  groupByAttributes: Array<string>;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil: Date;
}): Promise<TraceMonitorResponse> => {
  /*
   * A group that is one device carries what its spans last said about the
   * device - its host.name and model - for its alert to name it by (#9925).
   * Read beside the groups, never part of them.
   */
  const contextLabels: Array<TraceGroupContextLabel> =
    getTraceGroupContextLabels(data.groupByAttributes);
  const contextAttributes: Array<string> =
    getTraceGroupContextAttributes(contextLabels);

  const counted: SpanAttributeGroupCountResult =
    await SpanService.countByAttributeGroups({
      query: data.query,
      groupByAttributes: data.groupByAttributes,
      limit: MaxEntitiesPerCriteria,
      props: {
        isRoot: true,
      },
      ...(contextAttributes.length > 0
        ? { contextAttributes: contextAttributes }
        : {}),
    });

  const windowGroups: Array<WindowTraceGroup> = counted.groups.map(
    (group: SpanAttributeGroupCount): WindowTraceGroup => {
      return {
        values: group.values,
        count: group.count,
        context: toGroupContext({
          labels: contextLabels,
          values: group.lastValues || {},
        }),
      };
    },
  );

  let expectedGroups: Array<ExpectedTraceGroup> = [];

  if (traceStepCountsQuietGroups(data.monitorStep)) {
    const windowSeconds: number =
      data.traceQuery.lastXSecondsOfSpans &&
      data.traceQuery.lastXSecondsOfSpans > 0
        ? data.traceQuery.lastXSecondsOfSpans
        : 60;
    const windowStart: Date = OneUptimeDate.addRemoveSeconds(
      data.evaluateUntil,
      -windowSeconds,
    );
    const since: Date = OneUptimeDate.addRemoveDurationInDays(
      windowStart,
      -TRACE_GROUP_EXPECTED_LOOKBACK_DAYS,
    );

    // The monitor's own filters, over the week before its window.
    const lookbackQuery: Query<Span> = { ...data.query };
    delete lookbackQuery.startTime;

    expectedGroups = await TraceGroupExpectedCache.read({
      key: JSON.stringify({
        monitorId: data.monitorId.toString(),
        groupByAttributes: data.groupByAttributes,
        contextAttributes: contextAttributes,
        query: JSONFunctions.anyObjectToJSONObject(lookbackQuery),
      }),
      now: data.evaluateUntil,
      load: async (): Promise<Array<ExpectedTraceGroup>> => {
        const groups: Array<SpanAttributeGroup> =
          await SpanService.findRecentAttributeGroups({
            query: lookbackQuery,
            groupByAttributes: data.groupByAttributes,
            since: since,
            until: windowStart,
            limit: TRACE_GROUP_EXPECTED_LIMIT,
            props: {
              isRoot: true,
            },
            ...(contextAttributes.length > 0
              ? { contextAttributes: contextAttributes }
              : {}),
          });

        return groups.map((group: SpanAttributeGroup): ExpectedTraceGroup => {
          return {
            values: group.values,
            context: toGroupContext({
              labels: contextLabels,
              values: group.lastValues || {},
            }),
          };
        });
      },
    });
  }

  const merged: TraceGroupBreakdown = mergeQuietGroups({
    groupByAttributes: data.groupByAttributes,
    windowGroups: windowGroups,
    windowGroupCount: counted.totalGroupCount,
    expectedGroups: expectedGroups,
    limit: MaxEntitiesPerCriteria,
  });

  // Nothing it expects sent a span: the whole app went quiet, not one device.
  const isQuietWindow: boolean =
    counted.totalCount === 0 && merged.quietGroupCount > 0;

  if (merged.totalGroupCount > merged.groups.length && !isQuietWindow) {
    logger.warn(
      `${data.monitorId.toString()} - Traces monitor grouped by ${data.groupByAttributes.join(
        ", ",
      )} had ${merged.totalGroupCount} groups (${merged.quietGroupCount} of them quiet), above the ${MaxEntitiesPerCriteria} per-evaluation cap. Only ${merged.groups.length} groups are evaluated, the quiet ones first; narrow the monitor's filters to cover the rest.`,
      {
        service: "workers",
        projectId: data.projectId.toString(),
      },
    );
  }

  return {
    projectId: data.projectId,
    spanCount: counted.totalCount,
    spanQuery: data.query,
    monitorId: data.monitorId,
    evaluatedUntil: data.evaluateUntil,
    groupByAttributes: data.groupByAttributes,
    groupBreakdown: isQuietWindow ? [] : merged.groups,
    totalGroupCount: merged.totalGroupCount,
    ...(isQuietWindow ? { isQuietWindow: true } : {}),
  };
};

type MonitorMetricFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}) => Promise<MetricMonitorResponse>;

export const monitorMetric: MonitorMetricFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}): Promise<MetricMonitorResponse> => {
  // Monitor traces
  const metricMonitorConfig: MonitorStepMetricMonitor | undefined =
    data.monitorStep.data?.metricMonitor;

  if (!metricMonitorConfig) {
    throw new BadDataException("Metric config is missing");
  }

  // A step written in PromQL is its expression, series by series (#7712).
  if (MonitorStepMetricMonitorUtil.isPromQL(metricMonitorConfig)) {
    return monitorPromQLMetric({
      metricMonitor: metricMonitorConfig,
      monitorId: data.monitorId,
      projectId: data.projectId,
      evaluateUntil: data.evaluateUntil,
    });
  }

  const startAndEndDate: InBetween<Date> = TelemetryCheckWindow.ofRollingTime(
    metricMonitorConfig.rollingTime || RollingTime.Past1Minute,
    data.evaluateUntil,
  );

  const finalResult: Array<AggregatedResult> = [];

  // When each query's series got their data, where that was read.
  const perQueryArrivals: Array<QueryArrivals | null> = [];
  const judgesFreshness: boolean = stepJudgesFreshness(data.monitorStep);

  // What each query was read with, for what it is judged against.
  const readAttributes: Array<Dictionary<unknown> | undefined> = [];

  // Where a read was cut at its row limit - see getCutReadCompleteFrom.
  let dataCompleteFrom: Date | undefined = undefined;

  const metricViewConfig: MetricsViewConfig = getNormalizedMetricViewConfig(
    metricMonitorConfig.metricViewConfig,
  );

  const groupByAttributeKeys: Array<string> = collectGroupByAttributeKeys(
    metricViewConfig.queryConfigs,
  );

  /*
   * Each series of the evaluation is read once - its labels and their
   * fingerprint - however many reads, passes and formulas see its rows; and
   * an arrival read two queries share is made once (#10108).
   */
  const readSeries: (row: AggregatedModel) => MetricSeriesIdentity =
    MetricSeriesFingerprint.createSeriesReader(groupByAttributeKeys);
  const arrivalReads: QueryArrivalsReads = new Map();

  /*
   * A monitor that reads its whole window as one value (a cloud resource's
   * failed share, a count's total): each query is one row per series for
   * the window, stamped at its end so its formulas join
   * (MonitorStepMetricMonitor.aggregatesWholeWindow, MetricWholeWindow).
   */
  const aggregatesWholeWindow: boolean =
    MonitorStepMetricMonitorUtil.aggregatesWholeWindow(metricMonitorConfig);

  for (const queryConfig of metricViewConfig.queryConfigs) {
    const query: Query<Metric> = {
      projectId: data.projectId,
      time: startAndEndDate,
      name: queryConfig.metricQueryData?.filterData?.metricName,
    };

    if (
      metricMonitorConfig.telemetryServiceIds &&
      metricMonitorConfig.telemetryServiceIds.length > 0
    ) {
      query.primaryEntityId = new Includes(
        metricMonitorConfig.telemetryServiceIds,
      );
    }

    if (
      queryConfig.metricQueryData &&
      queryConfig.metricQueryData.filterData &&
      queryConfig.metricQueryData.filterData.attributes &&
      Object.keys(queryConfig.metricQueryData.filterData.attributes).length > 0
    ) {
      query.attributes = queryConfig.metricQueryData.filterData
        .attributes as Dictionary<string>;
    }

    const aggregationType: MetricsAggregationType =
      (queryConfig.metricQueryData?.filterData
        ?.aggegationType as MetricsAggregationType) ||
      MetricsAggregationType.Avg;

    /*
     * Grouped and ungrouped monitors share the SQL aggregation path.
     * Per-series grouping goes through `groupByAttributeKeys`, which
     * MetricService compiles to `GROUP BY attributes['<key>']` — the
     * previous raw-row JS fallback aggregated the `value` column
     * directly, which for histogram metrics holds the datapoint SUM
     * (so an "Avg of http.client.request.duration" monitor evaluated
     * ~110s instead of ~0.6s and false-alerted), silently computed
     * percentile aggregations as Avg, and truncated high-cardinality
     * metrics at the 10k raw-row limit. The SQL path is histogram-
     * aware for both scalar and percentile aggregations, and returns
     * one row per (bucket, selected-key values) with an `attributes`
     * map carrying exactly the grouped keys — the shape
     * buildSeriesBreakdown already consumes.
     */
    const readRowLimit: number =
      groupByAttributeKeys.length > 0
        ? GROUPED_READ_ROW_LIMIT
        : LIMIT_PER_PROJECT;

    const windowEnd: Date =
      (startAndEndDate?.endValue as Date) || OneUptimeDate.getCurrentDate();

    const readResults: AggregatedResult = await MetricService.aggregateBy({
      query: query,
      aggregationType,
      aggregateColumnName: "value",
      aggregationTimestampColumnName: "time",
      startTimestamp:
        (startAndEndDate?.startValue as Date) || OneUptimeDate.getCurrentDate(),
      endTimestamp: windowEnd,
      ...(aggregatesWholeWindow
        ? { aggregationInterval: AggregationInterval.Total }
        : {}),
      // A row per series and bucket when grouped (GROUPED_READ_ROW_LIMIT).
      limit: readRowLimit,
      skip: 0,
      groupBy: queryConfig.metricQueryData?.groupBy,
      groupByAttributeKeys:
        groupByAttributeKeys.length > 0 ? groupByAttributeKeys : undefined,
      /*
       * Alerting must fail loud on a query timeout: the default
       * 'break' overflow mode returns silently-partial buckets, which
       * a no-data policy would score as missing data (false "no data"
       * incident) and threshold checks would score against wrong
       * numbers. 'throw' fails the queue job and leaves monitor state
       * unchanged — same abort semantics the uncapped query had.
       */
      timeoutOverflowMode: "throw",
      props: {
        isRoot: true,
      },
    });

    const aggregatedResults: AggregatedResult = aggregatesWholeWindow
      ? MetricWholeWindow.toWholeWindowResult({
          result: readResults,
          windowEnd: windowEnd,
          aggregationType: aggregationType,
          isGrouped: groupByAttributeKeys.length > 0,
        })
      : readResults;

    dataCompleteFrom = getLaterDate(
      dataCompleteFrom,
      getCutReadCompleteFrom({
        times: aggregatedResults.data.map((row: AggregatedModel): Date => {
          return row.timestamp;
        }),
        limit: readRowLimit,
      }),
    );

    perQueryArrivals.push(
      await readQueryArrivals({
        query: query,
        groupByAttributeKeys: groupByAttributeKeys,
        aggregatedResult: aggregatedResults,
        startAndEndDate: startAndEndDate,
        judgesFreshness: judgesFreshness,
        projectId: data.projectId,
        readSeries: readSeries,
        reads: arrivalReads,
      }),
    );

    logger.debug("Aggregated results", {
      service: "workers",
      projectId: data.projectId.toString(),
    });
    logger.debug(aggregatedResults, {
      service: "workers",
      projectId: data.projectId.toString(),
    });

    finalResult.push(aggregatedResults);
    readAttributes.push(getReadAttributes(query));
  }

  /*
   * Convert each query's raw values from the metric's native unit
   * (reported by OpenTelemetry) into the unit the user picked on the
   * query's alias. This means formulas operate on values the user
   * actually sees in the UI — e.g. "memory in GB + disk in GB" rather
   * than silently summing bytes with kilobytes.
   */
  const metricCatalog: QueryMetricCatalog = await loadQueryMetricCatalog({
    queryConfigs: metricViewConfig.queryConfigs,
    projectId: data.projectId,
  });

  const nativeUnitsByMetricName: Map<string, string> =
    metricCatalog.nativeUnitsByMetricName;

  // How the step's formulas read a count with no point in a step.
  const zeroFill: MetricZeroFillOptions = getFormulaZeroFill({
    metricTypes: metricCatalog.metricTypes,
    startAndEndDate: startAndEndDate,
    aggregatesWholeWindow: aggregatesWholeWindow,
  });

  const resultsInDisplayUnit: Array<AggregatedResult> =
    MetricResultUnitConverter.convertQueryResultsToDisplayUnit({
      queryConfigs: metricViewConfig.queryConfigs,
      results: finalResult,
      nativeUnitByMetricName: nativeUnitsByMetricName,
    });

  /*
   * The formulas over the whole check, then every series with its own: one
   * budget for both, so the event loop is handed back as they go (#10108).
   */
  const budget: EventLoopBudget = new EventLoopBudget();

  const resultsWithFormulas: Array<AggregatedResult> =
    await appendFormulaResultsInSlices(
      {
        queryConfigs: metricViewConfig.queryConfigs,
        formulaConfigs: metricViewConfig.formulaConfigs || [],
        aggregatedResults: resultsInDisplayUnit,
        projectId: data.projectId,
        zeroFill: zeroFill,
      },
      budget,
    );

  let seriesBreakdown: Array<MetricSeriesResult> | undefined =
    groupByAttributeKeys.length > 0
      ? await buildSeriesBreakdownInSlices(
          {
            queryConfigs: metricViewConfig.queryConfigs,
            formulaConfigs: metricViewConfig.formulaConfigs || [],
            perQueryResults: resultsInDisplayUnit,
            perQueryArrivals: perQueryArrivals,
            attributeKeys: groupByAttributeKeys,
            projectId: data.projectId,
            zeroFill: zeroFill,
            readSeries: readSeries,
          },
          budget,
        )
      : undefined;

  /*
   * Each series on its latest reading, when the step asks
   * (MonitorStepMetricMonitor.judgeLatestReading): a managed device's
   * minutes since its last check-in, written once per read of its
   * connection, opens an alert with the first reading that says it stopped
   * and resolves it with the first that says it checked in again - never a
   * window's worth of old readings later.
   */
  const judgesLatestReading: boolean =
    MonitorStepMetricMonitorUtil.judgesLatestReading(metricMonitorConfig);

  if (seriesBreakdown && judgesLatestReading) {
    seriesBreakdown = MetricLatestReading.keepLatestReadings<
      AggregatedModel,
      MetricSeriesResult
    >(seriesBreakdown);
  }

  /*
   * Seed synthetic "no data" series for hosts that are expected to be
   * reporting but produced no row this window, so per-host down-detection
   * fires instead of only catching a total fleet blackout. No-op unless the
   * monitor is a single-key host group-by whose criteria opts into no-data
   * detection (see injectExpectedAbsentHostSeries).
   */
  seriesBreakdown = await injectExpectedAbsentHostSeries({
    monitorStep: data.monitorStep,
    seriesBreakdown,
    groupByAttributeKeys,
    queryConfigs: metricViewConfig.queryConfigs,
    formulaConfigs: metricViewConfig.formulaConfigs || [],
    projectId: data.projectId,
  });

  seriesBreakdown = await injectExpectedAbsentDatabaseSeries({
    monitorStep: data.monitorStep,
    seriesBreakdown,
    groupByAttributeKeys,
    queryConfigs: metricViewConfig.queryConfigs,
    formulaConfigs: metricViewConfig.formulaConfigs || [],
    projectId: data.projectId,
  });

  /*
   * The criteria evaluator uses this as a fallback when the user didn't
   * pick an explicit `legendUnit` — without it, a metric whose native
   * unit is the OTel dimensionless "1" can't be compared against a "%"
   * threshold. A generic Metrics monitor has no catalog, so this is the
   * declared (MetricType) unit of every query's metric.
   */
  return {
    projectId: data.projectId,
    metricViewConfig: metricViewConfig,
    startAndEndDate: startAndEndDate,
    dataCompleteFrom: dataCompleteFrom,
    metricResultArrivals: getSlotArrivals({
      perQueryArrivals: perQueryArrivals,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs,
      zeroFill: zeroFill,
    }),
    // An ungrouped step that asks is judged on its latest reading too.
    metricResult: judgesLatestReading
      ? MetricLatestReading.keepLatestRows<AggregatedModel, AggregatedResult>(
          resultsWithFormulas,
        )
      : resultsWithFormulas,
    queryAttributes: readAttributes,
    // The services every query was read for, when it was limited to some.
    ...(metricMonitorConfig.telemetryServiceIds &&
    metricMonitorConfig.telemetryServiceIds.length > 0
      ? {
          queryServiceIds: MetricQueryServices.normalize(
            metricMonitorConfig.telemetryServiceIds,
          ),
        }
      : {}),
    monitorId: data.monitorId,
    seriesBreakdown: seriesBreakdown,
    nativeUnitsByMetricName: buildNativeUnitsByMetricName({
      monitorType: MonitorType.Metrics,
      queryConfigs: metricViewConfig.queryConfigs,
      declaredUnitsByMetricName: nativeUnitsByMetricName,
    }),
  };
};

type MonitorExceptionFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}) => Promise<ExceptionMonitorResponse>;

export const monitorException: MonitorExceptionFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}): Promise<ExceptionMonitorResponse> => {
  /*
   * Fall back to the default config when the step was saved without an
   * exceptionMonitor sub-config (see the equivalent note in monitorLogs). A
   * missing config previously threw every cycle and left the monitor inert.
   */
  const exceptionMonitorConfig: MonitorStepExceptionMonitor =
    data.monitorStep.data?.exceptionMonitor ||
    MonitorStepExceptionMonitorUtil.getDefault();

  /*
   * One clock read for the whole evaluation: the count's window and the
   * measures' (new, regressed, the increase) end at the same instant. Read
   * twice, a millisecond could pass between them, and the occurrences the
   * measures group would no longer be the ones counted.
   */
  const evaluateUntil: Date =
    data.evaluateUntil || OneUptimeDate.getCurrentDate();

  const analyticsQuery: Query<ExceptionInstance> =
    MonitorStepExceptionMonitorUtil.toAnalyticsQuery(
      exceptionMonitorConfig,
      evaluateUntil,
    );

  analyticsQuery.projectId = data.projectId;

  /*
   * Unless the monitor opts in via includeResolved / includeArchived,
   * occurrences belonging to exception groups marked resolved/archived
   * must not count toward the threshold — resolving an exception should
   * close (or never open) the incident. Group state lives in Postgres
   * (TelemetryException); occurrences live in ClickHouse — fingerprints
   * are the join key. Ingestion un-resolves a group on any new occurrence,
   * so a recurring exception is counted again automatically. (If that
   * best-effort ingest upsert fails, a recurring-but-still-flagged group
   * stays excluded until the next successful occurrence upsert — accepted:
   * ingest failures are logged loudly and the next occurrence heals it.)
   *
   * They are left out in-process, never sent to ClickHouse (#12264): the
   * window is read once, per fingerprint, and the count adds up the
   * fingerprints the monitor does not leave out. The same read gives the
   * measures the fingerprints an entity filter's new and regressed
   * exceptions are counted among (ExceptionMonitorExclusion). A read the
   * time limit stops fails the check, which then changes nothing.
   */
  const excluded: ExcludedExceptions = await ExceptionMonitorExclusion.read({
    projectId: data.projectId,
    config: exceptionMonitorConfig,
  });

  const windowCounts: Map<string, number> =
    await ExceptionInstanceService.countByFingerprint({
      query: analyticsQuery,
      props: {
        isRoot: true,
      },
    });

  const exceptionCount: number = ExceptionMonitorExclusion.countKept(
    windowCounts,
    excluded,
  );

  /*
   * New, regressed and above-the-usual: read only when a criteria checks
   * them (ExceptionMonitorMeasureReader), so a plain count costs nothing
   * more.
   */
  const measures: ExceptionMonitorMeasures =
    await ExceptionMonitorMeasureReader.read({
      projectId: data.projectId,
      monitorStep: data.monitorStep,
      config: exceptionMonitorConfig,
      countQuery: analyticsQuery,
      excluded,
      windowCounts,
      exceptionCount: exceptionCount,
      evaluateUntil: evaluateUntil,
    });

  /*
   * exceptionQuery is the base query (no fingerprint exclusion list) — it
   * is persisted with the status timeline for the "view exceptions" link.
   */
  const response: ExceptionMonitorResponse = {
    projectId: data.projectId,
    exceptionCount: exceptionCount,
    exceptionQuery: JSONFunctions.anyObjectToJSONObject(
      analyticsQuery,
    ) as Query<ExceptionInstance>,
    monitorId: data.monitorId,
    ...measures,
  };

  /*
   * What an incident or alert this check opens can say of its exceptions
   * ({{exceptions}}, #12517): read only when one is really opened and its
   * templates name them, with the very query counted here - beside the
   * answer, never in it, as the monitor's logs keep the answer.
   */
  ExceptionMonitorTemplateExceptions.register(response, {
    projectId: data.projectId,
    config: exceptionMonitorConfig,
    countQuery: ExceptionMonitorExclusion.withExcludedOf(
      analyticsQuery,
      windowCounts,
      excluded,
    ),
    excluded,
    windowCounts,
    evaluateUntil,
  });

  return response;
};

type MonitorProfileFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}) => Promise<ProfileMonitorResponse>;

export const monitorProfile: MonitorProfileFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}): Promise<ProfileMonitorResponse> => {
  /*
   * Fall back to the default config when the step was saved without a
   * profileMonitor sub-config (see the equivalent note in monitorLogs). A
   * missing config previously threw every cycle and left the monitor inert.
   */
  const profileMonitorConfig: MonitorStepProfileMonitor =
    data.monitorStep.data?.profileMonitor ||
    MonitorStepProfileMonitorUtil.getDefault();

  const analyticsQuery: Query<Profile> = MonitorStepProfileMonitorUtil.toQuery(
    profileMonitorConfig,
    data.evaluateUntil,
  );

  analyticsQuery.projectId = data.projectId;

  const [profileCount, functionShare]: [
    PositiveNumber,
    ProfileFunctionShareReading | null,
  ] = await Promise.all([
    ProfileService.countBy({
      query: analyticsQuery,
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    }),
    /*
     * The "Function Share" criteria's reading: only for a monitor that
     * names a function, over the same profiles the count reads.
     */
    ProfileMonitorShare.measure({
      projectId: data.projectId,
      monitorStepProfileMonitor: profileMonitorConfig,
      evaluateUntil: data.evaluateUntil,
    }),
  ]);

  const response: ProfileMonitorResponse = {
    projectId: data.projectId,
    profileCount: profileCount.toNumber(),
    profileQuery: JSONFunctions.anyObjectToJSONObject(
      analyticsQuery,
    ) as Query<Profile>,
    monitorId: data.monitorId,
  };

  if (functionShare) {
    response.functionShare = functionShare;
  }

  return response;
};

type MonitorKubernetesFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}) => Promise<MetricMonitorResponse>;

export const monitorKubernetes: MonitorKubernetesFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}): Promise<MetricMonitorResponse> => {
  const kubernetesMonitorConfig: MonitorStepKubernetesMonitor | undefined =
    data.monitorStep.data?.kubernetesMonitor;

  if (!kubernetesMonitorConfig) {
    throw new BadDataException("Kubernetes monitor config is missing");
  }

  const startAndEndDate: InBetween<Date> = TelemetryCheckWindow.ofRollingTime(
    kubernetesMonitorConfig.rollingTime || RollingTime.Past1Minute,
    data.evaluateUntil,
  );

  const finalResult: Array<AggregatedResult> = [];

  // When each query's series got their data, where that was read.
  const perQueryArrivals: Array<QueryArrivals | null> = [];
  const judgesFreshness: boolean = stepJudgesFreshness(data.monitorStep);

  // What each query was read with, for what it is judged against.
  const readAttributes: Array<Dictionary<unknown> | undefined> = [];

  // Where a read was cut at its row limit - see getCutReadCompleteFrom.
  let dataCompleteFrom: Date | undefined = undefined;

  /*
   * One breakdown per query, in query order. A ratio template has two
   * queries (used ÷ allocatable) and a formula; keeping a single
   * breakdown that each query overwrote left the DENOMINATOR's scan in
   * the email — every node's allocatable bytes under a "> 85%" criteria.
   */
  const kubernetesResourceBreakdowns: Array<KubernetesResourceBreakdown> = [];
  const pendingKubernetesBreakdownScans: Array<
    () => Promise<KubernetesResourceBreakdown | undefined>
  > = [];

  const metricViewConfig: MetricsViewConfig = getNormalizedMetricViewConfig(
    kubernetesMonitorConfig.metricViewConfig,
  );

  const groupByAttributeKeys: Array<string> = collectGroupByAttributeKeys(
    metricViewConfig.queryConfigs,
  );

  /*
   * The cluster's pods that have finished (Succeeded or Failed): their
   * containers' requests hold nothing on a node any more, but the
   * k8s_cluster receiver still reports them. Read once, and only for a step
   * that reads a request metric (KubernetesFinishedPods).
   */
  let finishedPodUids: Array<string> | undefined = undefined;

  for (const queryConfig of metricViewConfig.queryConfigs) {
    const metricName: string =
      (queryConfig.metricQueryData?.filterData?.metricName as string) || "";

    const query: Query<Metric> = {
      projectId: data.projectId,
      time: startAndEndDate,
      name: metricName,
    };

    // Start with any user-defined attribute filters
    const attributes: Dictionary<string> = {};

    if (
      queryConfig.metricQueryData &&
      queryConfig.metricQueryData.filterData &&
      queryConfig.metricQueryData.filterData.attributes &&
      Object.keys(queryConfig.metricQueryData.filterData.attributes).length > 0
    ) {
      Object.assign(
        attributes,
        queryConfig.metricQueryData.filterData.attributes,
      );
    }

    // Add Kubernetes-specific attribute filters (ClickHouse stores these with "resource." prefix)
    if (kubernetesMonitorConfig.clusterIdentifier) {
      attributes["resource.k8s.cluster.name"] =
        kubernetesMonitorConfig.clusterIdentifier;
    }

    if (kubernetesMonitorConfig.resourceFilters) {
      const resourceFilters: KubernetesResourceFilters =
        kubernetesMonitorConfig.resourceFilters;

      if (resourceFilters.namespace) {
        attributes["resource.k8s.namespace.name"] = resourceFilters.namespace;
      }

      if (resourceFilters.nodeName) {
        attributes["resource.k8s.node.name"] = resourceFilters.nodeName;
      }

      if (resourceFilters.podName) {
        attributes["resource.k8s.pod.name"] = resourceFilters.podName;
      }

      const workloadNameAttributeKey: string | null =
        MonitorStepKubernetesMonitorUtil.getWorkloadNameAttributeKey(
          resourceFilters,
        );

      if (workloadNameAttributeKey && resourceFilters.workloadName) {
        attributes[workloadNameAttributeKey] =
          resourceFilters.workloadName.trim();
      }
    }

    let queryAttributes: Dictionary<string | IncludesNone> = attributes;

    if (KubernetesFinishedPods.isScopedMetric(metricName)) {
      if (finishedPodUids === undefined) {
        finishedPodUids = await KubernetesFinishedPods.readFinishedPodUids({
          projectId: data.projectId,
          clusterIdentifier: kubernetesMonitorConfig.clusterIdentifier,
          namespace: kubernetesMonitorConfig.resourceFilters?.namespace,
          startAndEndDate: startAndEndDate,
          isFleetWide: !kubernetesMonitorConfig.clusterIdentifier,
        });
      }

      if (finishedPodUids.length > 0) {
        queryAttributes = {
          ...attributes,
          [FINISHED_POD_UID_ATTRIBUTE]: new IncludesNone(finishedPodUids),
        };
      }
    }

    if (Object.keys(queryAttributes).length > 0) {
      // Built as its own map first: see the Docker Swarm image filter.
      query.attributes = queryAttributes as Dictionary<string>;
    }

    const aggregationType: MetricsAggregationType =
      (queryConfig.metricQueryData?.filterData
        ?.aggegationType as MetricsAggregationType) ||
      MetricsAggregationType.Avg;

    const dataPoints: QueryDataPoints = await readQueryDataPoints({
      query: query,
      aggregationType: aggregationType,
      groupByAttributeKeys: groupByAttributeKeys,
      groupBy: queryConfig.metricQueryData?.groupBy,
      startAndEndDate: startAndEndDate,
      judgesFreshness: judgesFreshness,
    });

    const aggregatedResults: AggregatedResult = dataPoints.aggregatedResult;

    dataCompleteFrom = getLaterDate(dataCompleteFrom, dataPoints.completeFrom);

    logger.debug("Kubernetes monitor aggregated results", {
      service: "workers",
      projectId: data.projectId.toString(),
    });
    logger.debug(aggregatedResults, {
      service: "workers",
      projectId: data.projectId.toString(),
    });

    finalResult.push(aggregatedResults);
    perQueryArrivals.push(dataPoints.arrivals);
    /*
     * Without the pods that have finished, which only say what this window
     * reads: their earlier days are not what they hold now, and a baseline
     * read by a list that moves could not be kept for the hour.
     */
    readAttributes.push(attributes);

    // Fetch raw metrics to extract per-resource Kubernetes context (lazily on breach when enabled)
    const runKubernetesBreakdownScan: () => Promise<
      KubernetesResourceBreakdown | undefined
    > = async (): Promise<KubernetesResourceBreakdown | undefined> => {
      const affectedResources: Array<KubernetesAffectedResource> | undefined =
        await scanAffectedResources({
          query: query,
          projectId: data.projectId,
          platformName: "Kubernetes",
          getIdentity: PlatformResourceIdentity.kubernetes,
          getIdentityKey: PlatformResourceIdentity.kubernetesKey,
        });

      if (!affectedResources) {
        return undefined;
      }

      return {
        clusterName: kubernetesMonitorConfig.clusterIdentifier,
        metricName: metricName,
        metricFriendlyName:
          getKubernetesMetricByMetricName(metricName)?.friendlyName ||
          metricName,
        affectedResources: affectedResources,
        attributes: attributes,
        metricAlias: queryConfig.metricAliasData?.metricVariable,
      };
    };

    if (data.lazyAffectedResources) {
      pendingKubernetesBreakdownScans.push(runKubernetesBreakdownScan);
    } else {
      const breakdown: KubernetesResourceBreakdown | undefined =
        await runKubernetesBreakdownScan();
      if (breakdown) {
        kubernetesResourceBreakdowns.push(breakdown);
      }
    }
  }

  const metricCatalog: QueryMetricCatalog = await loadQueryMetricCatalog({
    queryConfigs: metricViewConfig.queryConfigs,
    projectId: data.projectId,
  });

  const nativeUnitsByMetricName: Map<string, string> =
    metricCatalog.nativeUnitsByMetricName;

  // How the step's formulas read a count with no point in a step.
  const zeroFill: MetricZeroFillOptions = getFormulaZeroFill({
    metricTypes: metricCatalog.metricTypes,
    startAndEndDate: startAndEndDate,
  });

  const unitsByMetricName: Dictionary<string> = buildNativeUnitsByMetricName({
    monitorType: MonitorType.Kubernetes,
    queryConfigs: metricViewConfig.queryConfigs,
    declaredUnitsByMetricName: nativeUnitsByMetricName,
  });

  tagBreakdownsWithMetricUnit({
    breakdowns: kubernetesResourceBreakdowns,
    unitsByMetricName: unitsByMetricName,
  });

  const resultsInDisplayUnit: Array<AggregatedResult> =
    MetricResultUnitConverter.convertQueryResultsToDisplayUnit({
      queryConfigs: metricViewConfig.queryConfigs,
      results: finalResult,
      nativeUnitByMetricName: nativeUnitsByMetricName,
    });

  const resultsWithFormulas: Array<AggregatedResult> =
    await appendFormulaResultsInSlices({
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      aggregatedResults: resultsInDisplayUnit,
      projectId: data.projectId,
      zeroFill: zeroFill,
    });

  let seriesBreakdown: Array<MetricSeriesResult> | undefined =
    groupByAttributeKeys.length > 0
      ? await buildSeriesBreakdownInSlices({
          queryConfigs: metricViewConfig.queryConfigs,
          formulaConfigs: metricViewConfig.formulaConfigs || [],
          perQueryResults: resultsInDisplayUnit,
          perQueryArrivals: perQueryArrivals,
          attributeKeys: groupByAttributeKeys,
          projectId: data.projectId,
          zeroFill: zeroFill,
        })
      : undefined;

  if (!kubernetesMonitorConfig.clusterIdentifier) {
    seriesBreakdown = await injectExpectedAbsentFleetEntitySeries({
      monitorStep: data.monitorStep,
      monitorType: MonitorType.Kubernetes,
      seriesBreakdown,
      groupByAttributeKeys,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      projectId: data.projectId,
    });
  }

  const response: MetricMonitorResponse = {
    projectId: data.projectId,
    metricViewConfig: metricViewConfig,
    startAndEndDate: startAndEndDate,
    dataCompleteFrom: dataCompleteFrom,
    metricResultArrivals: getSlotArrivals({
      perQueryArrivals: perQueryArrivals,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs,
      zeroFill: zeroFill,
    }),
    metricResult: resultsWithFormulas,
    queryAttributes: readAttributes,
    monitorId: data.monitorId,
    kubernetesResourceBreakdowns:
      kubernetesResourceBreakdowns.length > 0
        ? kubernetesResourceBreakdowns
        : undefined,
    seriesBreakdown: seriesBreakdown,
    nativeUnitsByMetricName: unitsByMetricName,
  };

  if (data.lazyAffectedResources) {
    attachLazyPlatformBreakdowns({
      response: response,
      scans: pendingKubernetesBreakdownScans,
      unitsByMetricName: unitsByMetricName,
      assign: (
        target: MetricMonitorResponse,
        breakdowns: Array<KubernetesResourceBreakdown>,
      ): void => {
        target.kubernetesResourceBreakdowns = breakdowns;
      },
    });
  }

  return response;
};

type MonitorDockerFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}) => Promise<MetricMonitorResponse>;

export const monitorDocker: MonitorDockerFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}): Promise<MetricMonitorResponse> => {
  const dockerMonitorConfig: MonitorStepDockerMonitor | undefined =
    data.monitorStep.data?.dockerMonitor;

  if (!dockerMonitorConfig) {
    throw new BadDataException("Docker monitor config is missing");
  }

  const startAndEndDate: InBetween<Date> = TelemetryCheckWindow.ofRollingTime(
    dockerMonitorConfig.rollingTime || RollingTime.Past1Minute,
    data.evaluateUntil,
  );

  const finalResult: Array<AggregatedResult> = [];

  // When each query's series got their data, where that was read.
  const perQueryArrivals: Array<QueryArrivals | null> = [];
  const judgesFreshness: boolean = stepJudgesFreshness(data.monitorStep);

  // What each query was read with, for what it is judged against.
  const readAttributes: Array<Dictionary<unknown> | undefined> = [];

  // Where a read was cut at its row limit - see getCutReadCompleteFrom.
  let dataCompleteFrom: Date | undefined = undefined;

  const metricViewConfig: MetricsViewConfig = getNormalizedMetricViewConfig(
    dockerMonitorConfig.metricViewConfig,
  );

  const groupByAttributeKeys: Array<string> = collectGroupByAttributeKeys(
    metricViewConfig.queryConfigs,
  );

  for (const queryConfig of metricViewConfig.queryConfigs) {
    const metricName: string =
      (queryConfig.metricQueryData?.filterData?.metricName as string) || "";

    const query: Query<Metric> = {
      projectId: data.projectId,
      time: startAndEndDate,
      name: metricName,
    };

    // Start with any user-defined attribute filters
    const attributes: Dictionary<string> = {};

    if (
      queryConfig.metricQueryData &&
      queryConfig.metricQueryData.filterData &&
      queryConfig.metricQueryData.filterData.attributes &&
      Object.keys(queryConfig.metricQueryData.filterData.attributes).length > 0
    ) {
      Object.assign(
        attributes,
        queryConfig.metricQueryData.filterData.attributes,
      );
    }

    // Add Docker-specific attribute filters
    if (dockerMonitorConfig.hostIdentifier) {
      attributes["resource.host.name"] = dockerMonitorConfig.hostIdentifier;
    }

    // Always filter by Docker runtime
    attributes["resource.container.runtime"] = "docker";

    if (dockerMonitorConfig.containerFilters) {
      const containerFilters: DockerContainerFilters =
        dockerMonitorConfig.containerFilters;

      if (containerFilters.containerName) {
        attributes["resource.container.name"] = containerFilters.containerName;
      }

      if (containerFilters.containerImage) {
        attributes["resource.container.image.name"] =
          containerFilters.containerImage;
      }
    }

    if (Object.keys(attributes).length > 0) {
      query.attributes = attributes;
    }

    const aggregationType: MetricsAggregationType =
      (queryConfig.metricQueryData?.filterData
        ?.aggegationType as MetricsAggregationType) ||
      MetricsAggregationType.Avg;

    const dataPoints: QueryDataPoints = await readQueryDataPoints({
      query: query,
      aggregationType: aggregationType,
      groupByAttributeKeys: groupByAttributeKeys,
      groupBy: queryConfig.metricQueryData?.groupBy,
      startAndEndDate: startAndEndDate,
      judgesFreshness: judgesFreshness,
    });

    const aggregatedResults: AggregatedResult = dataPoints.aggregatedResult;

    dataCompleteFrom = getLaterDate(dataCompleteFrom, dataPoints.completeFrom);

    logger.debug("Docker monitor aggregated results", {
      service: "workers",
      projectId: data.projectId.toString(),
    });

    finalResult.push(aggregatedResults);
    perQueryArrivals.push(dataPoints.arrivals);
    readAttributes.push(getReadAttributes(query));
  }

  const metricCatalog: QueryMetricCatalog = await loadQueryMetricCatalog({
    queryConfigs: metricViewConfig.queryConfigs,
    projectId: data.projectId,
  });

  const nativeUnitsByMetricName: Map<string, string> =
    metricCatalog.nativeUnitsByMetricName;

  // How the step's formulas read a count with no point in a step.
  const zeroFill: MetricZeroFillOptions = getFormulaZeroFill({
    metricTypes: metricCatalog.metricTypes,
    startAndEndDate: startAndEndDate,
  });

  const resultsInDisplayUnit: Array<AggregatedResult> =
    MetricResultUnitConverter.convertQueryResultsToDisplayUnit({
      queryConfigs: metricViewConfig.queryConfigs,
      results: finalResult,
      nativeUnitByMetricName: nativeUnitsByMetricName,
    });

  const resultsWithFormulas: Array<AggregatedResult> =
    await appendFormulaResultsInSlices({
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      aggregatedResults: resultsInDisplayUnit,
      projectId: data.projectId,
      zeroFill: zeroFill,
    });

  let seriesBreakdown: Array<MetricSeriesResult> | undefined =
    groupByAttributeKeys.length > 0
      ? await buildSeriesBreakdownInSlices({
          queryConfigs: metricViewConfig.queryConfigs,
          formulaConfigs: metricViewConfig.formulaConfigs || [],
          perQueryResults: resultsInDisplayUnit,
          perQueryArrivals: perQueryArrivals,
          attributeKeys: groupByAttributeKeys,
          projectId: data.projectId,
          zeroFill: zeroFill,
        })
      : undefined;

  if (!dockerMonitorConfig.hostIdentifier) {
    seriesBreakdown = await injectExpectedAbsentFleetEntitySeries({
      monitorStep: data.monitorStep,
      monitorType: MonitorType.Docker,
      seriesBreakdown,
      groupByAttributeKeys,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      projectId: data.projectId,
    });
  }

  return {
    projectId: data.projectId,
    metricViewConfig: metricViewConfig,
    startAndEndDate: startAndEndDate,
    dataCompleteFrom: dataCompleteFrom,
    metricResultArrivals: getSlotArrivals({
      perQueryArrivals: perQueryArrivals,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs,
      zeroFill: zeroFill,
    }),
    metricResult: resultsWithFormulas,
    queryAttributes: readAttributes,
    seriesBreakdown: seriesBreakdown,
    monitorId: data.monitorId,
    nativeUnitsByMetricName: buildNativeUnitsByMetricName({
      monitorType: MonitorType.Docker,
      queryConfigs: metricViewConfig.queryConfigs,
      declaredUnitsByMetricName: nativeUnitsByMetricName,
    }),
  };
};

type MonitorHostFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}) => Promise<MetricMonitorResponse>;

export const monitorHost: MonitorHostFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}): Promise<MetricMonitorResponse> => {
  const hostMonitorConfig: MonitorStepHostMonitor | undefined =
    data.monitorStep.data?.hostMonitor;

  if (!hostMonitorConfig) {
    throw new BadDataException("Host monitor config is missing");
  }

  const startAndEndDate: InBetween<Date> = TelemetryCheckWindow.ofRollingTime(
    hostMonitorConfig.rollingTime || RollingTime.Past1Minute,
    data.evaluateUntil,
  );

  const finalResult: Array<AggregatedResult> = [];

  // When each query's series got their data, where that was read.
  const perQueryArrivals: Array<QueryArrivals | null> = [];
  const judgesFreshness: boolean = stepJudgesFreshness(data.monitorStep);

  // What each query was read with, for what it is judged against.
  const readAttributes: Array<Dictionary<unknown> | undefined> = [];

  // Where a read was cut at its row limit - see getCutReadCompleteFrom.
  let dataCompleteFrom: Date | undefined = undefined;

  const metricViewConfig: MetricsViewConfig = getNormalizedMetricViewConfig(
    hostMonitorConfig.metricViewConfig,
  );

  const groupByAttributeKeys: Array<string> = collectGroupByAttributeKeys(
    metricViewConfig.queryConfigs,
  );

  for (const queryConfig of metricViewConfig.queryConfigs) {
    const metricName: string =
      (queryConfig.metricQueryData?.filterData?.metricName as string) || "";

    const query: Query<Metric> = {
      projectId: data.projectId,
      time: startAndEndDate,
      name: metricName,
    };

    // Start with any user-defined attribute filters
    const attributes: Dictionary<string> = {};

    if (
      queryConfig.metricQueryData &&
      queryConfig.metricQueryData.filterData &&
      queryConfig.metricQueryData.filterData.attributes &&
      Object.keys(queryConfig.metricQueryData.filterData.attributes).length > 0
    ) {
      Object.assign(
        attributes,
        queryConfig.metricQueryData.filterData.attributes,
      );
    }

    /*
     * Scope by host only. Host system.* metrics are host-level, so there is
     * no container.runtime / container.name / container.image filter — unlike
     * the Docker monitor which scopes containers on the host.
     */
    if (hostMonitorConfig.hostIdentifier) {
      attributes["resource.host.name"] = hostMonitorConfig.hostIdentifier;
    }

    if (Object.keys(attributes).length > 0) {
      query.attributes = attributes;
    }

    const aggregationType: MetricsAggregationType =
      (queryConfig.metricQueryData?.filterData
        ?.aggegationType as MetricsAggregationType) ||
      MetricsAggregationType.Avg;

    const dataPoints: QueryDataPoints = await readQueryDataPoints({
      query: query,
      aggregationType: aggregationType,
      groupByAttributeKeys: groupByAttributeKeys,
      groupBy: queryConfig.metricQueryData?.groupBy,
      startAndEndDate: startAndEndDate,
      judgesFreshness: judgesFreshness,
    });

    const aggregatedResults: AggregatedResult = dataPoints.aggregatedResult;

    dataCompleteFrom = getLaterDate(dataCompleteFrom, dataPoints.completeFrom);

    logger.debug("Host monitor aggregated results", {
      service: "workers",
      projectId: data.projectId.toString(),
    });

    finalResult.push(aggregatedResults);
    perQueryArrivals.push(dataPoints.arrivals);
    readAttributes.push(getReadAttributes(query));
  }

  const metricCatalog: QueryMetricCatalog = await loadQueryMetricCatalog({
    queryConfigs: metricViewConfig.queryConfigs,
    projectId: data.projectId,
  });

  const nativeUnitsByMetricName: Map<string, string> =
    metricCatalog.nativeUnitsByMetricName;

  // How the step's formulas read a count with no point in a step.
  const zeroFill: MetricZeroFillOptions = getFormulaZeroFill({
    metricTypes: metricCatalog.metricTypes,
    startAndEndDate: startAndEndDate,
  });

  const resultsInDisplayUnit: Array<AggregatedResult> =
    MetricResultUnitConverter.convertQueryResultsToDisplayUnit({
      queryConfigs: metricViewConfig.queryConfigs,
      results: finalResult,
      nativeUnitByMetricName: nativeUnitsByMetricName,
    });

  const resultsWithFormulas: Array<AggregatedResult> =
    await appendFormulaResultsInSlices({
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      aggregatedResults: resultsInDisplayUnit,
      projectId: data.projectId,
      zeroFill: zeroFill,
    });

  let seriesBreakdown: Array<MetricSeriesResult> | undefined =
    groupByAttributeKeys.length > 0
      ? await buildSeriesBreakdownInSlices({
          queryConfigs: metricViewConfig.queryConfigs,
          formulaConfigs: metricViewConfig.formulaConfigs || [],
          perQueryResults: resultsInDisplayUnit,
          perQueryArrivals: perQueryArrivals,
          attributeKeys: groupByAttributeKeys,
          projectId: data.projectId,
          zeroFill: zeroFill,
        })
      : undefined;

  /*
   * Seed synthetic "no data" series for expected hosts that went silent, so
   * a fleet-wide host-grouped monitor detects an individual host going down
   * (see injectExpectedAbsentHostSeries). Skipped when the monitor is scoped
   * to a single host via hostIdentifier: that scoping lives on the local
   * query attributes (not queryConfig.filterData), so the generic subset
   * guard can't see it, and a single-host monitor already down-detects its
   * one host via the empty-window monitor-level no-data trigger.
   */
  if (!hostMonitorConfig.hostIdentifier) {
    seriesBreakdown = await injectExpectedAbsentHostSeries({
      monitorStep: data.monitorStep,
      seriesBreakdown,
      groupByAttributeKeys,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      projectId: data.projectId,
    });
  }

  return {
    projectId: data.projectId,
    metricViewConfig: metricViewConfig,
    startAndEndDate: startAndEndDate,
    dataCompleteFrom: dataCompleteFrom,
    metricResultArrivals: getSlotArrivals({
      perQueryArrivals: perQueryArrivals,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs,
      zeroFill: zeroFill,
    }),
    metricResult: resultsWithFormulas,
    queryAttributes: readAttributes,
    seriesBreakdown: seriesBreakdown,
    monitorId: data.monitorId,
    nativeUnitsByMetricName: buildNativeUnitsByMetricName({
      monitorType: MonitorType.Host,
      queryConfigs: metricViewConfig.queryConfigs,
      declaredUnitsByMetricName: nativeUnitsByMetricName,
    }),
  };
};

type MonitorPodmanFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}) => Promise<MetricMonitorResponse>;

export const monitorPodman: MonitorPodmanFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}): Promise<MetricMonitorResponse> => {
  const podmanMonitorConfig: MonitorStepPodmanMonitor | undefined =
    data.monitorStep.data?.podmanMonitor;

  if (!podmanMonitorConfig) {
    throw new BadDataException("Podman monitor config is missing");
  }

  const startAndEndDate: InBetween<Date> = TelemetryCheckWindow.ofRollingTime(
    podmanMonitorConfig.rollingTime || RollingTime.Past1Minute,
    data.evaluateUntil,
  );

  const finalResult: Array<AggregatedResult> = [];

  // When each query's series got their data, where that was read.
  const perQueryArrivals: Array<QueryArrivals | null> = [];
  const judgesFreshness: boolean = stepJudgesFreshness(data.monitorStep);

  // What each query was read with, for what it is judged against.
  const readAttributes: Array<Dictionary<unknown> | undefined> = [];

  // Where a read was cut at its row limit - see getCutReadCompleteFrom.
  let dataCompleteFrom: Date | undefined = undefined;

  const metricViewConfig: MetricsViewConfig = getNormalizedMetricViewConfig(
    podmanMonitorConfig.metricViewConfig,
  );

  const groupByAttributeKeys: Array<string> = collectGroupByAttributeKeys(
    metricViewConfig.queryConfigs,
  );

  for (const queryConfig of metricViewConfig.queryConfigs) {
    const metricName: string =
      (queryConfig.metricQueryData?.filterData?.metricName as string) || "";

    const query: Query<Metric> = {
      projectId: data.projectId,
      time: startAndEndDate,
      name: metricName,
    };

    // Start with any user-defined attribute filters
    const attributes: Dictionary<string> = {};

    if (
      queryConfig.metricQueryData &&
      queryConfig.metricQueryData.filterData &&
      queryConfig.metricQueryData.filterData.attributes &&
      Object.keys(queryConfig.metricQueryData.filterData.attributes).length > 0
    ) {
      Object.assign(
        attributes,
        queryConfig.metricQueryData.filterData.attributes,
      );
    }

    // Add Podman-specific attribute filters
    if (podmanMonitorConfig.hostIdentifier) {
      attributes["resource.host.name"] = podmanMonitorConfig.hostIdentifier;
    }

    // Always filter by Podman runtime
    attributes["resource.container.runtime"] = "podman";

    if (podmanMonitorConfig.containerFilters) {
      const containerFilters: PodmanContainerFilters =
        podmanMonitorConfig.containerFilters;

      if (containerFilters.containerName) {
        attributes["resource.container.name"] = containerFilters.containerName;
      }

      if (containerFilters.containerImage) {
        attributes["resource.container.image.name"] =
          containerFilters.containerImage;
      }
    }

    if (Object.keys(attributes).length > 0) {
      query.attributes = attributes;
    }

    const aggregationType: MetricsAggregationType =
      (queryConfig.metricQueryData?.filterData
        ?.aggegationType as MetricsAggregationType) ||
      MetricsAggregationType.Avg;

    const dataPoints: QueryDataPoints = await readQueryDataPoints({
      query: query,
      aggregationType: aggregationType,
      groupByAttributeKeys: groupByAttributeKeys,
      groupBy: queryConfig.metricQueryData?.groupBy,
      startAndEndDate: startAndEndDate,
      judgesFreshness: judgesFreshness,
    });

    const aggregatedResults: AggregatedResult = dataPoints.aggregatedResult;

    dataCompleteFrom = getLaterDate(dataCompleteFrom, dataPoints.completeFrom);

    logger.debug("Podman monitor aggregated results", {
      service: "workers",
      projectId: data.projectId.toString(),
    });

    finalResult.push(aggregatedResults);
    perQueryArrivals.push(dataPoints.arrivals);
    readAttributes.push(getReadAttributes(query));
  }

  const metricCatalog: QueryMetricCatalog = await loadQueryMetricCatalog({
    queryConfigs: metricViewConfig.queryConfigs,
    projectId: data.projectId,
  });

  const nativeUnitsByMetricName: Map<string, string> =
    metricCatalog.nativeUnitsByMetricName;

  // How the step's formulas read a count with no point in a step.
  const zeroFill: MetricZeroFillOptions = getFormulaZeroFill({
    metricTypes: metricCatalog.metricTypes,
    startAndEndDate: startAndEndDate,
  });

  const resultsInDisplayUnit: Array<AggregatedResult> =
    MetricResultUnitConverter.convertQueryResultsToDisplayUnit({
      queryConfigs: metricViewConfig.queryConfigs,
      results: finalResult,
      nativeUnitByMetricName: nativeUnitsByMetricName,
    });

  const resultsWithFormulas: Array<AggregatedResult> =
    await appendFormulaResultsInSlices({
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      aggregatedResults: resultsInDisplayUnit,
      projectId: data.projectId,
      zeroFill: zeroFill,
    });

  let seriesBreakdown: Array<MetricSeriesResult> | undefined =
    groupByAttributeKeys.length > 0
      ? await buildSeriesBreakdownInSlices({
          queryConfigs: metricViewConfig.queryConfigs,
          formulaConfigs: metricViewConfig.formulaConfigs || [],
          perQueryResults: resultsInDisplayUnit,
          perQueryArrivals: perQueryArrivals,
          attributeKeys: groupByAttributeKeys,
          projectId: data.projectId,
          zeroFill: zeroFill,
        })
      : undefined;

  if (!podmanMonitorConfig.hostIdentifier) {
    seriesBreakdown = await injectExpectedAbsentFleetEntitySeries({
      monitorStep: data.monitorStep,
      monitorType: MonitorType.Podman,
      seriesBreakdown,
      groupByAttributeKeys,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      projectId: data.projectId,
    });
  }

  return {
    projectId: data.projectId,
    metricViewConfig: metricViewConfig,
    startAndEndDate: startAndEndDate,
    dataCompleteFrom: dataCompleteFrom,
    metricResultArrivals: getSlotArrivals({
      perQueryArrivals: perQueryArrivals,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs,
      zeroFill: zeroFill,
    }),
    metricResult: resultsWithFormulas,
    queryAttributes: readAttributes,
    seriesBreakdown: seriesBreakdown,
    monitorId: data.monitorId,
    nativeUnitsByMetricName: buildNativeUnitsByMetricName({
      monitorType: MonitorType.Podman,
      queryConfigs: metricViewConfig.queryConfigs,
      declaredUnitsByMetricName: nativeUnitsByMetricName,
    }),
  };
};

type MonitorProxmoxFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}) => Promise<MetricMonitorResponse>;

type MonitorOpenStackFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}) => Promise<MetricMonitorResponse>;

export const monitorProxmox: MonitorProxmoxFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}): Promise<MetricMonitorResponse> => {
  const proxmoxMonitorConfig: MonitorStepProxmoxMonitor | undefined =
    data.monitorStep.data?.proxmoxMonitor;

  if (!proxmoxMonitorConfig) {
    throw new BadDataException("Proxmox monitor config is missing");
  }

  const startAndEndDate: InBetween<Date> = TelemetryCheckWindow.ofRollingTime(
    proxmoxMonitorConfig.rollingTime || RollingTime.Past1Minute,
    data.evaluateUntil,
  );

  const finalResult: Array<AggregatedResult> = [];

  // When each query's series got their data, where that was read.
  const perQueryArrivals: Array<QueryArrivals | null> = [];
  const judgesFreshness: boolean = stepJudgesFreshness(data.monitorStep);

  // What each query was read with, for what it is judged against.
  const readAttributes: Array<Dictionary<unknown> | undefined> = [];

  // Where a read was cut at its row limit - see getCutReadCompleteFrom.
  let dataCompleteFrom: Date | undefined = undefined;

  // One breakdown per query, in query order — see monitorKubernetes.
  const proxmoxResourceBreakdowns: Array<ProxmoxResourceBreakdown> = [];
  const pendingProxmoxBreakdownScans: Array<
    () => Promise<ProxmoxResourceBreakdown | undefined>
  > = [];

  const metricViewConfig: MetricsViewConfig = getNormalizedMetricViewConfig(
    proxmoxMonitorConfig.metricViewConfig,
  );

  const groupByAttributeKeys: Array<string> = collectGroupByAttributeKeys(
    metricViewConfig.queryConfigs,
  );

  for (const queryConfig of metricViewConfig.queryConfigs) {
    const metricName: string =
      (queryConfig.metricQueryData?.filterData?.metricName as string) || "";

    const query: Query<Metric> = {
      projectId: data.projectId,
      time: startAndEndDate,
      name: metricName,
    };

    // Start with any user-defined attribute filters
    const attributes: Dictionary<string> = {};

    if (
      queryConfig.metricQueryData &&
      queryConfig.metricQueryData.filterData &&
      queryConfig.metricQueryData.filterData.attributes &&
      Object.keys(queryConfig.metricQueryData.filterData.attributes).length > 0
    ) {
      Object.assign(
        attributes,
        queryConfig.metricQueryData.filterData.attributes,
      );
    }

    /*
     * Always scope to the cluster via the `proxmox.cluster.name`
     * resource attribute the Proxmox Agent stamps on every batch.
     */
    if (proxmoxMonitorConfig.clusterIdentifier) {
      attributes["resource.proxmox.cluster.name"] =
        proxmoxMonitorConfig.clusterIdentifier;
    }

    /*
     * Proxmox-specific resource filters. pve-exporter keeps resource
     * identity in datapoint labels (stored unprefixed): every metric
     * carries an `id` label (`node/pve1`, `qemu/100`, `lxc/101`,
     * `storage/local`) which the agent's OTTL transform splits into the
     * `pve.scope` / `pve.type` / `pve.id` datapoint attributes. The
     * `name` label only exists on the pve_*_info metadata series, so
     * filters never target it. guestId (an exact raw `id` value) wins
     * over the other filters; nodeName scopes to the node's OWN series
     * via pve.scope + pve.id equality (for nodes, pve.id IS the node
     * name).
     */
    if (proxmoxMonitorConfig.resourceFilters) {
      const resourceFilters: ProxmoxResourceFilters =
        proxmoxMonitorConfig.resourceFilters;

      if (resourceFilters.guestId) {
        attributes["id"] = resourceFilters.guestId;
      } else if (resourceFilters.nodeName) {
        attributes["pve.scope"] = ProxmoxResourceScope.Node;
        attributes["pve.id"] = resourceFilters.nodeName;
      } else {
        if (resourceFilters.scope) {
          attributes["pve.scope"] = resourceFilters.scope;
        }

        if (resourceFilters.pveId) {
          attributes["pve.id"] = resourceFilters.pveId;
        }
      }
    }

    if (Object.keys(attributes).length > 0) {
      query.attributes = attributes;
    }

    const aggregationType: MetricsAggregationType =
      (queryConfig.metricQueryData?.filterData
        ?.aggegationType as MetricsAggregationType) ||
      MetricsAggregationType.Avg;

    const dataPoints: QueryDataPoints = await readQueryDataPoints({
      query: query,
      aggregationType: aggregationType,
      groupByAttributeKeys: groupByAttributeKeys,
      groupBy: queryConfig.metricQueryData?.groupBy,
      startAndEndDate: startAndEndDate,
      judgesFreshness: judgesFreshness,
    });

    const aggregatedResults: AggregatedResult = dataPoints.aggregatedResult;

    dataCompleteFrom = getLaterDate(dataCompleteFrom, dataPoints.completeFrom);

    logger.debug("Proxmox monitor aggregated results", {
      service: "workers",
      projectId: data.projectId.toString(),
    });

    finalResult.push(aggregatedResults);
    perQueryArrivals.push(dataPoints.arrivals);
    readAttributes.push(getReadAttributes(query));

    // Fetch raw metrics to extract per-resource Proxmox context (lazily on breach when enabled)
    const runProxmoxBreakdownScan: () => Promise<
      ProxmoxResourceBreakdown | undefined
    > = async (): Promise<ProxmoxResourceBreakdown | undefined> => {
      const affectedResources: Array<ProxmoxAffectedResource> | undefined =
        await scanAffectedResources({
          query: query,
          projectId: data.projectId,
          platformName: "Proxmox",
          getIdentity: PlatformResourceIdentity.proxmox,
          getIdentityKey: PlatformResourceIdentity.proxmoxKey,
        });

      if (!affectedResources) {
        return undefined;
      }

      return {
        clusterName: proxmoxMonitorConfig.clusterIdentifier,
        metricName: metricName,
        metricFriendlyName:
          getProxmoxMetricByMetricName(metricName)?.friendlyName || metricName,
        affectedResources: affectedResources,
        attributes: attributes,
        metricAlias: queryConfig.metricAliasData?.metricVariable,
      };
    };

    if (data.lazyAffectedResources) {
      pendingProxmoxBreakdownScans.push(runProxmoxBreakdownScan);
    } else {
      const breakdown: ProxmoxResourceBreakdown | undefined =
        await runProxmoxBreakdownScan();
      if (breakdown) {
        proxmoxResourceBreakdowns.push(breakdown);
      }
    }
  }

  const metricCatalog: QueryMetricCatalog = await loadQueryMetricCatalog({
    queryConfigs: metricViewConfig.queryConfigs,
    projectId: data.projectId,
  });

  const nativeUnitsByMetricName: Map<string, string> =
    metricCatalog.nativeUnitsByMetricName;

  // How the step's formulas read a count with no point in a step.
  const zeroFill: MetricZeroFillOptions = getFormulaZeroFill({
    metricTypes: metricCatalog.metricTypes,
    startAndEndDate: startAndEndDate,
  });

  const unitsByMetricName: Dictionary<string> = buildNativeUnitsByMetricName({
    monitorType: MonitorType.Proxmox,
    queryConfigs: metricViewConfig.queryConfigs,
    declaredUnitsByMetricName: nativeUnitsByMetricName,
  });

  tagBreakdownsWithMetricUnit({
    breakdowns: proxmoxResourceBreakdowns,
    unitsByMetricName: unitsByMetricName,
  });

  const resultsInDisplayUnit: Array<AggregatedResult> =
    MetricResultUnitConverter.convertQueryResultsToDisplayUnit({
      queryConfigs: metricViewConfig.queryConfigs,
      results: finalResult,
      nativeUnitByMetricName: nativeUnitsByMetricName,
    });

  const resultsWithFormulas: Array<AggregatedResult> =
    await appendFormulaResultsInSlices({
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      aggregatedResults: resultsInDisplayUnit,
      projectId: data.projectId,
      zeroFill: zeroFill,
    });

  let seriesBreakdown: Array<MetricSeriesResult> | undefined =
    groupByAttributeKeys.length > 0
      ? await buildSeriesBreakdownInSlices({
          queryConfigs: metricViewConfig.queryConfigs,
          formulaConfigs: metricViewConfig.formulaConfigs || [],
          perQueryResults: resultsInDisplayUnit,
          perQueryArrivals: perQueryArrivals,
          attributeKeys: groupByAttributeKeys,
          projectId: data.projectId,
          zeroFill: zeroFill,
        })
      : undefined;

  if (!proxmoxMonitorConfig.clusterIdentifier) {
    seriesBreakdown = await injectExpectedAbsentFleetEntitySeries({
      monitorStep: data.monitorStep,
      monitorType: MonitorType.Proxmox,
      seriesBreakdown,
      groupByAttributeKeys,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      projectId: data.projectId,
    });
  }

  const response: MetricMonitorResponse = {
    projectId: data.projectId,
    metricViewConfig: metricViewConfig,
    startAndEndDate: startAndEndDate,
    dataCompleteFrom: dataCompleteFrom,
    metricResultArrivals: getSlotArrivals({
      perQueryArrivals: perQueryArrivals,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs,
      zeroFill: zeroFill,
    }),
    metricResult: resultsWithFormulas,
    queryAttributes: readAttributes,
    proxmoxResourceBreakdowns:
      proxmoxResourceBreakdowns.length > 0
        ? proxmoxResourceBreakdowns
        : undefined,
    seriesBreakdown: seriesBreakdown,
    monitorId: data.monitorId,
    nativeUnitsByMetricName: unitsByMetricName,
  };

  if (data.lazyAffectedResources) {
    attachLazyPlatformBreakdowns({
      response: response,
      scans: pendingProxmoxBreakdownScans,
      unitsByMetricName: unitsByMetricName,
      assign: (
        target: MetricMonitorResponse,
        breakdowns: Array<ProxmoxResourceBreakdown>,
      ): void => {
        target.proxmoxResourceBreakdowns = breakdowns;
      },
    });
  }

  return response;
};

export const monitorOpenStack: MonitorOpenStackFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}): Promise<MetricMonitorResponse> => {
  const openstackMonitorConfig: MonitorStepOpenStackMonitor | undefined =
    data.monitorStep.data?.openstackMonitor;

  if (!openstackMonitorConfig) {
    throw new BadDataException("OpenStack monitor config is missing");
  }

  const startAndEndDate: InBetween<Date> = TelemetryCheckWindow.ofRollingTime(
    openstackMonitorConfig.rollingTime || RollingTime.Past15Minutes,
    data.evaluateUntil,
  );

  const finalResult: Array<AggregatedResult> = [];

  // When each query's series got their data, where that was read.
  const perQueryArrivals: Array<QueryArrivals | null> = [];
  const judgesFreshness: boolean = stepJudgesFreshness(data.monitorStep);

  // What each query was read with, for what it is judged against.
  const readAttributes: Array<Dictionary<unknown> | undefined> = [];

  // Where a read was cut at its row limit - see getCutReadCompleteFrom.
  let dataCompleteFrom: Date | undefined = undefined;

  // One breakdown per query, in query order — see monitorKubernetes.
  const openStackResourceBreakdowns: Array<OpenStackResourceBreakdown> = [];
  const pendingOpenStackBreakdownScans: Array<
    () => Promise<OpenStackResourceBreakdown | undefined>
  > = [];

  const metricViewConfig: MetricsViewConfig = getNormalizedMetricViewConfig(
    openstackMonitorConfig.metricViewConfig,
  );

  const groupByAttributeKeys: Array<string> = collectGroupByAttributeKeys(
    metricViewConfig.queryConfigs,
  );

  for (const queryConfig of metricViewConfig.queryConfigs) {
    const metricName: string =
      (queryConfig.metricQueryData?.filterData?.metricName as string) || "";

    const query: Query<Metric> = {
      projectId: data.projectId,
      time: startAndEndDate,
      name: metricName,
    };

    // Start with any user-defined attribute filters
    const attributes: Dictionary<string> = {};

    if (
      queryConfig.metricQueryData &&
      queryConfig.metricQueryData.filterData &&
      queryConfig.metricQueryData.filterData.attributes &&
      Object.keys(queryConfig.metricQueryData.filterData.attributes).length > 0
    ) {
      Object.assign(
        attributes,
        queryConfig.metricQueryData.filterData.attributes,
      );
    }

    /*
     * Always scope to the cloud via the `openstack.cloud.name` resource attribute
     * the OpenStack Agent stamps on every batch.
     */
    if (openstackMonitorConfig.cloudIdentifier) {
      attributes[OPENSTACK_CLOUD_RESOURCE_ATTRIBUTE] =
        openstackMonitorConfig.cloudIdentifier;
    }

    /*
     * Each filter is equality on the exporter label it maps to on this series,
     * since the exporter does not spell a label the same way on every one.
     */
    Object.assign(
      attributes,
      getOpenStackFilterAttributes({
        resourceFilters: openstackMonitorConfig.resourceFilters,
        seriesLabels:
          getOpenStackMetricByMetricName(metricName)?.identityAttributes,
      }),
    );

    if (Object.keys(attributes).length > 0) {
      query.attributes = attributes;
    }

    const aggregationType: MetricsAggregationType =
      (queryConfig.metricQueryData?.filterData
        ?.aggegationType as MetricsAggregationType) ||
      MetricsAggregationType.Max;

    const dataPoints: QueryDataPoints = await readQueryDataPoints({
      query: query,
      aggregationType: aggregationType,
      groupByAttributeKeys: getOpenStackGroupByKeysForMetric({
        metricName: metricName,
        groupByAttributeKeys: groupByAttributeKeys,
      }),
      groupBy: queryConfig.metricQueryData?.groupBy,
      startAndEndDate: startAndEndDate,
      judgesFreshness: judgesFreshness,
    });

    const aggregatedResults: AggregatedResult = alignOpenStackSeriesLabels({
      metricName: metricName,
      aggregatedResult: dataPoints.aggregatedResult,
    });

    dataCompleteFrom = getLaterDate(dataCompleteFrom, dataPoints.completeFrom);

    logger.debug("OpenStack monitor aggregated results", {
      service: "workers",
      projectId: data.projectId.toString(),
    });

    finalResult.push(aggregatedResults);
    perQueryArrivals.push(dataPoints.arrivals);
    readAttributes.push(getReadAttributes(query));

    // The anchor names no part of the cloud, so there is nothing of it to list.
    if (
      queryConfig.metricAliasData?.metricVariable !==
      OPENSTACK_ANCHOR_METRIC_ALIAS
    ) {
      const runOpenStackBreakdownScan: () => Promise<
        OpenStackResourceBreakdown | undefined
      > = async (): Promise<OpenStackResourceBreakdown | undefined> => {
        const affectedResources: Array<OpenStackAffectedResource> | undefined =
          await scanAffectedResources({
            query: query,
            projectId: data.projectId,
            platformName: "OpenStack",
            getIdentity: PlatformResourceIdentity.openstack,
            getIdentityKey: PlatformResourceIdentity.openstackKey,
          });

        if (!affectedResources) {
          return undefined;
        }

        return {
          cloudName: openstackMonitorConfig.cloudIdentifier,
          metricName: metricName,
          metricFriendlyName:
            getOpenStackMetricByMetricName(metricName)?.friendlyName ||
            metricName,
          affectedResources: affectedResources,
          attributes: attributes,
          metricAlias: queryConfig.metricAliasData?.metricVariable,
        };
      };

      if (data.lazyAffectedResources) {
        pendingOpenStackBreakdownScans.push(runOpenStackBreakdownScan);
      } else {
        const breakdown: OpenStackResourceBreakdown | undefined =
          await runOpenStackBreakdownScan();
        if (breakdown) {
          openStackResourceBreakdowns.push(breakdown);
        }
      }
    }
  }

  const metricCatalog: QueryMetricCatalog = await loadQueryMetricCatalog({
    queryConfigs: metricViewConfig.queryConfigs,
    projectId: data.projectId,
  });

  const nativeUnitsByMetricName: Map<string, string> =
    metricCatalog.nativeUnitsByMetricName;

  // How the step's formulas read a count with no point in a step.
  const zeroFill: MetricZeroFillOptions = getFormulaZeroFill({
    metricTypes: metricCatalog.metricTypes,
    startAndEndDate: startAndEndDate,
  });

  const unitsByMetricName: Dictionary<string> = buildNativeUnitsByMetricName({
    monitorType: MonitorType.OpenStack,
    queryConfigs: metricViewConfig.queryConfigs,
    declaredUnitsByMetricName: nativeUnitsByMetricName,
  });

  tagBreakdownsWithMetricUnit({
    breakdowns: openStackResourceBreakdowns,
    unitsByMetricName: unitsByMetricName,
  });

  const resultsInDisplayUnit: Array<AggregatedResult> =
    MetricResultUnitConverter.convertQueryResultsToDisplayUnit({
      queryConfigs: metricViewConfig.queryConfigs,
      results: finalResult,
      nativeUnitByMetricName: nativeUnitsByMetricName,
    });

  const resultsWithFormulas: Array<AggregatedResult> =
    await appendFormulaResultsInSlices({
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      aggregatedResults: resultsInDisplayUnit,
      projectId: data.projectId,
      zeroFill: zeroFill,
    });

  const allSeries: Array<MetricSeriesResult> | undefined =
    groupByAttributeKeys.length > 0
      ? await buildSeriesBreakdownInSlices({
          queryConfigs: metricViewConfig.queryConfigs,
          formulaConfigs: metricViewConfig.formulaConfigs || [],
          perQueryResults: resultsInDisplayUnit,
          perQueryArrivals: perQueryArrivals,
          attributeKeys: groupByAttributeKeys,
          projectId: data.projectId,
          zeroFill: zeroFill,
        })
      : undefined;

  let seriesBreakdown: Array<MetricSeriesResult> | undefined =
    allSeries && openstackMonitorConfig.onlyWhereSeen
      ? await OpenStackMachinesSeen.keepMachinesSeenWith({
          projectId: data.projectId,
          cloudIdentifier: openstackMonitorConfig.cloudIdentifier,
          fact: openstackMonitorConfig.onlyWhereSeen,
          series: allSeries,
        })
      : allSeries;

  if (!openstackMonitorConfig.cloudIdentifier) {
    seriesBreakdown = await injectExpectedAbsentFleetEntitySeries({
      monitorStep: data.monitorStep,
      monitorType: MonitorType.OpenStack,
      seriesBreakdown,
      groupByAttributeKeys,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      projectId: data.projectId,
    });
  }

  const response: MetricMonitorResponse = {
    projectId: data.projectId,
    metricViewConfig: metricViewConfig,
    startAndEndDate: startAndEndDate,
    dataCompleteFrom: dataCompleteFrom,
    metricResultArrivals: getSlotArrivals({
      perQueryArrivals: perQueryArrivals,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs,
      zeroFill: zeroFill,
    }),
    metricResult: resultsWithFormulas,
    queryAttributes: readAttributes,
    openStackResourceBreakdowns:
      openStackResourceBreakdowns.length > 0
        ? openStackResourceBreakdowns
        : undefined,
    seriesBreakdown: seriesBreakdown,
    monitorId: data.monitorId,
    nativeUnitsByMetricName: unitsByMetricName,
  };

  if (data.lazyAffectedResources) {
    attachLazyPlatformBreakdowns({
      response: response,
      scans: pendingOpenStackBreakdownScans,
      unitsByMetricName: unitsByMetricName,
      assign: (
        target: MetricMonitorResponse,
        breakdowns: Array<OpenStackResourceBreakdown>,
      ): void => {
        target.openStackResourceBreakdowns = breakdowns;
      },
    });
  }

  return response;
};

type MonitorVMwareFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}) => Promise<MetricMonitorResponse>;

export const monitorVMware: MonitorVMwareFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}): Promise<MetricMonitorResponse> => {
  const vmwareMonitorConfig: MonitorStepVMwareMonitor | undefined =
    data.monitorStep.data?.vmwareMonitor;

  if (!vmwareMonitorConfig) {
    throw new BadDataException("VMware monitor config is missing");
  }

  const startAndEndDate: InBetween<Date> = TelemetryCheckWindow.ofRollingTime(
    vmwareMonitorConfig.rollingTime || RollingTime.Past1Minute,
    data.evaluateUntil,
  );

  const finalResult: Array<AggregatedResult> = [];

  // When each query's series got their data, where that was read.
  const perQueryArrivals: Array<QueryArrivals | null> = [];
  const judgesFreshness: boolean = stepJudgesFreshness(data.monitorStep);

  // What each query was read with, for what it is judged against.
  const readAttributes: Array<Dictionary<unknown> | undefined> = [];

  // Where a read was cut at its row limit - see getCutReadCompleteFrom.
  let dataCompleteFrom: Date | undefined = undefined;

  // One breakdown per query, in query order — see monitorKubernetes.
  const vmwareResourceBreakdowns: Array<VMwareResourceBreakdown> = [];
  const pendingVMwareBreakdownScans: Array<
    () => Promise<VMwareResourceBreakdown | undefined>
  > = [];

  const metricViewConfig: MetricsViewConfig = getNormalizedMetricViewConfig(
    vmwareMonitorConfig.metricViewConfig,
  );

  const groupByAttributeKeys: Array<string> = collectGroupByAttributeKeys(
    metricViewConfig.queryConfigs,
  );

  for (const queryConfig of metricViewConfig.queryConfigs) {
    const metricName: string =
      (queryConfig.metricQueryData?.filterData?.metricName as string) || "";

    const query: Query<Metric> = {
      projectId: data.projectId,
      time: startAndEndDate,
      name: metricName,
    };

    // Start with any user-defined attribute filters
    const attributes: Dictionary<string> = {};

    if (
      queryConfig.metricQueryData &&
      queryConfig.metricQueryData.filterData &&
      queryConfig.metricQueryData.filterData.attributes &&
      Object.keys(queryConfig.metricQueryData.filterData.attributes).length > 0
    ) {
      Object.assign(
        attributes,
        queryConfig.metricQueryData.filterData.attributes,
      );
    }

    /*
     * Always scope to the vCenter via the `vmware.vcenter.name` resource
     * attribute the VMware Agent stamps on every batch (one value per
     * vCenter Server or standalone ESXi host the agent connects to).
     * This is what keeps two vCenters that both have a host called
     * `esx-01` from bleeding into each other's monitors.
     */
    if (vmwareMonitorConfig.vcenterIdentifier) {
      attributes["resource.vmware.vcenter.name"] =
        vmwareMonitorConfig.vcenterIdentifier;
    }

    applyVMwareResourceFilters({
      attributes: attributes,
      resourceFilters: vmwareMonitorConfig.resourceFilters,
    });

    if (Object.keys(attributes).length > 0) {
      query.attributes = attributes;
    }

    const aggregationType: MetricsAggregationType =
      (queryConfig.metricQueryData?.filterData
        ?.aggegationType as MetricsAggregationType) ||
      MetricsAggregationType.Avg;

    const dataPoints: QueryDataPoints = await readQueryDataPoints({
      query: query,
      aggregationType: aggregationType,
      groupByAttributeKeys: groupByAttributeKeys,
      groupBy: queryConfig.metricQueryData?.groupBy,
      startAndEndDate: startAndEndDate,
      judgesFreshness: judgesFreshness,
    });

    const aggregatedResults: AggregatedResult = dataPoints.aggregatedResult;

    dataCompleteFrom = getLaterDate(dataCompleteFrom, dataPoints.completeFrom);

    logger.debug("VMware monitor aggregated results", {
      service: "workers",
      projectId: data.projectId.toString(),
    });

    finalResult.push(aggregatedResults);
    perQueryArrivals.push(dataPoints.arrivals);
    readAttributes.push(getReadAttributes(query));

    /*
     * Fetch raw metrics to extract per-object vSphere context. Best
     * effort: a failure here is logged and the evaluation carries on
     * without the Affected Resources list — it must never fail the monitor.
     */
    const runVMwareBreakdownScan: () => Promise<
      VMwareResourceBreakdown | undefined
    > = async (): Promise<VMwareResourceBreakdown | undefined> => {
      const affectedResources: Array<VMwareAffectedResource> | undefined =
        await scanAffectedResources({
          query: query,
          projectId: data.projectId,
          platformName: "VMware",
          getIdentity: PlatformResourceIdentity.vmware,
          getIdentityKey: PlatformResourceIdentity.vmwareKey,
        });

      if (!affectedResources) {
        return undefined;
      }

      return {
        vcenterName: vmwareMonitorConfig.vcenterIdentifier,
        metricName: metricName,
        metricFriendlyName:
          getVMwareMetricByMetricName(metricName)?.friendlyName || metricName,
        affectedResources: affectedResources,
        attributes: attributes,
        metricAlias: queryConfig.metricAliasData?.metricVariable,
      };
    };

    if (data.lazyAffectedResources) {
      pendingVMwareBreakdownScans.push(runVMwareBreakdownScan);
    } else {
      const breakdown: VMwareResourceBreakdown | undefined =
        await runVMwareBreakdownScan();
      if (breakdown) {
        vmwareResourceBreakdowns.push(breakdown);
      }
    }
  }

  const metricCatalog: QueryMetricCatalog = await loadQueryMetricCatalog({
    queryConfigs: metricViewConfig.queryConfigs,
    projectId: data.projectId,
  });

  const nativeUnitsByMetricName: Map<string, string> =
    metricCatalog.nativeUnitsByMetricName;

  // How the step's formulas read a count with no point in a step.
  const zeroFill: MetricZeroFillOptions = getFormulaZeroFill({
    metricTypes: metricCatalog.metricTypes,
    startAndEndDate: startAndEndDate,
  });

  const unitsByMetricName: Dictionary<string> = buildNativeUnitsByMetricName({
    monitorType: MonitorType.VMware,
    queryConfigs: metricViewConfig.queryConfigs,
    declaredUnitsByMetricName: nativeUnitsByMetricName,
  });

  tagBreakdownsWithMetricUnit({
    breakdowns: vmwareResourceBreakdowns,
    unitsByMetricName: unitsByMetricName,
  });

  const resultsInDisplayUnit: Array<AggregatedResult> =
    MetricResultUnitConverter.convertQueryResultsToDisplayUnit({
      queryConfigs: metricViewConfig.queryConfigs,
      results: finalResult,
      nativeUnitByMetricName: nativeUnitsByMetricName,
    });

  const resultsWithFormulas: Array<AggregatedResult> =
    await appendFormulaResultsInSlices({
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      aggregatedResults: resultsInDisplayUnit,
      projectId: data.projectId,
      zeroFill: zeroFill,
    });

  let seriesBreakdown: Array<MetricSeriesResult> | undefined =
    groupByAttributeKeys.length > 0
      ? await buildSeriesBreakdownInSlices({
          queryConfigs: metricViewConfig.queryConfigs,
          formulaConfigs: metricViewConfig.formulaConfigs || [],
          perQueryResults: resultsInDisplayUnit,
          perQueryArrivals: perQueryArrivals,
          attributeKeys: groupByAttributeKeys,
          projectId: data.projectId,
          zeroFill: zeroFill,
        })
      : undefined;

  if (!vmwareMonitorConfig.vcenterIdentifier) {
    seriesBreakdown = await injectExpectedAbsentFleetEntitySeries({
      monitorStep: data.monitorStep,
      monitorType: MonitorType.VMware,
      seriesBreakdown,
      groupByAttributeKeys,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      projectId: data.projectId,
    });
  }

  const response: MetricMonitorResponse = {
    projectId: data.projectId,
    metricViewConfig: metricViewConfig,
    startAndEndDate: startAndEndDate,
    dataCompleteFrom: dataCompleteFrom,
    metricResultArrivals: getSlotArrivals({
      perQueryArrivals: perQueryArrivals,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs,
      zeroFill: zeroFill,
    }),
    metricResult: resultsWithFormulas,
    queryAttributes: readAttributes,
    vmwareResourceBreakdowns:
      vmwareResourceBreakdowns.length > 0
        ? vmwareResourceBreakdowns
        : undefined,
    seriesBreakdown: seriesBreakdown,
    monitorId: data.monitorId,
    nativeUnitsByMetricName: unitsByMetricName,
  };

  if (data.lazyAffectedResources) {
    attachLazyPlatformBreakdowns({
      response: response,
      scans: pendingVMwareBreakdownScans,
      unitsByMetricName: unitsByMetricName,
      assign: (
        target: MetricMonitorResponse,
        breakdowns: Array<VMwareResourceBreakdown>,
      ): void => {
        target.vmwareResourceBreakdowns = breakdowns;
      },
    });
  }

  return response;
};

type MonitorXcpNgFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}) => Promise<MetricMonitorResponse>;

/*
 * One check of an XCP-ng monitor: every query of the step read for its
 * pool alone, by the pool's XAPI UUID - the `xcp_ng.pool.id` resource
 * attribute the XCP-ng Agent stamps (one OTLP resource per pool, since one
 * Xen Orchestra reports many) - never by its name, which can be empty, can
 * change, and can be the same on two Xen Orchestras. The step's resource
 * filters narrow it further to a scope (host, VM, storage repository, ...),
 * one object by its UUID or one host and its VMs (applyXcpNgResourceFilters,
 * which the dashboard's charts of the monitor share).
 */
export const monitorXcpNg: MonitorXcpNgFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}): Promise<MetricMonitorResponse> => {
  const xcpNgMonitorConfig: MonitorStepXcpNgMonitor | undefined =
    data.monitorStep.data?.xcpNgMonitor;

  if (!xcpNgMonitorConfig) {
    throw new BadDataException(
      "This XCP-ng monitor step has no XCP-ng settings. Edit the monitor and pick its XCP-ng pool.",
    );
  }

  const startAndEndDate: InBetween<Date> = TelemetryCheckWindow.ofRollingTime(
    xcpNgMonitorConfig.rollingTime || RollingTime.Past1Minute,
    data.evaluateUntil,
  );

  const finalResult: Array<AggregatedResult> = [];

  // When each query's series got their data, where that was read.
  const perQueryArrivals: Array<QueryArrivals | null> = [];
  const judgesFreshness: boolean = stepJudgesFreshness(data.monitorStep);

  // What each query was read with, for what it is judged against.
  const readAttributes: Array<Dictionary<unknown> | undefined> = [];

  // Where a read was cut at its row limit - see getCutReadCompleteFrom.
  let dataCompleteFrom: Date | undefined = undefined;

  // One breakdown per query, in query order — see monitorKubernetes.
  const xcpNgResourceBreakdowns: Array<XcpNgResourceBreakdown> = [];
  const pendingXcpNgBreakdownScans: Array<
    () => Promise<XcpNgResourceBreakdown | undefined>
  > = [];

  const poolIdentifier: string = getXcpNgStepPoolIdentifier(
    xcpNgMonitorConfig.poolIdentifier,
  );

  const metricViewConfig: MetricsViewConfig = getNormalizedMetricViewConfig(
    xcpNgMonitorConfig.metricViewConfig,
  );

  const queryConfigs: Array<MetricQueryConfigData> =
    metricViewConfig.queryConfigs;

  const formulaConfigs: Array<MetricFormulaConfigData> =
    metricViewConfig.formulaConfigs;

  const groupByAttributeKeys: Array<string> =
    collectGroupByAttributeKeys(queryConfigs);

  for (const queryConfig of queryConfigs) {
    const metricName: string =
      (queryConfig.metricQueryData?.filterData?.metricName as string) || "";

    const query: Query<Metric> = {
      projectId: data.projectId,
      time: startAndEndDate,
      name: metricName,
    };

    // Start with any user-defined attribute filters
    const attributes: Dictionary<string> = {};

    if (
      queryConfig.metricQueryData &&
      queryConfig.metricQueryData.filterData &&
      queryConfig.metricQueryData.filterData.attributes &&
      Object.keys(queryConfig.metricQueryData.filterData.attributes).length > 0
    ) {
      Object.assign(
        attributes,
        queryConfig.metricQueryData.filterData.attributes,
      );
    }

    // Always the step's own pool, by its UUID.
    if (poolIdentifier) {
      attributes[XCP_NG_POOL_RESOURCE_ATTRIBUTE] = poolIdentifier;
    }

    applyXcpNgResourceFilters({
      attributes: attributes,
      resourceFilters: xcpNgMonitorConfig.resourceFilters,
    });

    if (Object.keys(attributes).length > 0) {
      query.attributes = attributes;
    }

    const aggregationType: MetricsAggregationType =
      (queryConfig.metricQueryData?.filterData
        ?.aggegationType as MetricsAggregationType) ||
      MetricsAggregationType.Avg;

    const dataPoints: QueryDataPoints = await readQueryDataPoints({
      query: query,
      aggregationType: aggregationType,
      groupByAttributeKeys: groupByAttributeKeys,
      groupBy: queryConfig.metricQueryData?.groupBy,
      startAndEndDate: startAndEndDate,
      judgesFreshness: judgesFreshness,
    });

    const aggregatedResults: AggregatedResult = dataPoints.aggregatedResult;

    dataCompleteFrom = getLaterDate(dataCompleteFrom, dataPoints.completeFrom);

    logger.debug("XCP-ng monitor aggregated results", {
      service: "workers",
      projectId: data.projectId.toString(),
    });

    finalResult.push(aggregatedResults);
    perQueryArrivals.push(dataPoints.arrivals);
    readAttributes.push(getReadAttributes(query));

    /*
     * The hosts, VMs and storage repositories behind the values, from the
     * raw datapoints (xcp_ng.scope / xcp_ng.id and Xen Orchestra's name
     * labels). Best effort: a failed scan leaves the Affected Resources
     * list out and never fails the monitor.
     */
    const runXcpNgBreakdownScan: () => Promise<
      XcpNgResourceBreakdown | undefined
    > = async (): Promise<XcpNgResourceBreakdown | undefined> => {
      const affectedResources: Array<XcpNgAffectedResource> | undefined =
        await scanAffectedResources({
          query: query,
          projectId: data.projectId,
          platformName: "XCP-ng",
          getIdentity: PlatformResourceIdentity.xcpNg,
          getIdentityKey: PlatformResourceIdentity.xcpNgKey,
        });

      if (!affectedResources) {
        return undefined;
      }

      return {
        poolIdentifier: poolIdentifier,
        metricName: metricName,
        metricFriendlyName:
          getXcpNgMetricByMetricName(metricName)?.friendlyName || metricName,
        affectedResources: affectedResources,
        attributes: attributes,
        metricAlias: queryConfig.metricAliasData?.metricVariable,
      };
    };

    if (data.lazyAffectedResources) {
      pendingXcpNgBreakdownScans.push(runXcpNgBreakdownScan);
    } else {
      const breakdown: XcpNgResourceBreakdown | undefined =
        await runXcpNgBreakdownScan();
      if (breakdown) {
        xcpNgResourceBreakdowns.push(breakdown);
      }
    }
  }

  const metricCatalog: QueryMetricCatalog = await loadQueryMetricCatalog({
    queryConfigs: queryConfigs,
    projectId: data.projectId,
  });

  const nativeUnitsByMetricName: Map<string, string> =
    metricCatalog.nativeUnitsByMetricName;

  // How the step's formulas read a count with no point in a step.
  const zeroFill: MetricZeroFillOptions = getFormulaZeroFill({
    metricTypes: metricCatalog.metricTypes,
    startAndEndDate: startAndEndDate,
  });

  const unitsByMetricName: Dictionary<string> = buildNativeUnitsByMetricName({
    monitorType: MonitorType.XcpNg,
    queryConfigs: queryConfigs,
    declaredUnitsByMetricName: nativeUnitsByMetricName,
  });

  tagBreakdownsWithMetricUnit({
    breakdowns: xcpNgResourceBreakdowns,
    unitsByMetricName: unitsByMetricName,
  });

  const resultsInDisplayUnit: Array<AggregatedResult> =
    MetricResultUnitConverter.convertQueryResultsToDisplayUnit({
      queryConfigs: queryConfigs,
      results: finalResult,
      nativeUnitByMetricName: nativeUnitsByMetricName,
    });

  const resultsWithFormulas: Array<AggregatedResult> =
    await appendFormulaResultsInSlices({
      queryConfigs: queryConfigs,
      formulaConfigs: formulaConfigs,
      aggregatedResults: resultsInDisplayUnit,
      projectId: data.projectId,
      zeroFill: zeroFill,
    });

  let seriesBreakdown: Array<MetricSeriesResult> | undefined =
    groupByAttributeKeys.length > 0
      ? await buildSeriesBreakdownInSlices({
          queryConfigs: queryConfigs,
          formulaConfigs: formulaConfigs,
          perQueryResults: resultsInDisplayUnit,
          perQueryArrivals: perQueryArrivals,
          attributeKeys: groupByAttributeKeys,
          projectId: data.projectId,
          zeroFill: zeroFill,
        })
      : undefined;

  if (!poolIdentifier) {
    seriesBreakdown = await injectExpectedAbsentFleetEntitySeries({
      monitorStep: data.monitorStep,
      monitorType: MonitorType.XcpNg,
      seriesBreakdown,
      groupByAttributeKeys,
      queryConfigs: queryConfigs,
      formulaConfigs: formulaConfigs,
      projectId: data.projectId,
    });
  }

  const response: MetricMonitorResponse = {
    projectId: data.projectId,
    metricViewConfig: metricViewConfig,
    startAndEndDate: startAndEndDate,
    dataCompleteFrom: dataCompleteFrom,
    metricResultArrivals: getSlotArrivals({
      perQueryArrivals: perQueryArrivals,
      queryConfigs: queryConfigs,
      formulaConfigs: formulaConfigs,
      zeroFill: zeroFill,
    }),
    metricResult: resultsWithFormulas,
    queryAttributes: readAttributes,
    xcpNgResourceBreakdowns:
      xcpNgResourceBreakdowns.length > 0 ? xcpNgResourceBreakdowns : undefined,
    seriesBreakdown: seriesBreakdown,
    monitorId: data.monitorId,
    nativeUnitsByMetricName: unitsByMetricName,
  };

  if (data.lazyAffectedResources) {
    attachLazyPlatformBreakdowns({
      response: response,
      scans: pendingXcpNgBreakdownScans,
      unitsByMetricName: unitsByMetricName,
      assign: (
        target: MetricMonitorResponse,
        breakdowns: Array<XcpNgResourceBreakdown>,
      ): void => {
        target.xcpNgResourceBreakdowns = breakdowns;
      },
    });
  }

  return response;
};

type MonitorIoTFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}) => Promise<MetricMonitorResponse>;

export const monitorIoT: MonitorIoTFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}): Promise<MetricMonitorResponse> => {
  const iotMonitorConfig: MonitorStepIoTMonitor | undefined =
    data.monitorStep.data?.iotMonitor;

  if (!iotMonitorConfig) {
    throw new BadDataException("IoT monitor config is missing");
  }

  const startAndEndDate: InBetween<Date> = TelemetryCheckWindow.ofRollingTime(
    iotMonitorConfig.rollingTime || RollingTime.Past1Minute,
    data.evaluateUntil,
  );

  const finalResult: Array<AggregatedResult> = [];

  // When each query's series got their data, where that was read.
  const perQueryArrivals: Array<QueryArrivals | null> = [];
  const judgesFreshness: boolean = stepJudgesFreshness(data.monitorStep);

  // What each query was read with, for what it is judged against.
  const readAttributes: Array<Dictionary<unknown> | undefined> = [];

  // Where a read was cut at its row limit - see getCutReadCompleteFrom.
  let dataCompleteFrom: Date | undefined = undefined;

  const metricViewConfig: MetricsViewConfig = getNormalizedMetricViewConfig(
    iotMonitorConfig.metricViewConfig,
  );

  const groupByAttributeKeys: Array<string> = collectGroupByAttributeKeys(
    metricViewConfig.queryConfigs,
  );

  for (const queryConfig of metricViewConfig.queryConfigs) {
    const metricName: string =
      (queryConfig.metricQueryData?.filterData?.metricName as string) || "";

    const query: Query<Metric> = {
      projectId: data.projectId,
      time: startAndEndDate,
      name: metricName,
    };

    // Start with any user-defined attribute filters
    const attributes: Dictionary<string> = {};

    if (
      queryConfig.metricQueryData &&
      queryConfig.metricQueryData.filterData &&
      queryConfig.metricQueryData.filterData.attributes &&
      Object.keys(queryConfig.metricQueryData.filterData.attributes).length > 0
    ) {
      Object.assign(
        attributes,
        queryConfig.metricQueryData.filterData.attributes,
      );
    }

    /*
     * Always scope to the fleet via the `iot.fleet.name` resource
     * attribute the IoT agent / gateway stamps on every batch.
     */
    if (iotMonitorConfig.fleetIdentifier) {
      attributes["resource.iot.fleet.name"] = iotMonitorConfig.fleetIdentifier;
    }

    /*
     * IoT-specific resource filters. Device-level data metrics carry a
     * `device.id` datapoint label and, when the device sends it, an
     * `iot.device.type` datapoint attribute (stored unprefixed). The
     * deviceId filter pins an exact device; deviceType narrows to a class
     * of devices.
     *
     * A saved Resource Scope is read and ignored: it matched an `iot.scope`
     * attribute nothing stamps (MQTT and OTLP ingest add `device.id` and
     * the device's own attributes only), and the form set it to Device on
     * every metric picked - so every such monitor read no data at all.
     */
    if (iotMonitorConfig.resourceFilters) {
      const resourceFilters: IoTDeviceFilters =
        iotMonitorConfig.resourceFilters;

      if (resourceFilters.deviceId) {
        attributes["device.id"] = resourceFilters.deviceId;
      }

      if (resourceFilters.deviceType) {
        attributes["iot.device.type"] = resourceFilters.deviceType;
      }
    }

    if (Object.keys(attributes).length > 0) {
      /*
       * The fleet matches whatever its case: a fleet is found and created
       * by name case aside (IoTFleetService), and a device publishing into
       * "warehouse" lands in the fleet named "Warehouse" - but its readings
       * keep the case it used, so an exact match left them out of the
       * monitor, and the device was then added back as silent and alerted
       * on. A Wildcard of the escaped name is a case-insensitive exact
       * match. Built as its own map: see the Docker Swarm image filter.
       */
      const fleetName: string = (
        attributes["resource.iot.fleet.name"] || ""
      ).trim();
      const queryAttributes: Dictionary<string | Wildcard<string>> = fleetName
        ? {
            ...attributes,
            "resource.iot.fleet.name": new Wildcard<string>([
              escapeWildcards(fleetName),
            ]),
          }
        : attributes;

      query.attributes = queryAttributes as Dictionary<string>;
    }

    const aggregationType: MetricsAggregationType =
      (queryConfig.metricQueryData?.filterData
        ?.aggegationType as MetricsAggregationType) ||
      MetricsAggregationType.Avg;

    const dataPoints: QueryDataPoints = await readQueryDataPoints({
      query: query,
      aggregationType: aggregationType,
      groupByAttributeKeys: groupByAttributeKeys,
      groupBy: queryConfig.metricQueryData?.groupBy,
      startAndEndDate: startAndEndDate,
      judgesFreshness: judgesFreshness,
    });

    const aggregatedResults: AggregatedResult = dataPoints.aggregatedResult;

    dataCompleteFrom = getLaterDate(dataCompleteFrom, dataPoints.completeFrom);

    logger.debug("IoT monitor aggregated results", {
      service: "workers",
      projectId: data.projectId.toString(),
    });

    finalResult.push(aggregatedResults);
    perQueryArrivals.push(dataPoints.arrivals);
    readAttributes.push(getReadAttributes(query));
  }

  const metricCatalog: QueryMetricCatalog = await loadQueryMetricCatalog({
    queryConfigs: metricViewConfig.queryConfigs,
    projectId: data.projectId,
  });

  const nativeUnitsByMetricName: Map<string, string> =
    metricCatalog.nativeUnitsByMetricName;

  // How the step's formulas read a count with no point in a step.
  const zeroFill: MetricZeroFillOptions = getFormulaZeroFill({
    metricTypes: metricCatalog.metricTypes,
    startAndEndDate: startAndEndDate,
  });

  const resultsInDisplayUnit: Array<AggregatedResult> =
    MetricResultUnitConverter.convertQueryResultsToDisplayUnit({
      queryConfigs: metricViewConfig.queryConfigs,
      results: finalResult,
      nativeUnitByMetricName: nativeUnitsByMetricName,
    });

  const resultsWithFormulas: Array<AggregatedResult> =
    await appendFormulaResultsInSlices({
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      aggregatedResults: resultsInDisplayUnit,
      projectId: data.projectId,
      zeroFill: zeroFill,
    });

  let seriesBreakdown: Array<MetricSeriesResult> | undefined =
    groupByAttributeKeys.length > 0
      ? await buildSeriesBreakdownInSlices({
          queryConfigs: metricViewConfig.queryConfigs,
          formulaConfigs: metricViewConfig.formulaConfigs || [],
          perQueryResults: resultsInDisplayUnit,
          perQueryArrivals: perQueryArrivals,
          attributeKeys: groupByAttributeKeys,
          projectId: data.projectId,
          zeroFill: zeroFill,
        })
      : undefined;

  // Each device on its latest reading (MonitorStepIoTMonitor.judgeLatestReading).
  if (seriesBreakdown && iotMonitorConfig.judgeLatestReading) {
    seriesBreakdown =
      MonitorStepIoTMonitorUtil.keepLatestReadings<MetricSeriesResult>(
        seriesBreakdown,
      );
  }

  /*
   * Seed synthetic "no data" series for REGISTERED devices that went
   * silent, so a per-device-grouped IoT monitor detects an individual
   * device going dark (see injectExpectedAbsentIoTDeviceSeries).
   * Skipped when resourceFilters scope the query to a device subset:
   * those filters live on the local query attributes (not
   * queryConfig.filterData), so the generic subset guard can't see
   * them, and injecting the full registry would over-report absences
   * for out-of-scope devices.
   */
  if (
    iotMonitorConfig.fleetIdentifier &&
    !iotMonitorConfig.resourceFilters?.deviceId &&
    !iotMonitorConfig.resourceFilters?.deviceType &&
    /*
     * A read cut at its row limit (a large fleet) holds only the newest
     * part of the window: a registered device whose readings fell outside
     * it is not silent, and seeding it as absent opened a false Device
     * Offline for it. Silence is judged only on a whole read.
     */
    !dataCompleteFrom
  ) {
    seriesBreakdown = await injectExpectedAbsentIoTDeviceSeries({
      monitorStep: data.monitorStep,
      seriesBreakdown,
      groupByAttributeKeys,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      projectId: data.projectId,
      fleetIdentifier: iotMonitorConfig.fleetIdentifier,
    });
  }

  return {
    projectId: data.projectId,
    metricViewConfig: metricViewConfig,
    startAndEndDate: startAndEndDate,
    dataCompleteFrom: dataCompleteFrom,
    metricResultArrivals: getSlotArrivals({
      perQueryArrivals: perQueryArrivals,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs,
      zeroFill: zeroFill,
    }),
    metricResult: resultsWithFormulas,
    queryAttributes: readAttributes,
    seriesBreakdown: seriesBreakdown,
    monitorId: data.monitorId,
    nativeUnitsByMetricName: buildNativeUnitsByMetricName({
      monitorType: MonitorType.IoTDevice,
      queryConfigs: metricViewConfig.queryConfigs,
      declaredUnitsByMetricName: nativeUnitsByMetricName,
    }),
  };
};

type MonitorDockerSwarmFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}) => Promise<MetricMonitorResponse>;

export const monitorDockerSwarm: MonitorDockerSwarmFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}): Promise<MetricMonitorResponse> => {
  const dockerSwarmMonitorConfig: MonitorStepDockerSwarmMonitor | undefined =
    data.monitorStep.data?.dockerSwarmMonitor;

  if (!dockerSwarmMonitorConfig) {
    throw new BadDataException("Docker Swarm monitor config is missing");
  }

  const startAndEndDate: InBetween<Date> = TelemetryCheckWindow.ofRollingTime(
    dockerSwarmMonitorConfig.rollingTime || RollingTime.Past1Minute,
    data.evaluateUntil,
  );

  const finalResult: Array<AggregatedResult> = [];

  // When each query's series got their data, where that was read.
  const perQueryArrivals: Array<QueryArrivals | null> = [];
  const judgesFreshness: boolean = stepJudgesFreshness(data.monitorStep);

  // What each query was read with, for what it is judged against.
  const readAttributes: Array<Dictionary<unknown> | undefined> = [];

  // Where a read was cut at its row limit - see getCutReadCompleteFrom.
  let dataCompleteFrom: Date | undefined = undefined;

  // One breakdown per query, in query order — see monitorKubernetes.
  const dockerSwarmResourceBreakdowns: Array<DockerSwarmResourceBreakdown> = [];
  const pendingDockerSwarmBreakdownScans: Array<
    () => Promise<DockerSwarmResourceBreakdown | undefined>
  > = [];

  const metricViewConfig: MetricsViewConfig = getNormalizedMetricViewConfig(
    dockerSwarmMonitorConfig.metricViewConfig,
  );

  const groupByAttributeKeys: Array<string> = collectGroupByAttributeKeys(
    metricViewConfig.queryConfigs,
  );

  for (const queryConfig of metricViewConfig.queryConfigs) {
    const metricName: string =
      (queryConfig.metricQueryData?.filterData?.metricName as string) || "";

    const query: Query<Metric> = {
      projectId: data.projectId,
      time: startAndEndDate,
      name: metricName,
    };

    // Start with any user-defined attribute filters
    const attributes: Dictionary<string> = {};

    if (
      queryConfig.metricQueryData &&
      queryConfig.metricQueryData.filterData &&
      queryConfig.metricQueryData.filterData.attributes &&
      Object.keys(queryConfig.metricQueryData.filterData.attributes).length > 0
    ) {
      Object.assign(
        attributes,
        queryConfig.metricQueryData.filterData.attributes,
      );
    }

    /*
     * Always scope to the cluster via the `docker.swarm.cluster.name`
     * RESOURCE attribute the OneUptime Docker Swarm Agent stamps on every
     * batch (stored `resource.`-prefixed in ClickHouse). There is
     * deliberately no `container.runtime` or `host.name` filter: the
     * docker_stats receiver stamps `container.runtime=docker` on a Swarm
     * task's metrics just as on a Docker host's, and the agent never stamps
     * `host.name`, so the cluster name is what tells a Swarm's containers
     * apart.
     */
    if (dockerSwarmMonitorConfig.clusterIdentifier) {
      attributes["resource.docker.swarm.cluster.name"] =
        dockerSwarmMonitorConfig.clusterIdentifier;
    }

    /*
     * Docker Swarm resource filters, all on RESOURCE attributes, which
     * ClickHouse stores `resource.`-prefixed (MonitorStepDockerSwarmMonitor
     * has the whole contract):
     *  - `resource.container.name` (a Swarm task's container is
     *    `<service>.<slot>.<taskid>`) and `resource.container.image.name`,
     *    the container identity the docker_stats receiver carries -- the
     *    same spelling the Docker and Podman paths above use for the same
     *    receiver, the one the templates group by, and the one
     *    OtelMetricsIngestService reads back in bufferDockerSwarmTaskMetric;
     *  - `resource.docker.swarm.service.name`, Swarm's service label on the
     *    task's container, which the agent copies onto its metrics;
     *  - `resource.docker.swarm.node.name`, the node's name the agent stamps.
     * The image matches with or without the digest Swarm pins a task's
     * image to, so it is a Wildcard on the query and stays the typed text
     * in `attributes`, which the breakdown below reports as the filters.
     */
    let containerImageGlobs: Array<string> = [];

    if (dockerSwarmMonitorConfig.resourceFilters) {
      const resourceFilters: DockerSwarmResourceFilters =
        dockerSwarmMonitorConfig.resourceFilters;

      if (resourceFilters.containerName) {
        attributes["resource.container.name"] = resourceFilters.containerName;
      }

      if (resourceFilters.containerImage) {
        containerImageGlobs =
          MonitorStepDockerSwarmMonitorUtil.getContainerImageGlobs(
            resourceFilters.containerImage,
          );

        if (containerImageGlobs.length > 0) {
          attributes["resource.container.image.name"] =
            resourceFilters.containerImage;
        }
      }

      if (resourceFilters.nodeName) {
        attributes["resource.docker.swarm.node.name"] =
          resourceFilters.nodeName;
      }

      if (resourceFilters.serviceName) {
        attributes["resource.docker.swarm.service.name"] =
          resourceFilters.serviceName;
      }
    }

    /*
     * Swarm tasks only: a container Swarm runs for a service carries the
     * service label, and one started any other way on a node (the agent's
     * own, a `docker run`) does not. A Service Name filter scopes to tasks
     * already.
     */
    const isTasksOnly: boolean = Boolean(
      dockerSwarmMonitorConfig.resourceFilters?.tasksOnly &&
        !dockerSwarmMonitorConfig.resourceFilters?.serviceName,
    );

    if (Object.keys(attributes).length > 0 || isTasksOnly) {
      /*
       * Built apart from the query and handed over as the plain map the
       * other monitors give. Written straight into `query.attributes`, the
       * literal with its Wildcard is checked against Query<Metric>'s
       * recursive attribute type, and TypeScript gives up on that (TS2589:
       * type instantiation is excessively deep). The statement generator
       * reads a Wildcard map entry as a LIKE match, and a NotNull one as
       * "the attribute is present".
       */
      const queryAttributes: Dictionary<string | Wildcard<string> | NotNull> = {
        ...attributes,
        ...(containerImageGlobs.length > 0
          ? {
              "resource.container.image.name": new Wildcard<string>(
                containerImageGlobs,
              ),
            }
          : {}),
        ...(isTasksOnly
          ? { [SWARM_TASK_SERVICE_ATTRIBUTE]: new NotNull() }
          : {}),
      };

      query.attributes = queryAttributes as Dictionary<string>;
    }

    const aggregationType: MetricsAggregationType =
      (queryConfig.metricQueryData?.filterData
        ?.aggegationType as MetricsAggregationType) ||
      MetricsAggregationType.Avg;

    const dataPoints: QueryDataPoints = await readQueryDataPoints({
      query: query,
      aggregationType: aggregationType,
      groupByAttributeKeys: groupByAttributeKeys,
      groupBy: queryConfig.metricQueryData?.groupBy,
      startAndEndDate: startAndEndDate,
      judgesFreshness: judgesFreshness,
    });

    const aggregatedResults: AggregatedResult = dataPoints.aggregatedResult;

    dataCompleteFrom = getLaterDate(dataCompleteFrom, dataPoints.completeFrom);

    logger.debug("Docker Swarm monitor aggregated results", {
      service: "workers",
      projectId: data.projectId.toString(),
    });

    finalResult.push(aggregatedResults);
    perQueryArrivals.push(dataPoints.arrivals);
    readAttributes.push(getReadAttributes(query));

    /*
     * Fetch raw metrics to extract per-resource Docker Swarm context.
     * PlatformResourceIdentity.dockerSwarm reads the container identity
     * `resource.`-prefixed, for the same reason as the filter above.
     * Reading the bare key returned undefined for every row, which
     * collapsed the whole "Affected Tasks" breakdown into one anonymous
     * entry keyed "|||" and made MonitorCriteriaEvaluator suppress the
     * Affected Tasks list entirely (hasIdentity was false).
     */
    const runDockerSwarmBreakdownScan: () => Promise<
      DockerSwarmResourceBreakdown | undefined
    > = async (): Promise<DockerSwarmResourceBreakdown | undefined> => {
      const affectedResources: Array<DockerSwarmAffectedResource> | undefined =
        await scanAffectedResources({
          query: query,
          projectId: data.projectId,
          platformName: "Docker Swarm",
          getIdentity: PlatformResourceIdentity.dockerSwarm,
          getIdentityKey: PlatformResourceIdentity.dockerSwarmKey,
        });

      if (!affectedResources) {
        return undefined;
      }

      return {
        clusterName: dockerSwarmMonitorConfig.clusterIdentifier,
        metricName: metricName,
        metricFriendlyName:
          getDockerSwarmMetricByMetricName(metricName)?.friendlyName ||
          metricName,
        affectedResources: affectedResources,
        attributes: attributes,
        metricAlias: queryConfig.metricAliasData?.metricVariable,
      };
    };

    if (data.lazyAffectedResources) {
      pendingDockerSwarmBreakdownScans.push(runDockerSwarmBreakdownScan);
    } else {
      const breakdown: DockerSwarmResourceBreakdown | undefined =
        await runDockerSwarmBreakdownScan();
      if (breakdown) {
        dockerSwarmResourceBreakdowns.push(breakdown);
      }
    }
  }

  const metricCatalog: QueryMetricCatalog = await loadQueryMetricCatalog({
    queryConfigs: metricViewConfig.queryConfigs,
    projectId: data.projectId,
  });

  const nativeUnitsByMetricName: Map<string, string> =
    metricCatalog.nativeUnitsByMetricName;

  // How the step's formulas read a count with no point in a step.
  const zeroFill: MetricZeroFillOptions = getFormulaZeroFill({
    metricTypes: metricCatalog.metricTypes,
    startAndEndDate: startAndEndDate,
  });

  const unitsByMetricName: Dictionary<string> = buildNativeUnitsByMetricName({
    monitorType: MonitorType.DockerSwarm,
    queryConfigs: metricViewConfig.queryConfigs,
    declaredUnitsByMetricName: nativeUnitsByMetricName,
  });

  tagBreakdownsWithMetricUnit({
    breakdowns: dockerSwarmResourceBreakdowns,
    unitsByMetricName: unitsByMetricName,
  });

  const resultsInDisplayUnit: Array<AggregatedResult> =
    MetricResultUnitConverter.convertQueryResultsToDisplayUnit({
      queryConfigs: metricViewConfig.queryConfigs,
      results: finalResult,
      nativeUnitByMetricName: nativeUnitsByMetricName,
    });

  const resultsWithFormulas: Array<AggregatedResult> =
    await appendFormulaResultsInSlices({
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      aggregatedResults: resultsInDisplayUnit,
      projectId: data.projectId,
      zeroFill: zeroFill,
    });

  let seriesBreakdown: Array<MetricSeriesResult> | undefined =
    groupByAttributeKeys.length > 0
      ? await buildSeriesBreakdownInSlices({
          queryConfigs: metricViewConfig.queryConfigs,
          formulaConfigs: metricViewConfig.formulaConfigs || [],
          perQueryResults: resultsInDisplayUnit,
          perQueryArrivals: perQueryArrivals,
          attributeKeys: groupByAttributeKeys,
          projectId: data.projectId,
          zeroFill: zeroFill,
        })
      : undefined;

  if (!dockerSwarmMonitorConfig.clusterIdentifier) {
    seriesBreakdown = await injectExpectedAbsentFleetEntitySeries({
      monitorStep: data.monitorStep,
      monitorType: MonitorType.DockerSwarm,
      seriesBreakdown,
      groupByAttributeKeys,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      projectId: data.projectId,
    });
  }

  const response: MetricMonitorResponse = {
    projectId: data.projectId,
    metricViewConfig: metricViewConfig,
    startAndEndDate: startAndEndDate,
    dataCompleteFrom: dataCompleteFrom,
    metricResultArrivals: getSlotArrivals({
      perQueryArrivals: perQueryArrivals,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs,
      zeroFill: zeroFill,
    }),
    metricResult: resultsWithFormulas,
    queryAttributes: readAttributes,
    dockerSwarmResourceBreakdowns:
      dockerSwarmResourceBreakdowns.length > 0
        ? dockerSwarmResourceBreakdowns
        : undefined,
    seriesBreakdown: seriesBreakdown,
    monitorId: data.monitorId,
    nativeUnitsByMetricName: unitsByMetricName,
  };

  if (data.lazyAffectedResources) {
    attachLazyPlatformBreakdowns({
      response: response,
      scans: pendingDockerSwarmBreakdownScans,
      unitsByMetricName: unitsByMetricName,
      assign: (
        target: MetricMonitorResponse,
        breakdowns: Array<DockerSwarmResourceBreakdown>,
      ): void => {
        target.dockerSwarmResourceBreakdowns = breakdowns;
      },
    });
  }

  return response;
};

type MonitorCephFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}) => Promise<MetricMonitorResponse>;

export const monitorCeph: MonitorCephFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}): Promise<MetricMonitorResponse> => {
  const cephMonitorConfig: MonitorStepCephMonitor | undefined =
    data.monitorStep.data?.cephMonitor;

  if (!cephMonitorConfig) {
    throw new BadDataException("Ceph monitor config is missing");
  }

  const startAndEndDate: InBetween<Date> = TelemetryCheckWindow.ofRollingTime(
    cephMonitorConfig.rollingTime || RollingTime.Past1Minute,
    data.evaluateUntil,
  );

  const finalResult: Array<AggregatedResult> = [];

  // When each query's series got their data, where that was read.
  const perQueryArrivals: Array<QueryArrivals | null> = [];
  const judgesFreshness: boolean = stepJudgesFreshness(data.monitorStep);

  // What each query was read with, for what it is judged against.
  const readAttributes: Array<Dictionary<unknown> | undefined> = [];

  // Where a read was cut at its row limit - see getCutReadCompleteFrom.
  let dataCompleteFrom: Date | undefined = undefined;

  // One breakdown per query, in query order — see monitorKubernetes.
  const cephResourceBreakdowns: Array<CephResourceBreakdown> = [];
  const pendingCephBreakdownScans: Array<
    () => Promise<CephResourceBreakdown | undefined>
  > = [];

  const metricViewConfig: MetricsViewConfig = getNormalizedMetricViewConfig(
    cephMonitorConfig.metricViewConfig,
  );

  const groupByAttributeKeys: Array<string> = collectGroupByAttributeKeys(
    metricViewConfig.queryConfigs,
  );

  for (const queryConfig of metricViewConfig.queryConfigs) {
    const metricName: string =
      (queryConfig.metricQueryData?.filterData?.metricName as string) || "";

    const query: Query<Metric> = {
      projectId: data.projectId,
      time: startAndEndDate,
      name: metricName,
    };

    // Start with any user-defined attribute filters
    const attributes: Dictionary<string> = {};

    if (
      queryConfig.metricQueryData &&
      queryConfig.metricQueryData.filterData &&
      queryConfig.metricQueryData.filterData.attributes &&
      Object.keys(queryConfig.metricQueryData.filterData.attributes).length > 0
    ) {
      Object.assign(
        attributes,
        queryConfig.metricQueryData.filterData.attributes,
      );
    }

    /*
     * Always scope to the cluster via the `ceph.cluster.name`
     * resource attribute the Ceph Agent stamps on every batch.
     */
    if (cephMonitorConfig.clusterIdentifier) {
      attributes["resource.ceph.cluster.name"] =
        cephMonitorConfig.clusterIdentifier;
    }

    /*
     * Ceph-specific resource filters. The mgr prometheus module keeps
     * daemon / pool identity in datapoint labels (stored unprefixed):
     * `ceph_daemon` (e.g. "osd.3", "mon.a") on daemon metrics and
     * `pool_id` on pool data series. The pool name exists only on the
     * ceph_pool_metadata series, so it is never an equality filter
     * here — filter by pool_id and join the metadata series when a
     * display name is needed.
     */
    if (cephMonitorConfig.resourceFilters) {
      const resourceFilters: CephResourceFilters =
        cephMonitorConfig.resourceFilters;

      if (resourceFilters.osdId) {
        attributes["ceph_daemon"] = resourceFilters.osdId;
      }

      if (resourceFilters.poolId) {
        attributes["pool_id"] = resourceFilters.poolId;
      }
    }

    if (Object.keys(attributes).length > 0) {
      query.attributes = attributes;
    }

    const aggregationType: MetricsAggregationType =
      (queryConfig.metricQueryData?.filterData
        ?.aggegationType as MetricsAggregationType) ||
      MetricsAggregationType.Avg;

    const dataPoints: QueryDataPoints = await readQueryDataPoints({
      query: query,
      aggregationType: aggregationType,
      groupByAttributeKeys: groupByAttributeKeys,
      groupBy: queryConfig.metricQueryData?.groupBy,
      startAndEndDate: startAndEndDate,
      judgesFreshness: judgesFreshness,
    });

    const aggregatedResults: AggregatedResult = dataPoints.aggregatedResult;

    dataCompleteFrom = getLaterDate(dataCompleteFrom, dataPoints.completeFrom);

    logger.debug("Ceph monitor aggregated results", {
      service: "workers",
      projectId: data.projectId.toString(),
    });

    finalResult.push(aggregatedResults);
    perQueryArrivals.push(dataPoints.arrivals);
    readAttributes.push(getReadAttributes(query));

    // Fetch raw metrics to extract per-resource Ceph context (lazily on breach when enabled)
    const runCephBreakdownScan: () => Promise<
      CephResourceBreakdown | undefined
    > = async (): Promise<CephResourceBreakdown | undefined> => {
      const affectedResources: Array<CephAffectedResource> | undefined =
        await scanAffectedResources({
          query: query,
          projectId: data.projectId,
          platformName: "Ceph",
          getIdentity: PlatformResourceIdentity.ceph,
          getIdentityKey: PlatformResourceIdentity.cephKey,
        });

      if (!affectedResources) {
        return undefined;
      }

      return {
        clusterName: cephMonitorConfig.clusterIdentifier,
        metricName: metricName,
        metricFriendlyName:
          getCephMetricByMetricName(metricName)?.friendlyName || metricName,
        affectedResources: affectedResources,
        attributes: attributes,
        metricAlias: queryConfig.metricAliasData?.metricVariable,
      };
    };

    if (data.lazyAffectedResources) {
      pendingCephBreakdownScans.push(runCephBreakdownScan);
    } else {
      const breakdown: CephResourceBreakdown | undefined =
        await runCephBreakdownScan();
      if (breakdown) {
        cephResourceBreakdowns.push(breakdown);
      }
    }
  }

  const metricCatalog: QueryMetricCatalog = await loadQueryMetricCatalog({
    queryConfigs: metricViewConfig.queryConfigs,
    projectId: data.projectId,
  });

  const nativeUnitsByMetricName: Map<string, string> =
    metricCatalog.nativeUnitsByMetricName;

  // How the step's formulas read a count with no point in a step.
  const zeroFill: MetricZeroFillOptions = getFormulaZeroFill({
    metricTypes: metricCatalog.metricTypes,
    startAndEndDate: startAndEndDate,
  });

  const unitsByMetricName: Dictionary<string> = buildNativeUnitsByMetricName({
    monitorType: MonitorType.Ceph,
    queryConfigs: metricViewConfig.queryConfigs,
    declaredUnitsByMetricName: nativeUnitsByMetricName,
  });

  tagBreakdownsWithMetricUnit({
    breakdowns: cephResourceBreakdowns,
    unitsByMetricName: unitsByMetricName,
  });

  const resultsInDisplayUnit: Array<AggregatedResult> =
    MetricResultUnitConverter.convertQueryResultsToDisplayUnit({
      queryConfigs: metricViewConfig.queryConfigs,
      results: finalResult,
      nativeUnitByMetricName: nativeUnitsByMetricName,
    });

  const resultsWithFormulas: Array<AggregatedResult> =
    await appendFormulaResultsInSlices({
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      aggregatedResults: resultsInDisplayUnit,
      projectId: data.projectId,
      zeroFill: zeroFill,
    });

  let seriesBreakdown: Array<MetricSeriesResult> | undefined =
    groupByAttributeKeys.length > 0
      ? await buildSeriesBreakdownInSlices({
          queryConfigs: metricViewConfig.queryConfigs,
          formulaConfigs: metricViewConfig.formulaConfigs || [],
          perQueryResults: resultsInDisplayUnit,
          perQueryArrivals: perQueryArrivals,
          attributeKeys: groupByAttributeKeys,
          projectId: data.projectId,
          zeroFill: zeroFill,
        })
      : undefined;

  if (!cephMonitorConfig.clusterIdentifier) {
    seriesBreakdown = await injectExpectedAbsentFleetEntitySeries({
      monitorStep: data.monitorStep,
      monitorType: MonitorType.Ceph,
      seriesBreakdown,
      groupByAttributeKeys,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      projectId: data.projectId,
    });
  }

  const response: MetricMonitorResponse = {
    projectId: data.projectId,
    metricViewConfig: metricViewConfig,
    startAndEndDate: startAndEndDate,
    dataCompleteFrom: dataCompleteFrom,
    metricResultArrivals: getSlotArrivals({
      perQueryArrivals: perQueryArrivals,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs,
      zeroFill: zeroFill,
    }),
    metricResult: resultsWithFormulas,
    queryAttributes: readAttributes,
    cephResourceBreakdowns:
      cephResourceBreakdowns.length > 0 ? cephResourceBreakdowns : undefined,
    seriesBreakdown: seriesBreakdown,
    monitorId: data.monitorId,
    nativeUnitsByMetricName: unitsByMetricName,
  };

  if (data.lazyAffectedResources) {
    attachLazyPlatformBreakdowns({
      response: response,
      scans: pendingCephBreakdownScans,
      unitsByMetricName: unitsByMetricName,
      assign: (
        target: MetricMonitorResponse,
        breakdowns: Array<CephResourceBreakdown>,
      ): void => {
        target.cephResourceBreakdowns = breakdowns;
      },
    });
  }

  return response;
};

type MonitorStorageArrayFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}) => Promise<MetricMonitorResponse>;

export const monitorStorageArray: MonitorStorageArrayFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
  lazyAffectedResources?: boolean | undefined;
}): Promise<MetricMonitorResponse> => {
  const storageArrayMonitorConfig: MonitorStepStorageArrayMonitor | undefined =
    data.monitorStep.data?.storageArrayMonitor;

  if (!storageArrayMonitorConfig) {
    throw new BadDataException("Storage Array monitor config is missing");
  }

  const startAndEndDate: InBetween<Date> = TelemetryCheckWindow.ofRollingTime(
    storageArrayMonitorConfig.rollingTime || RollingTime.Past1Minute,
    data.evaluateUntil,
  );

  const finalResult: Array<AggregatedResult> = [];

  // When each query's series got their data, where that was read.
  const perQueryArrivals: Array<QueryArrivals | null> = [];
  const judgesFreshness: boolean = stepJudgesFreshness(data.monitorStep);

  // What each query was read with, for what it is judged against.
  const readAttributes: Array<Dictionary<unknown> | undefined> = [];

  // Where a read was cut at its row limit - see getCutReadCompleteFrom.
  let dataCompleteFrom: Date | undefined = undefined;

  // One breakdown per query, in query order — see monitorKubernetes.
  const storageArrayResourceBreakdowns: Array<StorageArrayResourceBreakdown> =
    [];
  const pendingStorageArrayBreakdownScans: Array<
    () => Promise<StorageArrayResourceBreakdown | undefined>
  > = [];

  const metricViewConfig: MetricsViewConfig = getNormalizedMetricViewConfig(
    storageArrayMonitorConfig.metricViewConfig,
  );

  const groupByAttributeKeys: Array<string> = collectGroupByAttributeKeys(
    metricViewConfig.queryConfigs,
  );

  for (const queryConfig of metricViewConfig.queryConfigs) {
    const metricName: string =
      (queryConfig.metricQueryData?.filterData?.metricName as string) || "";

    const query: Query<Metric> = {
      projectId: data.projectId,
      time: startAndEndDate,
      name: metricName,
    };

    // Start with any user-defined attribute filters
    const attributes: Dictionary<string> = {};

    if (
      queryConfig.metricQueryData &&
      queryConfig.metricQueryData.filterData &&
      queryConfig.metricQueryData.filterData.attributes &&
      Object.keys(queryConfig.metricQueryData.filterData.attributes).length > 0
    ) {
      Object.assign(
        attributes,
        queryConfig.metricQueryData.filterData.attributes,
      );
    }

    /*
     * Always scope to the array via the `storage.array.name` resource
     * attribute the Storage Array Agent stamps on every batch. This is
     * what keeps two arrays that both have a volume called `vol-01` from
     * bleeding into each other's monitors.
     */
    if (storageArrayMonitorConfig.arrayIdentifier) {
      attributes["resource.storage.array.name"] =
        storageArrayMonitorConfig.arrayIdentifier;
    }

    applyStorageArrayResourceFilters({
      attributes: attributes,
      resourceFilters: storageArrayMonitorConfig.resourceFilters,
      storageSystem: storageArrayMonitorConfig.storageSystem,
      metricName: metricName,
    });

    if (Object.keys(attributes).length > 0) {
      query.attributes = attributes;
    }

    const aggregationType: MetricsAggregationType =
      (queryConfig.metricQueryData?.filterData
        ?.aggegationType as MetricsAggregationType) ||
      MetricsAggregationType.Avg;

    const dataPoints: QueryDataPoints = await readQueryDataPoints({
      query: query,
      aggregationType: aggregationType,
      groupByAttributeKeys: groupByAttributeKeys,
      groupBy: queryConfig.metricQueryData?.groupBy,
      startAndEndDate: startAndEndDate,
      judgesFreshness: judgesFreshness,
    });

    const aggregatedResults: AggregatedResult = dataPoints.aggregatedResult;

    dataCompleteFrom = getLaterDate(dataCompleteFrom, dataPoints.completeFrom);

    logger.debug("Storage Array monitor aggregated results", {
      service: "workers",
      projectId: data.projectId.toString(),
    });

    finalResult.push(aggregatedResults);
    perQueryArrivals.push(dataPoints.arrivals);
    readAttributes.push(getReadAttributes(query));

    // Fetch raw metrics to extract per-object storage array context (lazily on breach when enabled)
    const runStorageArrayBreakdownScan: () => Promise<
      StorageArrayResourceBreakdown | undefined
    > = async (): Promise<StorageArrayResourceBreakdown | undefined> => {
      const affectedResources: Array<StorageArrayAffectedResource> | undefined =
        await scanAffectedResources({
          query: query,
          projectId: data.projectId,
          platformName: "Storage Array",
          getIdentity: PlatformResourceIdentity.storageArray,
          getIdentityKey: PlatformResourceIdentity.storageArrayKey,
        });

      if (!affectedResources) {
        return undefined;
      }

      return {
        arrayName: storageArrayMonitorConfig.arrayIdentifier,
        metricName: metricName,
        /*
         * Pure puts read and write latency (and a dozen other figures) on
         * one metric name, told apart by the `dimension` label, so the
         * friendly name is looked up with the query's filters.
         */
        metricFriendlyName:
          getStorageArrayMetric(metricName, attributes)?.friendlyName ||
          metricName,
        affectedResources: affectedResources,
        attributes: attributes,
        metricAlias: queryConfig.metricAliasData?.metricVariable,
      };
    };

    if (data.lazyAffectedResources) {
      pendingStorageArrayBreakdownScans.push(runStorageArrayBreakdownScan);
    } else {
      const breakdown: StorageArrayResourceBreakdown | undefined =
        await runStorageArrayBreakdownScan();
      if (breakdown) {
        storageArrayResourceBreakdowns.push(breakdown);
      }
    }
  }

  const metricCatalog: QueryMetricCatalog = await loadQueryMetricCatalog({
    queryConfigs: metricViewConfig.queryConfigs,
    projectId: data.projectId,
  });

  const nativeUnitsByMetricName: Map<string, string> =
    metricCatalog.nativeUnitsByMetricName;

  // How the step's formulas read a count with no point in a step.
  const zeroFill: MetricZeroFillOptions = getFormulaZeroFill({
    metricTypes: metricCatalog.metricTypes,
    startAndEndDate: startAndEndDate,
  });

  const unitsByMetricName: Dictionary<string> = buildNativeUnitsByMetricName({
    monitorType: MonitorType.StorageArray,
    queryConfigs: metricViewConfig.queryConfigs,
    declaredUnitsByMetricName: nativeUnitsByMetricName,
  });

  tagBreakdownsWithMetricUnit({
    breakdowns: storageArrayResourceBreakdowns,
    unitsByMetricName: unitsByMetricName,
  });

  const resultsInDisplayUnit: Array<AggregatedResult> =
    MetricResultUnitConverter.convertQueryResultsToDisplayUnit({
      queryConfigs: metricViewConfig.queryConfigs,
      results: finalResult,
      /*
       * The values are in the catalog's units, which the catalog knows per
       * label filter (Pure puts several quantities on one metric name) and
       * an exporter declares per name at best. A query's display unit
       * defaults to the same catalog unit (buildStorageArrayMonitorConfig),
       * so its values are never rescaled; one in another unit of the same
       * family - a latency shown in ms - is converted from the right one.
       */
      nativeUnitByMetricName: new Map<string, string>(
        Object.entries(unitsByMetricName),
      ),
    });

  const resultsWithFormulas: Array<AggregatedResult> =
    await appendFormulaResultsInSlices({
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      aggregatedResults: resultsInDisplayUnit,
      projectId: data.projectId,
      zeroFill: zeroFill,
    });

  let seriesBreakdown: Array<MetricSeriesResult> | undefined =
    groupByAttributeKeys.length > 0
      ? await buildSeriesBreakdownInSlices({
          queryConfigs: metricViewConfig.queryConfigs,
          formulaConfigs: metricViewConfig.formulaConfigs || [],
          perQueryResults: resultsInDisplayUnit,
          perQueryArrivals: perQueryArrivals,
          attributeKeys: groupByAttributeKeys,
          projectId: data.projectId,
          zeroFill: zeroFill,
        })
      : undefined;

  if (!storageArrayMonitorConfig.arrayIdentifier) {
    seriesBreakdown = await injectExpectedAbsentFleetEntitySeries({
      monitorStep: data.monitorStep,
      monitorType: MonitorType.StorageArray,
      seriesBreakdown,
      groupByAttributeKeys,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs || [],
      projectId: data.projectId,
    });
  }

  const response: MetricMonitorResponse = {
    projectId: data.projectId,
    metricViewConfig: metricViewConfig,
    startAndEndDate: startAndEndDate,
    dataCompleteFrom: dataCompleteFrom,
    metricResultArrivals: getSlotArrivals({
      perQueryArrivals: perQueryArrivals,
      queryConfigs: metricViewConfig.queryConfigs,
      formulaConfigs: metricViewConfig.formulaConfigs,
      zeroFill: zeroFill,
    }),
    metricResult: resultsWithFormulas,
    queryAttributes: readAttributes,
    storageArrayResourceBreakdowns:
      storageArrayResourceBreakdowns.length > 0
        ? storageArrayResourceBreakdowns
        : undefined,
    seriesBreakdown: seriesBreakdown,
    monitorId: data.monitorId,
    nativeUnitsByMetricName: unitsByMetricName,
  };

  if (data.lazyAffectedResources) {
    attachLazyPlatformBreakdowns({
      response: response,
      scans: pendingStorageArrayBreakdownScans,
      unitsByMetricName: unitsByMetricName,
      assign: (
        target: MetricMonitorResponse,
        breakdowns: Array<StorageArrayResourceBreakdown>,
      ): void => {
        target.storageArrayResourceBreakdowns = breakdowns;
      },
    });
  }

  return response;
};

type MonitorLogsFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}) => Promise<LogMonitorResponse>;

export const monitorLogs: MonitorLogsFunction = async (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}): Promise<LogMonitorResponse> => {
  /*
   * A telemetry monitor step created on defaults can persist its sub-config
   * as undefined: the create form only writes `logMonitor` once the user
   * edits the log-filter sub-form (the Formik onChange never fires on
   * mount). Throwing here made the queue job fail on every cycle, so
   * MonitorResourceUtil.monitorResource() never ran and the monitor's
   * status/criteria never updated — i.e. "log monitors do not work". Fall
   * back to the default config (the same last-60s, all-services query the
   * UI already previews via `logMonitor || getDefault()`) so the LogCount
   * criteria evaluates instead of erroring. This also revives monitors that
   * were already saved with an empty config, without a data migration.
   */
  const logQuery: MonitorStepLogMonitor =
    data.monitorStep.data?.logMonitor || MonitorStepLogMonitorUtil.getDefault();

  // One clock read: the window counted is the window an anomaly compares.
  const evaluateUntil: Date =
    data.evaluateUntil || OneUptimeDate.getCurrentDate();

  const query: Query<Log> = MonitorStepLogMonitorUtil.toQuery(
    logQuery,
    evaluateUntil,
  );
  query.projectId = data.projectId;

  const groupByAttributes: Array<string> =
    MonitorStepLogMonitorUtil.getGroupByAttributes(logQuery);

  if (groupByAttributes.length > 0) {
    /*
     * A monitor that names the log which resolves a group is judged on the
     * groups still open, and told which ones a log has closed.
     */
    if (MonitorStepLogMonitorUtil.isResolvedByLog(logQuery)) {
      // The same window as the logs it counts: the same clock read.
      const resolvedByQuery: Query<Log> =
        MonitorStepLogMonitorUtil.toResolvedByQuery(logQuery, evaluateUntil);
      resolvedByQuery.projectId = data.projectId;

      return monitorUnresolvedLogGroups({
        query: query,
        resolvedByQuery: resolvedByQuery,
        groupByAttributes: groupByAttributes,
        monitorId: data.monitorId,
        projectId: data.projectId,
      });
    }

    return monitorLogGroups({
      query: query,
      groupByAttributes: groupByAttributes,
      monitorId: data.monitorId,
      projectId: data.projectId,
    });
  }

  const countLogs: PositiveNumber = await LogService.countBy({
    query: query,
    limit: LIMIT_PER_PROJECT,
    skip: 0,
    props: {
      isRoot: true,
    },
  });

  return {
    projectId: data.projectId,
    logCount: countLogs.toNumber(),
    logQuery: JSONFunctions.anyObjectToJSONObject(query),
    monitorId: data.monitorId,
    evaluatedUntil: evaluateUntil,
  };
};

/*
 * The grouped half of monitorLogs: one log count per combination of the
 * step's group-by attributes' values, so the criteria can raise one alert
 * per group (per IPsec tunnel, per user, ...) instead of one per monitor.
 *
 * The busiest MaxEntitiesPerCriteria groups are kept - the same ceiling
 * the disk and interface fan-out applies, for the same reason: every
 * group is a criteria evaluation and potentially an alert. A cut is
 * logged rather than silent, because a monitor quietly covering part of
 * its groups reads exactly like one covering all of them.
 */
const monitorLogGroups: (data: {
  query: Query<Log>;
  groupByAttributes: Array<string>;
  monitorId: ObjectID;
  projectId: ObjectID;
}) => Promise<LogMonitorResponse> = async (data: {
  query: Query<Log>;
  groupByAttributes: Array<string>;
  monitorId: ObjectID;
  projectId: ObjectID;
}): Promise<LogMonitorResponse> => {
  const counted: LogAttributeGroupCountResult =
    await LogService.countByAttributeGroups({
      query: data.query,
      groupByAttributes: data.groupByAttributes,
      limit: MaxEntitiesPerCriteria,
      props: {
        isRoot: true,
      },
    });

  if (counted.totalGroupCount > counted.groups.length) {
    logger.warn(
      `${data.monitorId.toString()} - Logs monitor grouped by ${data.groupByAttributes.join(
        ", ",
      )} matched ${counted.totalGroupCount} groups, which is above the ${MaxEntitiesPerCriteria} per-evaluation cap. Only the ${counted.groups.length} groups with the most logs are evaluated; narrow the monitor's filters to cover the rest.`,
      {
        service: "workers",
        projectId: data.projectId.toString(),
      },
    );
  }

  const groupBreakdown: Array<LogMonitorGroupResult> = counted.groups.map(
    (group: LogAttributeGroupCount): LogMonitorGroupResult => {
      const labels: JSONObject = {};

      data.groupByAttributes.forEach((key: string, index: number) => {
        labels[key] = group.values[index] ?? "";
      });

      return {
        fingerprint: MetricSeriesFingerprint.computeFingerprint(labels),
        labels: labels,
        logCount: group.count,
      };
    },
  );

  return {
    projectId: data.projectId,
    logCount: counted.totalCount,
    logQuery: JSONFunctions.anyObjectToJSONObject(data.query),
    monitorId: data.monitorId,
    groupByAttributes: data.groupByAttributes,
    groupBreakdown: groupBreakdown,
    totalGroupCount: counted.totalGroupCount,
  };
};

/*
 * How many resolved groups one evaluation acts on. Each is an open alert
 * or incident to close at most, never one to open, so the ceiling is far
 * above the one on breaching groups: a switch coming back brings every one
 * of its ports up in the same minute, and all of them must be resolved.
 */
export const MaxResolvedLogGroupsPerEvaluation: number = 5000;

/*
 * The grouped evaluation of a monitor whose groups are resolved by a log
 * (MonitorStepLogMonitor.resolvedByAttributes): "interface.down" per
 * interface, resolved by "interface.up".
 *
 * The breakdown holds only the groups still open - a matching log, and no
 * resolving log after it - so the criteria never alerts on a link that
 * has already come back, however recently it went down. The groups a
 * resolving log has arrived for are handed over beside it: their alerts
 * and incidents are resolved by fingerprint, and a group that is merely
 * quiet is left open (see MonitorResource).
 */
const monitorUnresolvedLogGroups: (data: {
  query: Query<Log>;
  resolvedByQuery: Query<Log>;
  groupByAttributes: Array<string>;
  monitorId: ObjectID;
  projectId: ObjectID;
}) => Promise<LogMonitorResponse> = async (data: {
  query: Query<Log>;
  resolvedByQuery: Query<Log>;
  groupByAttributes: Array<string>;
  monitorId: ObjectID;
  projectId: ObjectID;
}): Promise<LogMonitorResponse> => {
  const counted: LogUnresolvedAttributeGroupResult =
    await LogService.countUnresolvedAttributeGroups({
      query: data.query,
      resolvedByQuery: data.resolvedByQuery,
      groupByAttributes: data.groupByAttributes,
      limit: MaxEntitiesPerCriteria,
      resolvedLimit: MaxResolvedLogGroupsPerEvaluation,
      props: {
        isRoot: true,
      },
    });

  if (counted.totalGroupCount > counted.groups.length) {
    logger.warn(
      `${data.monitorId.toString()} - Logs monitor grouped by ${data.groupByAttributes.join(
        ", ",
      )} matched ${counted.totalGroupCount} groups, which is above the ${MaxEntitiesPerCriteria} per-evaluation cap. Only the ${counted.groups.length} groups with the most logs are evaluated; narrow the monitor's filters to cover the rest.`,
      {
        service: "workers",
        projectId: data.projectId.toString(),
      },
    );
  }

  const toGroupResult: (
    values: Array<string>,
    logCount: number,
  ) => LogMonitorGroupResult = (
    values: Array<string>,
    logCount: number,
  ): LogMonitorGroupResult => {
    const labels: JSONObject = {};

    data.groupByAttributes.forEach((key: string, index: number) => {
      labels[key] = values[index] ?? "";
    });

    return {
      fingerprint: MetricSeriesFingerprint.computeFingerprint(labels),
      labels: labels,
      logCount: logCount,
    };
  };

  return {
    projectId: data.projectId,
    logCount: counted.totalCount,
    logQuery: JSONFunctions.anyObjectToJSONObject(data.query),
    monitorId: data.monitorId,
    groupByAttributes: data.groupByAttributes,
    groupBreakdown: counted.groups.map(
      (group: LogAttributeGroupCount): LogMonitorGroupResult => {
        return toGroupResult(group.values, group.count);
      },
    ),
    totalGroupCount: counted.totalGroupCount,
    resolvedGroups: counted.resolvedGroups.map(
      (values: Array<string>): LogMonitorGroupResult => {
        return toGroupResult(values, 0);
      },
    ),
  };
};

type MonitorSecurityEventsFunction = (data: {
  monitorStep: MonitorStep;
  monitorId: ObjectID;
  projectId: ObjectID;
  evaluateUntil?: Date | undefined;
}) => Promise<SecurityEventsMonitorResponse>;

export const monitorSecurityEvents: MonitorSecurityEventsFunction =
  async (data: {
    monitorStep: MonitorStep;
    monitorId: ObjectID;
    projectId: ObjectID;
    evaluateUntil?: Date | undefined;
  }): Promise<SecurityEventsMonitorResponse> => {
    /*
     * Same fallback rationale as monitorLogs above: a step saved on
     * defaults can persist its sub-config as undefined, and throwing here
     * would wedge the monitor instead of evaluating the default query.
     */
    const securityEventsQueryConfig: MonitorStepSecurityEventsMonitor =
      data.monitorStep.data?.securityEventsMonitor ||
      MonitorStepSecurityEventsMonitorUtil.getDefault();

    const query: Query<SecurityEvent> =
      MonitorStepSecurityEventsMonitorUtil.toQuery(
        securityEventsQueryConfig,
        data.evaluateUntil,
      );
    query.projectId = data.projectId;

    const countEvents: PositiveNumber = await SecurityEventService.countBy({
      query: query,
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    return {
      projectId: data.projectId,
      securityEventCount: countEvents.toNumber(),
      securityEventQuery: JSONFunctions.anyObjectToJSONObject(query),
      monitorId: data.monitorId,
    };
  };
