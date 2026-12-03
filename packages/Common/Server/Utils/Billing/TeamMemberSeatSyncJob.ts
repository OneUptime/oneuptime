import Queue, { QueueName } from "../../Infrastructure/Queue";
import JobDataRedis from "../../Infrastructure/JobDataRedis";
import ObjectID from "../../../Types/ObjectID";
import logger, { LogAttributes } from "../Logger";

/*
 * A BURST OF MEMBERSHIP CHANGES MAKES ONE SEAT UPDATE (#12354).
 *
 * Each membership created or deleted synced the project's seats with the
 * payment provider there and then (TeamMemberService
 * .updateSubscriptionSeatsByUniqueTeamMembersInProject): a lock, a count of
 * the project's people and, when the count had changed, a read of the
 * subscription and an update of its quantity - which, outside a trial,
 * raises and charges a prorated invoice of its own. A SCIM push of 500
 * people, a bulk invite or a team import made 500 of each: 500 invoices,
 * each charged to the card, each sending webhooks back.
 *
 * Now a membership change queues the project's seat sync on the Worker
 * queue, to run DELAY_MS later (ee Billing/Jobs/SyncTeamMemberSeats), so a
 * burst gathers into one update, to the count the burst ends at:
 *
 *   - while the project's job waits, a change adds nothing to it: the job
 *     counts the people when it runs (BullMQ deduplication by project);
 *   - a change made while the job runs is followed by the one job BullMQ
 *     keeps after it (keepLastIfActive): every change is followed by a sync
 *     that starts after it;
 *   - one job at a time per project.
 *
 * A job that fails is run again (JOB_ATTEMPTS), and the seat reconciliation
 * every fifteen minutes (PaymentProvider:UpdateTeamMembersIfNull) catches a
 * project still out of step. Without Valkey, or when the job cannot be
 * queued, the seats are synced where the membership changed, as before.
 */

export const TEAM_MEMBER_SEAT_SYNC_JOB: string =
  "TeamMember:SyncSubscriptionSeats";

export default class TeamMemberSeatSyncJob {
  /*
   * How long after the first change the project's job runs: the burst it
   * gathers, and how long the payment provider's seats lag the people.
   */
  public static DELAY_MS: number = 30_000;

  // BullMQ runs a seat sync this many times before it fails for good.
  public static JOB_ATTEMPTS: number = 3;

  // The first retry's wait; each next one waits twice as long.
  public static JOB_BACKOFF_MS: number = 10_000;

  // One seat sync at a time per project.
  public static getDeduplicationId(projectId: ObjectID | string): string {
    return `team-member-seat-sync-${projectId.toString()}`;
  }

  /*
   * Queues the project's seat sync. False when the seats are to be synced
   * now instead: the queue's Valkey is not connected, or the job could not
   * be queued. Never throws.
   *
   * The queue's Valkey is the queue Valkey when it is separate, the shared
   * one otherwise (JobDataRedis). A job added while it is down would wait
   * for it to come back, and the membership change with it.
   */
  public static async queue(data: { projectId: ObjectID }): Promise<boolean> {
    if (!JobDataRedis.getConnectedClient()) {
      return false;
    }

    const projectId: string = data.projectId.toString();

    try {
      await Queue.addJob(
        QueueName.Worker,
        `team-member-seat-sync-${projectId}-${ObjectID.generate().toString()}`,
        TEAM_MEMBER_SEAT_SYNC_JOB,
        { projectId: projectId },
        {
          // The id ends in a fresh UUID: no duplicate to look for.
          skipExistenceCheck: true,
          attempts: this.JOB_ATTEMPTS,
          backoffDelayInMs: this.JOB_BACKOFF_MS,
          removeWhenDone: true,
          deduplication: {
            id: this.getDeduplicationId(projectId),
            keepLastIfActive: true,
          },
          delayInMs: this.DELAY_MS,
        },
      );
    } catch (err) {
      logger.warn(
        `Could not queue the seat sync of project ${projectId}; its seats are synced now instead.`,
        { projectId: projectId } as LogAttributes,
      );
      logger.warn(err, { projectId: projectId } as LogAttributes);

      return false;
    }

    return true;
  }
}
