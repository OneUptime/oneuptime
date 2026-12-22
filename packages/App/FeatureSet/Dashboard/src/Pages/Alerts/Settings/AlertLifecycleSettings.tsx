import Tabs from "Common/UI/Components/Tabs/Tabs";
import { Tab, TabsVariant } from "Common/UI/Components/Tabs/Tab";
import React, { FunctionComponent, ReactElement } from "react";
import PageComponentProps from "../../PageComponentProps";
import AlertSeverityPage from "./AlertSeverity";
import AlertStatePage from "./AlertState";

export interface ComponentProps extends PageComponentProps {
  initialTabName?: string | undefined;
}

const AlertLifecycleSettings: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const tabs: Array<Tab> = [
    {
      name: "Alert State",
      children: <AlertStatePage {...props} />,
    },
    {
      name: "Alert Severity",
      children: <AlertSeverityPage {...props} />,
    },
  ];

  return (
    <Tabs
      key={props.initialTabName || "default"}
      label="Alert states and severities"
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

export default AlertLifecycleSettings;
