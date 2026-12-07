import APIException from "../../../Types/Exception/ApiException";
import { RequestOptions } from "../../../Utils/API";
import axios from "axios";

/*
 * A REQUEST THAT NEVER REACHED WHERE IT WAS GOING: NOTHING OF IT WAS SENT,
 * SO IT MAY BE SENT AGAIN (#12947).
 *
 * Node raises a socket error that says which call failed:
 *
 *  - getaddrinfo, for a name that did not resolve (ENOTFOUND, EAI_AGAIN,
 *    EAI_FAIL, EAI_NONAME, EAI_NODATA);
 *  - connect, for a connection that was not opened (ECONNREFUSED, and
 *    EHOSTUNREACH, ENETUNREACH, EADDRNOTAVAIL, ETIMEDOUT when connect()
 *    raised them). For a name with several addresses Node tries each in
 *    turn, and raises an AggregateError of the attempts: never reached only
 *    when none of them was;
 *  - read or write, or nothing at all - a reset (ECONNRESET), a hang-up,
 *    a timeout - once the request may have gone out. Never this.
 *
 * Read from what a request threw: the AxiosError - from the socket error
 * axios keeps as its cause, when it kept one - the APIException Common's
 * API wraps one in, or the socket error itself.
 *
 * Only such a request is sent again: a worker's request to the
 * Notification service (NotificationRequestFailure, NotificationServiceRetry)
 * and the Notification service's own to the providers - Twilio
 * (TwilioHttpClient), Telegram and WhatsApp (getNeverReachedRetryOptions)
 * and a webhook's receiver (WebhookService). A message that may have gone
 * out is never sent twice.
 */

// A name that did not resolve: getaddrinfo's codes. Nothing was sent anywhere.
const NAME_NOT_RESOLVED_CODES: ReadonlyArray<string> = [
  "ENOTFOUND",
  "EAI_AGAIN",
  "EAI_FAIL",
  "EAI_NONAME",
  "EAI_NODATA",
];

/*
 * A connection that was never opened. Refused is always one. The others
 * are only when the error says connect() raised them: a host unreachable,
 * or a timeout, on a connection already open, may come after the request
 * went out.
 */
const CONNECTION_REFUSED_CODE: string = "ECONNREFUSED";

const CONNECT_ONLY_CODES: ReadonlyArray<string> = [
  "EHOSTUNREACH",
  "ENETUNREACH",
  "EADDRNOTAVAIL",
  "ETIMEDOUT",
];

// How far into nested errors (an AggregateError's own) the codes are read.
const MAX_SOCKET_ERROR_DEPTH: number = 3;

/*
 * How often a request to a provider that never reached it is sent again,
 * at most.
 */
export const NEVER_REACHED_MAX_RETRIES: number = 2;

/*
 * A request to a provider is tried again only inside this time from its
 * first try, its waits included: a worker waits 30 seconds for the
 * Notification service to answer (each sender's timeout, and
 * NOTIFICATION_SERVICE_RETRY_BUDGET_IN_MS), and the last try keeps the rest.
 */
export const NEVER_REACHED_RETRY_BUDGET_IN_MS: number = 10 * 1000;

// The wait before the first retry, doubled for the next.
export const NEVER_REACHED_FIRST_WAIT_IN_MS: number = 1000;

// The longest wait between two tries.
export const NEVER_REACHED_MAX_WAIT_IN_MS: number = 2 * 1000;

interface SocketErrorShape {
  code?: unknown;
  syscall?: unknown;
  errors?: unknown;
}

/*
 * The code of a socket error that says the request never left: its name
 * did not resolve, or its connection was not opened. An AggregateError -
 * Node trying each address of a name in turn - only when every address
 * failed so. Null for anything else.
 */
function getSocketErrorNeverReachedCode(
  error: unknown,
  depth: number,
): string | null {
  if (!error || typeof error !== "object" || depth > MAX_SOCKET_ERROR_DEPTH) {
    return null;
  }

  const socketError: SocketErrorShape = error as SocketErrorShape;

  if (Array.isArray(socketError.errors) && socketError.errors.length > 0) {
    let firstCode: string | null = null;

    for (const attempt of socketError.errors) {
      const code: string | null = getSocketErrorNeverReachedCode(
        attempt,
        depth + 1,
      );

      if (!code) {
        return null;
      }

      firstCode = firstCode || code;
    }

    return firstCode;
  }

  const code: string | null =
    typeof socketError.code === "string" ? socketError.code : null;

  if (!code) {
    return null;
  }

  if (
    NAME_NOT_RESOLVED_CODES.includes(code) ||
    code === CONNECTION_REFUSED_CODE
  ) {
    return code;
  }

  if (CONNECT_ONLY_CODES.includes(code) && socketError.syscall === "connect") {
    return code;
  }

  return null;
}

/*
 * The socket error's code - ENOTFOUND, ECONNREFUSED ... - when a request
 * never reached where it was going; null when it may have, or was
 * answered.
 */
export function getNeverReachedCode(error: unknown): string | null {
  const requestError: unknown =
    error instanceof APIException ? error.error : error;

  if (!axios.isAxiosError(requestError)) {
    return getSocketErrorNeverReachedCode(requestError, 0);
  }

  if (requestError.response) {
    return null;
  }

  /*
   * Decided on the socket error when axios kept one: its own code is only
   * the first of an AggregateError's, and it carries no syscall.
   */
  return requestError.cause !== undefined && requestError.cause !== null
    ? getSocketErrorNeverReachedCode(requestError.cause, 0)
    : getSocketErrorNeverReachedCode(requestError, 0);
}

// Whether a request never reached where it was going: nothing of it was sent.
export function isNeverReached(error: unknown): boolean {
  return getNeverReachedCode(error) !== null;
}

/*
 * The wait before retry `retry` (1 for the first): a second, then two.
 */
export function getNeverReachedWaitInMs(retry: number): number {
  return Math.min(
    NEVER_REACHED_MAX_WAIT_IN_MS,
    NEVER_REACHED_FIRST_WAIT_IN_MS * Math.pow(2, Math.max(0, retry - 1)),
  );
}

/*
 * How a request to a provider is tried with Common's API, beside its own
 * timeout (each try's): again only when it never reached the provider, at
 * most NEVER_REACHED_MAX_RETRIES times, inside
 * NEVER_REACHED_RETRY_BUDGET_IN_MS.
 */
export function getNeverReachedRetryOptions(): RequestOptions {
  return {
    retries: NEVER_REACHED_MAX_RETRIES,
    exponentialBackoff: true,
    maxBackoffInMs: NEVER_REACHED_MAX_WAIT_IN_MS,
    totalTimeoutInMs: NEVER_REACHED_RETRY_BUDGET_IN_MS,
    retryOnlyWhen: isNeverReached,
  };
}
