import WorkflowService from "../../Services/WorkflowService";
import logger from "../Logger";
import Workflow from "../../../Models/DatabaseModels/Workflow";
import WorkflowVariable from "../../../Models/DatabaseModels/WorkflowVariable";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import ComponentID from "../../../Types/Workflow/ComponentID";
import {
  TemplatePlaceholder,
  findTemplatePlaceholders,
} from "../../../Utils/TemplatePlaceholders";

/*
 * A SAVED VARIABLE MOVES THE SCHEDULES THAT NAME IT (#12481).
 *
 * A scheduled workflow's "Schedule at" can name a variable -
 * {{local.variables.cron}}, or {{global.variables.cron}} for one of its
 * project's - and the cron is worked out when the schedule is put on the
 * Workflow queue. Saving the workflow does that there and then; saving the
 * variable did not, so the schedule kept the old value until the schedule
 * reconciler's next pass (within the hour), and before #12147 until a pod
 * restarted.
 *
 * Now a variable created or changed asks the workflow service to put each
 * schedule that names it on the queue again, as saving the workflow does
 * (WorkflowService.notifyWorkflowService):
 *
 *   - a workflow's own variable: that workflow, when its schedule names
 *     {{local.variables.<name>}};
 *   - a global variable: the project's live scheduled workflows whose
 *     schedule names {{global.variables.<name>}}, and no other.
 *
 * A deleted variable moves nothing: the schedule stays as it is, as one
 * whose cron does not resolve does, and the run log says why when the
 * workflow is next saved. Nothing here fails the save: the variable is
 * written already, and the reconciler's next pass puts right what a failed
 * call leaves.
 */

export type WorkflowVariableScope = "local" | "global";

/*
 * Whether a schedule names a variable: one of its placeholders, read as a
 * save reads them (TemplatePlaceholders, the inside trimmed), is the
 * variable's path.
 */
export function scheduleNamesVariable(data: {
  schedule: string;
  scope: WorkflowVariableScope;
  name: string;
}): boolean {
  const path: string = `${data.scope}.variables.${data.name}`;

  return findTemplatePlaceholders(data.schedule).some(
    (placeholder: TemplatePlaceholder): boolean => {
      return placeholder.inner.trim() === path;
    },
  );
}

// What a workflow is read with to know whether its schedule names a variable.
const SCHEDULE_SELECT: {
  _id: true;
  triggerId: true;
  triggerArguments: true;
  isEnabled: true;
  isArchived: true;
} = {
  _id: true,
  triggerId: true,
  triggerArguments: true,
  isEnabled: true,
  isArchived: true,
};

// A live scheduled workflow whose schedule names this variable.
function isLiveScheduleNaming(
  workflow: Workflow,
  scope: WorkflowVariableScope,
  name: string,
): boolean {
  const schedule: unknown = workflow.triggerArguments?.["schedule"];

  return (
    workflow.triggerId === ComponentID.Schedule &&
    Boolean(workflow.isEnabled) &&
    !workflow.isArchived &&
    typeof schedule === "string" &&
    scheduleNamesVariable({ schedule, scope, name })
  );
}

export default class WorkflowScheduleVariables {
  /*
   * The live scheduled workflows whose schedule names one of these
   * variables (each read with its name, workflowId and projectId), each
   * once.
   */
  public static async findSchedulesNaming(
    variables: Array<WorkflowVariable>,
  ): Promise<Array<ObjectID>> {
    const found: Map<string, ObjectID> = new Map<string, ObjectID>();

    const add: (workflow: Workflow) => void = (workflow: Workflow): void => {
      if (workflow.id) {
        found.set(workflow.id.toString(), workflow.id);
      }
    };

    for (const variable of variables) {
      const name: string | undefined = variable.name;

      if (!name) {
        continue;
      }

      if (variable.workflowId) {
        const workflow: Workflow | null = await WorkflowService.findOneById({
          id: variable.workflowId,
          select: SCHEDULE_SELECT,
          props: { isRoot: true },
        });

        if (workflow && isLiveScheduleNaming(workflow, "local", name)) {
          add(workflow);
        }

        continue;
      }

      if (!variable.projectId) {
        continue;
      }

      const workflows: Array<Workflow> = await WorkflowService.findBy({
        query: {
          projectId: variable.projectId,
          triggerId: ComponentID.Schedule,
          isEnabled: true,
        },
        select: SCHEDULE_SELECT,
        skip: 0,
        limit: LIMIT_PER_PROJECT,
        props: { isRoot: true },
      });

      for (const workflow of workflows) {
        if (isLiveScheduleNaming(workflow, "global", name)) {
          add(workflow);
        }
      }
    }

    return Array.from(found.values());
  }

  /*
   * Asks the workflow service to put the schedule of each live scheduled
   * workflow that names one of these variables on the queue again, with the
   * cron as it now resolves. How many it asked for; never throws.
   */
  public static async moveSchedulesNaming(
    variables: Array<WorkflowVariable>,
  ): Promise<number> {
    let workflowIds: Array<ObjectID> = [];

    try {
      workflowIds = await this.findSchedulesNaming(variables);
    } catch (err) {
      logger.error(
        `Could not find the schedules that name the workflow variables just saved; the schedule reconciler moves them within the hour: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
      return 0;
    }

    let moved: number = 0;

    for (const workflowId of workflowIds) {
      try {
        await WorkflowService.notifyWorkflowService(workflowId);
        moved++;
      } catch (err) {
        logger.error(
          `Could not move the schedule of workflow ${workflowId.toString()} to its variable's new value; the schedule reconciler moves it within the hour: ${
            err instanceof Error ? err.message : String(err)
          }`,
        );
      }
    }

    return moved;
  }
}
