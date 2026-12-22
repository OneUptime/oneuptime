import PageComponentProps from "../../PageComponentProps";
import ActiveAutomationsCard from "../../../Components/Automation/ActiveAutomationsCard";
import { ActiveAutomationEntityType } from "../../../Components/Automation/ActiveAutomationsUtil";
import RunbookRulesTable from "../../../Components/Runbook/RunbookRulesTable";
import RunbookRuleTriggerEntity from "Common/Types/Runbook/RunbookRuleTriggerEntity";
import React, { FunctionComponent, ReactElement } from "react";

const ScheduledMaintenanceRunbookRulesPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <div className="space-y-6">
      <ActiveAutomationsCard
        entityType={ActiveAutomationEntityType.ScheduledMaintenance}
      />
      <RunbookRulesTable
        triggerEntityType={RunbookRuleTriggerEntity.ScheduledMaintenance}
        entityLabel="maintenance event"
      />
    </div>
  );
};

export default ScheduledMaintenanceRunbookRulesPage;
