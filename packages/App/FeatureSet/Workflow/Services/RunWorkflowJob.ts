import RunWorkflow from "./RunWorkflow";
import WorkflowRunArguments from "../Utils/WorkflowRunArguments";
import { RunProps } from "Common/Server/Types/Workflow/Workflow";

/*
 * One job of the Workflow queue, run by the worker that took it
 * (FeatureSet/Workflow/Index.ts), as getRunPropsFromJobData read it. Once
 * it has run, whatever became of it, the values Valkey kept for it, when
 * they were too large for its job to carry, are deleted
 * (Utils/WorkflowRunArguments, #12155).
 */
export default class RunWorkflowJob {
  public static async run(runProps: RunProps): Promise<void> {
    try {
      await new RunWorkflow().runWorkflow(runProps);
    } finally {
      await WorkflowRunArguments.forget(runProps);
    }
  }
}
