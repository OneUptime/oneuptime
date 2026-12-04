import Incident from "../../../Models/DatabaseModels/Incident";
import IncidentPostmortemComment from "../../../Models/DatabaseModels/IncidentPostmortemComment";
import Project from "../../../Models/DatabaseModels/Project";
import User from "../../../Models/DatabaseModels/User";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import { CallRequestMessage } from "../../../Types/Call/CallRequest";
import Dictionary from "../../../Types/Dictionary";
import { EmailEnvelope } from "../../../Types/Email/EmailMessage";
import EmailTemplateType from "../../../Types/Email/EmailTemplateType";
import NotificationSettingEventType from "../../../Types/NotificationSetting/NotificationSettingEventType";
import ObjectID from "../../../Types/ObjectID";
import PushNotificationMessage from "../../../Types/PushNotification/PushNotificationMessage";
import { SMSMessage } from "../../../Types/SMS/SMS";
import { buildNotificationSms } from "../../../Utils/Sms/NotificationSms";
import AccessTokenService from "../../Services/AccessTokenService";
import IncidentPostmortemCommentService from "../../Services/IncidentPostmortemCommentService";
import IncidentService from "../../Services/IncidentService";
import ProjectService from "../../Services/ProjectService";
import TeamMemberService from "../../Services/TeamMemberService";
import UserNotificationSettingService from "../../Services/UserNotificationSettingService";
import SharedReads from "../SharedReads";
import UserService from "../../Services/UserService";
import logger from "../Logger";
import PushNotificationUtil from "../PushNotificationUtil";
import CaptureSpan from "../Telemetry/CaptureSpan";

/*
 * TELLING PEOPLE THEY WERE MENTIONED IN A POSTMORTEM (#12074).
 *
 * A person is mentioned in an incident's postmortem - in its text, as the
 * team writes it together, or in a comment on it - to pull them in: "is this
 * the real root cause, @Alice?". They are told through their own
 * notification settings (SEND_POSTMORTEM_MENTION_NOTIFICATION: email and
 * push unless they changed it), with the words around the mention and a
 * link straight to the postmortem:
 *
 *   - a comment's mentions are told by the Workers within a minute of the
 *     comment, each person once, even when the comment is edited later
 *     (PostmortemComment:SendMentionNotifications);
 *   - the text's are told once the editing session that added them closes,
 *     so a name typed and deleted again tells nobody, and a person the text
 *     already mentioned is not told again (PostmortemCollaboration).
 *
 * Only members of the project who can read the incident are told - a
 * private incident's mention never reaches someone outside its teams - and
 * never the person who wrote the mention.
 */

// The longest excerpt a message carries.
export const MENTION_EXCERPT_MAX_LENGTH: number = 280;

export enum PostmortemMentionPlace {
  Comment = "Comment",
  Postmortem = "Postmortem",
}

export interface PostmortemMentionFacts {
  projectId: ObjectID;
  incidentId: ObjectID;
  incidentLabel: string;
  incidentTitle: string;
  projectName: string;
  mentionedBy: string;
  place: PostmortemMentionPlace;
  excerpt: string;
  url: string;
}

// The words a message quotes: one line, cut to what a message holds.
export const getMentionExcerpt: (text: string | null | undefined) => string = (
  text: string | null | undefined,
): string => {
  const flat: string = String(text || "")
    .split("\n")
    .map((line: string): string => {
      return line.trim();
    })
    .filter((line: string): boolean => {
      return line !== "";
    })
    .join(" ");

  if (flat.length <= MENTION_EXCERPT_MAX_LENGTH) {
    return flat;
  }

  return `${flat.slice(0, MENTION_EXCERPT_MAX_LENGTH - 1).trimEnd()}…`;
};

const normalizeId: (id: ObjectID | string) => string = (
  id: ObjectID | string,
): string => {
  return id.toString().trim().toLowerCase();
};

export default class PostmortemMentionNotifications {
  // The incident's Postmortem page in the Dashboard.
  public static async getPostmortemUrl(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
  }): Promise<string> {
    const incidentUrl: string = (
      await IncidentService.getIncidentLinkInDashboard(
        data.projectId,
        data.incidentId,
      )
    ).toString();

    return `${incidentUrl}/postmortem`;
  }

  /*
   * Whether the person can read the incident, by the check their own read
   * goes through: their roles, a private incident's teams, their blocks.
   */
  @CaptureSpan()
  public static async canReadIncident(data: {
    userId: ObjectID;
    projectId: ObjectID;
    incidentId: ObjectID;
  }): Promise<boolean> {
    try {
      const props: DatabaseCommonInteractionProps =
        await AccessTokenService.getDatabaseCommonInteractionPropsByUserAndProject(
          {
            userId: data.userId,
            projectId: data.projectId,
          },
        );

      const found: Incident | null = await IncidentService.findOneBy({
        query: {
          _id: data.incidentId.toString(),
          projectId: data.projectId,
        },
        select: { _id: true },
        props,
      });

      return Boolean(found);
    } catch (error) {
      // A refusal is an answer: they may not read it.
      logger.debug(
        `PostmortemMentionNotifications: ${data.userId.toString()} may not read incident ${data.incidentId.toString()}: ${error}`,
      );
      return false;
    }
  }

  /*
   * Of the people a postmortem mentions, the ones to tell: members of the
   * project who can read the incident, each once, never the one who wrote
   * the mention.
   */
  @CaptureSpan()
  public static async getRecipients(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    userIds: Array<ObjectID | string>;
    mentionedByUserId?: ObjectID | null | undefined;
  }): Promise<Array<ObjectID>> {
    const wanted: Array<string> = Array.from(
      new Set<string>(
        data.userIds.map(normalizeId).filter((id: string): boolean => {
          return ObjectID.isValidUUID(id);
        }),
      ),
    ).filter((id: string): boolean => {
      return (
        !data.mentionedByUserId || id !== normalizeId(data.mentionedByUserId)
      );
    });

    if (wanted.length === 0) {
      return [];
    }

    const users: Array<User> = wanted.map((id: string): User => {
      const user: User = new User();
      user.id = new ObjectID(id);
      return user;
    });

    const members: Array<User> =
      await TeamMemberService.filterUsersToProjectMembers({
        projectId: data.projectId,
        users: users,
      });

    const recipients: Array<ObjectID> = [];

    for (const member of members) {
      if (!member.id) {
        continue;
      }

      if (
        await this.canReadIncident({
          userId: member.id,
          projectId: data.projectId,
          incidentId: data.incidentId,
        })
      ) {
        recipients.push(member.id);
      }
    }

    return recipients;
  }

  // What every message about the mention says.
  @CaptureSpan()
  public static async getFacts(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    mentionedByUserId?: ObjectID | null | undefined;
    place: PostmortemMentionPlace;
    text: string;
  }): Promise<PostmortemMentionFacts | null> {
    const [incident, project, author, url]: [
      Incident | null,
      Project | null,
      User | null,
      string,
    ] = await Promise.all([
      IncidentService.findOneById({
        id: data.incidentId,
        select: {
          _id: true,
          title: true,
          incidentNumber: true,
          incidentNumberWithPrefix: true,
        },
        props: { isRoot: true },
      }),
      ProjectService.findOneById({
        id: data.projectId,
        select: { _id: true, name: true },
        props: { isRoot: true },
      }),
      data.mentionedByUserId
        ? UserService.findOneById({
            id: data.mentionedByUserId,
            select: { _id: true, name: true, email: true },
            props: { isRoot: true },
          })
        : Promise.resolve(null),
      this.getPostmortemUrl({
        projectId: data.projectId,
        incidentId: data.incidentId,
      }),
    ]);

    if (!incident) {
      return null;
    }

    const number: string =
      incident.incidentNumberWithPrefix ||
      (incident.incidentNumber !== undefined && incident.incidentNumber !== null
        ? `#${incident.incidentNumber}`
        : "");

    return {
      projectId: data.projectId,
      incidentId: data.incidentId,
      incidentLabel: number ? `Incident ${number}` : "An incident",
      incidentTitle: incident.title?.toString() || "",
      projectName: project?.name?.toString() || "OneUptime",
      mentionedBy:
        author?.name?.toString() || author?.email?.toString() || "Someone",
      place: data.place,
      excerpt: getMentionExcerpt(data.text),
      url: url,
    };
  }

  /*
   * The messages, one per channel, as the other notifications send them. No
   * WhatsApp message: WhatsApp delivers only Meta-approved templates and
   * none is approved for a mention, so sendUserNotification skips it.
   */
  public static buildMessages(facts: PostmortemMentionFacts): {
    emailEnvelope: EmailEnvelope;
    smsMessage: SMSMessage;
    callRequestMessage: CallRequestMessage;
    pushNotificationMessage: PushNotificationMessage;
  } {
    const where: string =
      facts.place === PostmortemMentionPlace.Comment
        ? "a comment on the postmortem"
        : "the postmortem";

    const incidentName: string = facts.incidentTitle
      ? `${facts.incidentLabel} (${facts.incidentTitle})`
      : facts.incidentLabel;

    const subject: string = `${facts.mentionedBy} mentioned you in the postmortem of ${incidentName}`;

    const vars: Dictionary<string> = {
      subject: subject,
      message: `${facts.mentionedBy} mentioned you in ${where} of ${incidentName}, in the project ${facts.projectName}${
        facts.excerpt ? `: "${facts.excerpt}"` : "."
      } You can open the postmortem here: ${facts.url}`,
    };

    return {
      emailEnvelope: {
        templateType: EmailTemplateType.SimpleMessage,
        vars: vars,
        subject: subject,
        isSubjectLiteral: true,
      },
      smsMessage: {
        message: buildNotificationSms(
          `${facts.mentionedBy} mentioned you in the postmortem of ${incidentName}.`,
        ),
      },
      callRequestMessage: {
        data: [
          {
            sayMessage: `This is a message from OneUptime. ${facts.mentionedBy} mentioned you in the postmortem of ${facts.incidentLabel}, in the project ${facts.projectName}. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye.`,
          },
        ],
      },
      pushNotificationMessage: PushNotificationUtil.createGenericNotification({
        title: `${facts.mentionedBy} mentioned you`,
        body: facts.excerpt
          ? `${incidentName}: ${facts.excerpt}`
          : `In the postmortem of ${incidentName}. Click to open it.`,
        clickAction: facts.url,
        tag: `postmortem-mention-${facts.incidentId.toString()}`,
        requireInteraction: false,
      }),
    };
  }

  /*
   * Tells the people a postmortem mentions (see above). Returns the people
   * it was sent to. Never throws for one person's broken setting: the
   * others are still told.
   */
  @CaptureSpan()
  public static async notify(data: {
    projectId: ObjectID;
    incidentId: ObjectID;
    userIds: Array<ObjectID | string>;
    mentionedByUserId?: ObjectID | null | undefined;
    place: PostmortemMentionPlace;
    text: string;
  }): Promise<Array<ObjectID>> {
    const recipients: Array<ObjectID> = await this.getRecipients({
      projectId: data.projectId,
      incidentId: data.incidentId,
      userIds: data.userIds,
      mentionedByUserId: data.mentionedByUserId,
    });

    if (recipients.length === 0) {
      return [];
    }

    const facts: PostmortemMentionFacts | null = await this.getFacts({
      projectId: data.projectId,
      incidentId: data.incidentId,
      mentionedByUserId: data.mentionedByUserId,
      place: data.place,
      text: data.text,
    });

    if (!facts) {
      return [];
    }

    const eventType: NotificationSettingEventType =
      NotificationSettingEventType.SEND_POSTMORTEM_MENTION_NOTIFICATION;
    const notified: Array<ObjectID> = [];

    /*
     * One pass that names everybody told here: what their notifications
     * read of each of them - their setting for the event, their verified
     * emails and numbers, their chat accounts - is read once for all of
     * them (SharedReads, #12603), each handed what a read of their own
     * finds.
     */
    await SharedReads.newPass({
      people: recipients,
    }).run(async (): Promise<void> => {
      for (const userId of recipients) {
        try {
          // A member who joined before the setting existed gets its default first.
          await UserNotificationSettingService.ensureSettingExistsForUser({
            userId: userId,
            projectId: data.projectId,
            eventType: eventType,
          });

          await UserNotificationSettingService.sendUserNotification({
            userId: userId,
            projectId: data.projectId,
            eventType: eventType,
            ...this.buildMessages(facts),
          });

          notified.push(userId);
        } catch (error) {
          logger.error(
            `PostmortemMentionNotifications: could not tell ${userId.toString()} they were mentioned in the postmortem of incident ${data.incidentId.toString()}: ${error}`,
            { projectId: data.projectId.toString() },
          );
        }
      }
    });

    return notified;
  }

  /*
   * One run of the Workers' job: the comments whose mentions are still to
   * be told, oldest first, each claimed before anything is sent (so a send
   * that fails is never sent again every minute), then told. Returns how
   * many comments it took.
   */
  @CaptureSpan()
  public static async sendPendingCommentMentions(
    limit: number,
  ): Promise<number> {
    const comments: Array<IncidentPostmortemComment> =
      await IncidentPostmortemCommentService.takeCommentsWithMentionsToTell({
        limit: limit,
      });

    for (const comment of comments) {
      const toTell: Array<string> = (comment.mentionedUserIds || []).filter(
        (id: string): boolean => {
          return !(comment.notifiedUserIds || [])
            .map(normalizeId)
            .includes(normalizeId(id));
        },
      );

      if (!comment.projectId || !comment.incidentId || toTell.length === 0) {
        continue;
      }

      try {
        await this.notify({
          projectId: comment.projectId,
          incidentId: comment.incidentId,
          userIds: toTell,
          mentionedByUserId: comment.createdByUserId || null,
          place: PostmortemMentionPlace.Comment,
          text: comment.note || "",
        });
      } catch (error) {
        logger.error(error, {
          projectId: comment.projectId.toString(),
        });
      }
    }

    return comments.length;
  }
}
