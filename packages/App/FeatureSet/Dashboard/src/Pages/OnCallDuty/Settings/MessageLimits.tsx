import PageComponentProps from "../../PageComponentProps";
import OnCallMessageLimitsCard from "../../../Components/OnCallPolicy/MessageLimits/OnCallMessageLimitsCard";
import ObjectID from "Common/Types/ObjectID";
import ProjectUtil from "Common/UI/Utils/Project";
import React, { FunctionComponent, ReactElement } from "react";

/*
 * On-Call Duty -> Settings -> SMS & Call Limits: how many SMS messages and
 * calls an alert storm may send one person (issue #14381).
 */
const OnCallMessageLimits: FunctionComponent<PageComponentProps> = (
  _props: PageComponentProps,
): ReactElement => {
  const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

  if (!projectId) {
    return <></>;
  }

  return <OnCallMessageLimitsCard projectId={projectId} />;
};

export default OnCallMessageLimits;
