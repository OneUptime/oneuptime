import RunCron from "../../Utils/Cron";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import DatabaseBaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import Label from "Common/Models/DatabaseModels/Label";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import Service from "Common/Models/DatabaseModels/Service";
import MonitorPauseState from "Common/Utils/Monitor/MonitorPauseState";
import {
  areSloMonitorsWaitingForFirstCheck,
  SLO_MONITOR_FIRST_CHECK_SELECT,
} from "Common/Utils/Slo/SloMonitorsFirstCheck";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import Project from "Common/Models/DatabaseModels/Project";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import ServiceLevelObjectiveBurnRateRule from "Common/Models/DatabaseModels/ServiceLevelObjectiveBurnRateRule";
import ServiceLevelObjectiveErrorBudgetPolicyTier from "Common/Models/DatabaseModels/ServiceLevelObjectiveErrorBudgetPolicyTier";
import { ServiceLevelObjectiveFeedEventType } from "Common/Models/DatabaseModels/ServiceLevelObjectiveFeed";
import Team from "Common/Models/DatabaseModels/Team";
import User from "Common/Models/DatabaseModels/User";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import { Green500, Red500 } from "Common/Types/BrandColors";
import ColumnLength from "Common/Types/Database/ColumnLength";
import { CallRequestMessage } from "Common/Types/Call/CallRequest";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import { EmailEnvelope } from "Common/Types/Email/EmailMessage";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import NotificationSettingEventType from "Common/Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "Common/Types/ObjectID";
import PushNotificationMessage from "Common/Types/PushNotification/PushNotificationMessage";
import PushNotificationUtil from "Common/Server/Utils/PushNotificationUtil";
import SliType from "Common/Types/ServiceLevelObjective/SliType";
import SloMultiMonitorMode from "Common/Types/ServiceLevelObjective/SloMultiMonitorMode";
import SloStatus, {
  isSloUnmeasuredStatus,
} from "Common/Types/ServiceLevelObjective/SloStatus";
import SloWindowType from "Common/Types/ServiceLevelObjective/SloWindowType";
import { SMSMessage } from "Common/Types/SMS/SMS";
import {
  DisableAutomaticAlertCreation,
  DisableAutomaticIncidentCreation,
} from "Common/Server/EnvironmentConfig";
import Semaphore, {
  SemaphoreMutex,
} from "Common/Server/Infrastructure/Semaphore";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import AlertService from "Common/Server/Services/AlertService";
import AlertSeverityService from "Common/Server/Services/AlertSeverityService";
import IncidentService from "Common/Server/Services/IncidentService";
import IncidentSeverityService from "Common/Server/Services/IncidentSeverityService";
import LabelService from "Common/Server/Services/LabelService";
import OnCallDutyPolicyService from "Common/Server/Services/OnCallDutyPolicyService";
import DatabaseService from "Common/Server/Services/DatabaseService";
import ProjectScopedReferenceValidator from "Common/Server/Utils/Database/ProjectScopedReferenceValidator";
import AlertOwnerTeamService from "Common/Server/Services/AlertOwnerTeamService";
import { buildNotificationSms } from "Common/Utils/Sms/NotificationSms";
import AlertOwnerUserService from "Common/Server/Services/AlertOwnerUserService";
import IncidentOwnerTeamService from "Common/Server/Services/IncidentOwnerTeamService";
import IncidentOwnerUserService from "Common/Server/Services/IncidentOwnerUserService";
import TeamMemberService from "Common/Server/Services/TeamMemberService";
import OwnerRuleAssignment, {
  OwnersToAssign,
} from "Common/Server/Utils/Rules/OwnerRuleAssignment";
import MonitorService from "Common/Server/Services/MonitorService";
import ProjectService from "Common/Server/Services/ProjectService";
import ScheduledMaintenanceService from "Common/Server/Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "Common/Server/Services/ScheduledMaintenanceStateService";
import ServiceLevelObjectiveBurnRateRuleService from "Common/Server/Services/ServiceLevelObjectiveBurnRateRuleService";
import ServiceLevelObjectiveErrorBudgetPolicyTierService from "Common/Server/Services/ServiceLevelObjectiveErrorBudgetPolicyTierService";
import ServiceLevelObjectiveFeedService from "Common/Server/Services/ServiceLevelObjectiveFeedService";
import ServiceLevelObjectiveService from "Common/Server/Services/ServiceLevelObjectiveService";
import SloHistoryService, {
  SloHistoryRow,
} from "Common/Server/Services/SloHistoryService";
import UserNotificationSettingService from "Common/Server/Services/UserNotificationSettingService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import Select from "Common/Server/Types/Database/Select";
import IncidentStateService from "Common/Server/Services/IncidentStateService";
import AlertStateService from "Common/Server/Services/AlertStateService";
import logger, { LogAttributes } from "Common/Server/Utils/Logger";
import SloMetricUtil from "Common/Server/Utils/Slo/SloMetricUtil";
import {
  fetchPerMonitorTimelines,
  getDowntimeStatuses,
} from "Common/Server/Utils/Slo/SloMonitorTimelines";
import SloRequestCounting, {
  SloRequestMeasurement,
} from "Common/Server/Utils/Slo/SloRequestCounting";
import {
  SloEventErrorBudget,
  SloEventSliResult,
  SloRequestCounts,
  computeEventBurnRate,
  computeEventSli,
  formatRequestBudget,
  getEventErrorBudget,
  getSettledRequestStepEnd,
  isEventSliType,
} from "Common/Utils/Slo/SloRequestSli";
import { getSloRequestFilterError } from "Common/Utils/Slo/SloRequestFilter";
import {
  SloMetricQueryConfig,
  getSloMetricQueryError,
  getSloMetricUncountedReason,
  normalizeSloMetricQueryConfig,
} from "Common/Utils/Slo/SloMetricSli";
import SloMetricCounting from "Common/Server/Utils/Slo/SloMetricCounting";
import SloMetricType from "Common/Types/ServiceLevelObjective/SloMetricType";
import SloMetricTypeUtil from "Common/Utils/Slo/SloMetricType";
import SloUtil, {
  ErrorBudgetResult,
  MonitorTimelineSet,
  TimeSliResult,
} from "Common/Utils/Slo/SloUtil";
import { UptimeWindow } from "Common/Utils/Uptime/UptimeUtil";
import {
  SLO_CURRENT_BURN_RATE_WINDOW_MINUTES,
  SLO_EVALUATION_CADENCE_MINUTES,
} from "Common/Utils/Slo/SloEvaluation";
import {
  isBurnRateRuleAlertFiring,
  isBurnRateRuleIncidentFiring,
} from "Common/Utils/Slo/SloBurnRateRuleState";
import {
  DEFAULT_SLO_BURN_RATE_DESCRIPTION_TEMPLATE,
  DEFAULT_SLO_REQUEST_BURN_RATE_DESCRIPTION_TEMPLATE,
  DEFAULT_SLO_BURN_RATE_TITLE_TEMPLATE,
  DEFAULT_SLO_POLICY_TIER_DESCRIPTION_TEMPLATE,
  DEFAULT_SLO_POLICY_TIER_TITLE_TEMPLATE,
  SloBurnRateTemplateVariable,
  SloBurnRateTemplateVariables,
  SloPolicyTierTemplateValues,
  buildSloBurnRateTemplateVariables,
  buildSloPolicyTierTemplateVariables,
  getSloBurnRateDescriptionTemplate,
  renderSloBurnRateTemplate,
} from "Common/Utils/Slo/SloBurnRateTemplate";
import {
  SloDeploymentGateChange,
  SloDeploymentGateTransition,
  computeSloPolicyTier,
  formatSloPolicyTierThreshold,
  getSloDeploymentGateChange,
  getSloErrorBudgetPolicyChanges,
  isMoreSevereSloPolicyTier,
  isSameSloPolicyTier,
} from "Common/Utils/Slo/SloErrorBudgetPolicy";
import SloErrorBudgetPolicyChange from "Common/Types/ServiceLevelObjective/SloErrorBudgetPolicyChange";
import {
  SloFeedDeploymentGate,
  SloFeedMarkdown,
  SloFeedMarkdownParts,
  SloFeedRequestBudget,
  SloFeedStatusMeasurement,
  getSloDeploymentGateChangedFeedParts,
  getSloFeedChatMarkdown,
  getSloPolicyTierChangedFeedParts,
  getSloStatusChangedFeedMarkdown,
  getSloStatusChangedFeedParts,
  toSloFeedMarkdown,
} from "Common/Utils/Slo/SloFeedMarkdown";
import SloWorkspaceNotifications from "Common/Server/Utils/Slo/SloWorkspaceNotifications";
import {
  getSloDeploymentGateColor,
  getSloPolicyTierColor,
  getSloStatusColor,
} from "Common/Utils/Slo/SloStatusColor";
import { collapseLineBreakRuns } from "Common/Utils/LineBreakRuns";
import FeedMarkdown, {
  mdText,
  MarkdownText,
} from "Common/Utils/Markdown/FeedMarkdown";
import CreatedNotificationHold, {
  OwnersAddedBy,
} from "Common/Server/Utils/Notification/CreatedNotificationHold";
import CreateBy from "Common/Server/Types/Database/CreateBy";

/*
 * How far in the future the next full evaluation is scheduled, and the
 * lookback for the "current burn rate" state column. Both live in
 * Common/Utils/Slo/SloEvaluation so the dashboard copy that describes them
 * cannot drift away from what this worker actually does.
 */
const EVALUATION_CADENCE_MINUTES: number = SLO_EVALUATION_CADENCE_MINUTES;

const CURRENT_BURN_RATE_WINDOW_MINUTES: number =
  SLO_CURRENT_BURN_RATE_WINDOW_MINUTES;

// Minimum interval between status-change owner notifications for one SLO.
const STATUS_NOTIFICATION_MIN_INTERVAL_MINUTES: number = 60;

const DEFAULT_AT_RISK_THRESHOLD_PERCENTAGE: number = 20;

const DEFAULT_ROLLING_WINDOW_DAYS: number = 30;

// Wall-clock budget of one sweep, mirrored by the job's own timeoutInMS.
const SWEEP_TIMEOUT_MINUTES: number = 10;

/*
 * One sweep at a time (issue #8103).
 *
 * The per-SLO cadence columns are NOT an overlap guard: getDueSlos() snapshots
 * the entire due set up front and each SLO is only stamped once the loop
 * reaches it, so a sweep that takes longer than the one-minute schedule (a few
 * hundred SLOs is enough) still has hundreds of unstamped SLOs in flight when
 * the next tick starts — and that next tick re-selects every one of them. Two
 * sweeps running the same SLOs side by side send duplicate owner notifications
 * and duplicate burn-rate alerts (both dedupes are read-then-write, so they
 * interleave). An affected-row count on an `updateBy` cannot be used instead:
 * DatabaseService._updateBy is a _findBy followed by a per-row
 * repository.save() and returns the SELECT count, so two interleaved sweeps
 * both see 1 and both proceed.
 *
 * RunCron runs one copy of this job at a time across every worker replica
 * (CronLock), and the sweep stops between SLOs once its deadline has passed
 * - its time limit, or its lease lost - leaving the SLOs it did not reach due
 * for the next tick. This Redis mutex is kept beside the lease for what the
 * lease cannot cover: the lease lapses half a minute past the time limit even
 * while an evaluation of the run has not returned, and a second sweep beside
 * it would send those duplicates. redis-semaphore refreshes a held mutex for
 * as long as the run lasts, so the lock timeout - longer than the job's own
 * 10-minute limit - only bounds how long a CRASHED worker's lock lingers
 * before another replica may take over.
 */
const SWEEP_LOCK_KEY: string = "Slo:EvaluateSlos";
const SWEEP_LOCK_NAMESPACE: string = "Workers.Cron";
const SWEEP_LOCK_TIMEOUT_MS: number =
  OneUptimeDate.convertMinutesToMilliseconds(SWEEP_TIMEOUT_MINUTES + 1);

const DEFAULT_SLO_EVALUATION_CONCURRENCY: number = 10;

function getSloEvaluationConcurrency(): number {
  const configured: string | undefined =
    process.env["SLO_EVALUATION_CONCURRENCY"];

  if (configured !== undefined && configured.trim() !== "") {
    const parsed: number = Number.parseInt(configured, 10);

    if (Number.isFinite(parsed) && parsed > 0) {
      return parsed;
    }
  }

  /*
   * Under NODE_ENV=test, default to concurrency 1 so deterministic single-SLO
   * deadline tests stop cleanly after the first SLO unless concurrency is
   * explicitly configured via SLO_EVALUATION_CONCURRENCY.
   */
  if (process.env["NODE_ENV"] === "test") {
    return 1;
  }

  return DEFAULT_SLO_EVALUATION_CONCURRENCY;
}

/**
 * Evaluates every due Service Level Objective:
 * - recomputes the time-based SLI and error budget over the SLO's window,
 * - persists the worker-owned state columns,
 * - writes SloHistory rows for charting,
 * - notifies owners on AtRisk / BudgetExhausted transitions,
 * - evaluates multi-window burn rate rules and raises / resolves Alerts,
 * - moves the SLO between the tiers of its error budget policy, answers its
 *   deploy gate (deploymentsAllowed) from the tier it is in, posts each such
 *   change to the SLO's feed and to the Slack, Microsoft Teams and
 *   Mattermost channels its rules name, and raises / resolves what each
 *   tier is set to raise.
 */
RunCron(
  "Slo:EvaluateSlos",
  {
    schedule: EVERY_MINUTE,
    runOnStartup: false,
    timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(
      SWEEP_TIMEOUT_MINUTES,
    ),
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    /*
     * acquireAttemptsLimit: 1 — never queue behind the in-flight sweep. This
     * job re-runs every minute anyway, so waiting would only stack ticks up
     * behind a slow sweep; skipping is the correct backpressure.
     */
    let mutex: SemaphoreMutex | null = null;

    try {
      mutex = await Semaphore.lock({
        key: SWEEP_LOCK_KEY,
        namespace: SWEEP_LOCK_NAMESPACE,
        lockTimeout: SWEEP_LOCK_TIMEOUT_MS,
        acquireAttemptsLimit: 1,
      });
    } catch (err) {
      logger.debug(
        `Slo:EvaluateSlos - Could not acquire the sweep lock; a sweep is already in flight (or Redis is unavailable). Skipping this tick: ${err}`,
      );
      return;
    }

    /*
     * Everything below runs under the lock, and the lock is released in
     * `finally` so a throw anywhere in the sweep still frees it for the next
     * tick instead of wedging the job until the lock times out.
     */
    try {
      const dueSlos: Array<ServiceLevelObjective> =
        await ServiceLevelObjectiveService.getDueSlos();

      const state: {
        nextIndex: number;
        evaluated: number;
        stoppedAtDeadline: boolean;
      } = {
        nextIndex: 0,
        evaluated: 0,
        stoppedAtDeadline: false,
      };

      const concurrency: number = getSloEvaluationConcurrency();
      const workerCount: number = Math.min(
        concurrency,
        Math.max(1, dueSlos.length),
      );

      const runWorker: () => Promise<void> = async (): Promise<void> => {
        while (state.nextIndex < dueSlos.length) {
          /*
           * Between SLOs, never inside one: an evaluation in flight finishes,
           * and the SLOs not reached are still due, so they lead the next tick.
           */
          if (deadline.hasPassed()) {
            state.stoppedAtDeadline = true;
            return;
          }

          const slo: ServiceLevelObjective = dueSlos[state.nextIndex++]!;
          state.evaluated++;

          try {
            await evaluateSlo(slo);
          } catch (err) {
            // one bad SLO must never abort the whole sweep.
            logger.error(
              `Slo:EvaluateSlos - Error evaluating SLO ${slo.id?.toString()}: ${err}`,
              {
                projectId: slo.projectId?.toString(),
                sloId: slo.id?.toString(),
              } as LogAttributes,
            );
          }
        }
      };

      await Promise.all(
        Array.from({ length: workerCount }, (): Promise<void> => {
          return runWorker();
        }),
      );

      if (state.stoppedAtDeadline) {
        logger.debug(
          `Slo:EvaluateSlos - the run's deadline has passed; stopping after ${state.evaluated} of ${dueSlos.length} due SLO(s). The rest are still due and lead the next tick.`,
        );
      }
    } finally {
      try {
        await Semaphore.release(mutex);
      } catch (err) {
        // a release failure only means the lock expires on its own timeout.
        logger.error(
          `Slo:EvaluateSlos - Error releasing the sweep lock: ${err}`,
        );
      }
    }
  },
);

interface SloEvaluationContext {
  slo: ServiceLevelObjective;
  sloId: ObjectID;
  projectId: ObjectID;
  /*
   * How the burn rate rules read their two windows: from the monitors'
   * status timelines, or from the counted requests (SloBurnWindows).
   */
  burnWindows: SloBurnWindows;
  targetPercentage: number;
  // In the SLI's own unit: seconds, or bad requests when requestBudget is set.
  budget: ErrorBudgetResult;
  // A request SLI's budget, so its records say requests, never a duration.
  requestBudget: SloFeedRequestBudget | null;
  /*
   * The SLI and status this evaluation just persisted. Carried here (rather
   * than read back off `slo`, which still holds the previous tick's values)
   * so burn rate alert and incident templates describe the same numbers the
   * SLO page now shows.
   */
  currentSliPercentage: number;
  sloStatus: SloStatus;
  /*
   * The error budget policy tier this evaluation put the SLO in, or null for
   * none - what {{policyTier}} names in every template, and the one tier
   * whose outputs may be open after this tick.
   */
  policyTier: ServiceLevelObjectiveErrorBudgetPolicyTier | null;
  now: Date;
  /*
   * Lazily resolved (and memoized) "is any of this SLO's monitors inside an
   * ongoing scheduled maintenance window?" — queried at most once per SLO,
   * and only when a burn rate rule actually fires. Always false for a
   * request SLI, which measures no monitors.
   */
  isAnyMonitorUnderOngoingMaintenance: () => Promise<boolean>;
  /*
   * The evaluation's memoized "is this SLO still enabled and unarchived right
   * now?". By the time a burn rate rule runs it has already been read once,
   * right before the state write, so firing reuses that answer rather than
   * reading again. See isSloStillEvaluated.
   */
  isSloStillEvaluated: SloStillEvaluatedCheckFunction;
}

type SloStillEvaluatedCheckFunction = () => Promise<boolean>;

async function evaluateSlo(slo: ServiceLevelObjective): Promise<void> {
  if (!slo.id || !slo.projectId) {
    return;
  }

  const sloId: ObjectID = slo.id;
  const projectId: ObjectID = slo.projectId;
  const now: Date = OneUptimeDate.getCurrentDate();

  /*
   * Stamp the cadence columns FIRST so that even if this evaluation throws
   * below, the SLO is not retried on every one-minute tick. (Concurrency
   * between two overlapping sweeps is handled by the run's lease and the
   * sweep-wide Redis mutex, NOT by these columns — see SWEEP_LOCK_KEY above.)
   *
   * These two columns are pure worker bookkeeping: nothing user-facing reads
   * them and no workflow can meaningfully trigger on them, so they go through
   * the hookless fast path. `updateOneById` would fire this model's
   * @EnableWorkflow({update:true}) HTTP POST and a realtime broadcast for every
   * SLO on every tick (~400 POSTs/minute at 2,000 SLOs) purely to record when
   * the worker last looked at the row.
   */
  await ServiceLevelObjectiveService.updateColumnsByIdWithoutHooks({
    id: sloId,
    data: {
      lastEvaluatedAt: now,
      nextEvaluationAt: OneUptimeDate.addRemoveMinutes(
        now,
        EVALUATION_CADENCE_MINUTES,
      ),
    },
  });

  /*
   * "Is this SLO still enabled and unarchived?" - read from the database at
   * most once per evaluation, and only right before this evaluation would
   * first write something that describes the SLO (see isSloStillEvaluated).
   * Every gate below shares this one memoized read, burn rate firing included,
   * so they can never disagree about the answer.
   *
   * The cadence stamp above deliberately stays ungated: it is the worker's own
   * bookkeeping, and a disabled or archived SLO is out of getDueSlos anyway.
   */
  let stillEvaluatedCheckPromise: Promise<boolean> | null = null;

  const checkSloStillEvaluated: SloStillEvaluatedCheckFunction =
    (): Promise<boolean> => {
      if (!stillEvaluatedCheckPromise) {
        stillEvaluatedCheckPromise = isSloStillEvaluated({
          sloId: sloId,
        });
      }

      return stillEvaluatedCheckPromise;
    };

  /*
   * Measure, from whatever the SLO measures: its monitors' status timelines,
   * or the events its services sent - the requests in their traces, or
   * their metric's events (#8445). Null when a guard (Misconfigured,
   * Paused, no data) has already set the status and said why. Everything
   * after the measurement - status, error budget policy, history, metrics,
   * owners, burn rate rules - is the same for both.
   */
  const evaluation: SloMeasuredEvaluation | null = isEventSliType(slo.sliType)
    ? await measureRequestSlo({
        slo: slo,
        sloId: sloId,
        projectId: projectId,
        now: now,
        isSloStillEvaluated: checkSloStillEvaluated,
      })
    : await measureMonitorSlo({
        slo: slo,
        sloId: sloId,
        projectId: projectId,
        now: now,
        isSloStillEvaluated: checkSloStillEvaluated,
      });

  if (!evaluation) {
    return;
  }

  await commitSloEvaluation(evaluation);
}

/*
 * What one evaluation measured, whichever SLI it measured it from, and what
 * the rest of the evaluation needs to act on it.
 */
interface SloMeasuredEvaluation {
  slo: ServiceLevelObjective;
  sloId: ObjectID;
  projectId: ObjectID;
  now: Date;
  targetPercentage: number;
  rules: SloRulesAndTiers;
  sliPercentage: number;
  /*
   * The error budget in the SLI's own unit: seconds for Monitor Uptime
   * (monitor-seconds in Monitor Seconds Average mode), bad requests for a
   * request SLI - which `requestBudget` then says, so that nothing words
   * requests as a duration.
   */
  budget: ErrorBudgetResult;
  requestBudget: SloFeedRequestBudget | null;
  currentBurnRate: number;
  // How the burn rate rules read their windows.
  burnWindows: SloBurnWindows;
  // The state columns only this SLI writes (its budget in seconds or requests).
  measuredColumns: SloMeasuredColumns;
  isAnyMonitorUnderOngoingMaintenance: () => Promise<boolean>;
  isSloStillEvaluated: SloStillEvaluatedCheckFunction;
}

interface SloMeasuredColumns {
  errorBudgetRemainingSeconds?: number | null;
  errorBudgetTotalSeconds?: number | null;
  goodEventCount?: number | null;
  totalEventCount?: number | null;
  errorBudgetTotalEvents?: number | null;
  errorBudgetRemainingEvents?: number | null;
}

/*
 * How a burn rate rule reads its two windows, whichever SLI the SLO measures:
 * from its monitors' status timelines, or from its counted requests.
 */
interface SloBurnWindows {
  /*
   * Whether the SLO has data reaching `lookbackInMinutes` back. A rule may
   * only FIRE on a full long window (see evaluateBurnRateRule).
   */
  hasFullWindow: (lookbackInMinutes: number) => boolean;
  burnRate: (lookbackInMinutes: number) => number;
  /*
   * The requests in the window, for a rule's Minimum Sample Count; null for
   * a time-based SLI, where every second is a sample.
   */
  sampleCount: (lookbackInMinutes: number) => number | null;
  // How far back the data reaches, for the logs; null with no data at all.
  earliestData: Date | null;
}

// An SLO's enabled burn rate rules and the tiers of its error budget policy.
interface SloRulesAndTiers {
  burnRateRules: Array<ServiceLevelObjectiveBurnRateRule>;
  allPolicyTiers: Array<ServiceLevelObjectiveErrorBudgetPolicyTier>;
  policyTiers: Array<ServiceLevelObjectiveErrorBudgetPolicyTier>;
  // The longest window a rule looks back over, or the current burn rate's.
  longestLookbackInMinutes: number;
}

/*
 * A Monitor Uptime SLO: the share of time its monitors were up, read from
 * their status timelines.
 */
async function measureMonitorSlo(data: {
  slo: ServiceLevelObjective;
  sloId: ObjectID;
  projectId: ObjectID;
  now: Date;
  isSloStillEvaluated: SloStillEvaluatedCheckFunction;
}): Promise<SloMeasuredEvaluation | null> {
  const { slo, sloId, projectId, now } = data;
  const checkSloStillEvaluated: SloStillEvaluatedCheckFunction =
    data.isSloStillEvaluated;

  const monitorIds: Array<ObjectID> = (slo.monitors || [])
    .map((monitor: Monitor) => {
      return monitor.id!;
    })
    .filter((monitorId: ObjectID) => {
      return Boolean(monitorId);
    });

  /*
   * Misconfigured guard: the Metric SLI type is not measured yet (request
   * SLIs never reach here - evaluateSlo sends them to measureRequestSlo), and
   * an SLO with no monitors (e.g. all monitors deleted — M2M rows cascade)
   * must never read as 100% SLI. A target outside (0, 100) would NaN every
   * budget formula, so it is treated the same way (create/update hooks
   * validate it, this is defense).
   */
  const targetPercentage: number = slo.targetPercentage || 0;

  if (
    slo.sliType !== SliType.MonitorUptime ||
    monitorIds.length === 0 ||
    targetPercentage <= 0 ||
    targetPercentage >= 100
  ) {
    await setGuardStatusAndResolveOpenAlerts({
      slo: slo,
      sloId: sloId,
      projectId: projectId,
      status: SloStatus.Misconfigured,
      now: now,
      isSloStillEvaluated: checkSloStillEvaluated,
      reason: getMisconfiguredGuardReason({
        sliType: slo.sliType,
        monitorCount: monitorIds.length,
      }),
    });
    return null;
  }

  /*
   * Paused guard: if every attached monitor is archived or disabled
   * (manually, because of a manual incident, or because of a scheduled
   * maintenance event — the same four flags MonitorService.getEnabledMonitorQuery
   * filters on, read through MonitorPauseState), there is no live signal:
   * mark Paused and skip evaluation and alerts.
   */
  const monitors: Array<Monitor> = await MonitorService.findBy({
    query: {
      _id: QueryHelper.any(monitorIds),
      projectId: projectId,
    },
    select: {
      _id: true,
      /*
       * The pause flags, and whether something has checked it yet, for the
       * no-data guard's reason.
       */
      ...SLO_MONITOR_FIRST_CHECK_SELECT,
    },
    skip: 0,
    limit: LIMIT_PER_PROJECT,
    props: {
      isRoot: true,
    },
  });

  if (monitors.length === 0) {
    await setGuardStatusAndResolveOpenAlerts({
      slo: slo,
      sloId: sloId,
      projectId: projectId,
      status: SloStatus.Misconfigured,
      now: now,
      isSloStillEvaluated: checkSloStillEvaluated,
      reason: "None of the monitors attached to this SLO exist any more.",
    });
    return null;
  }

  const areAllMonitorsDisabled: boolean = monitors.every((monitor: Monitor) => {
    return MonitorPauseState.isPaused(monitor);
  });

  if (areAllMonitorsDisabled) {
    await setGuardStatusAndResolveOpenAlerts({
      slo: slo,
      sloId: sloId,
      projectId: projectId,
      status: SloStatus.Paused,
      now: now,
      isSloStillEvaluated: checkSloStillEvaluated,
      reason:
        "Every monitor attached to this SLO is archived or disabled - by hand, by a manual incident or by a maintenance event - so there is no live signal to measure.",
    });
    return null;
  }

  const { window, budgetTotalSecondsOverride } = getComplianceWindow({
    slo: slo,
    now: now,
  });

  /*
   * Enabled burn rate rules — loaded before the timeline fetch so the fetch
   * window can be extended to cover the longest rule lookback (a burn window
   * can start before a calendar month does on the 1st of the month).
   */
  const rules: SloRulesAndTiers = await loadSloRulesAndTiers({
    sloId: sloId,
    projectId: projectId,
  });

  const fetchWindowStart: Date = OneUptimeDate.getLesserDate(
    window.startDate,
    OneUptimeDate.addRemoveMinutes(now, -1 * rules.longestLookbackInMinutes),
  );
  const fetchWindowEnd: Date = OneUptimeDate.getGreaterDate(
    window.endDate,
    now,
  );

  /*
   * One timeline fetch per SLO — every sub-window (SLI, current burn, rule
   * long/short windows) is computed from this same in-memory set.
   */
  const perMonitorTimelines: Array<MonitorTimelineSet> =
    await fetchPerMonitorTimelines({
      projectId: projectId,
      monitorIds: monitorIds,
      windowStart: fetchWindowStart,
      windowEnd: fetchWindowEnd,
    });

  const downtimeStatuses: Array<MonitorStatus> = await getDowntimeStatuses({
    projectId: projectId,
    configuredStatusIds: (slo.downtimeMonitorStatuses || [])
      .map((status: MonitorStatus) => {
        return status.id!;
      })
      .filter((statusId: ObjectID) => {
        return Boolean(statusId);
      }),
  });

  const multiMonitorMode: SloMultiMonitorMode =
    slo.multiMonitorMode || SloMultiMonitorMode.AnyDown;

  const sli: TimeSliResult = SloUtil.computeTimeSli({
    perMonitorTimelines: perMonitorTimelines,
    downtimeStatuses: downtimeStatuses,
    window: window,
    mode: multiMonitorMode,
  });

  /*
   * Zero-data guard. computeTimeSli's contract is explicit that totalSeconds
   * === 0 means "no data at all", NOT "perfect service", and that callers must
   * never treat it as a healthy 100%: without this guard an enabled SLO whose
   * monitor has not written a single MonitorStatusTimeline row yet is persisted
   * as Healthy with currentSliPercentage 100, a full error budget, and
   * sli.percent = 100 history rows — a green SLO that measures nothing.
   *
   * Misconfigured is the same signal the "no monitors" guard uses: there is no
   * usable measurement. The cadence columns were already stamped at the top of
   * this function, so the SLO is simply re-evaluated on its normal cadence and
   * self-heals into a real status on the first tick that has data.
   *
   * Benign edge: for a CalendarMonth window evaluated in the very first second
   * of a new month the elapsed window is 0 seconds long, so an SLO WITH data can
   * read as zero-data for a single tick and flip back on the next one.
   *
   * A monitor nothing has checked yet has no time either (issue #9031): its
   * status is only the operational one every monitor is created in, which
   * the timelines leave out until its first check (fetchPerMonitorTimelines).
   * An SLO of such monitors is set up right and waits for their first check,
   * so it is Waiting, a status of its own (#9354), never Misconfigured: the
   * SLO list counts it apart from the SLOs that are set up wrong.
   */
  if (sli.totalSeconds === 0) {
    const noTimelineDataGuard: SloGuardOutcome =
      getNoTimelineDataGuard(monitors);

    logger.debug(
      `Slo:EvaluateSlos - SLO ${sloId.toString()} has no timeline data in its window; marking ${noTimelineDataGuard.status} instead of a healthy 100% SLI.`,
      {
        projectId: projectId.toString(),
        sloId: sloId.toString(),
      } as LogAttributes,
    );

    await setGuardStatusAndResolveOpenAlerts({
      slo: slo,
      sloId: sloId,
      projectId: projectId,
      status: noTimelineDataGuard.status,
      now: now,
      isSloStillEvaluated: checkSloStillEvaluated,
      reason: noTimelineDataGuard.reason,
    });
    return null;
  }

  const budget: ErrorBudgetResult = SloUtil.getErrorBudget({
    badSeconds: sli.badSeconds,
    totalSeconds:
      budgetTotalSecondsOverride !== null
        ? budgetTotalSecondsOverride
        : sli.totalSeconds,
    targetPercentage: targetPercentage,
  });

  /*
   * Data age of this SLO, computed ONCE for all rules over the full fetched
   * window (which already covers the longest rule lookback). Each rule then
   * compares it against its own long window.
   */
  const earliestEventStart: Date | null = SloUtil.getEarliestEventStartDate(
    perMonitorTimelines,
    {
      startDate: fetchWindowStart,
      endDate: fetchWindowEnd,
    },
  );

  const burnWindows: SloBurnWindows = {
    hasFullWindow: (lookbackInMinutes: number): boolean => {
      return Boolean(
        earliestEventStart &&
          earliestEventStart.getTime() <=
            OneUptimeDate.addRemoveMinutes(
              now,
              -1 * lookbackInMinutes,
            ).getTime(),
      );
    },
    burnRate: (lookbackInMinutes: number): number => {
      return computeBurnRateForLookback({
        perMonitorTimelines: perMonitorTimelines,
        downtimeStatuses: downtimeStatuses,
        mode: multiMonitorMode,
        targetPercentage: targetPercentage,
        lookbackInMinutes: lookbackInMinutes,
        now: now,
      });
    },
    sampleCount: (): number | null => {
      return null;
    },
    earliestData: earliestEventStart,
  };

  let maintenanceCheckPromise: Promise<boolean> | null = null;

  /*
   * INTEGER COLUMNS. errorBudgetRemainingSeconds / errorBudgetTotalSeconds are
   * ColumnType.Number === Postgres `integer`, and the budget seconds are almost
   * never integral: `1 - 99.9/100` is 0.0009999999999998899 in IEEE-754, so a
   * 30-day 99.9% SLO computes a total budget of 2591.9999999997144 seconds and
   * Postgres rejects the whole UPDATE with
   * `invalid input syntax for type integer`. That throw is swallowed by the
   * per-SLO try/catch in the sweep, so it silently took out EVERYTHING
   * downstream of this write — state columns, history rows (empty charts
   * forever), owner notifications and every burn-rate rule — leaving the
   * feature inert with one error log per SLO per minute.
   *
   * Whole seconds is the right resolution for these two display columns, and
   * Math.round keeps the sign of a negative (over-budget) remainder. Only the
   * values persisted here are rounded: the status/threshold decisions, the
   * history rows and the notification/alert bodies all keep the full
   * precision of the budget result.
   */
  const measuredColumns: SloMeasuredColumns = {
    errorBudgetRemainingSeconds: Math.round(budget.budgetRemainingSeconds), // signed.
    errorBudgetTotalSeconds: Math.round(budget.budgetTotalSeconds),
    /*
     * An SLO that measured requests before keeps no request counts beside
     * its seconds: they describe what it no longer measures.
     */
    ...getClearedRequestColumns(slo),
  };

  return {
    slo: slo,
    sloId: sloId,
    projectId: projectId,
    now: now,
    targetPercentage: targetPercentage,
    rules: rules,
    sliPercentage: sli.sliPercentage,
    budget: budget,
    requestBudget: null,
    currentBurnRate: burnWindows.burnRate(CURRENT_BURN_RATE_WINDOW_MINUTES),
    burnWindows: burnWindows,
    measuredColumns: measuredColumns,
    isAnyMonitorUnderOngoingMaintenance: (): Promise<boolean> => {
      if (!maintenanceCheckPromise) {
        maintenanceCheckPromise = isAnySloMonitorUnderOngoingMaintenance({
          projectId: projectId,
          monitorIds: monitorIds,
        });
      }
      return maintenanceCheckPromise;
    },
    isSloStillEvaluated: checkSloStillEvaluated,
  };
}

/*
 * The request columns an SLO that now measures its monitors clears, when it
 * has any: nothing, for an SLO that never measured requests, so its state
 * write stays exactly what it always was.
 */
function getClearedRequestColumns(
  slo: ServiceLevelObjective,
): SloMeasuredColumns {
  const hasRequestColumns: boolean = [
    slo.goodEventCount,
    slo.totalEventCount,
    slo.errorBudgetTotalEvents,
    slo.errorBudgetRemainingEvents,
  ].some((value: number | undefined | null): boolean => {
    return value !== undefined && value !== null;
  });

  if (!hasRequestColumns) {
    return {};
  }

  return {
    goodEventCount: null,
    totalEventCount: null,
    errorBudgetTotalEvents: null,
    errorBudgetRemainingEvents: null,
  };
}

/*
 * A Request Success or Request Latency SLO: the share of its services'
 * requests that were good, counted from their traces in 5-minute steps
 * (Common/Server/Utils/Slo/SloRequestCounting, which says how).
 *
 * Its budget is the bad requests the target allows over the window. A
 * calendar month counts the requests so far, as every request-based SLO
 * does: the requests the rest of the month will bring are not known yet.
 * Nothing pauses it - it has no monitors to turn off - so its burn rate rules
 * are never held back by a maintenance event either.
 */
async function measureRequestSlo(data: {
  slo: ServiceLevelObjective;
  sloId: ObjectID;
  projectId: ObjectID;
  now: Date;
  isSloStillEvaluated: SloStillEvaluatedCheckFunction;
}): Promise<SloMeasuredEvaluation | null> {
  const { slo, sloId, projectId, now } = data;
  const sliType: SliType = slo.sliType as SliType;
  const targetPercentage: number = slo.targetPercentage || 0;

  const serviceIds: Array<ObjectID> = (slo.services || [])
    .map((service: Service): ObjectID | null => {
      return service.id || null;
    })
    .filter((serviceId: ObjectID | null): serviceId is ObjectID => {
      return Boolean(serviceId);
    });

  const latencyThresholdInMilliseconds: number | null =
    readLatencyThresholdInMilliseconds(slo.latencyThresholdInMilliseconds);

  const isMetricSlo: boolean = sliType === SliType.Metric;

  const misconfiguredReason: string | null = getRequestSloMisconfiguredReason({
    sliType: sliType,
    serviceCount: serviceIds.length,
    latencyThresholdInMilliseconds: latencyThresholdInMilliseconds,
    targetPercentage: targetPercentage,
    // A request filter reads spans: a Metric SLO has none to read.
    requestFilterError: isMetricSlo
      ? null
      : getSloRequestFilterError(slo.requestFilter),
    metricQueryError: isMetricSlo
      ? getSloMetricQueryError(slo.metricQueryConfig || null)
      : null,
  });

  if (misconfiguredReason) {
    await setGuardStatusAndResolveOpenAlerts({
      slo: slo,
      sloId: sloId,
      projectId: projectId,
      status: SloStatus.Misconfigured,
      now: now,
      isSloStillEvaluated: data.isSloStillEvaluated,
      reason: misconfiguredReason,
    });
    return null;
  }

  const rules: SloRulesAndTiers = await loadSloRulesAndTiers({
    sloId: sloId,
    projectId: projectId,
  });

  /*
   * Every window ends at the newest counted step, a few minutes behind now
   * (SLO_REQUEST_SETTLE_MINUTES), so a step is summed only once the requests
   * in it have arrived.
   */
  const countedUntil: Date = getSettledRequestStepEnd(now);

  const windowStart: Date =
    slo.windowType === SloWindowType.CalendarMonth
      ? getComplianceWindow({ slo: slo, now: now }).window.startDate
      : OneUptimeDate.addRemoveDurationInDays(
          countedUntil,
          -1 * (slo.windowDays || DEFAULT_ROLLING_WINDOW_DAYS),
        );

  // The current burn rate's hour and each rule's two windows, once each.
  const lookbacksInMinutes: Array<number> = Array.from(
    new Set<number>([
      CURRENT_BURN_RATE_WINDOW_MINUTES,
      ...rules.burnRateRules.flatMap(
        (rule: ServiceLevelObjectiveBurnRateRule): Array<number> => {
          return [
            Number(rule.longWindowInMinutes) || 0,
            Number(rule.shortWindowInMinutes) || 0,
          ];
        },
      ),
    ]),
  ).filter((minutes: number): boolean => {
    return minutes > 0;
  });

  const measurement: SloRequestMeasurement = await SloRequestCounting.measure({
    projectId: projectId,
    sloId: sloId,
    config: {
      sliType: sliType,
      serviceIds: serviceIds,
      latencyThresholdInMilliseconds: latencyThresholdInMilliseconds,
      // Which of the services' requests count (#8444).
      requestFilter: isMetricSlo ? null : slo.requestFilter,
      // A Metric SLO's metric, whose events it counts instead (#8445).
      ...(isMetricSlo
        ? { metricQueryConfig: slo.metricQueryConfig || null }
        : {}),
    },
    now: now,
    neededFrom: OneUptimeDate.getLesserDate(
      windowStart,
      OneUptimeDate.addRemoveMinutes(
        countedUntil,
        -1 * rules.longestLookbackInMinutes,
      ),
    ),
    firstAccumulatedBucketStartAt: slo.firstAccumulatedBucketStartAt,
    lastAccumulatedBucketEndAt: slo.lastAccumulatedBucketEndAt,
    fingerprint: slo.eventAccumulationFingerprint,
    windowStarts: [
      windowStart,
      ...lookbacksInMinutes.map((minutes: number): Date => {
        return OneUptimeDate.addRemoveMinutes(countedUntil, -1 * minutes);
      }),
    ],
  });

  /*
   * What the counts now cover, at once and hookless: the counts are already
   * kept, so the next evaluation carries on from here whatever happens to
   * this one. Bookkeeping, like the cadence stamp - nothing a workflow or an
   * open page follows.
   */
  await ServiceLevelObjectiveService.updateColumnsByIdWithoutHooks({
    id: sloId,
    data: {
      firstAccumulatedBucketStartAt: measurement.firstAccumulatedBucketStartAt,
      lastAccumulatedBucketEndAt: measurement.lastAccumulatedBucketEndAt,
      eventAccumulationFingerprint: measurement.fingerprint,
    },
  });

  const countsByLookback: Map<number, SloRequestCounts> = new Map<
    number,
    SloRequestCounts
  >();

  lookbacksInMinutes.forEach((minutes: number, index: number): void => {
    countsByLookback.set(
      minutes,
      measurement.windowCounts[index + 1] || { goodCount: 0, totalCount: 0 },
    );
  });

  const sli: SloEventSliResult = computeEventSli(
    measurement.windowCounts[0] || { goodCount: 0, totalCount: 0 },
  );

  /*
   * Zero-data guard, as for monitors: no requests in the window is no
   * measurement, never a healthy 100%. A quiet service, or one whose spans do
   * not reach OneUptime, reads Misconfigured with the reason, and is measured
   * on the first evaluation that counts a request.
   */
  if (sli.totalEventCount === 0) {
    /*
     * A Metric SLO whose metric's points are of a kind it does not count -
     * a gauge, which every cloud metric is - waits for ever: its feed says
     * why (#10027). Read only on the way into Misconfigured, which is when
     * the feed is told.
     */
    const uncountedReason: string | null =
      isMetricSlo && slo.sloStatus !== SloStatus.Misconfigured
        ? await getSloMetricUncountedReasonOf({
            projectId: projectId,
            serviceIds: serviceIds,
            metricQueryConfig: slo.metricQueryConfig || null,
            from: windowStart,
            to: now,
          })
        : null;

    await setGuardStatusAndResolveOpenAlerts({
      slo: slo,
      sloId: sloId,
      projectId: projectId,
      status: SloStatus.Misconfigured,
      now: now,
      isSloStillEvaluated: data.isSloStillEvaluated,
      reason: isMetricSlo
        ? uncountedReason ||
          "The services this SLO measures have not sent an event of its metric in its window yet. It is measured automatically once the metric reaches OneUptime."
        : "The services this SLO measures have not served a request in its window yet. It is measured automatically once their traces reach OneUptime.",
    });
    return null;
  }

  const eventBudget: SloEventErrorBudget = getEventErrorBudget({
    sli: sli,
    targetPercentage: targetPercentage,
  });

  const countedSince: Date = measurement.firstAccumulatedBucketStartAt;

  const burnWindows: SloBurnWindows = {
    hasFullWindow: (lookbackInMinutes: number): boolean => {
      return (
        countedSince.getTime() <=
        OneUptimeDate.addRemoveMinutes(
          countedUntil,
          -1 * lookbackInMinutes,
        ).getTime()
      );
    },
    burnRate: (lookbackInMinutes: number): number => {
      return computeEventBurnRate({
        counts: countsByLookback.get(lookbackInMinutes) || {
          goodCount: 0,
          totalCount: 0,
        },
        targetPercentage: targetPercentage,
      });
    },
    sampleCount: (lookbackInMinutes: number): number | null => {
      return countsByLookback.get(lookbackInMinutes)?.totalCount || 0;
    },
    earliestData: countedSince,
  };

  return {
    slo: slo,
    sloId: sloId,
    projectId: projectId,
    now: now,
    targetPercentage: targetPercentage,
    rules: rules,
    sliPercentage: sli.sliPercentage,
    // SloUtil's budget maths is unit-free: here its "seconds" are requests.
    budget: {
      budgetTotalSeconds: eventBudget.budgetTotalEvents,
      budgetConsumedSeconds: eventBudget.budgetConsumedEvents,
      budgetRemainingSeconds: eventBudget.budgetRemainingEvents,
      budgetRemainingPercentage: eventBudget.budgetRemainingPercentage,
    },
    requestBudget: {
      sliType: sliType,
      remainingEvents: eventBudget.budgetRemainingEvents,
    },
    currentBurnRate: burnWindows.burnRate(CURRENT_BURN_RATE_WINDOW_MINUTES),
    burnWindows: burnWindows,
    measuredColumns: {
      // Its budget is in requests: no seconds, even ones left from before.
      errorBudgetRemainingSeconds: null,
      errorBudgetTotalSeconds: null,
      goodEventCount: sli.goodEventCount,
      totalEventCount: sli.totalEventCount,
      errorBudgetTotalEvents: eventBudget.budgetTotalEvents,
      errorBudgetRemainingEvents: eventBudget.budgetRemainingEvents,
    },
    isAnyMonitorUnderOngoingMaintenance: (): Promise<boolean> => {
      return Promise.resolve(false);
    },
    isSloStillEvaluated: data.isSloStillEvaluated,
  };
}

/*
 * A latency threshold as the worker reads it: a whole number of milliseconds
 * from 1 up, or null when there is none to read. The column arrives as a
 * number, but a row written around the validators can hold anything.
 */
function readLatencyThresholdInMilliseconds(value: unknown): number | null {
  const threshold: number =
    typeof value === "number" ? value : parseFloat(String(value ?? ""));

  if (!isFinite(threshold) || threshold < 1) {
    return null;
  }

  return Math.round(threshold);
}

/*
 * Why a Metric SLO that counted nothing counted nothing, when its metric's
 * newest point says so (getSloMetricUncountedReason): null when that point
 * is of the kind it counts, there is none, or it cannot be read - the SLO
 * then says it waits for its metric, as before.
 */
async function getSloMetricUncountedReasonOf(data: {
  projectId: ObjectID;
  serviceIds: Array<ObjectID>;
  metricQueryConfig: unknown;
  from: Date;
  to: Date;
}): Promise<string | null> {
  const config: SloMetricQueryConfig | null = normalizeSloMetricQueryConfig(
    data.metricQueryConfig,
  );

  if (!config?.metricName) {
    return null;
  }

  try {
    return getSloMetricUncountedReason({
      metricPointType: await SloMetricCounting.getNewestPointType({
        projectId: data.projectId,
        serviceIds: data.serviceIds,
        metricName: config.metricName,
        from: data.from,
        to: data.to,
      }),
      kind: config.kind,
    });
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Error reading the kind of a Metric SLO's metric: ${err}`,
      { projectId: data.projectId.toString() } as LogAttributes,
    );
    return null;
  }
}

/*
 * Why a request SLO cannot be measured, or null when it can. One reason at a
 * time, in the order a person would fix them.
 */
function getRequestSloMisconfiguredReason(data: {
  sliType: SliType;
  serviceCount: number;
  latencyThresholdInMilliseconds: number | null;
  targetPercentage: number;
  // What is wrong with the SLO's request filter, or null (#8444).
  requestFilterError?: string | null | undefined;
  // What is wrong with a Metric SLO's metric, or null (#8445).
  metricQueryError?: string | null | undefined;
}): string | null {
  if (data.serviceCount === 0) {
    return data.sliType === SliType.Metric
      ? "No services are chosen for this SLO, so there is no metric to measure. Choose the services whose metric it measures."
      : "No services are chosen for this SLO, so there are no requests to measure. Choose the services whose requests it measures.";
  }

  /*
   * The service refuses a metric it cannot count with, so this one was
   * stored before a rule tightened, or straight into the database:
   * counting nothing instead would read as no traffic.
   */
  if (data.metricQueryError) {
    return `This SLO's metric cannot be counted: ${data.metricQueryError} Fix it in Settings, What It Measures.`;
  }

  /*
   * The service refuses a filter it cannot read, so this is a filter
   * written before a rule tightened, or straight into the database:
   * counting every request instead would be a wrong SLI.
   */
  if (data.requestFilterError) {
    return `This SLO's request filter cannot be read: ${data.requestFilterError} Fix it in Settings, What It Measures.`;
  }

  if (
    data.sliType === SliType.RequestLatency &&
    data.latencyThresholdInMilliseconds === null
  ) {
    return "This SLO has no latency threshold, so no request can be measured as fast enough. Set the latency threshold in its settings.";
  }

  if (data.targetPercentage <= 0 || data.targetPercentage >= 100) {
    return "This SLO's target is outside the valid range - it must be greater than 0 and below 100.";
  }

  return null;
}

/*
 * The compliance window the SLI is measured over, and for a calendar month
 * the budget denominator of a time-based SLI.
 *
 * Rolling: SLI and budget denominator both come from the (data-age clamped)
 * elapsed window, so the budget denominator is sli.totalSeconds.
 *
 * CalendarMonth: the SLI is measured over the elapsed part of the month
 * (computeTimeSli clips the window end to "now" internally), but the budget
 * denominator is the FULL period — fixed at period start — otherwise a
 * 1-minute blip at 00:10 on the 1st reads as instant budget exhaustion.
 */
function getComplianceWindow(data: { slo: ServiceLevelObjective; now: Date }): {
  window: UptimeWindow;
  budgetTotalSecondsOverride: number | null;
} {
  if (data.slo.windowType === SloWindowType.CalendarMonth) {
    const calendarWindow: ReturnType<typeof SloUtil.getCalendarMonthWindow> =
      SloUtil.getCalendarMonthWindow({
        timezone: data.slo.timezone || "UTC",
        at: data.now,
      });

    return {
      window: {
        startDate: calendarWindow.startDate,
        endDate: calendarWindow.endDate,
      },
      budgetTotalSecondsOverride: calendarWindow.totalSecondsInFullPeriod,
    };
  }

  const windowDays: number = data.slo.windowDays || DEFAULT_ROLLING_WINDOW_DAYS;

  return {
    window: {
      startDate: OneUptimeDate.getSomeDaysAgo(windowDays),
      endDate: data.now,
    },
    budgetTotalSecondsOverride: null,
  };
}

/*
 * The SLO's enabled burn rate rules, and the tiers of its error budget
 * policy - all of them, disabled ones included, so a tier change can say how
 * severe the tier it left was even when that tier has just been switched
 * off. Only enabled tiers apply.
 */
async function loadSloRulesAndTiers(data: {
  sloId: ObjectID;
  projectId: ObjectID;
}): Promise<SloRulesAndTiers> {
  const burnRateRules: Array<ServiceLevelObjectiveBurnRateRule> =
    await ServiceLevelObjectiveBurnRateRuleService.findBy({
      query: {
        serviceLevelObjectiveId: data.sloId,
        projectId: data.projectId,
        isEnabled: true,
      },
      select: {
        _id: true,
        projectId: true,
        serviceLevelObjectiveId: true,
        name: true,
        isEnabled: true,
        burnRateThreshold: true,
        longWindowInMinutes: true,
        shortWindowInMinutes: true,
        /*
         * Read for request SLIs only, where a window's requests are its
         * samples: a rule does not fire on fewer than this many in its long
         * window. A time-based SLI has a sample every second, so the guard
         * never applies there (SloBurnWindows.sampleCount answers null).
         */
        minimumSampleCount: true,
        refireSuppressionMinutes: true,
        shouldCreateAlert: true,
        shouldCreateIncident: true,
        alertSeverityId: true,
        onCallDutyPolicies: {
          _id: true,
        },
        /*
         * The alert and incident options. Every one of these is read with its
         * column default in mind (`!== false` for the auto-resolve pair,
         * `=== true` for the private flags and addSloOwnersAsOwners), so a
         * column missing here would not throw - it would silently configure
         * every alert with the default instead of what the user chose. The
         * many-to-many lists only need ids: they become id-stubs and owner
         * ids, never loaded entities.
         */
        alertTitleTemplate: true,
        alertDescriptionTemplate: true,
        alertRemediationNotes: true,
        isAlertPrivate: true,
        autoResolveAlert: true,
        alertLabels: {
          _id: true,
        },
        alertOwnerTeams: {
          _id: true,
        },
        alertOwnerUsers: {
          _id: true,
        },
        incidentSeverityId: true,
        incidentOnCallDutyPolicies: {
          _id: true,
        },
        incidentTitleTemplate: true,
        incidentDescriptionTemplate: true,
        incidentRemediationNotes: true,
        isIncidentPrivate: true,
        autoResolveIncident: true,
        incidentLabels: {
          _id: true,
        },
        incidentOwnerTeams: {
          _id: true,
        },
        incidentOwnerUsers: {
          _id: true,
        },
        addSloOwnersAsOwners: true,
        lastAlertCreatedAt: true,
        lastAlertResolvedAt: true,
        lastIncidentCreatedAt: true,
        lastIncidentResolvedAt: true,
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: {
        isRoot: true,
      },
    });

  const allPolicyTiers: Array<ServiceLevelObjectiveErrorBudgetPolicyTier> =
    await ServiceLevelObjectiveErrorBudgetPolicyTierService.findBy({
      query: {
        serviceLevelObjectiveId: data.sloId,
        projectId: data.projectId,
      },
      select: POLICY_TIER_SELECT,
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: {
        isRoot: true,
      },
    });

  const policyTiers: Array<ServiceLevelObjectiveErrorBudgetPolicyTier> =
    allPolicyTiers.filter(
      (tier: ServiceLevelObjectiveErrorBudgetPolicyTier): boolean => {
        return tier.isEnabled === true;
      },
    );

  const longestLookbackInMinutes: number = burnRateRules.reduce(
    (longestSoFar: number, rule: ServiceLevelObjectiveBurnRateRule): number => {
      return Math.max(longestSoFar, rule.longWindowInMinutes || 0);
    },
    CURRENT_BURN_RATE_WINDOW_MINUTES,
  );

  return {
    burnRateRules: burnRateRules,
    allPolicyTiers: allPolicyTiers,
    policyTiers: policyTiers,
    longestLookbackInMinutes: longestLookbackInMinutes,
  };
}

/*
 * Everything an evaluation does with what it measured, whichever SLI it
 * measured it from: the status, the error budget policy's tier and deploy
 * gate, the one hooked state write, the feed, history, metrics, owners, and
 * the burn rate rules and policy tiers' alerts and incidents.
 */
async function commitSloEvaluation(
  evaluation: SloMeasuredEvaluation,
): Promise<void> {
  const {
    slo,
    sloId,
    projectId,
    now,
    targetPercentage,
    budget,
    currentBurnRate,
  } = evaluation;
  const checkSloStillEvaluated: SloStillEvaluatedCheckFunction =
    evaluation.isSloStillEvaluated;

  /*
   * Status with hysteresis. Waiting / Misconfigured / Paused are set by the
   * guards above, never by the math — treat them as Healthy on re-entry so
   * the SLO classifies purely from the remaining budget.
   */
  const previousStatus: SloStatus = slo.sloStatus || SloStatus.Healthy;

  const hysteresisInputStatus: SloStatus = isSloUnmeasuredStatus(previousStatus)
    ? SloStatus.Healthy
    : previousStatus;

  const newStatus: SloStatus = SloUtil.computeSloStatus({
    budgetRemainingPercentage: budget.budgetRemainingPercentage,
    currentStatus: hysteresisInputStatus,
    atRiskThresholdPercentage:
      slo.atRiskThresholdPercentage ?? DEFAULT_AT_RISK_THRESHOLD_PERCENTAGE,
  });

  /*
   * Owner notification on a transition INTO AtRisk / BudgetExhausted, rate
   * limited so a rolling window re-crossing a boundary as bad seconds age
   * out does not spam owners.
   *
   * The rate limit must NEVER swallow an escalation into BudgetExhausted.
   * Healthy -> AtRisk notifies and stamps the timer; if the budget then hits 0
   * ten minutes later, the BudgetExhausted transition would be suppressed —
   * and because sloStatus is still persisted as BudgetExhausted, every later
   * tick sees no transition at all, so the notification is never retried. The
   * single most severe event in the system would be dropped permanently. An
   * escalation into BudgetExhausted therefore ignores the interval (it can
   * happen at most once per entry into the state, so it cannot spam).
   */
  const isEscalationToExhausted: boolean =
    newStatus === SloStatus.BudgetExhausted &&
    previousStatus !== SloStatus.BudgetExhausted;

  const isNotificationRateLimitCleared: boolean =
    !slo.statusChangeNotificationSentAt ||
    OneUptimeDate.getDifferenceInMinutes(
      now,
      slo.statusChangeNotificationSentAt,
    ) >= STATUS_NOTIFICATION_MIN_INTERVAL_MINUTES;

  const shouldNotifyOwners: boolean =
    newStatus !== previousStatus &&
    (newStatus === SloStatus.AtRisk ||
      newStatus === SloStatus.BudgetExhausted) &&
    (isEscalationToExhausted || isNotificationRateLimitCleared);

  /*
   * statusChangeNotificationSentAt is deliberately NOT part of this update: it
   * records that owners WERE notified, so it is stamped only after the send
   * actually dispatched something (see below). Stamping it up-front means a
   * failed send silences the next 60 minutes of notifications.
   */
  /*
   * The error budget policy tier, with the same hysteresis as the status
   * (SloErrorBudgetPolicy.computeSloPolicyTier): entered at once, left only
   * once the budget clears the tier's exit percentage. A tier added or edited
   * while the budget is already below it applies on this evaluation like any
   * other - the SLO enters it, and it raises what it is set to raise.
   */
  const policyTier: ServiceLevelObjectiveErrorBudgetPolicyTier | null =
    computeSloPolicyTier({
      budgetRemainingPercentage: budget.budgetRemainingPercentage,
      tiers: evaluation.rules.policyTiers,
      currentTierId: slo.currentErrorBudgetPolicyTierId,
    });

  const policyTierChange: PolicyTierChange = getPolicyTierChange({
    slo: slo,
    policyTier: policyTier,
    now: now,
  });

  /*
   * The deploy gate, read off the tier just decided: deploymentsAllowed is
   * false while that tier freezes deployments, so it is frozen and allowed
   * again with the tier's own hysteresis, and a disabled or deleted tier -
   * which no longer holds the SLO - freezes nothing.
   */
  const deploymentGateChange: SloDeploymentGateChange =
    getSloDeploymentGateChange({
      tier: policyTier,
      stored: {
        deploymentsAllowed: slo.deploymentsAllowed,
        deploymentsFrozenAt: slo.deploymentsFrozenAt,
      },
      now: now,
    });

  const stateUpdate: SloMeasuredColumns & {
    currentSliPercentage: number;
    errorBudgetRemainingPercentage: number;
    currentBurnRate: number;
    sloStatus: SloStatus;
    currentErrorBudgetPolicyTierId?: ObjectID | null;
    currentErrorBudgetPolicyTierName?: string | null;
    currentErrorBudgetPolicyTierEnteredAt?: Date | null;
    deploymentsAllowed?: boolean;
    deploymentsFrozenAt?: Date | null;
  } = {
    // Decimal columns — persisted unrounded.
    currentSliPercentage: evaluation.sliPercentage,
    errorBudgetRemainingPercentage: budget.budgetRemainingPercentage,
    currentBurnRate: currentBurnRate,
    // The budget in the SLI's own unit: whole seconds, or requests.
    ...evaluation.measuredColumns,
    sloStatus: newStatus,
    /*
     * The tier columns only when they change, in this same write: a tier
     * change is user-facing state like the status - the Overview refreshes
     * on it, workflows can follow it, and the audit log records the tier's
     * name (a system event; the SLO's other worker columns are ignored).
     */
    ...policyTierChange.columns,
    /*
     * And the deploy gate beside them, for the same reasons: CI/CD reads it,
     * a workflow can follow it, and the audit log records deploymentsAllowed
     * (its freeze time is bookkeeping, and ignored).
     */
    ...deploymentGateChange.columns,
  };

  /*
   * The re-read, as late as it can be: everything above only read, and the
   * state write below is the evaluation's first write. An SLO disabled,
   * archived or deleted after the sweep took its snapshot stops here - before
   * its status, the StatusChanged feed item, history rows, oneuptime.slo.*
   * metrics, owner notifications and burn rate rules. Its update hook has
   * already resolved whatever was open, and an archived SLO's numbers are
   * promised to stay as they were at archive time. A failed read throws into
   * the sweep's per-SLO catch: nothing is written this tick, and the SLO is
   * measured again on its next cadence.
   */
  if (!(await checkSloStillEvaluated())) {
    logSloNoLongerEvaluated({
      sloId: sloId,
      projectId: projectId,
    });
    return;
  }

  /*
   * This one write stays on the HOOKED path on purpose. Unlike the cadence and
   * notification stamps it carries user-facing state — above all the sloStatus
   * transition, the one event in this job with real semantic meaning, which
   * customer workflows subscribe to — and the model's
   * enableRealtimeEventsOn.update is what refreshes an open SLO page with the
   * new SLI / budget numbers. Routing it hookless would silently break both.
   * Dropping the other two writes already takes this job from 2-3 hooked
   * updates per evaluation down to exactly one.
   */
  await ServiceLevelObjectiveService.updateOneById({
    id: sloId,
    data: stateUpdate,
    props: {
      isRoot: true,
    },
  });

  /*
   * StatusChanged on the SLO feed, for a transition this write just committed.
   * After the write, so a failed write posts nothing and the next tick meets
   * the same transition again. previousStatus reads an SLO that was never
   * evaluated as Healthy, so a first evaluation into Healthy stays silent;
   * the item itself names the stored status, which is what the reader saw.
   */
  // The numbers behind the status, for its feed item and its channel post.
  const statusMeasurement: SloFeedStatusMeasurement = {
    sliPercentage: evaluation.sliPercentage,
    targetPercentage: targetPercentage,
    errorBudgetRemainingPercentage: budget.budgetRemainingPercentage,
    errorBudgetRemainingSeconds: budget.budgetRemainingSeconds,
    requestBudget: evaluation.requestBudget,
    currentBurnRate: currentBurnRate,
    currentBurnRateWindowInMinutes: CURRENT_BURN_RATE_WINDOW_MINUTES,
    atRiskThresholdPercentage:
      slo.atRiskThresholdPercentage ?? DEFAULT_AT_RISK_THRESHOLD_PERCENTAGE,
  };

  if (newStatus !== previousStatus) {
    await postSloStatusChangedFeedItem({
      slo: slo,
      previousStatus: slo.sloStatus,
      newStatus: newStatus,
      now: now,
      measurement: statusMeasurement,
    });
  }

  /*
   * What the error budget policy did on this evaluation, for a change this
   * write committed - to the SLO's feed and to the Slack, Microsoft Teams
   * and Mattermost channels whose rules match it - after the write, so a
   * failed write posts nothing and the next tick meets the same change
   * again, and a change is posted once.
   */
  await postPolicyChange({
    slo: slo,
    allPolicyTiers: evaluation.rules.allPolicyTiers,
    policyTier: policyTier,
    policyTierChange: policyTierChange,
    deploymentGateChange: deploymentGateChange,
    budget: budget,
    requestBudget: evaluation.requestBudget,
    now: now,
  });

  /*
   * And the status, to the Slack, Microsoft Teams and Mattermost rules
   * that pick status changes (#6596): this evaluation's transition, or one
   * an earlier evaluation held back so a flapping SLO cannot flood a
   * channel - asked on every measured evaluation for that reason
   * (SloStatusPosts). After the write, like the feed item: a failed write
   * posts nothing. Owners' notifications below keep their own rate limit:
   * a channel also hears "Healthy again", which owners are never sent.
   */
  await postStatusChangeToWorkspaces({
    slo: slo,
    previousStatus: slo.sloStatus,
    newStatus: newStatus,
    now: now,
    measurement: statusMeasurement,
  });

  // History rows (unrounded values, minute-floored bucket). Non-fatal.
  try {
    const bucketStart: Date = new Date(
      Math.floor(now.getTime() / 60000) * 60000,
    );

    const historyRows: Array<SloHistoryRow> = [
      {
        projectId: projectId,
        sloId: sloId,
        metricName: "sli.percent",
        bucketStart: bucketStart,
        value: evaluation.sliPercentage,
      },
      {
        projectId: projectId,
        sloId: sloId,
        metricName: "error.budget.remaining.percent",
        bucketStart: bucketStart,
        value: budget.budgetRemainingPercentage,
      },
      {
        projectId: projectId,
        sloId: sloId,
        metricName: "burn.rate",
        bucketStart: bucketStart,
        value: currentBurnRate,
      },
    ];

    await SloHistoryService.insertHistoryRows(historyRows);
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Error writing history rows for SLO ${sloId.toString()}: ${err}`,
      {
        projectId: projectId.toString(),
        sloId: sloId.toString(),
      } as LogAttributes,
    );
  }

  /*
   * The same reading as oneuptime.slo.* metrics, so an SLO charts, filters
   * and dashboards like any monitor series. The values are the ones the
   * history rows above just recorded (unrounded), plus the target and the
   * status as an ordinal. The Paused / Misconfigured / zero-data guards
   * returned before this point and post only their target, through
   * setGuardStatusAndResolveOpenAlerts: no SLI, budget, burn rate or status.
   * A request SLI posts no budget in seconds: its budget is in requests.
   *
   * Its own try/catch, and after the history write rather than instead of
   * it: SloHistory keeps 400 days for the long-range charts while metric rows
   * follow the monitor-metric retention, and a ClickHouse failure on either
   * must never cost the owner notification or the burn-rate rules below.
   */
  try {
    await SloMetricUtil.saveSloMetrics({
      projectId: projectId,
      sloId: sloId,
      sloName: slo.name,
      labels: slo.labels,
      values: {
        [SloMetricType.SliPercent]: evaluation.sliPercentage,
        [SloMetricType.TargetPercent]: targetPercentage,
        [SloMetricType.ErrorBudgetRemainingPercent]:
          budget.budgetRemainingPercentage,
        [SloMetricType.ErrorBudgetRemainingSeconds]: evaluation.requestBudget
          ? null
          : budget.budgetRemainingSeconds,
        [SloMetricType.BurnRate]: currentBurnRate,
        [SloMetricType.Status]:
          SloMetricTypeUtil.getStatusMetricValue(newStatus),
      },
    });
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Error writing SLO metrics for SLO ${sloId.toString()}: ${err}`,
      {
        projectId: projectId.toString(),
        sloId: sloId.toString(),
      } as LogAttributes,
    );
  }

  if (shouldNotifyOwners) {
    const wasNotificationSent: boolean = await sendStatusChangeNotification({
      slo: slo,
      newStatus: newStatus,
      sliPercentage: evaluation.sliPercentage,
      budget: budget,
      requestBudget: evaluation.requestBudget,
      targetPercentage: targetPercentage,
    });

    /*
     * Stamp the rate-limit timer only on a send that actually dispatched at
     * least one owner notification. On failure the timer stays where it was, so
     * the next transition is free to notify instead of being silenced for an
     * hour by a notification nobody received.
     *
     * Hookless: this column is the worker's own rate-limit bookkeeping. The
     * notification it records has already gone out through the notification
     * pipeline, and the status change it belongs to was already broadcast by the
     * hooked state write above — a second workflow POST and realtime event for
     * the timestamp would be pure duplication.
     */
    if (wasNotificationSent) {
      await ServiceLevelObjectiveService.updateColumnsByIdWithoutHooks({
        id: sloId,
        data: {
          statusChangeNotificationSentAt: now,
        },
      });
    }
  }

  // Burn rate rules.
  const context: SloEvaluationContext = {
    slo: slo,
    sloId: sloId,
    projectId: projectId,
    burnWindows: evaluation.burnWindows,
    targetPercentage: targetPercentage,
    budget: budget,
    requestBudget: evaluation.requestBudget,
    currentSliPercentage: evaluation.sliPercentage,
    sloStatus: newStatus,
    policyTier: policyTier,
    now: now,
    isAnyMonitorUnderOngoingMaintenance:
      evaluation.isAnyMonitorUnderOngoingMaintenance,
    // The same memoized read the state write already made: never a second one.
    isSloStillEvaluated: checkSloStillEvaluated,
  };

  for (const rule of evaluation.rules.burnRateRules) {
    try {
      await evaluateBurnRateRule({
        context: context,
        rule: rule,
      });
    } catch (err) {
      logger.error(
        `Slo:EvaluateSlos - Error evaluating burn rate rule ${rule.id?.toString()} for SLO ${sloId.toString()}: ${err}`,
        {
          projectId: projectId.toString(),
          sloId: sloId.toString(),
        } as LogAttributes,
      );
    }
  }

  await evaluatePolicyTierOutputs({
    context: context,
    policyTiers: evaluation.rules.policyTiers,
  });
}

/*
 * The tier columns a select reads: the tier, and its outputs exactly as a
 * burn rate rule's are read (see the rule select above for why every option
 * is selected), and its lifecycle stamps.
 */
const POLICY_TIER_SELECT: Select<ServiceLevelObjectiveErrorBudgetPolicyTier> = {
  _id: true,
  projectId: true,
  serviceLevelObjectiveId: true,
  name: true,
  thresholdPercentage: true,
  whatWeDo: true,
  // The deploy gate: whether the tier the SLO is in freezes deployments.
  freezesDeployments: true,
  isEnabled: true,
  shouldCreateAlert: true,
  shouldCreateIncident: true,
  alertSeverityId: true,
  onCallDutyPolicies: {
    _id: true,
  },
  alertTitleTemplate: true,
  alertDescriptionTemplate: true,
  alertRemediationNotes: true,
  isAlertPrivate: true,
  autoResolveAlert: true,
  alertLabels: {
    _id: true,
  },
  alertOwnerTeams: {
    _id: true,
  },
  alertOwnerUsers: {
    _id: true,
  },
  incidentSeverityId: true,
  incidentOnCallDutyPolicies: {
    _id: true,
  },
  incidentTitleTemplate: true,
  incidentDescriptionTemplate: true,
  incidentRemediationNotes: true,
  isIncidentPrivate: true,
  autoResolveIncident: true,
  incidentLabels: {
    _id: true,
  },
  incidentOwnerTeams: {
    _id: true,
  },
  incidentOwnerUsers: {
    _id: true,
  },
  addSloOwnersAsOwners: true,
  lastAlertCreatedAt: true,
  lastAlertResolvedAt: true,
  lastIncidentCreatedAt: true,
  lastIncidentResolvedAt: true,
};

// The tier columns this evaluation writes, and whether the tier changed.
interface PolicyTierChange {
  isTierChange: boolean;
  columns: {
    currentErrorBudgetPolicyTierId?: ObjectID | null;
    currentErrorBudgetPolicyTierName?: string | null;
    currentErrorBudgetPolicyTierEnteredAt?: Date | null;
  };
}

/*
 * What the SLO's tier columns become.
 *
 *   - Another tier, or none after one: a tier change - the three columns
 *     move together, and the entry time is this evaluation's clock.
 *   - The same tier, renamed since it was entered: the name snapshot is
 *     refreshed, quietly (no feed item: the SLO did not move).
 *   - No tier, with a name or entry time left over: they are cleared,
 *     quietly too.
 *   - Otherwise nothing is written.
 *
 * A stored tier that was deleted or disabled counts as left: the budget alone
 * decides the tier, and if that is a different one (or none) it is a change.
 */
function getPolicyTierChange(data: {
  slo: ServiceLevelObjective;
  policyTier: ServiceLevelObjectiveErrorBudgetPolicyTier | null;
  now: Date;
}): PolicyTierChange {
  const { slo, policyTier } = data;

  const storedTierId: ObjectID | undefined = slo.currentErrorBudgetPolicyTierId;

  if (policyTier && policyTier.id) {
    if (!isSameSloPolicyTier(policyTier.id, storedTierId)) {
      return {
        isTierChange: true,
        columns: {
          currentErrorBudgetPolicyTierId: policyTier.id,
          currentErrorBudgetPolicyTierName: policyTier.name || null,
          currentErrorBudgetPolicyTierEnteredAt: data.now,
        },
      };
    }

    if (
      (policyTier.name || null) !==
      (slo.currentErrorBudgetPolicyTierName || null)
    ) {
      return {
        isTierChange: false,
        columns: {
          currentErrorBudgetPolicyTierName: policyTier.name || null,
        },
      };
    }

    return { isTierChange: false, columns: {} };
  }

  if (storedTierId) {
    return {
      isTierChange: true,
      columns: {
        currentErrorBudgetPolicyTierId: null,
        currentErrorBudgetPolicyTierName: null,
        currentErrorBudgetPolicyTierEnteredAt: null,
      },
    };
  }

  if (
    slo.currentErrorBudgetPolicyTierName ||
    slo.currentErrorBudgetPolicyTierEnteredAt
  ) {
    return {
      isTierChange: false,
      columns: {
        currentErrorBudgetPolicyTierName: null,
        currentErrorBudgetPolicyTierEnteredAt: null,
      },
    };
  }

  return { isTierChange: false, columns: {} };
}

/*
 * What the error budget policy posts for an evaluation, in one place, after
 * the same committed write: the SLO's feed first, then the Slack, Microsoft
 * Teams and Mattermost channels and chats of the project's Service Level
 * Objective rules that match the change (SloWorkspaceNotifications), in the
 * feed item's own words.
 *
 *   - A tier change: ErrorBudgetPolicyTierChanged, which also says when the
 *     change froze deployments or allowed them again - one item, and one
 *     message, for both.
 *   - No tier change, but the deploy gate flipped - Freeze Deployments was
 *     switched on or off for the tier the SLO is in:
 *     ErrorBudgetPolicyDeploymentsFrozen or ...DeploymentsAllowed. A CI
 *     freeze is what a release channel needs to hear, so it is posted too.
 *   - Otherwise nothing: a renamed tier refreshes its name quietly, and an
 *     SLO holding its tier under the hysteresis changed nothing.
 *
 * Never throws: the feed and the channels each catch their own failure, so
 * a feed item that fails still goes to the channels, and a workspace that
 * fails costs neither the feed nor the outputs that follow.
 */
async function postPolicyChange(data: {
  slo: ServiceLevelObjective;
  allPolicyTiers: Array<ServiceLevelObjectiveErrorBudgetPolicyTier>;
  policyTier: ServiceLevelObjectiveErrorBudgetPolicyTier | null;
  policyTierChange: PolicyTierChange;
  deploymentGateChange: SloDeploymentGateChange;
  budget: ErrorBudgetResult;
  // A request SLI's budget, said in requests.
  requestBudget: SloFeedRequestBudget | null;
  now: Date;
}): Promise<void> {
  const { slo, deploymentGateChange } = data;

  if (data.policyTierChange.isTierChange) {
    const previousTier: ServiceLevelObjectiveErrorBudgetPolicyTier | null =
      data.allPolicyTiers.find(
        (tier: ServiceLevelObjectiveErrorBudgetPolicyTier): boolean => {
          return isSameSloPolicyTier(
            tier.id,
            slo.currentErrorBudgetPolicyTierId,
          );
        },
      ) || null;

    /*
     * Escalating when the new tier is more severe than the old one. A tier
     * that no longer exists has no threshold to compare, so entering any
     * tier after it reads as entering one.
     */
    const isEscalation: boolean = Boolean(
      data.policyTier &&
        (previousTier
          ? isMoreSevereSloPolicyTier(data.policyTier, previousTier)
          : true),
    );

    const parts: SloFeedMarkdownParts | null =
      await postPolicyTierChangedFeedItem({
        slo: slo,
        previousTierName: slo.currentErrorBudgetPolicyTierName,
        previousTier: previousTier,
        newTier: data.policyTier,
        isEscalation: isEscalation,
        deployments: {
          isAllowed: deploymentGateChange.gate.deploymentsAllowed,
          hasChanged: deploymentGateChange.transition !== null,
        },
        budget: data.budget,
        requestBudget: data.requestBudget,
        now: data.now,
      });

    await postPolicyChangeToWorkspaces({
      slo: slo,
      parts: parts,
      changes: getSloErrorBudgetPolicyChanges({
        isTierChange: true,
        isInTier: Boolean(data.policyTier),
        isEscalation: isEscalation,
        deploymentGateTransition: deploymentGateChange.transition,
      }),
    });
    return;
  }

  if (deploymentGateChange.transition) {
    const parts: SloFeedMarkdownParts | null =
      await postDeploymentGateChangedFeedItem({
        slo: slo,
        tier: data.policyTier,
        transition: deploymentGateChange.transition,
        budget: data.budget,
        requestBudget: data.requestBudget,
        now: data.now,
      });

    await postPolicyChangeToWorkspaces({
      slo: slo,
      parts: parts,
      changes: getSloErrorBudgetPolicyChanges({
        isTierChange: false,
        isInTier: Boolean(data.policyTier),
        isEscalation: false,
        deploymentGateTransition: deploymentGateChange.transition,
      }),
    });
  }
}

/*
 * ErrorBudgetPolicyTierChanged on the SLO feed: the tier left, the tier
 * entered and the agreement for it, colored like the tier (red for a tier at
 * 0%, yellow for any other, green for none), and what the change did to the
 * deploy gate. No acting user - the worker decided this - and posted at the
 * evaluation's clock.
 *
 * Says what it wrote, as its parts, for the channels to post the same words;
 * null when they could not be written. Never throws: the feed must not cost
 * the outputs that follow.
 */
async function postPolicyTierChangedFeedItem(data: {
  slo: ServiceLevelObjective;
  // The tier the SLO was in, by its recorded name, and as a row if it still exists.
  previousTierName: string | undefined;
  previousTier: ServiceLevelObjectiveErrorBudgetPolicyTier | null;
  newTier: ServiceLevelObjectiveErrorBudgetPolicyTier | null;
  // The new tier is more severe than the old one, or the SLO was in none.
  isEscalation: boolean;
  // The deploy gate after the change.
  deployments: SloFeedDeploymentGate;
  budget: ErrorBudgetResult;
  requestBudget: SloFeedRequestBudget | null;
  now: Date;
}): Promise<SloFeedMarkdownParts | null> {
  if (!data.slo.id || !data.slo.projectId) {
    return null;
  }

  let parts: SloFeedMarkdownParts | null = null;

  try {
    const sloMarkdownLink: MarkdownText =
      await ServiceLevelObjectiveService.getSloMarkdownLink({
        projectId: data.slo.projectId,
        sloId: data.slo.id,
        sloName: data.slo.name || "",
      });

    parts = getSloPolicyTierChangedFeedParts({
      sloMarkdownLink: sloMarkdownLink,
      previousTierName: data.previousTierName || data.previousTier?.name,
      newTier: data.newTier
        ? {
            name: data.newTier.name,
            thresholdPercentage: data.newTier.thresholdPercentage,
            whatWeDo: data.newTier.whatWeDo,
          }
        : null,
      isEscalation: data.isEscalation,
      errorBudgetRemainingPercentage: data.budget.budgetRemainingPercentage,
      errorBudgetRemainingSeconds: data.budget.budgetRemainingSeconds,
      requestBudget: data.requestBudget,
      deployments: data.deployments,
    });

    const markdown: SloFeedMarkdown = toSloFeedMarkdown(parts);

    await ServiceLevelObjectiveFeedService.createServiceLevelObjectiveFeedItem({
      serviceLevelObjectiveId: data.slo.id,
      projectId: data.slo.projectId,
      serviceLevelObjectiveFeedEventType:
        ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyTierChanged,
      displayColor: getSloPolicyTierColor(data.newTier),
      feedInfoInMarkdown: markdown.feedInfoInMarkdown,
      moreInformationInMarkdown: markdown.moreInformationInMarkdown,
      postedAt: data.now,
    });
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Error posting the error budget policy tier change feed item for SLO ${data.slo.id.toString()}: ${err}`,
      {
        projectId: data.slo.projectId.toString(),
        sloId: data.slo.id.toString(),
      } as LogAttributes,
    );
  }

  return parts;
}

/*
 * ErrorBudgetPolicyDeploymentsFrozen / ...DeploymentsAllowed on the SLO
 * feed: the deploy gate flipped while the SLO stayed in its tier. Red while
 * frozen, green once allowed; no acting user (the person who switched the
 * tier's Freeze Deployments is in the audit log), posted at the evaluation's
 * clock.
 *
 * Says what it wrote, as its parts, for the channels to post the same words;
 * null when they could not be written. Never throws: the feed must not cost
 * the outputs that follow.
 */
async function postDeploymentGateChangedFeedItem(data: {
  slo: ServiceLevelObjective;
  // The tier the SLO is in, whose switch moved the gate.
  tier: ServiceLevelObjectiveErrorBudgetPolicyTier | null;
  transition: SloDeploymentGateTransition;
  budget: ErrorBudgetResult;
  requestBudget: SloFeedRequestBudget | null;
  now: Date;
}): Promise<SloFeedMarkdownParts | null> {
  if (!data.slo.id || !data.slo.projectId) {
    return null;
  }

  const isAllowed: boolean =
    data.transition === SloDeploymentGateTransition.Allowed;

  let parts: SloFeedMarkdownParts | null = null;

  try {
    const sloMarkdownLink: MarkdownText =
      await ServiceLevelObjectiveService.getSloMarkdownLink({
        projectId: data.slo.projectId,
        sloId: data.slo.id,
        sloName: data.slo.name || "",
      });

    parts = getSloDeploymentGateChangedFeedParts({
      sloMarkdownLink: sloMarkdownLink,
      // The tier's own name, or the one the SLO recorded it under.
      tierName:
        data.tier?.name || data.slo.currentErrorBudgetPolicyTierName || "",
      isAllowed: isAllowed,
      errorBudgetRemainingPercentage: data.budget.budgetRemainingPercentage,
      errorBudgetRemainingSeconds: data.budget.budgetRemainingSeconds,
      requestBudget: data.requestBudget,
    });

    const markdown: SloFeedMarkdown = toSloFeedMarkdown(parts);

    await ServiceLevelObjectiveFeedService.createServiceLevelObjectiveFeedItem({
      serviceLevelObjectiveId: data.slo.id,
      projectId: data.slo.projectId,
      serviceLevelObjectiveFeedEventType: isAllowed
        ? ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyDeploymentsAllowed
        : ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyDeploymentsFrozen,
      displayColor: getSloDeploymentGateColor(isAllowed),
      feedInfoInMarkdown: markdown.feedInfoInMarkdown,
      moreInformationInMarkdown: markdown.moreInformationInMarkdown,
      postedAt: data.now,
    });
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Error posting the deploy gate feed item for SLO ${data.slo.id.toString()}: ${err}`,
      {
        projectId: data.slo.projectId.toString(),
        sloId: data.slo.id.toString(),
      } as LogAttributes,
    );
  }

  return parts;
}

/*
 * The change, posted to the Slack, Microsoft Teams and Mattermost channels
 * and chats of the project's Service Level Objective rules that match the
 * SLO and what moved (`changes`), as one message: the feed item's line and
 * its details, the team's agreement for a new tier among them
 * (getSloFeedChatMarkdown). Posted whether or not the feed took its item:
 * the channels are a sink of their own. Nothing when the item's words could
 * not be written.
 *
 * Never throws: a workspace that is down, slow to refuse or misconfigured
 * is logged, and the evaluation goes on to its history, metrics, owners and
 * outputs as if nothing had been posted.
 */
async function postPolicyChangeToWorkspaces(data: {
  slo: ServiceLevelObjective;
  parts: SloFeedMarkdownParts | null;
  changes: Array<SloErrorBudgetPolicyChange>;
}): Promise<void> {
  if (
    !data.parts ||
    data.changes.length === 0 ||
    !data.slo.id ||
    !data.slo.projectId
  ) {
    return;
  }

  try {
    await SloWorkspaceNotifications.postPolicyChange({
      projectId: data.slo.projectId,
      sloId: data.slo.id,
      changes: data.changes,
      markdown: getSloFeedChatMarkdown(data.parts),
    });
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Error posting the error budget policy change of SLO ${data.slo.id.toString()} to Slack, Microsoft Teams or Mattermost: ${err}`,
      {
        projectId: data.slo.projectId.toString(),
        sloId: data.slo.id.toString(),
      } as LogAttributes,
    );
  }
}

/*
 * The SLO's status, posted to the Slack, Microsoft Teams and Mattermost
 * channels and chats of the project's Service Level Objective rules that
 * pick status changes (SloWorkspaceNotifications.postStatusChange), in the
 * StatusChanged feed item's own words, said against the status the channels
 * last heard. The link is only built when there is something to post.
 *
 * Never throws: a workspace that is down or slow to refuse is logged, and
 * the evaluation goes on to its history, metrics, owners and outputs.
 */
async function postStatusChangeToWorkspaces(data: {
  slo: ServiceLevelObjective;
  previousStatus: SloStatus | undefined;
  newStatus: SloStatus;
  now: Date;
  measurement: SloFeedStatusMeasurement;
}): Promise<void> {
  if (!data.slo.id || !data.slo.projectId) {
    return;
  }

  const sloId: ObjectID = data.slo.id;
  const projectId: ObjectID = data.slo.projectId;

  try {
    await SloWorkspaceNotifications.postStatusChange({
      projectId: projectId,
      sloId: sloId,
      previousStatus: data.previousStatus,
      newStatus: data.newStatus,
      now: data.now,
      buildMarkdown: async (from: SloStatus | null): Promise<MarkdownText> => {
        const sloMarkdownLink: MarkdownText =
          await ServiceLevelObjectiveService.getSloMarkdownLink({
            projectId: projectId,
            sloId: sloId,
            sloName: data.slo.name || "",
          });

        return getSloFeedChatMarkdown(
          getSloStatusChangedFeedParts({
            sloMarkdownLink: sloMarkdownLink,
            previousStatus: from,
            newStatus: data.newStatus,
            measurement: data.measurement,
          }),
        );
      },
    });
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Error posting the status change of SLO ${sloId.toString()} to Slack, Microsoft Teams or Mattermost: ${err}`,
      {
        projectId: projectId.toString(),
        sloId: sloId.toString(),
      } as LogAttributes,
    );
  }
}

/*
 * What the tiers of the error budget policy raise and resolve, after the SLO
 * was put in its tier (context.policyTier).
 *
 *   - The tier the SLO is in raises what it is set to raise, through the very
 *     path a burn rate rule fires through: the outputs it has open are left
 *     alone, a record that is missing is created (or adopted), and
 *     scheduled maintenance holds creation back. So a failed create is
 *     retried on the next tick, and an output switched on while the SLO is
 *     in the tier is raised then.
 *   - A tier the SLO is not in resolves what it has open. Superseded - the
 *     SLO entered a MORE severe tier - it resolves whatever its auto-resolve
 *     switches say, so at most one tier's records are open at a time and the
 *     open one describes the tier the SLO is really in. Recovered - the SLO
 *     moved to a less severe tier, or out of every tier as the window rolled
 *     - it resolves as a burn rate rule does on recovery, honouring its
 *     auto-resolve switches.
 *
 * Tiers the SLO is not in go first, so a superseded record is closed before
 * the new tier's is opened. One tier failing never costs the others.
 */
async function evaluatePolicyTierOutputs(data: {
  context: SloEvaluationContext;
  policyTiers: Array<ServiceLevelObjectiveErrorBudgetPolicyTier>;
}): Promise<void> {
  const { context } = data;
  const currentTier: ServiceLevelObjectiveErrorBudgetPolicyTier | null =
    context.policyTier;

  const isCurrentTier: (
    tier: ServiceLevelObjectiveErrorBudgetPolicyTier,
  ) => boolean = (
    tier: ServiceLevelObjectiveErrorBudgetPolicyTier,
  ): boolean => {
    return Boolean(currentTier && isSameSloPolicyTier(tier.id, currentTier.id));
  };

  const ordered: Array<ServiceLevelObjectiveErrorBudgetPolicyTier> = [
    ...data.policyTiers.filter(
      (tier: ServiceLevelObjectiveErrorBudgetPolicyTier): boolean => {
        return !isCurrentTier(tier);
      },
    ),
    ...data.policyTiers.filter(isCurrentTier),
  ];

  for (const tier of ordered) {
    if (!tier.id) {
      continue;
    }

    try {
      const source: SloRecordSource = getPolicyTierSource({
        context: context,
        tier: tier,
        tierId: tier.id,
      });

      if (isCurrentTier(tier)) {
        // The same gate a burn rate rule passes before anything is created.
        if (!(await context.isSloStillEvaluated())) {
          return;
        }

        await fireSloRecordSource({
          context: context,
          source: source,
        });
        continue;
      }

      const isSuperseded: boolean = Boolean(
        currentTier && isMoreSevereSloPolicyTier(currentTier, tier),
      );

      await resolveSloRecordOutputs({
        context: context,
        source: source,
        rootCause:
          isSuperseded && currentTier
            ? mdText`Superseded: SLO "${context.slo.name || ""}" entered the more severe "${currentTier.name || ""}" tier of its error budget policy.`.toString()
            : mdText`The error budget of SLO "${context.slo.name || ""}" recovered out of the "${tier.name || ""}" tier of its error budget policy.`.toString(),
        // Superseded is not a recovery: the record no longer describes the SLO.
        honourAutoResolve: !isSuperseded,
      });
    } catch (err) {
      logger.error(
        `Slo:EvaluateSlos - Error evaluating error budget policy tier ${tier.id.toString()} for SLO ${context.sloId.toString()}: ${err}`,
        {
          projectId: context.projectId.toString(),
          sloId: context.sloId.toString(),
        } as LogAttributes,
      );
    }
  }
}

/*
 * Commits sloStatus, and only when it actually changed — used by the
 * Waiting / Misconfigured / Paused guards, which skip evaluation entirely.
 *
 * Stays on the HOOKED update path: a status transition is exactly the event
 * customer workflows and the realtime dashboard care about.
 */
async function setSloStatusIfChanged(
  slo: ServiceLevelObjective,
  newStatus: SloStatus,
  transition?: { now?: Date | undefined; reason?: string | undefined },
): Promise<void> {
  if (slo.sloStatus === newStatus) {
    return;
  }

  await ServiceLevelObjectiveService.updateOneById({
    id: slo.id!,
    data: {
      sloStatus: newStatus,
    },
    props: {
      isRoot: true,
    },
  });

  const previousStatus: SloStatus | undefined = slo.sloStatus;

  // keep the in-memory copy consistent for the rest of this evaluation.
  slo.sloStatus = newStatus;

  /*
   * The guard paths' StatusChanged. Posted after the commit, which is the
   * guard's one-shot: the next tick sees no transition, so this never repeats,
   * and a failed resolve (which skips the commit) posts nothing either.
   */
  await postSloStatusChangedFeedItem({
    slo: slo,
    previousStatus: previousStatus,
    newStatus: newStatus,
    now: transition?.now || OneUptimeDate.getCurrentDate(),
    reason: transition?.reason,
  });
}

/*
 * Why a Monitor Uptime SLO measured no time in its window, for the feed: its
 * monitors nothing has checked yet (issue #9031) - every one of them that is
 * not paused - or monitors that recorded no status in it at all.
 */
const SLO_MONITORS_NOT_CHECKED_YET_REASON: string =
  "Nothing has checked the monitors attached to this SLO yet, so it has no time to measure. It is measured automatically from their first check.";

const SLO_NO_TIMELINE_DATA_REASON: string =
  "The monitors attached to this SLO have not recorded any status in its window yet. It is measured automatically once they do.";

// The status a guard gives an SLO, and why, for its StatusChanged feed item.
interface SloGuardOutcome {
  status: SloStatus;
  reason: string;
}

/*
 * What a Monitor Uptime SLO that measured no time in its window is: Waiting
 * when nothing has checked its monitors yet (#9354), Misconfigured when they
 * were checked and recorded no status in it. The SLO page's banner reads the
 * same rule (SloMonitorsFirstCheck), so it says "Waiting for the first
 * check" exactly when this status is given.
 */
function getNoTimelineDataGuard(monitors: Array<Monitor>): SloGuardOutcome {
  if (areSloMonitorsWaitingForFirstCheck(monitors)) {
    return {
      status: SloStatus.Waiting,
      reason: SLO_MONITORS_NOT_CHECKED_YET_REASON,
    };
  }

  return {
    status: SloStatus.Misconfigured,
    reason: SLO_NO_TIMELINE_DATA_REASON,
  };
}

/*
 * The first Misconfigured guard folds three different problems into one
 * status. The feed says which, because "Misconfigured" alone sends the reader
 * looking in the wrong place. (The target check is defence in depth - the
 * create and update hooks reject such a target - so it is the fallback.)
 */
function getMisconfiguredGuardReason(data: {
  sliType: SliType | undefined;
  monitorCount: number;
}): string {
  if (data.sliType !== SliType.MonitorUptime) {
    return "This SLO's SLI type is not one OneUptime measures. Choose Monitor Uptime, Request Success, Request Latency or Metric.";
  }

  if (data.monitorCount === 0) {
    return "No monitors are attached to this SLO, so there is nothing to measure. Attach monitors, or add a monitor rule that matches some.";
  }

  return "This SLO's target is outside the valid range - it must be greater than 0 and below 100.";
}

/*
 * StatusChanged on the SLO feed: the transition, colored like the status
 * pill, with the numbers behind it (or, for a guard, the reason there are
 * none). No acting user - the worker decided this, not a person - and posted
 * at the evaluation's own clock so it sorts with the rest of the tick.
 *
 * Never throws. The feed describes the evaluation; it must never be able to
 * cost the history rows, owner notifications or burn rate rules that follow.
 */
async function postSloStatusChangedFeedItem(data: {
  slo: ServiceLevelObjective;
  previousStatus: SloStatus | undefined;
  newStatus: SloStatus;
  now: Date;
  measurement?: SloFeedStatusMeasurement | undefined;
  reason?: string | undefined;
}): Promise<void> {
  if (!data.slo.id || !data.slo.projectId) {
    return;
  }

  try {
    const sloMarkdownLink: MarkdownText =
      await ServiceLevelObjectiveService.getSloMarkdownLink({
        projectId: data.slo.projectId,
        sloId: data.slo.id,
        // getDueSlos selects the name; "" keeps a nameless row from a lookup.
        sloName: data.slo.name || "",
      });

    const markdown: SloFeedMarkdown = getSloStatusChangedFeedMarkdown({
      sloMarkdownLink: sloMarkdownLink,
      previousStatus: data.previousStatus,
      newStatus: data.newStatus,
      measurement: data.measurement,
      reason: data.reason,
    });

    await ServiceLevelObjectiveFeedService.createServiceLevelObjectiveFeedItem({
      serviceLevelObjectiveId: data.slo.id,
      projectId: data.slo.projectId,
      serviceLevelObjectiveFeedEventType:
        ServiceLevelObjectiveFeedEventType.StatusChanged,
      displayColor: getSloStatusColor(data.newStatus),
      feedInfoInMarkdown: markdown.feedInfoInMarkdown,
      moreInformationInMarkdown: markdown.moreInformationInMarkdown,
      postedAt: data.now,
    });
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Error posting the status change feed item for SLO ${data.slo.id.toString()}: ${err}`,
      {
        projectId: data.slo.projectId.toString(),
        sloId: data.slo.id.toString(),
      } as LogAttributes,
    );
  }
}

/*
 * Guard exit path (Waiting / Misconfigured / Paused): set the status and, ON THE
 * TRANSITION ONLY, resolve everything this SLO's burn-rate rules have open —
 * the Alerts they raised and the Incidents they declared.
 *
 * Why: the guards return before the burn-rate rule loop, so a record that is
 * already open (possibly with an on-call escalation attached) would otherwise
 * never be resolved while the SLO sits Waiting, Misconfigured or Paused — the rule loop
 * that owns resolution is simply not reached. Resolving here is safe because
 * nothing NEW can be declared while the SLO is in one of these states, and
 * doing it only on the transition keeps it from re-resolving the same records
 * every tick.
 *
 * The resolve columns are deliberately NOT stamped: they drive the re-fire
 * suppression window of a live rule, and this is a state change of the SLO, not
 * a burn rate that recovered. What the service DOES clear is the rule's
 * created columns — the worker's own firing gate reads those, so leaving them
 * set would silence the rule for the rest of the burn once the SLO comes back.
 *
 * ORDER MATTERS: resolve FIRST, commit the status LAST. The status write is what
 * makes this a one-shot ("only on the transition"), so committing it before the
 * resolve turns any resolve failure into a permanent one — the next tick sees no
 * transition, returns early, and never retries, stranding the alert and its
 * on-call escalation forever. resolveOpenBurnRateAlertsAndIncidentsForSlo loads
 * its rules with a findBy that is not internally guarded, so this is not
 * hypothetical. Resolving first means a failure simply leaves the status where
 * it was and the next tick tries the whole thing again; the resolve itself is
 * idempotent, so the retry is harmless, and the status guard still keeps it to
 * once per transition in the happy path.
 *
 * The error budget policy's tier, and the deploy gate read off it
 * (deploymentsAllowed), are left exactly as they were: an unmeasured budget
 * is not a recovered one, so a Waiting, Paused or Misconfigured SLO keeps the answer
 * it gave CI/CD - a nightly maintenance pause neither lifts a freeze nor
 * starts one.
 */
async function setGuardStatusAndResolveOpenAlerts(data: {
  slo: ServiceLevelObjective;
  sloId: ObjectID;
  projectId: ObjectID;
  status: SloStatus;
  // The evaluation clock and the why, for the StatusChanged feed item.
  now?: Date | undefined;
  reason?: string | undefined;
  // The evaluation's one shared re-read of isEnabled / isArchived.
  isSloStillEvaluated: SloStillEvaluatedCheckFunction;
}): Promise<void> {
  if (data.slo.sloStatus === data.status) {
    /*
     * Already committed: this transition was handled by an earlier tick.
     *
     * The target point still goes out on every such tick. The SLO dashboard
     * picker lists only the names posted in the last day, and an SLO can sit
     * Paused or Misconfigured for weeks. It is deliberately not gated on the
     * mid-sweep re-read, which this branch never pays for: the point is
     * configuration rather than a measurement, so for an SLO retired after
     * the sweep started it only keeps the name pickable one cadence longer.
     */
    await saveGuardTargetMetric(data);
    return;
  }

  /*
   * A guard transition resolves, commits a status and posts a feed item, so
   * it re-reads first, the same as the measured path does before its state
   * write. Only a real transition pays for the read: an unchanged status
   * already returned above.
   */
  if (!(await data.isSloStillEvaluated())) {
    logSloNoLongerEvaluated({
      sloId: data.sloId,
      projectId: data.projectId,
    });
    return;
  }

  /*
   * Before the resolve, not after the status commit: saveSloGuardMetrics never
   * throws, and a resolve that keeps failing (retried every tick, see ORDER
   * MATTERS above) must not also keep the SLO out of the dashboard picker.
   */
  await saveGuardTargetMetric(data);

  /*
   * No rootCause is passed, so the service applies its own "SLO was disabled
   * or deleted" default. The override exists for the archive hook, which needs
   * its own wording; this path has never passed one.
   */
  await ServiceLevelObjectiveService.resolveOpenBurnRateAlertsAndIncidentsForSlo(
    {
      sloId: data.sloId,
      projectId: data.projectId,
    },
  );

  await setSloStatusIfChanged(data.slo, data.status, {
    now: data.now,
    reason: data.reason,
  });
}

/*
 * The guard paths' only metric: the SLO's target, with the same name, id and
 * label attributes as an evaluation, so the SLO dashboard's toolbar picker
 * keeps listing an SLO that is Paused, Misconfigured or not yet measured. See
 * SloMetricUtil.saveSloGuardMetrics for why nothing else is posted. It never
 * throws, so no call site needs its own try/catch.
 */
async function saveGuardTargetMetric(data: {
  slo: ServiceLevelObjective;
  sloId: ObjectID;
  projectId: ObjectID;
}): Promise<void> {
  await SloMetricUtil.saveSloGuardMetrics({
    projectId: data.projectId,
    sloId: data.sloId,
    sloName: data.slo.name,
    labels: data.slo.labels,
    targetPercentage: data.slo.targetPercentage,
  });
}

/*
 * Burn rate over the trailing lookback window, computed from the already
 * fetched timelines. No data in the lookback => burn 0 (computeBurnRate's
 * contract) — no evidence of burn.
 *
 * CAVEAT: computeTimeSli clamps its denominator forward to the first observed
 * event, so on an SLO younger than `lookbackInMinutes` this measures the data
 * age, not the requested window, and reads high. Alerting callers must gate on
 * having a full window of history first (see the gate in evaluateBurnRateRule).
 * The currentBurnRate state column accepts that caveat: it is a display value,
 * it never pages, and reading the observed burn of a young SLO is what the
 * overview is supposed to show.
 */
function computeBurnRateForLookback(data: {
  perMonitorTimelines: Array<MonitorTimelineSet>;
  downtimeStatuses: Array<MonitorStatus>;
  mode: SloMultiMonitorMode;
  targetPercentage: number;
  lookbackInMinutes: number;
  now: Date;
}): number {
  const lookbackWindow: UptimeWindow = {
    startDate: OneUptimeDate.addRemoveMinutes(
      data.now,
      -1 * data.lookbackInMinutes,
    ),
    endDate: data.now,
  };

  const sli: TimeSliResult = SloUtil.computeTimeSli({
    perMonitorTimelines: data.perMonitorTimelines,
    downtimeStatuses: data.downtimeStatuses,
    window: lookbackWindow,
    mode: data.mode,
  });

  return SloUtil.computeBurnRate({
    badSeconds: sli.badSeconds,
    totalSeconds: sli.totalSeconds,
    targetPercentage: data.targetPercentage,
  });
}

/*
 * Simplified form of MonitorAlert's scheduled-maintenance suppression: the
 * SLO alerting layer suppresses burn-rate alert CREATION while any attached
 * monitor is attached to a ScheduledMaintenance in progress - in its
 * project's ongoing state, or in a state of the project's own placed between
 * Ongoing and Ended, such as "Verifying" (the same in-progress states
 * MonitorMaintenanceSuppression asks for, intersected against the SLO's
 * monitors instead of series labels). Existing open alerts still resolve
 * normally.
 */
async function isAnySloMonitorUnderOngoingMaintenance(data: {
  projectId: ObjectID;
  monitorIds: Array<ObjectID>;
}): Promise<boolean> {
  const inProgressStateIds: Array<ObjectID> =
    await ScheduledMaintenanceStateService.getInProgressScheduledMaintenanceStateIds(
      data.projectId,
    );

  if (inProgressStateIds.length === 0) {
    return false;
  }

  const ongoingEvents: Array<ScheduledMaintenance> =
    await ScheduledMaintenanceService.findBy({
      query: {
        projectId: data.projectId,
        currentScheduledMaintenanceStateId: QueryHelper.any(inProgressStateIds),
      },
      select: {
        _id: true,
        monitors: {
          _id: true,
        },
      },
      skip: 0,
      limit: LIMIT_PER_PROJECT,
      props: {
        isRoot: true,
      },
    });

  if (ongoingEvents.length === 0) {
    return false;
  }

  const sloMonitorIds: Set<string> = new Set<string>(
    data.monitorIds.map((monitorId: ObjectID) => {
      return monitorId.toString();
    }),
  );

  for (const event of ongoingEvents) {
    for (const monitor of event.monitors || []) {
      if (monitor.id && sloMonitorIds.has(monitor.id.toString())) {
        return true;
      }
    }
  }

  return false;
}

/*
 * Re-reads the two flags that take an SLO out of evaluation, mirroring
 * getDueSlos' own filter (enabled AND not archived) so the two gates can never
 * disagree about what "still evaluated" means.
 *
 * Why it exists: the sweep evaluates a SNAPSHOT of due SLOs taken when it
 * started, and a large sweep can take minutes to reach the last one. An SLO a
 * user disables or archives in that gap has already had everything open
 * resolved by the service's update hook, and an archived SLO is promised to
 * keep the numbers it had at archive time. Evaluating it from the stale
 * snapshot would overwrite its status and budget, post a StatusChanged item
 * under the "Archived" one, write history and metrics, email, text and call
 * its owners - and open a fresh alert or incident that nothing would ever
 * resolve, because the worker will not look at that SLO again. A deleted SLO
 * (no row) is treated the same way.
 *
 * So every write an evaluation makes is gated on it, through one memoized read
 * per evaluation: the measured path reads right before its state write, a
 * guard right before it commits a transition, and burn rate firing reuses that
 * answer. Resolving is gated too - the disable, archive and delete hooks have
 * already resolved what was open, so the worker would only post a second
 * "resolved" for it. The read and the writes are not atomic: this narrows the
 * window from a whole sweep to a single evaluation, it does not close it.
 */
function logSloNoLongerEvaluated(data: {
  sloId: ObjectID;
  projectId: ObjectID;
}): void {
  logger.debug(
    `Slo:EvaluateSlos - Skipping SLO ${data.sloId.toString()}: it was disabled, archived or deleted after this sweep started, so this evaluation writes nothing for it.`,
    {
      projectId: data.projectId.toString(),
      sloId: data.sloId.toString(),
    } as LogAttributes,
  );
}

async function isSloStillEvaluated(data: {
  sloId: ObjectID;
}): Promise<boolean> {
  const current: ServiceLevelObjective | null =
    await ServiceLevelObjectiveService.findOneById({
      id: data.sloId,
      select: {
        _id: true,
        isEnabled: true,
        isArchived: true,
      },
      props: {
        isRoot: true,
      },
    });

  if (!current) {
    return false;
  }

  return current.isEnabled === true && current.isArchived === false;
}

/*
 * Whether a rule's long window counted enough requests to fire on: always,
 * for a time-based SLI (no sample count) or a rule with no minimum.
 */
function hasEnoughSamplesForRule(data: {
  rule: ServiceLevelObjectiveBurnRateRule;
  sampleCount: number | null;
}): boolean {
  const minimumSampleCount: number = Number(data.rule.minimumSampleCount);

  if (
    data.sampleCount === null ||
    !isFinite(minimumSampleCount) ||
    minimumSampleCount <= 0
  ) {
    return true;
  }

  return data.sampleCount >= minimumSampleCount;
}

async function evaluateBurnRateRule(data: {
  context: SloEvaluationContext;
  rule: ServiceLevelObjectiveBurnRateRule;
}): Promise<void> {
  const { context, rule } = data;

  if (!rule.id) {
    return;
  }

  const ruleId: ObjectID = rule.id;

  /*
   * Unevaluatable configuration. The create/update hooks reject all of this,
   * so reaching here means a row written before those validators existed (or
   * one whose windows were nulled out directly in the database).
   *
   * It still has to RESOLVE. Returning early — which is what this guard used
   * to do — left a rule that had already fired holding its alert, its
   * incident and their on-call escalations open forever, with nothing in the
   * product able to close them: the worker is the only resolver, and it never
   * got past this line.
   */
  if (
    !rule.burnRateThreshold ||
    rule.burnRateThreshold <= 0 ||
    !rule.longWindowInMinutes ||
    !rule.shortWindowInMinutes
  ) {
    await resolveSloRecordOutputs({
      context: context,
      source: getBurnRateRuleSource({
        context: context,
        rule: rule,
        ruleId: ruleId,
        burnRates: null,
      }),
      rootCause:
        "Auto-resolved because this SLO burn rate rule no longer has a valid threshold and window configuration, so it can no longer justify staying open.",
      // Not a recovery: the rule cannot justify the record at all any more.
      honourAutoResolve: false,
    });
    return;
  }

  const threshold: number = rule.burnRateThreshold;

  /*
   * Full-long-window gate — it gates FIRING ONLY.
   *
   * computeTimeSli clamps its denominator forward to the earliest observed event
   * (AnyDown directly; MonitorSecondsAverage through
   * UptimeUtil.getTotalDowntimeInSeconds). That is correct for a compliance
   * window, but inside a FIXED-LENGTH burn window it silently turns the
   * denominator into the DATA AGE: a monitor whose first event is 5 minutes old
   * with 20 seconds of downtime computes 66.7x over a "60-minute" long window
   * instead of 5.6x. Both windows then measure the same few minutes, both
   * breach, and the multi-window rule — whose whole purpose is to require
   * SUSTAINED evidence before paging — pages on seconds of data. Every freshly
   * created SLO + monitor pair would page on its first blip.
   *
   * So a rule may only FIRE once the SLO has at least a full long window of
   * history. RESOLUTION, though, is the one decision that is safe without a
   * fresh long-window measurement, and gating it too was its own bug: a rule
   * that can no longer justify a page must not keep one open. Swap an SLO's
   * monitor for a 10-minute-old one while its "slow burn" (360-minute) rule is
   * firing and every subsequent tick used to return here — leaving the alert and
   * its on-call escalation open forever, with nothing in the product able to
   * close it. So when the window is short we skip the firing decision (and the
   * long-window hold state, which is equally unmeasurable) and fall through to
   * the resolution branch below.
   */
  const hasFullLongWindow: boolean = context.burnWindows.hasFullWindow(
    rule.longWindowInMinutes,
  );

  if (hasFullLongWindow) {
    const burnRateLong: number = context.burnWindows.burnRate(
      rule.longWindowInMinutes,
    );

    const burnRateShort: number = context.burnWindows.burnRate(
      rule.shortWindowInMinutes,
    );

    /*
     * Minimum Sample Count, for a request SLI: on a quiet service one failed
     * request in an hour is a 100% error rate, so a rule whose long window
     * counted fewer requests than its minimum does not fire. It is no
     * recovery either - the burn is just not trustworthy - so a breached long
     * window holds, as below, and a recovered one resolves.
     */
    const hasEnoughSamples: boolean = hasEnoughSamplesForRule({
      rule: rule,
      sampleCount: context.burnWindows.sampleCount(rule.longWindowInMinutes),
    });

    // Multi-window firing: both windows must breach (Google SRE Workbook).
    const isFiring: boolean =
      burnRateLong >= threshold &&
      burnRateShort >= threshold &&
      hasEnoughSamples;

    if (isFiring) {
      /*
       * Last check before anything is created: was this SLO disabled,
       * archived or deleted after the sweep took its snapshot? The evaluation
       * already asked right before its state write, and stopped there if so,
       * so this reuses that memoized answer instead of reading again. It stays
       * so that no path can ever reach a page without passing the gate.
       */
      if (!(await context.isSloStillEvaluated())) {
        logger.debug(
          `Slo:EvaluateSlos - Not firing burn rate rule ${ruleId.toString()}: SLO ${context.sloId.toString()} was disabled, archived or deleted after this sweep started.`,
          {
            projectId: context.projectId.toString(),
            sloId: context.sloId.toString(),
          } as LogAttributes,
        );
        return;
      }

      await fireSloRecordSource({
        context: context,
        source: getBurnRateRuleSource({
          context: context,
          rule: rule,
          ruleId: ruleId,
          burnRates: {
            long: burnRateLong,
            short: burnRateShort,
          },
        }),
      });
      return;
    }

    /*
     * Resolve ONLY when the long window drops below the threshold — resolving
     * on the short window guarantees paging flap on recurring outages (fires,
     * recovers 5 minutes, refires all night). A long-window breach with a
     * recovered short window is neither firing nor resolved: hold state.
     */
    if (burnRateLong >= threshold) {
      return;
    }
  } else {
    logger.debug(
      `Slo:EvaluateSlos - Not firing burn rate rule ${ruleId.toString()} for SLO ${context.sloId.toString()}: not enough history to evaluate a ${rule.longWindowInMinutes}-minute burn window (earliest observed data: ${context.burnWindows.earliestData?.toISOString() || "none"}). An already-open alert or incident for this rule is still resolved.`,
      {
        projectId: context.projectId.toString(),
        sloId: context.sloId.toString(),
      } as LogAttributes,
    );
  }

  /*
   * Resolution branch. Reached either because the long window is measurable and
   * has recovered, or because it is no longer measurable at all — in both cases
   * nothing here can justify keeping a page open, whether that page came from
   * an Alert or from an Incident.
   */
  await resolveSloRecordOutputs({
    context: context,
    source: getBurnRateRuleSource({
      context: context,
      rule: rule,
      ruleId: ruleId,
      burnRates: null,
    }),
    rootCause: hasFullLongWindow
      ? "Burn rate dropped below threshold."
      : context.requestBudget
        ? mdText`The SLO no longer has ${rule.longWindowInMinutes} minutes of counted requests, so this burn rate rule can no longer justify an open alert or incident.`.toString()
        : mdText`The SLO no longer has ${rule.longWindowInMinutes} minutes of monitoring history, so this burn rate rule can no longer justify an open alert or incident.`.toString(),
    /*
     * Only a measured recovery is what the rule's auto-resolve switches
     * describe. Losing the history to measure at all is not a recovery - the
     * rule can no longer justify the record - so it resolves either way.
     */
    honourAutoResolve: hasFullLongWindow,
  });
}

/*
 * WHAT RAISES A RECORD: a burn rate rule, or a tier of the SLO's error budget
 * policy.
 *
 * Both carry the same output settings under the same column names - the two
 * output flags, the severities, the on-call lists, the templates, the private
 * and auto-resolve switches, the labels and the owners - and the same four
 * lifecycle stamps, so everything from here to the feed items raises,
 * adopts, stamps and resolves a record the same way for either: the source
 * only says what differs. That is its fingerprint, how its two output flags
 * read, its re-fire suppression (a tier has none: the tier hysteresis already
 * keeps a budget hovering at a threshold from flapping), the words its logs
 * and feed items use, what its records say, and the service its stamps and
 * resolves go through.
 */
type SloRecordSourceRow =
  | ServiceLevelObjectiveBurnRateRule
  | ServiceLevelObjectiveErrorBudgetPolicyTier;

interface SloRecordSourceWords {
  // "burn rate rule", within a sentence and in logs.
  noun: string;
  // "Burn rate rule", opening a feed item.
  feedNoun: string;
  // "rule", as in "this rule's alert".
  shortNoun: string;
  // What a record resolved by hand, once nothing holds it open, makes possible.
  resolvedByHandFollowUp: string;
}

interface SloRecordFeedEventTypes {
  alertRaised: ServiceLevelObjectiveFeedEventType;
  alertResolved: ServiceLevelObjectiveFeedEventType;
  incidentDeclared: ServiceLevelObjectiveFeedEventType;
  incidentResolved: ServiceLevelObjectiveFeedEventType;
}

interface SloRecordLifecycleColumns {
  lastAlertCreatedAt?: Date;
  lastAlertResolvedAt?: Date;
  lastIncidentCreatedAt?: Date;
  lastIncidentResolvedAt?: Date;
}

interface SloRecordSource {
  id: ObjectID;
  name: string;
  // The row: its output settings and lifecycle stamps, read by column name.
  row: SloRecordSourceRow;
  // Computed on first use: most ticks never need it.
  getFingerprint: () => string;
  shouldCreateAlert: boolean;
  shouldCreateIncident: boolean;
  refireSuppressionMinutes: number;
  words: SloRecordSourceWords;
  feedEventTypes: SloRecordFeedEventTypes;
  buildDeclaration: (data: {
    fingerprint: string;
    logAttributes: LogAttributes;
  }) => Promise<SloRecordDeclaration>;
  // The numbers a raised item quotes - the ones the record carries.
  getFeedMeasurementLines: (
    variables: SloBurnRateTemplateVariables,
  ) => Array<MarkdownText>;
  saveLifecycleColumns: (columns: SloRecordLifecycleColumns) => Promise<void>;
  resolveOpenAlerts: (rootCause: string) => Promise<void>;
  resolveOpenIncidents: (rootCause: string) => Promise<void>;
}

const BURN_RATE_RULE_WORDS: SloRecordSourceWords = {
  noun: "burn rate rule",
  feedNoun: "Burn rate rule",
  shortNoun: "rule",
  resolvedByHandFollowUp: "The burn has recovered, so the rule can fire again.",
};

const POLICY_TIER_WORDS: SloRecordSourceWords = {
  noun: "error budget policy tier",
  feedNoun: "Error budget policy tier",
  shortNoun: "tier",
  resolvedByHandFollowUp:
    "The SLO has left the tier, so the tier can raise it again.",
};

const BURN_RATE_RULE_FEED_EVENT_TYPES: SloRecordFeedEventTypes = {
  alertRaised: ServiceLevelObjectiveFeedEventType.BurnRateAlertRaised,
  alertResolved: ServiceLevelObjectiveFeedEventType.BurnRateAlertResolved,
  incidentDeclared: ServiceLevelObjectiveFeedEventType.BurnRateIncidentDeclared,
  incidentResolved: ServiceLevelObjectiveFeedEventType.BurnRateIncidentResolved,
};

const POLICY_TIER_FEED_EVENT_TYPES: SloRecordFeedEventTypes = {
  alertRaised: ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyAlertRaised,
  alertResolved:
    ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyAlertResolved,
  incidentDeclared:
    ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyIncidentDeclared,
  incidentResolved:
    ServiceLevelObjectiveFeedEventType.ErrorBudgetPolicyIncidentResolved,
};

// "Burn rate rule <id>", how a log line opens about a source.
function getSloRecordSourceLabel(source: SloRecordSource): string {
  const noun: string = source.words.noun;

  return `${noun.charAt(0).toUpperCase()}${noun.slice(1)} ${source.id.toString()}`;
}

function getBurnRateRuleSource(data: {
  context: SloEvaluationContext;
  rule: ServiceLevelObjectiveBurnRateRule;
  ruleId: ObjectID;
  // The burn rates that made it fire; null on the paths that only resolve.
  burnRates: { long: number; short: number } | null;
}): SloRecordSource {
  const { context, rule, ruleId } = data;
  let fingerprint: string | null = null;

  return {
    id: ruleId,
    name: rule.name || "",
    row: rule,
    getFingerprint: (): string => {
      if (fingerprint === null) {
        fingerprint =
          ServiceLevelObjectiveBurnRateRuleService.getBurnRateFingerprint({
            serviceLevelObjectiveId: context.sloId,
            burnRateRuleId: ruleId,
          });
      }

      return fingerprint;
    },
    /*
     * `!== false` for the alert and `=== true` for the incident: the alert
     * column defaults to true and a rule read without it must keep paging,
     * the incident column defaults to false.
     */
    shouldCreateAlert: rule.shouldCreateAlert !== false,
    shouldCreateIncident: rule.shouldCreateIncident === true,
    // Defaults to the long window, which every evaluable rule has.
    refireSuppressionMinutes:
      rule.refireSuppressionMinutes ?? rule.longWindowInMinutes ?? 0,
    words: BURN_RATE_RULE_WORDS,
    feedEventTypes: BURN_RATE_RULE_FEED_EVENT_TYPES,
    buildDeclaration: (args: {
      fingerprint: string;
      logAttributes: LogAttributes;
    }): Promise<SloRecordDeclaration> => {
      return buildBurnRateDeclaration({
        context: context,
        rule: rule,
        fingerprint: args.fingerprint,
        burnRateLong: data.burnRates ? data.burnRates.long : Number.NaN,
        burnRateShort: data.burnRates ? data.burnRates.short : Number.NaN,
        logAttributes: args.logAttributes,
      });
    },
    getFeedMeasurementLines: getBurnRateFeedMeasurementLines,
    saveLifecycleColumns: async (
      columns: SloRecordLifecycleColumns,
    ): Promise<void> => {
      await ServiceLevelObjectiveBurnRateRuleService.updateOneById({
        id: ruleId,
        data: columns,
        props: {
          isRoot: true,
        },
      });
    },
    resolveOpenAlerts: async (rootCause: string): Promise<void> => {
      await ServiceLevelObjectiveBurnRateRuleService.resolveOpenAlertsForRule({
        serviceLevelObjectiveId: context.sloId,
        burnRateRuleId: ruleId,
        projectId: context.projectId,
        rootCause: rootCause,
      });
    },
    resolveOpenIncidents: async (rootCause: string): Promise<void> => {
      await ServiceLevelObjectiveBurnRateRuleService.resolveOpenIncidentsForRule(
        {
          serviceLevelObjectiveId: context.sloId,
          burnRateRuleId: ruleId,
          projectId: context.projectId,
          rootCause: rootCause,
        },
      );
    },
  };
}

function getPolicyTierSource(data: {
  context: SloEvaluationContext;
  tier: ServiceLevelObjectiveErrorBudgetPolicyTier;
  tierId: ObjectID;
}): SloRecordSource {
  const { context, tier, tierId } = data;
  let fingerprint: string | null = null;

  return {
    id: tierId,
    name: tier.name || "",
    row: tier,
    getFingerprint: (): string => {
      if (fingerprint === null) {
        fingerprint =
          ServiceLevelObjectiveErrorBudgetPolicyTierService.getPolicyTierFingerprint(
            {
              serviceLevelObjectiveId: context.sloId,
              policyTierId: tierId,
            },
          );
      }

      return fingerprint;
    },
    // Both off by default, so both `=== true`: a tier raises nothing unasked.
    shouldCreateAlert: tier.shouldCreateAlert === true,
    shouldCreateIncident: tier.shouldCreateIncident === true,
    refireSuppressionMinutes: 0,
    words: POLICY_TIER_WORDS,
    feedEventTypes: POLICY_TIER_FEED_EVENT_TYPES,
    buildDeclaration: (args: {
      fingerprint: string;
      logAttributes: LogAttributes;
    }): Promise<SloRecordDeclaration> => {
      return buildPolicyTierDeclaration({
        context: context,
        tier: tier,
        fingerprint: args.fingerprint,
        logAttributes: args.logAttributes,
      });
    },
    getFeedMeasurementLines: getPolicyTierFeedMeasurementLines,
    saveLifecycleColumns: async (
      columns: SloRecordLifecycleColumns,
    ): Promise<void> => {
      await ServiceLevelObjectiveErrorBudgetPolicyTierService.updateOneById({
        id: tierId,
        data: columns,
        props: {
          isRoot: true,
        },
      });
    },
    resolveOpenAlerts: async (rootCause: string): Promise<void> => {
      await ServiceLevelObjectiveErrorBudgetPolicyTierService.resolveOpenAlertsForTier(
        {
          serviceLevelObjectiveId: context.sloId,
          policyTierId: tierId,
          projectId: context.projectId,
          rootCause: rootCause,
        },
      );
    },
    resolveOpenIncidents: async (rootCause: string): Promise<void> => {
      await ServiceLevelObjectiveErrorBudgetPolicyTierService.resolveOpenIncidentsForTier(
        {
          serviceLevelObjectiveId: context.sloId,
          policyTierId: tierId,
          projectId: context.projectId,
          rootCause: rootCause,
        },
      );
    },
  };
}

/*
 * Close whichever of the rule's two outputs is currently open, and stamp only
 * the ones that actually closed.
 *
 * Each output is resolved from its OWN lifecycle columns rather than from what
 * the rule is configured to declare today: a rule that raised an alert last
 * week and has since been switched to incidents only must still get that alert
 * closed, and the configuration says nothing about what is already open.
 *
 * A failure on one side must not strand the other, and a side that failed must
 * NOT be stamped — the stamp is what tells the next tick there is nothing left
 * to resolve. So both sides are attempted, only the successful ones are
 * stamped, and the first error is rethrown for the per-rule handler to log.
 *
 * Auto-resolve. `honourAutoResolve` is true only on the measured-recovery
 * branch, because that is the one decision the rule's autoResolveAlert /
 * autoResolveIncident switches describe. With a side's switch off, that side
 * is not resolved; the worker only asks whether a human has closed it yet:
 *   - still open: nothing is written, so the rule keeps reading that output as
 *     firing and cannot declare a duplicate on top of it;
 *   - closed by hand: the resolve is stamped now, so the lifecycle ends and the
 *     rule can fire again once its suppression window has passed. Without this
 *     a manually resolved record would leave the rule stamped as firing - and
 *     silent - forever.
 * The other callers (an unevaluatable rule, an SLO without a long window of
 * history) pass false: the rule can no longer justify the record at all, the
 * same reasoning the administrative resolves in the rule and SLO lifecycle
 * hooks follow, and those never consult the switches either.
 */
async function resolveSloRecordOutputs(data: {
  context: SloEvaluationContext;
  source: SloRecordSource;
  rootCause: string;
  honourAutoResolve: boolean;
}): Promise<void> {
  const { context, source, rootCause } = data;

  const isAlertOpen: boolean = isBurnRateRuleAlertFiring(source.row);
  const isIncidentOpen: boolean = isBurnRateRuleIncidentFiring(source.row);

  if (!isAlertOpen && !isIncidentOpen) {
    return;
  }

  const resolvedColumns: {
    lastAlertResolvedAt?: Date;
    lastIncidentResolvedAt?: Date;
  } = {};

  // How each side closed, kept for the feed items posted after the stamp.
  let alertClosure: SloRecordOutputClosure | null = null;
  let incidentClosure: SloRecordOutputClosure | null = null;

  let firstError: unknown = null;

  if (isAlertOpen) {
    try {
      alertClosure = await closeSloRecordOutput({
        output: "alert",
        context: context,
        source: source,
        rootCause: rootCause,
        honourAutoResolve: data.honourAutoResolve,
      });

      if (alertClosure) {
        resolvedColumns.lastAlertResolvedAt = context.now;
      }
    } catch (err) {
      firstError = err;
    }
  }

  if (isIncidentOpen) {
    try {
      incidentClosure = await closeSloRecordOutput({
        output: "incident",
        context: context,
        source: source,
        rootCause: rootCause,
        honourAutoResolve: data.honourAutoResolve,
      });

      if (incidentClosure) {
        resolvedColumns.lastIncidentResolvedAt = context.now;
      }
    } catch (err) {
      if (firstError === null) {
        firstError = err;
      }
    }
  }

  if (Object.keys(resolvedColumns).length > 0) {
    await source.saveLifecycleColumns(resolvedColumns);

    /*
     * Posted only once the stamp has committed. A stamp that fails leaves the
     * side to be closed again next tick, and posting first would put a second
     * "resolved" item on the feed for the one record.
     */
    if (alertClosure) {
      await postSloRecordResolvedFeedItem({
        output: "alert",
        closure: alertClosure,
        context: context,
        source: source,
        rootCause: rootCause,
      });
    }

    if (incidentClosure) {
      await postSloRecordResolvedFeedItem({
        output: "incident",
        closure: incidentClosure,
        context: context,
        source: source,
        rootCause: rootCause,
      });
    }
  }

  if (firstError !== null) {
    throw firstError;
  }
}

type SloRecordOutputKind = "alert" | "incident";

/*
 * "auto-resolved": the worker resolved the record (or found nothing left open
 * with auto-resolve on - the resolvers treat that as success, as they always
 * have). "resolved-by-hand": auto-resolve is off and a human closed it.
 */
type SloRecordOutputClosure = "auto-resolved" | "resolved-by-hand";

/*
 * One side of resolveBurnRateRuleOutputs. Returns how the record closed, or
 * null when it must stay open (auto-resolve is off and nobody has resolved it
 * yet). A failed resolve or lookup throws, and the caller leaves that side
 * unstamped so the next tick retries it.
 */
async function closeSloRecordOutput(data: {
  output: SloRecordOutputKind;
  context: SloEvaluationContext;
  source: SloRecordSource;
  rootCause: string;
  honourAutoResolve: boolean;
}): Promise<SloRecordOutputClosure | null> {
  const { context, source } = data;
  const isAlert: boolean = data.output === "alert";

  // `!== false`: both columns default to true, and so has every rule to date.
  const isAutoResolveOn: boolean = isAlert
    ? source.row.autoResolveAlert !== false
    : source.row.autoResolveIncident !== false;

  if (data.honourAutoResolve && !isAutoResolveOn) {
    const fingerprint: string = source.getFingerprint();

    const isStillOpen: boolean = isAlert
      ? Boolean(await findOpenSloRecordAlert({ context, fingerprint }))
      : Boolean(await findOpenSloRecordIncident({ context, fingerprint }));

    return isStillOpen ? null : "resolved-by-hand";
  }

  if (isAlert) {
    await source.resolveOpenAlerts(data.rootCause);
  } else {
    await source.resolveOpenIncidents(data.rootCause);
  }

  return "auto-resolved";
}

/*
 * The rule fired.
 *
 * Scheduled maintenance silences the WHOLE rule — planned work should not page
 * anyone, through either output. Everything after that is per-output: each has
 * its own open/closed lifecycle columns, its own re-fire suppression measured
 * from its own resolve, its own dedupe and its own severity table, so one can
 * fail, or be switched off, without touching the other.
 *
 * The entry gate for each output is "this output is not already open", not
 * "nothing exists with this fingerprint". An Incident is a human-owned object:
 * a responder resolves it in the UI while the burn is still going, and a
 * declaration gated only on the dedupe query would re-declare it on the next
 * one-minute tick — burning an incident number, re-running on-call escalation
 * and emailing subscribers, every minute, forever. Gating on the rule's own
 * lifecycle means the responder wins until the burn recovers and the rule
 * genuinely re-fires.
 */
async function fireSloRecordSource(data: {
  context: SloEvaluationContext;
  source: SloRecordSource;
}): Promise<void> {
  const { context, source } = data;
  const sourceId: ObjectID = source.id;

  const logAttributes: LogAttributes = {
    projectId: context.projectId.toString(),
    sloId: context.sloId.toString(),
  };

  /*
   * `!== false` for a rule's alert and `=== true` for its incident, the
   * asymmetry DetectionRuleEvaluator documents: the alert column defaults to
   * true and a rule read without it must keep paging, while the incident
   * column defaults to false and must never read as "probably on". A tier's
   * two both default to false and are both read `=== true`. The source says.
   */
  const shouldCreateAlert: boolean = source.shouldCreateAlert;
  const shouldCreateIncident: boolean = source.shouldCreateIncident;

  /*
   * Nothing to create - every output it raises is already open, or it
   * raises nothing - asks nothing more. That is most ticks of a sustained
   * burn, and every tick an SLO spends in a tier.
   */
  if (
    !(shouldCreateAlert && !isBurnRateRuleAlertFiring(source.row)) &&
    !(shouldCreateIncident && !isBurnRateRuleIncidentFiring(source.row))
  ) {
    return;
  }

  // scheduled-maintenance suppression — creation only, and for both outputs.
  if (await context.isAnyMonitorUnderOngoingMaintenance()) {
    logger.debug(
      `Slo:EvaluateSlos - Skipping ${source.words.noun} ${sourceId.toString()}: a monitor of this SLO is under an active scheduled maintenance window.`,
      logAttributes,
    );
    return;
  }

  const refireSuppressionMinutes: number = source.refireSuppressionMinutes;

  const fingerprint: string = source.getFingerprint();

  /*
   * What both outputs need beyond the fingerprint, built on first use and
   * shared by the pair. Most ticks of a sustained burn find both outputs
   * already open and never get this far, and an adopted record needs neither -
   * so the SLO link lookup behind the templates and the SLO owner read only
   * happen for a record that is really about to be created, at most once.
   */
  let declarationPromise: Promise<SloRecordDeclaration> | null = null;
  let sloOwnerUsersPromise: Promise<Array<User>> | null = null;

  const fire: SloRecordFire = {
    fingerprint: fingerprint,
    getDeclaration: (): Promise<SloRecordDeclaration> => {
      if (!declarationPromise) {
        declarationPromise = source.buildDeclaration({
          fingerprint: fingerprint,
          logAttributes: logAttributes,
        });
      }

      return declarationPromise;
    },
    getSloOwnerUsers: (): Promise<Array<User>> => {
      if (!sloOwnerUsersPromise) {
        sloOwnerUsersPromise = loadSloOwnerUsers({
          context: context,
          logAttributes: logAttributes,
        });
      }

      return sloOwnerUsersPromise;
    },
  };

  const firedColumns: {
    lastAlertCreatedAt?: Date;
    lastIncidentCreatedAt?: Date;
  } = {};

  let firstError: unknown = null;

  if (shouldCreateAlert && !isBurnRateRuleAlertFiring(source.row)) {
    if (
      isWithinRefireSuppression({
        now: context.now,
        lastResolvedAt: source.row.lastAlertResolvedAt,
        refireSuppressionMinutes: refireSuppressionMinutes,
      })
    ) {
      logger.debug(
        `Slo:EvaluateSlos - Skipping the alert of ${source.words.noun} ${sourceId.toString()}: within the ${refireSuppressionMinutes}-minute re-fire suppression window after the last alert resolve.`,
        logAttributes,
      );
    } else {
      try {
        const hasOpenAlert: boolean = await createSloRecordAlert({
          context: context,
          source: source,
          fire: fire,
          logAttributes: logAttributes,
        });

        if (hasOpenAlert) {
          firedColumns.lastAlertCreatedAt = context.now;
        }
      } catch (err) {
        firstError = err;
      }
    }
  }

  if (shouldCreateIncident && !isBurnRateRuleIncidentFiring(source.row)) {
    if (
      isWithinRefireSuppression({
        now: context.now,
        lastResolvedAt: source.row.lastIncidentResolvedAt,
        refireSuppressionMinutes: refireSuppressionMinutes,
      })
    ) {
      logger.debug(
        `Slo:EvaluateSlos - Skipping the incident of ${source.words.noun} ${sourceId.toString()}: within the ${refireSuppressionMinutes}-minute re-fire suppression window after the last incident resolve.`,
        logAttributes,
      );
    } else {
      try {
        const hasOpenIncident: boolean = await declareSloRecordIncident({
          context: context,
          source: source,
          fire: fire,
          logAttributes: logAttributes,
        });

        if (hasOpenIncident) {
          firedColumns.lastIncidentCreatedAt = context.now;
        }
      } catch (err) {
        if (firstError === null) {
          firstError = err;
        }
      }
    }
  }

  /*
   * Stamp whichever outputs actually opened, in one write. Stamping is what
   * makes the rule resolvable later, so a side that threw is deliberately left
   * unstamped and retried on the next tick — and a side that succeeded is
   * stamped even when the OTHER side threw, which is the whole reason the two
   * lifecycles are separate columns.
   */
  if (Object.keys(firedColumns).length > 0) {
    await source.saveLifecycleColumns(firedColumns);
  }

  if (firstError !== null) {
    throw firstError;
  }
}

/*
 * The quiet period after an output resolved, before the same output may be
 * declared again. Measured from that output's OWN resolve stamp: an incident
 * that resolved an hour ago must not be held back by an alert that resolved a
 * minute ago.
 */
function isWithinRefireSuppression(data: {
  now: Date;
  lastResolvedAt: Date | undefined;
  refireSuppressionMinutes: number;
}): boolean {
  if (!data.lastResolvedAt) {
    return false;
  }

  return (
    OneUptimeDate.getDifferenceInMinutes(data.now, data.lastResolvedAt) <
    data.refireSuppressionMinutes
  );
}

/*
 * What one burn rate record says. Each output renders its own copy from its own
 * templates; without templates both fall back to the same built-in wording,
 * which is deliberate - they carry the same fingerprint and describe the same
 * burn, so anyone correlating the two sees the same numbers.
 */
interface SloRecordOutputCopy {
  title: string;
  description: string;
  remediationNotes: string | undefined;
}

interface SloRecordDeclaration {
  fingerprint: string;
  rootCause: string;
  // Also read by the feed items, so they quote the numbers the record carries.
  variables: SloBurnRateTemplateVariables;
  alert: SloRecordOutputCopy;
  incident: SloRecordOutputCopy;
}

// Per-fire state shared by the two create paths; see fireSloRecordSource.
interface SloRecordFire {
  fingerprint: string;
  getDeclaration: () => Promise<SloRecordDeclaration>;
  getSloOwnerUsers: () => Promise<Array<User>>;
}

/*
 * Renders both outputs' copy from the rule's templates and the numbers that
 * made it fire. The root cause is not templated: it is the evaluation's own
 * statement of why the record exists, the way MonitorAlert treats it.
 */
async function buildBurnRateDeclaration(data: {
  context: SloEvaluationContext;
  rule: ServiceLevelObjectiveBurnRateRule;
  fingerprint: string;
  burnRateLong: number;
  burnRateShort: number;
  logAttributes: LogAttributes;
}): Promise<SloRecordDeclaration> {
  const { context, rule } = data;

  const sloLink: string = await getSloLinkForTemplates({
    context: context,
    sourceDescription: `burn rate rule ${rule.id?.toString()}`,
    logAttributes: data.logAttributes,
  });

  const variables: SloBurnRateTemplateVariables =
    buildSloBurnRateTemplateVariables({
      sloId: context.sloId.toString(),
      sloName: context.slo.name,
      sloLink: sloLink,
      sloStatus: context.sloStatus,
      ruleName: rule.name,
      /*
       * Number(): a decimal column can reach the worker as a string, and the
       * template formatter renders anything that is not a real number as
       * empty. The pre-template text coerced these the same way, through
       * roundToTwoDecimals' arithmetic.
       */
      burnRateThreshold: Number(rule.burnRateThreshold),
      longWindowBurnRate: data.burnRateLong,
      shortWindowBurnRate: data.burnRateShort,
      longWindowInMinutes: Number(rule.longWindowInMinutes),
      shortWindowInMinutes: Number(rule.shortWindowInMinutes),
      targetPercentage: Number(context.targetPercentage),
      currentSliPercentage: context.currentSliPercentage,
      errorBudgetRemainingPercentage: context.budget.budgetRemainingPercentage,
      errorBudgetRemainingSeconds: context.budget.budgetRemainingSeconds,
      requestBudget: context.requestBudget,
      windowType: context.slo.windowType,
      windowDays: context.slo.windowDays,
      timezone: context.slo.timezone,
      policyTier: toPolicyTierTemplateValues(context.policyTier),
    });

  // A request SLO's budget is in requests: its built-in text says so.
  const isRequestSli: boolean = context.requestBudget !== null;

  const defaultCopy: { title: string; description: string } = {
    title:
      renderSloBurnRateTemplate(
        DEFAULT_SLO_BURN_RATE_TITLE_TEMPLATE,
        variables,
      ) || "",
    description:
      renderSloBurnRateTemplate(
        isRequestSli
          ? DEFAULT_SLO_REQUEST_BURN_RATE_DESCRIPTION_TEMPLATE
          : DEFAULT_SLO_BURN_RATE_DESCRIPTION_TEMPLATE,
        variables,
      ) || "",
  };

  return {
    fingerprint: data.fingerprint,
    rootCause:
      mdText`Error budget burn rate breached the "${rule.name}" rule of SLO "${context.slo.name}".`.toString(),
    variables: variables,
    alert: renderSloRecordOutputCopy({
      titleTemplate: rule.alertTitleTemplate,
      descriptionTemplate: getSloBurnRateDescriptionTemplate({
        template: rule.alertDescriptionTemplate,
        isRequestSli: isRequestSli,
      }),
      remediationNotesTemplate: rule.alertRemediationNotes,
      variables: variables,
      defaultCopy: defaultCopy,
    }),
    incident: renderSloRecordOutputCopy({
      titleTemplate: rule.incidentTitleTemplate,
      descriptionTemplate: getSloBurnRateDescriptionTemplate({
        template: rule.incidentDescriptionTemplate,
        isRequestSli: isRequestSli,
      }),
      remediationNotesTemplate: rule.incidentRemediationNotes,
      variables: variables,
      defaultCopy: defaultCopy,
    }),
  };
}

/*
 * {{sloLink}} is the only variable that needs a lookup, and a failure costs
 * the link rather than the page: the variable renders empty and the record is
 * still created.
 */
async function getSloLinkForTemplates(data: {
  context: SloEvaluationContext;
  sourceDescription: string;
  logAttributes: LogAttributes;
}): Promise<string> {
  try {
    return (
      await ServiceLevelObjectiveService.getSloLinkInDashboard(
        data.context.projectId,
        data.context.sloId,
      )
    ).toString();
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Could not build the SLO link for the templates of ${data.sourceDescription}; {{sloLink}} renders empty: ${err}`,
      data.logAttributes,
    );
    return "";
  }
}

// A tier as {{policyTier}} and its siblings read it, or null for none.
function toPolicyTierTemplateValues(
  tier: ServiceLevelObjectiveErrorBudgetPolicyTier | null,
): SloPolicyTierTemplateValues | null {
  if (!tier) {
    return null;
  }

  return {
    name: tier.name,
    thresholdPercentage: tier.thresholdPercentage,
    whatWeDo: tier.whatWeDo,
  };
}

/*
 * What a policy tier's records say: its templates, or the built-in policy
 * tier text, rendered with the SLO, its budget and the tier. The root cause
 * is the evaluation's own statement of why the record exists.
 */
async function buildPolicyTierDeclaration(data: {
  context: SloEvaluationContext;
  tier: ServiceLevelObjectiveErrorBudgetPolicyTier;
  fingerprint: string;
  logAttributes: LogAttributes;
}): Promise<SloRecordDeclaration> {
  const { context, tier } = data;

  const sloLink: string = await getSloLinkForTemplates({
    context: context,
    sourceDescription: `error budget policy tier ${tier.id?.toString()}`,
    logAttributes: data.logAttributes,
  });

  const variables: SloBurnRateTemplateVariables =
    buildSloPolicyTierTemplateVariables({
      sloId: context.sloId.toString(),
      sloName: context.slo.name,
      sloLink: sloLink,
      sloStatus: context.sloStatus,
      targetPercentage: Number(context.targetPercentage),
      currentSliPercentage: context.currentSliPercentage,
      errorBudgetRemainingPercentage: context.budget.budgetRemainingPercentage,
      errorBudgetRemainingSeconds: context.budget.budgetRemainingSeconds,
      requestBudget: context.requestBudget,
      windowType: context.slo.windowType,
      windowDays: context.slo.windowDays,
      timezone: context.slo.timezone,
      // The tier raising the record is the tier the SLO is in.
      policyTier: toPolicyTierTemplateValues(tier),
    });

  const defaultCopy: { title: string; description: string } = {
    title:
      renderSloBurnRateTemplate(
        DEFAULT_SLO_POLICY_TIER_TITLE_TEMPLATE,
        variables,
      ) || "",
    description:
      renderSloBurnRateTemplate(
        DEFAULT_SLO_POLICY_TIER_DESCRIPTION_TEMPLATE,
        variables,
      ) || "",
  };

  return {
    fingerprint: data.fingerprint,
    rootCause:
      mdText`The error budget left of SLO "${context.slo.name || ""}" is at or below ${formatSloPolicyTierThreshold(tier.thresholdPercentage)}, the "${tier.name || ""}" tier of its error budget policy.`.toString(),
    variables: variables,
    alert: renderSloRecordOutputCopy({
      titleTemplate: tier.alertTitleTemplate,
      descriptionTemplate: tier.alertDescriptionTemplate,
      remediationNotesTemplate: tier.alertRemediationNotes,
      variables: variables,
      defaultCopy: defaultCopy,
    }),
    incident: renderSloRecordOutputCopy({
      titleTemplate: tier.incidentTitleTemplate,
      descriptionTemplate: tier.incidentDescriptionTemplate,
      remediationNotesTemplate: tier.incidentRemediationNotes,
      variables: variables,
      defaultCopy: defaultCopy,
    }),
  };
}

function renderSloRecordOutputCopy(data: {
  titleTemplate: string | undefined;
  descriptionTemplate: string | undefined;
  remediationNotesTemplate: string | undefined;
  variables: SloBurnRateTemplateVariables;
  defaultCopy: { title: string; description: string };
}): SloRecordOutputCopy {
  return {
    title: toRecordTitle(
      renderSloBurnRateTemplate(data.titleTemplate, data.variables),
      data.defaultCopy.title,
    ),
    description:
      renderSloBurnRateTemplate(data.descriptionTemplate, data.variables) ??
      data.defaultCopy.description,
    // No built-in remediation notes: a blank template simply sets none.
    remediationNotes:
      renderSloBurnRateTemplate(
        data.remediationNotesTemplate,
        data.variables,
      ) || undefined,
  };
}

/*
 * Alert.title and Incident.title are required varchar(ColumnLength.LongText)
 * columns. A template the rule service accepted can still render past that once
 * {{sloName}} or {{sloLink}} expands, or render to nothing ("{{sloLink}}" with
 * no link) - and either fails the INSERT on every one-minute tick, a page that
 * never arrives. So line breaks are folded (a title is one line), an empty
 * result falls back to the built-in title, and an over-long one is cut with an
 * ellipsis - by code point, so an emoji is never split in half.
 */
function toRecordTitle(
  renderedTitle: string | null,
  defaultTitle: string,
): string {
  const title: string =
    renderedTitle === null
      ? defaultTitle
      : collapseLineBreakRuns(renderedTitle);

  const usableTitle: string = title.trim() === "" ? defaultTitle : title;

  const characters: Array<string> = Array.from(usableTitle);

  if (characters.length <= ColumnLength.LongText) {
    return usableTitle;
  }

  return `${characters.slice(0, ColumnLength.LongText - 1).join("")}…`;
}

/*
 * The SLO's owners, for rules with addSloOwnersAsOwners. findOwners resolves
 * owner teams into their members - exactly the people the SLO's own
 * status-change notification reaches - so they are added as owner users. A
 * failed read is logged and treated as "no SLO owners": the rule's own owners
 * must still be added, and the record already exists.
 */
async function loadSloOwnerUsers(data: {
  context: SloEvaluationContext;
  logAttributes: LogAttributes;
}): Promise<Array<User>> {
  try {
    return await ServiceLevelObjectiveService.findOwners(data.context.sloId);
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Could not load the owners of SLO ${data.context.sloId.toString()} to add to its burn rate alerts and incidents: ${err}`,
      data.logAttributes,
    );
    return [];
  }
}

/*
 * Returns TRUE when this rule now has an open Alert that the rule's own
 * columns do not yet record — i.e. when it is the caller's turn to stamp.
 *
 * That includes finding an alert that was ALREADY open. The caller only gets
 * here when the rule is not stamped as alert-firing, so an already-open alert
 * with this fingerprint means a previous tick created the alert and then failed
 * to stamp it. Left alone, that alert could never be resolved: the resolution
 * branch keys on the stamp. Stamping it now repairs the lifecycle, at the cost
 * of reporting a "last fired" that is later than the truth.
 */
async function createSloRecordAlert(data: {
  context: SloEvaluationContext;
  source: SloRecordSource;
  fire: SloRecordFire;
  logAttributes: LogAttributes;
}): Promise<boolean> {
  const { context, source, fire, logAttributes } = data;
  const rule: SloRecordSourceRow = source.row;
  const sourceLabel: string = getSloRecordSourceLabel(source);

  const openAlert: Alert | null = await findOpenSloRecordAlert({
    context: context,
    fingerprint: fire.fingerprint,
  });

  if (openAlert) {
    logger.debug(
      `Slo:EvaluateSlos - ${sourceLabel} already has an open alert that it had not recorded; adopting it instead of creating a duplicate.`,
      logAttributes,
    );
    return true;
  }

  if (DisableAutomaticAlertCreation) {
    logger.debug(
      `Slo:EvaluateSlos - Skipping the alert of ${source.words.noun} ${source.id.toString()}: automatic alert creation is disabled by environment configuration.`,
      logAttributes,
    );
    return false;
  }

  /*
   * Severity: the rule's configured severity, falling back to the project's
   * lowest-order (most severe) severity — the MonitorAlert fallback. A project
   * with no alert severity skips the ALERT only; the incident half of the same
   * rule is unaffected.
   */
  let alertSeverityId: ObjectID | undefined = rule.alertSeverityId;

  if (!alertSeverityId) {
    const severity: AlertSeverity | null = await AlertSeverityService.findOneBy(
      {
        query: {
          projectId: context.projectId,
          // A default OneUptime picks itself: never an archived severity.
          isArchived: false,
        },
        sort: {
          order: SortOrder.Ascending,
        },
        select: {
          _id: true,
        },
        props: {
          isRoot: true,
        },
      },
    );

    alertSeverityId = severity?.id || undefined;
  }

  if (!alertSeverityId) {
    logger.error(
      `Slo:EvaluateSlos - Cannot create the alert of ${source.words.noun} ${source.id.toString()}: project has no alert severity.`,
      logAttributes,
    );
    return false;
  }

  const declaration: SloRecordDeclaration = await fire.getDeclaration();

  const alert: Alert = new Alert();
  alert.projectId = context.projectId;
  alert.title = declaration.alert.title;
  alert.description = declaration.alert.description;
  alert.rootCause = declaration.rootCause;
  alert.alertSeverityId = alertSeverityId;
  alert.seriesFingerprint = declaration.fingerprint;
  alert.isCreatedAutomatically = true;

  if (declaration.alert.remediationNotes) {
    alert.remediationNotes = declaration.alert.remediationNotes;
  }

  /*
   * `=== true`: the column defaults to false, and a rule read without it must
   * never hide an alert from the project it is paging.
   */
  if (rule.isAlertPrivate === true) {
    alert.isPrivate = true;
  }

  /*
   * On-call policy id-stubs, the MonitorAlert pattern. AlertService refuses
   * an on-call policy or label from another project, and the rule only checks
   * the ids an edit adds, so one saved before that check can still hold such
   * an id — and a refused create would stop this rule raising alerts at all.
   * Drop those and log them instead, as the incident half below does.
   */
  alert.onCallDutyPolicies = toIdStubs(
    await getRecordsUsableInProject({
      output: "alert",
      projectId: context.projectId,
      sourceLabel: sourceLabel,
      records: rule.onCallDutyPolicies,
      modelName: "on-call policy",
      service: OnCallDutyPolicyService,
      logAttributes: logAttributes,
    }),
    OnCallDutyPolicy,
  );

  /*
   * Set only when the rule has labels, so a rule without any hands the create
   * path exactly what it always did.
   */
  const labels: Array<Label> = toIdStubs(
    await getRecordsUsableInProject({
      output: "alert",
      projectId: context.projectId,
      sourceLabel: sourceLabel,
      records: rule.alertLabels,
      modelName: "label",
      service: LabelService,
      logAttributes: logAttributes,
    }),
    Label,
  );

  if (labels.length > 0) {
    alert.labels = labels;
  }

  /*
   * The SLO as the alert's affected resource, so the alert names it and the
   * SLO's Alerts tab finds it by relation. An id-stub like every relation
   * here. Never the SLO's monitors - see declareBurnRateIncident.
   */
  alert.serviceLevelObjectives = [
    toIdStub(context.sloId, ServiceLevelObjective),
  ];

  /*
   * Its owners are added right after the create, and its owners' "Alert
   * Created" notification waits for them (CreatedNotificationHold): until
   * they are in, or adding them failed.
   */
  const createBy: CreateBy<Alert> = {
    data: alert,
    props: {
      isRoot: true,
    },
  };

  CreatedNotificationHold.willAddOwners(createBy, OwnersAddedBy.Caller);

  let createdAlert: Alert | undefined;

  try {
    createdAlert = await AlertService.create(createBy);

    /*
     * The alert exists from here on, so nothing below may throw: returning
     * true is what gets it stamped, and an unstamped alert is one the
     * resolution branch never closes (the next tick would adopt it, but
     * only after a failure had already been logged against a page that did
     * go out). Both helpers catch and log their own failures.
     */
    await addSloRecordOwners({
      output: "alert",
      context: context,
      source: source,
      recordId: createdAlert?.id || undefined,
      ownerUsers: rule.alertOwnerUsers,
      ownerTeams: rule.alertOwnerTeams,
      addSloOwners: rule.addSloOwnersAsOwners === true,
      fire: fire,
      logAttributes: logAttributes,
    });
  } finally {
    await CreatedNotificationHold.ownersAreIn(createBy, OwnersAddedBy.Caller);
  }

  await postSloRecordRaisedFeedItem({
    output: "alert",
    context: context,
    source: source,
    recordId: createdAlert?.id || undefined,
    recordNumber: formatRecordNumber(
      createdAlert?.alertNumberWithPrefix,
      createdAlert?.alertNumber,
    ),
    // The rule's flag, or a create hook that already made it private.
    isPrivate: alert.isPrivate === true || createdAlert?.isPrivate === true,
    declaration: declaration,
    copy: declaration.alert,
    logAttributes: logAttributes,
  });

  return true;
}

/*
 * The Incident twin. Deliberately NOT folded into createBurnRateAlert: the
 * dedupe query, the severity table, the on-call list and the failure mode all
 * differ.
 *
 * Three things this incident deliberately does NOT do:
 *
 *  - it does not attach the SLO's monitors. Resolving an incident that has
 *    monitors runs IncidentService.markMonitorsActiveForMonitoring, which
 *    flips each monitor to its operational status and writes a
 *    MonitorStatusTimeline row — the very rows this worker computes the SLI
 *    from. A burn-rate incident that attached monitors would therefore repair
 *    its own SLO's uptime number on resolve, close a real ongoing downtime
 *    interval, and notify the monitors' owners of a recovery that never
 *    happened. The SLO is attached as the affected resource instead
 *    (serviceLevelObjectives, which no resolve hook reads), and the
 *    fingerprint still drives dedupe and resolution.
 *
 *  - it does not set changeMonitorStatusToId. A burn rate is a statement about
 *    the error budget, not about whether a monitor is up right now.
 *
 *  - it is not visible on status pages and does not notify subscribers. Both
 *    columns default to TRUE on the model, so they have to be written
 *    explicitly: an internal error-budget rule crossing 14.4x is an
 *    engineering signal, and publishing it (and SMS-ing every subscriber)
 *    because an SLO is spending budget fast would be a surprise nobody asked
 *    for.
 *
 * Returns TRUE when this rule now has an open Incident its columns do not yet
 * record — created here, or already open and being adopted (see
 * createBurnRateAlert for why adoption matters).
 */
async function declareSloRecordIncident(data: {
  context: SloEvaluationContext;
  source: SloRecordSource;
  fire: SloRecordFire;
  logAttributes: LogAttributes;
}): Promise<boolean> {
  const { context, source, fire, logAttributes } = data;
  const rule: SloRecordSourceRow = source.row;
  const sourceLabel: string = getSloRecordSourceLabel(source);

  const openIncident: Incident | null = await findOpenSloRecordIncident({
    context: context,
    fingerprint: fire.fingerprint,
  });

  if (openIncident) {
    logger.debug(
      `Slo:EvaluateSlos - ${sourceLabel} already has an open incident that it had not recorded; adopting it instead of declaring a duplicate.`,
      logAttributes,
    );
    return true;
  }

  if (DisableAutomaticIncidentCreation) {
    logger.debug(
      `Slo:EvaluateSlos - Skipping the incident of ${source.words.noun} ${source.id.toString()}: automatic incident creation is disabled by environment configuration.`,
      logAttributes,
    );
    return false;
  }

  /*
   * Severity: the rule's configured incident severity, falling back to the
   * project's lowest-order (most severe) one — the same precedence the alert
   * path uses, against the IncidentSeverity table.
   */
  let incidentSeverityId: ObjectID | undefined = rule.incidentSeverityId;

  if (!incidentSeverityId) {
    const severity: IncidentSeverity | null =
      await IncidentSeverityService.findOneBy({
        query: {
          projectId: context.projectId,
          // A default OneUptime picks itself: never an archived severity.
          isArchived: false,
        },
        sort: {
          order: SortOrder.Ascending,
        },
        select: {
          _id: true,
        },
        props: {
          isRoot: true,
        },
      });

    incidentSeverityId = severity?.id || undefined;
  }

  if (!incidentSeverityId) {
    logger.error(
      `Slo:EvaluateSlos - Cannot declare the incident of ${source.words.noun} ${source.id.toString()}: project has no incident severity.`,
      logAttributes,
    );
    return false;
  }

  const declaration: SloRecordDeclaration = await fire.getDeclaration();

  const incident: Incident = new Incident();
  incident.projectId = context.projectId;
  incident.title = declaration.incident.title;
  incident.description = declaration.incident.description;
  incident.rootCause = declaration.rootCause;
  incident.incidentSeverityId = incidentSeverityId;
  incident.seriesFingerprint = declaration.fingerprint;
  incident.isCreatedAutomatically = true;
  incident.isVisibleOnStatusPage = false;
  incident.shouldStatusPageSubscribersBeNotifiedOnIncidentCreated = false;

  if (declaration.incident.remediationNotes) {
    incident.remediationNotes = declaration.incident.remediationNotes;
  }

  // `=== true`, for the same reason as the alert's private flag.
  if (rule.isIncidentPrivate === true) {
    incident.isPrivate = true;
  }

  /*
   * IncidentService refuses an on-call policy or label from another project.
   * The rule only checks the ids an edit adds, so one saved before that check
   * can still hold such an id — and a refused create would stop this rule
   * declaring incidents at all. Drop those and log them instead.
   */
  incident.onCallDutyPolicies = toIdStubs(
    await getRecordsUsableInProject({
      output: "incident",
      projectId: context.projectId,
      sourceLabel: sourceLabel,
      records: rule.incidentOnCallDutyPolicies,
      modelName: "on-call policy",
      service: OnCallDutyPolicyService,
      logAttributes: logAttributes,
    }),
    OnCallDutyPolicy,
  );

  const labels: Array<Label> = toIdStubs(
    await getRecordsUsableInProject({
      output: "incident",
      projectId: context.projectId,
      sourceLabel: sourceLabel,
      records: rule.incidentLabels,
      modelName: "label",
      service: LabelService,
      logAttributes: logAttributes,
    }),
    Label,
  );

  if (labels.length > 0) {
    incident.labels = labels;
  }

  /*
   * The SLO as the affected resource - the link the monitors must never be.
   * Nothing in IncidentService's resolve path iterates serviceLevelObjectives,
   * so resolving this incident writes no monitor status and leaves the SLI
   * history alone.
   */
  incident.serviceLevelObjectives = [
    toIdStub(context.sloId, ServiceLevelObjective),
  ];

  // Its owners' "Incident Created" notification waits for them, as the alert's.
  const createBy: CreateBy<Incident> = {
    data: incident,
    props: {
      isRoot: true,
    },
  };

  CreatedNotificationHold.willAddOwners(createBy, OwnersAddedBy.Caller);

  let createdIncident: Incident | undefined;

  try {
    createdIncident = await IncidentService.create(createBy);

    // The incident exists: nothing below may cost it its stamp (see the alert).
    await addSloRecordOwners({
      output: "incident",
      context: context,
      source: source,
      recordId: createdIncident?.id || undefined,
      ownerUsers: rule.incidentOwnerUsers,
      ownerTeams: rule.incidentOwnerTeams,
      addSloOwners: rule.addSloOwnersAsOwners === true,
      fire: fire,
      logAttributes: logAttributes,
    });
  } finally {
    await CreatedNotificationHold.ownersAreIn(createBy, OwnersAddedBy.Caller);
  }

  await postSloRecordRaisedFeedItem({
    output: "incident",
    context: context,
    source: source,
    recordId: createdIncident?.id || undefined,
    recordNumber: formatRecordNumber(
      createdIncident?.incidentNumberWithPrefix,
      createdIncident?.incidentNumber,
    ),
    isPrivate:
      incident.isPrivate === true || createdIncident?.isPrivate === true,
    declaration: declaration,
    copy: declaration.incident,
    logAttributes: logAttributes,
  });

  return true;
}

/*
 * Both create paths hand their service id-stubs rather than the loaded
 * entities: the relation is written by id, and passing a partially selected
 * entity through would let a stale column overwrite the real row.
 */
function toIdStub<TModel extends DatabaseBaseModel>(
  id: ObjectID,
  modelType: { new (): TModel },
): TModel {
  const stub: TModel = new modelType();
  stub._id = id.toString();
  return stub;
}

/*
 * The rule's records that its project can still use, logging the rest. See
 * ProjectScopedReferenceValidator.filterUsableInProject.
 */
async function getRecordsUsableInProject<
  TModel extends DatabaseBaseModel,
>(data: {
  output: SloRecordOutputKind;
  projectId: ObjectID;
  // "Burn rate rule <id>", for the log.
  sourceLabel: string;
  records: Array<TModel> | undefined;
  modelName: string;
  service: DatabaseService<DatabaseBaseModel>;
  logAttributes: LogAttributes;
}): Promise<Array<TModel>> {
  const records: Array<TModel> = (data.records || []).filter(
    (record: TModel): boolean => {
      return Boolean(record.id);
    },
  );

  if (records.length === 0) {
    return records;
  }

  const result: {
    usableIds: Array<ObjectID | string>;
    droppedIds: Array<ObjectID | string>;
  } = await ProjectScopedReferenceValidator.filterUsableInProject({
    projectId: data.projectId,
    ids: records.map((record: TModel): ObjectID => {
      return record.id!;
    }),
    service: data.service,
  });

  if (result.droppedIds.length > 0) {
    logger.error(
      `Slo:EvaluateSlos - ${data.sourceLabel} references ${data.modelName} ${result.droppedIds
        .map((id: ObjectID | string): string => {
          return id.toString();
        })
        .join(
          ", ",
        )}, which does not exist in this project. Creating the ${data.output} without it.`,
      data.logAttributes,
    );
  }

  const usableIds: Set<string> = new Set<string>(
    result.usableIds.map((id: ObjectID | string): string => {
      return id.toString().toLowerCase();
    }),
  );

  return records.filter((record: TModel): boolean => {
    return usableIds.has(record.id!.toString().toLowerCase());
  });
}

function toIdStubs<TModel extends DatabaseBaseModel>(
  records: Array<TModel> | undefined,
  modelType: { new (): TModel },
): Array<TModel> {
  return (records || [])
    .filter((record: TModel): boolean => {
      return Boolean(record.id);
    })
    .map((record: TModel): TModel => {
      return toIdStub(record.id!, modelType);
    });
}

/*
 * Ids from loaded relation lists, deduplicated case-insensitively (ObjectID
 * keeps whatever case it was handed; Postgres renders a uuid lower-cased). A
 * user who is both a rule owner and an SLO owner must be added - and notified
 * - once.
 */
function uniqueIdsOf(
  records: Array<DatabaseBaseModel> | undefined,
): Array<ObjectID> {
  const seen: Set<string> = new Set<string>();
  const ids: Array<ObjectID> = [];

  for (const record of records || []) {
    if (!record.id) {
      continue;
    }

    const key: string = record.id.toString().toLowerCase();

    if (seen.has(key)) {
      continue;
    }

    seen.add(key);
    ids.push(record.id);
  }

  return ids;
}

/*
 * The one open record a rule may have per table, found by its fingerprint.
 * Shared by the adoption check on the create paths and by the auto-resolve-off
 * check on the resolve path, so the two can never disagree about "open".
 */
async function findOpenSloRecordAlert(data: {
  context: SloEvaluationContext;
  fingerprint: string;
}): Promise<Alert | null> {
  return await AlertService.findOneBy({
    query: {
      projectId: data.context.projectId,
      seriesFingerprint: data.fingerprint,
      // Open: above the project's resolved state (Common/Utils/ResolvedState).
      currentAlertStateId: QueryHelper.any(
        await AlertStateService.getUnresolvedAlertStateIds(
          data.context.projectId,
        ),
      ),
    },
    select: {
      _id: true,
    },
    props: {
      isRoot: true,
    },
  });
}

async function findOpenSloRecordIncident(data: {
  context: SloEvaluationContext;
  fingerprint: string;
}): Promise<Incident | null> {
  return await IncidentService.findOneBy({
    query: {
      projectId: data.context.projectId,
      seriesFingerprint: data.fingerprint,
      // Open: above the project's resolved state (Common/Utils/ResolvedState).
      currentIncidentStateId: QueryHelper.any(
        await IncidentStateService.getUnresolvedIncidentStateIds(
          data.context.projectId,
        ),
      ),
    },
    select: {
      _id: true,
    },
    props: {
      isRoot: true,
    },
  });
}

/*
 * Adds the rule's owner teams and users - and the SLO's owners, when the rule
 * asks for them - to a record that was just created.
 *
 * Owners are added after the create, the MonitorAlert / MonitorIncident way,
 * and with notifyOwners on, the same as monitor criteria: an owner nobody tells
 * about the page they own is not much of an owner.
 *
 * Never throws. The record already exists, and a failure here (a user removed
 * mid-tick, a transient write error) must not leave it unstamped - the
 * resolution branch would never close it.
 */
async function addSloRecordOwners(data: {
  output: SloRecordOutputKind;
  context: SloEvaluationContext;
  source: SloRecordSource;
  recordId: ObjectID | undefined;
  ownerUsers: Array<User> | undefined;
  ownerTeams: Array<Team> | undefined;
  addSloOwners: boolean;
  fire: SloRecordFire;
  logAttributes: LogAttributes;
}): Promise<void> {
  try {
    const sloOwnerUsers: Array<User> = data.addSloOwners
      ? await data.fire.getSloOwnerUsers()
      : [];

    const requestedUserIds: Array<ObjectID> = uniqueIdsOf([
      ...(data.ownerUsers || []),
      ...sloOwnerUsers,
    ]);
    const requestedTeamIds: Array<ObjectID> = uniqueIdsOf(data.ownerTeams);

    if (requestedUserIds.length === 0 && requestedTeamIds.length === 0) {
      return;
    }

    if (!data.recordId) {
      logger.error(
        `Slo:EvaluateSlos - Cannot add owners to the ${data.output} ${data.source.words.noun} ${data.source.id.toString()} just created: the create returned no id.`,
        data.logAttributes,
      );
      return;
    }

    const owners: OwnersToAssign = await getSloRecordOwnersToAssign({
      output: data.output,
      recordId: data.recordId,
      userIds: requestedUserIds,
      teamIds: requestedTeamIds,
      logAttributes: data.logAttributes,
    });

    if (owners.userIds.length === 0 && owners.teamIds.length === 0) {
      return;
    }

    if (data.output === "alert") {
      await AlertService.addOwners(
        data.context.projectId,
        data.recordId,
        owners.userIds,
        owners.teamIds,
        true,
        {
          isRoot: true,
        },
      );
    } else {
      await IncidentService.addOwners(
        data.context.projectId,
        data.recordId,
        owners.userIds,
        owners.teamIds,
        true,
        {
          isRoot: true,
        },
      );
    }
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Error adding owners to the ${data.output} created by ${data.source.words.noun} ${data.source.id.toString()}: ${err}`,
      data.logAttributes,
    );
  }
}

/*
 * The owners actually worth adding. The owner-added jobs notify every member
 * of a team row and every user row independently, so two overlaps would each
 * notify one person twice:
 *
 *   - an owner already on the record. The project's own alert and incident
 *     owner rules run from the create hook and can get there first; the rule
 *     engines skip owners already present through this same helper. Owner
 *     rows are unique per owner, so addOwners would skip them too - they are
 *     dropped here so that what this returns is what actually gets added.
 *   - a user who is a member of a team being added. With "add SLO owners" on,
 *     the SLO's owner teams arrive expanded into users (see
 *     ServiceLevelObjectiveService.findOwners), so a team that owns both the
 *     SLO and the rule's output reached each of its members twice. The team
 *     row already covers them: TeamMemberService.getUsersInTeams is the same
 *     membership the owner-added job notifies from.
 *
 * A failed read must not cost the record its owners, so it falls back to the
 * requested set: a duplicate notification beats an owner nobody told.
 */
async function getSloRecordOwnersToAssign(data: {
  output: SloRecordOutputKind;
  recordId: ObjectID;
  userIds: Array<ObjectID>;
  teamIds: Array<ObjectID>;
  logAttributes: LogAttributes;
}): Promise<OwnersToAssign> {
  try {
    const notYetAssigned: OwnersToAssign =
      data.output === "alert"
        ? await OwnerRuleAssignment.getOwnersNotYetAssigned({
            ownerUserService: AlertOwnerUserService,
            ownerTeamService: AlertOwnerTeamService,
            resourceIdColumn: "alertId",
            resourceId: data.recordId,
            userIds: data.userIds,
            teamIds: data.teamIds,
          })
        : await OwnerRuleAssignment.getOwnersNotYetAssigned({
            ownerUserService: IncidentOwnerUserService,
            ownerTeamService: IncidentOwnerTeamService,
            resourceIdColumn: "incidentId",
            resourceId: data.recordId,
            userIds: data.userIds,
            teamIds: data.teamIds,
          });

    if (notYetAssigned.userIds.length === 0 || data.teamIds.length === 0) {
      return notYetAssigned;
    }

    /*
     * Every requested team counts, including one already on the record: its
     * row covers its members just the same.
     */
    const teamMembers: Array<User> = await TeamMemberService.getUsersInTeams(
      data.teamIds,
    );

    const coveredUserIds: Set<string> = new Set<string>(
      teamMembers.map((member: User): string => {
        return member.id?.toString().toLowerCase() || "";
      }),
    );

    return {
      userIds: notYetAssigned.userIds.filter((userId: ObjectID): boolean => {
        return !coveredUserIds.has(userId.toString().toLowerCase());
      }),
      teamIds: notYetAssigned.teamIds,
    };
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Could not de-duplicate the owners of the ${data.output} ${data.recordId.toString()}; adding them as requested: ${err}`,
      data.logAttributes,
    );

    return {
      userIds: data.userIds,
      teamIds: data.teamIds,
    };
  }
}

// "ALT-12" when the project numbers with a prefix, "#12" otherwise.
function formatRecordNumber(
  numberWithPrefix: string | undefined,
  recordNumber: number | undefined,
): string | undefined {
  if (numberWithPrefix) {
    return numberWithPrefix;
  }

  if (typeof recordNumber === "number") {
    return `#${recordNumber}`;
  }

  return undefined;
}

/*
 * "Burn rate rule X raised Alert #12" on the SLO's own feed.
 *
 * Posted from the create paths only after a REAL create - never on adoption,
 * which finds a record an earlier tick already created (and posted). The feed
 * service never throws, but building the item can (the record link reads the
 * dashboard URL), and a feed item must never cost a record its stamp, so the
 * whole post is caught here. Every user-controlled name is escaped: feeds
 * render without safe mode. `postedAt` is the evaluation clock, so the item
 * sits at the moment the rule fired.
 *
 * A PRIVATE record is redacted: no title, no number, no link. Only its owners
 * and project admins may see a private alert or incident, but the SLO feed is
 * readable by every project member and viewer, and no alert or incident
 * privacy filter applies to feed rows. So the item says only that the rule
 * raised a private record, plus the burn numbers - SLO data those readers can
 * already see on the SLO itself.
 */
async function postSloRecordRaisedFeedItem(data: {
  output: SloRecordOutputKind;
  context: SloEvaluationContext;
  source: SloRecordSource;
  recordId: ObjectID | undefined;
  recordNumber: string | undefined;
  isPrivate: boolean;
  declaration: SloRecordDeclaration;
  copy: SloRecordOutputCopy;
  logAttributes: LogAttributes;
}): Promise<void> {
  const { context, source } = data;
  const isAlert: boolean = data.output === "alert";

  try {
    if (data.isPrivate) {
      const variables: SloBurnRateTemplateVariables =
        data.declaration.variables;

      await ServiceLevelObjectiveFeedService.createServiceLevelObjectiveFeedItem(
        {
          serviceLevelObjectiveId: context.sloId,
          projectId: context.projectId,
          serviceLevelObjectiveFeedEventType: isAlert
            ? source.feedEventTypes.alertRaised
            : source.feedEventTypes.incidentDeclared,
          feedInfoInMarkdown:
            mdText`${source.words.feedNoun} **${source.name}** ${isAlert ? "raised a private alert" : "declared a private incident"}.`.toString(),
          moreInformationInMarkdown: FeedMarkdown.bulletList([
            mdText`**Visibility:** Private - only its owners and Project Admins can see this ${isAlert ? "alert" : "incident"}.`,
            ...source.getFeedMeasurementLines(variables),
          ]).toString(),
          displayColor: Red500,
          postedAt: context.now,
        },
      );
      return;
    }

    const recordLabel: string = data.recordNumber
      ? `${isAlert ? "Alert" : "Incident"} ${data.recordNumber}`
      : isAlert
        ? "an alert"
        : "an incident";

    let recordReference: MarkdownText = mdText`${recordLabel}`;

    if (data.recordId) {
      const recordLink: string = isAlert
        ? (
            await AlertService.getAlertLinkInDashboard(
              context.projectId,
              data.recordId,
            )
          ).toString()
        : (
            await IncidentService.getIncidentLinkInDashboard(
              context.projectId,
              data.recordId,
            )
          ).toString();

      recordReference = mdText`[${recordLabel}](${recordLink})`;
    }

    const variables: SloBurnRateTemplateVariables = data.declaration.variables;

    const moreInformation: Array<MarkdownText> = [
      mdText`**Title:** ${data.copy.title}`,
      ...source.getFeedMeasurementLines(variables),
    ];

    await ServiceLevelObjectiveFeedService.createServiceLevelObjectiveFeedItem({
      serviceLevelObjectiveId: context.sloId,
      projectId: context.projectId,
      serviceLevelObjectiveFeedEventType: isAlert
        ? source.feedEventTypes.alertRaised
        : source.feedEventTypes.incidentDeclared,
      feedInfoInMarkdown:
        mdText`${source.words.feedNoun} **${source.name}** ${isAlert ? "raised" : "declared"} ${recordReference}.`.toString(),
      moreInformationInMarkdown:
        FeedMarkdown.bulletList(moreInformation).toString(),
      displayColor: Red500,
      postedAt: context.now,
    });
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Error posting the feed item for the ${data.output} ${source.words.noun} ${source.id.toString()} created: ${err}`,
      data.logAttributes,
    );
  }
}

/*
 * The burn numbers a raised item quotes - the same ones the record carries.
 * All of it is SLO data (windows, rates, threshold, budget), which is why a
 * private record's redacted item may still show it.
 */
function getBurnRateFeedMeasurementLines(
  variables: SloBurnRateTemplateVariables,
): Array<MarkdownText> {
  return [
    mdText`**Burn rate over the last ${variables[SloBurnRateTemplateVariable.LongWindowInMinutes]} minutes:** ${variables[SloBurnRateTemplateVariable.LongWindowBurnRate]}x`,
    mdText`**Burn rate over the last ${variables[SloBurnRateTemplateVariable.ShortWindowInMinutes]} minutes:** ${variables[SloBurnRateTemplateVariable.ShortWindowBurnRate]}x`,
    mdText`**Threshold:** ${variables[SloBurnRateTemplateVariable.BurnRateThreshold]}x`,
    mdText`**Error budget remaining:** ${variables[SloBurnRateTemplateVariable.ErrorBudgetRemainingPercentage]}% (${variables[SloBurnRateTemplateVariable.ErrorBudgetRemaining]})`,
  ];
}

/*
 * The numbers a tier's raised item quotes: the budget, and where the tier
 * starts. SLO data, like a rule's, so a private record's item may show it.
 */
function getPolicyTierFeedMeasurementLines(
  variables: SloBurnRateTemplateVariables,
): Array<MarkdownText> {
  return [
    mdText`**Error budget remaining:** ${variables[SloBurnRateTemplateVariable.ErrorBudgetRemainingPercentage]}% (${variables[SloBurnRateTemplateVariable.ErrorBudgetRemaining]})`,
    mdText`**Tier applies while:** the error budget left is at or below ${variables[SloBurnRateTemplateVariable.PolicyTierThresholdPercentage]}%`,
  ];
}

/*
 * "The alert raised by burn rate rule X was resolved" - posted only for a side
 * whose resolve stamp was just written. A record closed by hand while
 * auto-resolve is off gets its own wording: the rule did not resolve it, it
 * only noticed that someone had, and that the rule can now fire again.
 */
async function postSloRecordResolvedFeedItem(data: {
  output: SloRecordOutputKind;
  closure: SloRecordOutputClosure;
  context: SloEvaluationContext;
  source: SloRecordSource;
  rootCause: string;
}): Promise<void> {
  const { context, source } = data;
  const isAlert: boolean = data.output === "alert";
  const record: string = isAlert ? "alert" : "incident";
  const createdVerb: string = isAlert ? "raised" : "declared";
  const ruleName: string = source.name;

  try {
    await ServiceLevelObjectiveFeedService.createServiceLevelObjectiveFeedItem({
      serviceLevelObjectiveId: context.sloId,
      projectId: context.projectId,
      serviceLevelObjectiveFeedEventType: isAlert
        ? source.feedEventTypes.alertResolved
        : source.feedEventTypes.incidentResolved,
      feedInfoInMarkdown:
        data.closure === "resolved-by-hand"
          ? mdText`The ${record} ${createdVerb} by ${source.words.noun} **${ruleName}** was resolved by hand. ${source.words.resolvedByHandFollowUp}`.toString()
          : mdText`The ${record} ${createdVerb} by ${source.words.noun} **${ruleName}** was resolved.`.toString(),
      moreInformationInMarkdown:
        data.closure === "resolved-by-hand"
          ? mdText`Auto-resolve is off for this ${source.words.shortNoun}'s ${record}, so it stayed open until someone resolved it.`.toString()
          : mdText`**Reason:** ${FeedMarkdown.asMarkdown(data.rootCause)}`.toString(),
      displayColor: Green500,
      postedAt: context.now,
    });
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Error posting the resolved feed item for the ${record} of ${source.words.noun} ${source.id.toString()}: ${err}`,
      {
        projectId: context.projectId.toString(),
        sloId: context.sloId.toString(),
      } as LogAttributes,
    );
  }
}

/*
 * Owner notification on a transition into AtRisk / BudgetExhausted. Clones
 * the CheckSlaBreaches multi-channel envelope. No WhatsApp message: WhatsApp
 * delivers only Meta-approved templates and none is approved for an SLO's
 * status (Types/WhatsApp/WhatsAppEventTemplates), so none is handed over and
 * sendUserNotification skips the channel - Notification Settings offers no
 * WhatsApp switch for it either (#9715). The plain-body message it used to
 * hand over was refused by the notification service, a failed WhatsApp log
 * each time, and reached nobody.
 *
 * Returns TRUE when at least one owner notification was dispatched without
 * throwing. Errors are still swallowed (a failed notification must never abort
 * the evaluation), but the caller needs to know whether anything got out before
 * it stamps the rate-limit timer.
 */
async function sendStatusChangeNotification(data: {
  slo: ServiceLevelObjective;
  newStatus: SloStatus;
  sliPercentage: number;
  budget: ErrorBudgetResult;
  // A request SLI's budget: its owners hear of requests, not minutes.
  requestBudget: SloFeedRequestBudget | null;
  targetPercentage: number;
}): Promise<boolean> {
  const { slo, newStatus, budget } = data;

  if (!slo.id || !slo.projectId) {
    return false;
  }

  let didDispatchAnyNotification: boolean = false;

  try {
    let owners: Array<User> = await ServiceLevelObjectiveService.findOwners(
      slo.id,
    );

    if (owners.length === 0) {
      owners = await ProjectService.getOwners(slo.projectId);
    }

    if (owners.length === 0) {
      return false;
    }

    const project: Project | null = await ProjectService.findOneById({
      id: slo.projectId,
      select: {
        name: true,
      },
      props: {
        isRoot: true,
      },
    });

    const projectName: string = project?.name || "OneUptime";
    const sloName: string = slo.name || "SLO";

    const sloViewLink: string = (
      await ServiceLevelObjectiveService.getSloLinkInDashboard(
        slo.projectId,
        slo.id,
      )
    ).toString();

    const subject: string = `[SLO ${newStatus}] ${sloName}`;

    const currentSliPercentage: number = roundToTwoDecimals(data.sliPercentage);
    const errorBudgetRemainingPercentage: number = roundToTwoDecimals(
      budget.budgetRemainingPercentage,
    );

    /*
     * The budget left in the SLI's own words: "12.5 minutes", or for a
     * request SLI "1,234 failed requests" ("-12 slow requests" once spent).
     */
    const requestBudgetText: string | null = data.requestBudget
      ? `${Math.round(data.requestBudget.remainingEvents) < 0 ? "-" : ""}${formatRequestBudget(
          {
            sliType: data.requestBudget.sliType,
            remainingEvents: data.requestBudget.remainingEvents,
          },
        )}`
      : null;

    const errorBudgetRemainingMinutes: number = roundToTwoDecimals(
      budget.budgetRemainingSeconds / 60,
    );

    const budgetLeftText: string =
      requestBudgetText !== null
        ? requestBudgetText
        : `${errorBudgetRemainingMinutes} minutes`;

    // Bare numbers — the email template appends the % sign itself.
    const vars: Dictionary<string> = {
      sloName: sloName,
      projectName: projectName,
      sloStatus: newStatus,
      targetPercentage: String(roundToTwoDecimals(data.targetPercentage)),
      currentSliPercentage: String(currentSliPercentage),
      errorBudgetRemainingPercentage: String(errorBudgetRemainingPercentage),
      /*
       * One of the two, for the template's one budget row: minutes for a
       * time-based SLI, requests for a request SLI.
       */
      ...(requestBudgetText !== null
        ? { errorBudgetRemainingRequests: requestBudgetText }
        : { errorBudgetRemainingMinutes: String(errorBudgetRemainingMinutes) }),
      sloViewLink: sloViewLink,
    };

    const eventType: NotificationSettingEventType =
      NotificationSettingEventType.SEND_SLO_OWNER_STATUS_CHANGE_NOTIFICATION;

    for (const user of owners) {
      if (!user.id) {
        continue;
      }

      const emailMessage: EmailEnvelope = {
        templateType: EmailTemplateType.SloOwnerStatusChanged,
        vars: {
          ...vars,
          subject: subject,
        },
        subject: subject,
        isSubjectLiteral: true,
      };

      const news: string = `SLO ${newStatus}: "${sloName}" in ${projectName}. Error budget remaining: ${errorBudgetRemainingPercentage}% (${budgetLeftText}). View: ${sloViewLink}`;

      const sms: SMSMessage = {
        message: buildNotificationSms(news),
      };

      const callMessage: CallRequestMessage = {
        data: [
          {
            sayMessage: `This is an alert from OneUptime. The service level objective ${sloName} is now ${newStatus}. Error budget remaining is ${errorBudgetRemainingPercentage} percent. Please check the OneUptime Dashboard.`,
          },
        ],
      };

      /*
       * Built through PushNotificationUtil rather than as a bare literal so
       * the notification carries a clickAction: a push that names a burning
       * error budget but cannot be tapped through to the SLO makes the
       * recipient go hunting for it. Mirrors SloOwners/SendOwnerAddedNotification.
       */
      const pushMessage: PushNotificationMessage =
        PushNotificationUtil.createGenericNotification({
          title: `SLO ${newStatus}`,
          body: `SLO "${sloName}" is now ${newStatus}. Error budget remaining: ${errorBudgetRemainingPercentage}%. Click to view details.`,
          clickAction: sloViewLink,
          tag: "slo-status-changed",
          requireInteraction: false,
        });

      /*
       * Per-owner isolation: one owner with a broken notification setting must
       * not cost the remaining owners their notification, and only an owner that
       * was actually reached counts towards "the notification was sent".
       */
      try {
        await UserNotificationSettingService.ensureSettingExistsForUser({
          userId: user.id,
          projectId: slo.projectId,
          eventType: eventType,
        });

        await UserNotificationSettingService.sendUserNotification({
          userId: user.id,
          projectId: slo.projectId,
          emailEnvelope: emailMessage,
          smsMessage: sms,
          callRequestMessage: callMessage,
          pushNotificationMessage: pushMessage,
          eventType: eventType,
        });

        didDispatchAnyNotification = true;
      } catch (err) {
        logger.error(
          `Slo:EvaluateSlos - Error notifying owner ${user.id.toString()} of SLO ${slo.id.toString()} status change: ${err}`,
          {
            projectId: slo.projectId.toString(),
            sloId: slo.id.toString(),
          } as LogAttributes,
        );
      }
    }

    if (didDispatchAnyNotification) {
      logger.info(
        `Slo:EvaluateSlos - Sent SLO status change notification for SLO ${slo.id.toString()} (now ${newStatus}).`,
        {
          projectId: slo.projectId.toString(),
          sloId: slo.id.toString(),
        } as LogAttributes,
      );
    }
  } catch (err) {
    logger.error(
      `Slo:EvaluateSlos - Error sending status change notification for SLO ${slo.id?.toString()}: ${err}`,
      {
        projectId: slo.projectId?.toString(),
        sloId: slo.id?.toString(),
      } as LogAttributes,
    );
  }

  return didDispatchAnyNotification;
}

/*
 * Display-only rounding for alert descriptions and notification bodies.
 * State columns and history rows are always persisted unrounded.
 */
function roundToTwoDecimals(value: number): number {
  return Math.round(value * 100) / 100;
}
