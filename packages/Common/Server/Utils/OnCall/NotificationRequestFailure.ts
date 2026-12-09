import APIException from "../../../Types/Exception/ApiException";
import { getNotificationServiceNotReachedLine } from "../../../Types/OnCallDutyPolicy/OnCallSendFailureLine";
import { getNeverReachedCode } from "../Notification/NeverReachedRequest";
import axios, { AxiosError } from "axios";

/*
 * HOW A REQUEST TO THE NOTIFICATION SERVICE THAT GOT NO ANSWER WENT
 * (issue #6873): never reached it, or no answer.
 *
 * Common's API.post hands back an answer that is an HTTP error rather than
 * throwing it. It throws for a request that got no answer at all, as an
 * APIException holding the AxiosError (API.getErrorResponse), whose cause
 * is the socket error Node raised - and that says which call failed:
 *
 *  - getaddrinfo, for a name that did not resolve (ENOTFOUND, EAI_AGAIN);
 *  - connect, for a connection that was not opened (ECONNREFUSED, and
 *    EHOSTUNREACH, ENETUNREACH, EADDRNOTAVAIL, ETIMEDOUT when connect()
 *    raised them). For a name with several addresses Node tries each in
 *    turn, and raises an AggregateError of the attempts;
 *  - read or write, or nothing at all - a reset, a hang-up, axios's own
 *    timeout - once the request may have gone out.
 *
 * Which codes say the request never left is NeverReachedRequest's, which
 * the Notification service's own requests to the providers are read by
 * too (#12947).
 *
 * Kept apart from what is written of it (OnCallSendFailure), with nothing
 * but axios and the exception it is wrapped in, so it can be held to what
 * a real request throws in a plain Node process
 * (Tests/Server/TestingUtils/NotificationRequestErrorsProbe.ts).
 */

export enum NotificationRequestFailureKind {
  // Never reached the Notification service: nothing was sent.
  NotReached = "NotReached",
  // May have reached it: whether it was sent is not known here.
  NoAnswer = "NoAnswer",
}

export interface NotificationRequestFailure {
  kind: NotificationRequestFailureKind;
  // The socket error's code - ECONNREFUSED, ENOTFOUND, ECONNRESET ...
  code: string;
}

/*
 * How a request to the Notification service that threw went: never
 * reached it, or no answer. Null when the error is not a request that got
 * no answer - the send failed before the request was made, or (never
 * thrown by API.post) the service answered.
 *
 * Read from the AxiosError API.post wraps in an APIException
 * (API.getErrorResponse), and from the socket error axios keeps as its
 * cause, which says which call failed (syscall).
 */
export function classifyNotificationRequestFailure(
  error: unknown,
): NotificationRequestFailure | null {
  const requestError: unknown =
    error instanceof APIException ? error.error : error;

  if (!axios.isAxiosError(requestError) || requestError.response) {
    return null;
  }

  const axiosError: AxiosError = requestError;
  const notReachedCode: string | null = getNeverReachedCode(axiosError);

  if (notReachedCode) {
    return {
      kind: NotificationRequestFailureKind.NotReached,
      code: notReachedCode,
    };
  }

  return {
    kind: NotificationRequestFailureKind.NoAnswer,
    code: axiosError.code || "no answer",
  };
}

/*
 * What a notification whose request never reached the Notification service
 * says: the code only - the error's own message names the service's
 * internal address, which is not for the person paged. Written, and read
 * back for a test page's result, by OnCallSendFailureLine (#7550).
 */
export function getNotReachedStatusMessage(code: string): string {
  return getNotificationServiceNotReachedLine(code);
}
