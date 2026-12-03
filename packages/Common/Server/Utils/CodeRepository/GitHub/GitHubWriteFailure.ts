import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import Headers from "../../../../Types/API/Headers";
import OneUptimeDate from "../../../../Types/Date";
import { GitHubInstallationNotFoundError } from "./GitHub";

/*
 * What a write GitHub did not take means for writing it again (#12613):
 * whether GitHub refuses the same write every time, what it said, and the
 * earliest it asked to be tried again.
 */
export interface GitHubWriteFailureVerdict {
  // GitHub refuses this write for good: trying it again cannot change that.
  isPermanent: boolean;
  // What GitHub answered, or what failed on the way, for a log line.
  reason: string;
  // The earliest GitHub asked to be tried again, when it asked (a rate limit).
  retryNotBefore?: Date | undefined;
}

/*
 * The longest a rate limit's reset holds a retry back. GitHub's primary
 * limit resets within the hour; a header naming a later time is not
 * believed past this.
 */
const LONGEST_RATE_LIMIT_WAIT_IN_MINUTES: number = 60;

/*
 * A 403 GitHub explains as lasting: the repository archived (read-only), the
 * conversation locked, or the App without the permission the write needs
 * ("Resource not accessible by integration"). A 403 that says none of these
 * - a rate limit above all - is tried again.
 */
const LASTING_FORBIDDEN: RegExp =
  /archived|locked|not accessible by integration/i;

/*
 * A 422 at the installation token: the App was never granted a permission
 * the write asks for ("The permissions requested are not granted to this
 * installation"). Any other 422 is tried again: GitHub also answers 422 when
 * an endpoint has been spammed, which passes.
 */
const PERMISSION_NOT_GRANTED: RegExp = /not granted/i;

const RATE_LIMITED: RegExp = /rate limit/i;

const WHOLE_SECONDS: RegExp = /^\d+$/;

export default class GitHubWriteFailure {
  /*
   * Lasting: a 404 (the issue, the pull request or the repository is gone,
   * or out of the App's reach), a 410 (deleted, or the repository's issues
   * turned off), a 403 GitHub explains as lasting, a permission the App was
   * never granted, an installation uninstalled from GitHub. Anything else -
   * a 5xx, a rate limit, a network failure, an expired token - may pass.
   */
  public static judge(error: unknown, now: Date): GitHubWriteFailureVerdict {
    if (error instanceof GitHubInstallationNotFoundError) {
      return {
        isPermanent: true,
        reason: "the GitHub App installation was uninstalled from GitHub",
      };
    }

    if (!(error instanceof HTTPErrorResponse)) {
      return {
        isPermanent: false,
        reason: error instanceof Error ? error.message : String(error),
      };
    }

    const status: number = error.statusCode;
    const message: string = error.message;
    const reason: string = message
      ? `GitHub answered ${status}: ${message}`
      : `GitHub answered ${status}`;
    const retryNotBefore: Date | undefined =
      GitHubWriteFailure.readRetryNotBefore(error.headers, now);

    const isRateLimited: boolean =
      status === 429 ||
      (status === 403 &&
        (retryNotBefore !== undefined || RATE_LIMITED.test(message)));

    if (isRateLimited) {
      return { isPermanent: false, reason, retryNotBefore };
    }

    const isPermanent: boolean =
      status === 404 ||
      status === 410 ||
      (status === 403 && LASTING_FORBIDDEN.test(message)) ||
      (status === 422 && PERMISSION_NOT_GRANTED.test(message));

    return { isPermanent, reason, retryNotBefore };
  }

  /*
   * The time GitHub asked to be tried again after: Retry-After (seconds, or
   * an HTTP date), or, with no request left in the window, the window's
   * reset (X-RateLimit-Reset, seconds since the epoch). Never more than
   * LONGEST_RATE_LIMIT_WAIT_IN_MINUTES ahead, and nothing for a time already
   * past.
   */
  public static readRetryNotBefore(
    headers: Headers | undefined,
    now: Date,
  ): Date | undefined {
    const retryAfter: string | undefined = GitHubWriteFailure.header(
      headers,
      "retry-after",
    );
    let asked: Date | undefined = undefined;

    if (retryAfter && WHOLE_SECONDS.test(retryAfter)) {
      asked = OneUptimeDate.addRemoveSeconds(now, Number(retryAfter));
    } else if (retryAfter && !isNaN(Date.parse(retryAfter))) {
      asked = new Date(Date.parse(retryAfter));
    } else if (
      GitHubWriteFailure.header(headers, "x-ratelimit-remaining") === "0"
    ) {
      const reset: string | undefined = GitHubWriteFailure.header(
        headers,
        "x-ratelimit-reset",
      );

      if (reset && WHOLE_SECONDS.test(reset)) {
        asked = OneUptimeDate.fromUnixTimestamp(Number(reset));
      }
    }

    if (!asked || asked.getTime() <= now.getTime()) {
      return undefined;
    }

    const latest: Date = OneUptimeDate.addRemoveMinutes(
      now,
      LONGEST_RATE_LIMIT_WAIT_IN_MINUTES,
    );

    return asked.getTime() > latest.getTime() ? latest : asked;
  }

  // A response header by name, whatever its case.
  private static header(
    headers: Headers | undefined,
    name: string,
  ): string | undefined {
    for (const [key, value] of Object.entries(headers || {})) {
      if (key.toLowerCase() === name && typeof value === "string") {
        return value.trim();
      }
    }

    return undefined;
  }
}
