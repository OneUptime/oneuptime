import WorkspaceLiveMessage from "../../../Models/DatabaseModels/WorkspaceLiveMessage";
import ObjectID from "../../../Types/ObjectID";
import WorkspaceLiveMessageKey, {
  WorkspaceLiveMessageAnnouncementRecordType,
} from "../../../Types/Workspace/WorkspaceLiveMessageKey";
import WorkspaceType from "../../../Types/Workspace/WorkspaceType";
import WorkspaceLiveMessageService from "../../Services/WorkspaceLiveMessageService";
import type { NotificationFor } from "../../Services/WorkspaceNotificationRuleService";
import logger, { LogAttributes } from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import WorkspaceRecordThreads from "./LiveMessages/WorkspaceRecordThreads";

/*
 * WHAT A RECORD'S CREATED CARD SAYS, SO ITS CHANNEL IS NOT TOLD AGAIN
 * (#13787).
 *
 * Declaring an incident from an alert, in a project with an owner rule and
 * a primary incident role, posted four messages in its channel in the same
 * second: "Incident Created", then "declared from 1 alert", "added team
 * Overseers to the Incident as the owner" and "took the Incident Commander
 * role" - four notifications before anybody had read the first. The three
 * after it were not news: they were how the incident started.
 *
 * Its Created card says them now, as lines under its divider
 * (WorkspaceCreatedCardLines): who holds which role, who owns it, the
 * alerts linked to it and the alert incident rule that declared it - and,
 * for an alert, an episode or a maintenance event, who owns it. A message
 * that would say one of them again is not posted in a channel whose card
 * says it already. The record's feed in OneUptime keeps every entry.
 *
 * Nothing waits for the card that did not wait before, and no message is
 * left out of a channel unless the card there says what it says:
 *
 *   - A message that says one of these things names it
 *     (FeedWorkspaceNotification.createdCardFacts): "OwnerTeam:<id>",
 *     "Role:<role id>:<user id>", "LinkedAlert:<id>", ...
 *   - The card is posted with the facts it shows, and they are kept with
 *     it in each channel it is posted in (WorkspaceLiveMessageData
 *     .createdCardFacts), as it was first posted: an edit of the card never
 *     changes them, so a change made after it was read is still told.
 *   - A message held back until the card was out (WorkspaceCreatedMessage
 *     First) was made before the card was posted; when its turn comes, it
 *     is left out of each channel whose card, as kept, shows every fact it
 *     names (whereShown), and posted everywhere else, as it always was: a
 *     channel the card was not posted in or not kept for, or whose card read
 *     the record before the fact came in - the Incident Commander a person
 *     picks as the incident's page opens, a moment too late. One whose card
 *     cannot be read is posted. A message made after the card, or not held
 *     for it, is always posted.
 *
 * So each channel hears of the record once, with who is on it, and then of
 * what changes.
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

// A channel - or a Microsoft Teams chat - a record's Created card was posted in.
export interface WorkspaceCreatedCardChannel {
  workspaceType: WorkspaceType;
  channelId: string;
}

// Where a message's facts are on the record's Created card already.
export interface WorkspaceCreatedCardCoverage {
  // The channels whose card shows every fact: the message is not posted there.
  shownIn: Array<WorkspaceCreatedCardChannel>;
  /*
   * A channel's card shows not every one of them - it read the record
   * before they came in: the card is drawn again, and shows them now.
   */
  isMissingFromACard: boolean;
}

// The record a message is about, as its Created card is kept: its kind and its id.
export interface WorkspaceCreatedCardRecord {
  recordType: WorkspaceLiveMessageAnnouncementRecordType;
  recordId: ObjectID;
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
   * The record whose Created card a message about `notificationFor` is
   * checked against, in the order WorkspaceRecordThreads reads it: null for
   * a kind of record with no card (a monitor, an on-call policy).
   */
  public static getRecord(
    notificationFor: NotificationFor | undefined,
  ): WorkspaceCreatedCardRecord | null {
    return WorkspaceLiveMessageKey.parseRecordAnnouncement(
      WorkspaceRecordThreads.getAnnouncementKey(notificationFor) || undefined,
    );
  }

  /*
   * Where a message held back until its record's Created card was posted
   * says nothing new: the channels whose card, as kept, shows every fact it
   * names (`facts`) - and whether a card somewhere shows not every one.
   * Nowhere for a message that names none, a record with no card, a card
   * kept nowhere, a card posted before cards showed facts, and when the
   * kept cards cannot be read: the message is posted there, as every
   * message was. Never throws.
   */
  @CaptureSpan()
  public static async whereShown(data: {
    projectId: ObjectID;
    notificationFor: NotificationFor;
    facts: ReadonlyArray<string> | undefined;
  }): Promise<WorkspaceCreatedCardCoverage> {
    const coverage: WorkspaceCreatedCardCoverage = {
      shownIn: [],
      isMissingFromACard: false,
    };

    const facts: Array<string> = this.cleanFacts(data.facts);

    if (facts.length === 0) {
      return coverage;
    }

    const messageKey: string | null = WorkspaceRecordThreads.getAnnouncementKey(
      data.notificationFor,
    );

    if (!messageKey) {
      return coverage;
    }

    let kept: Array<WorkspaceLiveMessage> = [];

    try {
      kept = await WorkspaceLiveMessageService.findByMessageKey({
        projectId: data.projectId,
        messageKey: messageKey,
      });
    } catch (err) {
      logger.error(
        `Could not read what a record's Created card says, so a message held for it is posted: ${err}`,
        {
          projectId: data.projectId.toString(),
        } as LogAttributes,
      );

      return coverage;
    }

    // What each channel's card shows: a channel may keep more than one post of it.
    const shownByChannel: Map<
      string,
      { channel: WorkspaceCreatedCardChannel; shown: Set<string> }
    > = new Map();

    for (const keptMessage of kept) {
      const cardFacts: unknown = keptMessage.messageData?.createdCardFacts;

      /*
       * A card posted before cards showed facts, or a thread's first post
       * in a channel the card never reached (WorkspaceRecordThreads): it
       * shows none of them.
       */
      if (
        !Array.isArray(cardFacts) ||
        !keptMessage.workspaceType ||
        !keptMessage.channelId
      ) {
        continue;
      }

      const key: string = `${keptMessage.workspaceType}:${keptMessage.channelId}`;

      if (!shownByChannel.has(key)) {
        shownByChannel.set(key, {
          channel: {
            workspaceType: keptMessage.workspaceType,
            channelId: keptMessage.channelId,
          },
          shown: new Set<string>(),
        });
      }

      for (const fact of this.cleanFacts(cardFacts)) {
        shownByChannel.get(key)!.shown.add(fact);
      }
    }

    for (const entry of shownByChannel.values()) {
      const showsEvery: boolean = facts.every((fact: string): boolean => {
        return entry.shown.has(fact);
      });

      if (showsEvery) {
        coverage.shownIn.push(entry.channel);
      } else {
        coverage.isMissingFromACard = true;
      }
    }

    return coverage;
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
