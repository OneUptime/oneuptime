import PositiveNumber from "../../Types/PositiveNumber";
import ObjectID from "../../Types/ObjectID";
import OneUptimeDate from "../../Types/Date";
import AIRunStatus from "../../Types/AI/AIRunStatus";
import AIRunType from "../../Types/AI/AIRunType";
import AIRunCodeFixRecommendation from "../../Types/AI/AIRunCodeFixRecommendation";
import AIRunHumanVerdict from "../../Types/AI/AIRunHumanVerdict";
import BadDataException from "../../Types/Exception/BadDataException";
import CodeFixTaskType, {
  CodeFixContextKind,
  CodeFixTaskTypeHelper,
} from "../../Types/AI/CodeFixTaskType";
import CodeFixTaskContext, {
  getCiFailureAutoRepairTaskContext,
  getCodeHostPullRequestTaskContext,
  getCodeTaskRequest,
  getCostOptimizationFixTaskContext,
  getGitHubTaskContext,
  getInfrastructureFixTaskContext,
  getLlmQualityFixTaskContext,
  getRumUxFixTaskContext,
  getTelemetryLeakFixTaskContext,
  getInvestigationCodeFixTaskSnapshot,
  InvestigationCodeFixTaskContext,
} from "../../Types/AI/CodeFixTaskContext";
import { CodeTaskChanges, CodeTaskOutcome } from "../../Types/AI/CodeTask";
import LlmType from "../../Types/LLM/LlmType";
import CarriedRecords, {
  CarriedRecordIds,
} from "../../Types/AI/CarriedRecords";
import SortOrder from "../../Types/BaseDatabase/SortOrder";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";
import CountBy from "../Types/Database/CountBy";
import CreateBy from "../Types/Database/CreateBy";
import CreateLimit from "../Types/Database/CreateLimit";
import FindBy from "../Types/Database/FindBy";
import { OnCreate, OnFind } from "../Types/Database/Hooks";
import DatabaseService, { ServerLogRetentionOfTable } from "./DatabaseService";
import ProjectService from "./ProjectService";
import Model from "../../Models/DatabaseModels/AIRun";
import { IsBillingEnabled } from "../EnvironmentConfig";
import {
  CLOUD_AI_HISTORY_RETENTION_IN_DAYS,
  LogRetentionKind,
} from "../../Types/Retention/LogRetention";
import { getAIRunsPurgedByAge } from "../Utils/Retention/AIHistoryRetention";
import { applyAIRunPrivacyFilter } from "../Utils/AI/AIRunPrivacyFilter";
import {
  AI_RUN_ABOUT_KEYS,
  AI_RUN_DATA_SECURITY_KEYS,
} from "../Utils/AI/AIRunOutputReadFilter";
import GlobalRunnerRepositoryTokens from "../Utils/Runner/GlobalRunnerRepositoryTokens";
import CodeFixClaimQuery, {
  CodeFixClaimQueryFacts,
  CodeFixClaimStatement,
} from "../Utils/AI/CodeFix/CodeFixClaimQuery";
import CodeFixOnItsWay from "../Utils/AI/CodeFix/CodeFixOnItsWay";
import { CodeWorker } from "../../Types/Runner/CodeRepositoryRunner";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger from "../Utils/Logger";
import ServerProducts from "../Utils/ServerProducts/ServerProducts";
import { AIRunSubject, getProductsOfAIRun } from "../../Types/AI/AIRunProducts";
import ProductSwitchedOffException from "../../Types/Exception/ProductSwitchedOffException";
import ProductKey from "../../Types/Product/ProductKey";
import { ServerProductOffReason } from "../../Types/Product/ServerProducts";
import { UpdateQueryBuilder, UpdateResult } from "typeorm";
import { QueryDeepPartialEntity } from "typeorm/query-builder/QueryPartialEntity";

/*
 * The fields a status transition may set. Primitives only — the query-builder
 * update below bypasses column transformers, so ObjectID fields must not be
 * set through this path. ObjectID-backed columns may be set via their
 * pre-transformed string form (what the transformer would have written).
 */
export interface AIRunTransitionSet {
  status: AIRunStatus;
  attemptCount?: number | undefined;
  handedBackCount?: number | undefined;
  startedAt?: Date | undefined;
  lastHeartbeatAt?: Date | undefined;
  // When a run sent back to the queue is due (AIRunRetryPolicy).
  retryAt?: Date | undefined;
  completedAt?: Date | undefined;
  errorMessage?: string | undefined;
  llmCallCount?: number | undefined;
  toolCallCount?: number | undefined;
  totalTokens?: number | undefined;
  // The model that wrote a completed run's answer, and its provider's type.
  modelName?: string | undefined;
  llmProviderType?: LlmType | undefined;
  codeFixRecommendation?: AIRunCodeFixRecommendation | undefined;
  // The claiming agent's id as a string (ObjectID.toString()) — see above.
  aiAgentId?: string | undefined;
  /*
   * The whole context, re-read and merged by the caller: TypeORM writes a
   * jsonb column by replacing it. The column has no transformer, so the
   * query-builder update stores the object as it is. For what has to be on
   * the run the moment it is terminal — see update-task-status.
   */
  taskContext?: CodeFixTaskContext | undefined;
  /*
   * What a code task's turn ended with, written in the same transition that
   * makes it Completed, so the conversation never shows a finished turn
   * without its reply (see update-task-status and CodeTaskOutcomeReader).
   * jsonb columns without a transformer: stored as they are.
   */
  taskOutcome?: CodeTaskOutcome | undefined;
  codeChanges?: CodeTaskChanges | undefined;
  needsUserInput?: boolean | undefined;
  /*
   * A code task's turn tried again by itself (CodeFixAutoRetry): how many
   * times it was, when the next attempt may start (null once a worker has
   * it) and what the attempt before failed with.
   */
  autoRetryCount?: number | undefined;
  nextAttemptAt?: Date | null | undefined;
  retryReason?: string | undefined;
}

export class Service extends DatabaseService<Model> {
  // countBy rewrites the query as onBeforeFind does: list and count run at once.
  public override supportsParallelListCount: boolean = true;

  public constructor() {
    super(Model);

    // OneUptime Cloud keeps AI history for a window of its own (#12205).
    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays(
        "createdAt",
        CLOUD_AI_HISTORY_RETENTION_IN_DAYS,
      );
    }
  }

  /*
   * A self-hosted server keeps OneUptime AI's runs - with their steps and
   * recordings - as long as its admin sets for AI history (#12205).
   */
  public override get serverLogRetention(): ServerLogRetentionOfTable {
    return {
      kind: LogRetentionKind.AIHistory,
      columnName: "createdAt",
    };
  }

  /*
   * Of the runs older than the cutoff, the purge takes only those that are
   * over, with every turn of their Code task due - none written since, none
   * with its pull request open or its fix still checked in production - and
   * not in a chat someone wrote in since (AIHistoryRetention).
   */
  public override getRowsPurgedByAge(cutoff?: Date): Query<Model> {
    return getAIRunsPurgedByAge(cutoff || OneUptimeDate.getCurrentDate());
  }

  /*
   * A genuinely atomic status transition: one conditional UPDATE whose WHERE
   * carries the expected current status (and optionally the expected
   * attemptCount / heartbeat snapshot). Returns the number of rows changed —
   * 0 means another actor won the race or refreshed the heartbeat.
   *
   * This exists because updateOneBy is SELECT-then-save: two concurrent
   * callers can both observe the precondition and both write, so it cannot
   * implement a claim. The durable investigation queue's exactly-once
   * guarantee rests on this method.
   */
  @CaptureSpan()
  public async attemptStatusTransition(data: {
    aiRunId: ObjectID;
    fromStatus: AIRunStatus;
    expectedAttemptCount?: number | undefined;
    expectedLastHeartbeatAt?: Date | undefined;
    set: AIRunTransitionSet;
  }): Promise<number> {
    /*
     * Held to what each column takes, as every raw write path must
     * (truncateStringColumnsToMaxLength): this UPDATE skips the checks a
     * service write makes. errorMessage is varchar(500), and its callers
     * pass on what others said - a Runner's report of a git failure
     * (update-task-status), an LLM provider's error - which is often
     * longer. Unclamped, Postgres refused the whole UPDATE, the run was
     * never closed, and it sat Running until the stale-run sweeper failed
     * it without saying why (issue #6144).
     */
    const set: AIRunTransitionSet = this.truncateStringColumnsToMaxLength({
      ...data.set,
    } as Record<string, unknown>) as unknown as AIRunTransitionSet;

    const queryBuilder: UpdateQueryBuilder<Model> = this.getRepository()
      .createQueryBuilder()
      .update(Model)
      .set(set as QueryDeepPartialEntity<Model>)
      .where('"_id" = :id', { id: data.aiRunId.toString() })
      .andWhere('"status" = :fromStatus', { fromStatus: data.fromStatus })
      .andWhere('"deletedAt" IS NULL');

    if (data.expectedAttemptCount !== undefined) {
      queryBuilder.andWhere('"attemptCount" = :expectedAttemptCount', {
        expectedAttemptCount: data.expectedAttemptCount,
      });
    }

    if (data.expectedLastHeartbeatAt !== undefined) {
      queryBuilder.andWhere('"lastHeartbeatAt" = :expectedLastHeartbeatAt', {
        expectedLastHeartbeatAt: data.expectedLastHeartbeatAt,
      });
    }

    const result: UpdateResult = await queryBuilder.execute();

    return result.affected || 0;
  }

  /*
   * Count one production telemetry tool call of a code-fix run, when the run
   * may still make one: a single conditional UPDATE that adds one to the
   * run's toolCallCount while the run is a Running code-fix run claimed by
   * `aiAgentId` - and, when the project set a limit of tool calls per run,
   * while the count is below it. True when the call was counted - false
   * when the run is at that limit or moved on - so two calls at the same
   * moment cannot both take the last one.
   *
   * For a code-fix run toolCallCount counts the tool calls the SERVER
   * executed for it (CodeAgentTelemetry); its file and command tools run on
   * the Runner and are not the server's to count.
   */
  @CaptureSpan()
  public async reserveCodeAgentToolCall(data: {
    aiRunId: ObjectID;
    aiAgentId: ObjectID;
    /*
     * The project's limit of tool calls per run, or null for none (the
     * default, issue #6440): the call is then counted, never refused.
     */
    maxToolCalls: number | null;
  }): Promise<boolean> {
    let update: UpdateQueryBuilder<Model> = this.getRepository()
      .createQueryBuilder()
      .update(Model)
      .set({
        toolCallCount: () => {
          return 'COALESCE("toolCallCount", 0) + 1';
        },
      } as QueryDeepPartialEntity<Model>)
      .where('"_id" = :id', { id: data.aiRunId.toString() })
      .andWhere('"runType" = :runType', { runType: AIRunType.CodeFix })
      .andWhere('"status" = :status', { status: AIRunStatus.Running })
      .andWhere('"aiAgentId" = :aiAgentId', {
        aiAgentId: data.aiAgentId.toString(),
      });

    if (data.maxToolCalls !== null) {
      update = update.andWhere('COALESCE("toolCallCount", 0) < :maxToolCalls', {
        maxToolCalls: data.maxToolCalls,
      });
    }

    const result: UpdateResult = await update
      .andWhere('"deletedAt" IS NULL')
      .execute();

    return (result.affected || 0) > 0;
  }

  /*
   * Persist the AI-written TL;DR of a completed investigation's analysis.
   * Display-only, so this is a plain conditional UPDATE rather than a claim,
   * but it is still write-once: scoped to the run, to the Completed state,
   * and to a row that has no summary yet.
   *
   * The IS NULL guard is what makes the invariant structural rather than
   * incidental. A stale attempt — one that lost the Completed CAS because the
   * sweeper falsely requeued it — is kept out today only by statement order
   * in the engine, and by then the WINNER has already written both the report
   * and its summary, so a status-only guard would happily let the loser
   * overwrite a summary that describes a different analysis. Returns the rows
   * changed; 0 means the run moved on, was removed, or is already summarized.
   */
  @CaptureSpan()
  public async setInvestigationAnalysisTldr(data: {
    aiRunId: ObjectID;
    analysisTldr: string;
  }): Promise<number> {
    const result: UpdateResult = await this.getRepository()
      .createQueryBuilder()
      .update(Model)
      .set({
        analysisTldr: data.analysisTldr,
      } as QueryDeepPartialEntity<Model>)
      .where('"_id" = :id', { id: data.aiRunId.toString() })
      .andWhere('"status" = :status', { status: AIRunStatus.Completed })
      .andWhere('"analysisTldr" IS NULL')
      .andWhere('"deletedAt" IS NULL')
      .execute();

    return result.affected || 0;
  }

  /*
   * Atomically settle the code-fix decision written as Pending by the
   * winning investigation completion transition. The recommendation and
   * immutable analysis snapshot are one database UPDATE guarded by both the
   * run id and Pending state; a stale writer can never overwrite a decision
   * another actor already settled.
   */
  @CaptureSpan()
  public async finalizeInvestigationCodeFixRecommendation(
    data:
      | {
          aiRunId: ObjectID;
          recommendation: AIRunCodeFixRecommendation.Recommended;
          taskContext: InvestigationCodeFixTaskContext;
        }
      | {
          aiRunId: ObjectID;
          recommendation: AIRunCodeFixRecommendation.NotRecommended;
        },
  ): Promise<number> {
    const result: UpdateResult = await this.getRepository()
      .createQueryBuilder()
      .update(Model)
      .set({
        codeFixRecommendation: data.recommendation,
        ...(data.recommendation === AIRunCodeFixRecommendation.Recommended
          ? { taskContext: data.taskContext }
          : {}),
      } as QueryDeepPartialEntity<Model>)
      .where('"_id" = :id', { id: data.aiRunId.toString() })
      .andWhere('"status" = :status', { status: AIRunStatus.Completed })
      .andWhere('"codeFixRecommendation" = :pending', {
        pending: AIRunCodeFixRecommendation.Pending,
      })
      .andWhere('"deletedAt" IS NULL')
      .execute();

    return result.affected || 0;
  }

  /*
   * Atomically claim the oldest Queued code-fix run for an external agent
   * worker (the /ai-agent-task/get-pending-task route). The Queued -> Running
   * transition is the same status+attemptCount-guarded CAS the investigation
   * queue uses, so concurrent agents can never receive the same run. The
   * returned run is already Running, heartbeated, and owned by the agent.
   *
   * A claimed run missing its recipe's trigger record cannot be executed —
   * it is finalized as Error and the loop moves on to the next candidate.
   * Which record that is depends on the recipe's context kind:
   * exception-based recipes need triggeredByTelemetryExceptionId,
   * ImproveInstrumentation / FixFromIncident run against the incident/alert
   * whose investigation triggered them, and FixPerformance carries its
   * trace evidence in taskContext (no subject row at all).
   */
  @CaptureSpan()
  public async claimNextQueuedCodeFixRun(data: {
    aiAgentId: ObjectID;
    /*
     * The claiming agent's project, when it is project-scoped. A Runner a
     * customer installs carries a project-scoped credential and must only
     * ever see that project's work — without this filter it would claim the
     * oldest queued run across every tenant. Left undefined only for a
     * global Runner (no projectId), which serves all projects by design.
     */
    projectId?: ObjectID | undefined;
    /*
     * Who is claiming, for the repositories' Runner choice
     * (Types/Runner/CodeRepositoryRunner): a project's Runner takes only the
     * runs of the repositories that pick it, a global Runner only those of
     * repositories that pick none (CodeFixClaimQuery).
     */
    worker: CodeWorker;
    /*
     * The recipes the claiming Runner has a handler for (its request's
     * supportedTaskTypes). Null for a Runner that does not say: it is only
     * handed the recipes every Runner has had, so a request from Code waits
     * for a Runner that can do it instead of failing in one that cannot.
     */
    supportedTaskTypes?: Array<CodeFixTaskType> | null | undefined;
    /*
     * Whether the claiming Runner pushes with a token OneUptime makes for
     * its run, and has OneUptime open its pull requests
     * (RunnerCodeFixCapability.ServerOpensPullRequests): only such a
     * global Runner takes a GitLab repository's runs where global Runners
     * never hold a connection's own token (CodeFixClaimQuery).
     */
    pushesWithRunTokens?: boolean | undefined;
  }): Promise<Model | null> {
    /*
     * No code fix is handed to an AI agent while the server has Code
     * switched off (#9489): a fix queued before it was switched off waits,
     * and is handed out once Code is on again.
     */
    if (await ServerProducts.getOffReasonOfServerWork(ProductKey.Code)) {
      return null;
    }

    const maxClaimAttempts: number = 5;

    // A null recipe is FixException (rows created before recipes existed).
    const claimableTaskTypes: Array<CodeFixTaskType> =
      data.supportedTaskTypes ||
      CodeFixTaskTypeHelper.getTaskTypesForRunnersThatDoNotSay();

    for (let attempt: number = 0; attempt < maxClaimAttempts; attempt++) {
      /*
       * The oldest run this worker may take, by the repository's Runner as
       * it is now; then read like any other, still Queued (a run another
       * worker took meanwhile is passed over).
       */
      const candidateId: string | null =
        await this.findNextClaimableCodeFixRunId({
          worker: data.worker,
          projectId: data.projectId,
          claimableTaskTypes,
          pushesWithRunTokens: data.pushesWithRunTokens,
        });

      if (!candidateId) {
        return null;
      }

      const run: Model | null = await this.findOneBy({
        query: {
          _id: candidateId,
          runType: AIRunType.CodeFix,
          status: AIRunStatus.Queued,
          ...(data.projectId ? { projectId: data.projectId } : {}),
        },
        select: {
          _id: true,
          projectId: true,
          triggeredByTelemetryExceptionId: true,
          triggeredByIncidentId: true,
          triggeredByAlertId: true,
          attemptCount: true,
          codeFixTaskType: true,
          taskContext: true,
          codeRepositoryId: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (!run || !run.id) {
        // Taken, or no longer the worker's, since the candidate was read.
        continue;
      }

      const claimedCount: number = await this.attemptStatusTransition({
        aiRunId: run.id,
        fromStatus: AIRunStatus.Queued,
        expectedAttemptCount: run.attemptCount || 0,
        set: {
          status: AIRunStatus.Running,
          startedAt: OneUptimeDate.getCurrentDate(),
          lastHeartbeatAt: OneUptimeDate.getCurrentDate(),
          attemptCount: (run.attemptCount || 0) + 1,
          aiAgentId: data.aiAgentId.toString(),
          // A turn tried again by itself waits for nothing once it is taken.
          nextAttemptAt: null,
        },
      });

      if (claimedCount === 0) {
        // Another agent won this run — try the next candidate.
        continue;
      }

      /*
       * Normalize the task recipe BEFORE the executability guard: a null
       * codeFixTaskType means FixException (rows created before task
       * recipes existed), the worker dispatches on this value, and the
       * guard below is recipe-dependent.
       */
      run.codeFixTaskType = CodeFixTaskTypeHelper.fromDatabaseValue(
        run.codeFixTaskType,
      );

      /*
       * Recipe-dependent executability guard, grouped by the recipe's
       * context kind: exception-based recipes are unexecutable without
       * their telemetry exception; recipes whose subject is an
       * incident/alert (ImproveInstrumentation, FixFromIncident)
       * legitimately carry NO exception id; and FixPerformance carries
       * neither — its trace evidence lives in taskContext. Rejecting a
       * kind for lacking another kind's record would Error every run its
       * trigger enqueues.
       */
      const contextKind: CodeFixContextKind =
        CodeFixTaskTypeHelper.getContextKind(run.codeFixTaskType);

      let missingContextMessage: string | null = null;

      if (contextKind === CodeFixContextKind.TelemetryException) {
        missingContextMessage = run.triggeredByTelemetryExceptionId
          ? null
          : "Queued code-fix run has no telemetry exception to fix.";
      } else if (contextKind === CodeFixContextKind.IncidentOrAlertSubject) {
        if (!run.triggeredByIncidentId && !run.triggeredByAlertId) {
          missingContextMessage =
            "Queued code-fix run has no incident or alert subject.";
        } else if (
          run.codeFixTaskType === CodeFixTaskType.FixFromIncident &&
          !getInvestigationCodeFixTaskSnapshot(run.taskContext)
        ) {
          /*
           * A subject alone is mutable context: a later investigation can post
           * another RootCause before the worker starts. FixFromIncident must
           * therefore carry the exact Recommended run + analysis it was
           * authorized from. Contextless legacy rows fail closed.
           */
          missingContextMessage =
            "Queued FixFromIncident run has no complete pinned investigation analysis snapshot.";
        }
      } else if (CodeFixTaskTypeHelper.isCodeRequest(run.codeFixTaskType)) {
        /*
         * A request from Code is the person's words and the repository they
         * asked in: without either there is nothing to do, and nowhere to do
         * it (the repository may have been removed from the project).
         */
        if (!getCodeTaskRequest(run.taskContext)) {
          missingContextMessage =
            "Queued request has no request in its task context.";
        } else if (!run.codeRepositoryId) {
          missingContextMessage =
            "The repository this request was made in is no longer connected to the project.";
        }
      } else if (CodeFixTaskTypeHelper.isGitHubTaskType(run.codeFixTaskType)) {
        /*
         * The GitHub recipes carry their whole world in taskContext.github:
         * which repository, which installation, and which issue OR pull
         * request. getGitHubTaskContext rejects a half-built context — one
         * missing its repository, or naming both an issue and a pull
         * request — so a run that could not decide what it is about fails
         * here rather than picking one at execution time.
         *
         * Automated CI failure repair revisions on GitLab/Forgejo pull
         * requests also run under GitHubPullRequestRevision, carrying both
         * taskContext.codeHostPullRequest and taskContext.ciFailureAutoRepair.
         */
        const hasGitHubContext: boolean = Boolean(
          getGitHubTaskContext(run.taskContext),
        );
        const hasCodeHostCiRepairContext: boolean =
          run.codeFixTaskType === CodeFixTaskType.GitHubPullRequestRevision &&
          Boolean(getCiFailureAutoRepairTaskContext(run.taskContext)) &&
          Boolean(getCodeHostPullRequestTaskContext(run.taskContext));

        missingContextMessage =
          hasGitHubContext || hasCodeHostCiRepairContext
            ? null
            : "Queued GitHub run has no complete GitHub conversation in its task context.";
      } else if (
        run.codeFixTaskType === CodeFixTaskType.FixInfrastructureCode
      ) {
        /*
         * The fix of a group of Data Security issues' cause (#10370): its
         * request and the stores it fixes, and the repository a person
         * confirmed for it - without either, nothing to do or nowhere to.
         */
        if (
          !getInfrastructureFixTaskContext(run.taskContext?.infrastructureFix)
        ) {
          missingContextMessage =
            "Queued infrastructure fix has no request in its task context.";
        } else if (!run.codeRepositoryId) {
          missingContextMessage =
            "The repository this infrastructure fix was asked in is no longer connected to the project.";
        }
      } else if (
        run.codeFixTaskType === CodeFixTaskType.FixSensitiveDataInTelemetry
      ) {
        /*
         * A service's telemetry leaks, fixed in its code (#10367): its
         * request and its leaks, and the repository they are written in -
         * without either, nothing to do or nowhere to.
         */
        if (
          !getTelemetryLeakFixTaskContext(run.taskContext?.telemetryLeakFix)
        ) {
          missingContextMessage =
            "Queued telemetry fix has no request in its task context.";
        } else if (!run.codeRepositoryId) {
          missingContextMessage =
            "The repository this telemetry fix was asked in is no longer connected to the project.";
        }
      } else if (run.codeFixTaskType === CodeFixTaskType.FixRumUx) {
        /*
         * A frontend RUM UX regression fix (#13208): carries its route,
         * selector/element, frustration/Web Vitals/funnel evidence, and
         * linked browser errors in taskContext.rumUxFix.
         */
        missingContextMessage = getRumUxFixTaskContext(
          run.taskContext?.rumUxFix,
        )
          ? null
          : "Queued RUM UX fix run has no stored RUM UX evidence in its task context.";
      } else if (run.codeFixTaskType === CodeFixTaskType.FixCostOptimization) {
        /*
         * FinOps-to-Code right-sizing PR (#13211): carries target sizing +
         * DeclaredCodeOwner hints and runs in the pinned IaC/GitOps repository.
         */
        if (
          !getCostOptimizationFixTaskContext(
            run.taskContext?.costOptimizationFix,
          )
        ) {
          missingContextMessage =
            "Queued cost optimization fix has no sizing recommendation in its task context.";
        } else if (!run.codeRepositoryId) {
          missingContextMessage =
            "The repository this cost optimization fix was asked in is no longer connected to the project.";
        }
      } else if (run.codeFixTaskType === CodeFixTaskType.FixLlmQuality) {
        /*
         * Self-improving AI app golden-eval & prompt/tool/routing fix (#13210):
         * carries privacy-redacted clustered failure signatures (never raw
         * prompts/completions/PII).
         */
        if (!getLlmQualityFixTaskContext(run.taskContext?.llmQualityFix)) {
          missingContextMessage =
            "Queued LLM quality fix has no privacy-redacted failure summary in its task context.";
        }
      } else if (
        run.codeFixTaskType === CodeFixTaskType.ImproveLogging ||
        run.codeFixTaskType === CodeFixTaskType.ImproveTracing
      ) {
        // Service-scoped instrumentation recipes carry the service instead.
        missingContextMessage = run.taskContext?.telemetryServiceId
          ? null
          : "Queued code-fix run has no telemetry service in its task context.";
      } else {
        missingContextMessage = run.taskContext?.traceId
          ? null
          : "Queued code-fix run has no trace evidence in its task context.";
      }

      if (missingContextMessage) {
        await this.attemptStatusTransition({
          aiRunId: run.id,
          fromStatus: AIRunStatus.Running,
          set: {
            status: AIRunStatus.Error,
            completedAt: OneUptimeDate.getCurrentDate(),
            errorMessage: missingContextMessage,
          },
        });
        continue;
      }

      return run;
    }

    return null;
  }

  /*
   * The claim's facts with this install's rule for global Runners and the
   * repositories whose token is their connection's own: on OneUptime Cloud
   * a global Runner takes none of their runs - a GitLab repository's only
   * while GitLab makes it a token for each run, and only a Runner that
   * pushes with one takes them (GlobalRunnerRepositoryTokens). The claim and
   * the queue count read it the same way.
   */
  public static withRepositoryTokenRule(
    facts: CodeFixClaimQueryFacts,
  ): CodeFixClaimQueryFacts {
    return {
      ...facts,
      keepsConnectionRepositoriesOff:
        GlobalRunnerRepositoryTokens.keepsConnectionTokensOffGlobalRunners(),
    };
  }

  /*
   * The id of the oldest queued code-fix run this worker may take now, or
   * null (CodeFixClaimQuery: the repository's Runner choice, read through
   * the run's repository as it is now).
   */
  @CaptureSpan()
  public async findNextClaimableCodeFixRunId(
    facts: CodeFixClaimQueryFacts,
  ): Promise<string | null> {
    const statement: CodeFixClaimStatement =
      CodeFixClaimQuery.getNextRunStatement(
        Service.withRepositoryTokenRule(facts),
      );

    const rows: Array<{ _id?: unknown }> =
      (await this.getRepository().manager.query(
        statement.sql,
        statement.parameters,
      )) as Array<{ _id?: unknown }>;

    const id: unknown = rows[0]?._id;

    return id ? String(id) : null;
  }

  /*
   * How many queued code-fix runs this worker may take now: the queue depth
   * a Runner autoscales on (get-pending-task-count), read by the same rule
   * as the claim.
   */
  @CaptureSpan()
  public async countClaimableCodeFixRuns(
    facts: CodeFixClaimQueryFacts,
  ): Promise<number> {
    // None while Code is switched off: none would be handed out (see the claim).
    if (await ServerProducts.getOffReasonOfServerWork(ProductKey.Code)) {
      return 0;
    }

    const statement: CodeFixClaimStatement =
      CodeFixClaimQuery.getCountStatement(
        Service.withRepositoryTokenRule(facts),
      );

    const rows: Array<{ count?: unknown }> =
      (await this.getRepository().manager.query(
        statement.sql,
        statement.parameters,
      )) as Array<{ count?: unknown }>;

    const count: number = Number(rows[0]?.count || 0);

    return Number.isFinite(count) ? count : 0;
  }

  /*
   * The latest CodeFix run of EACH task recipe for an exception — at most
   * one run per CodeFixTaskType, newest first (so the first element is the
   * latest run overall). Backs /telemetry-exception/get-ai-agent-task: the
   * exception page must show a FixException run and a WriteRegressionTest
   * run side by side, not just whichever was created last.
   *
   * codeFixTaskType is normalized on the returned models: legacy null rows
   * come back as FixException. A run may be a later turn of its Code task -
   * a fix asked again from Code (Try again) carries the exception and the
   * recipe too - and names its task in codeTaskId.
   */
  @CaptureSpan()
  public async getLatestCodeFixRunPerTaskType(data: {
    telemetryExceptionId: ObjectID;
  }): Promise<Array<Model>> {
    const taskTypes: Array<CodeFixTaskType> = Object.values(CodeFixTaskType);

    const latestRuns: Array<Model | null> = await Promise.all(
      taskTypes.map((taskType: CodeFixTaskType): Promise<Model | null> => {
        return this.findOneBy({
          query: {
            runType: AIRunType.CodeFix,
            triggeredByTelemetryExceptionId: data.telemetryExceptionId,
            // Null means FixException — see the class comment above.
            codeFixTaskType:
              taskType === CodeFixTaskType.FixException
                ? QueryHelper.equalToOrNull(CodeFixTaskType.FixException)
                : taskType,
          },
          select: {
            _id: true,
            status: true,
            errorMessage: true,
            createdAt: true,
            codeFixTaskType: true,
            codeTaskId: true,
          },
          sort: {
            createdAt: SortOrder.Descending,
          },
          props: {
            isRoot: true,
          },
        });
      }),
    );

    const runs: Array<Model> = latestRuns.filter(
      (run: Model | null): boolean => {
        return Boolean(run);
      },
    ) as Array<Model>;

    for (const run of runs) {
      run.codeFixTaskType = CodeFixTaskTypeHelper.fromDatabaseValue(
        run.codeFixTaskType,
      );
    }

    runs.sort((a: Model, b: Model): number => {
      return (b.createdAt?.getTime() || 0) - (a.createdAt?.getTime() || 0);
    });

    return runs;
  }

  /*
   * Measurement layer (Phase 2): record a human's one-click verdict
   * (Confirmed / Rejected) on one exact COMPLETED investigation run for an
   * incident or alert. Overwriting an existing verdict is deliberate — a
   * user may change their mind; the verdict is per-run state, not an audit
   * trail. Throws when no completed investigation exists for the subject.
   * Callers must have already access-checked the subject under the USER's
   * permissions — this method reads and writes as root (investigation runs
   * are system-authored, so the per-user privacy pin would hide them).
   */
  @CaptureSpan()
  public async applyHumanVerdictToInvestigation(data: {
    aiRunId: ObjectID;
    projectId: ObjectID;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
    verdict: AIRunHumanVerdict;
    verdictByUserId: ObjectID;
  }): Promise<{ runId: ObjectID; verdict: AIRunHumanVerdict }> {
    if (!data.incidentId && !data.alertId) {
      throw new BadDataException(
        "An incident or alert subject is required to record a verdict.",
      );
    }

    const run: Model | null = await this.findOneBy({
      query: {
        _id: data.aiRunId,
        projectId: data.projectId,
        runType: AIRunType.Investigation,
        status: AIRunStatus.Completed,
        ...(data.incidentId
          ? { triggeredByIncidentId: data.incidentId }
          : { triggeredByAlertId: data.alertId! }),
      },
      select: { _id: true },
      props: { isRoot: true },
    });

    if (!run || !run.id) {
      throw new BadDataException(
        "The selected completed AI investigation does not exist for this subject — refresh the page before recording a verdict.",
      );
    }

    await this.updateOneById({
      id: run.id,
      data: {
        humanVerdict: data.verdict,
        humanVerdictAt: OneUptimeDate.getCurrentDate(),
        humanVerdictByUserId: data.verdictByUserId,
      },
      props: { isRoot: true },
    });

    return { runId: run.id, verdict: data.verdict };
  }

  /*
   * ONEUPTIME AI STARTS NOTHING ON A PRODUCT SWITCHED OFF ON THE SERVER
   * (#9489).
   *
   * Every run - an investigation, a fix, a code fix, a conversation - is
   * created here, as the server, whoever asked for it: a person's route, a
   * create hook, a job, a GitHub event. A run that works on a product the
   * server has switched off (Types/AI/AIRunProducts: its incident's or
   * alert's, Code for a code fix, AI Chat for a conversation, Runbooks for a
   * runbook pick) is refused before anything is written, with what happened
   * and who can switch it on: a switched-off product's data does not change,
   * not even by OneUptime AI. A route says so first, and the investigation
   * queue quietly starts nothing; this holds whoever comes here.
   */
  public async getOffProductOfRun(run: AIRunSubject): Promise<{
    product: ProductKey;
    reason: ServerProductOffReason;
  } | null> {
    return await ServerProducts.getFirstOffOfServerWork(
      getProductsOfAIRun(run),
    );
  }

  public async assertProductsAreOn(run: AIRunSubject): Promise<void> {
    const off: {
      product: ProductKey;
      reason: ServerProductOffReason;
    } | null = await this.getOffProductOfRun(run);

    if (off) {
      throw new ProductSwitchedOffException(off);
    }
  }

  /*
   * Stamp CodeFix runs with the project's next task number, so every AI task
   * has the short human-citable handle "#42" that incidents and alerts have.
   *
   * CodeFix only, on purpose: chat turns and investigations share this table
   * but are not tasks, and numbering them would advance the counter on every
   * Ask-AI message — a repository's tasks in Code would then read #7,
   * #31, #244.
   *
   * Best-effort. The counter needs Redis (Semaphore) and a second write; a
   * blip there must not lose a fix run, because the number is a display
   * convenience and the run itself is the work. On failure the run is created
   * with a null taskNumber, which the list renders as "-" and the detail page
   * hides — the run stays fully usable, just uncitable.
   *
   * A reply in a code task's conversation (codeTaskId set) is a turn of a
   * task that already has its number, so it takes none.
   */
  protected override async onBeforeCreate(
    createBy: CreateBy<Model>,
  ): Promise<OnCreate<Model>> {
    const projectId: ObjectID | undefined =
      createBy.data.projectId || createBy.props.tenantId || undefined;

    // Not on a product switched off on the server (see the helper).
    await this.assertProductsAreOn(createBy.data);

    await this.carryWhatTheTurnCarries(createBy.data);

    if (
      createBy.data.runType === AIRunType.CodeFix &&
      projectId &&
      !createBy.data.codeTaskId
    ) {
      try {
        createBy.data.taskNumber =
          await ProjectService.incrementAndGetAIRunCounter(projectId);
      } catch (error) {
        logger.error(
          `Could not allocate a task number for a code-fix run in project ${projectId.toString()}; creating it unnumbered: ${error}`,
        );
      }
    }

    return { createBy, carryForward: null };
  }

  /*
   * One fix at a time of the same problem (CodeFixOnItsWay, #9882): a fix's
   * run - a task's first turn, or a fix asked again - is written only while
   * no fix of the exception, incident, alert, insight, trace or service it
   * is a fix of is queued or running, a reply in Code included. Decided
   * with the INSERT, in its transaction, under the project's lock, so two
   * fixes asked at once cannot both be written; every path that creates a
   * fix asks the same rule first, in its own words. Asked of every create,
   * one that skips its hooks too. A reply, a request, a chat or an
   * investigation is a fix of nothing: null.
   */
  protected override async getCreateLimit(
    createBy: CreateBy<Model>,
  ): Promise<CreateLimit | null> {
    return CodeFixOnItsWay.getCreateLimit(createBy.data);
  }

  /*
   * WHAT A TURN CARRIES, AND ITS TASK WITH IT (#9186).
   *
   * A turn of a Code task carries the incidents and alerts its request names
   * as context, beside any its caller said it carries (a postmortem action
   * item's incident): written on the run as it is created, so no moment has
   * it without them. A task carries what every one of its turns carries - a
   * task is one conversation, and every turn shows what was added to it -
   * so a reply's are added to its task first: the task, its other turns and
   * its pull request are then read only by those who may read them
   * (AIRunOutputReadFilter). Added, never replaced, in one statement, so two
   * replies at once lose nothing; an id the task carries already is not
   * added again.
   */
  private async carryWhatTheTurnCarries(run: Model): Promise<void> {
    const carried: CarriedRecordIds = CarriedRecords.merge(
      CarriedRecords.ofRow(run),
      CarriedRecords.ofTaskContext(run.taskContext),
    );

    CarriedRecords.writeTo(run, carried);

    if (!run.codeTaskId || CarriedRecords.isNone(carried)) {
      return;
    }

    const task: Model | null = await this.findOneById({
      id: run.codeTaskId,
      select: {
        _id: true,
        carriedIncidentIds: true,
        carriedAlertIds: true,
      },
      props: { isRoot: true },
    });

    if (!task) {
      // A reply to no task is refused by its caller; it carries its own.
      return;
    }

    await this.addCarriedRecords({
      runId: run.codeTaskId,
      records: CarriedRecords.without(carried, CarriedRecords.ofRow(task)),
    });
  }

  /*
   * Adds records to what a run carries (#9186): appended to its lists in one
   * UPDATE, so a write beside it loses nothing. A record listed twice is
   * read as once.
   */
  @CaptureSpan()
  public async addCarriedRecords(data: {
    runId: ObjectID;
    records: CarriedRecordIds;
  }): Promise<void> {
    if (CarriedRecords.isNone(data.records)) {
      return;
    }

    const set: Record<string, () => string> = {};
    const parameters: Record<string, string> = {};

    if (data.records.incidentIds.length > 0) {
      set["carriedIncidentIds"] = (): string => {
        return `COALESCE("carriedIncidentIds", CAST('[]' AS jsonb)) || CAST(:carriedIncidentIds AS jsonb)`;
      };
      parameters["carriedIncidentIds"] = JSON.stringify(
        data.records.incidentIds,
      );
    }

    if (data.records.alertIds.length > 0) {
      set["carriedAlertIds"] = (): string => {
        return `COALESCE("carriedAlertIds", CAST('[]' AS jsonb)) || CAST(:carriedAlertIds AS jsonb)`;
      };
      parameters["carriedAlertIds"] = JSON.stringify(data.records.alertIds);
    }

    await this.getRepository()
      .createQueryBuilder()
      .update(Model)
      .set(set as QueryDeepPartialEntity<Model>)
      .where('"_id" = :id', { id: data.runId.toString() })
      .setParameters(parameters)
      .execute();
  }

  /*
   * Adds an alert to those an alert's investigation covers (#12350,
   * Utils/AI/SRE/InvestigationCoverage), in one conditional UPDATE: only
   * while the run is a Queued or Running investigation of another alert of
   * the project, the alert is not on its list yet, and the list is shorter
   * than `maxCoveredAlerts`. True when the alert was added.
   *
   * The run's terminal transitions (attemptStatusTransition) are
   * conditional UPDATEs of the same row, so the two take turns on its
   * lock: either the alert is added before the run settles, and whoever
   * settles it reads the alert on its list, or the run has settled and
   * the alert is not added at all.
   */
  @CaptureSpan()
  public async coverAlert(data: {
    runId: ObjectID;
    projectId: ObjectID;
    alertId: ObjectID;
    maxCoveredAlerts: number;
  }): Promise<boolean> {
    const result: UpdateResult = await this.getRepository()
      .createQueryBuilder()
      .update(Model)
      .set({
        coveredAlertIds: (): string => {
          return `COALESCE("coveredAlertIds", CAST('[]' AS jsonb)) || CAST(:coveredAlertIds AS jsonb)`;
        },
      } as QueryDeepPartialEntity<Model>)
      .where('"_id" = :id', { id: data.runId.toString() })
      .andWhere('"projectId" = :projectId', {
        projectId: data.projectId.toString(),
      })
      .andWhere('"runType" = :runType', { runType: AIRunType.Investigation })
      .andWhere('"status" IN (:...coverableStatuses)', {
        coverableStatuses: [AIRunStatus.Queued, AIRunStatus.Running],
      })
      .andWhere('"triggeredByAlertId" IS NOT NULL')
      .andWhere('"triggeredByAlertId" <> :alertId', {
        alertId: data.alertId.toString(),
      })
      .andWhere('"deletedAt" IS NULL')
      .andWhere(
        'COALESCE(jsonb_array_length("coveredAlertIds"), 0) < :maxCoveredAlerts',
        { maxCoveredAlerts: data.maxCoveredAlerts },
      )
      .andWhere(
        `NOT (COALESCE("coveredAlertIds", CAST('[]' AS jsonb)) @> CAST(:coveredAlertIds AS jsonb))`,
      )
      .setParameters({
        coveredAlertIds: JSON.stringify([data.alertId.toString()]),
      })
      .execute();

    return (result.affected || 0) > 0;
  }

  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    findBy.query = applyAIRunPrivacyFilter(findBy.query, findBy.props);
    return { findBy, carryForward: null };
  }

  /*
   * The read hook keeps a chat or investigation run to who started it: a
   * condition on the run's type that reads its user (AIRunPrivacyFilter);
   * and a run about a private incident or alert - by its own keys, its fix,
   * or the task it is a turn of - to those who see that record
   * (AIRunOutputReadFilter.applyToRunRow, #9165). See DatabaseService.
   */
  public override getColumnsReadHooksNarrowBy(): Array<string> {
    return [
      "runType",
      "userId",
      ...AI_RUN_ABOUT_KEYS,
      ...AI_RUN_DATA_SECURITY_KEYS,
    ];
  }

  /*
   * countBy MUST repeat the filter. DatabaseService has no onBeforeCount hook
   * (only onCountSuccess / onCountError), and BaseAPI.getList issues findBy
   * and countBy with the SAME client query, so filtering in onBeforeFind alone
   * would return a correctly-scoped list beside an unscoped project-wide
   * count on every page. IncidentService repeats it for the same reason.
   */
  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<Model>,
  ): Promise<PositiveNumber> {
    countBy.query = applyAIRunPrivacyFilter(countBy.query, countBy.props);
    return super.countBy(countBy);
  }
}

export default new Service();
