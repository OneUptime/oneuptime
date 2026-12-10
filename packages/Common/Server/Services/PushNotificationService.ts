import { PUSH_NOTIFICATION_SENT_MESSAGE } from "../../Types/OnCallDutyPolicy/OnCallSentLine";
import PushNotificationRequest from "../../Types/PushNotification/PushNotificationRequest";
import PushNotificationMessage from "../../Types/PushNotification/PushNotificationMessage";
import PushDeviceType from "../../Types/PushNotification/PushDeviceType";
import {
  isExpoPushDeviceType,
  isMobilePushDeviceType,
} from "../../Types/PushNotification/ExpoPushDeviceType";
import UnifiedPushCrypto, {
  UnifiedPushSubscription,
} from "../Utils/PushNotification/UnifiedPushCrypto";
import UnifiedPushSender, {
  UnifiedPushHttpError,
} from "../Utils/PushNotification/UnifiedPushSender";
import {
  PUSH_NOT_SENT_TO_APP_THAT_NO_LONGER_RECEIVES_MESSAGE,
  PUSH_NOT_SENT_TO_BROWSER_THAT_NO_LONGER_RECEIVES_MESSAGE,
} from "../../Types/OnCallDutyPolicy/OnCallPageLine";
import ObjectID from "../../Types/ObjectID";
import logger from "../Utils/Logger";
import UserPushService from "./UserPushService";
import UserOnCallLogTimelineService from "./UserOnCallLogTimelineService";
import { recordSendResult } from "../Utils/OnCall/OnCallNotificationStatus";
import {
  VapidSubject,
  ExpoAccessToken,
  PushNotificationRelayUrl,
  PushNotificationRelayServerEnabled,
} from "../EnvironmentConfig";
import VapidKeys, { VapidKeyPair } from "../Utils/VapidKeys";
import webpush from "web-push";
import http from "http";
import https from "https";
import OutboundProxyAgents from "../Utils/OutboundProxyAgents";
import ProxyTunnelRefusal from "../../Utils/ProxyTunnelRefusal";
import {
  Expo,
  ExpoPushErrorTicket,
  ExpoPushMessage,
  ExpoPushReceipt,
  ExpoPushTicket,
} from "expo-server-sdk";
import ExpoPushReceiptQueue, {
  ExpoPushDeliveryPath,
  PendingExpoPushReceipt,
} from "../Infrastructure/ExpoPushReceiptQueue";
import API from "../../Utils/API";
import URL from "../../Types/API/URL";
import HTTPErrorResponse from "../../Types/API/HTTPErrorResponse";
import HTTPResponse from "../../Types/API/HTTPResponse";
import { JSONObject } from "../../Types/JSON";
import PushNotificationUtil from "../Utils/PushNotificationUtil";
import ProductBrandingText from "../Utils/ProductBrandingText";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import UserPush from "../../Models/DatabaseModels/UserPush";
import PushNotificationLog from "../../Models/DatabaseModels/PushNotificationLog";
import PushNotificationLogService from "./PushNotificationLogService";
import PushStatus from "../../Types/PushNotification/PushStatus";
import AndroidNotificationChannel from "../../Types/PushNotification/AndroidNotificationChannel";
import { isPushNotificationCategory } from "../../Types/PushNotification/PushNotificationCategory";
import {
  CriticalAlertSoundDefinition,
  getCriticalAlertSoundDefinition,
} from "../../Types/PushNotification/CriticalAlertSound";
import {
  DEFAULT_CRITICAL_ALERT_VOLUME_PERCENT,
  toCriticalAlertSoundVolume,
} from "../../Types/PushNotification/CriticalAlertVolume";
import BadDataException from "../../Types/Exception/BadDataException";
import ServerSendingOutcomes from "../Utils/ServerSending/ServerSendingOutcomes";
import {
  ServerSendingChannel,
  ServerSendingFailureScope,
} from "../../Types/ServerSending/ServerSendingStatus";
import {
  fitTextsToBudget,
  MAX_PUSH_TEXT_BYTES,
  TextSizeFunction,
  TRUNCATED_NAME_NOTE,
  TRUNCATED_TEXT_NOTE,
} from "../../Utils/MessageFit";
import BlockedProjectNotifications from "../Utils/Notification/BlockedProjectNotifications";
import SharedReads from "../Utils/SharedReads";
import QueryHelper from "../Types/Database/QueryHelper";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
} from "../Utils/Telemetry/NotificationDeliveryMetrics";
import GlobalConfigService from "./GlobalConfigService";
import { PUSH_NOTIFICATION_NOT_SENT_TURNED_OFF_REASON } from "../../Types/PushNotification/PushNotificationsTurnedOff";

// A text's size in a push notification: as JSON writes it, in UTF-8.
const getPushTextSize: TextSizeFunction = (text: string): number => {
  return Buffer.byteLength(JSON.stringify(text), "utf8");
};

// A web address, with or without its scheme ("https://", "//").
const WEB_ADDRESS_PATTERN: RegExp = /^(?:https?:)?\/\//i;

// An address a notification opens: never cut.
const isAddress: (value: string) => boolean = (value: string): boolean => {
  return WEB_ADDRESS_PATTERN.test(value) || value.startsWith("/");
};

/*
 * The push services the browsers actually use. A Web Push subscription is a
 * JSON blob supplied by the client and stored verbatim in UserPush.deviceToken;
 * web-push then dials whatever host:port its "endpoint" names. Nothing else is
 * a legitimate destination, so this is an allowlist rather than a blocklist —
 * there is no self-hosted deployment of a browser push service to accommodate.
 *
 * Matching is on the registrable host (exact, or a subdomain) and https only,
 * which covers the real endpoints: updates.push.services.mozilla.com,
 * web.push.apple.com, and the regional *.notify.windows.com hosts.
 */
const ALLOWED_WEB_PUSH_HOSTS: Array<string> = [
  "push.services.mozilla.com",
  "fcm.googleapis.com",
  "android.googleapis.com",
  "notify.windows.com",
  "push.apple.com",
];

export interface PushNotificationOptions {
  projectId?: ObjectID | undefined;
  isSensitive?: boolean;
  userOnCallLogTimelineId?: ObjectID | undefined;
  // Optional relations for richer logging
  incidentId?: ObjectID | undefined;
  alertId?: ObjectID | undefined;
  alertEpisodeId?: ObjectID | undefined;
  monitorId?: ObjectID | undefined;
  scheduledMaintenanceId?: ObjectID | undefined;
  statusPageId?: ObjectID | undefined;
  statusPageAnnouncementId?: ObjectID | undefined;
  userId?: ObjectID | undefined;
  // On-call policy related fields
  onCallPolicyId?: ObjectID | undefined;
  onCallPolicyEscalationRuleId?: ObjectID | undefined;
  onCallDutyPolicyExecutionLogTimelineId?: ObjectID | undefined;
  onCallScheduleId?: ObjectID | undefined;
  teamId?: ObjectID | undefined;
}

/*
 * What Expo needs to be told for a notification to ring through a silenced
 * handset. The two platforms disagree about where the answer lives, so this is
 * computed once and reused by both the direct-SDK and relay send paths.
 *
 * iOS reads the payload: a `sound` object with `critical: true` plus
 * `interruptionLevel: "critical"` is what makes APNs ignore the ringer switch
 * and Focus, and it is refused unless the app carries Apple's critical-alert
 * entitlement.
 *
 * Android ignores all of that and reads the CHANNEL. Sound, importance and Do
 * Not Disturb bypass are baked into the channel when the app creates it and
 * cannot be raised by a payload, so the only lever the server has is which
 * channel id it names.
 */
export type ExpoPushSound =
  | string
  | null
  | {
      critical?: boolean;
      name?: string | null;
      volume?: number;
    };

export type ExpoInterruptionLevel =
  | "active"
  | "critical"
  | "passive"
  | "time-sensitive";

export interface ExpoDeliveryOptions {
  channelId: string;
  sound: ExpoPushSound;
  priority: "high";
  interruptionLevel?: ExpoInterruptionLevel;
  /*
   * The actions the On-Call app draws under the push: an on-call page's
   * Acknowledge and Escalate (PushNotificationCategory). Only a category the
   * server knows; absent, the push has no actions.
   */
  categoryId?: string;
}

/*
 * Expo's error code for a push token it can no longer deliver to: the app
 * was removed from the device, or the device's push token is no longer
 * valid. Expo's own advice is to stop sending to it
 * (https://docs.expo.dev/push-notifications/sending-notifications/#individual-errors).
 */
export const EXPO_DEVICE_NOT_REGISTERED: string = "DeviceNotRegistered";

/*
 * What Expo said, and nothing about what the sender did with it: the push
 * relay answers with this (see getRelayDeviceNotRegisteredAnswer), and the
 * server it answers may be older than the relay and mark nothing.
 */
const EXPO_DEVICE_NOT_REGISTERED_EXPLANATION: string =
  "Expo says this device is no longer registered for push notifications (DeviceNotRegistered): the mobile app was removed from it, or its push token is no longer valid.";

/*
 * Thrown by sendRelayPushNotification when Expo says the token it was asked
 * to send to is gone, so the relay route can answer that distinctly
 * (RELAY_DEVICE_NOT_REGISTERED_STATUS_CODE) instead of as a server error.
 */
export class ExpoDeviceNotRegisteredError extends Error {
  public constructor() {
    super(EXPO_DEVICE_NOT_REGISTERED_EXPLANATION);
    this.name = "ExpoDeviceNotRegisteredError";
  }
}

/*
 * Thrown by sendRelayPushNotification for every other refusal Expo answers
 * a push with - MessageTooBig, MessageRateExceeded, InvalidCredentials and
 * the rest - so the relay route can answer it with Expo's own code and words
 * (getRelayExpoRefusalAnswer). It used to reach the error handler and come
 * back as 500 "Server Error", and the server that relayed the page could
 * only log that.
 */
export class ExpoPushRefusedError extends Error {
  // Expo's error code (details.error), when its ticket names one.
  public readonly code: string | undefined;

  // Expo's own message, the push token taken out.
  public readonly expoMessage: string;

  public constructor(data: { code?: string | undefined; expoMessage: string }) {
    super(`Failed to send push notification: ${data.expoMessage}`);
    this.name = "ExpoPushRefusedError";
    this.code = data.code;
    this.expoMessage = data.expoMessage;
  }
}

/*
 * WHOSE A FAILED PUSH IS (#6881).
 *
 * The server says whether its own pushes go out (ServerSendingStatus), as
 * it says it of its email, SMS and calls: each push it sends reports how it
 * went (recordServerOutcome). Only a failure of the server's own way to the
 * push services says its pushes fail:
 *
 *   - Server     the push relay it sends through cannot be reached or
 *                refuses it, Expo refuses this server's access token or the
 *                app's credentials, a browser's push service refuses this
 *                server's VAPID keys or cannot be reached;
 *   - Throttled  a push service asking the server to slow down;
 *   - Device     one device's: gone (DeviceNotRegistered, a 404 or 410 from
 *                a browser's push service), a token or subscription that is
 *                not one, a subscription made with other VAPID keys, or a
 *                device sent to too often - never the server's failure;
 *   - Message    one message too big for the push service;
 *   - NotSetUp   nothing to send it with: a browser, on a server with no
 *                VAPID keys, which Server Setup already says.
 */
export enum PushFailureOwner {
  Server = "server",
  Throttled = "throttled",
  Device = "device",
  Message = "message",
  NotSetUp = "not-set-up",
}

// A device's push that failed, and whose failure it is: thrown with the words it always had.
export class PushSendFailure extends Error {
  public readonly owner: PushFailureOwner;
  /*
   * Expo's code for a ticket it refused ("DeviceNotRegistered"), when it
   * gave one: what OneUptime Health > Delivery counts the failure by
   * (NotificationDeliveryReason, #12948).
   */
  public readonly expoCode: string | undefined;

  public constructor(
    message: string,
    owner: PushFailureOwner,
    expoCode?: string | undefined,
  ) {
    super(message);
    this.owner = owner;
    this.expoCode = expoCode;
  }
}

/*
 * A push Expo accepted: what its ticket said, and how it was sent - with
 * this deployment's Expo access token, or through the push relay - which is
 * where its receipt is read later (ExpoPushReceiptService).
 */
export interface ExpoPushAccepted {
  receiptId: string;
  via: ExpoPushDeliveryPath;
  sentAt: number;
}

/*
 * A push's receipt, as Expo or the push relay gives it: Apple or Google
 * took the notification ("ok"), or it was not delivered, with Expo's code in
 * details.error and its message.
 */
export type ExpoPushReceiptResult =
  | { status: "ok" }
  | {
      status: "error";
      message: string;
      details?: { error?: string | undefined } | undefined;
    };

/*
 * What a relay that offers receipts answers (getExpoPushReceiptsThroughRelay):
 * the receipts it found - a receipt that is not ready yet is not among them,
 * as with Expo - or "unavailable" when there is no relay to ask, or it is
 * older than receipts and has no route for them.
 */
export type RelayPushReceiptsResult =
  | { kind: "receipts"; receipts: Map<string, ExpoPushReceiptResult> }
  | { kind: "unavailable" };

/*
 * A receipt id as Expo issues them (a UUID), held to letters, digits and
 * hyphens: the relay passes them on to Expo, and back as the keys of its
 * answer.
 */
const EXPO_PUSH_RECEIPT_ID_PATTERN: RegExp = /^[A-Za-z0-9-]{1,128}$/;

/*
 * An Expo push token, wherever one appears in a message: either bracketed
 * form, and the bare UUID form Expo.isExpoPushToken also accepts.
 *
 * It reads text from outside this server - Expo's messages, and what the
 * push relay answers - so it takes time in line with the text (issue
 * #7291): what is inside the brackets stops at the next opening bracket as
 * well as at the closing one. Were it to run on over an opening bracket, a
 * text of many "ExpoPushToken[" and no "]" would be read from each of them
 * to its end - 224,000 characters took six seconds. A token never holds a
 * bracket; an opening bracket left unclosed is no token, and stays as it
 * is, the token after it hidden on its own. The UUID form is bounded.
 */
const ANY_EXPO_PUSH_TOKEN_PATTERN: RegExp =
  /(?:ExponentPushToken|ExpoPushToken)\[[^[\]]*\]|\b[a-z\d]{8}-[a-z\d]{4}-[a-z\d]{4}-[a-z\d]{4}-[a-z\d]{12}\b/gi;

// The relay's send address ends in /send; its receipts are at /receipts.
const RELAY_SEND_PATH_PATTERN: RegExp = /\/send\/?$/;

// The most receipt ids one request asks for: Expo's own chunk size.
export const MAX_EXPO_PUSH_RECEIPT_IDS_PER_REQUEST: number =
  Expo.pushNotificationReceiptChunkSizeLimit;

/*
 * How long a request for receipts - to Expo, or to the push relay - may
 * take. One that has not answered by then fails, and its receipts are
 * looked for again later: a run of the receipt check never waits on a
 * request that hangs (its job's timeout would not stop it).
 */
export const EXPO_PUSH_RECEIPTS_REQUEST_TIMEOUT_MS: number = 30 * 1000;

/*
 * How long a push may take to be handed to Expo - by this server, or by the
 * push relay for another. Expo's client takes no timeout, so a request that
 * hangs is given up here, and the push fails as the server's, instead of a
 * page's notification staying Sending until the stuck check settles it.
 */
export const EXPO_PUSH_SEND_TIMEOUT_MS: number = 30 * 1000;

export const EXPO_PUSH_SEND_TIMEOUT_MESSAGE: string = `Expo did not answer the push within ${EXPO_PUSH_SEND_TIMEOUT_MS / 1000} seconds.`;

/*
 * How long a push may take to be handed to the push relay: a little longer
 * than the relay's own wait for Expo, so a relay that gave up on Expo is
 * heard saying so.
 */
export const PUSH_RELAY_SEND_TIMEOUT_MS: number =
  EXPO_PUSH_SEND_TIMEOUT_MS + 5 * 1000;

export default class PushNotificationService {
  public static isWebPushInitialized = false;
  /*
   * Expo sends with node-fetch, on the agent it is handed, and node-fetch
   * takes a function of the URL as one: each of Expo's requests goes out on
   * the route decided for its URL (expoAgentFor).
   */
  private static expoClient: Expo = new Expo({
    ...(ExpoAccessToken ? { accessToken: ExpoAccessToken } : {}),
    httpAgent: PushNotificationService.expoAgentFor as unknown as http.Agent,
  });

  /*
   * The agent a request to Expo goes out on: through the outbound proxy, or
   * directly, as every request of the server goes (OutboundProxyAgents,
   * #10720). Expo's client was handed none, so its node-fetch sent on Node's
   * global agent, which reads no HTTPS_PROXY: on a server that reaches the
   * internet only through a proxy, no push reached a phone. Decided for
   * each request, and each redirect, as node-fetch asks for each.
   */
  public static expoAgentFor(url: { href: string }): http.Agent {
    return OutboundProxyAgents.getSharedAgentFor(new globalThis.URL(url.href));
  }

  /*
   * The agent a web push goes out on, for the same reason: web-push sends on
   * the agent it is handed, and on Node's global one without. The endpoint
   * is an https address of a browser's push service
   * (assertWebPushEndpointIsAllowed).
   */
  public static getWebPushAgent(endpoint: string): https.Agent {
    return OutboundProxyAgents.getSharedAgentFor(
      new globalThis.URL(endpoint),
    ) as https.Agent;
  }

  /*
   * The send's own failure when Expo says the token is gone, directly or
   * through the relay: what happened, what was done about it, and what the
   * person does next. It reaches the push log, the on-call timeline and a
   * failed test notification. The mobile app registers its token again when
   * it is opened, and that brings the device back
   * (UserPushService.verifyExpoPushDeviceRegisteredAgain).
   */
  public static readonly EXPO_PUSH_TOKEN_GONE_MESSAGE: string = `${EXPO_DEVICE_NOT_REGISTERED_EXPLANATION} The device is marked as not receiving notifications; open the mobile app on it to register it again.`;

  // A phone or tablet marked so, when something is sent to it later.
  public static readonly EXPO_DEVICE_NOT_RECEIVING_MESSAGE: string =
    "This device no longer receives push notifications. Open the mobile app on it to register it again.";

  /*
   * The on-call timeline's row for a page that was not pushed to a device
   * because it is not verified: its push service, or Expo, said it is gone
   * (UserPushService.markWebPushSubscriptionAsGone, markExpoPushTokenAsGone).
   * It says how to bring the device back, on the device it is about.
   */
  public static getNotSentToUnverifiedDeviceMessage(
    deviceType: PushDeviceType | string | undefined,
  ): string {
    if (isMobilePushDeviceType(deviceType)) {
      return PUSH_NOT_SENT_TO_APP_THAT_NO_LONGER_RECEIVES_MESSAGE;
    }

    return PUSH_NOT_SENT_TO_BROWSER_THAT_NO_LONGER_RECEIVES_MESSAGE;
  }

  /*
   * How the push relay answers a send Expo refused because the token is
   * gone: 410 Gone, with Expo's error code in `details.error` - the shape
   * of Expo's own error ticket - and a sentence in `message`.
   *
   * Every server that relays through it, of any version, counts an answer
   * that is not a success as a failed send, and logs its body. So a server
   * older than this still fails the send, as it always did, and now logs
   * why; a server that knows this answer also stops sending to the token
   * (sendViaRelay). Before, the relay answered this like any other failure,
   * 500 "Server Error", and nobody could tell a gone token from an outage.
   */
  public static readonly RELAY_DEVICE_NOT_REGISTERED_STATUS_CODE: number = 410;

  public static getRelayDeviceNotRegisteredAnswer(): JSONObject {
    return {
      message: EXPO_DEVICE_NOT_REGISTERED_EXPLANATION,
      details: {
        error: EXPO_DEVICE_NOT_REGISTERED,
      },
    };
  }

  /*
   * Whether the relay answered that the token is gone. Both the status and
   * Expo's code: a 410 from anything else in the way - a proxy, a relay URL
   * pointed somewhere else - says nothing about the token, and neither does
   * the 500 an older relay answers a gone token with.
   */
  public static isRelayDeviceNotRegisteredAnswer(
    response: HTTPErrorResponse,
  ): boolean {
    if (
      response.statusCode !==
      PushNotificationService.RELAY_DEVICE_NOT_REGISTERED_STATUS_CODE
    ) {
      return false;
    }

    const body: unknown = response.jsonData;

    if (!body || typeof body !== "object" || Array.isArray(body)) {
      return false;
    }

    const details: unknown = (body as JSONObject)["details"];

    if (!details || typeof details !== "object" || Array.isArray(details)) {
      return false;
    }

    return (details as JSONObject)["error"] === EXPO_DEVICE_NOT_REGISTERED;
  }

  // An Expo push ticket saying the token is gone.
  public static isExpoDeviceNotRegisteredTicket(
    ticket: ExpoPushTicket | undefined,
  ): boolean {
    return (
      ticket?.status === "error" &&
      (ticket as ExpoPushErrorTicket).details?.error ===
        EXPO_DEVICE_NOT_REGISTERED
    );
  }

  /*
   * The push token taken out of a message about a send to it. Expo writes
   * the token into its error messages ('"ExponentPushToken[...]" is not a
   * registered push notification recipient'), and a send's failure is
   * stored where every member of the project reads it (the push log) and
   * shown on the on-call timeline. The token is the address that pushes to
   * the person's phone, and stays out of both.
   */
  public static withoutPushToken(message: string, pushToken: string): string {
    if (!pushToken) {
      return message;
    }

    return message.split(pushToken).join("[push token]");
  }

  /*
   * Every Expo push token taken out of a message, for where the token it
   * names is not known: the relay answering receipts it did not send.
   */
  public static withoutAnyPushToken(message: string): string {
    return message.replace(ANY_EXPO_PUSH_TOKEN_PATTERN, "[push token]");
  }

  /*
   * How the push relay answers a send Expo refused for any reason but a gone
   * token: 422, Expo's own message in `message` and its code, when its
   * ticket names one, in `details.error` - the shape of Expo's error
   * ticket. A server older than this counts it as a failed send, as it did
   * the 500 "Server Error" this used to be, and its log now says why; this
   * one says it in the words a direct send uses (sendViaRelay).
   *
   * 422, not a 5xx: the relay worked, Expo refused the message. Proxies and
   * CDNs in the way answer and rewrite 5xx of their own, and a client that
   * retries server errors would resend a page Expo refused.
   */
  public static readonly RELAY_EXPO_REFUSAL_STATUS_CODE: number = 422;

  public static getRelayExpoRefusalAnswer(
    error: ExpoPushRefusedError,
  ): JSONObject {
    return {
      message: error.expoMessage,
      details: error.code ? { error: error.code } : {},
    };
  }

  /*
   * Expo's refusal in a relay's answer: 422, Expo's message, and `details`
   * with Expo's code when there is one. The shape is needed as well as the
   * status: a 422 from anything else in the way says nothing about the push.
   */
  public static getRelayExpoRefusal(
    response: HTTPErrorResponse,
  ): { code: string | undefined; message: string } | null {
    if (
      response.statusCode !==
      PushNotificationService.RELAY_EXPO_REFUSAL_STATUS_CODE
    ) {
      return null;
    }

    const body: unknown = response.jsonData;

    if (!body || typeof body !== "object" || Array.isArray(body)) {
      return null;
    }

    const message: unknown = (body as JSONObject)["message"];
    const details: unknown = (body as JSONObject)["details"];

    if (
      typeof message !== "string" ||
      !details ||
      typeof details !== "object" ||
      Array.isArray(details)
    ) {
      return null;
    }

    const code: unknown = (details as JSONObject)["error"];

    if (code !== undefined && (typeof code !== "string" || !code)) {
      return null;
    }

    return { code: code as string | undefined, message: message };
  }

  // A field of a JSON object answer; nothing from a list or anything else.
  public static readAnswerField(
    response: HTTPResponse<JSONObject> | HTTPErrorResponse,
    field: string,
  ): unknown {
    const body: unknown = response.jsonData;

    if (!body || typeof body !== "object" || Array.isArray(body)) {
      return undefined;
    }

    return (body as JSONObject)[field];
  }

  // A receipt id this server sends on, or reads back.
  public static isExpoPushReceiptId(value: unknown): value is string {
    return (
      typeof value === "string" && EXPO_PUSH_RECEIPT_ID_PATTERN.test(value)
    );
  }

  /*
   * What the push log and the on-call timeline say about a push Expo
   * accepted when its receipt says it never reached the device. They said
   * it was sent; this says it was not, why, and - for a phone Expo says is
   * gone - what was done and what the person does next, in the words a
   * refused ticket uses (EXPO_PUSH_TOKEN_GONE_MESSAGE).
   */
  public static getUndeliveredExpoPushMessage(data: {
    code?: string | undefined;
    expoMessage?: string | undefined;
    // The app registered the token again after the push was sent.
    registeredAgainSince?: boolean | undefined;
  }): string {
    if (data.code === EXPO_DEVICE_NOT_REGISTERED) {
      if (data.registeredAgainSince) {
        return "Push notification not delivered. Expo said this device was not registered for push notifications when it was sent (DeviceNotRegistered). The mobile app has registered the device again since then, so it still receives notifications.";
      }

      return `Push notification not delivered. ${PushNotificationService.EXPO_PUSH_TOKEN_GONE_MESSAGE}`;
    }

    const code: string = data.code ? ` (${data.code})` : "";
    const said: string = data.expoMessage ? `: ${data.expoMessage}` : ".";

    return `Push notification not delivered. Expo could not deliver it to the device${code}${said}`;
  }

  /*
   * Where the push relay answers receipts: its send address
   * (PUSH_NOTIFICATION_RELAY_URL, ".../push-relay/send") with /receipts in
   * place of /send. Null when the address does not end in /send - a relay
   * of some other making - and so has no receipts this server can find.
   * Read each time, like the send address.
   */
  public static getRelayReceiptsUrl(): string | null {
    if (!PushNotificationRelayUrl) {
      return null;
    }

    let url: globalThis.URL;

    try {
      url = new globalThis.URL(PushNotificationRelayUrl);
    } catch {
      return null;
    }

    if (!RELAY_SEND_PATH_PATTERN.test(url.pathname)) {
      return null;
    }

    url.pathname = url.pathname.replace(RELAY_SEND_PATH_PATTERN, "/receipts");

    return url.toString();
  }

  /*
   * A receipt as Expo, or a relay, wrote it, read as one: "ok", or "error"
   * with a message and maybe Expo's code. Anything else is not a receipt.
   */
  public static readExpoPushReceipt(
    value: unknown,
  ): ExpoPushReceiptResult | null {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return null;
    }

    const receipt: JSONObject = value as JSONObject;

    if (receipt["status"] === "ok") {
      return { status: "ok" };
    }

    if (receipt["status"] !== "error") {
      return null;
    }

    const message: string =
      typeof receipt["message"] === "string" ? receipt["message"] : "";
    const details: unknown = receipt["details"];
    const code: unknown =
      details && typeof details === "object" && !Array.isArray(details)
        ? (details as JSONObject)["error"]
        : undefined;

    return {
      status: "error",
      message: message,
      ...(typeof code === "string" && code ? { details: { error: code } } : {}),
    };
  }

  public static initializeWebPush(): void {
    if (this.isWebPushInitialized) {
      return;
    }

    /*
     * VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY, or the installation's own pair
     * when neither is set (VapidKeys, #12843).
     */
    const keyPair: VapidKeyPair | null = VapidKeys.get();

    if (!keyPair) {
      logger.warn(
        "VAPID keys not configured. Web push notifications will not work.",
      );
      logger.warn(`VapidSubject: ${VapidSubject}`);
      return;
    }

    logger.info(`Initializing web push with VAPID subject: ${VapidSubject}`);
    webpush.setVapidDetails(
      VapidSubject,
      keyPair.publicKey,
      keyPair.privateKey,
    );
    this.isWebPushInitialized = true;
    logger.info("Web push notifications initialized successfully");
  }

  /*
   * A notification's text held to what every push service takes: Expo (and
   * APNs and FCM behind it) and web push refuse a notification of more than
   * 4,096 bytes, and it is lost. Its title, body and the texts of its data
   * are held to MAX_PUSH_TEXT_BYTES together, as JSON writes them in UTF-8:
   * the longest cut first, all to about the same size, the body ending with
   * a note that the rest is in OneUptime and a title or a name with "…".
   * An address in its data - where it opens - is never cut. A notification
   * that fits is sent as it always was.
   */
  public static fitMessage(
    message: PushNotificationMessage,
  ): PushNotificationMessage {
    const data: { [key: string]: any } = message.data || {};
    const textKeys: Array<string> = Object.keys(data).filter(
      (key: string): boolean => {
        return typeof data[key] === "string" && !isAddress(data[key]);
      },
    );
    const texts: Array<string> = [
      message.title || "",
      message.body || "",
      ...textKeys.map((key: string): string => {
        return data[key] as string;
      }),
    ];

    // The rest of the data, its texts left out, takes what it takes.
    const otherData: { [key: string]: any } = { ...data };

    for (const key of textKeys) {
      otherData[key] = "";
    }

    const budget: number =
      MAX_PUSH_TEXT_BYTES -
      Buffer.byteLength(JSON.stringify(otherData), "utf8");

    const totalSize: number = texts.reduce(
      (total: number, text: string): number => {
        return total + getPushTextSize(text);
      },
      0,
    );

    if (totalSize <= budget) {
      return message;
    }

    const fitted: Array<string> = fitTextsToBudget(texts, budget, {
      measure: getPushTextSize,
      getNote: (index: number): string => {
        return index === 1 ? TRUNCATED_TEXT_NOTE : TRUNCATED_NAME_NOTE;
      },
    });

    const fittedData: { [key: string]: any } = { ...data };

    textKeys.forEach((key: string, index: number): void => {
      fittedData[key] = fitted[index + 2];
    });

    return {
      ...message,
      title: fitted[0]!,
      body: fitted[1]!,
      ...(message.data ? { data: fittedData } : {}),
    };
  }

  public static async sendPushNotification(
    pushRequest: PushNotificationRequest,
    options: PushNotificationOptions = {},
  ): Promise<void> {
    // A project a master admin blocked sends nothing (BlockedProjectNotifications).
    if (
      await BlockedProjectNotifications.getRefusal({
        channel: "Push notification",
        deliveryChannel: NotificationDeliveryChannel.Push,
        projectId: options.projectId,
        userOnCallLogTimelineId: options.userOnCallLogTimelineId,
      })
    ) {
      return;
    }

    // Nothing is pushed while the server has push turned off.
    if (await this.isRefusedWhilePushIsTurnedOff(options)) {
      return;
    }

    // The installation's own name and icon, when it goes by one.
    const request: PushNotificationRequest = {
      ...pushRequest,
      message: ProductBrandingText.brandPushMessage(pushRequest.message, [
        PushNotificationUtil.DEFAULT_ICON,
      ]),
    };

    // Held to what the push services take (fitMessage), as branded, for every device.
    request.message = this.fitMessage(request.message);

    logger.info(
      `Sending push notification to ${request.devices?.length} devices`,
    );

    if (!request.devices || request.devices.length === 0) {
      logger.error("No devices provided for push notification");
      throw new Error("No devices provided");
    }

    logger.info(
      `Sending ${request.deviceType} push notifications to ${request.devices.length} devices`,
    );
    logger.info(`Notification message: ${JSON.stringify(request.message)}`);

    const deviceNames: (string | undefined)[] = request.devices
      .map((device: { token: string; name?: string }) => {
        return device.name;
      })
      .filter(Boolean);
    if (deviceNames.length > 0) {
      logger.info(`Device names: ${deviceNames.join(", ")}`);
    }

    /*
     * Each device's send. A push Expo accepted settles with its ticket's
     * receipt id, read later to learn whether it was delivered.
     */
    let results: Array<
      PromiseSettledResult<ExpoPushAccepted | undefined | void>
    >;

    if (
      isExpoPushDeviceType(request.deviceType) &&
      PushNotificationService.hasExpoAccessToken()
    ) {
      results = await this.sendExpoPushBatch(
        request.devices,
        request.message,
        request.deviceType,
        options,
      );
    } else {
      const promises: Promise<ExpoPushAccepted | undefined | void>[] = [];

      for (const device of request.devices) {
        if (request.deviceType === PushDeviceType.Web) {
          promises.push(
            this.measureDeviceSend(
              {
                provider: NotificationDeliveryProvider.WebPush,
                options: options,
              },
              (): Promise<void> => {
                return this.sendWebPushNotification(
                  device.token,
                  request.message,
                  options,
                );
              },
            ),
          );
        } else if (request.deviceType === PushDeviceType.UnifiedPush) {
          promises.push(
            this.measureDeviceSend(
              {
                provider: NotificationDeliveryProvider.UnifiedPush,
                options: options,
              },
              (): Promise<void> => {
                return this.sendUnifiedPushNotification(
                  device.token,
                  request.message,
                  options,
                );
              },
            ),
          );
        } else if (isExpoPushDeviceType(request.deviceType)) {
          const deviceType: PushDeviceType = request.deviceType;

          // The same devices UserPushService marks when Expo says a token is gone.
          promises.push(
            this.measureDeviceSend(
              {
                // Without an Expo access token, pushes go through the relay.
                provider: NotificationDeliveryProvider.PushRelay,
                options: options,
              },
              (): Promise<ExpoPushAccepted | undefined> => {
                return this.sendExpoPushNotification(
                  device.token,
                  request.message,
                  deviceType,
                  options,
                );
              },
            ),
          );
        } else {
          logger.error(`Unsupported device type: ${request.deviceType}`);
        }
      }

      results = await Promise.allSettled(promises);
    }

    let successCount: number = 0;
    let errorCount: number = 0;

    // Why the devices that failed did, each reason once, in device order.
    const failureReasons: Array<string> = [];

    results.forEach((result: any, index: number) => {
      const device:
        | {
            token: string;
            name?: string;
          }
        | undefined = request.devices[index];
      const deviceInfo: string = device?.name
        ? `device "${device.name}" (${index + 1})`
        : `device ${index + 1}`;

      if (result.status === "fulfilled") {
        successCount++;
        logger.info(`${deviceInfo}: Notification sent successfully`);
      } else {
        errorCount++;
        logger.error(
          `Failed to send notification to ${deviceInfo}: ${result.reason}`,
        );

        const reason: string = PushNotificationService.getFailureReason(
          result.reason,
        );

        if (!failureReasons.includes(reason)) {
          failureReasons.push(reason);
        }
      }
    });

    logger.info(
      `Push notification results: ${successCount} successful, ${errorCount} failed`,
    );

    // Whether the server's own pushes go out (#6881). Never throws.
    await PushNotificationService.recordServerOutcome(results);

    // Each device's push log, when one is written: its receipt may change it.
    const pushLogIds: Array<string | undefined> = [];

    // Create one push log per device if projectId provided
    if (options.projectId) {
      for (let i: number = 0; i < results.length; i++) {
        const result: any = results[i];
        const device:
          | {
              token: string;
              name?: string;
            }
          | undefined = request.devices[i];
        const log: PushNotificationLog = new PushNotificationLog();
        log.projectId = options.projectId;
        log.title = request.message.title || "";
        log.body = options.isSensitive
          ? "Sensitive message not logged"
          : request.message.body || "";
        log.deviceType = request.deviceType;

        // Set device name if available
        if (device?.name) {
          log.deviceName = device.name;
        }

        // relations if provided
        if (options.incidentId) {
          log.incidentId = options.incidentId;
        }
        if (options.alertId) {
          log.alertId = options.alertId;
        }
        if (options.monitorId) {
          log.monitorId = options.monitorId;
        }
        if (options.scheduledMaintenanceId) {
          log.scheduledMaintenanceId = options.scheduledMaintenanceId;
        }
        if (options.statusPageId) {
          log.statusPageId = options.statusPageId;
        }
        if (options.statusPageAnnouncementId) {
          log.statusPageAnnouncementId = options.statusPageAnnouncementId;
        }
        if (options.userId) {
          log.userId = options.userId;
        }
        if (options.teamId) {
          log.teamId = options.teamId;
        }

        // Set OnCall-related fields
        if (options.onCallPolicyId) {
          log.onCallDutyPolicyId = options.onCallPolicyId;
        }
        if (options.onCallPolicyEscalationRuleId) {
          log.onCallDutyPolicyEscalationRuleId =
            options.onCallPolicyEscalationRuleId;
        }
        if (options.onCallScheduleId) {
          log.onCallDutyPolicyScheduleId = options.onCallScheduleId;
        }

        if (result.status === "fulfilled") {
          log.status = PushStatus.Success;
          log.statusMessage = "Push notification sent";
        } else {
          log.status = PushStatus.Error;
          log.statusMessage = PushNotificationService.getFailureReason(
            result?.reason,
          );
        }

        const createdLog: PushNotificationLog | undefined =
          await PushNotificationLogService.create({
            data: log,
            props: { isRoot: true },
          });

        pushLogIds[i] = createdLog?.id?.toString() || undefined;
      }
    }

    /*
     * Read each accepted push's receipt later: Expo usually says a phone is
     * gone there, not in the ticket (ExpoPushReceiptQueue).
     */
    await PushNotificationService.keepReceiptsToRead({
      results: results,
      devices: request.devices,
      pushLogIds: pushLogIds,
      userOnCallLogTimelineId: options.userOnCallLogTimelineId,
      deviceType: request.deviceType,
      projectId: options.projectId,
    });

    /*
     * Why nothing was delivered, in the words of the device's own failure:
     * that is what tells on-call what happened and what to do - "Expo says
     * this device is no longer registered ... open the mobile app on it to
     * register it again" - where "Failed to send push notification to all
     * 1 devices" told them nothing.
     */
    const failureMessage: string = PushNotificationService.describeFailedSend({
      errorCount: errorCount,
      failureReasons: failureReasons,
    });

    /*
     * The person's on-call timeline, when the push is a page's: written only
     * while it still says Sending (OnCallNotificationStatus) - the person may
     * have acknowledged the page, or escalated it, meanwhile, from another of
     * its messages.
     */
    if (options.userOnCallLogTimelineId) {
      await recordSendResult({
        userOnCallLogTimelineId: options.userOnCallLogTimelineId,
        isSent: successCount > 0,
        statusMessage:
          successCount > 0 ? PUSH_NOTIFICATION_SENT_MESSAGE : failureMessage,
      });
    }

    if (errorCount > 0 && successCount === 0) {
      throw new Error(failureMessage);
    }
  }

  /*
   * One device's send, recorded for the platform's operator
   * (NotificationDeliveryMetrics): a push is handed to its provider once
   * for every device, and each can be accepted or refused on its own.
   * Settles as `send` does.
   */
  private static measureDeviceSend<T>(
    data: {
      provider: NotificationDeliveryProvider;
      options: PushNotificationOptions;
    },
    send: () => Promise<T>,
  ): Promise<T> {
    return NotificationDeliveryMetrics.measureDispatch(
      {
        channel: NotificationDeliveryChannel.Push,
        provider: data.provider,
        isOnCallPage: Boolean(data.options.userOnCallLogTimelineId),
        // How many projects a failure affects (NotificationDeliveryLedger).
        projectId: data.options.projectId,
      },
      (): Promise<T> => {
        return send();
      },
    );
  }

  /*
   * Whose a failed device's push is (PushFailureOwner): what each send path
   * threw it as. Anything else that failed on the way - a library's own
   * error the paths did not foresee - is the server's.
   */
  public static getFailureOwner(reason: unknown): PushFailureOwner {
    return reason instanceof PushSendFailure
      ? reason.owner
      : PushFailureOwner.Server;
  }

  /*
   * Whose a refusal Expo answered a push with is, by Expo's error code
   * (https://docs.expo.dev/push-notifications/sending-notifications/#individual-errors):
   * a device that is gone or sent to too often, and a message too big, are
   * theirs; credentials that are refused (InvalidCredentials,
   * MismatchSenderId, InvalidProviderToken) are the server's - every push
   * of that app fails - and so is a code this version does not know.
   */
  public static getExpoRefusalOwner(
    code: string | undefined,
  ): PushFailureOwner {
    switch (code) {
      case EXPO_DEVICE_NOT_REGISTERED:
      case "MessageRateExceeded":
        return PushFailureOwner.Device;
      case "MessageTooBig":
        return PushFailureOwner.Message;
      default:
        return PushFailureOwner.Server;
    }
  }

  /*
   * Whose a browser push service's refusal is, by its status: a
   * subscription that is gone (404, 410) or that it does not take (400,
   * 403 for one made with other VAPID keys) is the browser's; a payload too
   * big (413) the message's; a slow-down (429) a throttle; this server's
   * VAPID keys refused (401), a push service that failed (5xx) or could not
   * be reached (no status at all) the server's.
   */
  public static getWebPushFailureOwner(error: unknown): PushFailureOwner {
    const statusCode: unknown = (error as { statusCode?: unknown } | null)
      ?.statusCode;

    if (typeof statusCode !== "number") {
      return PushFailureOwner.Server;
    }

    if (statusCode === 429) {
      return PushFailureOwner.Throttled;
    }

    if (statusCode === 413) {
      return PushFailureOwner.Message;
    }

    if (statusCode === 401 || statusCode >= 500) {
      return PushFailureOwner.Server;
    }

    return PushFailureOwner.Device;
  }

  /*
   * How one of the server's own pushes went (#6881), for whether its pushes
   * go out (ServerSendingStatus), as MailService, SmsService and CallService
   * report theirs: one outcome per push, never one per device. A push any
   * device's push service took went out; one none took fails for the
   * server only when one of its devices failed for the server's reason - a
   * gone phone, a stale browser or a message too big says nothing of the
   * server's pushes. Written only when it is news (recordOutcome), so a
   * push costs no write the other channels' sends do not.
   */
  public static async recordServerOutcome(
    results: ReadonlyArray<PromiseSettledResult<unknown>>,
  ): Promise<void> {
    if (
      results.some((result: PromiseSettledResult<unknown>): boolean => {
        return result.status === "fulfilled";
      })
    ) {
      await ServerSendingOutcomes.recordSucceeded(ServerSendingChannel.Push);
      return;
    }

    for (const result of results) {
      if (result.status !== "rejected") {
        continue;
      }

      const owner: PushFailureOwner = PushNotificationService.getFailureOwner(
        result.reason,
      );

      if (
        owner !== PushFailureOwner.Server &&
        owner !== PushFailureOwner.Throttled
      ) {
        continue;
      }

      // A push token is somebody's phone: never kept, even for the server's admins.
      await ServerSendingOutcomes.recordFailed(
        ServerSendingChannel.Push,
        PushNotificationService.withoutAnyPushToken(
          PushNotificationService.getFailureReason(result.reason),
        ),
        {
          scope:
            owner === PushFailureOwner.Throttled
              ? ServerSendingFailureScope.Throttled
              : ServerSendingFailureScope.Server,
        },
      );
      return;
    }
  }

  // A device's failed send, as its push log and the on-call timeline say it.
  public static getFailureReason(reason: unknown): string {
    const message: unknown =
      (reason as { message?: unknown } | null | undefined)?.message ||
      (reason as { toString?: () => string } | null | undefined)?.toString?.();

    return typeof message === "string" && message
      ? message
      : "Failed to send push notification";
  }

  /*
   * A send that reached none of its devices. One device - every on-call
   * page and every test notification is sent to one - fails with that
   * device's own reason; more say how many, and each reason once.
   */
  public static describeFailedSend(data: {
    errorCount: number;
    failureReasons: Array<string>;
  }): string {
    if (data.failureReasons.length === 0) {
      return "Failed to send push notification.";
    }

    if (data.errorCount <= 1) {
      return data.failureReasons[0]!;
    }

    return `Failed to send push notification to all ${data.errorCount} devices: ${data.failureReasons.join("; ")}`;
  }

  /*
   * The pushes of a send that Expo accepted, kept for their receipts to be
   * read 15 minutes on (ExpoPushReceiptQueue): each with its token and its
   * push log and - when the send was a page to this one device, as every
   * on-call page is - the page's on-call timeline row. A row saying the page
   * reached nobody is never written for a send another device received.
   * Never throws: the pushes have gone out.
   */
  private static async keepReceiptsToRead(data: {
    results: Array<PromiseSettledResult<ExpoPushAccepted | undefined | void>>;
    devices: Array<{ token: string; name?: string }>;
    pushLogIds: Array<string | undefined>;
    userOnCallLogTimelineId?: ObjectID | undefined;
    // The kind of phone the send went to, for what its receipts say of the server's pushes (#12936).
    deviceType?: PushDeviceType | string | undefined;
    // The project the send was for, which its push logs name (#13497).
    projectId?: ObjectID | undefined;
  }): Promise<void> {
    const receipts: Array<PendingExpoPushReceipt> = [];

    data.results.forEach(
      (
        result: PromiseSettledResult<ExpoPushAccepted | undefined | void>,
        index: number,
      ) => {
        if (result.status !== "fulfilled" || !result.value) {
          return;
        }

        const device: { token: string; name?: string } | undefined =
          data.devices[index];

        if (!device?.token) {
          return;
        }

        const receipt: PendingExpoPushReceipt = {
          receiptId: result.value.receiptId,
          deviceToken: device.token,
          via: result.value.via,
          sentAt: result.value.sentAt,
          attempts: 0,
        };

        const pushLogId: string | undefined = data.pushLogIds[index];

        if (pushLogId) {
          receipt.pushNotificationLogId = pushLogId;
        }

        if (data.userOnCallLogTimelineId && data.devices.length === 1) {
          receipt.userOnCallLogTimelineId =
            data.userOnCallLogTimelineId.toString();
        }

        // As measureDeviceSend said it, for the receipt's delivery metric.
        if (data.userOnCallLogTimelineId) {
          receipt.isOnCallPage = true;
        }

        if (isExpoPushDeviceType(data.deviceType)) {
          receipt.deviceType = data.deviceType;
        }

        // As measureDeviceSend said it, for the projects a failed push affects.
        if (data.projectId) {
          receipt.projectId = data.projectId.toString();
        }

        receipts.push(receipt);
      },
    );

    await ExpoPushReceiptQueue.add(receipts);
  }

  /*
   * Refuse to hand web-push an endpoint that is not one of the browser push
   * services. The subscription JSON is client-supplied, so without this the
   * endpoint is a free choice of host and port for a POST the server makes
   * with its own credentials — the usual internal-service and metadata
   * targets included.
   */
  public static assertWebPushEndpointIsAllowed(endpoint: unknown): void {
    if (!endpoint || typeof endpoint !== "string") {
      throw new Error(
        "Web push subscription is missing its endpoint and cannot be delivered.",
      );
    }

    /*
     * Parsed with the WHATWG parser deliberately: that is the parser web-push
     * itself uses, so what is checked here is exactly what gets dialed. Going
     * through OneUptime's URL type instead would introduce a differential —
     * it reads "https://push.apple.com:80@evil.com/" as host push.apple.com,
     * while WHATWG (correctly) reads userinfo push.apple.com:80 and host
     * evil.com.
     */
    let parsed: globalThis.URL;
    try {
      parsed = new globalThis.URL(endpoint);
    } catch {
      throw new Error("Web push subscription endpoint is not a valid URL.");
    }

    if (parsed.protocol !== "https:") {
      throw new Error("Web push subscription endpoint must use https.");
    }

    const host: string = parsed.hostname.toLowerCase();

    const isAllowed: boolean = ALLOWED_WEB_PUSH_HOSTS.some(
      (allowedHost: string) => {
        return host === allowedHost || host.endsWith(`.${allowedHost}`);
      },
    );

    if (!isAllowed) {
      throw new Error(
        `Web push subscription endpoint ${host} is not a recognised browser push service and will not be contacted.`,
      );
    }
  }

  private static async sendWebPushNotification(
    deviceToken: string,
    message: PushNotificationMessage,
    _options: PushNotificationOptions,
  ): Promise<void> {
    if (!this.isWebPushInitialized) {
      this.initializeWebPush();
    }

    if (!this.isWebPushInitialized) {
      // No VAPID keys: browsers are not set up to be pushed to (Server Setup says so).
      throw new PushSendFailure(
        "Web push notifications not configured",
        PushFailureOwner.NotSetUp,
      );
    }

    try {
      const payload: string = JSON.stringify({
        title: message.title,
        body: message.body,
        icon: message.icon || PushNotificationUtil.DEFAULT_ICON,
        badge: message.badge || PushNotificationUtil.DEFAULT_BADGE,
        data: message.data || {},
        tag: message.tag || "oneuptime-notification",
        requireInteraction: message.requireInteraction || false,
        actions: message.actions || [],
        url: message.url || message.clickAction,
      });

      logger.debug(`Sending push notification with payload: ${payload}`);
      logger.debug(`Device token: ${deviceToken}`);

      let subscriptionObject: any;
      try {
        subscriptionObject = JSON.parse(deviceToken);
        logger.debug(
          `Parsed subscription object: ${JSON.stringify(subscriptionObject)}`,
        );
      } catch (parseError) {
        logger.error(`Failed to parse device token: ${parseError}`);
        throw new PushSendFailure(
          `Invalid device token format: ${parseError}`,
          PushFailureOwner.Device,
        );
      }

      // A subscription at an address that is no push service is that browser's.
      try {
        PushNotificationService.assertWebPushEndpointIsAllowed(
          subscriptionObject?.endpoint,
        );
      } catch (endpointError) {
        throw new PushSendFailure(
          (endpointError as Error).message,
          PushFailureOwner.Device,
        );
      }

      const result: webpush.SendResult = await webpush.sendNotification(
        subscriptionObject,
        payload,
        {
          TTL: 24 * 60 * 60, // 24 hours
          // Through the outbound proxy, or directly (getWebPushAgent).
          agent: PushNotificationService.getWebPushAgent(
            subscriptionObject.endpoint,
          ),
        },
      );

      logger.debug(`Web push notification sent successfully:`);
      logger.debug(`Result: ${JSON.stringify(result, null, 2)}`);
      logger.debug(`Payload: ${JSON.stringify(payload, null, 2)}`);
      logger.debug(
        `Subscription object: ${JSON.stringify(subscriptionObject, null, 2)}`,
      );

      logger.info(`Web push notification sent successfully`);
    } catch (error: any) {
      // Whose it is was decided where it was thrown.
      if (error instanceof PushSendFailure) {
        throw error;
      }

      logger.error(`Failed to send web push notification: ${error.message}`);
      logger.error(error);

      if (PushNotificationService.isGoneWebPushSubscription(error)) {
        await PushNotificationService.stopSendingToGoneWebPushSubscription(
          deviceToken,
        );

        throw new PushSendFailure(
          `The push service no longer accepts this browser's subscription (HTTP ${error.statusCode}): it expired or was revoked. The device is marked as not receiving notifications; register the browser again to receive them.`,
          PushFailureOwner.Device,
        );
      }

      /*
       * A tunnel the outbound proxy refused is said as its refusal, which
       * names where the push was going and never the proxy.
       */
      throw new PushSendFailure(
        ProxyTunnelRefusal.describe(error) ||
          error?.message ||
          "Failed to send web push notification",
        PushNotificationService.getWebPushFailureOwner(error),
      );
    }
  }

  /*
   * How a push service says a subscription is gone for good: 404 (it expired,
   * or there never was one) or 410 (the browser unsubscribed, or notifications
   * were blocked). Every other refusal - 403 for a subscription made with
   * another VAPID key, 413, 429, a 5xx - says nothing about the subscription
   * itself, and leaves the device as it is.
   */
  public static isGoneWebPushSubscription(error: unknown): boolean {
    const statusCode: unknown = (error as { statusCode?: unknown } | null)
      ?.statusCode;

    return statusCode === 404 || statusCode === 410;
  }

  /*
   * Stop sending to the devices registered with a gone subscription (see
   * UserPushService.markWebPushSubscriptionAsGone). They used to stay as they
   * were, so every later page went to the dead subscription and failed there.
   */
  private static async stopSendingToGoneWebPushSubscription(
    deviceToken: string,
  ): Promise<void> {
    await PushNotificationService.stopSendingToGoneDevices({
      whatIsGone: "web push subscription",
      markAsGone: (): Promise<number> => {
        return UserPushService.markWebPushSubscriptionAsGone({
          deviceToken: deviceToken,
        });
      },
    });
  }

  /*
   * The one way both push paths stop sending to a subscription or token that
   * is gone. The send has failed either way: a failure to mark the devices
   * is logged, and does not take the place of the send's own error.
   */
  private static async stopSendingToGoneDevices(data: {
    whatIsGone: string;
    markAsGone: () => Promise<number>;
  }): Promise<void> {
    try {
      const markedCount: number = await data.markAsGone();

      logger.info(
        `A gone ${data.whatIsGone}: ${markedCount} device(s) marked as not receiving notifications.`,
      );
    } catch (markError) {
      logger.error(
        `Could not mark the devices of a gone ${data.whatIsGone}: ${markError}`,
      );
    }
  }

  private static async stopSendingToGoneUnifiedPushSubscription(
    deviceToken: string,
  ): Promise<void> {
    await PushNotificationService.stopSendingToGoneDevices({
      whatIsGone: "UnifiedPush subscription",
      markAsGone: (): Promise<number> => {
        return UserPushService.markUnifiedPushSubscriptionAsGone({
          deviceToken: deviceToken,
        });
      },
    });
  }

  private static async sendUnifiedPushNotification(
    deviceToken: string,
    message: PushNotificationMessage,
    _options: PushNotificationOptions,
  ): Promise<void> {
    let subscription: UnifiedPushSubscription;

    try {
      subscription = UnifiedPushCrypto.parseSubscription(deviceToken);
    } catch (parseError) {
      throw new PushSendFailure(
        (parseError as Error).message ||
          "Invalid UnifiedPush subscription format.",
        PushFailureOwner.Device,
      );
    }

    const delivery: ExpoDeliveryOptions = this.getExpoDeliveryOptions(
      message,
      PushDeviceType.Android,
    );
    const dataPayload: { [key: string]: string } =
      this.buildExpoDataPayload(message);

    const envelope: JSONObject = {
      version: 1,
      title: message.title || "",
      body: message.body || "",
      data: dataPayload,
      channelId: delivery.channelId,
      isCriticalAlert: Boolean(message.isCriticalAlert),
      ...(message.criticalAlertSound
        ? { criticalAlertSound: message.criticalAlertSound }
        : {}),
      ...(delivery.categoryId ? { categoryId: delivery.categoryId } : {}),
      ...(message.url || message.clickAction
        ? { url: message.url || message.clickAction }
        : {}),
    };

    try {
      await UnifiedPushSender.send({
        subscription: subscription,
        payload: envelope,
        isCriticalAlert: Boolean(message.isCriticalAlert),
      });

      logger.info("UnifiedPush notification sent successfully");
    } catch (error: unknown) {
      if (error instanceof PushSendFailure) {
        throw error;
      }

      if (error instanceof UnifiedPushHttpError) {
        if (error.statusCode === 404 || error.statusCode === 410) {
          await PushNotificationService.stopSendingToGoneUnifiedPushSubscription(
            deviceToken,
          );

          throw new PushSendFailure(
            `The UnifiedPush distributor no longer accepts this device's endpoint (HTTP ${error.statusCode}). The device is marked as not receiving notifications; open the mobile app on it to register it again.`,
            PushFailureOwner.Device,
          );
        }

        const owner: PushFailureOwner =
          error.statusCode === 429
            ? PushFailureOwner.Throttled
            : error.statusCode === 413
              ? PushFailureOwner.Message
              : error.statusCode >= 500 || error.statusCode === 401
                ? PushFailureOwner.Server
                : PushFailureOwner.Device;

        throw new PushSendFailure(
          UnifiedPushSender.scrubEndpoint(error.message, subscription.endpoint),
          owner,
        );
      }

      const rawMessage: string =
        ProxyTunnelRefusal.describe(error) ||
        (error instanceof Error ? error.message : String(error)) ||
        "Failed to send UnifiedPush notification.";

      const scrubbedMessage: string = UnifiedPushSender.scrubEndpoint(
        rawMessage,
        subscription.endpoint,
      );

      logger.error(
        `Failed to send UnifiedPush notification: ${scrubbedMessage}`,
      );

      throw new PushSendFailure(
        scrubbedMessage,
        error instanceof BadDataException
          ? PushFailureOwner.Device
          : PushFailureOwner.Server,
      );
    }
  }

  /*
   * A browser push subscription as the Dashboard and its service worker send
   * it (PushSubscription.toJSON(), stringified): an endpoint at one of the
   * browser push services, and the two keys a notification is encrypted
   * with. Checked when a browser reports a new subscription, so a device is
   * never renewed with one that could not be delivered to.
   */
  public static assertIsWebPushSubscription(deviceToken: unknown): void {
    if (!deviceToken || typeof deviceToken !== "string") {
      throw new BadDataException("A web push subscription is required.");
    }

    let subscription: unknown;

    try {
      subscription = JSON.parse(deviceToken);
    } catch {
      throw new BadDataException("The web push subscription is not JSON.");
    }

    if (
      !subscription ||
      typeof subscription !== "object" ||
      Array.isArray(subscription)
    ) {
      throw new BadDataException(
        "The web push subscription is not a subscription.",
      );
    }

    try {
      PushNotificationService.assertWebPushEndpointIsAllowed(
        (subscription as JSONObject)["endpoint"],
      );
    } catch (error) {
      throw new BadDataException((error as Error).message);
    }

    const keys: unknown = (subscription as JSONObject)["keys"];

    if (
      !keys ||
      typeof keys !== "object" ||
      !(keys as JSONObject)["p256dh"] ||
      typeof (keys as JSONObject)["p256dh"] !== "string" ||
      !(keys as JSONObject)["auth"] ||
      typeof (keys as JSONObject)["auth"] !== "string"
    ) {
      throw new BadDataException(
        "The web push subscription is missing the keys notifications are encrypted with.",
      );
    }
  }

  /*
   * The volume of a critical page from a device that has not chosen one: full,
   * as every critical page played before the choice existed. A critical alert
   * exists to wake somebody. A device that chose a quieter alarm in the app
   * (UserPush.criticalAlertVolume) is paged at that volume instead.
   */
  public static readonly CRITICAL_ALERT_VOLUME: number =
    toCriticalAlertSoundVolume(DEFAULT_CRITICAL_ALERT_VOLUME_PERCENT);

  public static getExpoDeliveryOptions(
    message: PushNotificationMessage,
    deviceType: PushDeviceType,
  ): ExpoDeliveryOptions {
    const isAndroid: boolean = deviceType === PushDeviceType.Android;
    const isCritical: boolean = Boolean(message.isCriticalAlert);

    /*
     * The device's chosen alarm, or the system's own critical sound on the
     * original channel (AndroidNotificationChannel.Critical) when it chose
     * none - or chose something this server does not know.
     */
    const sound: CriticalAlertSoundDefinition = getCriticalAlertSoundDefinition(
      message.criticalAlertSound,
    );

    /*
     * iOS has no channels, so "default" here is the payload's own sound rather
     * than a channel id. Android without the critical flag stays on
     * oncall_high, which is what every push has used until now. A critical
     * page goes on the channel of the device's sound: Android plays a
     * channel's sound and ignores the payload's.
     */
    const channelId: string = isAndroid
      ? isCritical
        ? sound.androidChannelId
        : AndroidNotificationChannel.High
      : "default";

    // An on-call page's actions, on both platforms (PushNotificationCategory).
    const category: { categoryId?: string } = isPushNotificationCategory(
      message.categoryId,
    )
      ? { categoryId: message.categoryId }
      : {};

    if (!isCritical) {
      return {
        channelId: channelId,
        sound: "default",
        priority: "high",
        ...category,
      };
    }

    return {
      ...category,
      channelId: channelId,
      /*
       * Sent to Android too, and harmlessly ignored there. Expo forwards it to
       * APNs where it is the whole mechanism - the bundled file to play and
       * how loud, whatever the ringer says - and to FCM where the channel has
       * already decided the sound; keeping one shape avoids a per-platform
       * branch that could silently drop the iOS half.
       */
      sound: {
        critical: true,
        name: sound.iosSoundName,
        volume: toCriticalAlertSoundVolume(message.criticalAlertVolume),
      },
      priority: "high",
      interruptionLevel: "critical",
    };
  }

  private static buildExpoDataPayload(message: PushNotificationMessage): {
    [key: string]: string;
  } {
    const dataPayload: { [key: string]: string } = {};

    if (message.data) {
      for (const key of Object.keys(message.data)) {
        dataPayload[key] = String(message.data[key]);
      }
    }

    if (message.url || message.clickAction) {
      dataPayload["url"] = message.url || message.clickAction || "";
    }

    return dataPayload;
  }

  private static async processExpoTicket(data: {
    ticket: ExpoPushTicket | undefined;
    expoPushToken: string;
    deviceType: PushDeviceType;
  }): Promise<ExpoPushAccepted | undefined> {
    const { ticket, expoPushToken, deviceType } = data;

    if (ticket && ticket.status === "error") {
      const errorTicket: ExpoPushErrorTicket = ticket;
      const expoMessage: string = PushNotificationService.withoutPushToken(
        errorTicket.message || "",
        expoPushToken,
      );

      logger.error(
        `Expo push notification error for ${deviceType} device: ${expoMessage}`,
      );

      /*
       * The token is gone. It used to be logged and nothing more: the
       * device stayed verified, every later page went to the dead token
       * and failed at Expo, and the device list, readiness and the on-call
       * timeline all kept treating the phone as reachable.
       */
      if (PushNotificationService.isExpoDeviceNotRegisteredTicket(ticket)) {
        await PushNotificationService.stopSendingToGoneExpoPushToken(
          expoPushToken,
        );

        throw new PushSendFailure(
          PushNotificationService.EXPO_PUSH_TOKEN_GONE_MESSAGE,
          PushFailureOwner.Device,
          EXPO_DEVICE_NOT_REGISTERED,
        );
      }

      const code: unknown = errorTicket.details?.error;

      throw new PushSendFailure(
        `Expo push notification failed: ${expoMessage}`,
        PushNotificationService.getExpoRefusalOwner(
          typeof code === "string" ? code : undefined,
        ),
        typeof code === "string" && code ? code : undefined,
      );
    }

    logger.info(
      `Expo push notification sent successfully to ${deviceType} device`,
    );

    // Accepted: whether it reached the phone is in its receipt.
    if (
      ticket?.status === "ok" &&
      PushNotificationService.isExpoPushReceiptId(ticket.id)
    ) {
      return {
        receiptId: ticket.id,
        via: "expo",
        sentAt: Date.now(),
      };
    }

    return undefined;
  }

  private static toExpoTransportFailure(
    error: unknown,
    deviceType: PushDeviceType,
  ): PushSendFailure {
    const errMessage: string =
      error instanceof Error ? error.message : String(error);

    logger.error(
      `Failed to send Expo push notification to ${deviceType} device: ${errMessage}`,
    );

    if (error instanceof PushSendFailure) {
      return error;
    }

    /*
     * Expo could not be reached, or refused this server's access token:
     * the server's - or, asked to slow down, a throttle. A tunnel the
     * outbound proxy refused is said as its refusal, never naming it.
     */
    return new PushSendFailure(
      ProxyTunnelRefusal.describe(error) ||
        errMessage ||
        "Failed to send Expo push notification",
      (error as { statusCode?: unknown } | null)?.statusCode === 429
        ? PushFailureOwner.Throttled
        : PushFailureOwner.Server,
    );
  }

  /*
   * What a request to Expo answers, or a failure that says timeoutMessage
   * once timeoutInMs has passed without an answer: Expo's client takes no
   * timeout of its own. The request itself is not stopped - the client has
   * no way to - but nothing waits on it any longer.
   */
  private static async withinTimeout<T>(data: {
    answer: Promise<T>;
    timeoutInMs: number;
    timeoutMessage: string;
  }): Promise<T> {
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    return await Promise.race([
      data.answer,
      new Promise<never>(
        (_resolve: (value: never) => void, reject: (error: Error) => void) => {
          timer = setTimeout(() => {
            reject(new Error(data.timeoutMessage));
          }, data.timeoutInMs);
        },
      ),
    ]).finally(() => {
      if (timer) {
        clearTimeout(timer);
      }
    });
  }

  /*
   * Batches direct Expo push sends with expoClient.chunkPushNotifications
   * (up to 100 tokens per HTTP call instead of 1 HTTP call per device),
   * while preserving per-device metrics, ticket-to-device index mapping,
   * DeviceNotRegistered cleanup, and receipt recording.
   */
  private static async sendExpoPushBatch(
    devices: Array<{ token: string; name?: string }>,
    message: PushNotificationMessage,
    deviceType: PushDeviceType,
    options: PushNotificationOptions,
  ): Promise<Array<PromiseSettledResult<ExpoPushAccepted | undefined>>> {
    const dataPayload: { [key: string]: string } =
      this.buildExpoDataPayload(message);
    const delivery: ExpoDeliveryOptions = this.getExpoDeliveryOptions(
      message,
      deviceType,
    );

    const validEntries: Array<{
      deviceIndex: number;
      token: string;
      expoMessage: ExpoPushMessage;
    }> = [];
    const invalidIndexes: Set<number> = new Set();

    for (let i: number = 0; i < devices.length; i++) {
      const token: string = devices[i]!.token;

      if (!Expo.isExpoPushToken(token)) {
        invalidIndexes.add(i);
        continue;
      }

      validEntries.push({
        deviceIndex: i,
        token: token,
        expoMessage: {
          to: token,
          title: message.title,
          body: message.body,
          data: dataPayload,
          sound: delivery.sound,
          priority: delivery.priority,
          channelId: delivery.channelId,
          ...(delivery.interruptionLevel
            ? { interruptionLevel: delivery.interruptionLevel }
            : {}),
          ...(delivery.categoryId ? { categoryId: delivery.categoryId } : {}),
        },
      });
    }

    // Map each valid deviceIndex to its chunk Promise and position within that chunk.
    const deviceChunkLookup: Map<
      number,
      {
        token: string;
        chunkPromise: Promise<
          { tickets: Array<ExpoPushTicket> } | { error: unknown }
        >;
        offsetInChunk: number;
      }
    > = new Map();

    if (validEntries.length > 0) {
      const messages: Array<ExpoPushMessage> = validEntries.map(
        (entry: { expoMessage: ExpoPushMessage }): ExpoPushMessage => {
          return entry.expoMessage;
        },
      );
      const chunks: Array<Array<ExpoPushMessage>> =
        this.expoClient.chunkPushNotifications(messages);

      let cursor: number = 0;

      for (const chunk of chunks) {
        const chunkPromise: Promise<
          { tickets: Array<ExpoPushTicket> } | { error: unknown }
        > = PushNotificationService.withinTimeout({
          answer: this.expoClient.sendPushNotificationsAsync(chunk),
          timeoutInMs: EXPO_PUSH_SEND_TIMEOUT_MS,
          timeoutMessage: EXPO_PUSH_SEND_TIMEOUT_MESSAGE,
        }).then(
          (tickets: Array<ExpoPushTicket>) => {
            return { tickets: tickets };
          },
          (error: unknown) => {
            return { error: error };
          },
        );

        for (let offset: number = 0; offset < chunk.length; offset++) {
          const entry:
            | {
                deviceIndex: number;
                token: string;
                expoMessage: ExpoPushMessage;
              }
            | undefined = validEntries[cursor++];

          if (entry) {
            deviceChunkLookup.set(entry.deviceIndex, {
              token: entry.token,
              chunkPromise: chunkPromise,
              offsetInChunk: offset,
            });
          }
        }
      }
    }

    const perDevicePromises: Array<Promise<ExpoPushAccepted | undefined>> = [];

    for (let i: number = 0; i < devices.length; i++) {
      const deviceIndex: number = i;

      perDevicePromises.push(
        this.measureDeviceSend(
          {
            provider: NotificationDeliveryProvider.Expo,
            options: options,
          },
          async (): Promise<ExpoPushAccepted | undefined> => {
            if (invalidIndexes.has(deviceIndex)) {
              throw new PushSendFailure(
                `Invalid Expo push token for ${deviceType} device.`,
                PushFailureOwner.Device,
              );
            }

            const slot:
              | {
                  token: string;
                  chunkPromise: Promise<
                    { tickets: Array<ExpoPushTicket> } | { error: unknown }
                  >;
                  offsetInChunk: number;
                }
              | undefined = deviceChunkLookup.get(deviceIndex);

            if (!slot) {
              return undefined;
            }

            const outcome:
              | { tickets: Array<ExpoPushTicket> }
              | { error: unknown } = await slot.chunkPromise;

            if ("error" in outcome) {
              throw this.toExpoTransportFailure(outcome.error, deviceType);
            }

            return await this.processExpoTicket({
              ticket: outcome.tickets[slot.offsetInChunk],
              expoPushToken: slot.token,
              deviceType: deviceType,
            });
          },
        ),
      );
    }

    return await Promise.allSettled(perDevicePromises);
  }

  /*
   * Sends one push through Expo, directly or through the push relay. A push
   * Expo accepted comes back with its ticket's receipt id - undefined when
   * there is none to read (an older relay answers without one).
   */
  private static async sendExpoPushNotification(
    expoPushToken: string,
    message: PushNotificationMessage,
    deviceType: PushDeviceType,
    _options: PushNotificationOptions,
  ): Promise<ExpoPushAccepted | undefined> {
    // Without the token: what fails here is shown to every project member.
    if (!Expo.isExpoPushToken(expoPushToken)) {
      throw new PushSendFailure(
        `Invalid Expo push token for ${deviceType} device.`,
        PushFailureOwner.Device,
      );
    }

    const dataPayload: { [key: string]: string } =
      this.buildExpoDataPayload(message);

    const delivery: ExpoDeliveryOptions = this.getExpoDeliveryOptions(
      message,
      deviceType,
    );

    // If EXPO_ACCESS_TOKEN is not set, relay through the push notification gateway
    if (!PushNotificationService.hasExpoAccessToken()) {
      return await this.sendViaRelay(
        expoPushToken,
        message,
        dataPayload,
        delivery,
        deviceType,
      );
    }

    // Send directly via Expo SDK
    try {
      const expoPushMessage: ExpoPushMessage = {
        to: expoPushToken,
        title: message.title,
        body: message.body,
        data: dataPayload,
        sound: delivery.sound,
        priority: delivery.priority,
        channelId: delivery.channelId,
        ...(delivery.interruptionLevel
          ? { interruptionLevel: delivery.interruptionLevel }
          : {}),
        ...(delivery.categoryId ? { categoryId: delivery.categoryId } : {}),
      };

      const tickets: ExpoPushTicket[] =
        await PushNotificationService.withinTimeout({
          answer: this.expoClient.sendPushNotificationsAsync([expoPushMessage]),
          timeoutInMs: EXPO_PUSH_SEND_TIMEOUT_MS,
          timeoutMessage: EXPO_PUSH_SEND_TIMEOUT_MESSAGE,
        });

      return await this.processExpoTicket({
        ticket: tickets[0],
        expoPushToken: expoPushToken,
        deviceType: deviceType,
      });
    } catch (error: any) {
      throw this.toExpoTransportFailure(error, deviceType);
    }
  }

  /*
   * Stop sending to the devices registered with a token Expo says is gone
   * (UserPushService.markExpoPushTokenAsGone), as
   * stopSendingToGoneWebPushSubscription does for a browser: when a push's
   * ticket says so, here, and when its receipt does (ExpoPushReceiptService).
   */
  public static async stopSendingToGoneExpoPushToken(
    expoPushToken: string,
  ): Promise<void> {
    await PushNotificationService.stopSendingToGoneDevices({
      whatIsGone: "Expo push token (DeviceNotRegistered)",
      markAsGone: (): Promise<number> => {
        return UserPushService.markExpoPushTokenAsGone({
          deviceToken: expoPushToken,
        });
      },
    });
  }

  private static async sendViaRelay(
    expoPushToken: string,
    message: PushNotificationMessage,
    dataPayload: { [key: string]: string },
    delivery: ExpoDeliveryOptions,
    deviceType: PushDeviceType,
  ): Promise<ExpoPushAccepted | undefined> {
    logger.info(
      `Sending ${deviceType} push notification via relay: ${PushNotificationRelayUrl}`,
    );

    try {
      const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
        await API.post<JSONObject>({
          url: URL.fromString(PushNotificationRelayUrl),
          data: {
            to: expoPushToken,
            title: message.title || "",
            body: message.body || "",
            data: dataPayload,
            /*
             * The relay re-sends exactly what it is given, so a critical page
             * that loses its sound object here arrives on the responder's
             * phone as an ordinary silent notification. That is the failure
             * this feature exists to prevent, so the whole delivery shape
             * crosses the wire rather than the channel id alone.
             */
            sound: delivery.sound,
            priority: delivery.priority,
            channelId: delivery.channelId,
            ...(delivery.interruptionLevel
              ? { interruptionLevel: delivery.interruptionLevel }
              : {}),
            /*
             * An on-call page's actions. A relay older than them leaves the
             * field out, and the page arrives without its buttons.
             */
            ...(delivery.categoryId ? { categoryId: delivery.categoryId } : {}),
          },
          options: {
            /*
             * A relay that takes the request and never answers fails the
             * push as the server's, below, instead of holding it Sending.
             */
            timeout: PUSH_RELAY_SEND_TIMEOUT_MS,
          },
        });

      if (response instanceof HTTPErrorResponse) {
        /*
         * The relay says Expo refused the token as gone. Without this the
         * relay path could not tell a gone token from an outage, and the
         * device stayed verified as on the direct path.
         */
        if (
          PushNotificationService.isRelayDeviceNotRegisteredAnswer(response)
        ) {
          await PushNotificationService.stopSendingToGoneExpoPushToken(
            expoPushToken,
          );

          throw new PushSendFailure(
            PushNotificationService.EXPO_PUSH_TOKEN_GONE_MESSAGE,
            PushFailureOwner.Device,
          );
        }

        /*
         * Expo refused it for another reason, and the relay says which:
         * said as a direct send says it. An older relay answers every such
         * refusal 500 "Server Error", which falls through to below.
         */
        const refusal: { code: string | undefined; message: string } | null =
          PushNotificationService.getRelayExpoRefusal(response);

        if (refusal) {
          throw new PushSendFailure(
            `Expo push notification failed: ${PushNotificationService.withoutPushToken(
              refusal.message,
              expoPushToken,
            )}`,
            PushNotificationService.getExpoRefusalOwner(refusal.code),
          );
        }

        // The relay itself refused it, or failed: the server's way to Expo (#6881).
        throw new PushSendFailure(
          `Push relay error: ${JSON.stringify(response.jsonData)}`,
          response.statusCode === 429
            ? PushFailureOwner.Throttled
            : PushFailureOwner.Server,
        );
      }

      logger.info(
        `Push notification sent via relay successfully to ${deviceType} device`,
      );

      /*
       * The relay names the receipt of the push it sent, and answers for it
       * later (getExpoPushReceiptsThroughRelay). An older relay names none,
       * and nothing is read; so does a relay whose receipts cannot be found
       * from its address.
       */
      const receiptId: unknown = PushNotificationService.readAnswerField(
        response,
        "receiptId",
      );

      if (
        PushNotificationService.isExpoPushReceiptId(receiptId) &&
        PushNotificationService.getRelayReceiptsUrl()
      ) {
        return {
          receiptId: receiptId,
          via: "relay",
          sentAt: Date.now(),
        };
      }

      return undefined;
    } catch (error: any) {
      logger.error(
        `Failed to send push notification via relay to ${deviceType} device: ${error.message}`,
      );

      if (error instanceof PushSendFailure) {
        throw error;
      }

      /*
       * The relay could not be reached - an air-gapped server, a wrong
       * PUSH_NOTIFICATION_RELAY_URL: no phone gets a push (#6881).
       */
      throw new PushSendFailure(
        error?.message || "Failed to send push notification via relay",
        PushFailureOwner.Server,
      );
    }
  }

  public static isValidExpoPushToken(token: string): boolean {
    return Expo.isExpoPushToken(token);
  }

  public static hasExpoAccessToken(): boolean {
    return Boolean(ExpoAccessToken);
  }

  /*
   * Whether this server relays pushes for other OneUptime servers - answers
   * the push relay's routes (App/FeatureSet/Notification/API/PushRelay.ts)
   * at all. OneUptime's cloud does; any other server only when its operator
   * set PUSH_NOTIFICATION_RELAY_SERVER_ENABLED to true
   * (EnvironmentConfig.readPushNotificationRelayServerEnabled). An
   * EXPO_ACCESS_TOKEN alone is this server's own pushes, not a relay.
   */
  public static isPushRelayServer(): boolean {
    return PushNotificationRelayServerEnabled;
  }

  /*
   * The push relay's send, for a server that relays its pages here. Answers
   * the receipt id of the push Expo accepted, for that server to ask for
   * its receipt later (getRelayPushReceipts); undefined when Expo gave none.
   */
  public static async sendRelayPushNotification(data: {
    to: string;
    title?: string;
    body?: string;
    data?: { [key: string]: string };
    sound?: ExpoPushSound;
    priority?: string;
    channelId?: string;
    interruptionLevel?: ExpoInterruptionLevel;
    // Only a category the server knows (PushNotificationCategory).
    categoryId?: string;
  }): Promise<string | undefined> {
    if (!PushNotificationService.hasExpoAccessToken()) {
      throw new Error(
        "Push relay is not configured. EXPO_ACCESS_TOKEN is not set on this server.",
      );
    }

    /*
     * `sound: null` is a caller asking for a silent notification and has to
     * survive, so the fallback tests for undefined rather than falsiness.
     */
    const sound: ExpoPushSound =
      data.sound === undefined ? "default" : data.sound;

    /*
     * What another server relays is held to what Expo takes as well
     * (fitMessage): a server of an older version relays its text as it is.
     */
    const fitted: PushNotificationMessage = this.fitMessage({
      title: data.title || "",
      body: data.body || "",
      ...(data.data ? { data: data.data } : {}),
    });

    const expoPushMessage: ExpoPushMessage = {
      to: data.to,
      title: fitted.title,
      body: fitted.body,
      data: (fitted.data as { [key: string]: string } | undefined) || {},
      sound: sound,
      priority: (data.priority as "default" | "normal" | "high") || "high",
      channelId: data.channelId || "default",
      ...(data.interruptionLevel
        ? { interruptionLevel: data.interruptionLevel }
        : {}),
      ...(isPushNotificationCategory(data.categoryId)
        ? { categoryId: data.categoryId }
        : {}),
    };

    const tickets: ExpoPushTicket[] =
      await PushNotificationService.withinTimeout({
        answer: this.expoClient.sendPushNotificationsAsync([expoPushMessage]),
        timeoutInMs: EXPO_PUSH_SEND_TIMEOUT_MS,
        timeoutMessage: EXPO_PUSH_SEND_TIMEOUT_MESSAGE,
      });

    const ticket: ExpoPushTicket | undefined = tickets[0];

    if (ticket && ticket.status === "error") {
      const errorTicket: ExpoPushErrorTicket = ticket;

      /*
       * Expo's message names the token, and the token is the address that
       * pages somebody else's phone - another installation's user. It stays
       * out of this relay's logs, and out of its answer.
       */
      const expoMessage: string = PushNotificationService.withoutAnyPushToken(
        PushNotificationService.withoutPushToken(
          errorTicket.message || "",
          data.to,
        ),
      );

      logger.error(`Push relay: Expo push notification error: ${expoMessage}`);

      /*
       * Said apart from every other failure, so the server that relayed
       * the page learns that the token is gone and stops sending to it: the
       * relay route answers this with getRelayDeviceNotRegisteredAnswer.
       */
      if (PushNotificationService.isExpoDeviceNotRegisteredTicket(ticket)) {
        throw new ExpoDeviceNotRegisteredError();
      }

      /*
       * Every other refusal, with Expo's code and words, so the relay route
       * can say which it was (getRelayExpoRefusalAnswer).
       */
      const code: unknown = errorTicket.details?.error;

      throw new ExpoPushRefusedError({
        code: typeof code === "string" && code ? code : undefined,
        expoMessage: expoMessage,
      });
    }

    logger.info("Push relay: notification sent successfully");

    return ticket?.status === "ok" &&
      PushNotificationService.isExpoPushReceiptId(ticket.id)
      ? ticket.id
      : undefined;
  }

  /*
   * The receipts of pushes this deployment sent with its own Expo access
   * token, by receipt id. A receipt that is not ready yet is not among them.
   * Throws when Expo cannot be asked, for the caller to ask again later.
   */
  public static async getExpoPushReceipts(
    receiptIds: Array<string>,
    timeoutInMs: number = EXPO_PUSH_RECEIPTS_REQUEST_TIMEOUT_MS,
  ): Promise<Map<string, ExpoPushReceiptResult>> {
    const receipts: Map<string, ExpoPushReceiptResult> = new Map<
      string,
      ExpoPushReceiptResult
    >();

    if (receiptIds.length === 0) {
      return receipts;
    }

    /*
     * The SDK takes no timeout: a request that hangs is given up here
     * (EXPO_PUSH_RECEIPTS_REQUEST_TIMEOUT_MS), and its receipts are looked
     * for again later.
     */
    const answer: { [id: string]: ExpoPushReceipt } =
      await PushNotificationService.withinTimeout({
        answer: this.expoClient.getPushNotificationReceiptsAsync(receiptIds),
        timeoutInMs: timeoutInMs,
        timeoutMessage: `Expo did not answer for ${receiptIds.length} receipt(s) within ${timeoutInMs / 1000} seconds.`,
      });

    for (const receiptId of receiptIds) {
      if (!Object.prototype.hasOwnProperty.call(answer, receiptId)) {
        continue;
      }

      const receipt: ExpoPushReceiptResult | null =
        PushNotificationService.readExpoPushReceipt(answer[receiptId]);

      if (receipt) {
        receipts.set(receiptId, receipt);
      }
    }

    return receipts;
  }

  /*
   * The push relay's answer to a server asking for the receipts of pushes
   * it relayed (the relay route's POST /receipts): whether each was
   * delivered, read from Expo with this deployment's access token. Only
   * each receipt's status, Expo's code and its message, the token taken
   * out: the route is unauthenticated, and a receipt names the token it was
   * for. The relay keeps nothing of the pushes it sends; the server that
   * sent each one asks for its receipt.
   */
  public static async getRelayPushReceipts(
    receiptIds: Array<string>,
  ): Promise<JSONObject> {
    if (!PushNotificationService.hasExpoAccessToken()) {
      throw new Error(
        "Push relay is not configured. EXPO_ACCESS_TOKEN is not set on this server.",
      );
    }

    const receipts: Map<string, ExpoPushReceiptResult> =
      await PushNotificationService.getExpoPushReceipts(receiptIds);

    const answer: JSONObject = {};

    for (const [receiptId, receipt] of receipts.entries()) {
      if (receipt.status === "ok") {
        answer[receiptId] = { status: "ok" };
        continue;
      }

      answer[receiptId] = {
        status: "error",
        message: PushNotificationService.withoutAnyPushToken(receipt.message),
        ...(receipt.details?.error
          ? { details: { error: receipt.details.error } }
          : {}),
      };
    }

    return answer;
  }

  /*
   * The receipts of pushes this server sent through the push relay, asked
   * of the relay (it holds the Expo access token this server does not).
   * "unavailable" when there is no relay to ask, or it is older than
   * receipts (it answers 404); every other failure throws, for the caller to
   * ask again later.
   */
  public static async getExpoPushReceiptsThroughRelay(
    receiptIds: Array<string>,
  ): Promise<RelayPushReceiptsResult> {
    const receiptsUrl: string | null =
      PushNotificationService.getRelayReceiptsUrl();

    if (!receiptsUrl) {
      return { kind: "unavailable" };
    }

    const response: HTTPErrorResponse | HTTPResponse<JSONObject> =
      await API.post<JSONObject>({
        url: URL.fromString(receiptsUrl),
        data: {
          ids: receiptIds,
        },
        options: {
          timeout: EXPO_PUSH_RECEIPTS_REQUEST_TIMEOUT_MS,
        },
      });

    if (response instanceof HTTPErrorResponse) {
      if (response.statusCode === 404 || response.statusCode === 405) {
        return { kind: "unavailable" };
      }

      throw new Error(
        `Push relay receipts error (${response.statusCode}): ${JSON.stringify(response.jsonData)}`,
      );
    }

    const answered: unknown = PushNotificationService.readAnswerField(
      response,
      "receipts",
    );

    if (!answered || typeof answered !== "object" || Array.isArray(answered)) {
      throw new Error(
        `Push relay receipts answer has no receipts: ${JSON.stringify(response.jsonData)}`,
      );
    }

    const receipts: Map<string, ExpoPushReceiptResult> = new Map<
      string,
      ExpoPushReceiptResult
    >();

    for (const receiptId of receiptIds) {
      if (!Object.prototype.hasOwnProperty.call(answered, receiptId)) {
        continue;
      }

      const receipt: ExpoPushReceiptResult | null =
        PushNotificationService.readExpoPushReceipt(
          (answered as JSONObject)[receiptId],
        );

      if (receipt) {
        receipts.set(receiptId, receipt);
      }
    }

    return { kind: "receipts", receipts: receipts };
  }

  /*
   * PUSH TURNED OFF FOR THE WHOLE SERVER.
   *
   * A master admin can turn push notifications off for the server (Admin
   * Dashboard > Settings > Push Notifications, GlobalConfig.
   * disablePushNotifications): then nothing goes to Expo, the push relay or
   * a browser's push service. A push asked for meanwhile is not sent, and
   * the person's on-call log says why, as it says why a blocked project's
   * is not (BlockedProjectNotifications) - instead of "Sending" for ever.
   *
   * A switch that cannot be read refuses too (GlobalConfigService.
   * getPushNotificationsTurnedOff throws): the caller records the failure,
   * as it records any push that failed.
   */
  public static async isRefusedWhilePushIsTurnedOff(
    options: PushNotificationOptions = {},
  ): Promise<boolean> {
    if (!(await GlobalConfigService.getPushNotificationsTurnedOff())) {
      return false;
    }

    logger.debug(PUSH_NOTIFICATION_NOT_SENT_TURNED_OFF_REASON);

    // Not sent, for the platform's operator (NotificationDeliveryMetrics).
    NotificationDeliveryMetrics.recordNotSent({
      channel: NotificationDeliveryChannel.Push,
      isOnCallPage: Boolean(options.userOnCallLogTimelineId),
    });

    await UserOnCallLogTimelineService.markNotSent({
      userOnCallLogTimelineId: options.userOnCallLogTimelineId,
      reason: PUSH_NOTIFICATION_NOT_SENT_TURNED_OFF_REASON,
    });

    return true;
  }

  public static async sendPushNotificationToUser(
    userId: ObjectID,
    projectId: ObjectID,
    message: PushNotificationMessage,
    options: PushNotificationOptions = {},
  ): Promise<void> {
    // Not even the devices are read while the server has push turned off.
    if (await this.isRefusedWhilePushIsTurnedOff(options)) {
      return;
    }

    /*
     * Get all verified push devices for the user: read once for everybody a
     * pass names - the owners a notification is told to (#12334) - and on
     * their own elsewhere.
     */
    const userPushDevices: UserPush[] = await SharedReads.forPerson<
      Array<UserPush>
    >({
      key: `PushNotificationService:devices:${projectId.toString()}`,
      userId: userId,
      readForPeople: async (
        userIds: Array<string>,
      ): Promise<Map<string, Array<UserPush>> | undefined> => {
        const devices: Array<UserPush> = await UserPushService.findBy({
          query: {
            userId: QueryHelper.any(userIds),
            projectId: projectId,
            isVerified: true,
          },
          select: {
            deviceToken: true,
            deviceType: true,
            deviceName: true,
            _id: true,
            userId: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

        // Every device of theirs, or each reads their own.
        if (devices.length >= LIMIT_PER_PROJECT) {
          return undefined;
        }

        return SharedReads.byPerson(devices, (device: UserPush): unknown => {
          return device.userId;
        });
      },
      readForOne: (): Promise<Array<UserPush>> => {
        return UserPushService.findBy({
          query: {
            userId: userId,
            projectId: projectId,
            isVerified: true,
          },
          select: {
            deviceToken: true,
            deviceType: true,
            deviceName: true,
            _id: true,
          },
          limit: LIMIT_PER_PROJECT,
          skip: 0,
          props: {
            isRoot: true,
          },
        });
      },
      nobody: [],
    });

    if (userPushDevices.length === 0) {
      logger.info(
        `No verified push devices found for user ${userId.toString()}`,
      );
      return;
    }

    // Group devices by type
    const devicesByType: Map<
      string,
      Array<{ token: string; name?: string }>
    > = new Map();

    for (const device of userPushDevices) {
      const type: string = device.deviceType || PushDeviceType.Web;
      if (!devicesByType.has(type)) {
        devicesByType.set(type, []);
      }
      devicesByType.get(type)!.push({
        token: device.deviceToken!,
        name: device.deviceName || "Unknown Device",
      });
    }

    // Send notifications to each device type group
    const sendPromises: Promise<void>[] = [];

    for (const [deviceType, devices] of devicesByType.entries()) {
      if (devices.length > 0) {
        sendPromises.push(
          this.sendPushNotification(
            {
              devices: devices,
              message: message,
              deviceType: deviceType as PushDeviceType,
            },
            options,
          ),
        );
      }
    }

    await Promise.allSettled(sendPromises);
  }
}
