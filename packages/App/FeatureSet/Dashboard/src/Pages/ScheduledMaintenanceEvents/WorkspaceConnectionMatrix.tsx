import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import WorkspaceNotificationRuleTable from "../../Components/Workspace/WorkspaceNotificationRulesTable";
import PageComponentProps from "../PageComponentProps";
import WorkspaceConnectionGate from "../../Components/Workspace/WorkspaceConnectionGate";
import WorkspacePlanLeftoverGate from "../../Components/Workspace/WorkspacePlanLeftoverGate";
import React, { FunctionComponent, ReactElement } from "react";
import NotificationRuleEventType from "Common/Types/Workspace/NotificationRules/EventType";

const ScheduledMaintenanceMatrixPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <WorkspacePlanLeftoverGate
      workspaceType={WorkspaceType.Matrix}
      eventTypes={[NotificationRuleEventType.ScheduledMaintenance]}
    >
      <WorkspaceConnectionGate workspaceType={WorkspaceType.Matrix}>
        <WorkspaceNotificationRuleTable
          workspaceType={WorkspaceType.Matrix}
          eventType={NotificationRuleEventType.ScheduledMaintenance}
        />
      </WorkspaceConnectionGate>
    </WorkspacePlanLeftoverGate>
  );
};

export default ScheduledMaintenanceMatrixPage;
