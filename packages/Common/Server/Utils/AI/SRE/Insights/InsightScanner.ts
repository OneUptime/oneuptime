import ObjectID from "../../../../../Types/ObjectID";
import OneUptimeDate from "../../../../../Types/Date";
import LIMIT_MAX from "../../../../../Types/Database/LimitMax";
import SortOrder from "../../../../../Types/BaseDatabase/SortOrder";
import Project from "../../../../../Models/DatabaseModels/Project";
import AIInsight from "../../../../../Models/DatabaseModels/AIInsight";
import AIInsightStatus from "../../../../../Types/AI/AIInsightStatus";
import ProjectService from "../../../../Services/ProjectService";
import AIInsightService from "../../../../Services/AIInsightService";
import InsightDetectors from "./Detectors/Index";
import InsightPriorityRanker from "./InsightPriorityRanker";
import InsightStore, { UpsertCandidatesResult } from "./InsightStore";
import InsightFixRouting, { InsightFixRoutingResult } from "./FixRouting";
import InsightTriage, { InsightTriageResult } from "./Triage";
import {
  InsightCandidate,
  InsightDetector,
  InsightLookSchedule,
  InsightScanContext,
} from "./Types";
import InsightScanSchedule, {
  InsightProjectScanLease,
  getLookKey,
  isLookOnEveryScan,
  isLookTick,
} from "./InsightScanSchedule";
import AIInsightType from "../../../../../Types/AI/AIInsightType";
import AIRunType from "../../../../../Types/AI/AIRunType";
import AIRunStatus from "../../../../../Types/AI/AIRunStatus";
import ExceptionAIClassification from "../../../../../Types/AI/ExceptionAIClassification";
import AIRunService from "../../../../Services/AIRunService";
import QueryHelper from "../../../../Types/Database/QueryHelper";
import JobDeadline from "../../../JobDeadline";
import logger from "../../../Logger";
import CaptureSpan from "../../../Telemetry/CaptureSpan";
import TelemetryAiRouting from "../../TelemetryAi/TelemetryAiRouting";
import TelemetryAiRules from "../../TelemetryAi/TelemetryAiRules";
import {
  TELEMETRY_AI_LANES,
  TELEMETRY_AI_LANE_LIST,
  TelemetryAiLane,
} from "../../../../../Types/AI/TelemetryAi";
import ServerProducts from "../../../ServerProducts/ServerProducts";
import ProductKey from "../../../../../Types/Product/ProductKey";
import AdaptiveAutonomyEvaluator, {
  DetectorEffectiveTuning,
} from "../../Outcomes/AdaptiveAutonomyEvaluator";
import InsightCorrelator from "../../../../../Utils/AI/InsightCorrelator";

/*
 * A run of the scan (Workers' AIInsight:ScanForInsights, every 15 minutes)
 * may go on this long, and its grace after (JobDeadline): within the 15
 * minutes, so one run ends before the next starts.
 */
export const INSIGHT_SCAN_TIME_LIMIT_IN_MS: number = 14 * 60 * 1000;

/*
 * A run starts no project once less than this is left of its time limit,
 * so the scans it started finish inside it.
 */
export const INSIGHT_SCAN_START_RESERVE_IN_MS: number = 2 * 60 * 1000;

/*
 * Projects scanned at once. Each scan is a few reads at a time, most of them
 * ClickHouse's, so a handful keeps up with a large server - 10,000 projects
 * at a second each go round in under an hour - while ClickHouse sees a few
 * of the scan's reads at once, never one per project.
 */
export const INSIGHT_SCAN_CONCURRENCY: number = 5;

// Projects read a page at a time, in id order.
export const INSIGHT_SCAN_PAGE_SIZE: number = 100;

// What one run knows of how far it got.
interface InsightScanRound {
  deadline: JobDeadline;
  // When the run started: what a look's clock falls back on (InsightScanSchedule).
  startedAt: Date;
  // Where the previous run stopped, if it did.
  startAfter: ObjectID | null;
  // The last project this run started, in id order.
  lastStartedProjectId: ObjectID | null;
  // The run stopped before it went round every project.
  isStopped: boolean;
}

/*
 * AI Insights — the scan orchestration (the "watch loop").
 *
 * THE RULE: no LLM here. Detectors are deterministic statistical sensors;
 * the LLM only engages per-finding AFTERWARDS through InsightTriage
 * (budgeted, read-only). The automatic fix decision happens after triage
 * completes (InsightTriageRunner → InsightFixRouting) and only for
 * insights the triage classified as code faults.
 *
 * Everything is switchable and quiet: only projects with enableAiInsights
 * on (on for new projects) are scanned, insights never page and never
 * open incidents, and every layer (project, detector, insight) fails in
 * isolation — one broken tenant or sensor must not stop the sweep.
 *
 * The telemetry products' AI sections (Types/AI/TelemetryAi) ride on the
 * same loop with switches of their own: a project with a lane's switch on
 * is scanned for that lane's problems whatever enableAiInsights says, and
 * on the lane's own tick its open problems are worked on as its AI rules
 * say (TelemetryAiRouting) - the triage, and the fix pull request. Their
 * insights are never triaged or fixed by the paths below - but for the kinds
 * a lane shares with AI Insights (new and spiking exceptions, the
 * Exceptions lane's): those are worked on below as they always were while
 * the lane's switch is off (TelemetryAiRules.getLaneWorkingOn).
 */
export default class InsightScanner {
  /*
   * One run of the scan across the projects with AI Insights or a lane on.
   * The switches ARE the gate: nothing runs for a project with all of them
   * off. Runs as root with explicit projectId scoping (monitor-worker
   * precedent), not per-user ACL. Never throws — the cron caller gets a
   * clean resolve either way.
   *
   * It goes through the projects in id order, INSIGHT_SCAN_CONCURRENCY at
   * a time, from after the last project the previous run started round to
   * it (InsightScanSchedule's cursor), and starts no project once its
   * deadline is near: a large server is gone round over several runs, each
   * project once a round, instead of the first projects every run and the
   * last ones never. A project another scan holds is left to it.
   */
  @CaptureSpan()
  public static async scanAllProjects(
    deadline: JobDeadline = JobDeadline.none(),
  ): Promise<void> {
    /*
     * No finding is looked for, nor written, while the server has AI
     * Insights switched off (#9489): its inbox's records would change.
     */
    if (await ServerProducts.getOffReasonOfServerWork(ProductKey.AIInsights)) {
      return;
    }

    const round: InsightScanRound = {
      deadline: deadline,
      startedAt: OneUptimeDate.getCurrentDate(),
      startAfter: await InsightScanSchedule.readCursor(),
      lastStartedProjectId: null,
      isStopped: false,
    };

    /*
     * After where the last run stopped to the end, then from the top up to
     * the last project it started (which it scanned): each project once.
     */
    const passes: Array<{
      afterId: ObjectID | null;
      beforeId: ObjectID | null;
    }> = round.startAfter
      ? [
          { afterId: round.startAfter, beforeId: null },
          { afterId: null, beforeId: round.startAfter },
        ]
      : [{ afterId: null, beforeId: null }];

    for (const pass of passes) {
      await this.scanPass({ ...pass, round: round });

      if (round.isStopped) {
        return;
      }
    }

    // Every project was reached: the next run starts from the top.
    await InsightScanSchedule.saveCursor(null);
  }

  /*
   * The projects after `afterId` and before `beforeId` (to the end without
   * it), a page at a time, each page's INSIGHT_SCAN_CONCURRENCY at a time.
   */
  private static async scanPass(data: {
    afterId: ObjectID | null;
    beforeId: ObjectID | null;
    round: InsightScanRound;
  }): Promise<void> {
    let afterId: ObjectID | null = data.afterId;

    for (;;) {
      if (this.isOutOfTime(data.round.deadline)) {
        await this.stopRound(data.round);
        return;
      }

      let page: Array<Project>;

      try {
        page = await this.listProjectsToScan({
          afterId: afterId,
          limit: INSIGHT_SCAN_PAGE_SIZE,
        });
      } catch (error) {
        logger.error(
          `AI Insights: failed to list the projects to scan, the next run carries on from here: ${error}`,
        );
        await this.stopRound(data.round);
        return;
      }

      /*
       * Ids compare as Postgres orders them: a uuid's canonical lowercase
       * text sorts as its bytes do.
       */
      const end: string | null = data.beforeId
        ? data.beforeId.toString()
        : null;

      const isPastEnd: (project: Project) => boolean = (
        project: Project,
      ): boolean => {
        return Boolean(end && project.id && project.id.toString() >= end);
      };

      await this.scanPage({
        projects: page.filter((project: Project): boolean => {
          return (
            Boolean(project.id) &&
            !isPastEnd(project) &&
            InsightScanner.isScanned(project)
          );
        }),
        round: data.round,
      });

      if (
        data.round.isStopped ||
        page.length < INSIGHT_SCAN_PAGE_SIZE ||
        page.some(isPastEnd)
      ) {
        return;
      }

      afterId = page[page.length - 1]!.id!;
    }
  }

  // One page's projects, a few at a time, none started once out of time.
  private static async scanPage(data: {
    projects: Array<Project>;
    round: InsightScanRound;
  }): Promise<void> {
    let next: number = 0;

    const scanNext: () => Promise<void> = async (): Promise<void> => {
      while (next < data.projects.length) {
        if (this.isOutOfTime(data.round.deadline)) {
          await this.stopRound(data.round);
          return;
        }

        const project: Project = data.projects[next]!;
        next++;

        // Started in id order: every project before it has started too.
        data.round.lastStartedProjectId = project.id!;

        await this.scanProjectInTurn(project, data.round);
      }
    };

    const scans: Array<Promise<void>> = [];

    for (
      let index: number = 0;
      index < Math.min(INSIGHT_SCAN_CONCURRENCY, data.projects.length);
      index++
    ) {
      scans.push(scanNext());
    }

    await Promise.all(scans);
  }

  // One project's scan, under its lease: a project another scan holds is left to it.
  private static async scanProjectInTurn(
    project: Project,
    round: InsightScanRound,
  ): Promise<void> {
    const projectId: ObjectID = project.id!;

    const lease: InsightProjectScanLease =
      await InsightScanSchedule.takeProjectScan(projectId);

    if (!lease.isTaken) {
      logger.debug(
        `AI Insights: project ${projectId.toString()} is being scanned already; this run leaves it.`,
      );
      return;
    }

    try {
      // Every project of the run is judged by the run's start (tickStartedAt).
      await this.scanProjectForInsights(project, round.startedAt);
    } catch (error) {
      logger.error(
        `AI Insights: scan failed for project ${projectId.toString()}: ${error}`,
      );
    } finally {
      await lease.release();
    }
  }

  // Too near the run's time limit to start another project.
  private static isOutOfTime(deadline: JobDeadline): boolean {
    if (deadline.hasPassed()) {
      return true;
    }

    const remainingMs: number | null = deadline.getRemainingMs(
      OneUptimeDate.getCurrentDate(),
    );

    return (
      remainingMs !== null && remainingMs < INSIGHT_SCAN_START_RESERVE_IN_MS
    );
  }

  /*
   * The run stops starting projects, and says where it got to at once - not
   * once the scans it started finish - so a next run that starts meanwhile
   * goes on after them.
   */
  private static async stopRound(round: InsightScanRound): Promise<void> {
    if (round.isStopped) {
      return;
    }

    round.isStopped = true;

    await InsightScanSchedule.saveCursor(
      round.lastStartedProjectId || round.startAfter,
    );
  }

  // Whether the scan has anything to do for the project: AI Insights, or a lane's insights, on.
  public static isScanned(project: Project): boolean {
    return (
      project.enableAiInsights === true ||
      TelemetryAiRules.getLanesWithInsightsOn(project).length > 0
    );
  }

  /*
   * A page of the projects, in id order, after `afterId`, with every switch
   * the scan reads. Every project is read - the scan skips the ones with
   * all of them off (isScanned): the switches have no index, and a page of
   * the table read by its primary key costs the same either way.
   */
  public static async listProjectsToScan(data: {
    afterId: ObjectID | null;
    limit: number;
  }): Promise<Array<Project>> {
    const select: Record<string, true> = {
      _id: true,
      enableInsightFixTasks: true,
      enableAi: true,
      enableAiInsights: true,
    };

    for (const lane of TELEMETRY_AI_LANE_LIST) {
      select[TELEMETRY_AI_LANES[lane].insightsSwitchColumn] = true;
      select[TELEMETRY_AI_LANES[lane].fixSwitchColumn] = true;
    }

    return await ProjectService.findBy({
      query: data.afterId ? { _id: QueryHelper.greaterThan(data.afterId) } : {},
      select: select,
      sort: { _id: SortOrder.Ascending },
      limit: data.limit,
      skip: 0,
      props: { isRoot: true },
    });
  }

  // A lane's look: once in each of its periods, from midnight UTC.
  public static getLaneLook(lane: TelemetryAiLane): InsightLookSchedule {
    return {
      everyMinutes: TELEMETRY_AI_LANES[lane].scanEveryMinutes,
      offsetMinutes: 0,
    };
  }

  /*
   * The detectors a project's scan runs: AI Insights' own while it is on,
   * and each lane's while the lane is on - a look that runs less often than
   * every scan (a lane's hourly one, Data Drift's daily one) only when it is
   * due (`isLookDue`; by the clock when not given) - each kind of finding
   * once, though AI Insights and a lane that shares its kinds (Exceptions:
   * new and spiking exceptions) both run its detector.
   */
  public static getDetectorsForProject(
    project: Project,
    now: Date,
    isLookDue: (look: InsightLookSchedule) => boolean = (
      look: InsightLookSchedule,
    ): boolean => {
      return isLookTick(look, now);
    },
  ): Array<InsightDetector> {
    const detectors: Array<InsightDetector> =
      project.enableAiInsights === true
        ? InsightDetectors.getAllDetectors()
        : [];

    for (const lane of TelemetryAiRules.getLanesWithInsightsOn(project)) {
      if (isLookDue(InsightScanner.getLaneLook(lane))) {
        detectors.push(...InsightDetectors.getTelemetryAiDetectors(lane));
      }
    }

    const types: Set<string> = new Set<string>();

    return detectors.filter((detector: InsightDetector): boolean => {
      if (detector.look && !isLookDue(detector.look)) {
        return false;
      }

      if (types.has(detector.insightType)) {
        return false;
      }

      types.add(detector.insightType);
      return true;
    });
  }

  /*
   * The looks of a project's scan that run less often than every scan - a
   * lane's while its switch is on, an AI Insights detector's while AI
   * Insights is on - each claimed for the project on its first scan of the
   * look's period (InsightScanSchedule), wherever the project sits in the
   * list. Returns whether a look is due on this scan.
   */
  private static async claimDueLooks(data: {
    project: Project;
    projectId: ObjectID;
    now: Date;
    fallbackAt: Date;
  }): Promise<(look: InsightLookSchedule) => boolean> {
    const looks: Map<string, InsightLookSchedule> = new Map<
      string,
      InsightLookSchedule
    >();

    const addLook: (look: InsightLookSchedule) => void = (
      look: InsightLookSchedule,
    ): void => {
      if (!isLookOnEveryScan(look)) {
        looks.set(getLookKey(look), look);
      }
    };

    if (data.project.enableAiInsights === true) {
      for (const detector of InsightDetectors.getAllDetectors()) {
        if (detector.look) {
          addLook(detector.look);
        }
      }
    }

    for (const lane of TelemetryAiRules.getLanesWithInsightsOn(data.project)) {
      addLook(InsightScanner.getLaneLook(lane));
    }

    const due: Set<string> = new Set<string>();

    for (const [key, look] of looks) {
      if (
        await InsightScanSchedule.claimLook({
          projectId: data.projectId,
          look: look,
          at: data.now,
          fallbackAt: data.fallbackAt,
        })
      ) {
        due.add(key);
      }
    }

    return (look: InsightLookSchedule): boolean => {
      return isLookOnEveryScan(look) || due.has(getLookKey(look));
    };
  }

  /*
   * One project's scan: self-heal any insight an earlier tick left unrouted,
   * run every registered detector (isolated — one failing sensor must not
   * blind the others), dedupe/upsert the candidates through InsightStore,
   * then route each NEWLY created insight to ActionRequired and enqueue its
   * triage (which, on a code-fault verdict, routes the fix). A look that
   * runs less often than every scan - a lane's hourly one, Metric Drift's
   * and Data Drift's daily ones - runs on the project's first scan of its
   * period. tickStartedAt is when the run this scan belongs to began (now,
   * when left out): what those looks go by without Valkey.
   */
  @CaptureSpan()
  public static async scanProjectForInsights(
    project: Project,
    tickStartedAt?: Date | undefined,
  ): Promise<void> {
    const projectId: ObjectID | undefined = project.id || undefined;

    if (!projectId) {
      return;
    }

    /*
     * The self-heal sweep runs FIRST — before the detectors — so it can only
     * ever see rows from EARLIER ticks: this tick's own new rows do not
     * exist yet and therefore cannot be routed twice.
     */
    await this.rerouteStrandedInsights({
      projectId: projectId,
      project: project,
    });

    // The tick's single clock — detectors compute all windows from it.
    const now: Date = OneUptimeDate.getCurrentDate();

    const context: InsightScanContext = {
      projectId: projectId,
      now: now,
      tickStartedAt: tickStartedAt || now,
    };

    const isLookDue: (look: InsightLookSchedule) => boolean =
      await this.claimDueLooks({
        project: project,
        projectId: projectId,
        now: now,
        fallbackAt: tickStartedAt || now,
      });

    const candidates: Array<InsightCandidate> = [];
    const detectors: Array<InsightDetector> =
      InsightScanner.getDetectorsForProject(project, now, isLookDue);

    let detectorTunings: Record<AIInsightType, DetectorEffectiveTuning> | null =
      null;

    if (detectors.length > 0) {
      try {
        detectorTunings =
          await AdaptiveAutonomyEvaluator.getAllDetectorTunings(projectId);
      } catch (error) {
        logger.debug(
          `AI Insights: adaptive detector tuning lookup failed for project ${projectId.toString()} — falling back to baseline thresholds: ${error}`,
        );
      }
    }

    for (const detector of detectors) {
      try {
        const tuning: DetectorEffectiveTuning | undefined =
          detectorTunings?.[detector.insightType];

        if (tuning?.suppressed) {
          logger.debug(
            `AI Insights: ${detector.insightType} detector suppressed by adaptive autonomy policy for project ${projectId.toString()}.`,
          );
          continue;
        }

        const hasAdaptiveOverride: boolean = Boolean(
          tuning &&
            (tuning.sensitivityMultiplier > 1 ||
              tuning.suppressedFingerprints.length > 0),
        );
        const detectorContext: InsightScanContext = hasAdaptiveOverride
          ? {
              ...context,
              sensitivityMultiplier: tuning!.sensitivityMultiplier,
              suppressedFingerprints: tuning!.suppressedFingerprints,
            }
          : context;

        const detected: Array<InsightCandidate> =
          await detector.detect(detectorContext);

        if (tuning && tuning.suppressedFingerprints.length > 0) {
          const suppressedSet: Set<string> = new Set(
            tuning.suppressedFingerprints,
          );
          candidates.push(
            ...detected.filter((candidate: InsightCandidate): boolean => {
              return !suppressedSet.has(candidate.fingerprint);
            }),
          );
        } else {
          candidates.push(...detected);
        }
      } catch (error) {
        logger.error(
          `AI Insights: ${detector.insightType} detector failed for project ${projectId.toString()} — continuing with the remaining detectors: ${error}`,
        );
      }
    }

    if (candidates.length > 0) {
      /*
       * Rank candidates by unified business & user impact priority BEFORE
       * InsightStore enforces MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN so
       * customer-blocking issues survive the cap ahead of low-impact noise
       * and carry their explainable impactPriority breakdown in evidence JSONB.
       */
      const rankedCandidates: Array<InsightCandidate> =
        await InsightPriorityRanker.rankCandidatesForScan({
          projectId: projectId,
          candidates: candidates,
          now: now,
        });

      const upsertResult: UpsertCandidatesResult =
        await InsightStore.upsertCandidates({
          projectId: projectId,
          candidates: rankedCandidates,
          now: now,
        });

      /*
       * Only NEWLY created insights are routed — refreshed rows were routed
       * on the tick that created them and their status is owned by humans
       * and the fix flow from then on. Track episode keys that already
       * dispatched a fix in this tick so at most ONE coordinated fix is ever
       * dispatched per correlated episode (#13195).
       */
      const dispatchedFixEpisodes: Set<string> = new Set<string>();

      for (const insight of upsertResult.created) {
        try {
          await this.routeNewInsight({
            insight: insight,
            project: project,
            dispatchedFixEpisodes: dispatchedFixEpisodes,
          });
        } catch (error) {
          logger.error(
            `AI Insights: routing failed for insight ${insight.id?.toString()} (project ${projectId.toString()}) — continuing with the remaining insights: ${error}`,
          );
        }
      }
    }

    /*
     * The telemetry lanes' looks, after their detectors filed this tick's
     * findings: what OneUptime AI does with each open problem, as the
     * lane's AI rules say.
     */
    for (const lane of TelemetryAiRules.getLanesWithInsightsOn(project)) {
      if (!isLookDue(InsightScanner.getLaneLook(lane))) {
        continue;
      }

      try {
        await TelemetryAiRouting.sweepLane({ project, lane, now });
      } catch (error) {
        logger.error(
          `AI Insights: the ${lane} look failed for project ${projectId.toString()} — continuing with the scan: ${error}`,
        );
      }
    }
  }

  /*
   * Self-heal for insights stranded in the defensive Detected state.
   *
   * InsightStore CREATES rows as Detected and the routing status write is a
   * SEPARATE, later write. If the pod dies in between (eviction, OOM,
   * deploy) — or that write simply fails — the row is stranded: later ticks
   * take the REFRESH path, which by contract never touches status and never
   * re-routes, so the insight would stay Detected FOREVER: never triaged,
   * never fix-routed, and its fingerprint permanently pinned (the dedupe
   * lookup would keep refreshing the dead row instead of letting a fresh,
   * routable insight be created for that finding).
   *
   * RE-ROUTING IS SAFE BY CONSTRUCTION — it cannot double-create work:
   *   - fix creation dedupes inside the creation paths (per (exception,
   *     recipe) for FixException, per trace for FixPerformance), so a row
   *     that DID get its fix run created before the pod died gets a rejected
   *     create here, which InsightFixRouting swallows into "no fix opened";
   *   - triage dedupes to one non-terminal run per insight, so a re-routed
   *     insight with a live triage run enqueues nothing;
   *   - both status writes are idempotent overwrites of the same row.
   * NEVER throws: a sweep failure must not cost the project its scan.
   */
  private static async rerouteStrandedInsights(data: {
    projectId: ObjectID;
    project: Project;
  }): Promise<void> {
    const { projectId, project } = data;

    let stranded: Array<AIInsight> = [];

    try {
      stranded = await AIInsightService.findBy({
        query: {
          projectId: projectId,
          status: AIInsightStatus.Detected,
        },
        // Exactly the fields routeNewInsight's collaborators read.
        select: {
          _id: true,
          projectId: true,
          insightType: true,
          severity: true,
          title: true,
          serviceName: true,
          telemetryServiceId: true,
          traceId: true,
          telemetryExceptionId: true,
          evidence: true,
          fixAiRunId: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });
    } catch (error) {
      logger.error(
        `AI Insights: failed to sweep unrouted (Detected) insights for project ${projectId.toString()} — continuing with the scan: ${error}`,
      );
      return;
    }

    const dispatchedFixEpisodes: Set<string> = new Set<string>();

    for (const insight of stranded) {
      try {
        await this.routeNewInsight({
          insight: insight,
          project: project,
          dispatchedFixEpisodes: dispatchedFixEpisodes,
        });
      } catch (error) {
        logger.error(
          `AI Insights: re-routing failed for stranded insight ${insight.id?.toString()} (project ${projectId.toString()}) — continuing with the remaining stranded insights: ${error}`,
        );
      }
    }

    await this.resweepUntriagedInsights({ projectId, project });
    await this.resweepUnroutedCodeFaults({ projectId, project });
  }

  /*
   * Stranded shape 2: ActionRequired insights that never got a triage
   * verdict. With triage gating the automatic fix, a triage that was
   * quiet-skipped (token budget exhausted), expired in the queue, or
   * failed would otherwise strand the insight verdict-less FOREVER — and
   * with it any automatic fix. Re-enqueueing is safe and cheap: the
   * triage enqueue dedupes to one non-terminal run per insight and
   * quiet-skips when the budget still has no headroom. Bounded two ways:
   * only insights from the last 7 days (older rows predate the verdict
   * gate or were consciously left alone), and only while fewer than 3
   * triage attempts have ended in failure (a permanently failing triage
   * must not retry every 15 minutes for a week).
   */
  private static async resweepUntriagedInsights(data: {
    projectId: ObjectID;
    project: Project;
  }): Promise<void> {
    const { projectId, project } = data;

    try {
      const untriaged: Array<AIInsight> = await AIInsightService.findBy({
        query: {
          projectId: projectId,
          // A telemetry lane's problems are triaged as its rules say.
          insightType: QueryHelper.notIn(
            TelemetryAiRules.getInsightTypesWorkedOn(project),
          ),
          status: AIInsightStatus.ActionRequired,
          triageCompletedAt: QueryHelper.isNull(),
          createdAt: QueryHelper.greaterThanEqualTo(
            OneUptimeDate.addRemoveDurationInDays(
              OneUptimeDate.getCurrentDate(),
              -7,
            ),
          ),
        },
        select: {
          _id: true,
          projectId: true,
          insightType: true,
          severity: true,
          title: true,
          serviceName: true,
          telemetryServiceId: true,
          traceId: true,
          telemetryExceptionId: true,
          occurrenceCount: true,
          firstSeenAt: true,
          lastSeenAt: true,
          evidence: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

      const prioritizedUntriaged: Array<AIInsight> =
        await InsightPriorityRanker.rankInsightsForRouting({
          projectId,
          insights: untriaged,
          now: OneUptimeDate.getCurrentDate(),
        });

      for (const insight of prioritizedUntriaged) {
        if (InsightCorrelator.isDuplicateFixSuppressed(insight.evidence)) {
          continue;
        }

        try {
          const failedTriageAttempts: number = (
            await AIRunService.countBy({
              query: {
                runType: AIRunType.Investigation,
                triggeredByAiInsightId: insight.id!,
                status: QueryHelper.any([
                  AIRunStatus.Error,
                  AIRunStatus.Cancelled,
                  AIRunStatus.Stale,
                ]),
              },
              props: { isRoot: true },
            })
          ).toNumber();

          if (failedTriageAttempts >= 3) {
            continue;
          }

          const triageResult: InsightTriageResult =
            await InsightTriage.enqueueInsightTriage({ insight: insight });

          if (triageResult.triageAiRunId) {
            await AIInsightService.updateOneById({
              id: insight.id!,
              data: {
                triageAiRunId: triageResult.triageAiRunId,
              },
              props: { isRoot: true },
            });
          }
        } catch (error) {
          logger.error(
            `AI Insights: triage re-enqueue failed for insight ${insight.id?.toString()} — continuing: ${error}`,
          );
        }
      }
    } catch (error) {
      logger.error(
        `AI Insights: failed to sweep untriaged insights for project ${projectId.toString()} — continuing with the scan: ${error}`,
      );
    }
  }

  /*
   * Stranded shape 3: a code-fault verdict was recorded but the fix was
   * never routed — the pod died between the verdict write and the fix
   * routing, or routing quiet-skipped on a transient gate (daily fix
   * budget, readiness). Re-routing is idempotent: the creation path's
   * per-(exception, recipe) dedupe and the cross-group guard refuse
   * duplicates, and the conditional status flip only moves
   * ActionRequired → FixOpened. Bounded to verdicts from the last 24
   * hours so a permanently refused group (declined by a human, capped
   * repo) does not retry forever. Latency insights are excluded — they
   * are fix-routed deterministically at scan time.
   */
  private static async resweepUnroutedCodeFaults(data: {
    projectId: ObjectID;
    project: Project;
  }): Promise<void> {
    const { projectId, project } = data;

    try {
      const unrouted: Array<AIInsight> = await AIInsightService.findBy({
        query: {
          projectId: projectId,
          // A telemetry lane's problems are fixed by the lane while its fix switch is on.
          insightType: QueryHelper.notIn(
            TelemetryAiRules.getInsightTypesFixedByLanes(project),
          ),
          status: AIInsightStatus.ActionRequired,
          classification: ExceptionAIClassification.CodeFault,
          fixAiRunId: QueryHelper.isNull(),
          triageCompletedAt: QueryHelper.greaterThanEqualTo(
            OneUptimeDate.addRemoveDurationInDays(
              OneUptimeDate.getCurrentDate(),
              -1,
            ),
          ),
        },
        select: {
          _id: true,
          projectId: true,
          insightType: true,
          severity: true,
          title: true,
          serviceName: true,
          telemetryServiceId: true,
          traceId: true,
          telemetryExceptionId: true,
          occurrenceCount: true,
          firstSeenAt: true,
          lastSeenAt: true,
          evidence: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: { isRoot: true },
      });

      const prioritizedUnrouted: Array<AIInsight> =
        await InsightPriorityRanker.rankInsightsForRouting({
          projectId,
          insights: unrouted,
          now: OneUptimeDate.getCurrentDate(),
        });

      const dispatchedFixEpisodes: Set<string> = new Set<string>();

      for (const insight of prioritizedUnrouted) {
        if (
          insight.insightType === AIInsightType.TraceLatencyRegression ||
          insight.insightType === AIInsightType.DeployRegression
        ) {
          continue;
        }

        if (InsightCorrelator.isDuplicateFixSuppressed(insight.evidence)) {
          continue;
        }

        const episodeKey: string | undefined =
          insight.evidence?.correlation?.episodeKey;

        if (episodeKey && dispatchedFixEpisodes.has(episodeKey)) {
          continue;
        }

        try {
          const fixResult: InsightFixRoutingResult =
            await InsightFixRouting.routeInsightFix({
              insight: insight,
              project: project,
            });

          if (fixResult.fixAiRunId) {
            if (episodeKey) {
              dispatchedFixEpisodes.add(episodeKey);
            }

            await AIInsightService.updateOneBy({
              query: {
                _id: insight.id!.toString(),
                status: AIInsightStatus.ActionRequired,
              },
              data: {
                status: AIInsightStatus.FixOpened,
                fixAiRunId: fixResult.fixAiRunId,
              },
              props: { isRoot: true },
            });
          }
        } catch (error) {
          logger.error(
            `AI Insights: fix re-routing failed for insight ${insight.id?.toString()} — continuing: ${error}`,
          );
        }
      }
    } catch (error) {
      logger.error(
        `AI Insights: failed to sweep unrouted code-fault insights for project ${projectId.toString()} — continuing with the scan: ${error}`,
      );
    }
  }

  /*
   * Route one insight — newly created this tick, or swept up as stranded
   * from an earlier one — out of the defensive Detected state.
   *
   * TRIAGE GATES THE FIX. The automatic fix decision no longer happens
   * here: every new insight goes to ActionRequired and gets its triage
   * enqueued; when the triage run completes with a code-fault
   * classification, InsightTriageRunner routes the fix (via
   * InsightFixRouting) and flips the insight to FixOpened. This exists
   * because roughly half of real exception insights turn out to be
   * expected user errors or intentional denials (auth, paywalls, scanner
   * probes) — opening an unreviewed fix PR for those is worse than
   * opening none: the agent's only "fix" is to weaken the check that
   * correctly fired. Fail-closed by design: no triage verdict, no
   * automatic PR. The manual "Fix with AI" button on the exception page
   * is unaffected.
   *
   * The collaborator is never-throws by contract, but it is wrapped
   * anyway: a contract breach must degrade (no triage), not leave the
   * insight stuck in Detected or fail the scan.
   */
  private static async routeNewInsight(data: {
    insight: AIInsight;
    project: Project;
    dispatchedFixEpisodes?: Set<string> | undefined;
  }): Promise<void> {
    const { insight, project, dispatchedFixEpisodes } = data;

    /*
     * A telemetry lane's problem waits, ActionRequired, for its lane's look
     * (TelemetryAiRouting), which runs later in this same tick: its AI rules
     * decide whether it is investigated and fixed - never the paths below.
     * A kind the lane shares with AI Insights is the lane's only while the
     * lane's switch is on.
     */
    if (TelemetryAiRules.getLaneWorkingOn(insight.insightType, project)) {
      await AIInsightService.updateOneById({
        id: insight.id!,
        data: {
          status: AIInsightStatus.ActionRequired,
        },
        props: { isRoot: true },
      });
      return;
    }

    const isSuppressedSibling: boolean =
      InsightCorrelator.isDuplicateFixSuppressed(insight.evidence);
    const episodeKey: string | undefined =
      insight.evidence?.correlation?.episodeKey;
    const episodeAlreadyDispatchedFix: boolean = Boolean(
      episodeKey && dispatchedFixEpisodes?.has(episodeKey),
    );

    /*
     * TraceLatencyRegression and DeployRegression keep DETERMINISTIC scan-time
     * fix routing:
     *   - TraceLatencyRegression carries SpanTreeAnalyzer's own findings (N+1,
     *     dominant span, sequential fan-out) — no LLM verdict adds signal;
     *   - DeployRegression carries measured before/after deploy telemetry and
     *     routes immediately to DeployRegressionResponder (K8s rollback
     *     proposal, one-click / opt-in auto Git revert PR, and opt-in
     *     offending PR alert comments).
     * Exception insights go through the verdict gate instead.
     * Correlated secondary siblings skip automatic fix dispatch so only ONE
     * coordinated fix is dispatched per Insight Episode (#13195).
     */
    let fixAiRunId: ObjectID | undefined = undefined;

    if (
      !isSuppressedSibling &&
      !episodeAlreadyDispatchedFix &&
      (insight.insightType === AIInsightType.TraceLatencyRegression ||
        insight.insightType === AIInsightType.DeployRegression)
    ) {
      try {
        const fixResult: InsightFixRoutingResult =
          await InsightFixRouting.routeInsightFix({
            insight: insight,
            project: project,
          });
        fixAiRunId = fixResult.fixAiRunId;

        if (
          episodeKey &&
          (fixResult.fixAiRunId || fixResult.rollbackSuggestionId)
        ) {
          dispatchedFixEpisodes?.add(episodeKey);
        }
      } catch (error) {
        logger.error(
          `AI Insights: fix routing threw for ${insight.insightType} insight ${insight.id?.toString()} (treating as no fix opened): ${error}`,
        );
      }
    } else if (isSuppressedSibling || episodeAlreadyDispatchedFix) {
      logger.debug(
        `AI Insights: skipping duplicate fix dispatch for correlated sibling insight ${insight.id?.toString()} (episode ${episodeKey || "unknown"}, primary ${insight.evidence?.correlation?.primaryFingerprint || "unknown"}).`,
      );
    }

    if (fixAiRunId) {
      await AIInsightService.updateOneById({
        id: insight.id!,
        data: {
          status: AIInsightStatus.FixOpened,
          fixAiRunId: fixAiRunId,
        },
        props: { isRoot: true },
      });
    } else {
      await AIInsightService.updateOneById({
        id: insight.id!,
        data: {
          status: AIInsightStatus.ActionRequired,
        },
        props: { isRoot: true },
      });
    }

    if (isSuppressedSibling) {
      logger.debug(
        `AI Insights: skipping duplicate triage enqueue for correlated secondary insight ${insight.id?.toString()} (episode ${episodeKey || "unknown"}, primary ${insight.evidence?.correlation?.primaryFingerprint || "unknown"}).`,
      );
      return;
    }

    let triageAiRunId: ObjectID | undefined = undefined;

    try {
      const triageResult: InsightTriageResult =
        await InsightTriage.enqueueInsightTriage({ insight: insight });
      triageAiRunId = triageResult.triageAiRunId;
    } catch (error) {
      logger.error(
        `AI Insights: triage enqueue threw for insight ${insight.id?.toString()} (continuing without triage): ${error}`,
      );
    }

    if (triageAiRunId) {
      await AIInsightService.updateOneById({
        id: insight.id!,
        data: {
          triageAiRunId: triageAiRunId,
        },
        props: { isRoot: true },
      });
    }
  }
}
