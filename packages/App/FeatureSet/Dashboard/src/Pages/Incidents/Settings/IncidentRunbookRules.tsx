import PageComponentProps from "../../PageComponentProps";
import ActiveAutomationsCard from "../../../Components/Automation/ActiveAutomationsCard";
import { ActiveAutomationEntityType } from "../../../Components/Automation/ActiveAutomationsUtil";
import RunbookRulesTable from "../../../Components/Runbook/RunbookRulesTable";
import RunbookRuleTriggerEntity from "Common/Types/Runbook/RunbookRuleTriggerEntity";
import React, { FunctionComponent, ReactElement } from "react";

const IncidentRunbookRulesPage: FunctionComponent<
  PageComponentProps
> = (): ReactElement => {
  return (
    <div className="space-y-6">
      <ActiveAutomationsCard entityType={ActiveAutomationEntityType.Incident} />
      <RunbookRulesTable
        triggerEntityType={RunbookRuleTriggerEntity.Incident}
        entityLabel="incident"
      />
    </div>
  );
};

export default IncidentRunbookRulesPage;
