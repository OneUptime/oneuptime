import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import WorkspaceNotificationRuleTable from "../../Components/Workspace/WorkspaceNotificationRulesTable";
import PageComponentProps from "../PageComponentProps";
import WorkspaceConnectionGate from "../../Components/Workspace/WorkspaceConnectionGate";
import WorkspacePlanLeftoverGate from "../../Components/Workspace/WorkspacePlanLeftoverGate";
import React, { FunctionComponent, ReactElement } from "react";
import NotificationRuleEventType from "Common/Types/Workspace/NotificationRules/EventType";
import { SECURITY_EVENTS_WORKSPACE_EVENT_TYPES } from "../../Utils/SecurityEventsNavigation";

const SecurityEventsWorkspaceConnectionMatrix: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <WorkspacePlanLeftoverGate
      workspaceType={WorkspaceType.Matrix}
      eventTypes={[
        NotificationRuleEventType.SecurityCase,
        NotificationRuleEventType.SecurityHunt,
      ]}
    >
      <WorkspaceConnectionGate workspaceType={WorkspaceType.Matrix}>
        <div className="space-y-6">
          {SECURITY_EVENTS_WORKSPACE_EVENT_TYPES.map(
            (eventType: NotificationRuleEventType): ReactElement => {
              return (
                <WorkspaceNotificationRuleTable
                  key={eventType}
                  workspaceType={WorkspaceType.Matrix}
                  eventType={eventType}
                />
              );
            },
          )}
        </div>
      </WorkspaceConnectionGate>
    </WorkspacePlanLeftoverGate>
  );
};

export default SecurityEventsWorkspaceConnectionMatrix;
