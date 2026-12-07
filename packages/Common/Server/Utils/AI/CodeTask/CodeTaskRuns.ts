import Semaphore, { SemaphoreMutex } from "../../../Infrastructure/Semaphore";
import { DeclaredCodeChangeTaskContext } from "../../../../Utils/AiRemediation/DeclaredCodeChange";
import AIRunService from "../../../Services/AIRunService";
import QueryHelper from "../../../Types/Database/QueryHelper";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import CodeFixOnItsWay, { CodeFixProblem } from "../CodeFix/CodeFixOnItsWay";
import FixRunBudget from "../CodeFix/FixRunBudget";
import CodeTaskFixRetry from "./CodeTaskFixRetry";
import CodeTaskLive from "./CodeTaskLive";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import CodeRepository from "../../../../Models/DatabaseModels/CodeRepository";
import AIRunStatus, {
  AIRunStatusHelper,
} from "../../../../Types/AI/AIRunStatus";
import AIRunType from "../../../../Types/AI/AIRunType";
import CarriedRecords, {
  CarriedRecordIds,
} from "../../../../Types/AI/CarriedRecords";
import {
  FixRegressionFollowUpTaskContext,
  GitRevertTaskContext,
  getCodeTaskRequest,
} from "../../../../Types/AI/CodeFixTaskContext";
import CodeFixTaskType, {
  CodeFixTaskTypeHelper,
} from "../../../../Types/AI/CodeFixTaskType";
import {
  CODE_TASK_LIMITS,
  CodeTaskContextItem,
  CodeTaskRequest,
  CodeTaskState,
  CodeTaskStateUtil,
  CodeTaskTitle,
} from "../../../../Types/AI/CodeTask";
import {
  CODE_TASK_TRY_AGAIN_NOT_IN_CODE_MESSAGE,
  CODE_TASK_TRY_AGAIN_ONLY_FAILED_MESSAGE,
} from "../../../../Types/AI/CodeTaskTryAgain";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../../Types/Date";
import BadDataException from "../../../../Types/Exception/BadDataException";
import ObjectID from "../../../../Types/ObjectID";

/*
 * STARTS, CONTINUES AND STOPS CODE TASKS.
 *
 * Every turn is a Queued code-fix run of the CodeRequest recipe - or, for a
 * fix OneUptime started that is asked again, of its own recipe
 * (CodeTaskFixRetry) - written as root (runs are server-written only), for
 * a Runner to claim like any other code fix. The caller has already been
 * allowed to ask (CodeTaskAccess) and AI has been found able to work
 * (CodeTaskGate); this records the work.
 *
 * A task takes one turn at a time. A reply, or a retry, while a turn is still
 * queued or running is refused: two turns on the same branch at once would
 * push over each other. The check and the write are held together by a lock
 * on the task, so two replies sent at the same moment make one turn.
 */

export const CODE_TASK_BUSY_MESSAGE: string =
  "AI is still working on this task. Wait for it to finish, or stop it, before you reply.";

/*
 * A pull request's production review is OneUptime's, reviewed again when
 * the pull request changes or someone asks: it takes no reply.
 */
export const CODE_TASK_PRODUCTION_REVIEW_REPLY_MESSAGE: string =
  "A production review is not a conversation: it is updated when its pull request changes, or when you press Review again. To change code, ask AI in the repository.";

const REPLY_LOCK_NAMESPACE: string = "CodeTaskRuns.turn";

/*
 * A task has one turn at a time; this only bounds a stop that finds more
 * (written before turns were locked, or while Valkey was down).
 */
const MAX_ACTIVE_TURNS_TO_STOP: number = 20;

export default class CodeTaskRuns {
  // A request or a reply, as typed: not empty, and not over the limit.
  public static readMessage(raw: unknown): string {
    if (typeof raw !== "string" || raw.trim().length === 0) {
      throw new BadDataException("Write what you want AI to do.");
    }

    const message: string = raw.trim();

    if (message.length > CODE_TASK_LIMITS.maxMessageLength) {
      throw new BadDataException(
        `A request can be at most ${CODE_TASK_LIMITS.maxMessageLength} characters long. Add long text as a note instead.`,
      );
    }

    return message;
  }

  /*
   * A new task in the repository: its first turn. `baseBranch` is the
   * branch the person picked for it to start from, when it is not the
   * repository's main branch (the caller checked it is on GitHub); it is
   * kept on this turn's request, where every later turn reads it.
   */
  @CaptureSpan()
  public static async start(data: {
    projectId: ObjectID;
    userId: ObjectID;
    repository: CodeRepository;
    message: string;
    context: Array<CodeTaskContextItem>;
    baseBranch?: string | null | undefined;
    /*
     * The insight the person asked from, when they did: a problem OneUptime
     * found, whose rule asks before fixing - its pull request says why.
     */
    triggeredByAiInsightId?: ObjectID | undefined;
    /*
     * The Data Security issue the person asked from, when the task fixes
     * one (Fix with AI, DataSecurityCodeTask): its run says what it is
     * about (#10364).
     */
    triggeredByDataSecurityIssueId?: ObjectID | undefined;
    /*
     * The fix of OneUptime AI's the person asked from, when they asked for
     * the code that declares a cloud resource to make the fix's change
     * (Utils/AiRemediation/DeclaredCodeChange): the fix, and its step.
     */
    declaredCodeChange?: DeclaredCodeChangeTaskContext | undefined;
    /*
     * The incidents and alerts the task carries beside those its context
     * names (#9186): a postmortem action item's incident, which its request
     * is about. What the context names is carried whatever this says
     * (AIRunService).
     */
    carries?: CarriedRecordIds | undefined;
    /*
     * The problems the request is a fix of, when a path starts it as one: a
     * profile's slow function (ProfileFixTaskTrigger). It is written only
     * while no fix of them is on its way (CodeFixOnItsWay.createHeldTo).
     */
    holdsTo?: Array<CodeFixProblem> | undefined;
    /*
     * Subject links and metadata carried forward for Round-2 regression
     * follow-ups or Git revert PR tasks (Issue #13180).
     */
    triggeredByTelemetryExceptionId?: ObjectID | undefined;
    triggeredByIncidentId?: ObjectID | undefined;
    triggeredByAlertId?: ObjectID | undefined;
    regressionFollowUp?: FixRegressionFollowUpTaskContext | undefined;
    gitRevert?: GitRevertTaskContext | undefined;
  }): Promise<AIRun> {
    const message: string = CodeTaskRuns.readMessage(data.message);

    // Subjectless AI work: no daily fix-task limit applies (FixRunBudget).
    await FixRunBudget.assertWithinBudget(data.projectId, {});

    const request: CodeTaskRequest = { message, context: data.context };

    if (data.baseBranch) {
      request.baseBranch = data.baseBranch;
    }

    const run: AIRun = CodeTaskRuns.newTurn({
      projectId: data.projectId,
      userId: data.userId,
      codeRepositoryId: data.repository.id!,
      request,
    });

    run.title = CodeTaskTitle.fromMessage(message);

    if (data.triggeredByAiInsightId) {
      run.triggeredByAiInsightId = data.triggeredByAiInsightId;
    }

    if (data.triggeredByDataSecurityIssueId) {
      run.triggeredByDataSecurityIssueId = data.triggeredByDataSecurityIssueId;
    }

    if (data.triggeredByTelemetryExceptionId) {
      run.triggeredByTelemetryExceptionId =
        data.triggeredByTelemetryExceptionId;
    }

    if (data.triggeredByIncidentId) {
      run.triggeredByIncidentId = data.triggeredByIncidentId;
    }

    if (data.triggeredByAlertId) {
      run.triggeredByAlertId = data.triggeredByAlertId;
    }

    if (data.declaredCodeChange) {
      run.triggeredByAutoRemediationSuggestionId = new ObjectID(
        data.declaredCodeChange.suggestionId,
      );
      run.taskContext = {
        ...(run.taskContext || {}),
        declaredCodeChange: data.declaredCodeChange,
      };
    }

    if (data.regressionFollowUp) {
      run.taskContext = {
        ...(run.taskContext || {}),
        regressionFollowUp: data.regressionFollowUp,
      };
    }

    if (data.gitRevert) {
      run.taskContext = {
        ...(run.taskContext || {}),
        gitRevert: data.gitRevert,
      };
    }

    if (data.carries) {
      CarriedRecords.writeTo(run, data.carries);
    }

    return await CodeTaskRuns.createFirstTurn(run, data.holdsTo);
  }

  /*
   * A Round-2 code-fix task OneUptime starts automatically after a merged
   * AI fix PR regressed in production (Issue #13180). Nobody typed the
   * request — no userId is set — and the run preserves every subject link
   * and carried private incident/alert boundary from the original fix.
   */
  @CaptureSpan()
  public static async startForRegressionFollowUp(data: {
    projectId: ObjectID;
    repository: CodeRepository;
    message: string;
    context: Array<CodeTaskContextItem>;
    baseBranch?: string | null | undefined;
    regressionFollowUp: FixRegressionFollowUpTaskContext;
    triggeredByTelemetryExceptionId?: ObjectID | undefined;
    triggeredByAiInsightId?: ObjectID | undefined;
    triggeredByIncidentId?: ObjectID | undefined;
    triggeredByAlertId?: ObjectID | undefined;
    triggeredByDataSecurityIssueId?: ObjectID | undefined;
    carries?: CarriedRecordIds | undefined;
  }): Promise<AIRun> {
    const message: string = CodeTaskRuns.readMessage(data.message);

    // Subjectless AI work: no daily fix-task limit applies (FixRunBudget).
    await FixRunBudget.assertWithinBudget(data.projectId, {});

    const request: CodeTaskRequest = { message, context: data.context };

    if (data.baseBranch) {
      request.baseBranch = data.baseBranch;
    }

    const run: AIRun = CodeTaskRuns.newTurn({
      projectId: data.projectId,
      codeRepositoryId: data.repository.id!,
      request,
    });

    run.title = CodeTaskTitle.fromMessage(message);
    run.taskContext = {
      ...(run.taskContext || {}),
      regressionFollowUp: data.regressionFollowUp,
    };

    if (data.triggeredByTelemetryExceptionId) {
      run.triggeredByTelemetryExceptionId =
        data.triggeredByTelemetryExceptionId;
    }

    if (data.triggeredByAiInsightId) {
      run.triggeredByAiInsightId = data.triggeredByAiInsightId;
    }

    if (data.triggeredByIncidentId) {
      run.triggeredByIncidentId = data.triggeredByIncidentId;
    }

    if (data.triggeredByAlertId) {
      run.triggeredByAlertId = data.triggeredByAlertId;
    }

    if (data.triggeredByDataSecurityIssueId) {
      run.triggeredByDataSecurityIssueId = data.triggeredByDataSecurityIssueId;
    }

    if (data.carries) {
      CarriedRecords.writeTo(run, data.carries);
    }

    return await CodeTaskRuns.createFirstTurn(run, undefined);
  }

  /*
   * A task OneUptime starts on its own: a request nobody typed, written by
   * OneUptime from a problem it found in the project's telemetry - slow code
   * in a service's profiles (Types/AI/TelemetryAi) - and stamped with the
   * insight that holds that problem, so Code says what started the task and
   * its pull request says why it was opened. It is an ordinary Code task from
   * then on: a conversation anyone who may ask in the repository can reply
   * in, retry or stop, worked by the Runner the repository picks. The rules
   * that let OneUptime start it pick its LLM provider, when they do.
   */
  @CaptureSpan()
  public static async startForOneUptime(data: {
    projectId: ObjectID;
    repository: CodeRepository;
    message: string;
    context: Array<CodeTaskContextItem>;
    triggeredByAiInsightId: ObjectID;
    llmProviderId?: ObjectID | undefined;
    // The problems it is a fix of beyond its insight (start's holdsTo).
    holdsTo?: Array<CodeFixProblem> | undefined;
  }): Promise<AIRun> {
    const message: string = CodeTaskRuns.readMessage(data.message);

    // Subjectless AI work: no daily fix-task limit applies (FixRunBudget).
    await FixRunBudget.assertWithinBudget(data.projectId, {});

    const run: AIRun = CodeTaskRuns.newTurn({
      projectId: data.projectId,
      codeRepositoryId: data.repository.id!,
      request: { message, context: data.context },
    });

    run.title = CodeTaskTitle.fromMessage(message);
    run.triggeredByAiInsightId = data.triggeredByAiInsightId;

    if (data.llmProviderId) {
      run.llmProviderId = data.llmProviderId;
    }

    return await CodeTaskRuns.createFirstTurn(run, data.holdsTo);
  }

  /*
   * A task OneUptime starts on its own for a lasting declared-code / GitOps
   * pull request linked to an auto-remediation suggestion (for example when
   * GitOpsInspector flags a temporary Argo CD / Flux mutation or
   * RemediationVerifier observes controller drift via putBackAt). Nobody typed
   * the request — no userId is set — and the run carries the suggestion link
   * (triggeredByAutoRemediationSuggestionId + taskContext.declaredCodeChange)
   * so the Remediation card, Code, and private-record read filters all see it.
   */
  @CaptureSpan()
  public static async startForDeclaredCodeChange(data: {
    projectId: ObjectID;
    repository: CodeRepository;
    message: string;
    context: Array<CodeTaskContextItem>;
    declaredCodeChange: DeclaredCodeChangeTaskContext;
    llmProviderId?: ObjectID | undefined;
    carries?: CarriedRecordIds | undefined;
  }): Promise<AIRun> {
    const message: string = CodeTaskRuns.readMessage(data.message);

    // Subjectless AI work: no daily fix-task limit applies (FixRunBudget).
    await FixRunBudget.assertWithinBudget(data.projectId, {});

    const run: AIRun = CodeTaskRuns.newTurn({
      projectId: data.projectId,
      codeRepositoryId: data.repository.id!,
      request: { message, context: data.context },
    });

    run.title = CodeTaskTitle.fromMessage(message);
    run.triggeredByAutoRemediationSuggestionId = new ObjectID(
      data.declaredCodeChange.suggestionId,
    );
    run.taskContext = {
      ...(run.taskContext || {}),
      declaredCodeChange: data.declaredCodeChange,
    };

    if (data.llmProviderId) {
      run.llmProviderId = data.llmProviderId;
    }

    if (data.carries) {
      CarriedRecords.writeTo(run, data.carries);
    }

    return await CodeTaskRuns.createFirstTurn(run, undefined);
  }

  /*
   * A task OneUptime starts for a Data Security issue a security case is
   * about (#10740): a playbook's Fix the code with AI step, on a case whose
   * issue is in no group, asks Fix with AI for that issue itself. Nobody
   * typed the request - DataSecurityAiInput built it - and the run names the
   * issue and the case: the case keeps its pull request, as it keeps one the
   * step asks for an exception or a group, and Code says the case is where
   * it came from. An ordinary Code task from then on.
   */
  @CaptureSpan()
  public static async startForDataSecurityIssue(data: {
    projectId: ObjectID;
    repository: CodeRepository;
    message: string;
    triggeredByDataSecurityIssueId: ObjectID;
    triggeredBySecurityCaseId?: ObjectID | undefined;
  }): Promise<AIRun> {
    const message: string = CodeTaskRuns.readMessage(data.message);

    // Subjectless AI work: no daily fix-task limit applies (FixRunBudget).
    await FixRunBudget.assertWithinBudget(data.projectId, {});

    const run: AIRun = CodeTaskRuns.newTurn({
      projectId: data.projectId,
      codeRepositoryId: data.repository.id!,
      request: { message, context: [] },
    });

    run.title = CodeTaskTitle.fromMessage(message);
    run.triggeredByDataSecurityIssueId = data.triggeredByDataSecurityIssueId;

    if (data.triggeredBySecurityCaseId) {
      run.triggeredBySecurityCaseId = data.triggeredBySecurityCaseId;
    }

    return await CodeTaskRuns.createFirstTurn(run, undefined);
  }

  /*
   * A task's first turn, written as root - held, when a path starts it as a
   * fix of problems it names in no column, to no fix of them being on its
   * way (CodeFixOnItsWay.createHeldTo).
   */
  private static async createFirstTurn(
    run: AIRun,
    holdsTo: Array<CodeFixProblem> | undefined,
  ): Promise<AIRun> {
    const create: () => Promise<AIRun> = async (): Promise<AIRun> => {
      return await AIRunService.create({
        data: run,
        props: { isRoot: true },
      });
    };

    if (!holdsTo || holdsTo.length === 0) {
      return await create();
    }

    return await CodeFixOnItsWay.createHeldTo({
      run,
      problems: holdsTo,
      create,
    });
  }

  // A reply in the task's conversation: its next turn.
  @CaptureSpan()
  public static async reply(data: {
    projectId: ObjectID;
    userId: ObjectID;
    task: AIRun;
    message: string;
    context: Array<CodeTaskContextItem>;
  }): Promise<AIRun> {
    const message: string = CodeTaskRuns.readMessage(data.message);

    return await CodeTaskRuns.addRequestTurn({
      projectId: data.projectId,
      userId: data.userId,
      task: data.task,
      request: { message, context: data.context },
    });
  }

  /*
   * Ask again what the latest turn asked, when it failed or was stopped: a
   * new turn, so the conversation keeps the failed one. A request from
   * Code is asked in the same words; a fix OneUptime started, with the
   * context it started with, while nothing says it may already have
   * written (CodeTaskFixRetry, #6509). A task asked for on GitHub, or a
   * production review, is not asked again here.
   *
   * A latest turn that waits to be tried again by itself
   * (CodeFixAutoRetry) is started now instead: its wait ends, and the next
   * worker takes it.
   */
  @CaptureSpan()
  public static async retry(data: {
    projectId: ObjectID;
    userId: ObjectID;
    task: AIRun;
  }): Promise<AIRun> {
    const latest: AIRun = await CodeTaskRuns.getLatestTurn({
      projectId: data.projectId,
      task: data.task,
      withTaskContext: true,
    });

    if (
      latest.status === AIRunStatus.Queued &&
      latest.nextAttemptAt &&
      new Date(latest.nextAttemptAt).getTime() > Date.now()
    ) {
      await AIRunService.updateOneBy({
        query: {
          _id: latest.id!.toString(),
          projectId: data.projectId,
          status: AIRunStatus.Queued,
        },
        data: { nextAttemptAt: OneUptimeDate.getCurrentDate() } as never,
        props: { isRoot: true },
      });

      return latest;
    }

    const state: CodeTaskState = CodeTaskStateUtil.fromRun(latest);

    if (state !== CodeTaskState.Failed && state !== CodeTaskState.Stopped) {
      throw new BadDataException(CODE_TASK_TRY_AGAIN_ONLY_FAILED_MESSAGE);
    }

    // A fix OneUptime started: asked again with its own context.
    if (
      latest.id &&
      CodeFixTaskTypeHelper.isFixAskedAgain(latest.codeFixTaskType) &&
      !CodeFixTaskTypeHelper.isProductionReview(data.task.codeFixTaskType)
    ) {
      const turnId: ObjectID = latest.id;

      return await CodeTaskRuns.addTurn({
        projectId: data.projectId,
        task: data.task,
        createTurn: async (): Promise<AIRun> => {
          return await CodeTaskFixRetry.createTurn({
            projectId: data.projectId,
            userId: data.userId,
            task: data.task,
            turnId,
          });
        },
      });
    }

    const request: CodeTaskRequest | null = CodeFixTaskTypeHelper.isCodeRequest(
      latest.codeFixTaskType,
    )
      ? getCodeTaskRequest(latest.taskContext)
      : null;

    if (!request) {
      throw new BadDataException(CODE_TASK_TRY_AGAIN_NOT_IN_CODE_MESSAGE);
    }

    /*
     * The same words and context. The branch the task starts from stays on
     * its first turn, where every turn reads it.
     */
    return await CodeTaskRuns.addRequestTurn({
      projectId: data.projectId,
      userId: data.userId,
      task: data.task,
      request: { message: request.message, context: request.context },
    });
  }

  /*
   * Stop the task's turn that is queued or running. A queued one simply
   * never starts. A running one is marked stopped at once; its Runner finds
   * out at its next model call (which only a running turn may make) and
   * ends without pushing anything more - what it already pushed stays on
   * the branch. Returns how many turns were stopped.
   */
  @CaptureSpan()
  public static async stop(data: {
    projectId: ObjectID;
    task: AIRun;
    stoppedByName: string;
  }): Promise<number> {
    const [activeTask, activeReplies]: [AIRun | null, Array<AIRun>] =
      await Promise.all([
        AIRunService.findOneBy({
          query: {
            _id: data.task.id!.toString(),
            projectId: data.projectId,
            runType: AIRunType.CodeFix,
            status: QueryHelper.notIn(AIRunStatusHelper.terminalStatuses()),
          },
          select: { _id: true, status: true },
          props: { isRoot: true },
        }),
        AIRunService.findBy({
          query: {
            projectId: data.projectId,
            runType: AIRunType.CodeFix,
            codeTaskId: data.task.id!,
            status: QueryHelper.notIn(AIRunStatusHelper.terminalStatuses()),
          },
          select: { _id: true, status: true },
          limit: MAX_ACTIVE_TURNS_TO_STOP,
          skip: 0,
          props: { isRoot: true },
        }),
      ]);

    const activeTurns: Array<AIRun> = [
      ...(activeTask ? [activeTask] : []),
      ...activeReplies,
    ];

    let stopped: number = 0;

    for (const turn of activeTurns) {
      if (!turn.id || !turn.status) {
        continue;
      }

      const stoppedNow: number = await AIRunService.attemptStatusTransition({
        aiRunId: turn.id,
        fromStatus: turn.status,
        set: {
          status: AIRunStatus.Cancelled,
          completedAt: OneUptimeDate.getCurrentDate(),
          errorMessage: data.stoppedByName
            ? `Stopped by ${data.stoppedByName}.`
            : "Stopped.",
        },
      });

      if (stoppedNow > 0) {
        /*
         * Everyone else with the task open sees it stopped now, not on
         * their next look (CodeTaskLive).
         */
        await CodeTaskLive.announce({
          projectId: data.projectId,
          runId: turn.id,
          codeTaskId: turn.id.equals(data.task.id!) ? null : data.task.id!,
        });
      }

      stopped += stoppedNow;
    }

    return stopped;
  }

  // The task's latest turn: its newest reply, or the task itself.
  @CaptureSpan()
  public static async getLatestTurn(data: {
    projectId: ObjectID;
    task: AIRun;
    withTaskContext?: boolean | undefined;
  }): Promise<AIRun> {
    const latestReply: AIRun | null = await AIRunService.findOneBy({
      query: {
        projectId: data.projectId,
        runType: AIRunType.CodeFix,
        codeTaskId: data.task.id!,
      },
      select: {
        _id: true,
        status: true,
        needsUserInput: true,
        codeFixTaskType: true,
        nextAttemptAt: true,
        ...(data.withTaskContext ? { taskContext: true } : {}),
      },
      sort: { createdAt: SortOrder.Descending },
      props: { isRoot: true },
    });

    if (latestReply) {
      return latestReply;
    }

    if (data.withTaskContext && data.task.taskContext === undefined) {
      const task: AIRun | null = await AIRunService.findOneById({
        id: data.task.id!,
        select: {
          _id: true,
          status: true,
          needsUserInput: true,
          codeFixTaskType: true,
          nextAttemptAt: true,
          taskContext: true,
        },
        props: { isRoot: true },
      });

      return task || data.task;
    }

    return data.task;
  }

  // A request's next turn: a reply, or a request asked again.
  private static async addRequestTurn(data: {
    projectId: ObjectID;
    userId: ObjectID;
    task: AIRun;
    request: CodeTaskRequest;
  }): Promise<AIRun> {
    return await CodeTaskRuns.addTurn({
      projectId: data.projectId,
      task: data.task,
      createTurn: async (): Promise<AIRun> => {
        await FixRunBudget.assertWithinBudget(data.projectId, {});

        const run: AIRun = CodeTaskRuns.newTurn({
          projectId: data.projectId,
          userId: data.userId,
          codeRepositoryId: data.task.codeRepositoryId!,
          request: data.request,
        });

        run.codeTaskId = data.task.id!;

        return await AIRunService.create({
          data: run,
          props: { isRoot: true },
        });
      },
    });
  }

  /*
   * The task's next turn, made by `createTurn` while the task is held: a
   * task takes one turn at a time, so it is made only once the latest turn
   * is no longer working, and two asked the same moment make one.
   */
  private static async addTurn(data: {
    projectId: ObjectID;
    task: AIRun;
    createTurn: () => Promise<AIRun>;
  }): Promise<AIRun> {
    if (!data.task.codeRepositoryId) {
      throw new BadDataException(
        "This task is not linked to a repository, so AI cannot continue it. Start a new task from a repository in Code.",
      );
    }

    if (CodeFixTaskTypeHelper.isProductionReview(data.task.codeFixTaskType)) {
      throw new BadDataException(CODE_TASK_PRODUCTION_REVIEW_REPLY_MESSAGE);
    }

    const mutex: SemaphoreMutex | null = await CodeTaskRuns.lockTask(
      data.task.id!,
    );

    try {
      const latest: AIRun = await CodeTaskRuns.getLatestTurn({
        projectId: data.projectId,
        task: data.task,
      });

      if (!CodeTaskStateUtil.acceptsReply(CodeTaskStateUtil.fromRun(latest))) {
        throw new BadDataException(CODE_TASK_BUSY_MESSAGE);
      }

      return await data.createTurn();
    } finally {
      await CodeTaskRuns.unlockTask(mutex);
    }
  }

  // A turn asked by a person, or by OneUptime itself (no userId).
  private static newTurn(data: {
    projectId: ObjectID;
    userId?: ObjectID | undefined;
    codeRepositoryId: ObjectID;
    request: CodeTaskRequest;
  }): AIRun {
    const run: AIRun = new AIRun();
    run.projectId = data.projectId;
    run.runType = AIRunType.CodeFix;
    run.codeFixTaskType = CodeFixTaskType.CodeRequest;
    run.status = AIRunStatus.Queued;

    if (data.userId) {
      run.userId = data.userId;
    }

    run.codeRepositoryId = data.codeRepositoryId;
    run.taskContext = { request: data.request };
    return run;
  }

  /*
   * Null when the lock cannot be had (Valkey unreachable): the turn is then
   * checked and written without it, as one was before turns were locked.
   */
  private static async lockTask(
    taskId: ObjectID,
  ): Promise<SemaphoreMutex | null> {
    try {
      return await Semaphore.lock({
        key: taskId.toString(),
        namespace: REPLY_LOCK_NAMESPACE,
        lockTimeout: 15000,
      });
    } catch (error) {
      logger.error(
        `Could not lock code task ${taskId.toString()} for a new turn; going ahead without the lock: ${error}`,
      );
      return null;
    }
  }

  private static async unlockTask(mutex: SemaphoreMutex | null): Promise<void> {
    if (!mutex) {
      return;
    }

    try {
      await Semaphore.release(mutex);
    } catch (error) {
      logger.error(error);
    }
  }
}
