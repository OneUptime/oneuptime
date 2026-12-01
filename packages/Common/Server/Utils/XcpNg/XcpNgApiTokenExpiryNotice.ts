import PushNotificationUtil from "../PushNotificationUtil";
import { CallRequestMessage } from "../../../Types/Call/CallRequest";
import OneUptimeDate from "../../../Types/Date";
import Dictionary from "../../../Types/Dictionary";
import { EmailEnvelope } from "../../../Types/Email/EmailMessage";
import EmailTemplateType from "../../../Types/Email/EmailTemplateType";
import { JSONObject } from "../../../Types/JSON";
import NotificationSettingEventType from "../../../Types/NotificationSetting/NotificationSettingEventType";
import PushNotificationMessage from "../../../Types/PushNotification/PushNotificationMessage";
import { SMSMessage } from "../../../Types/SMS/SMS";
import Timezone from "../../../Types/Timezone";
import { UserWithClock } from "../../../Types/UserClock";
import { buildNotificationSms } from "../../../Utils/Sms/NotificationSms";

/*
 * WHAT A CONNECTION'S PEOPLE ARE TOLD BEFORE ITS XEN ORCHESTRA API TOKEN
 * EXPIRES (#11316), on every channel their notification setting uses.
 *
 * Xen Orchestra forgets an API token the moment it expires: metrics keep
 * coming through the OpenMetrics plugin's secret, but alarms, backups,
 * missing patches and the token's own checks stop. The connection's page
 * and the feed of every pool it reads said so two weeks before - pages
 * nobody might look at. Now the owners of those pools are told too, two
 * weeks before it expires and again on its last day, each once:
 *
 *   - Email: the connection, when the token expires - written in the
 *     reader's own time zone and on their 12- or 24-hour clock - what stops
 *     without it, the pools it reads, how to make a new token, and Edit
 *     Connection as its button, which opens the dialog to enter it.
 *   - SMS, and the chat messages and webhooks made from the subject and
 *     the SMS: one line that stands alone, with the link.
 *   - Push: the line, a tap away from Edit Connection.
 *   - A call: the line, spoken, its time in the reader's zone and clock.
 *   - No WhatsApp: it delivers only templates Meta has approved, and none
 *     says this (Types/WhatsApp/WhatsAppEventTemplates). The Notification
 *     Settings page says WhatsApp is not available for it.
 *
 * In English, as every owner notification is: OneUptime writes a person's
 * notifications in English, whatever language their Dashboard reads in.
 *
 * Pure: the job reads the connection, its pools and their owners, and
 * sends.
 */

// The two steps a token is told of, each once.
export enum XcpNgApiTokenExpiryStep {
  // Two weeks before it expires (XCP_NG_API_TOKEN_WARNING_DAYS).
  TwoWeeks = 1,
  // Its last day: less than 24 hours to go.
  LastDay = 2,
}

export interface XcpNgApiTokenExpiryNoticeFacts {
  connectionName: string;
  projectName: string;
  expiresAt: Date;
  step: XcpNgApiTokenExpiryStep;
  now: Date;
  // The pools the connection reads, by name, in the order to list them.
  poolNames: Array<string>;
  // The connection's page in the Dashboard, opening Edit Connection.
  editConnectionLink: string;
}

// Whom one message is to: their zone and clock, and why they are told.
export interface XcpNgApiTokenExpiryNoticeRecipient extends UserWithClock {
  timezone?: Timezone | null | undefined;
  /*
   * An owner of one of the pools the connection reads; false for one of
   * the project's owners, told in their place when the pools have none.
   */
  isOwner: boolean;
}

export interface XcpNgApiTokenExpiryNoticeContent {
  emailEnvelope: EmailEnvelope;
  smsMessage: SMSMessage;
  callRequestMessage: CallRequestMessage;
  pushNotificationMessage: PushNotificationMessage;
}

const HOUR_IN_MS: number = 60 * 60 * 1000;
const DAY_IN_MS: number = 24 * HOUR_IN_MS;

// Each brace, so a connection's name never makes a Handlebars expression of a subject.
const ALL_BRACES: RegExp = /[{}]/g;

// The most pools the email lists by name; the rest are counted.
export const MOST_POOLS_NAMED: number = 10;

export default class XcpNgApiTokenExpiryNotice {
  public static readonly EVENT_TYPE: NotificationSettingEventType =
    NotificationSettingEventType.SEND_XCP_NG_API_TOKEN_EXPIRING_NOTIFICATION;

  // A connection's notices replace each other on a phone: the newest counts.
  public static readonly PUSH_TAG: string = "xcp-ng-api-token-expiring";

  /*
   * How far off it is, in words that do not change with the reader's zone:
   * "in 14 days", "in 1 day", or, on its last day, "within a day".
   */
  public static getWhenLabel(data: {
    expiresAt: Date;
    now: Date;
    step: XcpNgApiTokenExpiryStep;
  }): string {
    if (data.step === XcpNgApiTokenExpiryStep.LastDay) {
      return "within a day";
    }

    const days: number = Math.max(
      1,
      Math.ceil((data.expiresAt.getTime() - data.now.getTime()) / DAY_IN_MS),
    );

    return `in ${days} ${days === 1 ? "day" : "days"}`;
  }

  // "The Xen Orchestra API token of Paris XO expires in 14 days".
  public static getTitle(facts: XcpNgApiTokenExpiryNoticeFacts): string {
    return `The Xen Orchestra API token of ${facts.connectionName} expires ${XcpNgApiTokenExpiryNotice.getWhenLabel(
      facts,
    )}`;
  }

  public static getEmailSubject(facts: XcpNgApiTokenExpiryNoticeFacts): string {
    return `[XCP-ng] ${XcpNgApiTokenExpiryNotice.getTitle({
      ...facts,
      connectionName: facts.connectionName.replace(ALL_BRACES, ""),
    })}`;
  }

  /*
   * When it expires, as the reader reads a time: in their own time zone
   * (UTC when they set none) and on their own clock.
   */
  public static getExpiryTimeText(data: {
    expiresAt: Date;
    recipient: XcpNgApiTokenExpiryNoticeRecipient;
  }): string {
    const recipient: XcpNgApiTokenExpiryNoticeRecipient = data.recipient;

    return OneUptimeDate.getDateAsFormattedStringInMultipleTimezones({
      date: data.expiresAt,
      timezones: [recipient.timezone || Timezone.UTC],
      use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor(recipient),
    });
  }

  /*
   * The same, for the email's HTML - in the zones every owner email shows a
   * reader who set none (UTC, London, New York and the rest), one a line.
   */
  public static getExpiryTimeHtml(data: {
    expiresAt: Date;
    recipient: XcpNgApiTokenExpiryNoticeRecipient;
  }): string {
    const recipient: XcpNgApiTokenExpiryNoticeRecipient = data.recipient;

    return OneUptimeDate.getDateAsFormattedHTMLInMultipleTimezones({
      date: data.expiresAt,
      timezones: recipient.timezone ? [recipient.timezone] : [],
      use12HourFormat: OneUptimeDate.getPrefers12HourFormatFor(recipient),
    });
  }

  /*
   * "XCP-ng connection Paris XO: its Xen Orchestra API token expires in 14
   * days, on Dec 12, 2026, 9:00 AM CET." - the line every short channel
   * opens with.
   */
  public static getExpirySentence(data: {
    facts: XcpNgApiTokenExpiryNoticeFacts;
    recipient: XcpNgApiTokenExpiryNoticeRecipient;
  }): string {
    return `XCP-ng connection ${data.facts.connectionName}: its Xen Orchestra API token expires ${XcpNgApiTokenExpiryNotice.getWhenLabel(
      data.facts,
    )}, on ${XcpNgApiTokenExpiryNotice.getExpiryTimeText({
      expiresAt: data.facts.expiresAt,
      recipient: data.recipient,
    })}.`;
  }

  // What stops without it, and what does not.
  public static getWhatStopsSentence(): string {
    return "Metrics keep coming without it; alarms, backups and missing patches stop.";
  }

  // "Production, Lab and 3 more": the pools it reads, for the short lines.
  public static getPoolsPhrase(poolNames: Array<string>): string {
    if (poolNames.length === 0) {
      return "";
    }

    const named: Array<string> = poolNames.slice(0, 3);
    const more: number = poolNames.length - named.length;

    if (more > 0) {
      return `${named.join(", ")} and ${more} more`;
    }

    return named.length === 1
      ? named[0]!
      : `${named.slice(0, -1).join(", ")} and ${named[named.length - 1]}`;
  }

  public static buildContent(data: {
    facts: XcpNgApiTokenExpiryNoticeFacts;
    recipient: XcpNgApiTokenExpiryNoticeRecipient;
  }): XcpNgApiTokenExpiryNoticeContent {
    const facts: XcpNgApiTokenExpiryNoticeFacts = data.facts;
    const title: string = XcpNgApiTokenExpiryNotice.getTitle(facts);
    const expirySentence: string =
      XcpNgApiTokenExpiryNotice.getExpirySentence(data);
    const whatStops: string = XcpNgApiTokenExpiryNotice.getWhatStopsSentence();
    const listed: Array<string> = facts.poolNames.slice(0, MOST_POOLS_NAMED);
    const notListed: number = facts.poolNames.length - listed.length;

    const vars: Dictionary<string | JSONObject> = {
      connectionName: facts.connectionName,
      projectName: facts.projectName,
      whenLabel: XcpNgApiTokenExpiryNotice.getWhenLabel(facts),
      expiresAt: XcpNgApiTokenExpiryNotice.getExpiryTimeHtml({
        expiresAt: facts.expiresAt,
        recipient: data.recipient,
      }),
      poolNames: listed as unknown as JSONObject,
      hasPools: listed.length > 0 ? "true" : "",
      morePoolsLabel:
        notListed > 0
          ? `and ${notListed} more ${notListed === 1 ? "pool" : "pools"}`
          : "",
      editConnectionLink: facts.editConnectionLink,
    };

    if (facts.step === XcpNgApiTokenExpiryStep.LastDay) {
      vars["isLastDay"] = "true";
    }

    if (data.recipient.isOwner) {
      vars["isOwner"] = "true";
    }

    const emailEnvelope: EmailEnvelope = {
      templateType: EmailTemplateType.XcpNgApiTokenExpiring,
      vars,
      subject: XcpNgApiTokenExpiryNotice.getEmailSubject(facts),
      isSubjectLiteral: true,
    };

    const smsMessage: SMSMessage = {
      message: buildNotificationSms(
        `${expirySentence} ${whatStops} Enter a new token with Edit Connection: ${facts.editConnectionLink}`,
      ),
    };

    const callRequestMessage: CallRequestMessage = {
      data: [
        {
          sayMessage: `This is a message from OneUptime. ${expirySentence} ${whatStops} Create a new read-only token in Xen Orchestra, and enter it with Edit Connection on the connection's page in the OneUptime Dashboard. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye.`,
        },
      ],
    };

    const pushNotificationMessage: PushNotificationMessage =
      PushNotificationUtil.createGenericNotification({
        title,
        body: `${expirySentence} Tap to enter a new token.`,
        clickAction: facts.editConnectionLink,
        tag: XcpNgApiTokenExpiryNotice.PUSH_TAG,
        requireInteraction: facts.step === XcpNgApiTokenExpiryStep.LastDay,
      });

    return {
      emailEnvelope,
      smsMessage,
      callRequestMessage,
      pushNotificationMessage,
    };
  }
}
