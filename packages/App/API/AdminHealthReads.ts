import logger from "Common/Server/Utils/Logger";
import {
  InstallationHealthCheck,
  InstallationHealthSlowPing,
  InstallationHealthUncheckedFact,
  InstallationHealthUncheckedReason,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { scrubSecretsFromMessage } from "./AdminHealthProbes";

/*
 * HOW /api/admin/health/doctor READS ITS FACTS (#12759).
 *
 * Every reader of getInstallationHealthFacts (AdminHealth.ts) is asked
 * through this. A reader that fails answers its fallback, so one datastore
 * down never hides the rest - and its check is kept as one that could not
 * run, with the first line of why, so no reader of the answer says
 * everything looks right while it did not. A reader whose datastore does
 * not answer is not asked: its check is kept with that datastore. The
 * answer's `unchecked` and `checked` are made from what is kept
 * (InstallationHealthUtil.getAnswer).
 */

// At most this much of why is said: the log has the rest.
const MAX_REASON_LENGTH: number = 300;

/*
 * HOW LONG EACH READ MAY TAKE (#12760).
 *
 * `npm run doctor` waits 10 seconds for the answer, and the Admin
 * Dashboard's card as long as the proxy in front lets it. A datastore that
 * takes connections but does not answer holds a read for as long as its
 * client lets it - ClickHouse's, 58 seconds a query - and the answer came
 * only once every read was done: minutes later, after the doctor had given
 * up and said nothing was wrong. So the datastores' pings come first, each
 * within the ping deadline, then every other read at once, each within the
 * read deadline: the answer comes within the two, well inside those 10
 * seconds. A read past its deadline answers its fallback, and its check is
 * kept as one that could not run; a datastore past its ping's does not
 * answer, and its finding says it was too slow.
 */
export const INSTALLATION_HEALTH_PING_DEADLINE_IN_MS: number = 3 * 1000;
export const INSTALLATION_HEALTH_READ_DEADLINE_IN_MS: number = 6 * 1000;

// A read that did not answer within its deadline: which one, and the seconds it had.
export class InstallationHealthDeadlineError extends Error {
  public readonly seconds: number;

  public constructor(what: string, deadlineInMs: number) {
    const seconds: number = Math.max(1, Math.round(deadlineInMs / 1000));

    super(`${what} did not answer within ${seconds} seconds.`);
    this.name = "InstallationHealthDeadlineError";
    this.seconds = seconds;
  }
}

/*
 * A read, raced against its deadline. The race alone leaves the read
 * running, so the read is handed a signal that aborts at the deadline, for
 * a client that takes one: each ClickHouse query left running holds one of
 * its client's sockets for up to 58 seconds. ClickHouse's ping is a query
 * too (#12767), and takes it.
 */
export async function withDeadline<T>(data: {
  what: string;
  deadlineInMs: number;
  read: (signal: AbortSignal) => Promise<T>;
}): Promise<T> {
  const controller: AbortController = new AbortController();
  let timer: ReturnType<typeof setTimeout> | undefined = undefined;

  try {
    return await Promise.race([
      data.read(controller.signal),
      new Promise<T>(
        (_resolve: (value: T) => void, reject: (error: Error) => void) => {
          timer = setTimeout(() => {
            const error: InstallationHealthDeadlineError =
              new InstallationHealthDeadlineError(data.what, data.deadlineInMs);

            // The race is lost first, so it answers this, not the abort's own error.
            reject(error);
            controller.abort(error);
          }, data.deadlineInMs);
        },
      ),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

// A datastore whose ping failed, and the error it met: why, said by its finding (#12767).
export interface InstallationHealthFailedPing {
  check: InstallationHealthCheck;
  error: unknown;
}

// A datastore a reader needs, and whether it answered.
export interface InstallationHealthDatastore {
  check: InstallationHealthCheck;
  isAnswering: boolean;
}

/*
 * Why, in one line: an error's first line, or a reader's own words, without
 * the secrets a connection string or a header may hold, and cut short.
 */
export const reasonOf: (error: unknown) => string = (
  error: unknown,
): string => {
  const text: string =
    error instanceof Error
      ? error.message || error.name
      : typeof error === "string"
        ? error
        : String(error ?? "");
  const line: string =
    text
      .split(/\r?\n/)
      .map((part: string): string => {
        return part.trim();
      })
      .find((part: string): boolean => {
        return part.length > 0;
      }) || "";
  const scrubbed: string = scrubSecretsFromMessage(line);

  if (!scrubbed) {
    return "no reason was given";
  }

  return scrubbed.length > MAX_REASON_LENGTH
    ? `${scrubbed.slice(0, MAX_REASON_LENGTH - 1)}…`
    : scrubbed;
};

export default class InstallationHealthReads {
  private readonly entries: Array<InstallationHealthUncheckedFact> = [];
  private readonly slowPings: Array<InstallationHealthSlowPing> = [];
  private readonly failedPings: Array<InstallationHealthFailedPing> = [];

  // The checks that could not run, each once, the first said of it.
  public getUnchecked(): Array<InstallationHealthUncheckedFact> {
    return [...this.entries];
  }

  // The datastores that did not answer their ping in time (#12760).
  public getSlowPings(): Array<InstallationHealthSlowPing> {
    return [...this.slowPings];
  }

  // The datastores whose ping failed, each with its error (#12767).
  public getFailedPings(): Array<InstallationHealthFailedPing> {
    return [...this.failedPings];
  }

  /*
   * Whether a datastore answers its ping within the ping deadline (#12760).
   * One that fails does not, and one past the deadline does not either: it
   * is kept as slow, so its finding says it took too long, not that it is
   * down.
   */
  public async ping(data: {
    check: InstallationHealthCheck;
    what: string;
    // Handed a signal that aborts at the deadline, for ClickHouse's query.
    read: (signal: AbortSignal) => Promise<boolean>;
  }): Promise<boolean> {
    try {
      return await withDeadline({
        what: data.what,
        deadlineInMs: INSTALLATION_HEALTH_PING_DEADLINE_IN_MS,
        read: data.read,
      });
    } catch (err) {
      logger.error(`AdminHealth: could not read ${data.what} for the doctor`);
      logger.error(err);

      if (err instanceof InstallationHealthDeadlineError) {
        this.slowPings.push({ check: data.check, seconds: err.seconds });
      }

      this.failedPings.push({ check: data.check, error: err });

      return false;
    }
  }

  /*
   * A reader's answer, or its fallback: when a datastore it needs does not
   * answer, without asking it; when it fails or is past the read deadline
   * (#12760), with why. A reader that is not there - a test leaves it
   * out - is not asked, and nothing is kept.
   */
  public async ask<T>(data: {
    check: InstallationHealthCheck;
    what: string;
    read: ((signal: AbortSignal) => Promise<T>) | undefined;
    fallback: T;
    needs?: Array<InstallationHealthDatastore> | undefined;
  }): Promise<T> {
    if (!data.read) {
      return data.fallback;
    }

    const down: InstallationHealthDatastore | undefined = (
      data.needs || []
    ).find((datastore: InstallationHealthDatastore): boolean => {
      return !datastore.isAnswering;
    });

    if (down) {
      this.notAsked(data.check, down);
      return data.fallback;
    }

    try {
      return await withDeadline({
        what: data.what,
        deadlineInMs: INSTALLATION_HEALTH_READ_DEADLINE_IN_MS,
        read: data.read,
      });
    } catch (err) {
      logger.error(`AdminHealth: could not read ${data.what} for the doctor`);
      logger.error(err);

      if (err instanceof InstallationHealthDeadlineError) {
        this.timedOut(data.check, err.seconds);
      } else {
        this.couldNotRead(data.check, err);
      }

      return data.fallback;
    }
  }

  /*
   * A read that is no check of its own - a fact for a terminal, such as
   * the products switched off - within the read deadline too (#12760): its
   * fallback when it fails or runs out of time, and nothing is kept.
   */
  public async fact<T>(data: {
    what: string;
    read: ((signal: AbortSignal) => Promise<T>) | undefined;
    fallback: T;
  }): Promise<T> {
    if (!data.read) {
      return data.fallback;
    }

    try {
      return await withDeadline({
        what: data.what,
        deadlineInMs: INSTALLATION_HEALTH_READ_DEADLINE_IN_MS,
        read: data.read,
      });
    } catch (err) {
      logger.error(`AdminHealth: could not read ${data.what} for the doctor`);
      logger.error(err);
      return data.fallback;
    }
  }

  // A check, or a part of it, not asked because a datastore it needs does not answer.
  public notAsked(
    check: InstallationHealthCheck,
    datastore: InstallationHealthDatastore,
  ): void {
    this.keep({
      check: check,
      reason: InstallationHealthUncheckedReason.DatastoreDown,
      datastore: datastore.check,
    });
  }

  /*
   * A check, or a part of it, that a reader could not read: an error, or
   * the reader's own words for what it could not read, which it logged.
   */
  public couldNotRead(check: InstallationHealthCheck, error: unknown): void {
    this.keep({
      check: check,
      reason: InstallationHealthUncheckedReason.Failed,
      error: reasonOf(error),
    });
  }

  // A check whose read did not answer within its deadline (#12760).
  public timedOut(check: InstallationHealthCheck, seconds: number): void {
    this.keep({
      check: check,
      reason: InstallationHealthUncheckedReason.TimedOut,
      seconds: seconds,
    });
  }

  // ClickHouse's disks, read on the replicas that answered but not on these.
  public replicasDidNotAnswer(
    check: InstallationHealthCheck,
    replicas: Array<string>,
  ): void {
    this.keep({
      check: check,
      reason: InstallationHealthUncheckedReason.ReplicasUnanswered,
      replicas: replicas,
    });
  }

  private keep(entry: InstallationHealthUncheckedFact): void {
    if (
      !this.entries.some((kept: InstallationHealthUncheckedFact): boolean => {
        return kept.check === entry.check;
      })
    ) {
      this.entries.push(entry);
    }
  }
}
