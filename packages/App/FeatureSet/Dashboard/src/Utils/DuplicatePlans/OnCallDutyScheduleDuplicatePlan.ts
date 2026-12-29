import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import OnCallDutyPolicyScheduleLayer from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import {
  DuplicatePlan,
  getCopyNameField,
} from "Common/UI/Components/DuplicateModel/DuplicatePlan";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

const OnCallDutyScheduleDuplicatePlan: DuplicatePlan<OnCallDutyPolicySchedule> =
  {
    modelType: OnCallDutyPolicySchedule,
    description: translationKey(
      "The copy has this schedule's layers and the people in them. Owners, overrides, calendar links and its place in on-call policies stay with the original.",
    ),
    fields: [
      getCopyNameField<OnCallDutyPolicySchedule>(
        translationKey("New Schedule Name"),
      ),
    ],
    leftOut: [],
    parts: [
      {
        modelType: OnCallDutyPolicyScheduleLayer,
        recordColumn: "onCallDutyPolicyScheduleId",
      },
      {
        modelType: OnCallDutyPolicyScheduleLayerUser,
        recordColumn: "onCallDutyPolicyScheduleId",
      },
    ],
  };

export default OnCallDutyScheduleDuplicatePlan;
