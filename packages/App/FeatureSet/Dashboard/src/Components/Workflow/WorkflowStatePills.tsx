import { Green500 } from "Common/Types/BrandColors";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import Pill from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import React, { FunctionComponent, ReactElement } from "react";

export interface ComponentProps {
  // Read with isEnabled and failingSince.
  workflow: Workflow;
}

/*
 * Whether its runs fail now. One that is turned off runs no more, so how it
 * did last is not said of it.
 */
export function isWorkflowFailing(workflow: Workflow): boolean {
  return Boolean(workflow.isEnabled && workflow.failingSince);
}

/*
 * Whether a workflow is turned on, and that it is failing when it is: a red
 * pill beside the green one, in the list of workflows and on its own page.
 */
const WorkflowStatePills: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  return (
    <span className="inline-flex flex-wrap items-center gap-1.5">
      {props.workflow.isEnabled ? (
        <Pill text="Enabled" color={Green500} isMinimal={true} />
      ) : (
        <Pill text="Disabled" tone={PillTone.Paused} isMinimal={true} />
      )}
      {isWorkflowFailing(props.workflow) && (
        <Pill
          text="Failing"
          tone={PillTone.Danger}
          isMinimal={true}
          dataTestId="workflow-failing"
        />
      )}
    </span>
  );
};

export default WorkflowStatePills;
