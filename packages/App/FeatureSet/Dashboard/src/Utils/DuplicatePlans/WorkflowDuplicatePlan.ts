import Workflow from "Common/Models/DatabaseModels/Workflow";
import {
  DuplicatePlan,
  getCopyNameField,
} from "Common/UI/Components/DuplicateModel/DuplicatePlan";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

const WorkflowDuplicatePlan: DuplicatePlan<Workflow> = {
  modelType: Workflow,
  description: translationKey(
    "The copy has this workflow's steps, description and labels, and starts off. Variables, Run As, the webhook secret and owners stay with the original.",
  ),
  fields: [getCopyNameField<Workflow>(translationKey("New Workflow Name"))],
  leftOut: [
    // Two workflows with one trigger would each do the same work.
    "isEnabled",
    // Whoever makes the copy chooses what it runs as, as its giver (#9695).
    "runAs",
    "runAsCustomRoleId",
    // Nobody can read it.
    "webhookSigningSecret",
    // What starts it from outside: the copy gets addresses of its own.
    "webhookSecretKey",
    "incomingEmailSecretKey",
  ],
  // Its variables are no part of the copy: nobody can read what they hold.
  parts: [],
};

export default WorkflowDuplicatePlan;
