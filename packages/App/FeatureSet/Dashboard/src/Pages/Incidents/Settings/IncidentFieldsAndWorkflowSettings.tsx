import Tabs from "Common/UI/Components/Tabs/Tabs";
import { Tab, TabsVariant } from "Common/UI/Components/Tabs/Tab";
import React, { FunctionComponent, ReactElement } from "react";
import PageComponentProps from "../../PageComponentProps";
import IncidentCustomFieldsPage from "./IncidentCustomFields";
import IncidentEpisodeMembershipPage from "./IncidentEpisodeMembershipSettings";
import IncidentLinkedAlertsPage from "./IncidentLinkedAlertsSettings";
import IncidentMeasurementsPage from "./IncidentMeasurements";
import IncidentOnCallPolicySettingsPage from "./IncidentOnCallPolicySettings";
import IncidentRolesPage from "./IncidentRoles";

export interface ComponentProps extends PageComponentProps {
  initialTabName?: string | undefined;
}

const IncidentFieldsAndWorkflowSettings: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const tabs: Array<Tab> = [
    {
      name: "Custom Fields",
      children: <IncidentCustomFieldsPage {...props} />,
    },
    {
      name: "Incident Roles",
      children: <IncidentRolesPage {...props} />,
    },
    {
      name: "Measurements",
      children: <IncidentMeasurementsPage {...props} />,
    },
    {
      name: "Linked Alerts",
      children: <IncidentLinkedAlertsPage {...props} />,
    },
    {
      name: "Episode Membership",
      children: <IncidentEpisodeMembershipPage {...props} />,
    },
    {
      name: "On-Call Policy",
      children: <IncidentOnCallPolicySettingsPage {...props} />,
    },
  ];

  return (
    <Tabs
      key={props.initialTabName || "default"}
      label="Incident fields and workflow"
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

export default IncidentFieldsAndWorkflowSettings;
