import Tabs from "Common/UI/Components/Tabs/Tabs";
import { Tab, TabsVariant } from "Common/UI/Components/Tabs/Tab";
import React, { FunctionComponent, ReactElement } from "react";
import PageComponentProps from "../../PageComponentProps";
import IncidentNoteTemplatesPage from "./IncidentNoteTemplates";
import IncidentPostmortemStatusesPage from "./IncidentPostmortemStatuses";
import IncidentPostmortemTemplatesPage from "./IncidentPostmortemTemplates";
import IncidentPublicNoteApprovalPage from "./IncidentPublicNoteApproval";
import IncidentSubscriberNotificationsPage from "./IncidentSubscriberNotificationsSettings";
import IncidentTemplatesPage from "./IncidentTemplates";

export interface ComponentProps extends PageComponentProps {
  initialTabName?: string | undefined;
}

const IncidentTemplatesAndNotesSettings: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const tabs: Array<Tab> = [
    {
      name: "Incident Templates",
      children: <IncidentTemplatesPage {...props} />,
    },
    {
      name: "Note Templates",
      children: <IncidentNoteTemplatesPage {...props} />,
    },
    {
      name: "Public Note Approval",
      children: <IncidentPublicNoteApprovalPage {...props} />,
    },
    {
      name: "Subscriber Notifications",
      children: <IncidentSubscriberNotificationsPage {...props} />,
    },
    {
      name: "Postmortem Templates",
      children: <IncidentPostmortemTemplatesPage {...props} />,
    },
    {
      name: "Postmortem Statuses",
      children: <IncidentPostmortemStatusesPage {...props} />,
    },
  ];

  return (
    <Tabs
      key={props.initialTabName || "default"}
      label="Incident templates and notes"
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

export default IncidentTemplatesAndNotesSettings;
