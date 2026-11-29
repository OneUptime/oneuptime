import Tabs from "Common/UI/Components/Tabs/Tabs";
import { Tab, TabsVariant } from "Common/UI/Components/Tabs/Tab";
import React, { FunctionComponent, ReactElement } from "react";
import PageComponentProps from "../../PageComponentProps";
import IncidentSeverityPage from "./IncidentSeverity";
import IncidentStatePage from "./IncidentState";

export interface ComponentProps extends PageComponentProps {
  initialTabName?: string | undefined;
}

const IncidentLifecycleSettings: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const tabs: Array<Tab> = [
    {
      name: "Incident State",
      children: <IncidentStatePage {...props} />,
    },
    {
      name: "Incident Severity",
      children: <IncidentSeverityPage {...props} />,
    },
  ];

  return (
    <Tabs
      key={props.initialTabName || "default"}
      label="Incident states and severities"
      variant={TabsVariant.Underline}
      initialTabName={props.initialTabName}
      urlParamKey={props.initialTabName ? false : "tab"}
      tabs={tabs}
      onTabChange={() => {
        // Tab selection is managed by Tabs.
      }}
    />
  );
};

export default IncidentLifecycleSettings;
