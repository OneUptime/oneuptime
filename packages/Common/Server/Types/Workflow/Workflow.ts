import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

export interface RunProps {
  arguments: JSONObject;
  workflowId: ObjectID;
  workflowLogId: ObjectID | null;
  timeout: number;
  /**
   * True when this run is resuming a previously-suspended workflow (e.g. after
   * a Sleep step). The runner rehydrates execution state from the WorkflowLog's
   * `resumeData` instead of starting from the trigger.
   */
  isResume?: boolean;
  /**
   * Chain of ancestor workflow IDs that led to this run, oldest first.
   * Empty / undefined for top-level runs. Used by the Execute Workflow
   * component to detect cycles (A -> B -> A) and enforce a max recursion
   * depth across workflow boundaries.
   */
  callChain?: Array<string>;
  /**
   * Execute only this component (by its user-facing id) instead of walking the
   * graph from the trigger. See ExecuteWorkflowType.runOnlyComponentId.
   */
  runOnlyComponentId?: string | undefined;
  /**
   * A person started this run by hand while the workflow was turned off: a
   * test run (WorkflowLog.isTestRun). Its log opens with a line that says so,
   * and who started it (testRunStartedBy).
   */
  isTestRun?: boolean | undefined;
  /** Who started a test run, as its log names them. */
  testRunStartedBy?: string | undefined;
  /** Dry-Run / Simulate mode: skips external side effects while tracing flow. */
  isDryRun?: boolean | undefined;
  /** Pinned upstream step outputs keyed by componentId -> returnValues object. */
  pinnedStepOutputs?: JSONObject | undefined;
  /** Fail loudly when a {{...}} reference does not resolve. */
  failOnUnresolvedReferences?: boolean | undefined;
  /**
   * Where the run's values are when its queue job was too large to carry
   * them (#12155): `arguments` is then empty until the runner reads them
   * back before its first step (App: Workflow/Utils/WorkflowRunArguments).
   */
  argumentsKeptOn?: RunArgumentsKeptOn | undefined;
}

// Where a run's values are kept when its queue job does not carry them.
export enum RunArgumentsKeptOn {
  // WorkflowLog.triggerValues, which keeps them so the run can be run again.
  RunLog = "RunLog",
  // A Valkey key under the run's log id, until the run has run.
  Valkey = "Valkey",
}
