import WorkflowLog from "Common/Models/DatabaseModels/WorkflowLog";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import WorkflowLogService from "Common/Server/Services/WorkflowLogService";
import { RunArgumentsKeptOn } from "Common/Server/Types/Workflow/Workflow";
import logger from "Common/Server/Utils/Logger";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { readTriggerValues } from "Common/Types/Workflow/WorkflowRunAgain";

/*
 * WHAT A RUN STARTS WITH, KEPT OUT OF ITS QUEUE JOB WHEN IT IS LARGE (#12155).
 *
 * A run's job in the Workflow queue carried what its trigger started with: a
 * webhook's whole body (up to 50 MB) with its headers and query, a record, an
 * email. Valkey kept each finished job, payload and all, and Valkey refuses
 * every write once it is full: queue adds and cron locks, and so paging,
 * across the instance.
 *
 * Now a job carries a run's values only up to 256 KB of JSON. Above that it
 * carries none and says where they are:
 *
 *   - on the run's log row, when the row kept them so the run can be run
 *     again (WorkflowLog.triggerValues, up to 1 MB, encrypted at rest:
 *     WorkflowRunAgain). They are in Postgres already, so nothing more is
 *     written;
 *   - otherwise in Valkey, under the run's log id, until the run has run
 *     (the worker deletes them then, Services/RunWorkflowJob), and for 7
 *     days at most, so a run that never runs does not keep them.
 *
 * The runner reads them back before its first step (RunWorkflow). A run whose
 * values can no longer be read stops there, with the reason in its log.
 *
 * Servers of the release before read a run's values from its job alone, and
 * would run such a job with none. So every job carries its values until a
 * day after a server of this release first queued a large run: long past any
 * rolling upgrade, the day CredentialsAtRest waits too. Keeping them out never
 * stands in the way of a run: when Valkey cannot say, or cannot take them,
 * the job carries them as before.
 */

// The most of a run's values a job carries, in bytes of JSON.
export const MAX_RUN_ARGUMENTS_BYTES_IN_JOB: number = 256 * 1024;

export const RUN_ARGUMENTS_NAMESPACE: string = "workflow-run-arguments";

// How long values kept in Valkey wait for their run.
export const RUN_ARGUMENTS_TTL_SECONDS: number = 7 * 24 * 60 * 60;

/*
 * When a server of this release first queued a large run (milliseconds since
 * the epoch, as text), and how long after that a job may leave its values out.
 */
export const RUN_ARGUMENTS_KEPT_OUT_SINCE_KEY: string = "kept-out-since";
export const RUN_ARGUMENTS_KEPT_OUT_AFTER_MS: number = 24 * 60 * 60 * 1000;
const RUN_ARGUMENTS_KEPT_OUT_SINCE_TTL_SECONDS: number = 365 * 24 * 60 * 60;

// How long a server goes by what it last read of that mark.
const KEPT_OUT_SINCE_RECHECK_MS: number = 5 * 60 * 1000;

export const RUN_ARGUMENTS_NOT_KEPT_MESSAGE: string =
  "This run could not start: what its trigger started with was too large to carry in the queue, and it was no longer kept when the run started.";

export interface RunArgumentsForJob {
  // What the job carries as the run's values: all of them, or none.
  returnValues: JSONObject;
  // Where the values are when the job carries none.
  keptOn?: RunArgumentsKeptOn | undefined;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export default class WorkflowRunArguments {
  // What this server last read of the mark, and when.
  private static keptOutAllowed: boolean = false;
  private static keptOutCheckedAtMs: number | null = null;

  /*
   * What a run's job carries of its values, and where the rest is. Called
   * once the run's log row is written, with what the row kept of them.
   */
  public static async keepForJob(data: {
    workflowLogId: ObjectID;
    returnValues: JSONObject;
    // What the run's log row kept of them (WorkflowLog.triggerValues), if it kept them.
    keptOnRunLog: string | undefined;
  }): Promise<RunArgumentsForJob> {
    const inJob: RunArgumentsForJob = { returnValues: data.returnValues };

    let text: string | undefined = data.keptOnRunLog;

    if (text === undefined) {
      try {
        text = JSON.stringify(data.returnValues || {});
      } catch {
        // The queue says why it cannot take them, as it did.
        return inJob;
      }
    }

    const bytes: number = Buffer.byteLength(text, "utf8");

    if (bytes <= MAX_RUN_ARGUMENTS_BYTES_IN_JOB) {
      return inJob;
    }

    if (!(await WorkflowRunArguments.mayKeepOutOfJob())) {
      return inJob;
    }

    if (data.keptOnRunLog !== undefined) {
      return { returnValues: {}, keptOn: RunArgumentsKeptOn.RunLog };
    }

    try {
      await GlobalCache.setString(
        RUN_ARGUMENTS_NAMESPACE,
        data.workflowLogId.toString(),
        text,
        { expiresInSeconds: RUN_ARGUMENTS_TTL_SECONDS },
      );
    } catch (error: unknown) {
      logger.warn(
        `Workflow run ${data.workflowLogId.toString()}: its trigger's values (${bytes} bytes) could not be kept in Valkey, so its queue job carries them: ${errorMessage(error)}`,
      );
      return inJob;
    }

    return { returnValues: {}, keptOn: RunArgumentsKeptOn.Valkey };
  }

  /*
   * What a run whose job carries none of its values started with. Throws,
   * with the reason a run's log gives, when they can no longer be read.
   */
  public static async read(data: {
    workflowLogId: ObjectID | null;
    keptOn: RunArgumentsKeptOn;
  }): Promise<JSONObject> {
    if (!data.workflowLogId) {
      throw new BadDataException(RUN_ARGUMENTS_NOT_KEPT_MESSAGE);
    }

    let text: string | null | undefined = null;

    if (data.keptOn === RunArgumentsKeptOn.RunLog) {
      const runLog: WorkflowLog | null = await WorkflowLogService.findOneById({
        id: data.workflowLogId,
        select: {
          triggerValues: true,
        },
        props: {
          isRoot: true,
        },
      });

      text = runLog?.triggerValues;
    } else {
      text = await GlobalCache.getString(
        RUN_ARGUMENTS_NAMESPACE,
        data.workflowLogId.toString(),
      );
    }

    const values: JSONObject | null = readTriggerValues(text);

    if (!values) {
      throw new BadDataException(RUN_ARGUMENTS_NOT_KEPT_MESSAGE);
    }

    return values;
  }

  /*
   * Once a run has run, the values kept in Valkey for it are no longer
   * needed: deleted. Never throws; the TTL deletes what this cannot.
   */
  public static async forget(data: {
    workflowLogId: ObjectID | null;
    argumentsKeptOn?: RunArgumentsKeptOn | undefined;
  }): Promise<void> {
    if (
      data.argumentsKeptOn !== RunArgumentsKeptOn.Valkey ||
      !data.workflowLogId
    ) {
      return;
    }

    try {
      await GlobalCache.deleteKey(
        RUN_ARGUMENTS_NAMESPACE,
        data.workflowLogId.toString(),
      );
    } catch (error: unknown) {
      logger.warn(
        `Workflow run ${data.workflowLogId.toString()}: the trigger's values kept for it could not be deleted, and expire in at most 7 days: ${errorMessage(error)}`,
      );
    }
  }

  /*
   * Whether a job may leave its values out: a day after a server of this
   * release first queued a large run. Marks that time when nothing has.
   */
  public static async mayKeepOutOfJob(): Promise<boolean> {
    const now: number = Date.now();

    if (
      WorkflowRunArguments.keptOutAllowed ||
      (WorkflowRunArguments.keptOutCheckedAtMs !== null &&
        now - WorkflowRunArguments.keptOutCheckedAtMs <
          KEPT_OUT_SINCE_RECHECK_MS)
    ) {
      return WorkflowRunArguments.keptOutAllowed;
    }

    try {
      let since: string | null = await GlobalCache.getString(
        RUN_ARGUMENTS_NAMESPACE,
        RUN_ARGUMENTS_KEPT_OUT_SINCE_KEY,
      );

      if (!since) {
        await GlobalCache.setStringIfNotExists(
          RUN_ARGUMENTS_NAMESPACE,
          RUN_ARGUMENTS_KEPT_OUT_SINCE_KEY,
          String(now),
          { expiresInSeconds: RUN_ARGUMENTS_KEPT_OUT_SINCE_TTL_SECONDS },
        );
        since = String(now);
      }

      const sinceMs: number = Number(since);

      WorkflowRunArguments.keptOutAllowed =
        Number.isFinite(sinceMs) &&
        now - sinceMs >= RUN_ARGUMENTS_KEPT_OUT_AFTER_MS;
    } catch (error: unknown) {
      logger.debug(
        `Workflow runs: whether a job may leave its trigger's values out could not be read, so it carries them: ${errorMessage(error)}`,
      );
      WorkflowRunArguments.keptOutAllowed = false;
    }

    WorkflowRunArguments.keptOutCheckedAtMs = now;

    return WorkflowRunArguments.keptOutAllowed;
  }

  // For tests: forget what this server last read of the mark.
  public static resetKeptOutCheck(): void {
    WorkflowRunArguments.keptOutAllowed = false;
    WorkflowRunArguments.keptOutCheckedAtMs = null;
  }
}
