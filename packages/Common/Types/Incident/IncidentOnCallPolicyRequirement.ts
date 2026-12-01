import StartingStageUtil, { StartingStage } from "../../Utils/StartingStage";
import IncidentDeclaredByHandStart from "./IncidentDeclaredByHandStart";

/*
 * REQUIRING AN ON-CALL POLICY WHEN DECLARING AN INCIDENT BY HAND (#11488).
 *
 * By default, picking an on-call policy in Declare Incident, Slack or
 * Microsoft Teams is optional: someone under pressure during an outage can
 * declare an incident and forget to page the responsible team.
 *
 * Each project can require one:
 * Project.requireOnCallPolicyWhenDeclaringIncident, the switch "Require an
 * on-call policy when declaring an incident" on Incidents -> Settings ->
 * Fields & Workflow -> On-Call Policy. It is off for every project, existing
 * and new, so nothing blocks existing flows until a project owner or admin
 * turns it on. Turning it on needs at least one active (unarchived) on-call
 * policy in the project, and while it is on the last active policy cannot be
 * deleted or archived.
 *
 * When on, an incident declared by hand (miscDataProps[declaredByHand] = true)
 * that starts open (StartingStageUtil.pagesOnCall) must select at least one
 * on-call policy — picked in the form, or supplied by the incident template it
 * is declared from:
 *
 *   - Incidents declared already acknowledged or resolved (recording a past or
 *     already-handled incident) never page anyone anyway, so on-call policy
 *     remains optional for them.
 *   - Incidents nobody declares by hand — opened by monitors, alert incident
 *     rules, the API, Terraform, workflows, forms, security cases or OneUptime
 *     AI — are never affected.
 *   - While this setting is on, "Start incidents declared by hand
 *     acknowledged" (#11137) never triggers because every open incident
 *     declared by hand pages an on-call policy.
 *
 * Shared by the server, the dashboard, the chat integrations and their tests.
 */

// The Project column that holds the switch.
export type RequireOnCallPolicyWhenDeclaringIncidentColumn =
  "requireOnCallPolicyWhenDeclaringIncident";

export const REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN: RequireOnCallPolicyWhenDeclaringIncidentColumn =
  "requireOnCallPolicyWhenDeclaringIncident";

export interface RequireOnCallPolicyWhenDeclaringIncidentSetting {
  requireOnCallPolicyWhenDeclaringIncident?: boolean | null | undefined;
}

export interface IncidentOnCallPolicyRequirementCheck {
  // Whether the project's switch is on (isOn).
  isSwitchOn: boolean;
  // Where the incident starts (Open, Acknowledged or Resolved).
  startingStage: StartingStage;
}

export interface IncidentOnCallPolicySatisfactionCheck
  extends IncidentOnCallPolicyRequirementCheck {
  // How many on-call policies the declaration names (picked, or a template's).
  onCallPolicyCount: number;
}

export const INCIDENT_ON_CALL_POLICY_REQUIREMENT_MESSAGES: {
  missingOnCallPolicy: string;
  noActivePolicyToTurnOn: string;
  lastActivePolicyWhileOn: string;
} = {
  missingOnCallPolicy:
    "Select at least one on-call policy to declare this incident. This project requires an on-call policy on every open incident declared by hand.",
  noActivePolicyToTurnOn:
    "Create an active on-call policy before requiring one when declaring an incident, otherwise nobody will be able to declare incidents.",
  lastActivePolicyWhileOn:
    "This project requires an on-call policy when declaring an incident, so at least one active on-call policy must remain. Turn that setting off in Incidents > Settings > Fields & Workflow > On-Call Policy, or add another active on-call policy first.",
};

export default class IncidentOnCallPolicyRequirement {
  /*
   * Only an explicit "on" requires an on-call policy. A project that could not
   * be read, or holds no value, keeps it optional so declaring an incident is
   * never blocked when OneUptime cannot tell.
   */
  public static isOn(
    project:
      | RequireOnCallPolicyWhenDeclaringIncidentSetting
      | null
      | undefined,
  ): boolean {
    return (
      project?.[REQUIRE_ON_CALL_POLICY_WHEN_DECLARING_INCIDENT_COLUMN] === true
    );
  }

  /*
   * Whether a declaration needs at least one on-call policy: the switch is on
   * and the incident starts open (would page on-call). Incidents starting
   * acknowledged or resolved never page anyone, so they stay exempt.
   */
  public static isRequiredForDeclaration(
    check: IncidentOnCallPolicyRequirementCheck,
  ): boolean {
    return check.isSwitchOn && StartingStageUtil.pagesOnCall(check.startingStage);
  }

  /*
   * Whether the declaration satisfies the project's requirement: either no
   * policy is required for it, or at least one policy is named.
   */
  public static isSatisfied(
    check: IncidentOnCallPolicySatisfactionCheck,
  ): boolean {
    if (!this.isRequiredForDeclaration(check)) {
      return true;
    }

    return check.onCallPolicyCount > 0;
  }

  // Counts unique valid on-call policy references, matching IncidentDeclaredByHandStart.
  public static countOnCallPolicies(policies: unknown): number {
    return IncidentDeclaredByHandStart.countOnCallPolicies(policies);
  }
}
