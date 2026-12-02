import Incident from "../../../Models/DatabaseModels/Incident";
import { INCIDENT_DECLARED_BY_HAND_KEY } from "../../../Types/Incident/IncidentDeclaredByHandStart";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { MarkdownText, mdText } from "../../../Utils/Markdown/FeedMarkdown";
import IncidentStateService from "../../Services/IncidentStateService";
import IncidentDeclaredByHandStartReader from "../Incident/IncidentDeclaredByHandStartReader";
import IncidentOnCallPolicyRequirementReader, {
  ProjectDeclareByHandSettings,
} from "../Incident/IncidentOnCallPolicyRequirementReader";
import logger from "../Logger";

/*
 * "START INCIDENTS DECLARED BY HAND ACKNOWLEDGED" (#11137) AND "REQUIRE AN
 * ON-CALL POLICY WHEN DECLARING AN INCIDENT" (#11488) ON THE CHATS' DECLARE
 * INCIDENT FORMS.
 *
 * Slack's New Incident form and Microsoft Teams' Create New Incident card
 * are declare forms, as Declare Incident in the dashboard is: whoever fills
 * one in is declaring the incident by hand. So both send
 * miscDataProps[INCIDENT_DECLARED_BY_HAND_KEY] with the create, and
 * IncidentService enforces the on-call policy requirement and starts the
 * incident as the project says. Neither form asks for a state, so every
 * incident declared from chat starts open unless the acknowledged-start
 * switch applies.
 *
 * What the person reads:
 *
 *   - while Require an on-call policy is on: On-Call Policy is marked
 *     required on the form (and the form is refused upfront if the member
 *     cannot view any active on-call policy); the acknowledged-start hint is
 *     omitted since leaving it empty is not allowed;
 *   - otherwise, while Start incidents declared by hand acknowledged is on:
 *     under the on-call policies, before they submit: leaving them empty
 *     starts the incident acknowledged, so no one is paged; in the
 *     confirmation, after: it was acknowledged as it was declared, so no one
 *     was paged - said only of an incident that did start acknowledged.
 *
 * Mattermost has no Declare Incident form, so it has nothing to send. The
 * words are in English, as every other chat answer is
 * (WorkspaceActionAnswers, WorkspaceIncidentSubscriberNotification).
 */

export const WORKSPACE_DECLARED_BY_HAND_TEXT: {
  onCallPoliciesHint: string;
  startedAcknowledged: string;
  noAccessibleOnCallPolicies: string;
  onCallPolicyRequiredError: string;
} = {
  onCallPoliciesHint:
    "Leave empty and the incident starts acknowledged, so no one is paged.",
  startedAcknowledged: "Acknowledged as it was declared, so no one was paged.",
  noAccessibleOnCallPolicies:
    "This project requires an on-call policy when declaring an incident, and there are no active on-call policies you can select. Ask a Project Owner or Project Admin for access or declare the incident in OneUptime.",
  onCallPolicyRequiredError: "Select at least one on-call policy.",
};

export default class WorkspaceIncidentDeclaredByHand {
  /*
   * The misc data a chat's declare form creates its incident with: what it
   * sends already (an alert to link, say), saying that it is declared by
   * hand.
   */
  public static withDeclaredByHand(
    miscDataProps?: JSONObject | undefined,
  ): JSONObject {
    return {
      ...(miscDataProps || {}),
      [INCIDENT_DECLARED_BY_HAND_KEY]: true,
    };
  }

  /*
   * Whether the project starts incidents declared by hand acknowledged, read
   * once per form, as OneUptime. Off when it cannot be read: the form then
   * says nothing about it, and opening it never fails over it.
   */
  public static async readIsOn(projectId: ObjectID): Promise<boolean> {
    return await IncidentDeclaredByHandStartReader.isOn(projectId);
  }

  /*
   * Both declare-by-hand settings of the project in one read, for opening
   * Slack's and Microsoft Teams' declare forms.
   */
  public static async readSettings(
    projectId: ObjectID,
  ): Promise<ProjectDeclareByHandSettings> {
    return await IncidentOnCallPolicyRequirementReader.readDeclareByHandSettings(
      projectId,
    );
  }

  /*
   * The hint under the on-call policies: only while Start incidents declared
   * by hand acknowledged is on AND an on-call policy is not required.
   */
  public static getOnCallPoliciesHint(
    isSwitchOn: boolean,
    isOnCallPolicyRequired: boolean = false,
  ): string | undefined {
    if (isOnCallPolicyRequired) {
      return undefined;
    }

    return isSwitchOn
      ? WORKSPACE_DECLARED_BY_HAND_TEXT.onCallPoliciesHint
      : undefined;
  }

  /*
   * The confirmation's line about where the incident started, from the
   * incident as created: said only when it started acknowledged, which a
   * chat's form - it picks no state - leaves to the switch alone. Null
   * otherwise, and when its state cannot be read: the confirmation never
   * guesses, and never fails over it.
   */
  public static async getConfirmationLine(data: {
    projectId: ObjectID;
    created: Incident;
  }): Promise<MarkdownText | null> {
    const incidentStateId: ObjectID | undefined =
      data.created.currentIncidentStateId;

    if (!incidentStateId || !incidentStateId.toString()) {
      return null;
    }

    try {
      const isAcknowledged: boolean =
        await IncidentStateService.isAcknowledgedIncidentState({
          projectId: data.projectId,
          incidentStateId: incidentStateId,
        });

      return isAcknowledged
        ? mdText`${WORKSPACE_DECLARED_BY_HAND_TEXT.startedAcknowledged}`
        : null;
    } catch (err) {
      logger.debug(
        "Could not read whether an incident declared from a chat started acknowledged",
      );
      logger.debug(err);
      return null;
    }
  }
}
