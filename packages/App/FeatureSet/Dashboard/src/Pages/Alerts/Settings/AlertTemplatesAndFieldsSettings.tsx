import Tabs from "Common/UI/Components/Tabs/Tabs";
import { Tab, TabsVariant } from "Common/UI/Components/Tabs/Tab";
import React, { FunctionComponent, ReactElement } from "react";
import PageComponentProps from "../../PageComponentProps";
import AlertCustomFieldsPage from "./AlertCustomFields";
import AlertEpisodeMembershipPage from "./AlertEpisodeMembershipSettings";
import AlertMeasurementsPage from "./AlertMeasurements";
import AlertNoteTemplatesPage from "./AlertNoteTemplates";

export interface ComponentProps extends PageComponentProps {
  initialTabName?: string | undefined;
}

const AlertTemplatesAndFieldsSettings: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const tabs: Array<Tab> = [
    {
      name: "Note Templates",
      children: <AlertNoteTemplatesPage {...props} />,
    },
    {
      name: "Custom Fields",
      children: <AlertCustomFieldsPage {...props} />,
    },
    {
      name: "Measurements",
      children: <AlertMeasurementsPage {...props} />,
    },
    {
      name: "Episode Membership",
      children: <AlertEpisodeMembershipPage {...props} />,
    },
  ];

  return (
    <Tabs
      key={props.initialTabName || "default"}
      label="Alert templates and fields"
      variant={TabsVariant.Underline}
      wrap={true}
      initialTabName={props.initialTabName}
      urlParamKey={props.initialTabName ? false : "tab"}
      tabs={tabs}
      onTabChange={() => {
        // Tab selection is managed by Tabs.
      }}
    />
  );
};

export default AlertTemplatesAndFieldsSettings;
