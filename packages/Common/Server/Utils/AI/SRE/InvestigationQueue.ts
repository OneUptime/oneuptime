import { InvestigationNotStartedCode } from "../../../../Types/AI/InvestigationNotStartedReason";
import ObjectID from "../../../../Types/ObjectID";
import OneUptimeDate from "../../../../Types/Date";
import Query from "../../../../Types/BaseDatabase/Query";
import AIRunType from "../../../../Types/AI/AIRunType";
import AIRunStatus from "../../../../Types/AI/AIRunStatus";
import AIRunCodeFixRecommendation from "../../../../Types/AI/AIRunCodeFixRecommendation";
import AIWorkloadLimits from "../../../../Types/AI/AIWorkloadLimits";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Project from "../../../../Models/DatabaseModels/Project";
import AIRunService from "../../../Services/AIRunService";
import ProjectService from "../../../Services/ProjectService";
import AIService, { AutonomousBudgetStatus } from "../../../Services/AIService";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import QueryHelper from "../../../Types/Database/QueryHelper";
import Queue, { QueueJob, QueueName } from "../../../Infrastructure/Queue";
import QueueWorker from "../../../Infrastructure/QueueWorker";
import WorkerQueues from "../../../Infrastructure/WorkerQueues";
import { JSONObject } from "../../../../Types/JSON";
import GracefulShutdown, { ShutdownPriority } from "../../GracefulShutdown";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import InvestigationSubjectLock from "./InvestigationSubjectLock";
import AIRunRetryPolicy, { AIRunRetryDecision } from "../AIRunRetryPolicy";
import AIRunEventService from "../../../Services/AIRunEventService";
import AIRunEventType from "../../../../Types/AI/AIRunEventType";
import {
  AIRunAttemptEnd,
  AIRunAttemptOutcome,
  AIRunFailureKind,
  PROVIDER_FIXED_FAILURE_KINDS,
} from "../../../../Types/AI/AIRunAttempt";
import LlmLog from "../../../../Models/DatabaseModels/LlmLog";
import LlmLogService from "../../../Services/LlmLogService";

/*
 * How much of a failed attempt's error its AttemptEnded or RunFailed event
 * keeps: the run's own errorMessage cut, and the engine's.
 */
export const MAX_ATTEMPT_ERROR_LENGTH: number = 400;

// What failOrRequeueWithDetails did with a failed attempt, and how it ended.
export interface FailedAttemptResult {
  outcome: "requeued" | "finalized" | "noop";
  attemptEnd: AIRunAttemptEnd;
}

/*
 * AI SRE — the durable investigation queue (Phase 2's first item; Q1
 * decided as the DB-claim pattern on AIRun rows, no new infrastructure).
 *
 * The problem it replaces: investigations ran as detached in-process
 * promises, so a pod restart orphaned them silently (Deviations log D2).
 *
 * The shape:
 *   1. enqueue() records the durable intent as an AIRun in status Queued
 *      BEFORE any expensive work, then sends it to the workers: a job on
 *      the AIInvestigation BullMQ queue, which only worker-role servers
 *      consume, each running at most AI_INVESTIGATION_CONCURRENCY runs at
 *      once (startWorker). A free worker takes the job within seconds, as
 *      fast as when the enqueueing process ran the investigation itself,
 *      but a storm can no longer start more runs on one server than it
 *      can hold, and an API server never runs one.
 *   2. Claims go through AIRunService.attemptStatusTransition — one
 *      conditional UPDATE guarded on BOTH status=Queued and the expected
 *      attemptCount — so two jobs for one run can race and exactly one
 *      wins, and a stale job can never claim (or re-number) a run that
 *      moved on. The attempts that count — attemptCount less
 *      handedBackCount — can therefore never exceed what the retry
 *      policy gives the run's failure (AIRunRetryPolicy).
 *   3. A Workers poller sends to the workers whatever is still Queued (a
 *      job that could not be added, a run a cap or the budget held back, a
 *      requeued attempt) and expires runs that sat queued past their
 *      usefulness window.
 *   4. Failed attempts requeue (transient errors and stale heartbeats)
 *      until the retry policy's attempts are spent, then finalize as
 *      Error/Stale. A failure of the AI provider waits before the next
 *      attempt (AIRun.retryAt) and gets three attempts; permanent errors
 *      (bad configuration, a refused key) never retry. Each attempt that
 *      ends without settling the run says how on an AttemptEnded event,
 *      and a run that fails for good on its RunFailed event, so no step
 *      of its activity is left open (issue #6437).
 *   5. A server shutting down hands the runs it is executing back
 *      (handBackRunsInFlight): another server picks each one up within
 *      seconds instead of after the stale sweep's twelve minutes, and the
 *      claim is not counted as a failed attempt (handedBackCount).
 *
 * Mid-run message-level checkpointing is deliberately NOT here: a retried
 * investigation re-runs from the top, which is safe because investigations
 * are read-only until the single postAnalysis at the end.
 */

/*
 * Initial attempt + one retry: what a failure that is not the AI
 * provider's gets, and what a stale attempt gets. A provider failure gets
 * AIRunRetryPolicy.PROVIDER_FAILURE_MAX_ATTEMPTS.
 */
export const MAX_INVESTIGATION_ATTEMPTS: number =
  AIRunRetryPolicy.OTHER_FAILURE_MAX_ATTEMPTS;

/*
 * G4 cost guardrail, opt-in: a project may cap how many runs go at once in
 * its incident lane and in its alert lane (Incidents or Alerts → Settings →
 * AI). Unset means no cap — a run is claimed as soon as it passes the budget
 * gate, however many are already Running — and subjectless work (insight
 * triage) has no setting and no cap (see AIWorkloadLimits). Where a cap is
 * set it is enforced at CLAIM time, so a storm queues (bounded by
 * QUEUE_TTL_MINUTES) and drains at cap rate instead of being dropped.
 *
 * Lane priority inside a capped lane. Two kinds of run share its slots:
 *   - INTERACTIVE work (the incident/alert RCA) — a human is waiting;
 *   - BACKGROUND work (remediation plans and executions; insight triage is
 *     counted the same way, though its own lane has no cap) — nobody is
 *     waiting, and it is storm-shaped.
 *
 * Without a sub-cap background work can hold every slot, and since the
 * poller drains oldest-first, an incident that fires after a burst queues
 * BEHIND that backlog — the exact RCA latency the product promises.
 *
 * So background work may hold at most (cap - RESERVED) slots: at least one
 * slot is always unreachable by it. Combined with the job that enqueue()
 * sends for every run — an incident/alert run's ahead of every background
 * job (RUN_JOB_PRIORITY_SPAN), so a worker takes it first — that reserved
 * slot is enough on its own: an incident/alert run is claimed as soon as a
 * worker is free, against a cap that background work cannot have
 * saturated, without ever waiting for the poller (so it can also never be
 * TTL-expired behind it). Splitting the poller's oldest-first query into two
 * lane queries would therefore only re-order runs that are ALREADY late, at
 * the cost of an extra query every tick — deliberately not done.
 */
export const INSIGHT_TRIAGE_RESERVED_SLOTS: number = 1;

/*
 * A first-pass RCA is only useful while the incident is fresh. Queued runs
 * older than this are expired rather than run late — this also caps queue
 * growth when a configured cap or daily budget blocks claiming for hours.
 */
export const QUEUE_TTL_MINUTES: number = 30;

// How many queued runs one poller read sends to the workers.
const POLLER_BATCH_SIZE: number = 10;

/*
 * One poller tick reads the due runs a batch at a time, oldest first: the
 * oldest of them all, then - while a batch comes back full - the oldest of
 * the projects no batch has reached yet, at most this many batches. One
 * project's backlog then never hides another project's runs from the
 * poller: a run a cap or the budget held back, a retry that came due, a
 * run whose job was lost (#12350).
 */
export const POLLER_BATCHES_PER_TICK: number = 5;

// The kinds of run the queue holds, expires and sends to the workers.
export const QUEUED_RUN_TYPES: Array<AIRunType> = [
  AIRunType.Investigation,
  AIRunType.RemediationPlan,
  AIRunType.RemediationExecution,
  AIRunType.SecurityCaseResponse,
];

/*
 * The runs a server shutting down never hands back while it executes them:
 * they change things outside the run, which its attempt does not fence
 * (handBackRunsInFlight).
 */
export const RUNS_NEVER_HANDED_BACK: ReadonlyArray<AIRunType> = [
  AIRunType.RemediationExecution,
  AIRunType.SecurityCaseResponse,
];

// The name of an AIInvestigation job; its data names the run it is for.
const RUN_JOB_NAME: string = "ProcessQueuedRun";

/*
 * The priority of a run's job (getJobPriority). A worker takes the waiting
 * job with the lowest number first, and one at 0 - BullMQ's default - before
 * any other.
 *
 * Every project's runs share one queue and its workers' slots. So a job's
 * number is how many of its project's runs of the same kind are Queued or
 * Running when it is sent: a project's first incident RCA is 0, its second
 * 1, and so on. A storm of 500 alerts in one project then takes the
 * workers' slots in turn with every other project's runs, not ahead of all
 * of them: another project's incident, sent during the storm, waits for at
 * most the storm's first run, not for all 500 (#12350). Runs a project
 * sends while its earlier ones wait are numbered after them, so they start
 * in the order they were sent. A number is fixed when its job is sent: a
 * run sent once some of its project's earlier runs have finished can start
 * before older ones still waiting.
 *
 * An incident or alert RCA - a paged human waits for it - is numbered from
 * 0, background work (isBackgroundRun) from BACKGROUND_RUN_JOB_PRIORITY: a
 * worker takes every RCA before any background job, however many are
 * waiting. Past a span's last number, a project's runs share it, in the
 * order they were sent.
 */
export const RUN_JOB_PRIORITY_SPAN: number = 1000;
export const BACKGROUND_RUN_JOB_PRIORITY: number = RUN_JOB_PRIORITY_SPAN;

/*
 * How many times a run may be handed back by a server shutting down without
 * the claim counting as a failed attempt. A run that keeps taking its server
 * down — one that holds the event loop past the liveness probe, say — would
 * otherwise move from server to server for ever; past this, a shutdown
 * leaves it to the stale sweep, which counts the attempt.
 */
export const MAX_INVESTIGATION_HAND_BACKS: number = 3;

export interface QueuedRunRef {
  id: ObjectID;
  projectId: ObjectID;
  attemptCount: number;
  /*
   * How many times a server shutting down handed the run back, read with
   * attemptCount: neither changes while the run is Queued, so the claim of
   * an attemptCount is the claim of this count too.
   */
  handedBackCount?: number | undefined;
  runType?: AIRunType | undefined;
  triggeredByIncidentId?: ObjectID | undefined;
  triggeredByAlertId?: ObjectID | undefined;
  triggeredByAiInsightId?: ObjectID | undefined;
  triggeredByAutoRemediationSuggestionId?: ObjectID | undefined;
  // Set on a security case's triage (SecurityCaseTriageRunner).
  triggeredBySecurityCaseId?: ObjectID | undefined;
  // Set on an incident's follow-up check (IncidentFollowUpCheck).
  followUpForAlertId?: ObjectID | undefined;
  /*
   * Set on an investigation an investigation rule made wait
   * (InvestigationRuleWait): its subject's remediation did not wait for it.
   */
  ruleWaitMinutes?: number | undefined;
}

// A run this server claimed and is executing: the attempt its claim gave it.
interface RunInFlight extends QueuedRunRef {
  attempt: number;
}

export default class AIInvestigationQueue {
  /*
   * The runs this server is executing (processRun), by run id: what it hands
   * back when it shuts down, and where failOrRequeue reads how many times a
   * run was handed back.
   */
  private static runsInFlight: Map<string, RunInFlight> = new Map<
    string,
    RunInFlight
  >();

  // Set when this server starts shutting down: from then on it claims nothing.
  private static isHandingBack: boolean = false;

  /*
   * Record the durable intent to investigate, then send it to the workers
   * (a worker-role server claims and runs it; the poller is the safety net
   * if the job is lost). Callers have already passed the subject-specific
   * gates (opt-in, severity floor, dedupe window).
   *
   * Returns the created run's id (so subject rows can link back to it), or
   * null when the enqueue was quiet-skipped (budget) or failed — enqueue
   * itself never throws.
   */
  @CaptureSpan()
  public static async enqueue(data: {
    projectId: ObjectID;
    subjectIncidentId?: ObjectID | undefined;
    subjectAlertId?: ObjectID | undefined;
    subjectMonitorId?: ObjectID | undefined;
    subjectAIInsightId?: ObjectID | undefined;
    /*
     * A security case to triage (SecurityCaseTriageRunner): an
     * Investigation run with no incident or alert, in the subjectless lane
     * with insight triage.
     */
    subjectSecurityCaseId?: ObjectID | undefined;
    /*
     * Only with subjectSecurityCaseId: a run of OneUptime AI working the
     * case end to end (SecurityCaseResponseRunner, #10352) rather than its
     * triage. Its starter has made sure the case has no other one queued
     * or running (SecurityCaseResponse.start).
     */
    isSecurityCaseResponse?: boolean | undefined;
    onNotEnqueued?:
      | ((
          code: InvestigationNotStartedCode,
          budget?: AutonomousBudgetStatus,
        ) => Promise<void>)
      | undefined;
    /*
     * When set, the run is a remediation run (not an Investigation): by
     * default a read-only RemediationPlan that picks a runbook for this
     * suggestion, or a RemediationExecution when remediationRunType says so.
     * dispatch() routes on runType FIRST, so the incident/alert subject ids
     * above may still be set for dashboard linkage.
     */
    subjectAutoRemediationSuggestionId?: ObjectID | undefined;
    /*
     * Only meaningful with subjectAutoRemediationSuggestionId: which kind
     * of remediation run to enqueue. Defaults to RemediationPlan.
     */
    remediationRunType?:
      | AIRunType.RemediationPlan
      | AIRunType.RemediationExecution
      | undefined;
    /*
     * An incident's follow-up check (IncidentFollowUpCheck): the alert that
     * opened on its linked infrastructure after the first investigation.
     */
    followUpForAlertId?: ObjectID | undefined;
    /*
     * Asked inside the subject lock, right before the run is created: false
     * leaves the subject as it is and creates nothing. The follow-up check
     * uses it so two triggers at once can only ever add one run.
     */
    admitInsideSubjectLock?: (() => Promise<boolean>) | undefined;
    /*
     * An investigation an investigation rule made wait
     * (InvestigationRuleWait): the minutes it waited. Its subject's auto
     * remediation started when the subject was created instead of waiting
     * for it, so it never hands the subject to remediation when it settles.
     */
    ruleWaitMinutes?: number | undefined;
    /*
     * The LLM provider the rule behind the run picks
     * (Types/AI/LlmProviderChoice): recorded on the run
     * (AIRun.llmProviderId), and decided on when it starts
     * (AIInvestigationEngine.executeRun). None: the project's default
     * provider, else the global one.
     */
    llmProviderId?: ObjectID | undefined;
    /*
     * The id to create the run with. A round of an AI fix tried again
     * (RemediationRound.tryAgain) names its new run on the round inside
     * admitInsideSubjectLock, before the run exists, so no other run - an
     * older one, or a second press's - ever acts on it.
     */
    runId?: ObjectID | undefined;
  }): Promise<ObjectID | null> {
    const { projectId } = data;

    // Diagnostic persistence must never change queue admission or remediation.
    const recordSkip: (
      code: InvestigationNotStartedCode,
      budget?: AutonomousBudgetStatus,
    ) => Promise<void> = async (
      code: InvestigationNotStartedCode,
      budget?: AutonomousBudgetStatus,
    ): Promise<void> => {
      try {
        await data.onNotEnqueued?.(code, budget);
      } catch (error) {
        logger.error(`AI: could not record queue admission decision: ${error}`);
      }
    };

    if (data.subjectIncidentId && data.subjectAlertId) {
      logger.error(
        `AI: not enqueueing investigation for project ${projectId.toString()} — a run cannot belong to both an incident and an alert.`,
      );
      return null;
    }

    /*
     * A security case's triage is its own subject: it is never also an
     * incident's or an alert's run, whose lanes, budgets and remediation
     * hand-off it would otherwise be counted in.
     */
    if (
      data.subjectSecurityCaseId &&
      (data.subjectIncidentId ||
        data.subjectAlertId ||
        data.subjectAutoRemediationSuggestionId)
    ) {
      logger.error(
        `AI: not enqueueing investigation for project ${projectId.toString()} — a security case triage cannot also belong to an incident, an alert or a remediation.`,
      );
      return null;
    }

    const runType: AIRunType = data.subjectAutoRemediationSuggestionId
      ? data.remediationRunType || AIRunType.RemediationPlan
      : data.subjectSecurityCaseId && data.isSecurityCaseResponse
        ? AIRunType.SecurityCaseResponse
        : AIRunType.Investigation;

    /*
     * OneUptime AI starts nothing on a product switched off on the server
     * (#9489, AIRunService.getOffProductOfRun): the incident's or alert's,
     * a finding's, a security case's, and Runbooks for a runbook pick.
     * Quiet, as the cost gates are: nobody sees the record's AI card while
     * its product is off, and nothing is written for it.
     */
    if (
      await AIRunService.getOffProductOfRun({
        runType: runType,
        triggeredByIncidentId: data.subjectIncidentId,
        triggeredByAlertId: data.subjectAlertId,
        triggeredByAiInsightId: data.subjectAIInsightId,
        triggeredBySecurityCaseId: data.subjectSecurityCaseId,
        followUpForAlertId: data.followUpForAlertId,
      })
    ) {
      logger.debug(
        `AI: not enqueueing a run for project ${projectId.toString()} — a product it works on is switched off on this server.`,
      );
      return null;
    }

    /*
     * Budget quiet-skip at enqueue: when the daily budget is already
     * exhausted there is no point recording intent that the TTL would
     * expire anyway. Fails cheap (skip) like all the cost gates.
     */
    try {
      const budget: AutonomousBudgetStatus =
        await AIService.getAutonomousDailyBudgetStatus(projectId, {
          incidentId: data.subjectIncidentId,
          alertId: data.subjectAlertId,
        });

      if (budget.exhausted) {
        await recordSkip("daily_budget_exhausted", budget);
        logger.debug(
          `AI: not enqueueing investigation for project ${projectId.toString()} — daily autonomous token budget exhausted (${budget.usedTokensToday} of ${budget.limitInTokens} tokens used today).`,
        );
        return null;
      }
    } catch (error) {
      await recordSkip("budget_check_failed");
      logger.error(
        `AI: budget check failed, not enqueueing investigation: ${error}`,
      );
      return null;
    }

    /*
     * The project's own daily AI limits (Project Settings → AI → AI
     * Features → More settings), a ceiling over every lane: once one is reached every
     * model call is refused until midnight UTC, so recording intent now
     * would only queue a run that fails or expires. Fails open (the model
     * call still enforces the limits).
     */
    if (await AIService.getReachedProjectDailyLimit({ projectId })) {
      await recordSkip("project_daily_limit_reached");
      logger.debug(
        `AI: not enqueueing investigation for project ${projectId.toString()} — the project has reached its own daily AI limit.`,
      );
      return null;
    }

    const run: AIRun = new AIRun();

    if (data.runId) {
      run.id = data.runId;
    }

    run.projectId = projectId;
    run.runType = runType;
    run.status = AIRunStatus.Queued;
    /*
     * Queued and Running rows must never advertise an unresolved code-fix
     * decision. The engine atomically moves eligible incident/alert runs to
     * Pending only when it wins the Running -> Completed transition; until
     * then the fail-closed default is NotRecommended.
     */
    run.codeFixRecommendation = AIRunCodeFixRecommendation.NotRecommended;

    if (data.subjectIncidentId) {
      run.triggeredByIncidentId = data.subjectIncidentId;
    }
    if (data.subjectAlertId) {
      run.triggeredByAlertId = data.subjectAlertId;
    }
    if (data.subjectMonitorId) {
      run.monitorId = data.subjectMonitorId;
    }
    if (data.subjectAIInsightId) {
      run.triggeredByAiInsightId = data.subjectAIInsightId;
    }
    if (data.subjectSecurityCaseId) {
      run.triggeredBySecurityCaseId = data.subjectSecurityCaseId;
    }
    if (data.subjectAutoRemediationSuggestionId) {
      run.triggeredByAutoRemediationSuggestionId =
        data.subjectAutoRemediationSuggestionId;
    }
    if (data.followUpForAlertId) {
      run.followUpForAlertId = data.followUpForAlertId;
    }
    if (data.ruleWaitMinutes && data.ruleWaitMinutes > 0) {
      run.ruleWaitMinutes = data.ruleWaitMinutes;
    }
    if (data.llmProviderId) {
      run.llmProviderId = data.llmProviderId;
    }

    let createdRun: AIRun | null;
    try {
      const createRun: () => Promise<AIRun | null> =
        async (): Promise<AIRun | null> => {
          if (
            data.admitInsideSubjectLock &&
            !(await data.admitInsideSubjectLock())
          ) {
            return null;
          }

          return AIRunService.create({
            data: run,
            props: { isRoot: true },
          });
        };

      /*
       * Linearize subject Investigation creation with FixFromIncident's
       * final latest-source validation and INSERT. Whichever writer gets the
       * shared lock first becomes authoritative: a fix inserted first is
       * valid at that instant; an Investigation inserted first is observed by
       * the fix gate and makes the stale request fail closed.
       */
      createdRun =
        runType === AIRunType.Investigation &&
        (data.subjectIncidentId || data.subjectAlertId)
          ? await InvestigationSubjectLock.runExclusive(
              {
                projectId,
                incidentId: data.subjectIncidentId,
                alertId: data.subjectAlertId,
              },
              createRun,
            )
          : await createRun();
    } catch (error) {
      await recordSkip("enqueue_failed");
      logger.error(`AI: failed to enqueue investigation run: ${error}`);
      return null;
    }

    // Not admitted inside the subject lock: nothing was created.
    if (!createdRun) {
      logger.debug(
        `AI: not enqueueing investigation for project ${projectId.toString()} — it was not admitted under the subject lock.`,
      );
      return null;
    }

    const createdRunId: ObjectID | null = createdRun.id;

    // To the workers — a free one claims it within seconds (the RCA latency).
    await this.sendToWorkers({
      id: createdRunId!,
      projectId,
      attemptCount: 0,
      handedBackCount: 0,
      runType,
      triggeredByIncidentId: data.subjectIncidentId,
      triggeredByAlertId: data.subjectAlertId,
      triggeredByAiInsightId: data.subjectAIInsightId,
      triggeredByAutoRemediationSuggestionId:
        data.subjectAutoRemediationSuggestionId,
      triggeredBySecurityCaseId: data.subjectSecurityCaseId,
      followUpForAlertId: data.followUpForAlertId,
      ruleWaitMinutes: run.ruleWaitMinutes,
    });

    return createdRunId || null;
  }

  /*
   * Lock duration for AIInvestigation jobs (10 minutes). Investigations spend
   * minutes waiting on LLM providers and tool calls; BullMQ's default 30s lock
   * caused spurious stall redeliveries under event-loop load (#11749).
   * Graceful shutdown still hands in-flight runs back immediately via
   * handBackRunsInFlight().
   */
  public static readonly WORKER_LOCK_DURATION_MS: number = 10 * 60 * 1000;

  /*
   * Run this server's share of the queue: a worker on the AIInvestigation
   * queue that runs up to `concurrency` runs at once, and the hand-back of
   * those still running when the server shuts down. Workers starts it on
   * worker-role servers only (not with DISABLE_QUEUE_WORKERS), so an API
   * server never runs an investigation. A server that leaves the queue to
   * others (WORKER_QUEUES, #12914) runs none either, and has none to hand
   * back.
   */
  public static startWorker(options: { concurrency: number }): void {
    QueueWorker.getWorker(
      QueueName.AIInvestigation,
      async (job: QueueJob): Promise<void> => {
        await this.processQueueJob(job.data as JSONObject);
      },
      {
        concurrency: options.concurrency,
        drainDelay: 15,
        lockDuration: AIInvestigationQueue.WORKER_LOCK_DURATION_MS,
      },
    );

    // No worker was built for the queue here, so no run to hand back.
    if (!WorkerQueues.isWorkedHere(QueueName.AIInvestigation)) {
      return;
    }

    GracefulShutdown.registerHandler(
      "AIInvestigationQueue:HandBackRunsInFlight",
      ShutdownPriority.Workers,
      () => {
        return this.handBackRunsInFlight();
      },
    );
  }

  /*
   * Send a Queued run to the workers: a job on the AIInvestigation queue,
   * for a worker-role server to claim and run (processQueueJob). The job id
   * is the run's and the attempt count it is queued at, so sending a run
   * whose job is still there adds nothing (BullMQ keeps the job it has),
   * and a run requeued at a new count gets a new job. Never throws: a run
   * whose job could not be added stays Queued, and the poller sends it
   * again.
   */
  @CaptureSpan()
  public static async sendToWorkers(run: QueuedRunRef): Promise<void> {
    try {
      await Queue.addJob(
        QueueName.AIInvestigation,
        `${run.id.toString()}-${run.attemptCount || 0}`,
        RUN_JOB_NAME,
        this.toJobData(run),
        {
          skipExistenceCheck: true,
          removeWhenDone: true,
          priority: await this.getJobPriority(run),
        },
      );
    } catch (error) {
      logger.error(
        `AI: could not send run ${run.id.toString()} to the workers; the poller sends it again: ${error}`,
      );
    }
  }

  /*
   * The priority of the run's job (RUN_JOB_PRIORITY_SPAN): its kind's first
   * number, plus how many of its project's runs of the same kind are Queued
   * or Running. Never throws: a count that fails gives the kind's first
   * number, as every job had before, and the run is sent all the same.
   */
  public static async getJobPriority(run: QueuedRunRef): Promise<number> {
    const firstNumber: number = this.isBackgroundRun(run)
      ? BACKGROUND_RUN_JOB_PRIORITY
      : 0;

    try {
      const runsAhead: number = (
        await AIRunService.countBy({
          query: {
            projectId: run.projectId,
            _id: QueryHelper.notEquals(run.id),
            status: QueryHelper.any([AIRunStatus.Queued, AIRunStatus.Running]),
            ...this.getSameKindQuery(run),
          },
          props: { isRoot: true },
        })
      ).toNumber();

      return (
        firstNumber +
        Math.min(Math.max(0, runsAhead), RUN_JOB_PRIORITY_SPAN - 1)
      );
    } catch (error) {
      logger.error(
        `AI: could not count the runs ahead of run ${run.id.toString()} in its project; its job is sent at its kind's first place: ${error}`,
      );
      return firstNumber;
    }
  }

  /*
   * The project's runs a run takes its turn after (getJobPriority): its
   * incident RCAs for an incident RCA, its alert RCAs for an alert RCA - so a
   * project's alert storm does not hold back its own incidents - its
   * remediation plans and executions for one of those, and its other work
   * outside incidents and alerts (insight triage, security cases) for that.
   */
  private static getSameKindQuery(run: QueuedRunRef): Query<AIRun> {
    if (
      run.runType === AIRunType.RemediationPlan ||
      run.runType === AIRunType.RemediationExecution
    ) {
      return {
        runType: QueryHelper.any([
          AIRunType.RemediationPlan,
          AIRunType.RemediationExecution,
        ]),
      };
    }

    if (run.triggeredByIncidentId || run.triggeredByAlertId) {
      return {
        runType: AIRunType.Investigation,
        ...this.getSubjectLaneQuery(run),
      };
    }

    return {
      runType: QueryHelper.any(QUEUED_RUN_TYPES),
      ...this.getSubjectLaneQuery(run),
    };
  }

  /*
   * A worker's job: claim and run the run it names. A job that names no run
   * is dropped — there is nothing to claim.
   */
  @CaptureSpan()
  public static async processQueueJob(data: JSONObject): Promise<void> {
    const run: QueuedRunRef | null = this.fromJobData(data);

    if (!run) {
      logger.error(
        `AI: dropping an ${QueueName.AIInvestigation} job that names no run.`,
      );
      return;
    }

    await this.processRun(run);
  }

  /*
   * Claim a queued run and execute it to completion — what a worker does
   * with each job. Safe to call from multiple places concurrently — the
   * claim is one conditional UPDATE, so exactly one caller wins. Leaves the
   * run Queued (for the poller / TTL) when a concurrency cap the project set
   * is full, the budget is exhausted, or this server is shutting down.
   */
  @CaptureSpan()
  public static async processRun(run: QueuedRunRef): Promise<void> {
    try {
      // A server shutting down starts nothing: another one takes the run.
      if (this.isHandingBack) {
        return;
      }

      if (!(await this.passesClaimGates(run))) {
        return;
      }

      const attempt: number | null = await this.claim(run);

      if (attempt === null) {
        return;
      }

      const runInFlight: RunInFlight = { ...run, attempt };

      /*
       * Won as the server began shutting down: straight back to the queue.
       * Nothing ran yet, so even a remediation execution goes back.
       */
      if (this.isHandingBack) {
        await this.handBack(runInFlight);
        return;
      }

      const runKey: string = run.id.toString();

      this.runsInFlight.set(runKey, runInFlight);

      try {
        await this.dispatch(run, attempt);
      } finally {
        if (this.runsInFlight.get(runKey) === runInFlight) {
          this.runsInFlight.delete(runKey);
        }
      }
    } catch (error) {
      logger.error(
        `AI: failed to process queued run ${run.id.toString()}: ${error}`,
      );
    }
  }

  /*
   * When this server shuts down (startWorker registers it): hand every run
   * it is executing back to the queue, so another server picks it up within
   * seconds instead of after the stale sweep's twelve minutes. From then on
   * this server claims nothing (processRun).
   */
  public static async handBackRunsInFlight(): Promise<void> {
    this.isHandingBack = true;

    await Promise.all(
      Array.from(this.runsInFlight.values())
        /*
         * A remediation execution stays, for the stale sweep to requeue and
         * its interrupted-execution check to settle: its commands change
         * things and are not fenced by the attempt, so this server's
         * execution could start one after another server took the run. So
         * does OneUptime AI's run on a security case (#10352): it starts
         * blocks, containment and closes through the playbook engine, which
         * no attempt fences either, and its next attempt reads how each one
         * it recorded went instead of starting it again.
         */
        .filter((run: RunInFlight): boolean => {
          return !RUNS_NEVER_HANDED_BACK.includes(run.runType as AIRunType);
        })
        .map((run: RunInFlight): Promise<void> => {
          return this.handBack(run);
        }),
    );
  }

  // Tests only: forget the runs in flight and any shutdown hand-back.
  public static resetForTests(): void {
    this.runsInFlight.clear();
    this.isHandingBack = false;
  }

  /*
   * One poller tick: expire runs that queued past their usefulness window,
   * then send the oldest of the rest to the workers again, the oldest of
   * each project's among them (POLLER_BATCHES_PER_TICK) — a run whose job
   * is still there is not added twice (sendToWorkers). Called every minute
   * from Workers; the recovery path for a job that could not be added, a
   * run a cap or the budget held back, and a requeued attempt.
   */
  @CaptureSpan()
  public static async processQueuedRuns(): Promise<void> {
    const expiryThreshold: Date =
      OneUptimeDate.getSomeMinutesAgo(QUEUE_TTL_MINUTES);
    const now: Date = OneUptimeDate.getCurrentDate();

    const expiredRuns: Array<AIRun> = await AIRunService.findBy({
      query: {
        runType: QueryHelper.any(QUEUED_RUN_TYPES),
        status: AIRunStatus.Queued,
        createdAt: QueryHelper.lessThan(expiryThreshold),
        /*
         * A run that went back to the queue counts its time there from
         * then (retryAt), not from when it was created: a run a provider
         * outage failed twice is not expired while it waits for its next
         * attempt.
         */
        retryAt: QueryHelper.lessThanOrNull(expiryThreshold),
      },
      select: {
        _id: true,
        projectId: true,
        runType: true,
        triggeredByIncidentId: true,
        triggeredByAlertId: true,
        followUpForAlertId: true,
        ruleWaitMinutes: true,
      },
      limit: 100,
      skip: 0,
      props: { isRoot: true },
    });

    for (const expired of expiredRuns) {
      const expiredCount: number = await AIRunService.attemptStatusTransition({
        aiRunId: expired.id!,
        fromStatus: AIRunStatus.Queued,
        set: {
          status: AIRunStatus.Cancelled,
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
          completedAt: OneUptimeDate.getCurrentDate(),
          errorMessage: `Expired in the investigation queue after ${QUEUE_TTL_MINUTES} minutes — a first-pass analysis this late would no longer be useful. The project may have been at a concurrency cap or daily token limit it set.`,
        },
      });

      /*
       * An expired incident/alert investigation is terminally settled —
       * release the subject to auto-remediation (RCA-first ordering must
       * not swallow remediation when the RCA never ran). Guarded on the
       * WON transition so a run claimed between the query and this
       * transition is settled by its executor instead.
       */
      if (expiredCount > 0) {
        await this.handOffSettledInvestigationToRemediation({
          id: expired.id || undefined,
          runType: expired.runType,
          projectId: expired.projectId,
          triggeredByIncidentId: expired.triggeredByIncidentId,
          triggeredByAlertId: expired.triggeredByAlertId,
          followUpForAlertId: expired.followUpForAlertId,
          ruleWaitMinutes: expired.ruleWaitMinutes,
        });
      }
    }

    // The projects a batch of this tick reached (POLLER_BATCHES_PER_TICK).
    const projectsReached: Map<string, ObjectID> = new Map<string, ObjectID>();

    for (let batch: number = 0; batch < POLLER_BATCHES_PER_TICK; batch++) {
      const queuedRuns: Array<AIRun> = await AIRunService.findBy({
        query: {
          runType: QueryHelper.any(QUEUED_RUN_TYPES),
          status: AIRunStatus.Queued,
          // A run waiting before its next attempt is not sent before it is due.
          retryAt: QueryHelper.lessThanEqualToOrNull(now),
          ...(projectsReached.size > 0
            ? {
                projectId: QueryHelper.notIn(
                  Array.from(projectsReached.values()),
                ),
              }
            : {}),
        },
        select: {
          _id: true,
          projectId: true,
          attemptCount: true,
          handedBackCount: true,
          runType: true,
          triggeredByIncidentId: true,
          triggeredByAlertId: true,
          triggeredByAiInsightId: true,
          triggeredByAutoRemediationSuggestionId: true,
          triggeredBySecurityCaseId: true,
          followUpForAlertId: true,
          ruleWaitMinutes: true,
        },
        sort: { createdAt: SortOrder.Ascending },
        limit: POLLER_BATCH_SIZE,
        skip: 0,
        props: { isRoot: true },
      });

      for (const queued of queuedRuns) {
        await this.sendToWorkers({
          id: queued.id!,
          projectId: queued.projectId!,
          attemptCount: queued.attemptCount || 0,
          handedBackCount: queued.handedBackCount || 0,
          runType: queued.runType,
          triggeredByIncidentId: queued.triggeredByIncidentId,
          triggeredByAlertId: queued.triggeredByAlertId,
          triggeredByAiInsightId: queued.triggeredByAiInsightId,
          triggeredByAutoRemediationSuggestionId:
            queued.triggeredByAutoRemediationSuggestionId,
          triggeredBySecurityCaseId: queued.triggeredBySecurityCaseId,
          followUpForAlertId: queued.followUpForAlertId,
          ruleWaitMinutes: queued.ruleWaitMinutes,
        });

        if (queued.projectId) {
          projectsReached.set(queued.projectId.toString(), queued.projectId);
        }
      }

      // A batch that was not full held every due run left: nothing is hidden.
      if (queuedRuns.length < POLLER_BATCH_SIZE) {
        return;
      }
    }
  }

  /*
   * Finalize a failed attempt: requeue transient failures while attempts
   * remain, otherwise mark the run Error. The transition guards on Running
   * so a run that already completed (e.g. only postAnalysis failed) is
   * never clobbered or re-run.
   *
   * For an attempt that failed before the engine ran it - its context
   * could not be built, its fix could not be prepared - which says nothing
   * of how it ended itself. So it is said here, as the engine says it of
   * its own attempts (issue #6490): an AttemptEnded event when the run goes
   * back to the queue, a RunFailed event when it fails for good, each with
   * the attempt's end - the kind of failure, attempt N of M, and when the
   * next attempt starts. The run's activity then ends the attempt with a
   * line, and its failure notice says how many times OneUptime tried.
   * Nothing is written when the run had moved on ("noop"): its new owner
   * says how it ends.
   *
   * Returns what actually happened, so callers can settle post-terminal
   * work (the remediation hand-off) exactly once: "requeued" — a later
   * attempt owns the run now; "finalized" — THIS call moved the run to
   * Error, the run is settled; "noop" — another actor moved the run first
   * (that actor owns settlement).
   */
  @CaptureSpan()
  public static async failOrRequeue(data: {
    aiRunId: ObjectID;
    // The run's project, whose activity the attempt's end is written to.
    projectId: ObjectID;
    attemptCount: number;
    errorMessage: string;
    isPermanent: boolean;
    // The error itself, when there is one: its status code tells more.
    error?: unknown;
  }): Promise<"requeued" | "finalized" | "noop"> {
    const failed: FailedAttemptResult =
      await this.failOrRequeueWithDetails(data);

    if (failed.outcome !== "noop") {
      await this.recordAttemptEnd({
        run: { id: data.aiRunId, projectId: data.projectId },
        eventType:
          failed.outcome === "requeued"
            ? AIRunEventType.AttemptEnded
            : AIRunEventType.RunFailed,
        attemptEnd: failed.attemptEnd,
        errorMessage: data.errorMessage,
      });
    }

    return failed.outcome;
  }

  /*
   * failOrRequeue, saying how the attempt ended too, for the AttemptEnded
   * or RunFailed event its executor writes itself (AIInvestigationEngine,
   * which numbers its own events), so the run's activity says what
   * happened, how many times the run was tried and when it is tried next.
   * Whether and when is AIRunRetryPolicy's decision: a provider failure
   * waits a minute, then five, before the next attempt (retryAt), and gets
   * three attempts in all.
   */
  @CaptureSpan()
  public static async failOrRequeueWithDetails(data: {
    aiRunId: ObjectID;
    attemptCount: number;
    errorMessage: string;
    isPermanent: boolean;
    error?: unknown;
    // The attempt may have changed something outside OneUptime: never rerun it.
    mayHaveChangedSomething?: boolean | undefined;
  }): Promise<FailedAttemptResult> {
    const truncatedMessage: string = data.errorMessage.substring(0, 400);

    // A claim a server shutting down handed back is not a failed attempt.
    const countedAttempts: number =
      data.attemptCount - this.getHandedBackCount(data);

    const decision: AIRunRetryDecision = AIRunRetryPolicy.decide({
      error: data.error,
      message: data.errorMessage,
      attempt: countedAttempts,
      isPermanent: data.isPermanent,
      mayHaveChangedSomething: data.mayHaveChangedSomething,
    });

    // A provider's failure says whose provider it was (issue #6494).
    const providerIsGlobal: boolean = PROVIDER_FIXED_FAILURE_KINDS.includes(
      decision.failureKind,
    )
      ? await this.didLastModelCallUseGlobalProvider(data.aiRunId)
      : false;

    if (decision.shouldRetry) {
      const retryAt: Date = OneUptimeDate.addRemoveSeconds(
        OneUptimeDate.getCurrentDate(),
        Math.round(decision.delayInMs / 1000),
      );

      const requeued: number = await AIRunService.attemptStatusTransition({
        aiRunId: data.aiRunId,
        fromStatus: AIRunStatus.Running,
        expectedAttemptCount: data.attemptCount,
        set: {
          status: AIRunStatus.Queued,
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
          errorMessage: `Attempt ${data.attemptCount} failed and the run was requeued: ${truncatedMessage}`,
          retryAt,
        },
      });

      const attemptEnd: AIRunAttemptEnd = AIRunRetryPolicy.toAttemptEnd(
        decision,
        retryAt,
        { providerIsGlobal },
      );

      if (requeued > 0) {
        logger.debug(
          `AI: requeued run ${data.aiRunId.toString()} after attempt ${data.attemptCount} failed; the next attempt is due at ${retryAt.toISOString()}.`,
        );
        return { outcome: "requeued", attemptEnd };
      }
      return { outcome: "noop", attemptEnd };
    }

    const finalized: number = await AIRunService.attemptStatusTransition({
      aiRunId: data.aiRunId,
      fromStatus: AIRunStatus.Running,
      expectedAttemptCount: data.attemptCount,
      set: {
        status: AIRunStatus.Error,
        codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
        completedAt: OneUptimeDate.getCurrentDate(),
        errorMessage: truncatedMessage,
      },
    });

    return {
      outcome: finalized > 0 ? "finalized" : "noop",
      attemptEnd: AIRunRetryPolicy.toAttemptEnd(decision, undefined, {
        providerIsGlobal,
      }),
    };
  }

  /*
   * Whether the run's last model call went to the global LLM provider -
   * the one the server's admin sets up (LlmProvider.isGlobalLlm) - as its
   * AI log says (AIService writes one for every call, a failed one too,
   * with the run's id and whose provider it was). A project's members
   * cannot change that provider, so a failure there is worded for them
   * (issue #6494). False when no log says so, or it cannot be read: the
   * words for a project's own provider, as before.
   */
  private static async didLastModelCallUseGlobalProvider(
    aiRunId: ObjectID,
  ): Promise<boolean> {
    try {
      const lastCall: LlmLog | null = await LlmLogService.findOneBy({
        query: { aiRunId },
        select: { isGlobalProvider: true },
        sort: { createdAt: SortOrder.Descending },
        props: { isRoot: true },
      });

      return lastCall?.isGlobalProvider === true;
    } catch (error) {
      logger.error(
        `AI: could not read which LLM provider run ${aiRunId.toString()} used last: ${error}`,
      );

      return false;
    }
  }

  /*
   * Called by the stale-run sweeper for an Investigation run whose
   * heartbeat went silent (the pod running it died). Requeues while
   * attempts remain; otherwise marks it Stale as before.
   *
   * The optional subject fields let the sweeper hand a terminally-staled
   * incident/alert investigation to auto-remediation: remediation is
   * deferred until the investigation settles (RCA-first ordering), so a
   * run that dies without retries left must still release the subject to
   * the rule engine — otherwise a dead investigation would silently
   * swallow remediation for that incident/alert.
   */
  @CaptureSpan()
  public static async requeueOrMarkStale(run: {
    id: ObjectID;
    attemptCount: number;
    // The claims a server shutting down handed back, which do not count.
    handedBackCount?: number | undefined;
    lastHeartbeatAt?: Date | undefined;
    runType?: AIRunType | undefined;
    projectId?: ObjectID | undefined;
    triggeredByIncidentId?: ObjectID | undefined;
    triggeredByAlertId?: ObjectID | undefined;
    followUpForAlertId?: ObjectID | undefined;
    ruleWaitMinutes?: number | undefined;
  }): Promise<"requeued" | "stale" | "noop"> {
    if (
      (run.attemptCount || 0) - (run.handedBackCount || 0) <
      MAX_INVESTIGATION_ATTEMPTS
    ) {
      const requeued: number = await AIRunService.attemptStatusTransition({
        aiRunId: run.id,
        fromStatus: AIRunStatus.Running,
        expectedAttemptCount: run.attemptCount,
        expectedLastHeartbeatAt: run.lastHeartbeatAt,
        set: {
          status: AIRunStatus.Queued,
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
          errorMessage: `Attempt ${run.attemptCount} stopped reporting progress (the server processing it may have restarted) and the run was requeued.`,
          // Due at once; its time in the queue starts again.
          retryAt: OneUptimeDate.getCurrentDate(),
        },
      });

      if (requeued > 0) {
        // The dead attempt cannot say so itself: its steps end here.
        await this.recordAttemptEnd({
          run,
          eventType: AIRunEventType.AttemptEnded,
          attemptEnd: {
            outcome: AIRunAttemptOutcome.Stalled,
            failureKind: AIRunFailureKind.ServerStopped,
            attempt: (run.attemptCount || 0) - (run.handedBackCount || 0),
            maxAttempts: MAX_INVESTIGATION_ATTEMPTS,
          },
        });
        return "requeued";
      }
    }

    const staled: number = await AIRunService.attemptStatusTransition({
      aiRunId: run.id,
      fromStatus: AIRunStatus.Running,
      expectedAttemptCount: run.attemptCount,
      expectedLastHeartbeatAt: run.lastHeartbeatAt,
      set: {
        status: AIRunStatus.Stale,
        codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
        completedAt: OneUptimeDate.getCurrentDate(),
        errorMessage:
          "The run stopped reporting progress and was marked as stale after exhausting its retry attempts. The server processing it may have restarted.",
      },
    });

    /*
     * Only the actor that WON the terminal transition may settle — a lost
     * transition means the run moved on and another actor owns settlement.
     */
    if (staled > 0) {
      await this.recordAttemptEnd({
        run,
        eventType: AIRunEventType.RunFailed,
        attemptEnd: {
          outcome: AIRunAttemptOutcome.GaveUp,
          failureKind: AIRunFailureKind.ServerStopped,
          attempt: Math.max(
            (run.attemptCount || 0) - (run.handedBackCount || 0),
            1,
          ),
          maxAttempts: Math.max(
            (run.attemptCount || 0) - (run.handedBackCount || 0),
            1,
          ),
        },
      });
      await this.handOffSettledInvestigationToRemediation(run);
      return "stale";
    }

    return "noop";
  }

  /*
   * Hand one run this server claimed back to the queue: Queued again at the
   * attempt count its claim gave it, and sent to the workers. That count is
   * a fence: this server's execution goes on until the process exits, but it
   * can no longer heartbeat, complete or fail the run — each of those is
   * guarded on Running at its attempt — and the next claim moves the count
   * on. handedBackCount records the hand-back, so failOrRequeue and
   * requeueOrMarkStale do not count the claim as a failed attempt.
   *
   * A run already handed back MAX_INVESTIGATION_HAND_BACKS times stays with
   * the server, for the stale sweep to requeue. Never throws.
   */
  private static async handBack(run: RunInFlight): Promise<void> {
    const handedBackCount: number = run.handedBackCount || 0;

    if (handedBackCount >= MAX_INVESTIGATION_HAND_BACKS) {
      logger.warn(
        `AI: not handing run ${run.id.toString()} back — it was handed back ${handedBackCount} times already; the stale sweep requeues it.`,
      );
      return;
    }

    try {
      const handedBack: number = await AIRunService.attemptStatusTransition({
        aiRunId: run.id,
        fromStatus: AIRunStatus.Running,
        expectedAttemptCount: run.attempt,
        set: {
          status: AIRunStatus.Queued,
          handedBackCount: handedBackCount + 1,
          codeFixRecommendation: AIRunCodeFixRecommendation.NotRecommended,
          errorMessage: `Attempt ${run.attempt} was handed back to the queue because the server running it shut down.`,
          // Due at once; its time in the queue starts again.
          retryAt: OneUptimeDate.getCurrentDate(),
        },
      });

      // The run moved on first (it completed, or failed): nothing to hand back.
      if (handedBack === 0) {
        return;
      }

      // The steps the attempt had open end here; the next attempt goes on.
      await this.recordAttemptEnd({
        run: { id: run.id, projectId: run.projectId },
        eventType: AIRunEventType.AttemptEnded,
        attemptEnd: {
          outcome: AIRunAttemptOutcome.HandedBack,
          failureKind: AIRunFailureKind.ServerStopped,
        },
      });

      await this.sendToWorkers({
        ...run,
        attemptCount: run.attempt,
        handedBackCount: handedBackCount + 1,
      });
    } catch (error) {
      logger.error(
        `AI: could not hand run ${run.id.toString()} back; the stale sweep requeues it: ${error}`,
      );
    }
  }

  /*
   * Say on the run's activity how an attempt ended that cannot say so
   * itself - its server is gone, or going, or it failed before the engine
   * ran it - after every event it wrote (AIRunEventService.appendEventToRun,
   * afterLastEvent). Best-effort: the run has already moved on, and the
   * dashboard reads its state from the run's status as well.
   */
  private static async recordAttemptEnd(data: {
    run: { id: ObjectID; projectId?: ObjectID | undefined };
    eventType: AIRunEventType;
    attemptEnd: AIRunAttemptEnd;
    // What the attempt failed with, kept as the engine keeps it.
    errorMessage?: string | undefined;
  }): Promise<void> {
    if (!data.run.projectId) {
      return;
    }

    try {
      await AIRunEventService.appendEventToRun({
        projectId: data.run.projectId,
        aiRunId: data.run.id,
        eventType: data.eventType,
        resultSummary: {
          attemptEnd: data.attemptEnd,
          ...(data.errorMessage
            ? {
                errorMessage: data.errorMessage.substring(
                  0,
                  MAX_ATTEMPT_ERROR_LENGTH,
                ),
              }
            : {}),
        },
        afterLastEvent: true,
      });
    } catch (error) {
      logger.error(
        `AI: could not record how attempt of run ${data.run.id.toString()} ended: ${error}`,
      );
    }
  }

  /*
   * How many times a run that is failing here was handed back. The attempt
   * fails in the server executing it, whose claim read the count with the
   * attempt count, and a hand-back — the one change to the count — takes the
   * run off Running first, so the claim's count is still the run's. 0 for an
   * attempt this server is not executing.
   */
  private static getHandedBackCount(data: {
    aiRunId: ObjectID;
    attemptCount: number;
  }): number {
    const run: RunInFlight | undefined = this.runsInFlight.get(
      data.aiRunId.toString(),
    );

    if (!run || run.attempt !== data.attemptCount) {
      return 0;
    }

    return run.handedBackCount || 0;
  }

  /*
   * Background work — insight triage, security case triage, remediation
   * plans and remediation executions — is storm-shaped (a burst of
   * detections opens a burst of cases), so a worker takes the incident and
   * alert RCAs a paged human waits for first. With a worker free, a
   * background run starts as soon as it is queued all the same.
   */
  private static isBackgroundRun(run: QueuedRunRef): boolean {
    return (
      Boolean(run.triggeredByAiInsightId) ||
      Boolean(run.triggeredBySecurityCaseId) ||
      run.runType === AIRunType.RemediationPlan ||
      run.runType === AIRunType.RemediationExecution
    );
  }

  /*
   * A run as its job carries it: plain JSON, ids as strings. projectId,
   * incidentId and alertId are names the worker's telemetry context reads,
   * so the job's spans and logs carry them.
   */
  private static toJobData(run: QueuedRunRef): JSONObject {
    return {
      aiRunId: run.id.toString(),
      projectId: run.projectId.toString(),
      attemptCount: run.attemptCount || 0,
      handedBackCount: run.handedBackCount || 0,
      runType: run.runType || null,
      incidentId: run.triggeredByIncidentId?.toString() || null,
      alertId: run.triggeredByAlertId?.toString() || null,
      aiInsightId: run.triggeredByAiInsightId?.toString() || null,
      autoRemediationSuggestionId:
        run.triggeredByAutoRemediationSuggestionId?.toString() || null,
      securityCaseId: run.triggeredBySecurityCaseId?.toString() || null,
      followUpForAlertId: run.followUpForAlertId?.toString() || null,
      ruleWaitMinutes: run.ruleWaitMinutes || null,
    };
  }

  // The run a job names (toJobData), or null when it names none.
  private static fromJobData(data: JSONObject): QueuedRunRef | null {
    const readId: (key: string) => ObjectID | undefined = (
      key: string,
    ): ObjectID | undefined => {
      const value: unknown = data[key];
      return typeof value === "string" && value
        ? new ObjectID(value)
        : undefined;
    };

    const readCount: (key: string) => number = (key: string): number => {
      const value: unknown = data[key];
      return typeof value === "number" && value > 0 ? value : 0;
    };

    const id: ObjectID | undefined = readId("aiRunId");
    const projectId: ObjectID | undefined = readId("projectId");

    if (!id || !projectId) {
      return null;
    }

    const runType: unknown = data["runType"];
    const ruleWaitMinutes: number = readCount("ruleWaitMinutes");

    return {
      id,
      projectId,
      attemptCount: readCount("attemptCount"),
      handedBackCount: readCount("handedBackCount"),
      runType: Object.values(AIRunType).includes(runType as AIRunType)
        ? (runType as AIRunType)
        : undefined,
      triggeredByIncidentId: readId("incidentId"),
      triggeredByAlertId: readId("alertId"),
      triggeredByAiInsightId: readId("aiInsightId"),
      triggeredByAutoRemediationSuggestionId: readId(
        "autoRemediationSuggestionId",
      ),
      triggeredBySecurityCaseId: readId("securityCaseId"),
      followUpForAlertId: readId("followUpForAlertId"),
      ruleWaitMinutes: ruleWaitMinutes > 0 ? ruleWaitMinutes : undefined,
    };
  }

  /*
   * Release a terminally-settled incident/alert investigation to the
   * auto-remediation rule engine (the RCA-first ordering's terminal
   * fallback for runs that expired or went stale — the happy path hands
   * off from the engine via InvestigationRequest.onSettled). Only fires
   * for Investigation runs with an incident/alert subject; remediation
   * runs and insight triage never hand off. Never throws.
   *
   * An incident's follow-up check never hands off either: its first
   * investigation already released the incident's remediation when it
   * settled, and a second release would run the rules again. Nor does a
   * run an investigation rule made wait (ruleWaitMinutes): its subject's
   * rules ran when it was created, since nothing was queued then.
   */
  private static async handOffSettledInvestigationToRemediation(run: {
    id?: ObjectID | undefined;
    runType?: AIRunType | undefined;
    projectId?: ObjectID | undefined;
    triggeredByIncidentId?: ObjectID | undefined;
    triggeredByAlertId?: ObjectID | undefined;
    followUpForAlertId?: ObjectID | undefined;
    ruleWaitMinutes?: number | undefined;
  }): Promise<void> {
    if (run.runType !== AIRunType.Investigation) {
      return;
    }

    /*
     * The alerts an alert's investigation covers (InvestigationCoverage,
     * #12350) waited for it, whatever its own alert did: released first,
     * a rule's wait or not. Lazy require, as RemediationHandoff below.
     */
    if (run.id && run.projectId && run.triggeredByAlertId) {
      try {
        const investigationCoverage: typeof import("./InvestigationCoverage").default =
          // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
          require("./InvestigationCoverage").default;

        await investigationCoverage.handOffCoveredAlerts({
          projectId: run.projectId,
          runId: run.id,
        });
      } catch (error) {
        logger.error(
          `AI: remediation hand-off of the alerts a settled investigation covers failed: ${error}`,
        );
      }
    }

    if (run.followUpForAlertId) {
      return;
    }

    if (run.ruleWaitMinutes && run.ruleWaitMinutes > 0) {
      return;
    }

    if (
      !run.projectId ||
      (!run.triggeredByIncidentId && !run.triggeredByAlertId)
    ) {
      return;
    }

    try {
      /*
       * Lazy require: RemediationHandoff imports the rule engine, which
       * imports this queue — a top-level import here would be circular at
       * module-init time (same pattern as the runner dispatch below).
       */
      const remediationHandoff: typeof import("./RemediationHandoff").default =
        // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
        require("./RemediationHandoff").default;

      await remediationHandoff.runForSettledInvestigation({
        projectId: run.projectId,
        incidentId: run.triggeredByIncidentId,
        alertId: run.triggeredByAlertId,
      });
    } catch (error) {
      logger.error(
        `AI: remediation hand-off after a settled investigation failed: ${error}`,
      );
    }
  }

  /*
   * The claim-time cost gates: the concurrency cap and the preventive-lane
   * sub-cap (only when the lane has a cap), then the lane's daily budget and
   * the project's own daily AI limits. A run failing these stays Queued —
   * the poller retries and the TTL expires what never fits. Fails cheap
   * (skip) on gate errors.
   */
  private static async passesClaimGates(run: QueuedRunRef): Promise<boolean> {
    if (run.triggeredByIncidentId && run.triggeredByAlertId) {
      logger.error(
        `AI: leaving run ${run.id.toString()} queued — a run cannot belong to both an incident and an alert.`,
      );
      return false;
    }

    /*
     * Nothing starts on a product switched off on the server (see
     * enqueue): a run queued before it was switched off waits, and the TTL
     * expires what never starts.
     */
    if (await AIRunService.getOffProductOfRun(run)) {
      logger.debug(
        `AI: leaving run ${run.id.toString()} queued — a product it works on is switched off on this server.`,
      );
      return false;
    }

    /*
     * One write-capable run per security case at a time (#10352): a run of
     * OneUptime AI working a case waits while another of the case's runs
     * is executing - the starter queues one at a time, and this holds it
     * should two ever be queued.
     */
    if (
      run.runType === AIRunType.SecurityCaseResponse &&
      run.triggeredBySecurityCaseId &&
      (await this.isSecurityCaseResponseRunning({
        projectId: run.projectId,
        securityCaseId: run.triggeredBySecurityCaseId,
        exceptRunId: run.id,
      }))
    ) {
      logger.debug(
        `AI: leaving run ${run.id.toString()} queued — OneUptime AI is already working security case ${run.triggeredBySecurityCaseId.toString()} in another run.`,
      );
      return false;
    }

    /*
     * Each subject lane owns its own concurrency pool. Insight triage and any
     * future subjectless queue work have no setting, so no cap.
     */
    let configuredConcurrencyCap: number | undefined = undefined;

    if (run.triggeredByIncidentId || run.triggeredByAlertId) {
      const project: Project | null = await ProjectService.findOneById({
        id: run.projectId,
        select: run.triggeredByIncidentId
          ? { incidentAiMaxConcurrentInvestigations: true }
          : { alertAiMaxConcurrentInvestigations: true },
        props: { isRoot: true },
      });

      configuredConcurrencyCap = run.triggeredByIncidentId
        ? project?.incidentAiMaxConcurrentInvestigations
        : project?.alertAiMaxConcurrentInvestigations;
    }

    const concurrencyCap: number | null =
      AIWorkloadLimits.getMaxConcurrentInvestigations(configuredConcurrencyCap);

    // No cap, nothing to count: the run is only held back by the budget.
    if (
      concurrencyCap !== null &&
      !(await this.hasFreeSlot(run, concurrencyCap))
    ) {
      return false;
    }

    const budget: AutonomousBudgetStatus =
      await AIService.getAutonomousDailyBudgetStatus(run.projectId, {
        incidentId: run.triggeredByIncidentId,
        alertId: run.triggeredByAlertId,
      });

    if (budget.exhausted) {
      logger.debug(
        `AI: leaving run ${run.id.toString()} queued — daily autonomous token budget exhausted.`,
      );
      return false;
    }

    // The project's own daily AI limits, over every lane (see enqueue).
    if (
      await AIService.getReachedProjectDailyLimit({ projectId: run.projectId })
    ) {
      logger.debug(
        `AI: leaving run ${run.id.toString()} queued — the project has reached its own daily AI limit.`,
      );
      return false;
    }

    return true;
  }

  /*
   * Whether the run's lane has a slot free under the cap the project set for
   * it, including the background lane's share of that cap.
   */
  private static async hasFreeSlot(
    run: QueuedRunRef,
    concurrencyCap: number,
  ): Promise<boolean> {
    const subjectLaneQuery: Query<AIRun> = this.getSubjectLaneQuery(run);

    /*
     * Investigations, remediation plans and remediation executions share
     * the cap inside their incident, alert or subjectless lane. Work in one
     * lane never consumes another lane's concurrency slots.
     */
    const runningCount: number = (
      await AIRunService.countBy({
        query: {
          projectId: run.projectId,
          runType: QueryHelper.any([
            AIRunType.Investigation,
            AIRunType.RemediationPlan,
            AIRunType.RemediationExecution,
          ]),
          status: AIRunStatus.Running,
          ...subjectLaneQuery,
        },
        props: { isRoot: true },
      })
    ).toNumber();

    if (runningCount >= concurrencyCap) {
      logger.debug(
        `AI: leaving run ${run.id.toString()} queued — ${runningCount} investigations already running (cap: ${concurrencyCap}).`,
      );
      return false;
    }

    /*
     * The background lane's sub-cap: insight triage AND remediation plans
     * may never occupy the slot(s) reserved for incident/alert RCA (see
     * INSIGHT_TRIAGE_RESERVED_SLOTS) — the RCA is what a paged human is
     * waiting for, and both background kinds are storm-shaped. The two
     * kinds share ONE combined sub-cap, so together they always leave the
     * reserved slot reachable. Floored at 1 so a project running at the
     * minimum cap of 1 still drains its background work (slower, one at a
     * time) instead of deadlocking the lane entirely — foreground work keeps
     * its priority through the lane cap check above, which a single running
     * background run cannot outlast for long (both kinds are read-only and
     * short).
     */
    if (this.isBackgroundRun(run)) {
      const backgroundCap: number = Math.max(
        1,
        concurrencyCap - INSIGHT_TRIAGE_RESERVED_SLOTS,
      );

      /*
       * Triage runs are Investigations with an insight subject; plan runs
       * are their own runType — the two counts never overlap.
       */
      const runningTriageCount: number = (
        await AIRunService.countBy({
          query: {
            projectId: run.projectId,
            runType: AIRunType.Investigation,
            status: AIRunStatus.Running,
            triggeredByAiInsightId: QueryHelper.notNull(),
            ...subjectLaneQuery,
          },
          props: { isRoot: true },
        })
      ).toNumber();

      const runningPlanCount: number = (
        await AIRunService.countBy({
          query: {
            projectId: run.projectId,
            runType: QueryHelper.any([
              AIRunType.RemediationPlan,
              AIRunType.RemediationExecution,
            ]),
            status: AIRunStatus.Running,
            ...subjectLaneQuery,
          },
          props: { isRoot: true },
        })
      ).toNumber();

      const runningBackgroundCount: number =
        runningTriageCount + runningPlanCount;

      if (runningBackgroundCount >= backgroundCap) {
        logger.debug(
          `AI: leaving background run ${run.id.toString()} queued — ${runningBackgroundCount} background runs (triage + remediation plans) already running (background lane cap: ${backgroundCap} of ${concurrencyCap}).`,
        );
        return false;
      }
    }

    return true;
  }

  /*
   * Scope queue counts to one independent lane. The concrete subject id is
   * deliberately not compared: all incidents share the incident cap, all
   * alerts share the alert cap, and subjectless work must have neither link.
   */
  private static getSubjectLaneQuery(run: {
    triggeredByIncidentId?: ObjectID | undefined;
    triggeredByAlertId?: ObjectID | undefined;
  }): Query<AIRun> {
    if (run.triggeredByIncidentId) {
      return {
        triggeredByIncidentId: QueryHelper.notNull(),
        triggeredByAlertId: QueryHelper.isNull(),
      };
    }

    if (run.triggeredByAlertId) {
      return {
        triggeredByIncidentId: QueryHelper.isNull(),
        triggeredByAlertId: QueryHelper.notNull(),
      };
    }

    return {
      triggeredByIncidentId: QueryHelper.isNull(),
      triggeredByAlertId: QueryHelper.isNull(),
    };
  }

  /*
   * The atomic claim: Queued -> Running, guarded on the attemptCount the
   * caller observed, so a stale queue snapshot can neither double-claim
   * nor reset the attempt numbering. Returns the claimed attempt number,
   * or null when another actor won.
   */
  private static async claim(run: QueuedRunRef): Promise<number | null> {
    const attempt: number = (run.attemptCount || 0) + 1;

    const claimedCount: number = await AIRunService.attemptStatusTransition({
      aiRunId: run.id,
      fromStatus: AIRunStatus.Queued,
      expectedAttemptCount: run.attemptCount || 0,
      set: {
        status: AIRunStatus.Running,
        startedAt: OneUptimeDate.getCurrentDate(),
        lastHeartbeatAt: OneUptimeDate.getCurrentDate(),
        attemptCount: attempt,
      },
    });

    if (claimedCount === 0) {
      return null;
    }

    return attempt;
  }

  // Whether another of a security case's response runs is executing now.
  public static async isSecurityCaseResponseRunning(data: {
    projectId: ObjectID;
    securityCaseId: ObjectID;
    exceptRunId?: ObjectID | undefined;
  }): Promise<boolean> {
    const running: number = (
      await AIRunService.countBy({
        query: {
          projectId: data.projectId,
          runType: AIRunType.SecurityCaseResponse,
          triggeredBySecurityCaseId: data.securityCaseId,
          status: AIRunStatus.Running,
          ...(data.exceptRunId
            ? { _id: QueryHelper.notEquals(data.exceptRunId) }
            : {}),
        },
        props: { isRoot: true },
      })
    ).toNumber();

    return running > 0;
  }

  // Route a claimed run to its subject's executor.
  private static async dispatch(
    run: QueuedRunRef,
    attempt: number,
  ): Promise<void> {
    /*
     * RemediationPlan runs also carry triggeredByIncidentId/AlertId (for
     * dashboard linkage), so the runType discriminator MUST come before the
     * subject-column routing below — otherwise a plan run would be executed
     * as an RCA investigation.
     */
    if (run.runType === AIRunType.RemediationPlan) {
      if (!run.triggeredByAutoRemediationSuggestionId) {
        await AIRunService.attemptStatusTransition({
          aiRunId: run.id,
          fromStatus: AIRunStatus.Running,
          expectedAttemptCount: attempt,
          set: {
            status: AIRunStatus.Error,
            completedAt: OneUptimeDate.getCurrentDate(),
            errorMessage:
              "Queued remediation plan has no suggestion to plan for.",
          },
        });
        return;
      }

      const remediationPlanRunner: typeof import("../Remediation/RemediationPlanRunner").default =
        // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
        require("../Remediation/RemediationPlanRunner").default;

      await remediationPlanRunner.executePlan({
        aiRunId: run.id,
        projectId: run.projectId,
        suggestionId: run.triggeredByAutoRemediationSuggestionId,
        attemptCount: attempt,
      });
      return;
    }

    /*
     * OneUptime AI working a security case (#10352). It carries the case in
     * triggeredBySecurityCaseId as its triage does, so it is routed on its
     * type before the triage below.
     */
    if (run.runType === AIRunType.SecurityCaseResponse) {
      if (!run.triggeredBySecurityCaseId) {
        await AIRunService.attemptStatusTransition({
          aiRunId: run.id,
          fromStatus: AIRunStatus.Running,
          expectedAttemptCount: attempt,
          set: {
            status: AIRunStatus.Error,
            completedAt: OneUptimeDate.getCurrentDate(),
            errorMessage:
              "Queued security case response has no case to work on.",
          },
        });
        return;
      }

      const securityCaseResponseRunner: typeof import("../Security/Response/SecurityCaseResponseRunner").default =
        // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
        require("../Security/Response/SecurityCaseResponseRunner").default;

      await securityCaseResponseRunner.executeRun({
        aiRunId: run.id,
        projectId: run.projectId,
        securityCaseId: run.triggeredBySecurityCaseId,
        attemptCount: attempt,
      });
      return;
    }

    if (run.runType === AIRunType.RemediationExecution) {
      if (!run.triggeredByAutoRemediationSuggestionId) {
        await AIRunService.attemptStatusTransition({
          aiRunId: run.id,
          fromStatus: AIRunStatus.Running,
          expectedAttemptCount: attempt,
          set: {
            status: AIRunStatus.Error,
            completedAt: OneUptimeDate.getCurrentDate(),
            errorMessage:
              "Queued remediation execution has no suggestion to work on.",
          },
        });
        return;
      }

      const remediationExecutionRunner: typeof import("../Remediation/RemediationExecutionRunner").default =
        // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
        require("../Remediation/RemediationExecutionRunner").default;

      await remediationExecutionRunner.executeRemediation({
        aiRunId: run.id,
        projectId: run.projectId,
        suggestionId: run.triggeredByAutoRemediationSuggestionId,
        attemptCount: attempt,
      });
      return;
    }

    if (run.triggeredByIncidentId) {
      /*
       * Lazy require: the runners import this queue to enqueue, so a
       * top-level import here would be circular at module-init time
       * (same pattern as DatabaseService -> AuditLogService).
       */
      const incidentRunner: typeof import("./IncidentInvestigationRunner").default =
        // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
        require("./IncidentInvestigationRunner").default;

      await incidentRunner.executeInvestigation({
        aiRunId: run.id,
        projectId: run.projectId,
        incidentId: run.triggeredByIncidentId,
        attemptCount: attempt,
        ...(run.followUpForAlertId
          ? { followUpForAlertId: run.followUpForAlertId }
          : {}),
        ...(run.ruleWaitMinutes
          ? { ruleWaitMinutes: run.ruleWaitMinutes }
          : {}),
      });
      return;
    }

    if (run.triggeredByAlertId) {
      const alertRunner: typeof import("./AlertInvestigationRunner").default =
        // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
        require("./AlertInvestigationRunner").default;

      await alertRunner.executeInvestigation({
        aiRunId: run.id,
        projectId: run.projectId,
        alertId: run.triggeredByAlertId,
        attemptCount: attempt,
        ...(run.ruleWaitMinutes
          ? { ruleWaitMinutes: run.ruleWaitMinutes }
          : {}),
      });
      return;
    }

    /*
     * A security case's triage: read-only, its report posted to the case
     * (SecurityCaseTriageRunner). Subject-bearing like insight triage, so
     * it must be routed before the subject-less fallthrough below.
     */
    if (run.triggeredBySecurityCaseId) {
      const securityCaseTriageRunner: typeof import("../Security/SecurityCaseTriageRunner").default =
        // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
        require("../Security/SecurityCaseTriageRunner").default;

      await securityCaseTriageRunner.executeTriage({
        aiRunId: run.id,
        projectId: run.projectId,
        securityCaseId: run.triggeredBySecurityCaseId,
        attemptCount: attempt,
      });
      return;
    }

    /*
     * AI-insight triage runs carry their subject in
     * triggeredByAiInsightId — they must be recognized here as
     * subject-BEARING, or the fallthrough below would fail every one of
     * them as subject-less.
     */
    if (run.triggeredByAiInsightId) {
      const insightTriageRunner: typeof import("./Insights/InsightTriageRunner").default =
        // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
        require("./Insights/InsightTriageRunner").default;

      await insightTriageRunner.executeTriage({
        aiRunId: run.id,
        projectId: run.projectId,
        sentinelInsightId: run.triggeredByAiInsightId,
        attemptCount: attempt,
      });
      return;
    }

    // A queued investigation without a subject cannot be executed.
    await AIRunService.attemptStatusTransition({
      aiRunId: run.id,
      fromStatus: AIRunStatus.Running,
      expectedAttemptCount: attempt,
      set: {
        status: AIRunStatus.Error,
        completedAt: OneUptimeDate.getCurrentDate(),
        errorMessage: "Queued investigation has no subject to investigate.",
      },
    });
  }
}
