import { isOnCallDirectPage } from "Common/Types/OnCallDutyPolicy/OnCallDirectPage";
import Route from "Common/Types/API/Route";
import Select from "Common/Types/BaseDatabase/Select";
import ObjectID from "Common/Types/ObjectID";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyExecutionLog from "Common/Models/DatabaseModels/OnCallDutyPolicyExecutionLog";
import IsolatedText from "Common/UI/Components/IsolatedText/IsolatedText";
import DirectPageLabel from "Common/UI/Components/OnCallDirectPage/DirectPageLabel";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import { translationKey, Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement } from "react";
import PageMap from "../../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../../Utils/RouteMap";
import AppLink from "../../AppLink/AppLink";
import UserElement from "../../User/User";
import OnCallPolicyView from "../OnCallPolicy";

/*
 * WHICH ON-CALL POLICY RAN, said the same way in a run's row and at the top
 * of its own page (#16336): the policy, by its name, which opens it.
 *
 * People paged with no policy behind the page - a workflow's Page step -
 * say so, and what or who started it, where another run names its policy. A
 * run whose policy was deleted since keeps the policy's id and says that:
 * "No on-call policy." read as a page nobody had set up.
 */
export const DELETED_ON_CALL_POLICY_LABEL: string = translationKey(
  "Deleted on-call policy",
);

type PolicyColumn =
  | "onCallDutyPolicy"
  | "onCallDutyPolicyId"
  | "triggeredByUser"
  | "triggeredByWorkflowId"
  | "triggeredByWorkflowName";

// What a read of a run asks for, for RunPolicy to say which policy ran.
export const RUN_POLICY_SELECT: Required<
  Pick<Select<OnCallDutyPolicyExecutionLog>, PolicyColumn>
> = {
  onCallDutyPolicy: {
    name: true,
  },
  // A run with none is a direct page.
  onCallDutyPolicyId: true,
  // What started a direct page: a workflow, or a person.
  triggeredByWorkflowId: true,
  triggeredByWorkflowName: true,
  triggeredByUser: {
    name: true,
    email: true,
  },
};

export interface ComponentProps {
  run: Partial<Pick<OnCallDutyPolicyExecutionLog, PolicyColumn>>;
}

const RunPolicy: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const run: ComponentProps["run"] = props.run;

  if (run.onCallDutyPolicy) {
    return PermissionGate.check(new OnCallDutyPolicy(), ModelAction.Read)
      .isAllowed ? (
      <OnCallPolicyView onCallPolicy={run.onCallDutyPolicy} />
    ) : (
      <IsolatedText text={run.onCallDutyPolicy.name || ""} />
    );
  }

  if (!isOnCallDirectPage(run)) {
    return (
      <p className="text-gray-500" data-testid="on-call-run-policy-deleted">
        {translator.translateText(DELETED_ON_CALL_POLICY_LABEL)}
      </p>
    );
  }

  const workflowId: ObjectID | undefined = run.triggeredByWorkflowId;

  return (
    <DirectPageLabel
      workflowName={run.triggeredByWorkflowName}
      /*
       * The workflow's name opens the workflow, as a policy's name opens the
       * policy: it is where to change who is paged.
       */
      renderWorkflowName={
        workflowId
          ? (workflowName: string): ReactElement => {
              return (
                <AppLink
                  className="hover:underline"
                  to={RouteUtil.populateRouteParams(
                    RouteMap[PageMap.WORKFLOW_BUILDER] as Route,
                    {
                      modelId: new ObjectID(workflowId.toString()),
                    },
                  )}
                >
                  <span>{workflowName}</span>
                </AppLink>
              );
            }
          : undefined
      }
      startedBy={
        run.triggeredByUser ? (
          <UserElement user={run.triggeredByUser} />
        ) : undefined
      }
    />
  );
};

export default RunPolicy;
