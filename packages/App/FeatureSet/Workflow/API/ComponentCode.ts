import QueueWorkflow from "../Services/QueueWorkflow";
import WorkflowScheduleReconciler from "../Services/WorkflowScheduleReconciler";
import ObjectID from "Common/Types/ObjectID";
import ComponentCode from "Common/Server/Types/Workflow/ComponentCode";
import Components from "Common/Server/Types/Workflow/Components/Index";
import TriggerCode, {
  ExecuteWorkflowType,
} from "Common/Server/Types/Workflow/TriggerCode";
import Express, { ExpressRouter } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";

export default class ComponentCodeAPI {
  public router!: ExpressRouter;

  public constructor() {
    this.router = Express.getRouter();
  }

  public init(): void {
    /*
     * init all component code.
     * Get all the components.
     */
    for (const key in Components) {
      const ComponentCode: ComponentCode | undefined = Components[key];

      if (ComponentCode instanceof TriggerCode) {
        const instance: TriggerCode = ComponentCode;
        instance
          .setupComponent({
            router: this.router,
            scheduleWorkflow: this.scheduleWorkflow,
            executeWorkflow: this.executeWorkflow,
            removeWorkflow: this.removeWorkflow,
          })
          .catch((err: Error) => {
            logger.error(err);
          });
      }
    }

    /*
     * When Valkey comes back, the schedules are put back from the Workflow
     * rows by one process (WorkflowScheduleReconciler), not replayed by every
     * process that registered one. The reconciler itself is started where
     * the Workflow queue is worked (Workflow/Index.ts).
     */
    Queue.setReconnectHandler(QueueName.Workflow, async (): Promise<void> => {
      await WorkflowScheduleReconciler.onQueueReconnected();
    });
  }

  public async scheduleWorkflow(
    executeWorkflow: ExecuteWorkflowType,
    scheduleAt: string,
  ): Promise<void> {
    /// add to queue.
    await QueueWorkflow.addWorkflowToQueue(executeWorkflow, scheduleAt);
  }

  public async executeWorkflow(
    executeWorkflow: ExecuteWorkflowType,
  ): Promise<void> {
    // add to queue.
    await QueueWorkflow.addWorkflowToQueue(executeWorkflow);
  }

  public async removeWorkflow(workflowId: ObjectID): Promise<void> {
    // add to queue.
    await QueueWorkflow.removeWorkflow(workflowId);
  }
}
