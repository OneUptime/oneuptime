import Redis, { ClientType } from "../../Infrastructure/Redis";
import logger from "../Logger";
import { redactLogString } from "../LogRedaction";
import {
  ScheduledJobOutcome,
  ScheduledJobRunRecord,
  isScheduledJobOutcome,
} from "../../../Types/InstallationHealth/ScheduledJobsHealth";

/*
 * WHEN EACH SCHEDULED JOB LAST RAN, AND HOW IT ENDED (#12929).
 *
 * The only record of a scheduled job's runs used to be an OpenTelemetry
 * metric, kept only where an OTLP exporter is set up: a stock install kept
 * nothing, so nothing could say "this job has not run since Tuesday" or
 * "this job failed its last 40 runs". Now every run, and every run skipped
 * because the previous one was still going, leaves its record here: one
 * small Valkey hash per job, written in one transaction as the run ends
 * (Workers/Utils/Cron). OneUptime Health reads them, every edition
 * (Types/InstallationHealth/ScheduledJobsHealth).
 *
 * A record never fails or slows a run: the run does not wait for it, and
 * one that cannot be written is dropped.
 *
 * A record is kept RECORD_TTL_IN_SECONDS after the job's last run: longer
 * than three intervals of the weekly jobs, so a job that stopped is still
 * named. Since when runs are recorded is kept too (getRecordsSince): a job
 * with no record is judged from then, so after a Valkey restart emptied
 * it - no persistence is the stock default - or on a new install, nothing
 * is said of a job until it had time to run.
 */

const RECORD_KEY_PREFIX: string = "scheduled-job-run:";

const RECORDS_SINCE_KEY: string = "scheduled-job-runs-since";

// Five weeks: more than three intervals of a weekly job.
const RECORD_TTL_IN_SECONDS: number = 35 * 24 * 60 * 60;

// Renewed by every run and every read: only a Valkey nobody used for this long forgets it.
const RECORDS_SINCE_TTL_IN_SECONDS: number = 90 * 24 * 60 * 60;

// The first line of a run's error is kept, at most this long.
const ERROR_MAX_LENGTH: number = 300;

// A run, as it ended.
export interface ScheduledJobRun {
  jobName: string;
  outcome: ScheduledJobOutcome;
  // When the run started, or was skipped.
  startedAt: Date;
  // When it ended: the same as startedAt for a run that was skipped.
  finishedAt: Date;
  // Why it failed or ran past its time limit.
  error?: unknown;
}

// What is read of the records: each job's, and since when runs are recorded (ISO).
export interface ScheduledJobRunsReading {
  records: Map<string, ScheduledJobRunRecord>;
  recordsSince: string;
}

/*
 * The first line of a run's error, with secrets taken out and cut to
 * ERROR_MAX_LENGTH: it is shown on the Health page and printed by the
 * doctor, so it never carries more than a log line would.
 */
export function describeRunError(error: unknown): string {
  let message: string = "";

  if (error instanceof Error) {
    message = error.message || "";
  } else if (typeof error === "string") {
    message = error;
  } else if (error !== undefined && error !== null) {
    try {
      message = JSON.stringify(error) || "";
    } catch {
      message = String(error);
    }
  }

  const firstLine: string =
    message
      .split("\n")
      .map((line: string): string => {
        return line.trim();
      })
      .find((line: string): boolean => {
        return line.length > 0;
      }) ||
    (error instanceof Error && error.name !== "Error" ? error.name : "") ||
    "An error with no message";

  const redacted: string = redactLogString(firstLine);

  return redacted.length > ERROR_MAX_LENGTH
    ? `${redacted.substring(0, ERROR_MAX_LENGTH)}...`
    : redacted;
}

const timeOf: (value: string | undefined) => string | null = (
  value: string | undefined,
): string | null => {
  if (!value) {
    return null;
  }

  const at: number = Date.parse(value);

  return Number.isNaN(at) ? null : new Date(at).toISOString();
};

const countOf: (value: string | undefined) => number = (
  value: string | undefined,
): number => {
  const count: number = Number(value);

  return Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
};

// A record, as Valkey holds it; null for none.
export function toScheduledJobRunRecord(
  hash: Record<string, string> | null | undefined,
): ScheduledJobRunRecord | null {
  if (!hash || typeof hash !== "object" || Object.keys(hash).length === 0) {
    return null;
  }

  const durationMs: number = Number(hash["durationMs"]);

  return {
    attemptedAt: timeOf(hash["attemptedAt"]),
    outcome: isScheduledJobOutcome(hash["outcome"]) ? hash["outcome"] : null,
    startedAt: timeOf(hash["startedAt"]),
    finishedAt: timeOf(hash["finishedAt"]),
    durationMs:
      hash["durationMs"] !== undefined &&
      Number.isFinite(durationMs) &&
      durationMs >= 0
        ? Math.round(durationMs)
        : null,
    succeededAt: timeOf(hash["succeededAt"]),
    failedAt: timeOf(hash["failedAt"]),
    error: hash["error"] ? String(hash["error"]) : null,
    failuresInARow: countOf(hash["failuresInARow"]),
    skipsInARow: countOf(hash["skipsInARow"]),
  };
}

const throwIfAnyCommandFailed: (
  results: Array<[Error | null, unknown]> | null,
) => Array<[Error | null, unknown]> = (
  results: Array<[Error | null, unknown]> | null,
): Array<[Error | null, unknown]> => {
  if (!results) {
    throw new Error("Valkey did not run the commands.");
  }

  for (const [error] of results) {
    if (error) {
      throw error;
    }
  }

  return results;
};

export default class ScheduledJobRuns {
  public static getRecordKey(jobName: string): string {
    return `${RECORD_KEY_PREFIX}${jobName}`;
  }

  public static getRecordsSinceKey(): string {
    return RECORDS_SINCE_KEY;
  }

  /*
   * Records how a run of `jobName` ended. Never throws: a run is never
   * failed by its record, and a Valkey that cannot take it is said at
   * debug only - Valkey's own findings say when it is down.
   */
  public static async record(run: ScheduledJobRun): Promise<void> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return;
    }

    try {
      const key: string = ScheduledJobRuns.getRecordKey(run.jobName);
      const startedAt: string = run.startedAt.toISOString();
      const finishedAt: string = run.finishedAt.toISOString();
      const transaction: ReturnType<ClientType["multi"]> = client.multi();

      transaction.hset(key, {
        attemptedAt: startedAt,
        outcome: run.outcome,
      });

      if (run.outcome === ScheduledJobOutcome.Skipped) {
        transaction.hincrby(key, "skipsInARow", 1);
      } else {
        transaction.hset(key, {
          startedAt: startedAt,
          finishedAt: finishedAt,
          durationMs: String(
            Math.max(0, run.finishedAt.getTime() - run.startedAt.getTime()),
          ),
          skipsInARow: "0",
        });

        if (run.outcome === ScheduledJobOutcome.Success) {
          transaction.hset(key, {
            succeededAt: finishedAt,
            failuresInARow: "0",
          });
        } else {
          transaction.hincrby(key, "failuresInARow", 1);
          transaction.hset(key, {
            failedAt: finishedAt,
            error: describeRunError(run.error),
          });
        }
      }

      transaction.expire(key, RECORD_TTL_IN_SECONDS);

      // Since when runs are recorded: set by the first run there is, renewed by each.
      transaction.set(
        RECORDS_SINCE_KEY,
        finishedAt,
        "EX",
        RECORDS_SINCE_TTL_IN_SECONDS,
        "NX",
      );
      transaction.expire(RECORDS_SINCE_KEY, RECORDS_SINCE_TTL_IN_SECONDS);

      throwIfAnyCommandFailed(await transaction.exec());
    } catch (err) {
      logger.debug(
        `Could not record how a run of the scheduled job ${run.jobName} ended: ${(err as Error)?.message || String(err)}`,
      );
    }
  }

  /*
   * The records of `jobNames`, and since when runs are recorded - now, when
   * nothing said yet: then every job is judged from now. Null when Valkey
   * cannot be read, so the jobs are not counted as checked.
   */
  public static async read(
    jobNames: ReadonlyArray<string>,
    now: Date = new Date(),
  ): Promise<ScheduledJobRunsReading | null> {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return null;
    }

    try {
      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();

      pipeline.set(
        RECORDS_SINCE_KEY,
        now.toISOString(),
        "EX",
        RECORDS_SINCE_TTL_IN_SECONDS,
        "NX",
      );
      pipeline.expire(RECORDS_SINCE_KEY, RECORDS_SINCE_TTL_IN_SECONDS);
      pipeline.get(RECORDS_SINCE_KEY);

      for (const jobName of jobNames) {
        pipeline.hgetall(ScheduledJobRuns.getRecordKey(jobName));
      }

      const results: Array<[Error | null, unknown]> = throwIfAnyCommandFailed(
        await pipeline.exec(),
      );

      const records: Map<string, ScheduledJobRunRecord> = new Map<
        string,
        ScheduledJobRunRecord
      >();

      jobNames.forEach((jobName: string, index: number): void => {
        const record: ScheduledJobRunRecord | null = toScheduledJobRunRecord(
          results[index + 3]?.[1] as Record<string, string> | null,
        );

        if (record) {
          records.set(jobName, record);
        }
      });

      return {
        records,
        recordsSince:
          timeOf(results[2]?.[1] as string | undefined) || now.toISOString(),
      };
    } catch (err) {
      logger.warn(
        `Could not read when the scheduled jobs last ran: ${(err as Error)?.message || String(err)}`,
      );
      return null;
    }
  }
}
