import RunbookExecutionService from "Common/Server/Services/RunbookExecutionService";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import ObjectID from "Common/Types/ObjectID";
import logger from "Common/Server/Utils/Logger";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import RunbookExecutionStatus from "Common/Types/Runbook/RunbookExecutionStatus";
import RunbookStepExecutionStatus from "Common/Types/Runbook/RunbookStepExecutionStatus";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import { RunbookStep } from "Common/Types/Runbook/RunbookStep";
import { RunbookStepExecutionState } from "Common/Types/Runbook/RunbookStepExecution";
import {
  hasApprovalAfterStep,
  isApprovalNeededBeforeRunning,
} from "Common/Types/Runbook/RunbookStepApproval";
import {
  runBashStep,
  runHttpStep,
  runJavaScriptStep,
  StepExecutionContext,
  StepRunResult,
  runKubernetesStep,
  runSshStep,
} from "./StepExecutors";
import { runAiStep } from "./AIStepExecutor";
import { truncateLongText } from "Common/Server/Utils/Database/TruncateColumnValue";
import QueueRunbook from "./QueueRunbook";

export default class RunRunbook {
  public async runExecution(data: {
    runbookExecutionId: ObjectID;
  }): Promise<void> {
    const execution: RunbookExecution | null =
      await RunbookExecutionService.findOneById({
        id: data.runbookExecutionId,
        select: {
          _id: true,
          projectId: true,
          runbookId: true,
          runbookNameSnapshot: true,
          status: true,
          stepExecutions: true,
          startedAt: true,
          incidentId: true,
          alertId: true,
          scheduledMaintenanceId: true,
          triggeredByUserId: true,
          triggerType: true,
          triggerDetails: true,
          inputs: true,
        },
        props: { isRoot: true },
      });

    if (!execution) {
      logger.warn(
        `RunbookExecution ${data.runbookExecutionId.toString()} not found`,
      );
      return;
    }

    if (
      execution.status === RunbookExecutionStatus.Completed ||
      execution.status === RunbookExecutionStatus.Failed ||
      execution.status === RunbookExecutionStatus.Cancelled
    ) {
      return;
    }

    const stepExecutions: RunbookStepExecutionState[] =
      (execution.stepExecutions as unknown as RunbookStepExecutionState[]) ||
      [];

    if (stepExecutions.length === 0) {
      await this.markExecutionCompleted(execution._id!);
      return;
    }

    if (!execution.startedAt) {
      await RunbookExecutionService.updateColumnsByIdWithoutHooks({
        id: new ObjectID(execution._id!),
        data: {
          status: RunbookExecutionStatus.Running,
          startedAt: new Date(),
        },
      });
    } else if (execution.status !== RunbookExecutionStatus.Running) {
      await RunbookExecutionService.updateColumnsByIdWithoutHooks({
        id: new ObjectID(execution._id!),
        data: {
          status: RunbookExecutionStatus.Running,
        },
      });
    }

    let didFail: boolean = false;

    for (let i: number = 0; i < stepExecutions.length; i++) {
      const stepExec: RunbookStepExecutionState = stepExecutions[i]!;

      if (
        stepExec.status === RunbookStepExecutionStatus.Completed ||
        stepExec.status === RunbookStepExecutionStatus.Skipped
      ) {
        continue;
      }

      if (stepExec.status === RunbookStepExecutionStatus.Failed) {
        if (stepExec.step.continueOnFailure) {
          continue;
        }
        didFail = true;
        break;
      }

      if (stepExec.status === RunbookStepExecutionStatus.WaitingForUser) {
        // Halt execution; wait for user to complete.
        await this.persistStepExecutions(
          execution._id!,
          stepExecutions,
          RunbookExecutionStatus.WaitingForManualStep,
        );
        return;
      }

      /*
       * Somebody else may have finished this execution since it was read: a
       * user cancelling it, or the stuck-execution sweep failing it after this
       * Worker went quiet for too long. Both mean nobody wants the rest of the
       * runbook — and the array held here is now stale, so carrying on would
       * write Cancelled steps back as Pending and keep dispatching scripts for
       * a run the operator was told had stopped. Neither can interrupt a step
       * that is already running, so this is asked at the step boundaries:
       * before a step starts, here, and again when it returns (below).
       */
      if (await this.hasReachedTerminalState(execution._id!)) {
        return;
      }

      /*
       * A step that asks for approval before it runs: the run stops here,
       * before anything of the step starts, until someone approves it (the
       * step routes record the approval and queue the run again, and this
       * loop then runs it) or skips it (it never runs). The decision is the
       * server's alone: no Runner is handed the step's job before then.
       */
      if (isApprovalNeededBeforeRunning(stepExec)) {
        stepExec.status = RunbookStepExecutionStatus.WaitingForUser;
        await this.persistStepExecutions(
          execution._id!,
          stepExecutions,
          RunbookExecutionStatus.WaitingForManualStep,
        );
        return;
      }

      // Pending or Running — execute the step.
      stepExec.status = RunbookStepExecutionStatus.Running;
      stepExec.startedAt = new Date().toISOString();
      await this.persistStepExecutions(
        execution._id!,
        stepExecutions,
        RunbookExecutionStatus.Running,
      );

      if (stepExec.step.type === RunbookStepType.Manual) {
        stepExec.status = RunbookStepExecutionStatus.WaitingForUser;
        await this.persistStepExecutions(
          execution._id!,
          stepExecutions,
          RunbookExecutionStatus.WaitingForManualStep,
        );
        return;
      }

      let result: StepRunResult;
      try {
        result = await this.runAutomatedStep(stepExec.step, {
          projectId: execution.projectId!,
          runbookExecutionId: new ObjectID(execution._id!),
          runbookId: execution.runbookId,
          runbookName: execution.runbookNameSnapshot,
          incidentId: execution.incidentId,
          alertId: execution.alertId,
          scheduledMaintenanceId: execution.scheduledMaintenanceId,
          triggeredByUserId: execution.triggeredByUserId,
          previousStepExecutions: stepExecutions.slice(0, i),
          trigger: execution.triggerType,
          triggerDetails: execution.triggerDetails,
          inputs: execution.inputs,
        });
      } catch (err) {
        result = {
          success: false,
          output: "",
          errorMessage: err instanceof Error ? err.message : String(err),
        };
      }

      /*
       * The run can end while this step is in flight: cancelled from the
       * execution page, or failed by the stuck-execution sweep. The row says
       * so already - the run Cancelled or Failed, this step and the ones
       * after it Cancelled - and every write below would undo that: it puts
       * back the status Running and the step array held here, the later
       * steps Pending again, and the loop would go on to run them. A
       * cancelled Runner job comes back as a failed step too, which would
       * turn the cancelled run into a Failed one. So the step's result is
       * not recorded on a run that has ended, and nothing more runs.
       */
      if (await this.hasReachedTerminalState(execution._id!)) {
        return;
      }

      stepExec.completedAt = new Date().toISOString();
      stepExec.output = result.output;
      if (result.success) {
        if (hasApprovalAfterStep(stepExec.step)) {
          /*
           * A run started before approvals moved to the step they guard:
           * its copy of the steps still asks for an approval after this
           * one, so it stops here as it always did, and the step routes'
           * approval lets it go on. Runs started since read that approval
           * as one before the next step (RunbookStepApproval), and their
           * steps never carry the old flag.
           */
          stepExec.status = RunbookStepExecutionStatus.WaitingForUser;
          await this.persistStepExecutions(
            execution._id!,
            stepExecutions,
            RunbookExecutionStatus.WaitingForManualStep,
          );
          return;
        }
        stepExec.status = RunbookStepExecutionStatus.Completed;
      } else {
        stepExec.status = RunbookStepExecutionStatus.Failed;
        if (result.errorMessage) {
          stepExec.errorMessage = result.errorMessage;
        }
        if (!stepExec.step.continueOnFailure) {
          didFail = true;
          break;
        }
      }

      await this.persistStepExecutions(
        execution._id!,
        stepExecutions,
        RunbookExecutionStatus.Running,
      );
    }

    const allDone: boolean = stepExecutions.every(
      (s: RunbookStepExecutionState) => {
        return (
          s.status === RunbookStepExecutionStatus.Completed ||
          s.status === RunbookStepExecutionStatus.Skipped ||
          (s.status === RunbookStepExecutionStatus.Failed &&
            s.step.continueOnFailure)
        );
      },
    );

    if (didFail) {
      await this.markExecutionFailed(execution._id!, stepExecutions);
      return;
    }

    if (allDone) {
      await this.markExecutionCompleted(execution._id!, stepExecutions);
    }
  }

  private async runAutomatedStep(
    step: RunbookStep,
    ctx: StepExecutionContext,
  ): Promise<StepRunResult> {
    switch (step.type) {
      case RunbookStepType.JavaScript:
        return runJavaScriptStep(step, ctx);
      case RunbookStepType.HttpRequest:
        return runHttpStep(step, ctx);
      case RunbookStepType.Bash:
        return runBashStep(step, ctx);
      case RunbookStepType.SSH:
        return runSshStep(step, ctx);
      case RunbookStepType.Kubernetes:
        return runKubernetesStep(step, ctx);
      case RunbookStepType.AI:
        return runAiStep(step, ctx);
      default:
        return {
          success: false,
          output: "",
          errorMessage: `Unknown step type: ${String(step.type)}`,
        };
    }
  }

  private async hasReachedTerminalState(executionId: string): Promise<boolean> {
    const current: RunbookExecution | null =
      await RunbookExecutionService.findOneById({
        id: new ObjectID(executionId),
        select: { status: true },
        props: { isRoot: true },
      });

    // A row that has vanished is as good as terminal — there is nothing to advance.
    if (!current) {
      return true;
    }

    return (
      current.status === RunbookExecutionStatus.Completed ||
      current.status === RunbookExecutionStatus.Failed ||
      current.status === RunbookExecutionStatus.Cancelled
    );
  }

  /*
   * Per-step progress writes bypass full update hooks (no extra SELECT,
   * audit-log write, or hook traversal per step). Terminal completion and
   * failure transitions still flow through updateOneById so
   * RunbookExecutionService.onUpdateSuccess records the finished run.
   */
  private async persistStepExecutions(
    executionId: string,
    stepExecutions: RunbookStepExecutionState[],
    status: RunbookExecutionStatus,
  ): Promise<void> {
    await RunbookExecutionService.updateColumnsByIdWithoutHooks({
      id: new ObjectID(executionId),
      data: {
        // Cast avoids TS2589 recursive JSONArray instantiation depth inside updateColumnsByIdWithoutHooks.
        stepExecutions: stepExecutions as unknown as any,
        status,
      },
    });
  }

  private async markExecutionCompleted(
    executionId: string,
    stepExecutions?: RunbookStepExecutionState[],
  ): Promise<void> {
    await RunbookExecutionService.updateOneById({
      id: new ObjectID(executionId),
      data: {
        ...(stepExecutions
          ? { stepExecutions: stepExecutions as unknown as JSONArray }
          : {}),
        status: RunbookExecutionStatus.Completed,
        completedAt: new Date(),
      } as unknown as JSONObject,
      props: { isRoot: true },
    });
  }

  private async markExecutionFailed(
    executionId: string,
    stepExecutions: RunbookStepExecutionState[],
  ): Promise<void> {
    const failedStep: RunbookStepExecutionState | undefined =
      stepExecutions.find((s: RunbookStepExecutionState) => {
        return (
          s.status === RunbookStepExecutionStatus.Failed &&
          !s.step.continueOnFailure
        );
      });

    /*
     * Held to what the column takes (varchar(500)): a step's error is what
     * something else said - a Runner's report of a script's or a Kubernetes
     * API's error, an LLM provider's - and is often longer. Unheld, the write
     * was refused, the execution stayed Running until the stuck-execution
     * sweep failed it as interrupted, and the reason was lost. The step's
     * own record keeps the whole error.
     */
    const failureReason: string = truncateLongText(
      failedStep
        ? `Step "${failedStep.step.title}" failed: ${
            failedStep.errorMessage || "unknown error"
          }`
        : "Runbook execution failed.",
    );

    await RunbookExecutionService.updateOneById({
      id: new ObjectID(executionId),
      data: {
        stepExecutions: stepExecutions as unknown as JSONArray,
        status: RunbookExecutionStatus.Failed,
        completedAt: new Date(),
        failureReason,
      } as unknown as JSONObject,
      props: { isRoot: true },
    });
  }

  public static async startExecution(data: {
    runbookExecutionId: ObjectID;
  }): Promise<void> {
    await QueueRunbook.addExecutionToQueue(data);
  }
}
