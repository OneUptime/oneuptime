import PageComponentProps from "../../PageComponentProps";
import IncidentOnCallPolicyRequirementCard from "../../../Components/Incident/IncidentOnCallPolicyRequirementCard";
import React, { FunctionComponent, ReactElement } from "react";

export type ComponentProps = PageComponentProps;

/*
 * Incidents -> Settings -> Fields & Workflow -> On-Call Policy: whether anyone
 * declaring an open incident by hand must pick at least one on-call policy
 * (#11488, IncidentOnCallPolicyRequirement).
 */
const IncidentOnCallPolicySettings: FunctionComponent<ComponentProps> = (
  _props: ComponentProps,
): ReactElement => {
  return <IncidentOnCallPolicyRequirementCard />;
};

export default IncidentOnCallPolicySettings;
