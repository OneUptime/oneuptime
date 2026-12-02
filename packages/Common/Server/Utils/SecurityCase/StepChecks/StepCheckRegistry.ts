import { isResponseStepOfKind } from "../../../../Utils/SecurityCase/ResponsePlan/ResponsePlanKeys";
import BlockAddressStepCheck from "./BlockAddressStepCheck";
import {
  ContainHostStepCheck,
  ContainUserStepCheck,
} from "./ContainStepChecks";
import FalsePositiveStepCheck from "./FalsePositiveStepCheck";
import FixAccountChangesStepCheck from "./FixAccountChangesStepCheck";
import {
  FixCredentialsStepCheck,
  FixMfaStepCheck,
} from "./FixAccountStepChecks";
import FixRouteStepCheck from "./FixRouteStepCheck";
import IncidentStepCheck from "./IncidentStepCheck";
import {
  BlockAddressEverywhereStepCheck,
  BlockDomainStepCheck,
  QuarantineFileStepCheck,
} from "./IndicatorBlockStepChecks";
import RequestsStepCheck from "./RequestsStepCheck";
import { StepCheck } from "./StepCheck";

/*
 * THE KINDS OF RESPONSE PLAN STEP ONEUPTIME CHECKS ITSELF (#10340), one
 * module a kind. A step of any other kind - a rule's own step, a Fix step
 * OneUptime cannot read back (persistence) - is a person's to tick.
 * Blocking a domain, a file or a command-and-control address on every
 * machine is read back from the blocklist (#10346), and the account
 * changes an attack made from the identity products (#10603).
 *
 * A new kind of step plugs in here: a StepCheck whose `kind` is the start
 * of the step's key (Utils/SecurityCase/ResponsePlan/ResponsePlanKeys), and
 * whose evidence comes through StepCheckEvidence.
 *
 * Listed on first use, never as this module loads: each check is its own
 * module's, and those reach this one back through the services they read,
 * so loaded first - BlockAddressStepCheck, say - they left their checks
 * still loading when this module did, and a list made then held undefined
 * for them for the life of the process (#11566).
 */
let stepChecks: ReadonlyArray<StepCheck> | null = null;

export function getStepChecks(): ReadonlyArray<StepCheck> {
  if (!stepChecks) {
    stepChecks = [
      BlockAddressStepCheck,
      RequestsStepCheck,
      FalsePositiveStepCheck,
      ContainUserStepCheck,
      ContainHostStepCheck,
      BlockDomainStepCheck,
      QuarantineFileStepCheck,
      BlockAddressEverywhereStepCheck,
      IncidentStepCheck,
      // The Fix steps (#10347): the route turns the attack away, the password, MFA.
      FixRouteStepCheck,
      FixCredentialsStepCheck,
      FixMfaStepCheck,
      // What the attack changed on accounts, undone (#10603).
      FixAccountChangesStepCheck,
    ];
  }

  return stepChecks;
}

// The check of a step, by its key; null for a kind OneUptime does not check.
export function getStepCheck(
  stepKey: string,
  checks: ReadonlyArray<StepCheck> = getStepChecks(),
): StepCheck | null {
  return (
    checks.find((check: StepCheck): boolean => {
      return isResponseStepOfKind(stepKey, check.kind);
    }) || null
  );
}
