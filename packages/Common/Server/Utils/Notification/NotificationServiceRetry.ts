import {
  classifyNotificationRequestFailure,
  NotificationRequestFailure,
  NotificationRequestFailureKind,
} from "../OnCall/NotificationRequestFailure";
import APIException from "../../../Types/Exception/ApiException";
import { RequestOptions } from "../../../Utils/API";
import axios from "axios";

/*
 * A REQUEST TO THE NOTIFICATION SERVICE IS SENT AGAIN ONLY WHEN NOTHING CAN
 * HAVE BEEN SENT.
 *
 * An email, an SMS, a call, a WhatsApp or Telegram message and a webhook
 * are each one request to the Notification service (MailService,
 * SmsService, CallService, WhatsAppService, TelegramService,
 * WebhookService), which sends it and writes how it went. Each request used
 * to be tried once: a short restart of the App, or a blip on the way to it,
 * made an on-call page's notification an Error at once, and its person
 * heard nothing until the next escalation.
 *
 * A request is sent again, with a backoff, for about
 * NOTIFICATION_SERVICE_RETRY_BUDGET_IN_MS, when how it failed says the
 * service cannot have sent anything:
 *
 *  - it never reached the service: the connection was refused, or the
 *    service's name did not resolve - NotificationRequestFailure's
 *    NotReached, read from the socket error as it is for a page's
 *    notification;
 *  - the service turned it away before taking it: 503, which the App
 *    answers, with a Retry-After that is waited out, until it has started
 *    (StartupGate), or 429, too many requests.
 *
 * Nothing else is sent again. A timeout, a reset or a hang-up once the
 * request may have gone out, and every other answer - 500, 502 and 504
 * among them - can come after the service sent the message, and a second
 * request could send it twice. The failure that remains after the last try
 * is the one the request's caller is handed, so what a page's notification
 * says of it is what it said before (OnCallSendFailure).
 */

// How long a request is tried for, its waits included (API's totalTimeoutInMs).
export const NOTIFICATION_SERVICE_RETRY_BUDGET_IN_MS: number = 30 * 1000;

/*
 * The most tries after the first. The budget ends them sooner: this only
 * bounds a run of failures that each come back at once.
 */
export const NOTIFICATION_SERVICE_MAX_RETRIES: number = 10;

// The longest wait between two tries, a Retry-After included.
export const NOTIFICATION_SERVICE_MAX_BACKOFF_IN_MS: number = 8 * 1000;

/*
 * The answers that turn a request away before the service takes it: 503,
 * not ready for it yet (StartupGate), and 429, too many requests.
 */
export const NOT_TAKEN_ANSWER_STATUS_CODES: ReadonlyArray<number> = [503, 429];

/*
 * Whether a request to the Notification service failed so that nothing can
 * have been sent: it never reached the service, or the service answered 503
 * or 429. Read from what the request threw - the AxiosError, or the
 * APIException API.post wraps one in.
 */
export function isNotTakenByNotificationService(error: unknown): boolean {
  const requestError: unknown =
    error instanceof APIException ? error.error : error;

  if (!axios.isAxiosError(requestError)) {
    return false;
  }

  if (requestError.response) {
    return NOT_TAKEN_ANSWER_STATUS_CODES.includes(requestError.response.status);
  }

  const failure: NotificationRequestFailure | null =
    classifyNotificationRequestFailure(requestError);

  return failure?.kind === NotificationRequestFailureKind.NotReached;
}

/*
 * How a request to the Notification service is tried, beside its own
 * timeout (each try's) and sameServerRedirectsOnly: again only when nothing
 * can have been sent, for about NOTIFICATION_SERVICE_RETRY_BUDGET_IN_MS.
 */
export function getNotificationServiceRetryOptions(): RequestOptions {
  return {
    retries: NOTIFICATION_SERVICE_MAX_RETRIES,
    exponentialBackoff: true,
    maxBackoffInMs: NOTIFICATION_SERVICE_MAX_BACKOFF_IN_MS,
    totalTimeoutInMs: NOTIFICATION_SERVICE_RETRY_BUDGET_IN_MS,
    retryOnlyWhen: isNotTakenByNotificationService,
  };
}
