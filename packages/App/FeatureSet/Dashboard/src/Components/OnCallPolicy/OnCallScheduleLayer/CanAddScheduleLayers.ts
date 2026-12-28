import OnCallDutyPolicyScheduleLayer from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayer";
import OnCallDutyPolicyScheduleLayerUser from "Common/Models/DatabaseModels/OnCallDutyPolicyScheduleLayerUser";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";

/*
 * Whether the reader may add a layer and the people in it, asked in one
 * place by the two pages that start a schedule's first layer for them:
 *
 * - the schedules page offers "Who takes turns?" only then, since its
 *   answer becomes the first layer, created as the reader;
 * - a schedule's Layers page stages Layer 1 for a schedule with none only
 *   then (#13777), since nobody else could save it.
 *
 * False until the reader's permissions have loaded.
 */
export function canAddScheduleLayers(): boolean {
  return (
    PermissionGate.check(
      new OnCallDutyPolicyScheduleLayer(),
      ModelAction.Create,
    ).isAllowed &&
    PermissionGate.check(
      new OnCallDutyPolicyScheduleLayerUser(),
      ModelAction.Create,
    ).isAllowed
  );
}
