import WorkflowService from "../../../Services/WorkflowService";
import QueryHelper from "../../Database/QueryHelper";
import { RunOptions, RunReturnType } from "../ComponentCode";
import TriggerCode, { ExecuteWorkflowType, UpdateProps } from "../TriggerCode";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import ComponentMetadata, { Port } from "../../../../Types/Workflow/Component";
import ComponentID from "../../../../Types/Workflow/ComponentID";
import ScheduleComponents from "../../../../Types/Workflow/Components/Schedule";
import Workflow from "../../../../Models/DatabaseModels/Workflow";
import CaptureSpan from "../../../Utils/Telemetry/CaptureSpan";
import logger from "../../../Utils/Logger";

/*
 * Whether a scheduled workflow's repeatable job should exist: it is switched
 * on and it is not archived. Archiving leaves isEnabled as it was, so an
 * unarchived workflow comes back on its schedule only if it was on before.
 */
export const isScheduleLive: (workflow: Workflow) => boolean = (
  workflow: Workflow,
): boolean => {
  return Boolean(workflow.isEnabled) && !workflow.isArchived;
};

export default class WebhookTrigger extends TriggerCode {
  public constructor() {
    const component: ComponentMetadata | undefined = ScheduleComponents.find(
      (i: ComponentMetadata) => {
        return i.id === ComponentID.Schedule;
      },
    );

    if (!component) {
      throw new BadDataException("Trigger not found.");
    }
    super();
    this.setMetadata(component);
  }

  /*
   * Nothing is registered when a server starts. Every process used to
   * register every scheduled workflow here as it booted, which with
   * thousands of them and many pods was millions of Valkey commands per
   * rollout (#12147). The workflow service keeps the queue in step with the
   * Workflow rows instead, in one process at a time
   * (App/FeatureSet/Workflow/Services/WorkflowScheduleReconciler): once per
   * release, when Valkey lost its data, and hourly; and update() below
   * registers a schedule whenever its workflow is saved.
   */

  @CaptureSpan()
  public override async run(
    args: JSONObject,
    options: RunOptions,
  ): Promise<RunReturnType> {
    const successPort: Port | undefined = this.getMetadata().outPorts.find(
      (p: Port) => {
        return p.id === "execute";
      },
    );

    if (!successPort) {
      throw options.onError(new BadDataException("Execute port not found"));
    }

    return {
      returnValues: {
        ...args,
      },
      executePort: successPort,
    };
  }

  @CaptureSpan()
  public override async update(props: UpdateProps): Promise<void> {
    const workflow: Workflow | null = await WorkflowService.findOneBy({
      query: {
        triggerId: ComponentID.Schedule,
        _id: props.workflowId.toString(),
        triggerArguments: QueryHelper.notNull(),
      },
      select: {
        _id: true,
        triggerArguments: true,
        isEnabled: true,
        isArchived: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!workflow) {
      return;
    }

    const shouldRun: boolean = isScheduleLive(workflow);

    if (!this.scheduleWorkflow) {
      return;
    }

    const executeWorkflow: ExecuteWorkflowType = {
      workflowId: new ObjectID(workflow._id!),
      returnValues: {},
    };

    /*
     * Guard the (re)registration so a bad schedule can't fail the workflow
     * save that triggered this update. Invalid crons are already surfaced as a
     * workflow log by the queue layer; this catch is a backstop for unexpected
     * errors (e.g. a transient queue error).
     */
    try {
      if (
        workflow.triggerArguments &&
        workflow.triggerArguments["schedule"] &&
        shouldRun
      ) {
        await this.scheduleWorkflow(
          executeWorkflow,
          workflow.triggerArguments["schedule"] as string,
        );
      }

      if (!this.removeWorkflow) {
        return;
      }

      if (!shouldRun) {
        await this.removeWorkflow(workflow.id!);
      }
    } catch (err) {
      logger.error(`Failed to update schedule for workflow ${workflow._id}`);
      logger.error(err);
    }
  }
}
