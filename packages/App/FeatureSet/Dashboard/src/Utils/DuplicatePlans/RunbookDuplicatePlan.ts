import Runbook from "Common/Models/DatabaseModels/Runbook";
import RunbookVariable from "Common/Models/DatabaseModels/RunbookVariable";
import {
  DuplicatePlan,
  getCopyNameField,
} from "Common/UI/Components/DuplicateModel/DuplicatePlan";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

const RunbookDuplicatePlan: DuplicatePlan<Runbook> = {
  modelType: Runbook,
  description: translationKey(
    "The copy has this runbook's steps, with its schedule and webhook off. Owners, secret variables and the rules that run it stay with the original.",
  ),
  fields: [getCopyNameField<Runbook>(translationKey("New Runbook Name"))],
  leftOut: [
    // Two runbooks on one schedule would each do the same work.
    "isScheduleEnabled",
    // Its address and secret would be the copy's own: nobody knows them yet.
    "isWebhookEnabled",
  ],
  parts: [
    {
      modelType: RunbookVariable,
      recordColumn: "runbookId",
      // Nobody can read a secret's value: a copy without it would run empty.
      query: { isSecret: false },
      leftOut: ["secretValue"],
      staysWhenNotAllowed: translationKey(
        "Its other variables stay there too, as you may not copy them.",
      ),
    },
  ],
};

export default RunbookDuplicatePlan;
