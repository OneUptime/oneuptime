import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import {
  FixRegressionFollowUpTaskContext,
  getFixRegressionFollowUpTaskContext,
} from "../../../../Types/AI/CodeFixTaskContext";
import CodeFixTaskType from "../../../../Types/AI/CodeFixTaskType";
import FixProductionCheck, {
  FixProductionCheckHelper,
} from "../../../../Types/AI/FixProductionCheck";
import ObjectID from "../../../../Types/ObjectID";
import AIInsightService from "../../../Services/AIInsightService";
import AIRunService from "../../../Services/AIRunService";
import logger from "../../Logger";
import DataSecurityFixTarget, {
  DataSecurityFixTargetRead,
} from "./DataSecurityFixTarget";

/*
 * WHICH CHECK A MERGED FIX PULL REQUEST IS WATCHED WITH, when it merges
 * (FixPullRequestRead writes it with fieldsWhenMerged).
 *
 * Its recipe picks most (FixProductionCheckHelper.forTaskType): an
 * exception's fix, a slow operation's, an incident's root cause, a
 * telemetry improvement. A CodeRequest pull request is told apart by what
 * its task names:
 *
 *   - a Data Security issue (DataSecurityFixTarget, #10368): watched as a
 *     telemetry leak in code or a store's configuration;
 *   - a Telemetry AI insight (AIRun.triggeredByAiInsightId ->
 *     AIInsight.insightType, #13177): watched with the check matching that
 *     insight type (Profile, Performance, Exception, Telemetry, LogPattern,
 *     or MetricHealth). A reply turn inherits its task's first turn's
 *     insight.
 *
 * A task's reading that fails falls back to its recipe's check: the fix
 * is still followed when its recipe has one, never lost.
 */
export default class FixProductionCheckPicker {
  public static async forRun(data: {
    aiRunId: ObjectID;
    taskType: CodeFixTaskType;
  }): Promise<FixProductionCheck | null> {
    try {
      const target: DataSecurityFixTargetRead | null =
        await DataSecurityFixTarget.read(data.aiRunId);

      if (target) {
        return target.check;
      }
    } catch (error) {
      logger.error(
        `Fix verification: could not read which Data Security issues run ${data.aiRunId.toString()} fixes; it is watched by its recipe: ${error}`,
      );
    }

    const byTaskType: FixProductionCheck | null =
      FixProductionCheckHelper.forTaskType(data.taskType);

    if (byTaskType !== null) {
      return byTaskType;
    }

    if (data.taskType === CodeFixTaskType.CodeRequest) {
      try {
        return await FixProductionCheckPicker.forInsightRun(data.aiRunId);
      } catch (error) {
        logger.error(
          `Fix verification: could not read which AI insight run ${data.aiRunId.toString()} fixes; it is not watched: ${error}`,
        );
      }
    }

    return null;
  }

  /*
   * Resolves the check for a CodeRequest run triggered by an AIInsight
   * (either directly on the run or on its Code task's first turn). Every
   * read is pinned to the run's project.
   */
  private static async forInsightRun(
    aiRunId: ObjectID,
  ): Promise<FixProductionCheck | null> {
    const run: AIRun | null = await AIRunService.findOneById({
      id: aiRunId,
      select: {
        _id: true,
        projectId: true,
        codeTaskId: true,
        triggeredByAiInsightId: true,
        triggeredByTelemetryExceptionId: true,
        taskContext: true,
      },
      props: { isRoot: true },
    });

    if (!run || !run.projectId) {
      return null;
    }

    let insightId: ObjectID | undefined = run.triggeredByAiInsightId;
    let followUp: FixRegressionFollowUpTaskContext | null =
      getFixRegressionFollowUpTaskContext(run.taskContext);
    let exceptionId: ObjectID | undefined = run.triggeredByTelemetryExceptionId;
    const runId: string = run.id?.toString() || String(run._id || "");

    if (
      !insightId &&
      !followUp &&
      !exceptionId &&
      run.codeTaskId &&
      run.codeTaskId.toString() !== runId
    ) {
      const firstTurn: AIRun | null = await AIRunService.findOneBy({
        query: {
          _id: run.codeTaskId.toString(),
          projectId: run.projectId,
        },
        select: {
          _id: true,
          triggeredByAiInsightId: true,
          triggeredByTelemetryExceptionId: true,
          taskContext: true,
        },
        props: { isRoot: true },
      });

      insightId = firstTurn?.triggeredByAiInsightId;
      followUp = getFixRegressionFollowUpTaskContext(firstTurn?.taskContext);
      exceptionId = firstTurn?.triggeredByTelemetryExceptionId;
    }

    if (insightId) {
      const insight: AIInsight | null = await AIInsightService.findOneBy({
        query: {
          _id: insightId.toString(),
          projectId: run.projectId,
        },
        select: {
          _id: true,
          insightType: true,
        },
        props: { isRoot: true },
      });

      if (insight?.insightType) {
        const insightCheck: FixProductionCheck | null =
          FixProductionCheckHelper.forInsightType(insight.insightType);

        if (insightCheck) {
          return insightCheck;
        }
      }
    }

    if (followUp?.productionCheck) {
      return followUp.productionCheck;
    }

    if (exceptionId) {
      return FixProductionCheck.Exception;
    }

    return null;
  }
}
