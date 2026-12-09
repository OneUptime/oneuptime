import CreateBy from "../Types/Database/CreateBy";
import { OnCreate, OnUpdate } from "../Types/Database/Hooks";
import UpdateBy from "../Types/Database/UpdateBy";
import logger from "../Utils/Logger";
import CallService from "./CallService";
import DatabaseService from "./DatabaseService";
import ProjectCallSMSConfigService from "./ProjectCallSMSConfigService";
import SmsService from "./SmsService";
import TeamMemberService from "./TeamMemberService";
import TelegramService from "./TelegramService";
import UserCallService from "./UserCallService";
import UserEmailService from "./UserEmailService";
import UserSmsService from "./UserSmsService";
import PushNotificationService from "./PushNotificationService";
import UserTelegramService from "./UserTelegramService";
import UserSlackService from "./UserSlackService";
import UserMicrosoftTeamsService from "./UserMicrosoftTeamsService";
import UserMattermostService from "./UserMattermostService";
import UserWebhookService from "./UserWebhookService";
import UserWhatsAppService from "./UserWhatsAppService";
import WebhookService from "./WebhookService";
import WhatsAppService from "./WhatsAppService";
import WorkspaceUserNotificationService, {
  WorkspaceSentDirectMessage,
} from "./WorkspaceUserNotificationService";
import { CallRequestMessage } from "../../Types/Call/CallRequest";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import { EmailEnvelope } from "../../Types/Email/EmailMessage";
import Dictionary from "../../Types/Dictionary";
import BadDataException from "../../Types/Exception/BadDataException";
import NotificationSettingEventType from "../../Types/NotificationSetting/NotificationSettingEventType";
import { getNotificationSettingsTabQueryForEventType } from "../../Types/NotificationSetting/NotificationSettingsTab";
import ObjectID from "../../Types/ObjectID";
import PositiveNumber from "../../Types/PositiveNumber";
import SecurityCasePriorities from "../../Utils/SecurityCase/SecurityCasePriorities";
import SecurityCaseValues from "../Utils/SecurityCase/SecurityCaseValues";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import { SMSMessage } from "../../Types/SMS/SMS";
import PushNotificationMessage from "../../Types/PushNotification/PushNotificationMessage";
import TelegramMessage, {
  TelegramMessagePayload,
} from "../../Types/Telegram/TelegramMessage";
import TwilioConfig from "../../Types/CallAndSMS/TwilioConfig";
import { TwilioMessageKind } from "../../Utils/Project/TwilioAccount";
import WhatsAppMessage, {
  WhatsAppMessagePayload,
} from "../../Types/WhatsApp/WhatsAppMessage";
import { JSONObject } from "../../Types/JSON";
import UserCall from "../../Models/DatabaseModels/UserCall";
import UserEmail from "../../Models/DatabaseModels/UserEmail";
import UserNotificationSetting from "../../Models/DatabaseModels/UserNotificationSetting";
import UserSMS from "../../Models/DatabaseModels/UserSMS";
import UserTelegram from "../../Models/DatabaseModels/UserTelegram";
import UserSlack from "../../Models/DatabaseModels/UserSlack";
import UserMicrosoftTeams from "../../Models/DatabaseModels/UserMicrosoftTeams";
import UserMattermost from "../../Models/DatabaseModels/UserMattermost";
import UserWebhook from "../../Models/DatabaseModels/UserWebhook";
import UserWhatsApp from "../../Models/DatabaseModels/UserWhatsApp";
import WorkspaceType from "../../Types/Workspace/WorkspaceType";
import {
  WorkspaceMessageBlock,
  WorkspacePayloadMarkdown,
} from "../../Types/Workspace/WorkspaceMessagePayload";
import EmailRollupWriter from "../Utils/EmailRollup/EmailRollupWriter";
import ProjectMembership from "../Utils/TeamMember/ProjectMembership";
import SharedReads from "../Utils/SharedReads";
import Query from "../Types/Database/Query";
import QueryHelper from "../Types/Database/QueryHelper";
import Select from "../Types/Database/Select";
import { FindWhereProperty } from "../../Types/BaseDatabase/Query";
import DatabaseBaseModel from "../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import { appendRecipientToWhatsAppMessage } from "../Utils/WhatsAppTemplateUtil";
import DatabaseConfig from "../DatabaseConfig";
import URL from "../../Types/API/URL";
import { mdText } from "../../Utils/Markdown/FeedMarkdown";
import { fitNotificationSmsForSending } from "../../Utils/Sms/NotificationSms";
import ProductBrandingText from "../Utils/ProductBrandingText";
import CustomNotificationChannelService from "./CustomNotificationChannelService";
import CustomNotificationChannelDeliveryService, {
  CustomChannelDeliveryResult,
} from "./CustomNotificationChannelDeliveryService";
import ProjectService from "./ProjectService";
import UserService from "./UserService";
import CustomNotificationChannel from "../../Models/DatabaseModels/CustomNotificationChannel";
import Project from "../../Models/DatabaseModels/Project";
import User from "../../Models/DatabaseModels/User";
import OneUptimeDate from "../../Types/Date";
import {
  buildCustomChannelNotificationPayload,
  CustomChannelEvent,
} from "../../Types/CustomNotificationChannel/CustomNotificationChannelPayload";

// The events SecurityCaseNotifications sends, in the order the settings list them.
export const SECURITY_CASE_NOTIFICATION_EVENT_TYPES: ReadonlyArray<NotificationSettingEventType> =
  [
    NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_ASSIGNED_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_TARGET_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_TASK_ASSIGNED_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_STEP_REGRESSED_NOTIFICATION,
    NotificationSettingEventType.SEND_SECURITY_CASE_AI_HANDED_OFF_NOTIFICATION,
  ];

// The events SecurityHuntNotifications sends, in the order the settings list them.
export const SECURITY_HUNT_NOTIFICATION_EVENT_TYPES: ReadonlyArray<NotificationSettingEventType> =
  [NotificationSettingEventType.SEND_SECURITY_HUNT_FOUND_NOTIFICATION];

// The setting's priority choice, by either spelling: the ID column first.
const MINIMUM_PRIORITY_KEYS: Array<string> = [
  "minimumSecurityCasePriorityId",
  "minimumSecurityCasePriority",
];

/*
 * A setting's priority choice (minimumSecurityCasePriorityId) is one of the
 * setting's project's case priorities, or nothing, and only the New Security
 * Case setting has one.
 */
async function checkMinimumSecurityCasePriority(data: {
  minimumSecurityCasePriorityId: ObjectID | null;
  eventType: unknown;
  projectIds: Array<ObjectID>;
}): Promise<void> {
  if (!data.minimumSecurityCasePriorityId) {
    return;
  }

  if (
    data.eventType !== undefined &&
    data.eventType !==
      NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION
  ) {
    throw new BadDataException(
      "Only the New Security Case setting has a priority to choose.",
    );
  }

  for (const projectId of data.projectIds) {
    if (
      !SecurityCasePriorities.find(
        await SecurityCaseValues.getPriorities(projectId),
        data.minimumSecurityCasePriorityId,
      )
    ) {
      throw new BadDataException(
        "Choose one of this project's security case priorities.",
      );
    }
  }
}

/*
 * The channels an SLA breach (SEND_INCIDENT_SLA_BREACHED_OWNER_NOTIFICATION)
 * starts on for a person who has no setting for it yet: email, as every
 * member starts, and every other channel they have on for "Incident
 * created" - the setting an SLA breach was sent through until it had one of
 * its own, so nobody stops hearing of breaches where they heard of them.
 * Email even when "Incident created" is off: switching that off was never
 * meant to silence SLA breaches, which is why they are apart now
 * (addIncidentSlaBreachedNotificationSettings).
 */
export type NotificationSettingChannel =
  | "alertByEmail"
  | "alertBySMS"
  | "alertByCall"
  | "alertByPush"
  | "alertByWhatsApp"
  | "alertByTelegram"
  | "alertBySlack"
  | "alertByMicrosoftTeams"
  | "alertByMattermost"
  | "alertByWebhook"
  | "alertByCustomChannel";

export const SLA_BREACH_CHANNELS: ReadonlyArray<NotificationSettingChannel> = [
  "alertByEmail",
  "alertBySMS",
  "alertByCall",
  "alertByPush",
  "alertByWhatsApp",
  "alertByTelegram",
  "alertBySlack",
  "alertByMicrosoftTeams",
  "alertByMattermost",
  "alertByWebhook",
  "alertByCustomChannel",
];

/*
 * The channels a cloud budget's early threshold
 * (SEND_CLOUD_BUDGET_THRESHOLD_NOTIFICATION) starts on for a person who has
 * no setting for it yet, besides email: the chat accounts - Slack, Microsoft
 * Teams, Mattermost - they have on for "Alert created", where a budget's
 * alerts reach them. Never SMS, a call or WhatsApp: a threshold below the
 * budget pages nobody (addCloudBudgetNotificationSettings, #11008).
 */
export const CLOUD_BUDGET_NOTICE_CHANNELS: ReadonlyArray<NotificationSettingChannel> =
  ["alertBySlack", "alertByMicrosoftTeams", "alertByMattermost"];

/*
 * Which of the channels a person turned on for an event one notification
 * goes to (sendUserNotification's `channels`): every one of them, or one
 * side alone of their chat accounts - Slack, Microsoft Teams, Mattermost -
 * and the rest: email, SMS, call, push, WhatsApp, Telegram, webhooks and
 * custom channels. One side alone is for a notification the other side
 * had already: an approval request asked again in chat only, the message
 * there having changed (PublicNoteApprovalNotifications).
 */
export enum UserNotificationChannels {
  All = "All",
  ChatOnly = "ChatOnly",
  AllButChat = "AllButChat",
}

// Each channel's switch of a setting: what sendUserNotification reads of it.
const NOTIFICATION_SETTING_CHANNELS_SELECT: Select<UserNotificationSetting> = {
  alertByEmail: true,
  alertBySMS: true,
  alertByWhatsApp: true,
  alertByTelegram: true,
  alertBySlack: true,
  alertByMicrosoftTeams: true,
  alertByMattermost: true,
  alertByCall: true,
  alertByPush: true,
  alertByWebhook: true,
  alertByCustomChannel: true,
};

/*
 * What a pass reads of a person's setting for an event in a project
 * (readNotificationSettingOf), by its key in the pass (SharedReads).
 */
function settingReadKey(
  projectId: ObjectID,
  eventType: NotificationSettingEventType,
): string {
  return `UserNotificationSettingService:setting:${projectId.toString()}:${eventType}`;
}

/*
 * What a pass reads of whether a person has a setting for an event in a
 * project at all (hasSettingFor), by its key in the pass (SharedReads).
 */
function settingFoundReadKey(
  projectId: ObjectID,
  eventType: NotificationSettingEventType,
): string {
  return `UserNotificationSettingService:settingFound:${projectId.toString()}:${eventType}`;
}

export class Service extends DatabaseService<UserNotificationSetting> {
  public constructor() {
    super(UserNotificationSetting);
  }

  @CaptureSpan()
  public async sendUserNotification(data: {
    userId: ObjectID;
    projectId: ObjectID;
    eventType: NotificationSettingEventType;
    emailEnvelope: EmailEnvelope;
    smsMessage: SMSMessage;
    callRequestMessage: CallRequestMessage;
    pushNotificationMessage: PushNotificationMessage;
    /*
     * Optional: WhatsApp only delivers Meta-approved template payloads, so a
     * caller whose event type has no registered template
     * (Types/WhatsApp/WhatsAppEventTemplates) leaves this out and the channel
     * is skipped instead of failing at the notification service. So is a
     * payload with no template (#9715).
     */
    whatsAppMessage?: WhatsAppMessagePayload | undefined;
    telegramMessage?: TelegramMessagePayload | undefined;
    /*
     * Optional: the direct message the person's chat accounts get - Slack,
     * Microsoft Teams and Mattermost, each as the person turned it on - for
     * an event that has one of its own: a public note waiting for their
     * approval, with Approve and Reject on it (WorkspacePublicNoteApproval).
     * Left out, the chat message is made from the email's subject and the
     * SMS, as for every other event.
     */
    workspaceMessage?:
      | {
          messageBlocks: Array<WorkspaceMessageBlock>;
          /*
           * The message as each chat draws it, when they differ - a
           * playbook step's approval, whose lines a Microsoft Teams card
           * sets as paragraphs (WorkspaceSecurityPlaybookApproval). A chat
           * it does not name gets the message made from the email's
           * subject and the SMS, as for every other event: Mattermost,
           * whose posts have no buttons for it.
           */
          messageBlocksByWorkspaceType?:
            | Partial<Record<WorkspaceType, Array<WorkspaceMessageBlock>>>
            | undefined;
          // What the message's notification says.
          notificationText: string;
          /*
           * Told where each copy of it landed, to keep it: an approval
           * message is replaced once its note is decided
           * (WorkspacePublicNoteApprovalMessages).
           */
          onSent?:
            | ((sent: WorkspaceSentDirectMessage) => Promise<void>)
            | undefined;
        }
      | undefined;
    /*
     * Optional: which of the channels the person turned on this goes to
     * (UserNotificationChannels). Left out, every one of them.
     */
    channels?: UserNotificationChannels | undefined;
    /*
     * Bypasses burst coalescing for this send, before any rollup bookkeeping
     * runs: for a message that is urgent although its event type can be
     * rolled up - a critical security case's (SecurityCaseNotifications), for
     * one. Only a caller knows that, so only a caller can say so. An event
     * that is never urgent enough to wait has no need of it: it is one of
     * NEVER_ROLLED_UP_EVENT_TYPES, as an SLA breach is.
     */
    forceImmediate?: boolean | undefined;
    incidentId?: ObjectID | undefined;
    alertId?: ObjectID | undefined;
    alertEpisodeId?: ObjectID | undefined;
    incidentEpisodeId?: ObjectID | undefined;
    monitorId?: ObjectID | undefined;
    scheduledMaintenanceId?: ObjectID | undefined;
    statusPageId?: ObjectID | undefined;
    statusPageAnnouncementId?: ObjectID | undefined;
    // The case a security notification is about, for the person's webhook.
    securityCaseId?: ObjectID | undefined;
    teamId?: ObjectID | undefined;
    // OnCall-related fields
    onCallPolicyId?: ObjectID | undefined;
    onCallPolicyEscalationRuleId?: ObjectID | undefined;
    onCallDutyPolicyExecutionLogTimelineId?: ObjectID | undefined;
    onCallScheduleId?: ObjectID | undefined;
  }): Promise<void> {
    if (!data.projectId) {
      throw new BadDataException(
        "ProjectId is required for SendUserNotification",
      );
    }

    /*
     * Every channel below is sent only through this setting row, and the row
     * is read only while the person is a member of the project: somebody who
     * has left (or never accepted their invitation) reads as having nothing
     * set up, so a leftover row - an owner on a closed incident, a reference
     * a failed cleanup left behind - never reaches them. The membership check
     * rides on this read, so it costs no extra query (ProjectMembership).
     *
     * This read, and each channel's read of the person's verified methods
     * below, is made once for everybody a pass names - the owners a
     * notification is told to (OwnerNotificationDelivery, #12334) - each
     * handed what a read of their own finds. Elsewhere, read on its own.
     */
    const notificationSettings: UserNotificationSetting | null =
      await this.readNotificationSettingOf({
        userId: data.userId,
        projectId: data.projectId,
        eventType: data.eventType,
      });

    if (notificationSettings) {
      const channels: UserNotificationChannels =
        data.channels || UserNotificationChannels.All;
      // Their Slack, Microsoft Teams and Mattermost accounts.
      const isSentInChat: boolean =
        channels !== UserNotificationChannels.AllButChat;
      // Everything else they turned on.
      const isSentElsewhere: boolean =
        channels !== UserNotificationChannels.ChatOnly;

      if (isSentElsewhere && notificationSettings.alertByEmail) {
        // get all the emails of the user.
        const userEmails: Array<UserEmail> = await this.readOwnRowsOf({
          service: UserEmailService,
          userId: data.userId,
          projectId: data.projectId,
          isVerifiedOnly: true,
          select: {
            email: true,
          },
        });

        const emailEnvelope: EmailEnvelope = {
          ...data.emailEnvelope,
          vars: { ...data.emailEnvelope.vars },
        };

        if (userEmails.length > 0) {
          try {
            const dashboardUrl: URL = await DatabaseConfig.getDashboardUrl();
            const preferencesUrl: URL = URL.fromString(
              dashboardUrl.toString(),
            ).addRoute(
              `/${data.projectId.toString()}/user-settings/notification-settings`,
            );
            const tabQuery: Dictionary<string> =
              getNotificationSettingsTabQueryForEventType(data.eventType);

            if (Object.keys(tabQuery).length > 0) {
              preferencesUrl.addQueryParams(tabQuery);
            }

            /*
             * Keep this out of the producer's envelope and the other channels.
             * A *Link variable would be mistaken for a resource by the rollup writer.
             */
            emailEnvelope.vars["notificationPreferencesUrl"] =
              preferencesUrl.toString();
          } catch (err) {
            // The footer retains navigation instructions if a URL is unavailable.
            logger.error(err);
          }
        }

        for (const userEmail of userEmails) {
          /*
           * The one seam where an owner email can be held back. Below the
           * burst threshold the email is sent immediately with its original
           * subject, template and correlation ids, plus the preferences URL
           * above. Delivery is fire-and-forget inside the writer; above the
           * threshold the message is
           * queued for a rollup instead of dropped. Awaited, unlike the raw
           * send it replaces, because the queue row has to exist before this
           * method returns; the writer itself never awaits MailService.
           *
           * The email-only envelope copy is never mutated by the writer.
           * The original remains unchanged, which the Telegram fallback and Slack /
           * Microsoft Teams bodies further down depend on: all three
           * synthesise their message from data.emailEnvelope.subject.
           *
           * Guarded even though sendOrRollup is written not to throw. The send
           * it replaces was fire-and-forget, so one bad address could never
           * cost another address its email - let alone cost this notification
           * its SMS, call, push, Telegram, workspace and webhook deliveries
           * further down. Awaiting reintroduces that possibility; this catch
           * takes it back out.
           */
          try {
            await EmailRollupWriter.sendOrRollup({
              projectId: data.projectId,
              userId: data.userId,
              toEmail: userEmail.email!,
              eventType: data.eventType,
              emailEnvelope: emailEnvelope,
              mailOptions: {
                projectId: data.projectId,
                incidentId: data.incidentId,
                alertId: data.alertId,
                alertEpisodeId: data.alertEpisodeId,
                incidentEpisodeId: data.incidentEpisodeId,
                monitorId: data.monitorId,
                scheduledMaintenanceId: data.scheduledMaintenanceId,
                statusPageId: data.statusPageId,
                statusPageAnnouncementId: data.statusPageAnnouncementId,
                userId: data.userId,
                teamId: data.teamId,
                // OnCall-related fields
                onCallPolicyId: data.onCallPolicyId,
                onCallPolicyEscalationRuleId: data.onCallPolicyEscalationRuleId,
                onCallDutyPolicyExecutionLogTimelineId:
                  data.onCallDutyPolicyExecutionLogTimelineId,
                onCallScheduleId: data.onCallScheduleId,
              },
              ...(data.forceImmediate !== undefined && {
                forceImmediate: data.forceImmediate,
              }),
            });
          } catch (err) {
            logger.error(err);
          }
        }
      }

      if (isSentElsewhere && notificationSettings.alertBySMS) {
        /*
         * The project's default Twilio config for SMS, when it has one: the
         * SMS to project team members go through it instead of the global
         * config (Types/CallAndSMS/TwilioConfigDefaults).
         */
        const projectTwilioConfigForSms: TwilioConfig | undefined =
          await this.readProjectTwilioConfigForSms(data.projectId);

        const userSmses: Array<UserSMS> = await this.readOwnRowsOf({
          service: UserSmsService,
          userId: data.userId,
          projectId: data.projectId,
          isVerifiedOnly: true,
          select: {
            phone: true,
          },
        });

        /*
         * The SMS copy, in the characters an SMS carries cheaply and in one
         * part where it can be (NotificationSms), measured as the
         * Notification service sends it - with the installation's own name.
         * The Telegram, Slack and Microsoft Teams copies made from the same
         * text below keep every character as written.
         */
        const smsMessage: SMSMessage = {
          ...data.smsMessage,
          message: fitNotificationSmsForSending(
            data.smsMessage.message || "",
            (text: string): string => {
              return ProductBrandingText.brandText(text);
            },
          ),
        };

        for (const userSms of userSmses) {
          SmsService.sendSms(
            {
              ...smsMessage,
              to: userSms.phone!,
            },
            {
              projectId: data.projectId,
              customTwilioConfig: projectTwilioConfigForSms,
              incidentId: data.incidentId,
              alertId: data.alertId,
              alertEpisodeId: data.alertEpisodeId,
              incidentEpisodeId: data.incidentEpisodeId,
              monitorId: data.monitorId,
              scheduledMaintenanceId: data.scheduledMaintenanceId,
              statusPageId: data.statusPageId,
              statusPageAnnouncementId: data.statusPageAnnouncementId,
              userId: data.userId,
              teamId: data.teamId,
              // OnCall-related fields
              onCallPolicyId: data.onCallPolicyId,
              onCallPolicyEscalationRuleId: data.onCallPolicyEscalationRuleId,
              onCallDutyPolicyExecutionLogTimelineId:
                data.onCallDutyPolicyExecutionLogTimelineId,
              onCallScheduleId: data.onCallScheduleId,
            },
          ).catch((err: Error) => {
            logger.error(err);
          });
        }
      }

      if (isSentElsewhere && notificationSettings.alertByWhatsApp) {
        const userWhatsApps: Array<UserWhatsApp> = await this.readOwnRowsOf({
          service: UserWhatsAppService,
          userId: data.userId,
          projectId: data.projectId,
          isVerifiedOnly: true,
          select: {
            phone: true,
          },
        });

        /*
         * WhatsApp delivers only a message made from a template Meta
         * approved. A payload with no template is refused by the
         * notification service, a failed WhatsApp log each time, and reaches
         * nobody: it is skipped here, as a missing one is (#9715). Every
         * sender builds its payload from Types/WhatsApp/WhatsAppEventTemplates,
         * and Notification Settings offers WhatsApp only for those events.
         */
        if (!data.whatsAppMessage?.templateKey) {
          logger.warn(
            `Skipping WhatsApp notification for "${data.eventType}": WhatsApp delivers only approved templates, and none was handed over.`,
          );
        } else {
          for (const userWhatsApp of userWhatsApps) {
            const whatsAppMessage: WhatsAppMessage =
              appendRecipientToWhatsAppMessage(
                data.whatsAppMessage,
                userWhatsApp.phone!,
              );

            WhatsAppService.sendWhatsAppMessage(whatsAppMessage, {
              projectId: data.projectId,
              incidentId: data.incidentId,
              alertId: data.alertId,
              alertEpisodeId: data.alertEpisodeId,
              incidentEpisodeId: data.incidentEpisodeId,
              monitorId: data.monitorId,
              scheduledMaintenanceId: data.scheduledMaintenanceId,
              statusPageId: data.statusPageId,
              statusPageAnnouncementId: data.statusPageAnnouncementId,
              userId: data.userId,
              teamId: data.teamId,
              onCallPolicyId: data.onCallPolicyId,
              onCallPolicyEscalationRuleId: data.onCallPolicyEscalationRuleId,
              onCallDutyPolicyExecutionLogTimelineId:
                data.onCallDutyPolicyExecutionLogTimelineId,
              onCallScheduleId: data.onCallScheduleId,
            }).catch((err: Error) => {
              logger.error(err);
            });
          }
        }
      }

      if (isSentElsewhere && notificationSettings.alertByTelegram) {
        const userTelegrams: Array<UserTelegram> = await this.readOwnRowsOf({
          service: UserTelegramService,
          userId: data.userId,
          projectId: data.projectId,
          isVerifiedOnly: true,
          select: {
            telegramChatId: true,
          },
        });

        /*
         * When the caller did not provide a Telegram-specific message we build a
         * nicely-formatted HTML body from the email subject + SMS body + optional
         * URL from the email envelope, with a 🔔 prefix. If they did provide one,
         * we respect their body/parseMode verbatim.
         */
        const callerProvidedTelegramBody: boolean = Boolean(
          data.telegramMessage?.body,
        );

        const escapeHtml: (value: string) => string = (
          value: string,
        ): string => {
          return value
            .replace(/&/g, "&amp;")
            .replace(/</g, "&lt;")
            .replace(/>/g, "&gt;");
        };

        let telegramBody: string = "";
        let telegramParseMode: TelegramMessage["parseMode"] | undefined =
          undefined;

        if (callerProvidedTelegramBody) {
          telegramBody = data.telegramMessage!.body;
          telegramParseMode = data.telegramMessage!.parseMode;
        } else {
          const subject: string = data.emailEnvelope.subject || "";
          const smsBody: string = data.smsMessage.message || "";

          if (subject || smsBody) {
            const lines: Array<string> = [];
            if (subject) {
              lines.push(`🔔 <b>${escapeHtml(subject)}</b>`);
            } else {
              lines.push("🔔 <b>OneUptime notification</b>");
            }
            if (smsBody) {
              lines.push("");
              lines.push(escapeHtml(smsBody));
            }
            telegramBody = lines.join("\n");
            telegramParseMode = "HTML";
          }
        }

        if (!telegramBody) {
          logger.warn(
            "Skipping Telegram notification because message body is empty.",
          );
        } else {
          for (const userTelegram of userTelegrams) {
            if (!userTelegram.telegramChatId) {
              continue;
            }

            const telegramMessage: TelegramMessage = {
              to: userTelegram.telegramChatId,
              body: telegramBody,
              parseMode: telegramParseMode,
              disableWebPagePreview:
                data.telegramMessage?.disableWebPagePreview ?? true,
            };

            TelegramService.sendTelegramMessage(telegramMessage, {
              projectId: data.projectId,
              incidentId: data.incidentId,
              alertId: data.alertId,
              alertEpisodeId: data.alertEpisodeId,
              incidentEpisodeId: data.incidentEpisodeId,
              monitorId: data.monitorId,
              scheduledMaintenanceId: data.scheduledMaintenanceId,
              statusPageId: data.statusPageId,
              statusPageAnnouncementId: data.statusPageAnnouncementId,
              userId: data.userId,
              teamId: data.teamId,
              onCallPolicyId: data.onCallPolicyId,
              onCallPolicyEscalationRuleId: data.onCallPolicyEscalationRuleId,
              onCallDutyPolicyExecutionLogTimelineId:
                data.onCallDutyPolicyExecutionLogTimelineId,
              onCallScheduleId: data.onCallScheduleId,
            }).catch((err: Error) => {
              logger.error(err);
            });
          }
        }
      }

      if (
        isSentInChat &&
        (notificationSettings.alertBySlack ||
          notificationSettings.alertByMicrosoftTeams ||
          notificationSettings.alertByMattermost)
      ) {
        /*
         * Slack, Microsoft Teams and Mattermost share one derived message:
         * callers hand this method channel payloads for the older channels
         * only, so the workspace body is synthesised from the email subject +
         * SMS body the same way the Telegram fallback body is. Standard
         * markdown — Slack slackifies it, Teams renders it into an adaptive
         * card and Mattermost posts it as it is.
         */
        const subject: string = data.emailEnvelope.subject || "";
        const smsBody: string = data.smsMessage.message || "";

        let workspaceMarkdown: string = "";

        if (subject || smsBody) {
          const lines: Array<string> = [];
          lines.push(
            mdText`🔔 **${subject || "OneUptime notification"}**`.toString(),
          );
          if (smsBody) {
            lines.push("");
            lines.push(smsBody);
          }
          workspaceMarkdown = lines.join("\n");
        }

        const markdownBlock: WorkspacePayloadMarkdown = {
          _type: "WorkspacePayloadMarkdown",
          text: workspaceMarkdown,
        };

        /*
         * What one chat is sent: the event's own message, as that chat
         * draws it, when it has one - with its notification line, and told
         * where it landed - else the message made from the subject and the
         * SMS. Null when there is nothing to send.
         */
        const getChatMessage: (workspaceType: WorkspaceType) => {
          messageBlocks: Array<WorkspaceMessageBlock>;
          notificationText?: string | undefined;
          onSent?:
            | ((sent: WorkspaceSentDirectMessage) => Promise<void>)
            | undefined;
        } | null = (
          workspaceType: WorkspaceType,
        ): {
          messageBlocks: Array<WorkspaceMessageBlock>;
          notificationText?: string | undefined;
          onSent?:
            | ((sent: WorkspaceSentDirectMessage) => Promise<void>)
            | undefined;
        } | null => {
          const byType:
            | Partial<Record<WorkspaceType, Array<WorkspaceMessageBlock>>>
            | undefined = data.workspaceMessage?.messageBlocksByWorkspaceType;
          const ownMessageBlocks: Array<WorkspaceMessageBlock> =
            (byType
              ? byType[workspaceType]
              : data.workspaceMessage?.messageBlocks) || [];

          if (ownMessageBlocks.length > 0) {
            return {
              messageBlocks: ownMessageBlocks,
              notificationText:
                data.workspaceMessage?.notificationText || undefined,
              // Who keeps where the event's own message landed.
              onSent: data.workspaceMessage?.onSent || undefined,
            };
          }

          return workspaceMarkdown ? { messageBlocks: [markdownBlock] } : null;
        };

        if (
          !getChatMessage(WorkspaceType.Slack) &&
          !getChatMessage(WorkspaceType.MicrosoftTeams) &&
          !getChatMessage(WorkspaceType.Mattermost)
        ) {
          logger.warn(
            "Skipping workspace notification because message body is empty.",
          );
        } else {
          const slackMessage: ReturnType<typeof getChatMessage> =
            getChatMessage(WorkspaceType.Slack);
          const teamsMessage: ReturnType<typeof getChatMessage> =
            getChatMessage(WorkspaceType.MicrosoftTeams);
          const mattermostMessage: ReturnType<typeof getChatMessage> =
            getChatMessage(WorkspaceType.Mattermost);

          if (notificationSettings.alertBySlack && slackMessage) {
            const userSlacks: Array<UserSlack> = await this.readOwnRowsOf({
              service: UserSlackService,
              userId: data.userId,
              projectId: data.projectId,
              isVerifiedOnly: true,
              select: {
                slackUserId: true,
              },
            });

            for (const userSlack of userSlacks) {
              if (!userSlack.slackUserId) {
                continue;
              }

              WorkspaceUserNotificationService.sendDirectMessageToUser({
                projectId: data.projectId,
                workspaceType: WorkspaceType.Slack,
                workspaceUserId: userSlack.slackUserId,
                messageBlocks: slackMessage.messageBlocks,
                ...(slackMessage.notificationText
                  ? { notificationText: slackMessage.notificationText }
                  : {}),
                ...(slackMessage.onSent ? { onSent: slackMessage.onSent } : {}),
                messageSummary: subject || smsBody,
                userId: data.userId,
                incidentId: data.incidentId,
                alertId: data.alertId,
                alertEpisodeId: data.alertEpisodeId,
                incidentEpisodeId: data.incidentEpisodeId,
                teamId: data.teamId,
                onCallPolicyId: data.onCallPolicyId,
                onCallPolicyEscalationRuleId: data.onCallPolicyEscalationRuleId,
                onCallScheduleId: data.onCallScheduleId,
              }).catch((err: Error) => {
                logger.error(err);
              });
            }
          }

          if (notificationSettings.alertByMicrosoftTeams && teamsMessage) {
            const userMicrosoftTeamsAccounts: Array<UserMicrosoftTeams> =
              await this.readOwnRowsOf({
                service: UserMicrosoftTeamsService,
                userId: data.userId,
                projectId: data.projectId,
                isVerifiedOnly: true,
                select: {
                  microsoftTeamsUserId: true,
                },
              });

            for (const userMicrosoftTeams of userMicrosoftTeamsAccounts) {
              if (!userMicrosoftTeams.microsoftTeamsUserId) {
                continue;
              }

              WorkspaceUserNotificationService.sendDirectMessageToUser({
                projectId: data.projectId,
                workspaceType: WorkspaceType.MicrosoftTeams,
                workspaceUserId: userMicrosoftTeams.microsoftTeamsUserId,
                messageBlocks: teamsMessage.messageBlocks,
                ...(teamsMessage.notificationText
                  ? { notificationText: teamsMessage.notificationText }
                  : {}),
                ...(teamsMessage.onSent ? { onSent: teamsMessage.onSent } : {}),
                messageSummary: subject || smsBody,
                userId: data.userId,
                incidentId: data.incidentId,
                alertId: data.alertId,
                alertEpisodeId: data.alertEpisodeId,
                incidentEpisodeId: data.incidentEpisodeId,
                teamId: data.teamId,
                onCallPolicyId: data.onCallPolicyId,
                onCallPolicyEscalationRuleId: data.onCallPolicyEscalationRuleId,
                onCallScheduleId: data.onCallScheduleId,
              }).catch((err: Error) => {
                logger.error(err);
              });
            }
          }

          if (notificationSettings.alertByMattermost && mattermostMessage) {
            const userMattermostAccounts: Array<UserMattermost> =
              await this.readOwnRowsOf({
                service: UserMattermostService,
                userId: data.userId,
                projectId: data.projectId,
                isVerifiedOnly: true,
                select: {
                  mattermostUserId: true,
                },
              });

            for (const userMattermost of userMattermostAccounts) {
              if (!userMattermost.mattermostUserId) {
                continue;
              }

              WorkspaceUserNotificationService.sendDirectMessageToUser({
                projectId: data.projectId,
                workspaceType: WorkspaceType.Mattermost,
                workspaceUserId: userMattermost.mattermostUserId,
                messageBlocks: mattermostMessage.messageBlocks,
                ...(mattermostMessage.notificationText
                  ? { notificationText: mattermostMessage.notificationText }
                  : {}),
                ...(mattermostMessage.onSent
                  ? { onSent: mattermostMessage.onSent }
                  : {}),
                messageSummary: subject || smsBody,
                userId: data.userId,
                incidentId: data.incidentId,
                alertId: data.alertId,
                alertEpisodeId: data.alertEpisodeId,
                incidentEpisodeId: data.incidentEpisodeId,
                teamId: data.teamId,
                onCallPolicyId: data.onCallPolicyId,
                onCallPolicyEscalationRuleId: data.onCallPolicyEscalationRuleId,
                onCallScheduleId: data.onCallScheduleId,
              }).catch((err: Error) => {
                logger.error(err);
              });
            }
          }
        }
      }

      if (isSentElsewhere && notificationSettings.alertByCall) {
        /*
         * The project's default Twilio config for calls, when it has one:
         * the calls to project team members go through it instead of the
         * global config.
         */
        const projectTwilioConfigForCalls: TwilioConfig | undefined =
          await this.readProjectTwilioConfigForCalls(data.projectId);

        const userCalls: Array<UserCall> = await this.readOwnRowsOf({
          service: UserCallService,
          userId: data.userId,
          projectId: data.projectId,
          isVerifiedOnly: true,
          select: {
            phone: true,
          },
        });

        for (const userCall of userCalls) {
          CallService.makeCall(
            {
              ...data.callRequestMessage,
              to: userCall.phone!,
            },
            {
              projectId: data.projectId,
              customTwilioConfig: projectTwilioConfigForCalls,
              incidentId: data.incidentId,
              alertId: data.alertId,
              alertEpisodeId: data.alertEpisodeId,
              incidentEpisodeId: data.incidentEpisodeId,
              monitorId: data.monitorId,
              scheduledMaintenanceId: data.scheduledMaintenanceId,
              statusPageId: data.statusPageId,
              statusPageAnnouncementId: data.statusPageAnnouncementId,
              userId: data.userId,
              teamId: data.teamId,
              // OnCall-related fields
              onCallPolicyId: data.onCallPolicyId,
              onCallPolicyEscalationRuleId: data.onCallPolicyEscalationRuleId,
              onCallDutyPolicyExecutionLogTimelineId:
                data.onCallDutyPolicyExecutionLogTimelineId,
              onCallScheduleId: data.onCallScheduleId,
            },
          ).catch((err: Error) => {
            logger.error(err);
          });
        }
      }

      if (isSentElsewhere && notificationSettings.alertByPush) {
        logger.debug(
          `Sending push notification to user ${data.userId.toString()} for event ${data.eventType}`,
        );
        PushNotificationService.sendPushNotificationToUser(
          data.userId,
          data.projectId,
          data.pushNotificationMessage,
          {
            projectId: data.projectId,
            userId: data.userId,
            teamId: data.teamId,
            monitorId: data.monitorId,
            // OnCall-related fields
            onCallPolicyId: data.onCallPolicyId,
            onCallPolicyEscalationRuleId: data.onCallPolicyEscalationRuleId,
            onCallDutyPolicyExecutionLogTimelineId:
              data.onCallDutyPolicyExecutionLogTimelineId,
            onCallScheduleId: data.onCallScheduleId,
          },
        ).catch((err: Error) => {
          logger.error(err);
        });
      }

      if (isSentElsewhere && notificationSettings.alertByWebhook) {
        const userWebhooks: Array<UserWebhook> = await this.readOwnRowsOf({
          service: UserWebhookService,
          userId: data.userId,
          projectId: data.projectId,
          isVerifiedOnly: false,
          select: {
            webhookUrl: true,
            secret: true,
            name: true,
          },
        });

        const webhookPayload: JSONObject = {
          eventType: data.eventType,
          timestamp: new Date().toISOString(),
          projectId: data.projectId.toString(),
          userId: data.userId.toString(),
          subject: data.emailEnvelope?.subject || "",
          message: data.smsMessage?.message || "",
        };

        if (data.incidentId) {
          webhookPayload["incidentId"] = data.incidentId.toString();
        }
        if (data.alertId) {
          webhookPayload["alertId"] = data.alertId.toString();
        }
        if (data.monitorId) {
          webhookPayload["monitorId"] = data.monitorId.toString();
        }
        if (data.scheduledMaintenanceId) {
          webhookPayload["scheduledMaintenanceId"] =
            data.scheduledMaintenanceId.toString();
        }
        if (data.statusPageId) {
          webhookPayload["statusPageId"] = data.statusPageId.toString();
        }
        if (data.statusPageAnnouncementId) {
          webhookPayload["statusPageAnnouncementId"] =
            data.statusPageAnnouncementId.toString();
        }
        if (data.securityCaseId) {
          webhookPayload["securityCaseId"] = data.securityCaseId.toString();
        }
        if (data.onCallPolicyId) {
          webhookPayload["onCallPolicyId"] = data.onCallPolicyId.toString();
        }
        if (data.onCallPolicyEscalationRuleId) {
          webhookPayload["onCallPolicyEscalationRuleId"] =
            data.onCallPolicyEscalationRuleId.toString();
        }

        for (const userWebhook of userWebhooks) {
          if (!userWebhook.webhookUrl) {
            continue;
          }

          WebhookService.sendWebhook(
            {
              url: userWebhook.webhookUrl,
              eventType: data.eventType,
              payload: webhookPayload,
              secret: userWebhook.secret,
            },
            {
              projectId: data.projectId,
              incidentId: data.incidentId,
              alertId: data.alertId,
              monitorId: data.monitorId,
              scheduledMaintenanceId: data.scheduledMaintenanceId,
              statusPageId: data.statusPageId,
              statusPageAnnouncementId: data.statusPageAnnouncementId,
              userId: data.userId,
              teamId: data.teamId,
              onCallPolicyId: data.onCallPolicyId,
              onCallPolicyEscalationRuleId: data.onCallPolicyEscalationRuleId,
              onCallDutyPolicyExecutionLogTimelineId:
                data.onCallDutyPolicyExecutionLogTimelineId,
              onCallScheduleId: data.onCallScheduleId,
            },
          ).catch((err: Error) => {
            logger.error(err);
          });
        }
      }

      if (isSentElsewhere && notificationSettings.alertByCustomChannel) {
        logger.debug(
          `Sending custom channel notifications to user ${data.userId.toString()} for event ${data.eventType}`,
        );

        this.sendToCustomChannels({
          userId: data.userId,
          projectId: data.projectId,
          eventType: data.eventType,
          pushNotificationMessage: data.pushNotificationMessage,
        }).catch((err: Error) => {
          logger.error(err);
        });
      }
    }
  }

  /*
   * A notification through every custom channel that is on
   * (CustomNotificationChannel), for a person who turned custom channels on
   * for this setting (UserNotificationSetting.alertByCustomChannel): one
   * request per channel, naming them, as their on-call pages do. It says
   * what their push notification says - the short form every notification
   * has - and links where that links. Sent in the background, as every
   * other channel is: a channel that is down costs nothing but its own
   * request, and each outcome is in the server's log.
   */
  private async sendToCustomChannels(data: {
    userId: ObjectID;
    projectId: ObjectID;
    eventType: NotificationSettingEventType;
    pushNotificationMessage: PushNotificationMessage;
  }): Promise<void> {
    /*
     * The channels, the project and the person: each read once for a pass
     * that shares its reads - the person with everybody it names (#12334) -
     * and each time elsewhere.
     */
    const channels: Array<CustomNotificationChannel> = await SharedReads.once(
      "UserNotificationSettingService:customChannelsThatAreOn",
      async (): Promise<Array<CustomNotificationChannel>> => {
        const channelsThatAreOn: Array<CustomNotificationChannel> =
          await CustomNotificationChannelService.getChannelsThatAreOn();

        return channelsThatAreOn;
      },
    );

    if (channels.length === 0) {
      return;
    }

    const [user, project]: [User | null, Project | null] = await Promise.all([
      SharedReads.forPerson<User | null>({
        key: "UserNotificationSettingService:customChannelPerson",
        userId: data.userId,
        readForPeople: async (
          userIds: Array<string>,
        ): Promise<Map<string, User | null>> => {
          const users: Array<User> = await UserService.findBy({
            query: {
              _id: QueryHelper.any(userIds),
            },
            select: {
              _id: true,
              name: true,
              email: true,
            },
            limit: userIds.length,
            skip: 0,
            props: {
              isRoot: true,
            },
          });

          const usersById: Map<string, User | null> = new Map<
            string,
            User | null
          >();

          for (const user of users) {
            usersById.set(user.id?.toString().toLowerCase() || "", user);
          }

          return usersById;
        },
        readForOne: (): Promise<User | null> => {
          return UserService.findOneById({
            id: data.userId,
            select: {
              _id: true,
              name: true,
              email: true,
            },
            props: {
              isRoot: true,
            },
          });
        },
        nobody: null,
      }),
      SharedReads.once(
        `UserNotificationSettingService:customChannelProject:${data.projectId.toString()}`,
        (): Promise<Project | null> => {
          return ProjectService.findOneById({
            id: data.projectId,
            select: {
              _id: true,
              name: true,
            },
            props: {
              isRoot: true,
            },
          });
        },
      ),
    ]);

    const message: PushNotificationMessage = data.pushNotificationMessage || {
      title: "",
      body: "",
    };

    const sendable: Array<CustomNotificationChannel> = channels.filter(
      (channel: CustomNotificationChannel): boolean => {
        return Boolean(channel.id);
      },
    );

    /*
     * Every channel at once, each on its own: one that is slow - a request
     * is tried again for half a minute - holds up no other, and one whose
     * send throws stops no other.
     */
    const results: Array<PromiseSettledResult<CustomChannelDeliveryResult>> =
      await Promise.allSettled(
        sendable.map(
          (
            channel: CustomNotificationChannel,
          ): Promise<CustomChannelDeliveryResult> => {
            return CustomNotificationChannelDeliveryService.send({
              customNotificationChannelId: channel.id!,
              eventType: CustomChannelEvent.Notification,
              // A project a master admin blocked sends nothing.
              projectId: data.projectId,
              payload: buildCustomChannelNotificationPayload({
                sentAt: OneUptimeDate.getCurrentDate(),
                channel: {
                  id: channel.id!.toString(),
                  name: channel.name || "",
                },
                notificationType: data.eventType,
                title: message.title || "",
                message: message.body || "",
                url: message.url || message.clickAction || undefined,
                project: {
                  id: data.projectId.toString(),
                  name: project?.name || "",
                },
                user: {
                  id: data.userId.toString(),
                  name: user?.name?.toString() || "",
                  email: user?.email?.toString() || "",
                },
              }),
            });
          },
        ),
      );

    results.forEach(
      (
        result: PromiseSettledResult<CustomChannelDeliveryResult>,
        index: number,
      ): void => {
        const channelId: string = sendable[index]?.id?.toString() || "";

        if (result.status === "rejected") {
          logger.warn(
            `Custom channel ${channelId}: a ${data.eventType} notification for user ${data.userId.toString()} could not be sent. ${result.reason instanceof Error ? result.reason.message : String(result.reason)}`,
          );
          return;
        }

        if (!result.value.ok) {
          logger.warn(
            `Custom channel ${channelId}: a ${data.eventType} notification for user ${data.userId.toString()} was not delivered. ${result.value.message}`,
          );
        }
      },
    );
  }

  /*
   * A person's setting for an event in a project, read only while they are
   * a member of it (ProjectMembership): their first row, by id, or none.
   * Inside a pass that names them, read once for everybody it names
   * (SharedReads.forPerson, #12334): the membership condition rides on that
   * read as it does on theirs. Elsewhere, read on its own.
   */
  private async readNotificationSettingOf(data: {
    userId: ObjectID;
    projectId: ObjectID;
    eventType: NotificationSettingEventType;
  }): Promise<UserNotificationSetting | null> {
    return await SharedReads.forPerson<UserNotificationSetting | null>({
      key: settingReadKey(data.projectId, data.eventType),
      userId: data.userId,
      readForPeople: async (
        userIds: Array<string>,
      ): Promise<Map<string, UserNotificationSetting | null> | undefined> => {
        const settings: Array<UserNotificationSetting> = await this.findBy({
          query: {
            userId: ProjectMembership.userIdAmongMembers({
              userIds: userIds,
              projectId: data.projectId,
            }),
            projectId: data.projectId,
            eventType: data.eventType,
          },
          select: {
            ...NOTIFICATION_SETTING_CHANNELS_SELECT,
            userId: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

        // Every row of theirs, or each reads their own.
        if (settings.length >= LIMIT_PER_PROJECT) {
          return undefined;
        }

        const settingOfPerson: Map<string, UserNotificationSetting | null> =
          new Map<string, UserNotificationSetting | null>();

        // In the order read, by id: each person's first, as their own read's.
        for (const setting of settings) {
          const person: string = setting.userId?.toString().toLowerCase() || "";

          if (person && !settingOfPerson.has(person)) {
            settingOfPerson.set(person, setting);
          }
        }

        return settingOfPerson;
      },
      readForOne: (): Promise<UserNotificationSetting | null> => {
        return this.findOneBy({
          query: {
            userId: ProjectMembership.userIdWhileMember({
              userId: data.userId,
              projectId: data.projectId,
            }),
            projectId: data.projectId,
            eventType: data.eventType,
          },
          select: {
            ...NOTIFICATION_SETTING_CHANNELS_SELECT,
          },
          props: {
            isRoot: true,
          },
        });
      },
      nobody: null,
    });
  }

  /*
   * A person's rows of one of their method tables - their emails, numbers,
   * chat accounts or webhooks - in a project: only the ones they verified,
   * when the channel needs that, in the order they were added. Inside a pass
   * that names them, read once for everybody it names (SharedReads.forPerson,
   * #12334). Elsewhere, read on its own.
   */
  private async readOwnRowsOf<TRow extends DatabaseBaseModel>(data: {
    service: DatabaseService<TRow>;
    userId: ObjectID;
    projectId: ObjectID;
    isVerifiedOnly: boolean;
    select: Select<TRow>;
  }): Promise<Array<TRow>> {
    const queryFor: (
      userId: ObjectID | FindWhereProperty<any>,
    ) => Query<TRow> = (
      userId: ObjectID | FindWhereProperty<any>,
    ): Query<TRow> => {
      return (data.isVerifiedOnly
        ? {
            userId: userId,
            projectId: data.projectId,
            isVerified: true,
          }
        : {
            userId: userId,
            projectId: data.projectId,
          }) as unknown as Query<TRow>;
    };

    return await SharedReads.forPerson<Array<TRow>>({
      key: `UserNotificationSettingService:${data.service.getModel().tableName}:${data.projectId.toString()}:${data.isVerifiedOnly ? "verified" : "all"}`,
      userId: data.userId,
      readForPeople: async (
        userIds: Array<string>,
      ): Promise<Map<string, Array<TRow>> | undefined> => {
        const rows: Array<TRow> = await data.service.findBy({
          query: queryFor(QueryHelper.any(userIds)),
          select: {
            ...data.select,
            userId: true,
          } as Select<TRow>,
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

        // Every row of theirs, or each reads their own.
        if (rows.length >= LIMIT_PER_PROJECT) {
          return undefined;
        }

        return SharedReads.byPerson(rows, (row: TRow): unknown => {
          return row.getColumnValue("userId");
        });
      },
      readForOne: (): Promise<Array<TRow>> => {
        return data.service.findBy({
          query: queryFor(data.userId),
          select: data.select,
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          props: {
            isRoot: true,
          },
        });
      },
      nobody: [],
    });
  }

  /*
   * The project's default Twilio config for SMS, and its default for calls:
   * the SMS and calls to its team members go through it instead of the
   * global config (Types/CallAndSMS/TwilioConfigDefaults). Each read once
   * for a pass that shares its reads (#12334), and each time elsewhere. One
   * for each kind of message, so a text never goes through the config read
   * for calls.
   */
  private async readProjectTwilioConfigForSms(
    projectId: ObjectID,
  ): Promise<TwilioConfig | undefined> {
    return await SharedReads.once(
      `UserNotificationSettingService:projectTwilioConfig:${projectId.toString()}:${TwilioMessageKind.SMS}`,
      async (): Promise<TwilioConfig | undefined> => {
        const projectTwilioConfigForSms: TwilioConfig | undefined =
          await ProjectCallSMSConfigService.getProjectDefaultTwilioConfig(
            projectId,
            TwilioMessageKind.SMS,
          );

        return projectTwilioConfigForSms;
      },
    );
  }

  private async readProjectTwilioConfigForCalls(
    projectId: ObjectID,
  ): Promise<TwilioConfig | undefined> {
    return await SharedReads.once(
      `UserNotificationSettingService:projectTwilioConfig:${projectId.toString()}:${TwilioMessageKind.Call}`,
      async (): Promise<TwilioConfig | undefined> => {
        const projectTwilioConfigForCalls: TwilioConfig | undefined =
          await ProjectCallSMSConfigService.getProjectDefaultTwilioConfig(
            projectId,
            TwilioMessageKind.Call,
          );

        return projectTwilioConfigForCalls;
      },
    );
  }

  @CaptureSpan()
  public async removeDefaultNotificationSettingsForUser(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    // check if this user is not in the project anymore.
    const count: PositiveNumber = await TeamMemberService.countBy({
      query: {
        projectId,
        userId,
        hasAcceptedInvitation: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (count.toNumber() === 0) {
      await this.deleteBy({
        query: {
          projectId,
          userId,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });
    }
  }

  @CaptureSpan()
  public async addDefaultNotificationSettingsForUser(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addProbeOwnerNotificationSettings(userId, projectId);
    await this.addIncidentNotificationSettings(userId, projectId);
    await this.addMonitorNotificationSettings(userId, projectId);
    await this.addOnCallNotificationSettings(userId, projectId);
    await this.addAlertNotificationSettings(userId, projectId);
    await this.addAlertEpisodeNotificationSettings(userId, projectId);
    await this.addIncidentEpisodeNotificationSettings(userId, projectId);
    await this.addScheduledMaintenanceNotificationSettings(userId, projectId);
    await this.addSloNotificationSettings(userId, projectId);
    await this.addDataOwnerNotificationSettings(userId, projectId);
    await this.addResourceOwnerNotificationSettings(userId, projectId);
    await this.addIncomingCallNotificationSettings(userId, projectId);
    await this.addSecurityCaseNotificationSettings(userId, projectId);
    await this.addSecurityHuntNotificationSettings(userId, projectId);
    await this.addNewMemberCloudBudgetNotificationSettings(userId, projectId);
    await this.addExceptionNotificationSettings(userId, projectId);
    await this.addPostmortemMentionNotificationSettings(userId, projectId);
    await this.addPublicNoteApprovalNotificationSettings(userId, projectId);
  }

  /*
   * Public note approval (PublicNoteApprovalNotifications): a note waiting
   * for the person's approval by email and push - it is published only once
   * somebody approves it, and customers wait for it - and how a note they
   * sent was decided by email. Every member gets them, as with every other
   * event; only the approvers of a note, and whoever sent it, are ever told.
   * Idempotent: the notifications seed these too before sending, for the
   * members who joined before they existed.
   */
  @CaptureSpan()
  public async addPublicNoteApprovalNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_REQUESTED_NOTIFICATION,
      { alertByPush: true },
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_DECIDED_NOTIFICATION,
    );
  }

  /*
   * An exception assigned to the person, or to a team they are on
   * (ExceptionAssignmentNotifications), by email: as every owner-added
   * event, it is the person being handed something to look at. Idempotent -
   * the notification seeds it too before sending, for the members who
   * joined before it existed.
   */
  @CaptureSpan()
  public async addExceptionNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_EXCEPTION_ASSIGNED_NOTIFICATION,
    );
  }

  /*
   * Someone mentions the person in an incident's postmortem, or in a comment
   * on it (PostmortemMentionNotifications, #12074), by email and push: they
   * are asked to look at something, often while the team is writing.
   * Idempotent - the notification seeds it too before sending, for the
   * members who joined before it existed.
   */
  @CaptureSpan()
  public async addPostmortemMentionNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_POSTMORTEM_MENTION_NOTIFICATION,
      { alertByPush: true },
    );
  }

  /*
   * A scheduled hunt that names the person, or a team they are on, finds
   * security events (SecurityHuntNotifications), by email and push: they
   * were named on the hunt to hear exactly this. Every member gets it, as
   * with every other event; only the people a hunt names are ever told.
   * Idempotent - the AddSecurityHuntNotificationSettingsForUsers data
   * migration calls this for every existing member, and the notifications
   * seed it too before sending.
   */
  @CaptureSpan()
  /*
   * A cloud budget's early threshold (#11008), by email: what a member who
   * joins now starts with. One who joined before is given theirs the first
   * time a budget tells them (addCloudBudgetNotificationSettings).
   */
  public async addNewMemberCloudBudgetNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_CLOUD_BUDGET_THRESHOLD_NOTIFICATION,
    );
  }

  public async addSecurityHuntNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_SECURITY_HUNT_FOUND_NOTIFICATION,
      { alertByPush: true },
    );
  }

  /*
   * Scheduled cloud cost reports (CloudCostReportSender, #11009), by email
   * only: a report is read, never paged. Idempotent - the sender seeds it
   * before each send, so a member who joined before the event existed gets
   * it then.
   */
  @CaptureSpan()
  public async addCloudCostReportNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_CLOUD_COST_REPORT_NOTIFICATION,
    );
  }

  /*
   * The security case events (SecurityCaseNotifications), by email and push:
   * a Critical case, a case handed to you, a containment step waiting for
   * your approval, a case about to miss a response target and a task handed
   * to you each need somebody now, and a phone is where they are seen
   * first. Every member gets them, as with every other event; only the
   * people who can read a case are ever told about it. Idempotent - the
   * AddSecurityCaseNotificationSettingsForUsers and
   * AddSecurityCaseTargetAndTaskNotificationSettingsForUsers data migrations
   * call this for every existing member, and the notifications seed it too
   * before sending.
   */
  @CaptureSpan()
  public async addSecurityCaseNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION,
      { alertByPush: true },
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_SECURITY_CASE_ASSIGNED_NOTIFICATION,
      { alertByPush: true },
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_SECURITY_PLAYBOOK_APPROVAL_NOTIFICATION,
      { alertByPush: true },
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_SECURITY_CASE_TARGET_NOTIFICATION,
      { alertByPush: true },
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_SECURITY_CASE_TASK_ASSIGNED_NOTIFICATION,
      { alertByPush: true },
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_SECURITY_CASE_STEP_REGRESSED_NOTIFICATION,
      { alertByPush: true },
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_SECURITY_CASE_AI_HANDED_OFF_NOTIFICATION,
      { alertByPush: true },
    );
  }

  /*
   * Email on by default: a missed call is a customer who could not reach
   * anyone, and the owners are the people who can call them back.
   * Idempotent - the AddIncomingCallMissedNotificationSettingsForUsers data
   * migration calls this for every existing member, and the missed call
   * notification seeds it too before sending.
   */
  @CaptureSpan()
  public async addIncomingCallNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_INCOMING_CALL_MISSED_OWNER_NOTIFICATION,
    );
  }

  private async addSloNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_SLO_OWNER_STATUS_CHANGE_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_SLO_OWNER_ADDED_NOTIFICATION,
    );
  }

  /*
   * Being made an owner of a table, a pipeline or a data store (#9681), by
   * an owner rule whose Notify Owners is on or by a person on its Owners
   * page: on by email, as being made an SLO's or a probe's owner is. The
   * owner jobs (Workers DataAssetOwners, DataPipelineOwners,
   * DataStoreOwners) seed it too before they send, for the members who
   * joined before it existed.
   */
  public async addDataOwnerNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_DATA_ASSET_OWNER_ADDED_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_DATA_PIPELINE_OWNER_ADDED_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_DATA_STORE_OWNER_ADDED_NOTIFICATION,
    );
  }

  /*
   * Being made an owner of a service or a piece of infrastructure, of a
   * dashboard, a workflow or a runbook, or of an on-call policy, schedule
   * or incoming call policy (#9700), or of a monitor group or a runner
   * (#9758), by an owner rule whose Notify Owners is on or by a person on
   * its Owners page: on by email, as being made the owner of a table is.
   * The owner jobs (Workers ResourceOwnersAdded) seed each too before they
   * send, for the members who joined before it existed.
   */
  public async addResourceOwnerNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_SERVICE_OR_INFRASTRUCTURE_OWNER_ADDED_NOTIFICATION,
    );

    /*
     * By email, as the owner events start: the API token of an XCP-ng
     * connection that reads pools they own is about to expire (#11316).
     * The job seeds it too before it tells, for the members who joined
     * before it existed (Workers XcpNg:WarnExpiringApiTokens).
     */
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_XCP_NG_API_TOKEN_EXPIRING_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_DASHBOARD_OWNER_ADDED_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_WORKFLOW_OWNER_ADDED_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_RUNBOOK_OWNER_ADDED_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_RUNNER_OWNER_ADDED_NOTIFICATION,
    );

    /*
     * A runner they own going offline, and coming back (#12963): on by
     * email, as a probe's status changes are. Workers Runner:UpdateLiveStatus
     * seeds it too before it tells, for the members who joined before it
     * existed.
     */
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_RUNNER_STATUS_CHANGED_OWNER_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_MONITOR_GROUP_OWNER_ADDED_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_ON_CALL_POLICY_OWNER_ADDED_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_ON_CALL_SCHEDULE_OWNER_ADDED_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_INCOMING_CALL_POLICY_OWNER_ADDED_NOTIFICATION,
    );
  }

  private async addScheduledMaintenanceNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_SCHEDULED_MAINTENANCE_REMINDER_OWNER_NOTIFICATION,
    );
  }

  private async addProbeOwnerNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_PROBE_OWNER_ADDED_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_PROBE_STATUS_CHANGED_OWNER_NOTIFICATION,
    );

    /*
     * By email, as a probe's status changes are: told once for each major
     * release of OneUptime a probe they own falls behind (#9977). The job
     * seeds it too before it tells, for the members who joined before it
     * existed (Workers Probe:NotifyMajorReleaseBehind).
     */
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_PROBE_MAJOR_RELEASE_BEHIND_OWNER_NOTIFICATION,
    );
  }

  private async addIncidentNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_INCIDENT_STATE_CHANGED_OWNER_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_INCIDENT_REMINDER_OWNER_NOTIFICATION,
    );

    /*
     * By email, as a new member starts "Incident created" too: what
     * addIncidentSlaBreachedNotificationSettings would give them.
     */
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_INCIDENT_SLA_BREACHED_OWNER_NOTIFICATION,
    );
  }

  /*
   * Gives a person their SLA breach setting when they have none (see
   * SLA_BREACH_CHANNELS for what it starts with); one they have is never
   * touched. Idempotent. A new member gets it by email with the other
   * incident events (addIncidentNotificationSettings); every existing
   * member gets it from the AddIncidentSlaBreachedNotificationSettingsForUsers
   * data migration, and CheckSlaBreaches makes sure of it before it sends -
   * sendUserNotification sends nothing for an event a person has no setting
   * for.
   */
  @CaptureSpan()
  public async addIncidentSlaBreachedNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    if (
      await this.hasSettingFor({
        userId: userId,
        projectId: projectId,
        eventType:
          NotificationSettingEventType.SEND_INCIDENT_SLA_BREACHED_OWNER_NOTIFICATION,
      })
    ) {
      return;
    }

    const incidentCreated: UserNotificationSetting | null =
      await this.findOneBy({
        query: {
          userId,
          projectId,
          eventType:
            NotificationSettingEventType.SEND_INCIDENT_CREATED_OWNER_NOTIFICATION,
        },
        select: {
          alertByEmail: true,
          alertBySMS: true,
          alertByCall: true,
          alertByPush: true,
          alertByWhatsApp: true,
          alertByTelegram: true,
          alertBySlack: true,
          alertByMicrosoftTeams: true,
          alertByMattermost: true,
          alertByWebhook: true,
          alertByCustomChannel: true,
        },
        props: {
          isRoot: true,
        },
      });

    const item: UserNotificationSetting = new UserNotificationSetting();
    item.userId = userId;
    item.projectId = projectId;
    item.eventType =
      NotificationSettingEventType.SEND_INCIDENT_SLA_BREACHED_OWNER_NOTIFICATION;

    for (const channel of SLA_BREACH_CHANNELS) {
      if (incidentCreated?.[channel] === true) {
        item[channel] = true;
      }
    }

    item.alertByEmail = true;

    await this.createDefaultSetting(item);
  }

  /*
   * Gives a person their cloud budget setting when they have none (see
   * CLOUD_BUDGET_NOTICE_CHANNELS for what it starts with); one they have is
   * never touched. Idempotent. CloudBudgetNotices makes sure of it before
   * it tells anyone - sendUserNotification sends nothing for an event a
   * person has no setting for - so a member who joined before the event
   * existed is told too.
   */
  @CaptureSpan()
  public async addCloudBudgetNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    if (
      await this.hasSettingFor({
        userId: userId,
        projectId: projectId,
        eventType:
          NotificationSettingEventType.SEND_CLOUD_BUDGET_THRESHOLD_NOTIFICATION,
      })
    ) {
      return;
    }

    const alertCreated: UserNotificationSetting | null = await this.findOneBy({
      query: {
        userId,
        projectId,
        eventType:
          NotificationSettingEventType.SEND_ALERT_CREATED_OWNER_NOTIFICATION,
      },
      select: {
        alertBySlack: true,
        alertByMicrosoftTeams: true,
        alertByMattermost: true,
      },
      props: {
        isRoot: true,
      },
    });

    const item: UserNotificationSetting = new UserNotificationSetting();
    item.userId = userId;
    item.projectId = projectId;
    item.eventType =
      NotificationSettingEventType.SEND_CLOUD_BUDGET_THRESHOLD_NOTIFICATION;

    for (const channel of CLOUD_BUDGET_NOTICE_CHANNELS) {
      if (alertCreated?.[channel] === true) {
        item[channel] = true;
      }
    }

    item.alertByEmail = true;

    await this.createDefaultSetting(item);
  }

  private async addMonitorNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_MONITOR_NOTIFICATION_WHEN_NO_PROBES_ARE_MONITORING_THE_MONITOR,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_MONITOR_NOTIFICATION_WHEN_PORBE_STATUS_CHANGES,
    );
  }

  public async addOnCallNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_WHEN_USER_IS_ON_CALL_ROSTER,
    );

    /*
     * SEND_WHEN_USER_IS_NEXT_ON_CALL_ROSTER starts off for new members
     * (#11840): on weekly or multi-day rotations it fires days or weeks early
     * at the preceding handoff. New members instead get a default 24-hour
     * shift reminder (UserOnCallShiftReminderService.addDefaultReminderForUser)
     * delivered through SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS below, and can
     * still opt in to "You are up next on-call" under Notification Settings.
     */

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_WHEN_USER_IS_ADDED_TO_ON_CALL_POLICY,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_WHEN_USER_IS_REMOVED_FROM_ON_CALL_POLICY,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_WHEN_USER_IS_NO_LONGER_ACTIVE_ON_ON_CALL_ROSTER,
    );

    await this.addShiftReminderNotificationSettings(userId, projectId);
  }

  /*
   * The two shift-reminder events ("before my shift starts", "my upcoming
   * shift is reassigned"). Email AND push on by default: a reminder that
   * only lands in a mailbox is easy to miss at 05:45, and both are the
   * user's own lead times, not a page. Idempotent — the
   * AddShiftReminderNotificationSettingsForUsers data migration calls this
   * for every existing member, and sendUserNotification sends nothing
   * without a row, so this is what makes the reminder worker's output
   * non-zero for users who joined before the events existed.
   */
  @CaptureSpan()
  public async addShiftReminderNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_BEFORE_USER_ON_CALL_SHIFT_STARTS,
      { alertByPush: true },
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_WHEN_USER_ON_CALL_SHIFT_IS_REASSIGNED,
      { alertByPush: true },
    );
  }

  private async addAlertNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_ALERT_CREATED_OWNER_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_ALERT_STATE_CHANGED_OWNER_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_ALERT_REMINDER_OWNER_NOTIFICATION,
    );
  }

  private async addAlertEpisodeNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_ALERT_EPISODE_CREATED_OWNER_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_ALERT_EPISODE_STATE_CHANGED_OWNER_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_ALERT_ADDED_TO_EPISODE_OWNER_NOTIFICATION,
    );
  }

  private async addIncidentEpisodeNotificationSettings(
    userId: ObjectID,
    projectId: ObjectID,
  ): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_INCIDENT_EPISODE_CREATED_OWNER_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_INCIDENT_EPISODE_STATE_CHANGED_OWNER_NOTIFICATION,
    );

    await this.addNotificationSettingIfNotExists(
      userId,
      projectId,
      NotificationSettingEventType.SEND_INCIDENT_ADDED_TO_EPISODE_OWNER_NOTIFICATION,
    );
  }

  /*
   * Ensures a UserNotificationSetting row exists for the given user, project
   * and event type. If no row exists, a default-enabled (email) row is
   * created. This is useful for event types added after a user joined a
   * project, since sendUserNotification no-ops when no row exists.
   */
  @CaptureSpan()
  public async ensureSettingExistsForUser(data: {
    userId: ObjectID;
    projectId: ObjectID;
    eventType: NotificationSettingEventType;
  }): Promise<void> {
    await this.addNotificationSettingIfNotExists(
      data.userId,
      data.projectId,
      data.eventType,
    );
  }

  /*
   * Whether a person has a setting for an event in a project at all, member
   * or not: what a job that tells several people checks before it hands each
   * of them to sendUserNotification, which sends nothing without one
   * (OnCallShiftReminderRunner). Inside a pass that names them, read once
   * for everybody it names, and a setting made since that read is still
   * found (hasSettingFor, #12689). Elsewhere, read on its own.
   */
  @CaptureSpan()
  public async hasNotificationSetting(data: {
    userId: ObjectID;
    projectId: ObjectID;
    eventType: NotificationSettingEventType;
  }): Promise<boolean> {
    return await this.hasSettingFor(data);
  }

  private async addNotificationSettingIfNotExists(
    userId: ObjectID,
    projectId: ObjectID,
    eventType: NotificationSettingEventType,
    options?: { alertByPush?: boolean | undefined },
  ): Promise<void> {
    if (
      await this.hasSettingFor({
        userId: userId,
        projectId: projectId,
        eventType: eventType,
      })
    ) {
      return;
    }

    const item: UserNotificationSetting = new UserNotificationSetting();
    item.userId = userId;
    item.projectId = projectId;
    item.eventType = eventType;
    item.alertByEmail = true;

    if (options?.alertByPush) {
      item.alertByPush = true;
    }

    await this.createDefaultSetting(item);
  }

  /*
   * Whether a person has a setting for an event in a project: any row of
   * theirs, member or not, as the check before a create counts them.
   *
   * Inside a pass that names them - a notification that tells several
   * people, each seeded as they are told (#12603) - it is read once for
   * everybody the pass names, and only a setting that read finds is taken
   * from it. A person it finds none for is read again on their own, as
   * everybody was: a setting another server made since the read is found
   * then, and not made twice. Made since, it may be newer than the pass's
   * read of everybody's settings too, so their notification reads their
   * own setting, and finds it (forgetPerson), as after a setting is made
   * for them here. Elsewhere, read on its own.
   */
  private async hasSettingFor(data: {
    userId: ObjectID;
    projectId: ObjectID;
    eventType: NotificationSettingEventType;
  }): Promise<boolean> {
    const isTheirsFound: () => Promise<boolean> =
      async (): Promise<boolean> => {
        const settings: PositiveNumber = await this.countBy({
          query: {
            userId: data.userId,
            projectId: data.projectId,
            eventType: data.eventType,
          },
          props: {
            isRoot: true,
          },
        });

        return settings.toNumber() > 0;
      };

    // Null: the read for everybody found no setting of theirs.
    const isFound: boolean | null = await SharedReads.forPerson<boolean | null>(
      {
        key: settingFoundReadKey(data.projectId, data.eventType),
        userId: data.userId,
        readForPeople: async (
          userIds: Array<string>,
        ): Promise<Map<string, boolean | null> | undefined> => {
          const settings: Array<UserNotificationSetting> = await this.findBy({
            query: {
              userId: QueryHelper.any(userIds),
              projectId: data.projectId,
              eventType: data.eventType,
            },
            select: {
              userId: true,
            },
            limit: LIMIT_PER_PROJECT,
            skip: 0,
            props: {
              isRoot: true,
            },
          });

          // Every row of theirs, or each reads their own.
          if (settings.length >= LIMIT_PER_PROJECT) {
            return undefined;
          }

          const found: Map<string, boolean | null> = new Map<
            string,
            boolean | null
          >();

          for (const setting of settings) {
            const person: string =
              setting.userId?.toString().toLowerCase() || "";

            if (person) {
              found.set(person, true);
            }
          }

          return found;
        },
        readForOne: isTheirsFound,
        nobody: null,
      },
    );

    if (isFound !== null) {
      return isFound;
    }

    const isMadeSince: boolean = await isTheirsFound();

    if (isMadeSince) {
      SharedReads.forgetPerson({
        key: settingReadKey(data.projectId, data.eventType),
        userId: data.userId,
      });
    }

    return isMadeSince;
  }

  /*
   * Makes a person's default setting for an event: what every add...
   * NotificationSettings method above makes for one who has none. Each of
   * them makes it through here, never with create() of its own.
   *
   * It is made as a notification tells them, in a pass that may have read
   * the settings of everybody it tells before this one existed - and a
   * create that failed may have lost to another server's. So their
   * notification reads their own setting, and finds it (forgetPerson). Read
   * with everybody's, it was missed: of the people a notification told
   * together, none of them with a setting for its event yet, only the first
   * was told (#12664). Outside a pass, nothing to forget.
   */
  private async createDefaultSetting(
    setting: UserNotificationSetting,
  ): Promise<void> {
    try {
      await this.create({
        data: setting,
        props: {
          isRoot: true,
        },
      });
    } finally {
      if (setting.userId && setting.projectId && setting.eventType) {
        SharedReads.forgetPerson({
          key: settingReadKey(setting.projectId, setting.eventType),
          userId: setting.userId,
        });
      }
    }
  }

  @CaptureSpan()
  protected override async onBeforeCreate(
    createBy: CreateBy<UserNotificationSetting>,
  ): Promise<OnCreate<UserNotificationSetting>> {
    // check if the same event for same user is added.
    if (!createBy.data.projectId) {
      throw new BadDataException(
        "ProjectId is required for UserNotificationSetting",
      );
    }

    if (!createBy.data.userId) {
      throw new BadDataException(
        "UserId is required for UserNotificationSetting",
      );
    }

    if (!createBy.data.eventType) {
      throw new BadDataException(
        "EventType is required for UserNotificationSetting",
      );
    }

    const count: PositiveNumber = await this.countBy({
      query: {
        projectId: createBy.data.projectId,
        userId: createBy.data.userId,
        eventType: createBy.data.eventType,
      },
      props: {
        isRoot: true,
      },
    });

    if (count.toNumber() > 0) {
      throw new BadDataException(
        "Notification Setting of the same event type already exists for the user.",
      );
    }

    await checkMinimumSecurityCasePriority({
      minimumSecurityCasePriorityId: RelationIdUtil.readIntoIdColumn(
        createBy.data as unknown as Record<string, unknown>,
        MINIMUM_PRIORITY_KEYS,
        "Minimum Security Case Priority",
      ),
      eventType: createBy.data.eventType,
      projectIds: createBy.data.projectId ? [createBy.data.projectId] : [],
    });

    return {
      createBy,
      carryForward: undefined,
    };
  }

  @CaptureSpan()
  protected override async onBeforeUpdate(
    updateBy: UpdateBy<UserNotificationSetting>,
  ): Promise<OnUpdate<UserNotificationSetting>> {
    /*
     * The event a row is for is fixed (the matrix only switches channels),
     * so a priority choice is checked against the rows it lands on: the
     * rows the update writes, read the way every hook that judges an update
     * by its rows reads them (findRowsAndHoldUpdateToThem), with the update
     * held to them - so the rows checked are the rows written.
     */
    const minimumSecurityCasePriorityId: ObjectID | null =
      RelationIdUtil.readIntoIdColumn(
        updateBy.data as unknown as Record<string, unknown>,
        MINIMUM_PRIORITY_KEYS,
        "Minimum Security Case Priority",
      );

    if (minimumSecurityCasePriorityId) {
      const rows: Array<UserNotificationSetting> =
        await this.findRowsAndHoldUpdateToThem(updateBy, {
          eventType: true,
          projectId: true,
        });

      await checkMinimumSecurityCasePriority({
        minimumSecurityCasePriorityId,
        eventType: undefined,
        projectIds: rows
          .map((row: UserNotificationSetting): ObjectID | undefined => {
            return row.projectId;
          })
          .filter((id: ObjectID | undefined): id is ObjectID => {
            return Boolean(id);
          }),
      });

      const isAnotherEventsRow: boolean = rows.some(
        (row: UserNotificationSetting): boolean => {
          return (
            row.eventType !==
            NotificationSettingEventType.SEND_SECURITY_CASE_OPENED_NOTIFICATION
          );
        },
      );

      if (isAnotherEventsRow) {
        throw new BadDataException(
          "Only the New Security Case setting has a priority to choose.",
        );
      }
    }

    return {
      updateBy,
      carryForward: null,
    };
  }
}

export default new Service();
