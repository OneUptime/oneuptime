import { buildNotificationSms } from "../../../Utils/Sms/NotificationSms";
import { CallRequestMessage } from "../../../Types/Call/CallRequest";
import OneUptimeDate from "../../../Types/Date";
import Dictionary from "../../../Types/Dictionary";
import { EmailEnvelope } from "../../../Types/Email/EmailMessage";
import EmailTemplateType from "../../../Types/Email/EmailTemplateType";
import NotificationSettingEventType from "../../../Types/NotificationSetting/NotificationSettingEventType";
import PushNotificationMessage from "../../../Types/PushNotification/PushNotificationMessage";
import { RUNNER_ALIVE_WINDOW_IN_MINUTES } from "../../../Types/Runner/RunnerLiveStatus";
import { SMSMessage } from "../../../Types/SMS/SMS";
import Timezone from "../../../Types/Timezone";
import PushNotificationUtil from "../PushNotificationUtil";

/*
 * WHAT A RUNNER'S OWNERS ARE TOLD WHEN IT GOES OFFLINE, AND WHEN IT IS BACK
 * (OneUptime issue #12963), on every channel their "Runner status changed"
 * setting uses. Workers Runner:UpdateLiveStatus decides when
 * (Types/Runner/RunnerOfflineEpisode): once for each time it is away, and
 * once that it is back.
 *
 *   - Email: which Runner, its status and last heartbeat in the reader's
 *     time zone, what waits while it is away and what to check, with the
 *     Runner's page as its button, and why the reader was told.
 *   - SMS, and the Slack, Microsoft Teams, Mattermost and Telegram messages
 *     and webhooks made from the subject and the SMS: one line that stands
 *     alone.
 *   - Push, and the custom channels that send what push says: the line, a
 *     tap away from the Runner's page. One push for each Runner: the one
 *     that says it is back replaces the one that said it went offline.
 *   - A call: the line, spoken.
 *   - No WhatsApp: WhatsApp delivers only templates Meta has approved, and
 *     none of them says this (Types/WhatsApp/WhatsAppEventTemplates).
 *
 * Pure: the job reads the Runner, its owners and its link, and sends.
 */

export enum RunnerConnectionChange {
  WentOffline = "went-offline",
  BackOnline = "back-online",
}

export interface RunnerConnectionNotificationInput {
  change: RunnerConnectionChange;
  runnerId: string;
  runnerName: string;
  runnerDescription?: string | null | undefined;
  projectName: string;
  // The Runner's last heartbeat.
  lastHeartbeat: Date;
  // The reader's time zones and clock, for the email's last heartbeat.
  timezones: Array<Timezone>;
  use12HourFormat: boolean;
  // The Runner's page in the Dashboard.
  viewRunnerLink: string;
  /*
   * Whether the reader is one of the Runner's owners, or one of the
   * project's owners told in their place: the email says which.
   */
  isOwner: boolean;
}

export interface RunnerConnectionNotificationContent {
  emailEnvelope: EmailEnvelope;
  smsMessage: SMSMessage;
  callRequestMessage: CallRequestMessage;
  pushNotificationMessage: PushNotificationMessage;
}

export default class RunnerConnectionNotification {
  public static readonly EVENT_TYPE: NotificationSettingEventType =
    NotificationSettingEventType.SEND_RUNNER_STATUS_CHANGED_OWNER_NOTIFICATION;

  // The push of one Runner: the newest replaces the one before it.
  public static getPushTag(runnerId: string): string {
    return `runner-status-changed-${runnerId}`;
  }

  // "runner-1 is offline", "runner-1 is back online": the title.
  public static getTitle(data: {
    change: RunnerConnectionChange;
    runnerName: string;
  }): string {
    return data.change === RunnerConnectionChange.WentOffline
      ? `${data.runnerName} is offline`
      : `${data.runnerName} is back online`;
  }

  // The subject, sent as it is (isSubjectLiteral): a Runner's name is never compiled.
  public static getEmailSubject(data: {
    change: RunnerConnectionChange;
    runnerName: string;
  }): string {
    return data.change === RunnerConnectionChange.WentOffline
      ? `[Runner Offline] ${data.runnerName}`
      : `[Runner Back Online] ${data.runnerName}`;
  }

  // The line every channel opens with.
  public static getSummary(data: {
    change: RunnerConnectionChange;
    runnerName: string;
  }): string {
    return data.change === RunnerConnectionChange.WentOffline
      ? `Runner ${data.runnerName} has not heartbeated for ${RUNNER_ALIVE_WINDOW_IN_MINUTES} minutes. Until it is back, the runbook steps and AI code fixes sent to it wait, and a runbook step fails if it is not back in time.`
      : `Runner ${data.runnerName} is heartbeating again, and runs the runbook steps and AI code fixes sent to it.`;
  }

  public static buildContent(
    data: RunnerConnectionNotificationInput,
  ): RunnerConnectionNotificationContent {
    const isOffline: boolean =
      data.change === RunnerConnectionChange.WentOffline;
    const title: string = RunnerConnectionNotification.getTitle(data);
    const summary: string = RunnerConnectionNotification.getSummary(data);

    /*
     * Plain values, escaped where the template shows them - but
     * lastHeartbeat, the date as OneUptimeDate writes it in HTML, in the
     * reader's time zones. The sentence that says what to check names the
     * product as the installation goes by, so the template writes it.
     */
    const vars: Dictionary<string> = {
      title: title,
      summary: summary,
      runnerName: data.runnerName,
      runnerDescription: data.runnerDescription || "",
      runnerStatus: isOffline ? "Offline" : "Online",
      lastHeartbeat: OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
        date: data.lastHeartbeat,
        timezones: data.timezones,
        use12HourFormat: data.use12HourFormat,
      }),
      projectName: data.projectName,
      viewRunnerLink: data.viewRunnerLink,
    };

    if (isOffline) {
      vars["isOffline"] = "true";
    }

    if (data.isOwner) {
      vars["isOwner"] = "true";
    }

    const emailEnvelope: EmailEnvelope = {
      templateType: EmailTemplateType.RunnerConnectionStatusChange,
      vars: vars,
      subject: RunnerConnectionNotification.getEmailSubject(data),
      isSubjectLiteral: true,
    };

    const smsMessage: SMSMessage = {
      message: buildNotificationSms(summary),
    };

    const callRequestMessage: CallRequestMessage = {
      data: [
        {
          sayMessage: `This is a message from OneUptime. ${summary} To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye.`,
        },
      ],
    };

    const pushNotificationMessage: PushNotificationMessage =
      PushNotificationUtil.createGenericNotification({
        title: title,
        body: `${summary} Tap to see the Runner.`,
        clickAction: data.viewRunnerLink,
        tag: RunnerConnectionNotification.getPushTag(data.runnerId),
        requireInteraction: false,
      });

    return {
      emailEnvelope,
      smsMessage,
      callRequestMessage,
      pushNotificationMessage,
    };
  }
}
