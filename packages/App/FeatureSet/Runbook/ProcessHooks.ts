import QueueRunbook from "./Services/QueueRunbook";
import ObjectID from "Common/Types/ObjectID";
import RunbookRuleEngineService from "Common/Server/Services/RunbookRuleEngineService";
import { Service as RunnerJobServiceClass } from "Common/Server/Services/RunnerJobService";

/*
 * What the Runbook service installs in its process besides its routes and
 * its queue's consumer: how a runbook's run is queued.
 *
 * Its feature set's init installs these. So does a process that runs the
 * background jobs without that feature set - the critical workers
 * (APP_ROLE=critical-worker, #12914, AppRole.needsRunbookHooks) - because
 * its jobs start runs: they create incidents and alerts, from the probes'
 * results and in a record's follow-up, and a create starts the runbooks
 * its rules name. Without these a run is failed as it starts ("No runbook
 * queue is registered in this process"). Each hook replaces the one before,
 * so installing them twice changes nothing.
 */
export default class RunbookProcessHooks {
  public static start(): void {
    // Hand the engine a queue enqueuer so rule-triggered runs actually start.
    RunbookRuleEngineService.registerExecutionEnqueuer(
      async (data: { runbookExecutionId: ObjectID }) => {
        await QueueRunbook.addExecutionToQueue(data);
      },
    );

    /*
     * A run parks while its step's job waits on a Runner (#12161): the
     * job's result, which a Runner sends here in every role, queues the
     * run again.
     */
    RunnerJobServiceClass.registerRunbookStepJobFinishedListener(
      async (data: { runbookExecutionId: ObjectID }) => {
        await QueueRunbook.addExecutionToQueue(data);
      },
    );
  }
}
