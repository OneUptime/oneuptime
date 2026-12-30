import TwilioSendFailure from "../CallAndSMS/TwilioSendFailure";
import { getTwilioErrorCodeMeaning } from "../CallAndSMS/TwilioErrorCode";
import {
  getEmailBounceAddressCode,
  getEmailBounceAddressCodeMeaning,
} from "../Email/EmailBounceCode";
import MailStatus from "../Mail/MailStatus";
import { ServerDeliveryFailureKind } from "../ServerSending/ServerDeliveryHealth";
import UserNotificationStatus from "../UserNotification/UserNotificationStatus";
import WhatsAppSendFailure, {
  readWhatsAppCode,
} from "../WhatsApp/WhatsAppSendFailure";
import { ReadinessMethodType } from "./OnCallReadiness";
import { readProviderDeliveryStatusMessage } from "./OnCallSentLine";
import { isOnCallNotificationNotDelivered } from "./OnCallUndeliveredLevel";

/*
 * WHETHER A PERSON'S NOTIFICATION METHOD STILL GETS THEIR PAGES (#12946).
 *
 * On-call readiness says whether each responder can be paged, from their
 * rules and their verified methods (OnCallReadinessService). It never
 * looked at what became of the pages sent to those methods: somebody whose
 * verified number was ported to a new owner, whose carrier blocks the
 * sending number, or who replied STOP read Ready while every SMS to them
 * ended undelivered, and nobody heard of it until the next incident.
 *
 * A method no longer gets their pages when the last 3 pages sent to it -
 * on-call pages and test pages alike, each a notification of a person's
 * page (UserOnCallLogTimeline) - all ended undelivered for a reason that
 * is the recipient's, by the provider's code (#12941):
 *
 *   - an SMS: a Twilio code of the number - the phone off or out of reach
 *     (30003), the SMS blocked (30004), the number unknown (30005) or
 *     unable to take SMS (30006), a number that is not valid or not a
 *     mobile, a country the account may not send to, a recipient who
 *     replied STOP (TwilioSendFailure.getDeliveryKind). The carrier's
 *     report on the notification names it; a send Twilio refused keeps it
 *     on the SMS's log (SmsLog.errorCode), which is read for it;
 *   - a WhatsApp message: a Meta code of the number - not on WhatsApp
 *     (131026), or somebody who has not written in 24 hours (131047)
 *     (WhatsAppSendFailure.getDeliveryKind), from Meta's report;
 *   - an email: a bounce the server's own mail service reported (#13086),
 *     whose SMTP code is the address's - the mailbox does not exist
 *     (5.1.1), is disabled (5.2.1) or full (5.2.2), its domain takes no
 *     email (5.1.2, 5.1.10), or, with no enhanced code, 550, 551 or 553
 *     (EmailBounceCode). The bounce written onto the notification names it
 *     (EmailEventRecorder).
 *
 * Only on what is certain: readiness is what an admin trusts when deciding
 * who is on call, and a false alarm teaches them to stop reading it. Any
 * one of the last 3 that is anything else keeps the method usable, as it
 * always was:
 *
 *   - a page sent and not reported otherwise, delivered, acknowledged or
 *     escalated from;
 *   - a failure that is not the number's or the address's: the account's
 *     or the sending number's (30034, 131031), one the carrier did not
 *     explain (30007, 30008), an email refused as spam or for its sender
 *     (5.7.1), no code at all, a channel switched off, a balance run out,
 *     the stuck check's verdict.
 *
 * An email is sent until a bounce is written on it, and only the server's
 * own mail service, once its events are read, reports one: an email sent
 * through a project's own mail server, or by a mail service whose events
 * are not read, stays sent, and its address is never judged not to get its
 * pages. Nor is one an email refused as it was sent: the mail service's
 * words are kept, not a code that says whose the refusal is.
 *
 * The other channels are not judged here. How a call failed keeps no code
 * (CallOutcome), and one that rang out reached the phone. A push device
 * Expo says is gone is marked not receiving already (UserPushService), and
 * readiness says so on its own.
 *
 * A page still being sent, or one that never went out (Skipped), is not
 * one of the last 3. Nor is one that was held in an alert storm
 * (OnCallHeldLine): one message told of all of those. A method with fewer
 * than 3 pages in the last 30 days, or whose last 3 could not all be read,
 * is not judged. The next page delivered to it makes it usable again.
 *
 * React-free and server-safe.
 */

// How many pages in a row must have failed.
export const ON_CALL_METHOD_FAILED_PAGE_COUNT: number = 3;

// How far back the pages are read.
export const ON_CALL_METHOD_DELIVERY_LOOKBACK_IN_DAYS: number = 30;

// The channels whose failures say whose they are, by the provider's code.
export const ON_CALL_METHOD_DELIVERY_CHANNELS: ReadonlyArray<ReadinessMethodType> =
  [
    ReadinessMethodType.SMS,
    ReadinessMethodType.WhatsApp,
    ReadinessMethodType.Email,
  ];

/*
 * The statuses of a page sent to a method: it went out, whatever became of
 * it. Not one still being sent, nor one that never went out or was held.
 */
export const ON_CALL_METHOD_PAGE_SENT_STATUSES: ReadonlyArray<UserNotificationStatus> =
  [
    UserNotificationStatus.Sent,
    UserNotificationStatus.Error,
    UserNotificationStatus.NotAnswered,
    UserNotificationStatus.Acknowledged,
    UserNotificationStatus.PassedOn,
  ];

// One page sent to a method: a notification of a person's page, as it stands.
export interface OnCallMethodPage {
  status?: UserNotificationStatus | string | null | undefined;
  statusMessage?: string | null | undefined;
  /*
   * The provider's code the channel's own log kept for a send it refused
   * (SmsLog.errorCode): the notification keeps only the provider's words.
   */
  sendErrorCode?: string | null | undefined;
}

// A method whose last pages were all not delivered, and why.
export interface OnCallMethodUndelivered {
  // How many pages in a row (ON_CALL_METHOD_FAILED_PAGE_COUNT).
  pageCount: number;
  // The provider's codes they failed with, each once, the latest first.
  codes: Array<string>;
}

export function isOnCallMethodDeliveryJudged(methodType: string): boolean {
  return ON_CALL_METHOD_DELIVERY_CHANNELS.includes(
    methodType as ReadinessMethodType,
  );
}

// Meta's code in its report's words: "Message undeliverable (code 131026)".
const WHATSAPP_CODE_IN_WORDS: RegExp = /(?:^|\()code (\d{1,7})(?:\)|:|$)/;

/*
 * The provider's code of a page that ended undelivered for a reason that
 * is the recipient's, or null for any other page.
 */
export function getOnCallMethodPageRecipientCode(data: {
  methodType: string;
  page: OnCallMethodPage;
}): string | null {
  if (
    !isOnCallNotificationNotDelivered({
      status: data.page.status,
      statusMessage: data.page.statusMessage,
    })
  ) {
    return null;
  }

  const report: ReturnType<typeof readProviderDeliveryStatusMessage> =
    readProviderDeliveryStatusMessage(data.page.statusMessage);

  if (data.methodType === ReadinessMethodType.SMS) {
    // The carrier's report says it; else the send Twilio refused does.
    const code: unknown = report ? report.errorCode : data.page.sendErrorCode;

    return TwilioSendFailure.getDeliveryKind(code) ===
      ServerDeliveryFailureKind.Recipient
      ? String(code).trim().replace(/^0+/, "")
      : null;
  }

  if (data.methodType === ReadinessMethodType.WhatsApp) {
    const code: string | null = report
      ? readWhatsAppCode(report.errorCode) ||
        readWhatsAppCode(
          (report.providerError || "").match(WHATSAPP_CODE_IN_WORDS)?.[1],
        )
      : null;

    return WhatsAppSendFailure.getDeliveryKind(code) ===
      ServerDeliveryFailureKind.Recipient
      ? code
      : null;
  }

  // A bounce the mail service reported, by what the recipient's mail server answered.
  if (data.methodType === ReadinessMethodType.Email) {
    return report && report.status === MailStatus.Bounced
      ? getEmailBounceAddressCode({
          code: report.errorCode,
          answer: report.providerError,
        })
      : null;
  }

  return null;
}

/*
 * Whether a method no longer gets its person's pages: its last 3 pages,
 * the latest first, all ended undelivered with the recipient's code. Null
 * when they did not - or there are fewer than 3 to say.
 */
export function getOnCallMethodUndelivered(data: {
  methodType: string;
  pages: Array<OnCallMethodPage>;
}): OnCallMethodUndelivered | null {
  if (!isOnCallMethodDeliveryJudged(data.methodType)) {
    return null;
  }

  const lastPages: Array<OnCallMethodPage> = data.pages
    .filter((page: OnCallMethodPage): boolean => {
      return ON_CALL_METHOD_PAGE_SENT_STATUSES.includes(
        page.status as UserNotificationStatus,
      );
    })
    .slice(0, ON_CALL_METHOD_FAILED_PAGE_COUNT);

  if (lastPages.length < ON_CALL_METHOD_FAILED_PAGE_COUNT) {
    return null;
  }

  const codes: Array<string> = [];

  for (const page of lastPages) {
    const code: string | null = getOnCallMethodPageRecipientCode({
      methodType: data.methodType,
      page: page,
    });

    if (!code) {
      return null;
    }

    if (!codes.includes(code)) {
      codes.push(code);
    }
  }

  return { pageCount: lastPages.length, codes: codes };
}

/*
 * READINESS'S WORDS FOR IT (OnCallReadinessService's reasons, in English
 * as every reason is): what reads first for a responder no page reaches
 * because every method of theirs a page would use no longer gets them -
 * Setup health tells them apart by it (toResponderFact) - and a sentence
 * for each such method, with its mask and the provider's code.
 */
export const ON_CALL_METHODS_UNDELIVERED_READINESS_REASON: string =
  "Their recent pages were not delivered - cannot be reached";

// What a channel's pages are called in a sentence: "the last 3 SMS".
const PAGES_OF_CHANNEL: Readonly<Record<string, string>> = {
  [ReadinessMethodType.SMS]: "SMS",
  [ReadinessMethodType.WhatsApp]: "WhatsApp messages",
  [ReadinessMethodType.Email]: "emails",
};

/*
 * Whose codes a channel's are, as the server's other words name them: an
 * email's are the recipient's mail server's answer, in SMTP's codes.
 */
const PROVIDER_OF_CHANNEL: Readonly<Record<string, string>> = {
  [ReadinessMethodType.SMS]: "Twilio",
  [ReadinessMethodType.WhatsApp]: "Meta",
  [ReadinessMethodType.Email]: "SMTP",
};

// What a channel's code means, where OneUptime has words for it.
function getCodeMeaning(methodType: string, code: string): string | null {
  switch (methodType) {
    case ReadinessMethodType.WhatsApp:
      return WhatsAppSendFailure.getMeaning(code);
    case ReadinessMethodType.Email:
      return getEmailBounceAddressCodeMeaning(code);
    default:
      return getTwilioErrorCodeMeaning(code);
  }
}

/*
 * The codes, and what the one code means where OneUptime has words for it:
 * "Twilio error 30003: The phone is off or out of reach", "SMTP error 550
 * 5.1.1: The mailbox does not exist".
 */
function describeCodes(methodType: string, codes: Array<string>): string {
  const provider: string = PROVIDER_OF_CHANNEL[methodType] || "Provider";

  if (codes.length !== 1) {
    return `${provider} errors ${codes.join(", ")}`;
  }

  const code: string = codes[0]!;
  const meaning: string | null = getCodeMeaning(methodType, code);

  return meaning
    ? `${provider} error ${code}: ${meaning.trim().replace(/\.+$/, "")}`
    : `${provider} error ${code}`;
}

/*
 * "The last 3 SMS to +1 •••• 4821 were not delivered (Twilio error 30003:
 * The phone is off or out of reach)", "The last 3 emails to a•••@acme.test
 * were not delivered (SMTP error 550 5.1.1: The mailbox does not exist)".
 * The method is named by its mask, as every reason names it: never its
 * number or its address.
 */
export function getOnCallMethodUndeliveredReason(data: {
  methodType: string;
  maskedIdentifier: string;
  undelivered: OnCallMethodUndelivered;
}): string {
  const pages: string = PAGES_OF_CHANNEL[data.methodType] || "pages";

  return `The last ${data.undelivered.pageCount} ${pages} to ${data.maskedIdentifier} were not delivered (${describeCodes(data.methodType, data.undelivered.codes)})`;
}

// A method as readiness reads it: its row's id, its channel and its mask.
export interface OnCallReadinessMethodRef {
  methodId: { toString: () => string };
  methodType: string;
  maskedIdentifier: string;
}

/*
 * A responder's usable methods, as delivery leaves them (#12946): those
 * still getting their pages, and a sentence for each whose last pages were
 * not delivered. Readiness reads the first for whether anything reaches
 * them, and says the second.
 */
export function getOnCallMethodsByDelivery<
  T extends OnCallReadinessMethodRef,
>(data: {
  usableMethods: Array<T>;
  undeliveredByMethodId?:
    | ReadonlyMap<string, OnCallMethodUndelivered>
    | undefined;
}): {
  reachingMethods: Array<T>;
  undeliveredMethods: Array<T>;
  undeliveredReasons: Array<string>;
} {
  const reachingMethods: Array<T> = [];
  const undeliveredMethods: Array<T> = [];
  const undeliveredReasons: Array<string> = [];

  for (const method of data.usableMethods) {
    const undelivered: OnCallMethodUndelivered | undefined =
      data.undeliveredByMethodId?.get(method.methodId.toString().toLowerCase());

    if (!undelivered) {
      reachingMethods.push(method);
      continue;
    }

    undeliveredMethods.push(method);
    undeliveredReasons.push(
      getOnCallMethodUndeliveredReason({
        methodType: method.methodType,
        maskedIdentifier: method.maskedIdentifier,
        undelivered: undelivered,
      }),
    );
  }

  return {
    reachingMethods: reachingMethods,
    undeliveredMethods: undeliveredMethods,
    undeliveredReasons: undeliveredReasons,
  };
}
