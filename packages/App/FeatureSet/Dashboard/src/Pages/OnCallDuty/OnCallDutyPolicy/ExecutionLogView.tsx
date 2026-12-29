import RunView from "../../../Components/OnCallPolicy/ExecutionLogs/RunView";
import PageMap from "../../../Utils/PageMap";
import RouteMap from "../../../Utils/RouteMap";
import RouteParams from "../../../Utils/RouteParams";
import PageComponentProps from "../../PageComponentProps";
import ObjectID from "Common/Types/ObjectID";
import Navigation from "Common/UI/Utils/Navigation";
import React, { FunctionComponent, ReactElement } from "react";

const Settings: FunctionComponent<PageComponentProps> = (): ReactElement => {
  const onCallDutyPolicyIdString: string | null = Navigation.getParamByName(
    RouteParams.ModelID,
    RouteMap[PageMap.ON_CALL_DUTY_POLICY_VIEW_EXECUTION_LOG_VIEW]!,
  );

  if (!onCallDutyPolicyIdString) {
    throw new Error("No on-call policy id found");
  }

  const modelId: ObjectID = Navigation.getLastParamAsObjectID();

  return <RunView executionLogId={modelId} />;
};

export default Settings;
