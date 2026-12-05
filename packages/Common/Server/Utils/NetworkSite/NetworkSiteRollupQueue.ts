import Queue, { QueueName } from "../../Infrastructure/Queue";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import logger, { LogAttributes } from "../Logger";

/*
 * A BURST OF STATUS CHANGES ROLLS EACH NETWORK SITE UP ONCE (#12355).
 *
 * A monitor's status change stamps the network devices it reports on, and
 * their sites' rollups were then worked out again there and then: the site,
 * and every site above it, one after the other, each reading every device
 * under it (NetworkSiteService.recomputeRollupForSite). Status changes come
 * in bursts exactly when it matters. An ISP or a probe goes down, and 300
 * stores of five devices change status within seconds: 1,500 status
 * changes, each working out its store, its market, its region and the root
 * again, the root reading every device of the estate 1,500 times. Two at
 * once could both read a site's old status, and both open an alert for it.
 *
 * Now a status change stamps its devices, as before, and marks their sites
 * due: a set per project in Valkey. One job per project on the Worker queue
 * rolls them up (NetworkSiteService.recomputeDueRollups), a few seconds
 * after the first mark, so a burst gathers:
 *
 *   - it takes every site due at once, and works out each of them and each
 *     site above them once, the lowest first;
 *   - a site marked while the job runs is rolled up by the job after it,
 *     which BullMQ keeps (deduplication by project, keepLastIfActive): every
 *     mark is followed by a rollup that starts after it, so the last one
 *     reads the devices as the last status change left them;
 *   - one job at a time per project, so two of its rollups of a site never
 *     race.
 *
 * Every other change to what a site rolls up marks it the same way
 * (NetworkSiteService.requestRollupsForSitesAndAncestors, #12526): a device
 * added, moved or stamped again from its monitor, a site moved or deleted,
 * a rollup policy edited, a maintenance window starting or ending, and the
 * stale-rollup sweep's sites. So only the project's job rolls its sites up.
 *
 * The stale-rollup sweep's sites are marked to be rolled up each by itself
 * (#12374): a site is due for the sweep when its own subtree's answer can
 * change with no event (NetworkSite.nextRollupDueAt), and every site above
 * it reads that subtree too, so each of them is due by then on its own. A
 * change marks its site and the sites above it, which all read the change.
 *
 * Durable: a change marks its sites before it returns. The sites a job
 * takes stay in Valkey until it has rolled them up, so a worker that stops
 * part way leaves them for the job BullMQ runs again, and a job out of time
 * puts the rest back for the next.
 *
 * Without Valkey or the queue, the sites are rolled up where they changed,
 * as before. None is left out for want of a queue.
 */

export const NETWORK_SITE_ROLLUP_JOB: string =
  "NetworkSite:RecomputeDueRollups";

/*
 * Two sets per project: the ids of the sites whose rollups are due, and
 * those the project's job took and is rolling up. The project id is the
 * keys' hash tag, so the commands that read both run on one shard. The
 * same two again for the sites to be rolled up each by itself (#12374).
 */
const KEY_PREFIX: string = "network-site-rollup:";

export default class NetworkSiteRollupQueue {
  /*
   * How long after the first mark the project's job runs: the burst it
   * gathers. A site's rollup lags its devices by about this much.
   */
  public static DELAY_MS: number = 5000;

  /*
   * Every mark re-arms it. A set only has to outlive the time a project's
   * job can wait in a Worker backlog; a day is far beyond that, and a set
   * whose job never runs still ages out.
   */
  public static KEY_TTL_SECONDS: number = OneUptimeDate.getSecondsInDays(1);

  // BullMQ runs a rollup job this many times before it fails for good.
  public static JOB_ATTEMPTS: number = 3;

  // The first retry's wait; each next one waits twice as long.
  public static JOB_BACKOFF_MS: number = 5000;

  public static getDueKey(projectId: ObjectID | string): string {
    return `${KEY_PREFIX}{${projectId.toString()}}:due`;
  }

  public static getTakenKey(projectId: ObjectID | string): string {
    return `${KEY_PREFIX}{${projectId.toString()}}:taken`;
  }

  /*
   * The sites to be rolled up each by itself, not with the sites above it
   * (#12374), and those of them the project's job took. Keys of their own,
   * so a worker from before them never takes one: it leaves them for the
   * job of a worker that knows them.
   */
  public static getDueAloneKey(projectId: ObjectID | string): string {
    return `${KEY_PREFIX}{${projectId.toString()}}:due-alone`;
  }

  public static getTakenAloneKey(projectId: ObjectID | string): string {
    return `${KEY_PREFIX}{${projectId.toString()}}:taken-alone`;
  }

  // One rollup job at a time per project.
  public static getDeduplicationId(projectId: ObjectID | string): string {
    return `network-site-rollup-${projectId.toString()}`;
  }

  /*
   * Marks the sites' rollups due and queues the project's job. Returns false
   * when the sites are to be rolled up where they changed: Valkey or the
   * queue could not take them. A mark left behind then is rolled up by the
   * project's next job as well, which is only once too many. Never throws.
   *
   * `alone`: each site is rolled up by itself, not with the sites above it
   * (the stale-rollup sweep's, #12374). A site marked both ways is rolled up
   * once, with the sites above it.
   */
  public static async markDue(data: {
    projectId: ObjectID;
    siteIds: Array<ObjectID>;
    alone?: boolean | undefined;
  }): Promise<boolean> {
    if (data.siteIds.length === 0) {
      return true;
    }

    const client: ClientType | null = this.getConnectedClient();

    if (!client) {
      return false;
    }

    const logAttributes: LogAttributes = {
      projectId: data.projectId.toString(),
    };

    const dueKey: string = data.alone
      ? this.getDueAloneKey(data.projectId)
      : this.getDueKey(data.projectId);

    try {
      await client
        .multi()
        .sadd(
          dueKey,
          ...data.siteIds.map((siteId: ObjectID): string => {
            return siteId.toString();
          }),
        )
        .expire(dueKey, this.KEY_TTL_SECONDS)
        .exec()
        .then(this.throwIfAnyCommandFailed);
    } catch (err) {
      logger.warn(
        `Could not mark the rollups of ${data.siteIds.length} network site(s) of project ${data.projectId.toString()} due; they are rolled up now instead: ${err}`,
        logAttributes,
      );
      return false;
    }

    try {
      await this.queueJob({ projectId: data.projectId });
    } catch (err) {
      logger.warn(
        `Could not queue the network site rollup job of project ${data.projectId.toString()}; its sites are rolled up now instead: ${err}`,
        logAttributes,
      );
      return false;
    }

    return true;
  }

  /*
   * Queues the project's rollup job. While one runs, BullMQ keeps this one
   * to run after it (keepLastIfActive); while one waits, it is that one:
   * either way, every site marked due is rolled up after its mark.
   */
  public static async queueJob(data: {
    projectId: ObjectID;
    delayInMs?: number | undefined;
  }): Promise<void> {
    const delayInMs: number = data.delayInMs ?? this.DELAY_MS;

    await Queue.addJob(
      QueueName.Worker,
      `network-site-rollup-${data.projectId.toString()}-${ObjectID.generate().toString()}`,
      NETWORK_SITE_ROLLUP_JOB,
      {
        projectId: data.projectId.toString(),
      },
      {
        // The id ends in a fresh UUID: no duplicate to look for.
        skipExistenceCheck: true,
        attempts: this.JOB_ATTEMPTS,
        backoffDelayInMs: this.JOB_BACKOFF_MS,
        removeWhenDone: true,
        deduplication: {
          id: this.getDeduplicationId(data.projectId),
          keepLastIfActive: true,
        },
        ...(delayInMs > 0 ? { delayInMs: delayInMs } : {}),
      },
    );
  }

  /*
   * Takes every site due in the project, for its job to roll up: the due
   * set is emptied, and its sites join those a run before took and did not
   * see through - a worker that stopped part way. They stay taken until
   * finish(). Throws when Valkey cannot be read.
   */
  public static async takeDueSites(
    projectId: ObjectID,
  ): Promise<Array<ObjectID>> {
    const dueKey: string = this.getDueKey(projectId);
    const takenKey: string = this.getTakenKey(projectId);

    const results: Array<[Error | null, unknown]> | null =
      await this.getClientOrThrow()
        .multi()
        .sunionstore(takenKey, takenKey, dueKey)
        .del(dueKey)
        .expire(takenKey, this.KEY_TTL_SECONDS)
        .smembers(takenKey)
        .exec();

    this.throwIfAnyCommandFailed(results);

    const siteIds: Array<string> = (results![3]![1] as Array<string>) || [];

    return siteIds.map((siteId: string): ObjectID => {
      return new ObjectID(siteId);
    });
  }

  /*
   * Takes every site due in the project to be rolled up by itself (markDue
   * with `alone`, #12374), as takeDueSites takes the others: they stay
   * taken until finish(). Throws when Valkey cannot be read.
   */
  public static async takeDueSitesAlone(
    projectId: ObjectID,
  ): Promise<Array<ObjectID>> {
    const dueKey: string = this.getDueAloneKey(projectId);
    const takenKey: string = this.getTakenAloneKey(projectId);

    const results: Array<[Error | null, unknown]> | null =
      await this.getClientOrThrow()
        .multi()
        .sunionstore(takenKey, takenKey, dueKey)
        .del(dueKey)
        .expire(takenKey, this.KEY_TTL_SECONDS)
        .smembers(takenKey)
        .exec();

    this.throwIfAnyCommandFailed(results);

    const siteIds: Array<string> = (results![3]![1] as Array<string>) || [];

    return siteIds.map((siteId: string): ObjectID => {
      return new ObjectID(siteId);
    });
  }

  /*
   * The project's job is done with the sites it took: those it did not
   * reach, out of time, are due again, for the next job - each as it was
   * marked, with the sites above it or by itself. Throws when Valkey cannot
   * be written; the sites then stay taken, for the next job.
   */
  public static async finish(data: {
    projectId: ObjectID;
    notReached: Array<ObjectID>;
    notReachedAlone?: Array<ObjectID> | undefined;
  }): Promise<void> {
    const transaction: ReturnType<ClientType["multi"]> =
      this.getClientOrThrow().multi();

    for (const [dueKey, siteIds] of [
      [this.getDueKey(data.projectId), data.notReached],
      [this.getDueAloneKey(data.projectId), data.notReachedAlone || []],
    ] as Array<[string, Array<ObjectID>]>) {
      if (siteIds.length === 0) {
        continue;
      }

      transaction
        .sadd(
          dueKey,
          ...siteIds.map((siteId: ObjectID): string => {
            return siteId.toString();
          }),
        )
        .expire(dueKey, this.KEY_TTL_SECONDS);
    }

    this.throwIfAnyCommandFailed(
      await transaction
        .del(
          this.getTakenKey(data.projectId),
          this.getTakenAloneKey(data.projectId),
        )
        .exec(),
    );
  }

  // A MULTI's reply: each command's error, or null, and its result.
  private static throwIfAnyCommandFailed(
    results: Array<[Error | null, unknown]> | null,
  ): void {
    if (!results) {
      throw new Error("Valkey discarded the transaction.");
    }

    for (const [error] of results) {
      if (error) {
        throw error;
      }
    }
  }

  private static getConnectedClient(): ClientType | null {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return null;
    }

    return client;
  }

  private static getClientOrThrow(): ClientType {
    const client: ClientType | null = this.getConnectedClient();

    if (!client) {
      throw new Error(
        "Valkey is not connected, so the network sites whose rollups are due cannot be read.",
      );
    }

    return client;
  }
}
