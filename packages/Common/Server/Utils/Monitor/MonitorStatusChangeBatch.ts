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

    try {
      return await batches.run(batch, data.work);
    } finally {
      batch.isDone = true;

      if (batch.changes.length > 0) {
        try {
          await data.followUp(batch.changes.slice());
        } catch (err) {
          logger.error(
            `Could not follow up ${batch.changes.length} monitor status change(s) made together: ${err}`,
          );
        }
      }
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
