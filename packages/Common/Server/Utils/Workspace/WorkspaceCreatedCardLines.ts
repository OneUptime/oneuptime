import Alert from "../../../Models/DatabaseModels/Alert";
import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentAlert from "../../../Models/DatabaseModels/IncidentAlert";
import IncidentMember from "../../../Models/DatabaseModels/IncidentMember";
import Team from "../../../Models/DatabaseModels/Team";
import User from "../../../Models/DatabaseModels/User";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import { ALERT_INCIDENT_RULE_KIND } from "../../../Types/Incident/IncidentAlertLink";
import ObjectID from "../../../Types/ObjectID";
import { WorkspaceLiveMessageAnnouncementRecordType } from "../../../Types/Workspace/WorkspaceLiveMessageKey";
import {
  WorkspaceMessageBlock,
  WorkspacePayloadContext,
} from "../../../Types/Workspace/WorkspaceMessagePayload";
import FeedMarkdown, {
  MarkdownText,
  mdText,
} from "../../../Utils/Markdown/FeedMarkdown";
import AlertService from "../../Services/AlertService";
import IncidentAlertService from "../../Services/IncidentAlertService";
import IncidentMemberService from "../../Services/IncidentMemberService";
import IncidentService from "../../Services/IncidentService";
import type { MessageBlocksByWorkspaceType } from "../../Services/WorkspaceNotificationRuleService";
import FeedPersonName from "../Feed/FeedPersonName";
import { FEED_NOBODY_NAMED } from "../Feed/FeedPersonNameRule";
import logger, { LogAttributes } from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import WorkspaceCreatedCardFacts from "./WorkspaceCreatedCardFacts";
import WorkspaceIncidentActions, {
  WorkspaceIncidentRoleHolder,
} from "./WorkspaceIncidentActions";
import WorkspaceRecordOwners, { OwnedRecordKey } from "./WorkspaceRecordOwners";

/*
 * WHO IS ON A RECORD, AND WHAT IT CAME FROM, ON ITS CREATED CARD (#13787).
 *
 * A responder who opens a new incident's channel wants to know, before
 * anything else, who is leading it and who owns it. Those used to follow
 * the card as messages of their own, each a notification, in the same
 * second (WorkspaceCreatedCardFacts says why they no longer do). Now the
 * card says them, a line each, under its divider and above its buttons:
 *
 *   👤 Incident Commander: **Ana Lee** · Scribe: **Bob Ray**
 *   👥 Owners: **Overseers** (team) and **Ana Lee**
 *   🔗 Linked alert: **[Alert ALT-69](…)**: Checkout latency
 *   🚨 Declared by Alert Incident Rule **Checkout**
 *
 * An incident has all four, each when it has something to say; an alert,
 * an episode and a maintenance event have their owners. Small text
 * (context blocks), as the card's state line is, in every workspace that
 * draws the card: Slack, Microsoft Teams, Mattermost and Matrix.
 *
 * The lines are channel-only - the record's feed in OneUptime keeps its
 * own entries - and read again each time the card is drawn: posted, and
 * edited for a state change or a change of owners or roles
 * (WorkspaceRecordAnnouncementCard), so the card says who is on the record
 * now. A person is named as every channel line names them (FeedPersonName:
 * never by their address), a team by its name, an alert by its number,
 * linked, and its title unless it is private.
 *
 * Each line comes with what it says (facts), which the card is posted with
 * and the messages held for it are checked against. A line names
 * MOST_NAMED_IN_A_LINE at most and counts the rest; what it counts is
 * among its facts too, and its own messages are not posted again. A read
 * that fails leaves its line out, and its facts: the messages that say
 * them are posted.
 */

// What a record's Created card says of who is on it: its lines, and what they say.
export interface WorkspaceCreatedCard {
  // In order, each one line of small text.
  lines: Array<MarkdownText>;
  // What the lines say (WorkspaceCreatedCardFacts): kept with the card where it is posted.
  facts: Array<string>;
}

// The field each kind of card's record keeps its owners by (WorkspaceRecordOwners).
const OWNED_RECORD_KEY: Readonly<
  Record<WorkspaceLiveMessageAnnouncementRecordType, OwnedRecordKey>
> = {
  [WorkspaceLiveMessageAnnouncementRecordType.Incident]: "incidentId",
  [WorkspaceLiveMessageAnnouncementRecordType.Alert]: "alertId",
  [WorkspaceLiveMessageAnnouncementRecordType.IncidentEpisode]:
    "incidentEpisodeId",
  [WorkspaceLiveMessageAnnouncementRecordType.AlertEpisode]: "alertEpisodeId",
  [WorkspaceLiveMessageAnnouncementRecordType.ScheduledMaintenance]:
    "scheduledMaintenanceId",
};

export default class WorkspaceCreatedCardLines {
  // The most people, teams or alerts a line names: the rest are counted.
  public static readonly MOST_NAMED_IN_A_LINE: number = 8;

  /*
   * The most rows of each kind read for a card: the owners, roles and
   * alerts after them are neither named nor counted, and the messages
   * that say them are posted.
   */
  public static readonly MOST_ROWS_READ: number = 100;

  /*
   * What the record's Created card says of who is on it now, and what it
   * came from: its lines and their facts. Never throws: a part that cannot
   * be read is left out.
   */
  @CaptureSpan()
  public static async read(data: {
    projectId: ObjectID;
    recordType: WorkspaceLiveMessageAnnouncementRecordType;
    recordId: ObjectID;
  }): Promise<WorkspaceCreatedCard> {
    const card: WorkspaceCreatedCard = { lines: [], facts: [] };

    const isIncident: boolean =
      data.recordType === WorkspaceLiveMessageAnnouncementRecordType.Incident;

    if (isIncident) {
      await this.addPart(card, data, "roles", () => {
        return this.readRoles({
          projectId: data.projectId,
          incidentId: data.recordId,
        });
      });
    }

    await this.addPart(card, data, "owners", () => {
      return this.readOwners({
        projectId: data.projectId,
        recordKey: OWNED_RECORD_KEY[data.recordType],
        recordId: data.recordId,
      });
    });

    if (isIncident) {
      const factsBeforeAlerts: number = card.facts.length;

      await this.addPart(card, data, "linked alerts", () => {
        return this.readLinkedAlerts({
          projectId: data.projectId,
          incidentId: data.recordId,
        });
      });

      /*
       * An alert incident rule declares an incident from its alerts: the
       * card names the rule with them, and an incident with no alert linked
       * - nearly every one - is not read again for it.
       */
      if (card.facts.length > factsBeforeAlerts) {
        await this.addPart(card, data, "alert incident rule", () => {
          return this.readAlertIncidentRule({
            incidentId: data.recordId,
          });
        });
      }
    }

    return card;
  }

  // The card's lines as the blocks a workspace draws: small text, a block a line.
  public static getBlocks(
    card: WorkspaceCreatedCard | null | undefined,
  ): Array<WorkspacePayloadContext> {
    return (card?.lines || [])
      .filter((line: MarkdownText): boolean => {
        return !line.isEmpty();
      })
      .map((line: MarkdownText): WorkspacePayloadContext => {
        return {
          _type: "WorkspacePayloadContext",
          text: line.toString(),
        };
      });
  }

  /*
   * What follows a record's Created message, with the card's lines: right
   * after its divider - the state line an edit adds goes above them - or
   * first, when it opens with none.
   */
  public static withLines(data: {
    blocks: Array<WorkspaceMessageBlock>;
    card: WorkspaceCreatedCard | null | undefined;
  }): Array<WorkspaceMessageBlock> {
    const lines: Array<WorkspacePayloadContext> = this.getBlocks(data.card);

    if (lines.length === 0) {
      return [...data.blocks];
    }

    const blocks: Array<WorkspaceMessageBlock> = [...data.blocks];
    const at: number =
      blocks.length > 0 && blocks[0]!._type === "WorkspacePayloadDivider"
        ? 1
        : 0;

    blocks.splice(at, 0, ...lines);

    return blocks;
  }

  // withLines, for the blocks of each workspace a record's Created message is drawn for.
  public static withLinesInEach(data: {
    blocksByWorkspaceType: Array<MessageBlocksByWorkspaceType>;
    card: WorkspaceCreatedCard | null | undefined;
  }): Array<MessageBlocksByWorkspaceType> {
    return data.blocksByWorkspaceType.map(
      (entry: MessageBlocksByWorkspaceType): MessageBlocksByWorkspaceType => {
        return {
          workspaceType: entry.workspaceType,
          messageBlocks: this.withLines({
            blocks: entry.messageBlocks,
            card: data.card,
          }),
        };
      },
    );
  }

  /*
   * "👤 Incident Commander: **Ana Lee** · Scribe: **Bob Ray**": the
   * incident's roles and who holds each, its primary roles first, then in
   * the order they were given (WorkspaceIncidentActions.getHoldersMarkdown,
   * as an incident's card in answer to a command reads them).
   */
  public static async readRoles(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
  }): Promise<WorkspaceCreatedCard> {
    const members: Array<IncidentMember> = await IncidentMemberService.findBy({
      query: {
        projectId: data.projectId,
        incidentId: data.incidentId,
      },
      select: {
        _id: true,
        userId: true,
        incidentRoleId: true,
        user: {
          _id: true,
          name: true,
          email: true,
        },
        incidentRole: {
          _id: true,
          name: true,
          isPrimaryRole: true,
        },
      },
      sort: {
        createdAt: SortOrder.Ascending,
      },
      skip: 0,
      limit: this.MOST_ROWS_READ,
      props: {
        isRoot: true,
      },
    });

    const held: Array<IncidentMember> = members
      .filter((member: IncidentMember): boolean => {
        return Boolean(member.id && member.userId && member.incidentRoleId);
      })
      // Stable: within each, the order they were given.
      .sort((a: IncidentMember, b: IncidentMember): number => {
        return (
          Number(Boolean(b.incidentRole?.isPrimaryRole)) -
          Number(Boolean(a.incidentRole?.isPrimaryRole))
        );
      });

    if (held.length === 0) {
      return { lines: [], facts: [] };
    }

    const names: Map<string, string> = await FeedPersonName.readNames({
      users: held.map((member: IncidentMember): User | undefined => {
        return member.user;
      }),
      projectId: data.projectId,
    });

    const holders: Array<WorkspaceIncidentRoleHolder> = held.map(
      (member: IncidentMember): WorkspaceIncidentRoleHolder => {
        return {
          memberId: member.id!,
          roleId: member.incidentRoleId!,
          roleName: member.incidentRole?.name || "Role",
          userId: member.userId!,
          name:
            names.get(member.userId!.toString().toLowerCase()) ||
            FEED_NOBODY_NAMED,
        };
      },
    );

    const named: Array<WorkspaceIncidentRoleHolder> = holders.slice(
      0,
      this.MOST_NAMED_IN_A_LINE,
    );

    const line: MarkdownText | null =
      WorkspaceIncidentActions.getHoldersMarkdown(named);

    return {
      lines: line ? [this.withMore(line, holders.length - named.length)] : [],
      facts: holders.map((holder: WorkspaceIncidentRoleHolder): string => {
        return WorkspaceCreatedCardFacts.role({
          roleId: holder.roleId,
          userId: holder.userId,
        });
      }),
    };
  }

  /*
   * "👥 Owners: **Overseers** (team) and **Ana Lee**": the teams that own
   * the record, then the people, in the order each was added.
   */
  public static async readOwners(data: {
    projectId: ObjectID;
    recordKey: OwnedRecordKey;
    recordId: ObjectID;
  }): Promise<WorkspaceCreatedCard> {
    const owners: { users: Array<User>; teams: Array<Team> } =
      await WorkspaceRecordOwners.readOwners({
        recordKey: data.recordKey,
        recordId: data.recordId,
        limit: this.MOST_ROWS_READ,
      });

    if (owners.users.length === 0 && owners.teams.length === 0) {
      return { lines: [], facts: [] };
    }

    const names: Map<string, string> = await FeedPersonName.readNames({
      users: owners.users,
      projectId: data.projectId,
    });

    const said: Array<MarkdownText> = [
      ...owners.teams.map((team: Team): MarkdownText => {
        return mdText`**${team.name?.trim() || "Unnamed team"}** (team)`;
      }),
      ...owners.users.map((user: User): MarkdownText => {
        return mdText`**${names.get(user.id!.toString().toLowerCase()) || FEED_NOBODY_NAMED}**`;
      }),
    ];

    return {
      lines: [mdText`👥 Owners: ${this.joinWithMore(said)}`],
      facts: [
        ...owners.teams.map((team: Team): string => {
          return WorkspaceCreatedCardFacts.ownerTeam(team.id!);
        }),
        ...owners.users.map((user: User): string => {
          return WorkspaceCreatedCardFacts.ownerUser(user.id!);
        }),
      ],
    };
  }

  /*
   * "🔗 Linked alert: **[Alert ALT-69](…)**: Checkout latency" - the title
   * left out for a private alert, which says so - or, for several, their
   * numbers: "🔗 Linked alerts: **[Alert ALT-69](…)**, **[Alert ALT-70](…)**
   * and 3 more". The alerts an incident is declared from are its first.
   */
  public static async readLinkedAlerts(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
  }): Promise<WorkspaceCreatedCard> {
    const links: Array<IncidentAlert> = await IncidentAlertService.findBy({
      query: {
        projectId: data.projectId,
        incidentId: data.incidentId,
      },
      select: {
        _id: true,
        alertId: true,
        alert: {
          _id: true,
          alertNumber: true,
          alertNumberWithPrefix: true,
          title: true,
          isPrivate: true,
        },
      },
      sort: {
        createdAt: SortOrder.Ascending,
      },
      skip: 0,
      limit: this.MOST_ROWS_READ,
      props: {
        isRoot: true,
      },
    });

    const alerts: Array<Alert> = [];

    for (const link of links) {
      const alert: Alert | undefined = link.alert;

      if (
        alert?.id &&
        !alerts.some((known: Alert): boolean => {
          return known.id!.toString() === alert.id!.toString();
        })
      ) {
        alerts.push(alert);
      }
    }

    if (alerts.length === 0) {
      return { lines: [], facts: [] };
    }

    const subjects: Array<MarkdownText> = [];

    for (const alert of alerts.slice(0, this.MOST_NAMED_IN_A_LINE)) {
      const number: string =
        alert.alertNumberWithPrefix ||
        (alert.alertNumber !== undefined && alert.alertNumber !== null
          ? `#${alert.alertNumber}`
          : "");

      const link: string = (
        await AlertService.getAlertLinkInDashboard(data.projectId, alert.id!)
      ).toString();

      subjects.push(
        mdText`**${FeedMarkdown.link(number ? `Alert ${number}` : "Alert", link)}**`,
      );
    }

    const facts: Array<string> = alerts.map((alert: Alert): string => {
      return WorkspaceCreatedCardFacts.linkedAlert(alert.id!);
    });

    if (alerts.length === 1) {
      const alert: Alert = alerts[0]!;

      const about: MarkdownText =
        alert.isPrivate === true
          ? mdText` (private alert)`
          : mdText`: ${alert.title?.trim() || "No title"}`;

      return {
        lines: [mdText`🔗 Linked alert: ${subjects[0]!}${about}`],
        facts: facts,
      };
    }

    return {
      lines: [
        mdText`🔗 Linked alerts: ${this.joinWithMore(subjects, alerts.length)}`,
      ],
      facts: facts,
    };
  }

  // "🚨 Declared by Alert Incident Rule **Checkout**": the rule that declared the incident.
  public static async readAlertIncidentRule(data: {
    incidentId: ObjectID;
  }): Promise<WorkspaceCreatedCard> {
    const incident: Incident | null = await IncidentService.findOneById({
      id: data.incidentId,
      select: {
        alertIncidentRuleId: true,
        alertIncidentRule: {
          _id: true,
          name: true,
        },
      },
      props: {
        isRoot: true,
      },
    });

    const ruleId: ObjectID | undefined =
      incident?.alertIncidentRule?.id ||
      incident?.alertIncidentRuleId ||
      undefined;
    const ruleName: string = incident?.alertIncidentRule?.name?.trim() || "";

    if (!ruleId || !ruleName) {
      return { lines: [], facts: [] };
    }

    return {
      lines: [
        mdText`🚨 Declared by ${ALERT_INCIDENT_RULE_KIND} **${ruleName}**`,
      ],
      facts: [WorkspaceCreatedCardFacts.alertIncidentRule(ruleId)],
    };
  }

  /*
   * "a, b and c", the first MOST_NAMED_IN_A_LINE of `total` (all of them
   * when not given), and how many more: "a, b and 3 more".
   */
  private static joinWithMore(
    items: Array<MarkdownText>,
    total: number = items.length,
  ): MarkdownText {
    const named: Array<MarkdownText> = items.slice(
      0,
      this.MOST_NAMED_IN_A_LINE,
    );
    const more: number = Math.max(total - named.length, 0);

    if (more > 0) {
      return mdText`${FeedMarkdown.join(named, ", ")} and ${more} more`;
    }

    if (named.length <= 1) {
      return named[0] || FeedMarkdown.empty();
    }

    return mdText`${FeedMarkdown.join(named.slice(0, -1), ", ")} and ${named[named.length - 1]!}`;
  }

  // A line that names some and counts the rest: "..., and 3 more".
  private static withMore(line: MarkdownText, more: number): MarkdownText {
    return more > 0 ? mdText`${line}, and ${more} more` : line;
  }

  // One part of the card, added to it: its lines and facts. A part that cannot be read is left out.
  private static async addPart(
    card: WorkspaceCreatedCard,
    data: {
      projectId: ObjectID;
      recordType: WorkspaceLiveMessageAnnouncementRecordType;
      recordId: ObjectID;
    },
    part: string,
    read: () => Promise<WorkspaceCreatedCard>,
  ): Promise<void> {
    try {
      const read_: WorkspaceCreatedCard = await read();

      card.lines.push(...read_.lines);

      for (const fact of read_.facts) {
        if (!card.facts.includes(fact)) {
          card.facts.push(fact);
        }
      }
    } catch (err) {
      logger.error(
        `Could not read the ${part} of a record's Created card, so the card leaves them out and their own messages are posted: ${err}`,
        {
          projectId: data.projectId.toString(),
          recordType: data.recordType,
          recordId: data.recordId.toString(),
        } as LogAttributes,
      );
    }
  }
}
