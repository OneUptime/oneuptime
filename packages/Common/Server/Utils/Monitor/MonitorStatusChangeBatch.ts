import { AsyncLocalStorage } from "async_hooks";
import ObjectID from "../../../Types/ObjectID";
import logger from "../Logger";
import { MonitorStatusChangeText } from "./MonitorStatusChangeMessage";

/*
 * STATUS CHANGES MADE TOGETHER ARE FOLLOWED UP TOGETHER (#12330).
 *
 * One change can move many monitors: a maintenance event starting puts each
 * of its monitors in its status, an incident declared on them puts each in
 * the incident's, and the end of either gives each back. Two things follow
 * every status change (MonitorStatusTimelineService.create): its network
 * devices are stamped and their sites rolled up again
 * (NetworkSiteService.onMonitorStatusChanged), and it is posted to every
 * Slack, Microsoft Teams and Mattermost channel its rules name. Followed up
 * one at a time, as each was made, a maintenance event on 2,000 monitors
 * rolled their sites up 2,000 times, and a channel that hears of every
 * monitor heard 2,000 messages - at Slack's one a second, while the
 * maintenance or the incident waited for each of them.
 *
 * A status change made inside `run` still files its feed item as it is
 * made. What follows it waits here and is followed up with the others once
 * `run` is done (MonitorStatusTimelineService.followUpTogether): each
 * status's monitors bridged at once, and each channel told once of every
 * monitor it would have heard of.
 *
 * A status change finds its batch through the code it runs in
 * (AsyncLocalStorage), as one finds its evaluation
 * (MonitorStatusChangeFollowUp.runInEvaluation), so one made deep inside -
 * a monitor given back to the status other incidents hold it in - joins it
 * too. Once done, a batch takes nothing more: a status change made after
 * that - by work it started and did not wait for - is followed up on its
 * own, as it always was.
 */

// A status change made in a batch, waiting to be followed up with the others.
export interface BatchedMonitorStatusChange {
  // The status change: the monitor's status timeline row.
  statusChangeId: ObjectID;
  projectId: ObjectID;
  monitorId: ObjectID;
  monitorStatusId: ObjectID;
  /*
   * Whether it was the monitor's current status when it was made - no end
   * yet - and so has network devices to move.
   */
  isCurrent: boolean;
  // Who made it: its message opens with them, as its feed item does.
  userId?: ObjectID | undefined;
  /*
   * What it says (MonitorStatusChangeMessage): null when its feed item
   * could not be filed - its devices are still moved, but nothing is
   * posted about it.
   */
  text: MonitorStatusChangeText | null;
}

export type FollowUpBatchFunction = (
  changes: Array<BatchedMonitorStatusChange>,
) => Promise<void>;

const batches: AsyncLocalStorage<MonitorStatusChangeBatch> =
  new AsyncLocalStorage<MonitorStatusChangeBatch>();

export default class MonitorStatusChangeBatch {
  private readonly changes: Array<BatchedMonitorStatusChange> = [];
  private isDone: boolean = false;

  /*
   * What follows the batch's status changes (`run`'s followUp): kept for
   * those that reach it once it is done (forEachInOrder).
   */
  private followUp: FollowUpBatchFunction | null = null;

  /*
   * The batch the running code makes its status changes in, while it takes
   * them: null outside one, and once it is done.
   */
  public static getOpen(): MonitorStatusChangeBatch | null {
    const batch: MonitorStatusChangeBatch | undefined = batches.getStore();

    return batch && !batch.isDone ? batch : null;
  }

  /*
   * Runs `work` in a batch of its own, and hands `followUp` the status
   * changes made in it, in the order they were made, once it is done -
   * also when it throws, and before its error is passed on: those status
   * changes are saved. `followUp` is not handed an empty batch, and what it
   * throws is logged, never passed on: the status changes stand whatever
   * becomes of what follows them.
   *
   * Work run inside a batch already joins it: the batch it is in follows
   * its status changes up with its own, once that is done.
   */
  public static async run<T>(data: {
    work: () => Promise<T>;
    followUp: FollowUpBatchFunction;
  }): Promise<T> {
    if (this.getOpen()) {
      return await data.work();
    }

    const batch: MonitorStatusChangeBatch = new MonitorStatusChangeBatch();
    batch.followUp = data.followUp;

    try {
      return await batches.run(batch, data.work);
    } finally {
      batch.isDone = true;

      await batch.followUpChanges(batch.changes.slice());
    }
  }

  /*
   * Runs `work` for each of `items`, at most `concurrency` at once
   * (#12189), and puts the status changes they make in the batch they run
   * in in the items' order - as one at a time would have made them - so
   * what follows them, each status's monitors bridged and each channel's
   * message, reads the same however their work interleaved:
   *
   *   - The status changes of each item's work are kept apart while it
   *     runs - work it runs in a batch joins them - and are put in the
   *     batch once every item's work is done, the first item's first. One
   *     made after that, by work an item started and did not wait for, is
   *     followed up on its own, as one made after a batch is done always is.
   *   - Outside a batch, each is followed up as it is made, as always.
   *   - The first error stops the items not yet started. The work already
   *     started is waited for and its status changes are kept as above,
   *     then that error is passed on - as one at a time, the status
   *     changes made before it stand.
   */
  public static async forEachInOrder<T>(data: {
    items: Array<T>;
    concurrency: number;
    work: (item: T) => Promise<void>;
  }): Promise<void> {
    const batch: MonitorStatusChangeBatch | null = this.getOpen();

    // The batch each item's work makes its status changes in, by item.
    const itemBatches: Array<MonitorStatusChangeBatch | undefined> = [];

    let nextIndex: number = 0;
    let failure: { error: unknown } | null = null;

    const runItem: (index: number) => Promise<void> = async (
      index: number,
    ): Promise<void> => {
      const item: T = data.items[index] as T;

      if (!batch) {
        return await data.work(item);
      }

      const itemBatch: MonitorStatusChangeBatch =
        new MonitorStatusChangeBatch();
      itemBatches[index] = itemBatch;

      return await batches.run(itemBatch, (): Promise<void> => {
        return data.work(item);
      });
    };

    const worker: () => Promise<void> = async (): Promise<void> => {
      while (!failure && nextIndex < data.items.length) {
        const index: number = nextIndex++;

        try {
          await runItem(index);
        } catch (error) {
          failure = failure || { error: error };
        }
      }
    };

    const workers: number = Math.max(
      1,
      Math.min(Math.floor(data.concurrency) || 1, data.items.length),
    );

    await Promise.all(
      Array.from({ length: workers }, (): Promise<void> => {
        return worker();
      }),
    );

    if (batch) {
      // Made after the batch was done: followed up on their own, in order.
      const late: Array<BatchedMonitorStatusChange> = [];

      for (const itemBatch of itemBatches) {
        if (!itemBatch) {
          continue;
        }

        itemBatch.isDone = true;

        for (const change of itemBatch.changes) {
          if (!batch.add(change)) {
            late.push(change);
          }
        }
      }

      await batch.followUpChanges(late);
    }

    if (failure) {
      throw (failure as { error: unknown }).error;
    }
  }

  /*
   * Hands `changes` to the batch's follow-up, if any: what it throws is
   * logged, never passed on - the status changes stand whatever becomes of
   * what follows them.
   */
  private async followUpChanges(
    changes: Array<BatchedMonitorStatusChange>,
  ): Promise<void> {
    if (changes.length === 0 || !this.followUp) {
      return;
    }

    try {
      await this.followUp(changes);
    } catch (err) {
      logger.error(
        `Could not follow up ${changes.length} monitor status change(s) made together: ${err}`,
      );
    }
  }

  /*
   * Takes a status change to follow up with the others: false, and taken
   * by nobody, once the batch is done - it is followed up on its own.
   */
  public add(change: BatchedMonitorStatusChange): boolean {
    if (this.isDone) {
      return false;
    }

    this.changes.push(change);

    return true;
  }
}
