import logger from "Common/Server/Utils/Logger";
import {
  InstallationHealthCheck,
  InstallationHealthUncheckedFact,
  InstallationHealthUncheckedReason,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { scrubSecretsFromText } from "./AdminHealthProbes";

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
  const scrubbed: string = scrubSecretsFromText(line);

  if (!scrubbed) {
    return "no reason was given";
  }

  return scrubbed.length > MAX_REASON_LENGTH
    ? `${scrubbed.slice(0, MAX_REASON_LENGTH - 1)}…`
    : scrubbed;
};

export default class InstallationHealthReads {
  private readonly entries: Array<InstallationHealthUncheckedFact> = [];

  // The checks that could not run, each once, the first said of it.
  public getUnchecked(): Array<InstallationHealthUncheckedFact> {
    return [...this.entries];
  }

  /*
   * A reader's answer, or its fallback: when a datastore it needs does not
   * answer, without asking it; when it fails, with why. A reader that is
   * not there - a test leaves it out - is not asked, and nothing is kept.
   */
  public async ask<T>(data: {
    check: InstallationHealthCheck;
    what: string;
    read: (() => Promise<T>) | undefined;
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
      return await data.read();
    } catch (err) {
      logger.error(`AdminHealth: could not read ${data.what} for the doctor`);
      logger.error(err);
      this.couldNotRead(data.check, err);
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
