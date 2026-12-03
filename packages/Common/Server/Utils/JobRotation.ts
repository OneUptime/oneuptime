import GlobalCache from "../Infrastructure/GlobalCache";
import JobDeadline from "./JobDeadline";
import logger from "./Logger";

/*
 * A SCHEDULED JOB THAT GOES THROUGH EVERY TENANT, AND STOPS AT ITS DEADLINE.
 *
 * Some jobs work through every project, cloud, budget or purchase there is,
 * one after another, so the more there are the longer they take. Such a job
 * used to go on past its time limit: the limit marked the run failed and
 * gave its lock back (CronLock) while the work went on, and the next run
 * started beside it. On a large server that is two or three copies of the
 * same ClickHouse scans and HTTP calls, just when the server is slow
 * (#12154).
 *
 * So the job is handed its deadline (JobDeadline) and starts no item once
 * it has passed. The item in flight is finished, and what was done is kept.
 *
 * Stopping is only fair if the next run carries on where this one stopped:
 * a run that started from the top every time would reach the same first
 * items every time, and never the last. So the items are visited in the
 * order of their keys, from just after the item the last run started last,
 * round to the first and on (orderForRotation). That key is kept in Valkey
 * for each job, and moved before an item's work: an item that brings the
 * worker down is passed over by the next run, not tried first for ever.
 * Without Valkey every run starts from the top, as it did before.
 */

export const JOB_ROTATION_CURSOR_NAMESPACE: string = "job-rotation-cursor";

/*
 * Longer than any job's period: a job whose cursor ran out starts from the
 * top, which costs nothing but the order.
 */
export const JOB_ROTATION_CURSOR_TTL_SECONDS: number = 30 * 24 * 60 * 60;

export interface JobRotationResult {
  // The items there were to visit, each key once.
  total: number;
  // The items whose work was started.
  started: number;
  // The items whose work threw (JobRotation.forEach).
  failed: number;
  // Whether the deadline stopped the run before its last item.
  stoppedAtDeadline: boolean;
}

export interface JobRotationEntry<TItem> {
  key: string;
  item: TItem;
}

/*
 * A scheduled job's run, handed to a loop the job calls: the job's name,
 * which is where the loop keeps its place, and the run's deadline. A loop
 * called without one (from a test, say) goes through its items in the order
 * given, to the last, and keeps no place.
 */
export interface JobRun {
  jobName: string;
  deadline: JobDeadline;
}

export type JobRotationKeyFunction<TItem> = (
  item: TItem,
) => string | null | undefined;

function compareKeys(a: string, b: string): number {
  if (a < b) {
    return -1;
  }

  return a > b ? 1 : 0;
}

/*
 * The items with their keys, in the order given: each key once, for the
 * first item with it; an item with no key is left out.
 */
export function keyedEntries<TItem>(data: {
  items: ReadonlyArray<TItem>;
  getKey: JobRotationKeyFunction<TItem>;
}): Array<JobRotationEntry<TItem>> {
  const byKey: Map<string, TItem> = new Map<string, TItem>();

  for (const item of data.items) {
    const key: string | null | undefined = data.getKey(item);

    if (!key || byKey.has(key)) {
      continue;
    }

    byKey.set(key, item);
  }

  return Array.from(byKey.entries()).map(
    ([key, item]: [string, TItem]): JobRotationEntry<TItem> => {
      return { key: key, item: item };
    },
  );
}

/*
 * The order a run visits the items in: by key, from the first key after
 * `startAfter` to the last, then from the first. Each key once, for the
 * first item with it; an item with no key is left out.
 */
export function orderForRotation<TItem>(data: {
  items: ReadonlyArray<TItem>;
  getKey: JobRotationKeyFunction<TItem>;
  startAfter: string | null;
}): Array<JobRotationEntry<TItem>> {
  const sorted: Array<JobRotationEntry<TItem>> = keyedEntries({
    items: data.items,
    getKey: data.getKey,
  }).sort((a: JobRotationEntry<TItem>, b: JobRotationEntry<TItem>): number => {
    return compareKeys(a.key, b.key);
  });

  const startAfter: string | null = data.startAfter;

  if (!startAfter) {
    return sorted;
  }

  const start: number = sorted.findIndex(
    (entry: JobRotationEntry<TItem>): boolean => {
      return entry.key > startAfter;
    },
  );

  // Every key is after it (0), or none is (-1): from the top.
  if (start <= 0) {
    return sorted;
  }

  return [...sorted.slice(start), ...sorted.slice(0, start)];
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/*
 * One run's way through its items: `items` in the order to visit them, and
 * begin(item) before each item's work, which says whether to start it.
 */
export class JobRotationRun<TItem> {
  public readonly items: ReadonlyArray<TItem>;

  private readonly jobName: string;

  private readonly deadline: JobDeadline | undefined;

  // Whether the run keeps its place for the next (JobRotation.start).
  private readonly keepPlace: boolean;

  private readonly keyOf: Map<TItem, string> = new Map<TItem, string>();

  private started: number = 0;

  private stoppedAtDeadline: boolean = false;

  private cursorSaveFailed: boolean = false;

  public constructor(data: {
    jobName: string;
    entries: Array<JobRotationEntry<TItem>>;
    deadline?: JobDeadline | undefined;
    keepPlace?: boolean | undefined;
  }) {
    this.jobName = data.jobName;
    this.deadline = data.deadline;
    this.keepPlace = data.keepPlace !== false;
    this.items = data.entries.map((entry: JobRotationEntry<TItem>): TItem => {
      this.keyOf.set(entry.item, entry.key);
      return entry.item;
    });
  }

  /*
   * Before an item's work (an item of `items`). False once the deadline has
   * passed: start no more. Otherwise the cursor is moved to the item and it
   * is counted.
   */
  public async begin(item: TItem): Promise<boolean> {
    if (this.deadline?.hasPassed()) {
      this.stoppedAtDeadline = true;
      return false;
    }

    const key: string | undefined = this.keyOf.get(item);

    if (key && this.keepPlace) {
      try {
        await JobRotation.saveCursor(this.jobName, key);
      } catch (error) {
        // Once a run: the items are worked through all the same.
        if (!this.cursorSaveFailed) {
          logger.warn(
            `${this.jobName}: where this run is could not be kept, so the next run may start from the top: ${errorMessage(error)}`,
          );
        }

        this.cursorSaveFailed = true;
      }
    }

    this.started++;

    return true;
  }

  // After the last item, or the first not started: how far the run went.
  public finish(failed: number = 0): JobRotationResult {
    const result: JobRotationResult = {
      total: this.items.length,
      started: this.started,
      failed: failed,
      stoppedAtDeadline: this.stoppedAtDeadline,
    };

    if (result.stoppedAtDeadline) {
      logger.warn(
        `${this.jobName}: started ${result.started} of ${result.total} before its deadline passed; its next run carries on with the rest.`,
      );
    }

    return result;
  }
}

export default class JobRotation {
  // Where the job's last run was: the key of the item it started last.
  public static async readCursor(jobName: string): Promise<string | null> {
    try {
      return await GlobalCache.getString(
        JOB_ROTATION_CURSOR_NAMESPACE,
        jobName,
      );
    } catch (error) {
      logger.warn(
        `${jobName}: where its last run stopped could not be read, so this run starts from the top: ${errorMessage(error)}`,
      );
      return null;
    }
  }

  public static async saveCursor(jobName: string, key: string): Promise<void> {
    await GlobalCache.setString(JOB_ROTATION_CURSOR_NAMESPACE, jobName, key, {
      expiresInSeconds: JOB_ROTATION_CURSOR_TTL_SECONDS,
    });
  }

  /*
   * A run's way through `items`, from where the job's last run was. For a
   * loop of its own: call begin(item) before each item and stop at false,
   * then finish().
   *
   * keepPlace false (for a loop called without a job's run, JobRun): the
   * items in the order given, and no place read or kept.
   */
  public static async start<TItem>(data: {
    jobName: string;
    items: ReadonlyArray<TItem>;
    getKey: JobRotationKeyFunction<TItem>;
    deadline?: JobDeadline | undefined;
    keepPlace?: boolean | undefined;
  }): Promise<JobRotationRun<TItem>> {
    const keepPlace: boolean = data.keepPlace !== false;

    return new JobRotationRun<TItem>({
      jobName: data.jobName,
      entries: keepPlace
        ? orderForRotation({
            items: data.items,
            getKey: data.getKey,
            // Nothing to visit, nothing to read.
            startAfter:
              data.items.length > 0
                ? await JobRotation.readCursor(data.jobName)
                : null,
          })
        : keyedEntries({ items: data.items, getKey: data.getKey }),
      deadline: data.deadline,
      keepPlace: keepPlace,
    });
  }

  /*
   * Runs `work` for each item in turn, from where the job's last run was,
   * until the deadline passes. One item's failure is logged (or handed to
   * onError) and never stops the others.
   */
  public static async forEach<TItem>(data: {
    jobName: string;
    items: ReadonlyArray<TItem>;
    getKey: JobRotationKeyFunction<TItem>;
    deadline?: JobDeadline | undefined;
    keepPlace?: boolean | undefined;
    work: (item: TItem) => Promise<void>;
    onError?: ((item: TItem, error: unknown) => void) | undefined;
  }): Promise<JobRotationResult> {
    const run: JobRotationRun<TItem> = await JobRotation.start({
      jobName: data.jobName,
      items: data.items,
      getKey: data.getKey,
      deadline: data.deadline,
      keepPlace: data.keepPlace,
    });

    let failed: number = 0;

    for (const item of run.items) {
      if (!(await run.begin(item))) {
        break;
      }

      try {
        await data.work(item);
      } catch (error) {
        failed++;

        if (data.onError) {
          data.onError(item, error);
        } else {
          logger.error(`${data.jobName}: ${errorMessage(error)}`);
        }
      }
    }

    return run.finish(failed);
  }
}
