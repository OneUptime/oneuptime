import GlobalCache from "../../Infrastructure/GlobalCache";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../Infrastructure/Queue";
import ObjectID from "../../../Types/ObjectID";
import logger from "../Logger";
import SecurityBlockDestinations from "./SecurityBlockDestinations";

/*
 * THE BLOCKLIST'S WORK ON THE WORKER QUEUE (#10338): a project's blocklist
 * reconciled as soon as something about it changes - a block made, lifted,
 * extended or expired, a destination added, changed or removed - so a
 * destination holds a block within seconds of it being made. The
 * every-minute pass (ReconcileSecurityBlocklist) queues the projects with
 * something due besides: a retry, a confirmation to renew, a read-back to
 * catch what someone removed at the provider (#12162).
 *
 * At most one reconcile of a project runs and one waits: a change while
 * one runs queues the next (deduplication with keepLastIfActive), so a burst
 * of blocks is one pass, and none is lost.
 *
 * Two kinds of pass. A whole pass reads back every destination of the
 * project that is not waiting for its retry, as a change asks: a block
 * extended is moved at a destination whose rows are fresh, a WAF put back
 * has its blocks tried again. A pass of what is due (onlyDue) reads back
 * only the destinations that have something due, as the every-minute pass
 * and a feed's fetch ask. A whole pass asked for while a pass of what is
 * due waits in the queue is not lost to the deduplication: the request is
 * also kept in Valkey, and the project's next pass takes it.
 */

export const SECURITY_BLOCKLIST_RECONCILE_JOB: string =
  "SecurityBlocklist:ReconcileProject";

// Where a request for a whole pass waits for the project's next pass.
export const SECURITY_BLOCKLIST_WHOLE_PASS_NAMESPACE: string =
  "SecurityBlocklistWholePass";

/*
 * How long a request for a whole pass waits: far longer than a job waits in
 * the queue. Past it, the sweep (ReconcileSecurityBlocklist) makes one.
 */
export const SECURITY_BLOCKLIST_WHOLE_PASS_REQUEST_TTL_IN_SECONDS: number =
  60 * 60;

export interface SecurityBlocklistQueueOptions {
  // Only the destinations with something due are read back; a whole pass otherwise.
  onlyDue?: boolean | undefined;
  // Run no sooner than this: a destination another pass holds is tried again later.
  delayInMs?: number | undefined;
}

export default class SecurityBlocklistJobs {
  /*
   * Queues a reconcile of the project's blocklist: a whole pass, unless
   * onlyDue says otherwise. Never throws: a block stands whether or not its
   * reconcile could be queued, and the every-minute pass's sweep reaches
   * the project within minutes. Nothing is queued while no kind of
   * destination exists: there is nothing to apply a block at.
   */
  public static async queueReconcile(
    projectId: ObjectID,
    options?: SecurityBlocklistQueueOptions | undefined,
  ): Promise<void> {
    await this.queueReconciles([projectId], options);
  }

  /*
   * The same for many projects, in one round trip to the queue (and one to
   * Valkey for a whole pass). Returns how many were queued. Never throws.
   */
  public static async queueReconciles(
    projectIds: Array<ObjectID>,
    options?: SecurityBlocklistQueueOptions | undefined,
  ): Promise<number> {
    if (projectIds.length === 0 || !SecurityBlockDestinations.hasSources()) {
      return 0;
    }

    const onlyDue: boolean = options?.onlyDue === true;

    if (!onlyDue) {
      await this.requestWholePasses(projectIds);
    }

    const jobs: Array<QueueBulkJobInput> = projectIds.map(
      (projectId: ObjectID): QueueBulkJobInput => {
        return {
          jobId: `security-blocklist-reconcile-${projectId.toString()}-${ObjectID.generate().toString()}`,
          jobName: SECURITY_BLOCKLIST_RECONCILE_JOB,
          data: {
            projectId: projectId.toString(),
            ...(onlyDue ? { onlyDue: true } : {}),
          },
          options: {
            deduplication: {
              id: `security-blocklist-reconcile-${projectId.toString()}`,
              keepLastIfActive: true,
            },
            removeWhenDone: true,
            ...(options?.delayInMs && options.delayInMs > 0
              ? { delayInMs: options.delayInMs }
              : {}),
          },
        };
      },
    );

    try {
      await Queue.addJobs(QueueName.Worker, jobs);

      return jobs.length;
    } catch (error) {
      logger.error(
        `SecurityBlocklistJobs: could not queue a reconcile of ${projectIds.length} project(s)' blocklists; the every-minute pass will reach them:`,
      );
      logger.error(error);

      return 0;
    }
  }

  /*
   * Whether a whole pass was asked for since the project's last pass;
   * reading it takes the request. True when it cannot be read: a whole pass
   * is never wrong, only slower.
   */
  public static async takeWholePassRequest(
    projectId: ObjectID,
  ): Promise<boolean> {
    try {
      return Boolean(
        await GlobalCache.getAndDeleteString(
          SECURITY_BLOCKLIST_WHOLE_PASS_NAMESPACE,
          projectId.toString(),
        ),
      );
    } catch (error) {
      logger.warn(
        `SecurityBlocklistJobs: could not read whether project ${projectId.toString()} asked for a whole pass, so it gets one: ${error instanceof Error ? error.message : String(error)}`,
      );

      return true;
    }
  }

  // Kept for the projects' next passes, whichever job runs them. Never throws.
  private static async requestWholePasses(
    projectIds: Array<ObjectID>,
  ): Promise<void> {
    try {
      await GlobalCache.setStrings(
        SECURITY_BLOCKLIST_WHOLE_PASS_NAMESPACE,
        projectIds.map((projectId: ObjectID) => {
          return { key: projectId.toString(), value: "1" };
        }),
        {
          expiresInSeconds:
            SECURITY_BLOCKLIST_WHOLE_PASS_REQUEST_TTL_IN_SECONDS,
        },
      );
    } catch (error) {
      logger.warn(
        `SecurityBlocklistJobs: could not keep the request for a whole pass of ${projectIds.length} project(s); their jobs still ask for one: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
  }
}
