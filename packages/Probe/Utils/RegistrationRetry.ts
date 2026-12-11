import RetryAfter from "Common/Utils/RetryAfter";

/*
 * HOW A PROBE THAT CANNOT REGISTER KEEPS TRYING, AND WHEN IT STOPS (#12959).
 *
 * A probe tried to register 10 times, 30 seconds apart, then exited. One
 * started while OneUptime was being upgraded, or could not be reached for
 * more than about five minutes, stopped for good unless something started it
 * again - and the command the dashboard printed gave it no restart policy.
 *
 * Now a failed attempt is one of two things:
 *
 *   - A refusal: OneUptime answered, and no retry changes its answer. It
 *     answers a wrong ID or key, a registration key that does not match and
 *     registration turned off with 400, and 401 and 403 refuse a request
 *     outright. The probe logs OneUptime's words and stops, as it does for a
 *     key that is not set: only whoever runs it can fix what they name. A
 *     restart policy starts it again, to the same answer, until they do.
 *   - Anything else: no answer at all (a name that does not resolve, a
 *     connection refused or dropped, a timeout), a server error, a proxy's
 *     answer while OneUptime restarts, or a busy one (429). The probe tries
 *     again 30 seconds after the first failure, twice as long after each
 *     failure after that, and every 5 minutes from then on, for as long as
 *     it takes; a busy answer's Retry-After is waited out when it asks for
 *     longer. Each failure is logged at error, with the status or the cause
 *     and when the next attempt is. Meanwhile /status/ready says the probe
 *     is not registered yet (ProbeReadiness).
 *
 * A key the repository ships is refused before anything is sent
 * (Register.getShippedKeyRefusal), and never reaches here.
 */

// The wait after the first failed attempt.
export const REGISTRATION_FIRST_RETRY_WAIT_MS: number = 30 * 1000;

/*
 * Transient startup registration retries log at WARN for these initial
 * attempts (30 s + 60 s = first 90 s of startup while OneUptime starts or
 * migrates) before escalating to ERROR, so routine container recreations and
 * host reboots do not trigger false ERROR log alerts. Refusals (400/401/403)
 * still log at ERROR immediately and stop the probe.
 */
export const REGISTRATION_STARTUP_WARN_ATTEMPTS: number = 2;

// The longest wait between two attempts: the wait doubles up to it.
export const REGISTRATION_MAX_RETRY_WAIT_MS: number = 5 * 60 * 1000;

/*
 * The longest a busy answer's Retry-After holds the next attempt back.
 * OneUptime's wrong-key limit counts in windows of 15 minutes
 * (WrongComponentKeyLimit), and a proxy's hour should not stall the probe.
 */
export const REGISTRATION_MAX_RETRY_AFTER_MS: number = 15 * 60 * 1000;

/*
 * The answers that refuse this probe in a way no retry changes: what
 * OneUptime answers a wrong ID or key (ProbeConnectionRefusals), and a
 * request refused outright.
 */
export const REGISTRATION_REFUSAL_STATUS_CODES: ReadonlyArray<number> = [
  400, 401, 403,
];

// The busy answer, whose Retry-After says when to ask again.
const BUSY_STATUS_CODE: number = 429;

/*
 * OneUptime's answer to an attempt to register that did not succeed: its
 * status, its headers (a busy answer's Retry-After) and its words.
 */
export class ProbeRegistrationAnswerError extends Error {
  public readonly statusCode: number;
  public readonly headers: unknown;
  // What OneUptime said, or "" when it said nothing that reads as words.
  public readonly serverMessage: string;

  public constructor(data: {
    statusCode: number;
    headers?: unknown;
    serverMessage: string;
    message: string;
  }) {
    super(data.message);
    this.name = "ProbeRegistrationAnswerError";
    this.statusCode = data.statusCode;
    this.headers = data.headers;
    this.serverMessage = data.serverMessage;
  }
}

// A refusal no retry changes: the probe says it and stops.
export class ProbeRegistrationRefusedError extends Error {
  public readonly statusCode: number;

  public constructor(data: { statusCode: number; message: string }) {
    super(data.message);
    this.name = "ProbeRegistrationRefusedError";
    this.statusCode = data.statusCode;
  }
}

export default class RegistrationRetry {
  /*
   * The refusal a failed attempt is, or null when a later attempt may
   * succeed.
   */
  public static getRefusal(
    error: unknown,
  ): ProbeRegistrationRefusedError | null {
    if (
      !(error instanceof ProbeRegistrationAnswerError) ||
      !REGISTRATION_REFUSAL_STATUS_CODES.includes(error.statusCode)
    ) {
      return null;
    }

    const said: string = error.serverMessage.trim()
      ? `OneUptime answered (HTTP ${error.statusCode}): ${error.serverMessage.trim()}`
      : `OneUptime answered HTTP ${error.statusCode} without saying why; a proxy between this probe and OneUptime may have answered instead`;

    return new ProbeRegistrationRefusedError({
      statusCode: error.statusCode,
      message: `This probe stops: OneUptime refused its registration, and trying again would not change that. ${said}`,
    });
  }

  /*
   * How long to wait before the next attempt, after `failedAttempts` in a
   * row: 30 seconds, then twice as long after each failure, to 5 minutes. A
   * busy answer waits its Retry-After instead, when that is longer (to 15
   * minutes at most).
   */
  public static getWaitMs(data: {
    failedAttempts: number;
    error: unknown;
  }): number {
    const doublings: number = Math.max(0, Math.floor(data.failedAttempts) - 1);
    const backOffMs: number = Math.min(
      REGISTRATION_FIRST_RETRY_WAIT_MS * Math.pow(2, Math.min(doublings, 30)),
      REGISTRATION_MAX_RETRY_WAIT_MS,
    );

    const askedMs: number | undefined =
      data.error instanceof ProbeRegistrationAnswerError &&
      data.error.statusCode === BUSY_STATUS_CODE
        ? RetryAfter.msFromHeaders(data.error.headers, {
            maxMs: REGISTRATION_MAX_RETRY_AFTER_MS,
          })
        : undefined;

    return Math.max(backOffMs, askedMs || 0);
  }

  // What went wrong with an attempt, for the log.
  public static describeFailure(error: unknown): string {
    if (error instanceof ProbeRegistrationAnswerError) {
      const said: string = error.serverMessage.trim();

      return said
        ? `OneUptime answered HTTP ${error.statusCode}: ${said}`
        : `OneUptime answered HTTP ${error.statusCode}`;
    }

    if (error instanceof Error) {
      return error.message || error.name;
    }

    return String(error);
  }

  // Whether a retriable registration failure has persisted past the startup grace window.
  public static shouldLogAsError(failedAttempts: number): boolean {
    return failedAttempts > REGISTRATION_STARTUP_WARN_ATTEMPTS;
  }

  // The line a failed attempt is logged with (at WARN during initial startup, then ERROR).
  public static describeRetry(data: {
    failedAttempts: number;
    error: unknown;
    waitMs: number;
    // Where the probe registers: its ingest URL.
    url: string;
  }): string {
    return `Failed to register probe with OneUptime at ${data.url} (attempt ${data.failedAttempts}): ${RegistrationRetry.describeFailure(
      data.error,
    )}. Trying again in ${RegistrationRetry.describeWait(
      data.waitMs,
    )}: the probe keeps trying until OneUptime answers, and /status/ready says it is not registered until then.`;
  }

  // A wait, in the words of the log: "30 seconds", "2 minutes".
  public static describeWait(waitMs: number): string {
    const seconds: number = Math.max(1, Math.ceil(waitMs / 1000));

    if (seconds % 60 !== 0) {
      return `${seconds} ${seconds === 1 ? "second" : "seconds"}`;
    }

    const minutes: number = seconds / 60;

    return `${minutes} ${minutes === 1 ? "minute" : "minutes"}`;
  }
}
