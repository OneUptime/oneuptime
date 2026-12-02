import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import logger from "../Logger";

export type FormWorkflowTriggerHandler = (data: {
  projectId: ObjectID;
  workflowId: ObjectID;
  payload: JSONObject;
}) => Promise<void>;

/*
 * Bridges FormService (in Common) to the Workflow queue (in App/FeatureSet/Workflow)
 * without introducing a circular dependency between packages. WorkflowFeatureSet.init
 * registers the concrete queue handler on startup, matching RunbookStarter.registerEnqueuer.
 */
class FormWorkflowTriggerRegistry {
  private handler: FormWorkflowTriggerHandler | null = null;

  public registerTrigger(handler: FormWorkflowTriggerHandler): void {
    this.handler = handler;
  }

  public hasTrigger(): boolean {
    return this.handler !== null;
  }

  public async trigger(data: {
    projectId: ObjectID;
    workflowId: ObjectID;
    payload: JSONObject;
  }): Promise<void> {
    if (!this.handler) {
      logger.warn(
        `FormWorkflowTrigger: no workflow trigger handler registered; skipping workflow ${data.workflowId.toString()}.`,
        {
          projectId: data.projectId.toString(),
          workflowId: data.workflowId.toString(),
        },
      );
      return;
    }

    await this.handler(data);
  }
}

const FormWorkflowTrigger: FormWorkflowTriggerRegistry =
  new FormWorkflowTriggerRegistry();

export default FormWorkflowTrigger;
