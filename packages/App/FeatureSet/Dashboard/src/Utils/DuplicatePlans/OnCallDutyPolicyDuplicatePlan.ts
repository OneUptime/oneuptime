import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicyEscalationRule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRule";
import OnCallDutyPolicyEscalationRuleSchedule from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleSchedule";
import OnCallDutyPolicyEscalationRuleTeam from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleTeam";
import OnCallDutyPolicyEscalationRuleUser from "Common/Models/DatabaseModels/OnCallDutyPolicyEscalationRuleUser";
import NotNull from "Common/Types/BaseDatabase/NotNull";
import {
  DuplicatePlan,
  getCopyNameField,
} from "Common/UI/Components/DuplicateModel/DuplicatePlan";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

const OnCallDutyPolicyDuplicatePlan: DuplicatePlan<OnCallDutyPolicy> = {
  modelType: OnCallDutyPolicy,
  description: translationKey(
    "The copy has this policy's escalation rules and pages the same people. Owners and user overrides stay with the original.",
  ),
  fields: [
    getCopyNameField<OnCallDutyPolicy>(translationKey("New Policy Name")),
  ],
  leftOut: [],
  parts: [
    {
      modelType: OnCallDutyPolicyEscalationRule,
      recordColumn: "onCallDutyPolicyId",
    },
    // An old row can name nobody: it pages nobody, and no new one may be so.
    {
      modelType: OnCallDutyPolicyEscalationRuleSchedule,
      recordColumn: "onCallDutyPolicyId",
      query: { onCallDutyPolicyScheduleId: new NotNull() },
    },
    {
      modelType: OnCallDutyPolicyEscalationRuleTeam,
      recordColumn: "onCallDutyPolicyId",
      query: { teamId: new NotNull() },
    },
    {
      modelType: OnCallDutyPolicyEscalationRuleUser,
      recordColumn: "onCallDutyPolicyId",
      query: { userId: new NotNull() },
    },
  ],
};

export default OnCallDutyPolicyDuplicatePlan;
