import WorkspaceLiveMessage from "../../../Models/DatabaseModels/WorkspaceLiveMessage";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceLiveMessageService from "../../Services/WorkspaceLiveMessageService";
import type { NotificationFor } from "../../Services/WorkspaceNotificationRuleService";
import logger, { LogAttributes } from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import WorkspaceRecordThreads from "./LiveMessages/WorkspaceRecordThreads";

/*
 * WHAT A RECORD'S CREATED CARD SAYS, SO IT IS NOT SAID AGAIN (#13787).
 *
 * Declaring an incident from an alert, in a project with an owner rule and
 * a default Incident Commander, posted four messages in its channel in the
 * same second: "Incident Created", then "declared from 1 alert", "added
 * team Overseers to the Incident as the owner" and "took the Incident
 * Commander role" - four notifications before anybody had read the first.
 * The three after it were not news: they were how the incident started.
 *
 * Its Created card says them now, as lines under its divider
 * (WorkspaceCreatedCardLines): who holds which role, who owns it, the
 * alerts linked to it and the alert incident rule that declared it - and,
 * for an alert, an episode or a maintenance event, who owns it. And the
 * messages that would have said them one at a time are not posted to the
 * channels, as long as the card says what they say. The record's feed in
 * OneUptime keeps every entry.
 *
 * Nothing waits for the card that did not wait before, and no message is
 * dropped unless the card that says it was posted:
 *
 *   - A message that says one of these things names it
 *     (FeedWorkspaceNotification.createdCardFacts): "OwnerTeam:<id>",
 *     "Role:<role id>:<user id>", "LinkedAlert:<id>", ...
 *   - The card is posted with the facts it shows, and they are kept with
 *     it wherever it is posted (WorkspaceLiveMessageData.createdCardFacts),
 *     as it was first posted: an edit of the card never changes them.
 *   - A message held back until the card was out (WorkspaceCreatedMessage
 *     First) was made before the card was posted; when its turn comes, it
 *     is not posted if the card, as kept, shows every fact it names
 *     (areShownOnCard). Everything else is posted, as it always was: a
 *     message made after the card, or not held for it; one whose fact came
 *     in after the card read the record - the Incident Commander a person
 *     picks as the incident's page opens, a moment too late; one about a
 *     record whose card was posted nowhere, or not kept; one asked about
 *     when the kept cards cannot be read.
 *
 * So the channel hears of the record once, with who is on it, and of what
 * changes after that.
 */

// The kinds of fact a Created card shows (WorkspaceCreatedCardLines).
export enum WorkspaceCreatedCardFactKind {
  OwnerUser = "OwnerUser",
  OwnerTeam = "OwnerTeam",
  // An incident role and who holds it.
  Role = "Role",
  LinkedAlert = "LinkedAlert",
  // The alert incident rule that declared the incident.
  AlertIncidentRule = "AlertIncidentRule",
}

export default class WorkspaceCreatedCardFacts {
  // A person who owns the record.
  public static ownerUser(userId: ObjectID): string {
    return this.fact(WorkspaceCreatedCardFactKind.OwnerUser, [userId]);
  }

  // A team that owns the record.
  public static ownerTeam(teamId: ObjectID): string {
    return this.fact(WorkspaceCreatedCardFactKind.OwnerTeam, [teamId]);
  }

  // A person holding one of an incident's roles: the role and the person.
  public static role(data: { roleId: ObjectID; userId: ObjectID }): string {
    return this.fact(WorkspaceCreatedCardFactKind.Role, [
      data.roleId,
      data.userId,
    ]);
  }

  // An alert linked to an incident.
  public static linkedAlert(alertId: ObjectID): string {
    return this.fact(WorkspaceCreatedCardFactKind.LinkedAlert, [alertId]);
  }

  // The alert incident rule that declared an incident.
  public static alertIncidentRule(ruleId: ObjectID): string {
    return this.fact(WorkspaceCreatedCardFactKind.AlertIncidentRule, [ruleId]);
  }

  /*
   * Whether a message held back until its record's Created card was posted
   * says nothing the card does not: every fact it names (`facts`) is among
   * those kept with the card, wherever it was posted. False for a message
   * that names none, a record with no card, a card kept nowhere, and when
   * the kept cards cannot be read: the message is posted then, as every
   * message was. Never throws.
   */
  @CaptureSpan()
  public static async areShownOnCard(data: {
    projectId: ObjectID;
    notificationFor: NotificationFor;
    facts: ReadonlyArray<string> | undefined;
  }): Promise<boolean> {
    const facts: Array<string> = this.cleanFacts(data.facts);

    if (facts.length === 0) {
      return false;
    }

    const messageKey: string | null = WorkspaceRecordThreads.getAnnouncementKey(
      data.notificationFor,
    );

    if (!messageKey) {
      return false;
    }

    try {
      const kept: Array<WorkspaceLiveMessage> =
        await WorkspaceLiveMessageService.findByMessageKey({
          projectId: data.projectId,
          messageKey: messageKey,
        });

      const shown: Set<string> = new Set<string>();

      for (const keptMessage of kept) {
        for (const fact of this.cleanFacts(
          keptMessage.messageData?.createdCardFacts,
        )) {
          shown.add(fact);
        }
      }

      return facts.every((fact: string): boolean => {
        return shown.has(fact);
      });
    } catch (err) {
      logger.error(
        `Could not read what a record's Created card says, so a message held for it is posted: ${err}`,
        {
          projectId: data.projectId.toString(),
        } as LogAttributes,
      );

      return false;
    }
  }

  /*
   * The facts a list holds, each once, as text: what a stored message or a
   * kept card holds is read back from JSON, and anything else in it is not
   * a fact.
   */
  public static cleanFacts(facts: unknown): Array<string> {
    if (!Array.isArray(facts)) {
      return [];
    }

    const clean: Array<string> = [];

    for (const fact of facts) {
      if (typeof fact === "string" && fact.trim() && !clean.includes(fact)) {
        clean.push(fact);
      }
    }

    return clean;
  }

  // "<kind>:<id>[:<id>]", ids in lower case, so a fact reads the same however its ids were written.
  private static fact(
    kind: WorkspaceCreatedCardFactKind,
    ids: Array<ObjectID>,
  ): string {
    return [
      kind,
      ...ids.map((id: ObjectID): string => {
        return id.toString().trim().toLowerCase();
      }),
    ].join(":");
  }
}
