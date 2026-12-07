import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import AIAgentTaskPullRequestService from "../../../Services/AIAgentTaskPullRequestService";
import AIRunEventService from "../../../Services/AIRunEventService";
import AIRunService from "../../../Services/AIRunService";
import TelemetryExceptionService from "../../../Services/TelemetryExceptionService";
import AIRunEventType from "../../../../Types/AI/AIRunEventType";
import CodeFixTaskType, {
  CodeFixTaskTypeHelper,
} from "../../../../Types/AI/CodeFixTaskType";
import FixProductionCheck from "../../../../Types/AI/FixProductionCheck";
import FixPullRequestCiStatus, {
  FixPullRequestCiCheckRunCounts,
  FixPullRequestCiStatusHelper,
} from "../../../../Types/AI/FixPullRequestCiStatus";
import PullRequestState from "../../../../Types/CodeRepository/PullRequestState";
import OneUptimeDate from "../../../../Types/Date";
import LogSeverity from "../../../../Types/Log/LogSeverity";
import ObjectID from "../../../../Types/ObjectID";
import PostmortemActionItemCodeTasks from "../../Incident/PostmortemActionItemCodeTasks";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import FixProductionCheckPicker from "./FixProductionCheckPicker";
import { FixMergedFields, fieldsWhenMerged } from "./FixProductionVerdict";

// A pull request's CI, as its host reported it: the conclusion and the counts.
export interface FixPullRequestCiRead extends FixPullRequestCiCheckRunCounts {
  conclusion: FixPullRequestCiStatus;
}

/*
 * What OneUptime read about one of its AI agent's pull requests on its host
 * - its state, its merge commit once merged, the CI on its head - written to
 * its row, with what follows from it: a merged exception fix resolves the
 * exception, a declined one pauses its automatic fixes, a merged postmortem
 * action item is done, and the run's trail notes a CI change.
 *
 * Two readers: AIAgent:SyncPullRequestStates, which asks each open pull
 * request's host, and GitHub's pull request webhook, which says the moment a
 * pull request on GitHub is merged or closed (#12368). Both write the same
 * thing the same way, here.
 */
export default class FixPullRequestRead {
  /*
   * Write what was read: its state when no longer open, the merge fields
   * once merged, its CI when it changed, and when the sweep should read it
   * again (nextSyncAt). Then what follows from a new state or CI.
   * Throws when the row cannot be written; what follows is best effort.
   */
  @CaptureSpan()
  public static async record(data: {
    pullRequest: AIAgentTaskPullRequest;
    state: PullRequestState;
    mergeCommitSha?: string | undefined;
    mergedAt?: Date | undefined;
    ci: FixPullRequestCiRead | null;
    // When the sweep reads it again; left as it is when not given.
    nextReadAt?: Date | undefined;
    // "acme/api#7", for the logs.
    label: string;
    taskTypeByRunId: Map<string, CodeFixTaskType>;
  }): Promise<void> {
    const pullRequest: AIAgentTaskPullRequest = data.pullRequest;

    const updateData: {
      pullRequestState?: PullRequestState;
      ciStatus?: FixPullRequestCiStatus;
      ciStatusAt?: Date;
      nextSyncAt?: Date;
    } & Partial<FixMergedFields> = {};

    if (data.state !== PullRequestState.Open) {
      updateData.pullRequestState = data.state;
    }

    /*
     * Merged is not fixed: a fix whose effect production shows - an
     * exception's, a slow operation's, an incident's root cause, a
     * telemetry improvement - is watched in production from here on
     * (FixProductionVerifier), with the check its recipe calls for, which
     * needs the commit it was merged as.
     */
    if (data.state === PullRequestState.Merged) {
      const productionCheck: FixProductionCheck | null = pullRequest.aiRunId
        ? await FixPullRequestRead.getProductionCheckForRun(
            pullRequest.aiRunId,
            data.taskTypeByRunId,
          )
        : pullRequest.productionBaseline?.externalWatch?.productionCheck ||
          pullRequest.productionCheck ||
          null;

      Object.assign(
        updateData,
        fieldsWhenMerged({
          mergeCommitSha: data.mergeCommitSha,
          mergedAt: data.mergedAt,
          productionCheck,
          now: OneUptimeDate.getCurrentDate(),
        }),
      );
    }

    let ciChangeMessage: string | null = null;

    if (data.ci) {
      let ciStatus: FixPullRequestCiStatus = data.ci.conclusion;

      /*
       * SHOULD-FAIL rule: on a WriteRegressionTest run a RED conclusion is
       * the desired signal. The recipe is looked up only when it matters
       * (Red) - a pull request without a run keeps Red.
       */
      if (ciStatus === FixPullRequestCiStatus.Red && pullRequest.aiRunId) {
        ciStatus = FixPullRequestCiStatusHelper.applyTaskType({
          conclusion: ciStatus,
          taskType: await FixPullRequestRead.getTaskTypeForRun(
            pullRequest.aiRunId,
            data.taskTypeByRunId,
          ),
        });
      }

      if (ciStatus !== pullRequest.ciStatus) {
        updateData.ciStatus = ciStatus;
        updateData.ciStatusAt = OneUptimeDate.getCurrentDate();
        ciChangeMessage = FixPullRequestCiStatusHelper.describeForProgressLog({
          ciStatus: ciStatus,
          counts: data.ci,
        });
      }
    }

    if (data.nextReadAt) {
      updateData.nextSyncAt = data.nextReadAt;
    }

    if (Object.keys(updateData).length === 0) {
      return;
    }

    await AIAgentTaskPullRequestService.updateOneById({
      id: pullRequest.id!,
      data: updateData,
      props: {
        isRoot: true,
      },
    });

    if (updateData.pullRequestState) {
      logger.info(`AI agent pull request ${data.label} is now ${data.state}`, {
        service: "workers",
      });

      if (pullRequest.aiRunId) {
        await FixPullRequestRead.applyExceptionFeedbackForStateChange({
          newState: updateData.pullRequestState,
          aiRunId: pullRequest.aiRunId,
        });

        // A postmortem's action item whose pull request merged is done.
        if (updateData.pullRequestState === PullRequestState.Merged) {
          await PostmortemActionItemCodeTasks.onPullRequestMerged({
            aiRunId: pullRequest.aiRunId,
            pullRequestNumber: pullRequest.pullRequestNumber,
          });
        }
      }
    }

    /*
     * Annotate the run's glass-box trail with the CI conclusion - best
     * effort (appendEventToRun swallows its own failures), and only for
     * pull requests that carry a run link.
     */
    if (ciChangeMessage && pullRequest.aiRunId && pullRequest.projectId) {
      await AIRunEventService.appendEventToRun({
        projectId: pullRequest.projectId,
        aiRunId: pullRequest.aiRunId,
        eventType: AIRunEventType.ProgressLog,
        resultSummary: {
          message: ciChangeMessage,
          severity: LogSeverity.Information,
        },
      });

      logger.info(`AI agent pull request ${data.label}: ${ciChangeMessage}`, {
        service: "workers",
      });
    }
  }

  /*
   * Close the feedback loop between pull request outcomes and the exception
   * lifecycle (FixException recipe only - declining or merging a
   * regression-test pull request says nothing about whether the FIX was
   * wanted):
   *
   * - MERGED: the fix landed - auto-resolve the exception group. The ingest
   *   upsert un-resolves on any new occurrence, so a fix that did not
   *   actually work surfaces again by itself (free regression detection).
   * - CLOSED unmerged: the strongest "this AI fix was not wanted" signal a
   *   human can send - stamp aiFixDeclinedAt so the automatic lane stops
   *   re-attempting this group. A user clicking "Fix with AI" clears the
   *   stamp and retries.
   *
   * Best-effort: a failure here must never block the state's write.
   */
  @CaptureSpan()
  public static async applyExceptionFeedbackForStateChange(data: {
    newState: PullRequestState;
    aiRunId: ObjectID;
  }): Promise<void> {
    try {
      const run: AIRun | null = await AIRunService.findOneById({
        id: data.aiRunId,
        select: {
          _id: true,
          codeFixTaskType: true,
          triggeredByTelemetryExceptionId: true,
        },
        props: { isRoot: true },
      });

      if (!run || !run.triggeredByTelemetryExceptionId) {
        return;
      }

      const taskType: CodeFixTaskType = CodeFixTaskTypeHelper.fromDatabaseValue(
        run.codeFixTaskType,
      );

      if (taskType !== CodeFixTaskType.FixException) {
        return;
      }

      if (data.newState === PullRequestState.Merged) {
        await TelemetryExceptionService.updateOneById({
          id: run.triggeredByTelemetryExceptionId,
          data: {
            isResolved: true,
            markedAsResolvedAt: OneUptimeDate.getCurrentDate(),
          },
          props: { isRoot: true },
        });

        logger.info(
          `AI fix PR merged — auto-resolved exception ${run.triggeredByTelemetryExceptionId.toString()}`,
          { service: "workers" },
        );
        return;
      }

      if (data.newState === PullRequestState.Closed) {
        await TelemetryExceptionService.updateOneById({
          id: run.triggeredByTelemetryExceptionId,
          data: {
            aiFixDeclinedAt: OneUptimeDate.getCurrentDate(),
          },
          props: { isRoot: true },
        });

        logger.info(
          `AI fix PR closed without merging — paused automatic fix attempts for exception ${run.triggeredByTelemetryExceptionId.toString()}`,
          { service: "workers" },
        );
      }
    } catch (error) {
      logger.error(
        `Failed to apply exception feedback for AI run ${data.aiRunId.toString()}:`,
        { service: "workers" },
      );
      logger.error(error, { service: "workers" });
    }
  }

  /*
   * The check a merged fix is watched with in production: its recipe's, or
   * a Data Security issue's when its task names one
   * (FixProductionCheckPicker, #10368) - a request in Code asked from an
   * issue is that issue's fix.
   */
  public static async getProductionCheckForRun(
    aiRunId: ObjectID,
    cache: Map<string, CodeFixTaskType>,
  ): Promise<FixProductionCheck | null> {
    return await FixProductionCheckPicker.forRun({
      aiRunId,
      taskType: await FixPullRequestRead.getTaskTypeForRun(aiRunId, cache),
    });
  }

  /*
   * A run's recipe, looked up once per run for a sweep (or a webhook). A
   * null column reads as FixException (rows from before recipes).
   */
  public static async getTaskTypeForRun(
    aiRunId: ObjectID,
    cache: Map<string, CodeFixTaskType>,
  ): Promise<CodeFixTaskType> {
    const cached: CodeFixTaskType | undefined = cache.get(aiRunId.toString());

    if (cached) {
      return cached;
    }

    const run: AIRun | null = await AIRunService.findOneById({
      id: aiRunId,
      select: {
        _id: true,
        codeFixTaskType: true,
      },
      props: {
        isRoot: true,
      },
    });

    const taskType: CodeFixTaskType = CodeFixTaskTypeHelper.fromDatabaseValue(
      run?.codeFixTaskType,
    );

    cache.set(aiRunId.toString(), taskType);
    return taskType;
  }
}
