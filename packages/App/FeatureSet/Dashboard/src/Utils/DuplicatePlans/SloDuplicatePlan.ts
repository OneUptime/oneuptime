import Monitor from "Common/Models/DatabaseModels/Monitor";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import ServiceLevelObjectiveBurnRateRule from "Common/Models/DatabaseModels/ServiceLevelObjectiveBurnRateRule";
import ServiceLevelObjectiveErrorBudgetPolicyTier from "Common/Models/DatabaseModels/ServiceLevelObjectiveErrorBudgetPolicyTier";
import ServiceLevelObjectiveMonitorRule from "Common/Models/DatabaseModels/ServiceLevelObjectiveMonitorRule";
import { JSONObject } from "Common/Types/JSON";
import {
  DuplicatePlan,
  getCopyNameField,
} from "Common/UI/Components/DuplicateModel/DuplicatePlan";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * The monitors somebody picked. Those the objective's rules added are among
 * its monitors too: the copy's own rules add them there, and take them off
 * again as the original's do.
 */
function keepPickedMonitors(
  copy: ServiceLevelObjective,
  original: ServiceLevelObjective,
): void {
  const addedByRules: Set<string> = new Set<string>(
    (original.autoAddedMonitors || []).map((monitor: Monitor): string => {
      return String(monitor._id);
    }),
  );

  copy.monitors = (original.monitors || []).filter(
    (monitor: Monitor): boolean => {
      return !addedByRules.has(String(monitor._id));
    },
  );
}

const SloDuplicatePlan: DuplicatePlan<ServiceLevelObjective> = {
  modelType: ServiceLevelObjective,
  description: translationKey(
    "The copy has this SLO's settings, burn rate rules, error budget policy and monitor rules. Owners and history stay with the original.",
  ),
  fields: [
    getCopyNameField<ServiceLevelObjective>(translationKey("New SLO Name")),
    {
      field: {
        isEnabled: true,
      },
      /*
       * Off by default, as a copy of a monitor is: the copy's burn rate rules
       * would alert on the original's problem a second time.
       */
      title: "Start with evaluation on",
      description:
        "Left off, the copy does not alert twice for the same problem. Turn evaluation on later from its Settings.",
      fieldType: FormFieldSchemaType.Toggle,
      defaultValue: false,
      required: false,
    },
  ],
  leftOut: [
    // Picked monitors by label before there were rules: it is a rule by now.
    "monitorLabels",
  ],
  parts: [
    {
      modelType: ServiceLevelObjectiveBurnRateRule,
      recordColumn: "serviceLevelObjectiveId",
    },
    {
      modelType: ServiceLevelObjectiveErrorBudgetPolicyTier,
      recordColumn: "serviceLevelObjectiveId",
    },
    {
      modelType: ServiceLevelObjectiveMonitorRule,
      recordColumn: "serviceLevelObjectiveId",
    },
  ],
  alsoRead: ["autoAddedMonitors"],
  prepareCopy: keepPickedMonitors,
  getMiscDataProps: (): JSONObject => {
    // The original's rules follow, in place of the ones a new SLO gets.
    return { withoutDefaultBurnRateRules: true };
  },
};

export default SloDuplicatePlan;
