import Redis, { ClientType } from "./Redis";

/*
 * THE VALKEY THAT HOLDS WHAT A QUEUED JOB READS.
 *
 * Some stores keep data that a queued job reads later: the ingest stores a
 * payload under a key and queues a job that carries only the key
 * (TelemetryBodyStore, SessionReplayChunkStore), or pushes a request onto a
 * list that its monitor's job works through (IncomingRequestPendingStore,
 * SnmpTrapPendingStore, NetworkDevicePollLatestStore,
 * MonitorStatusChangeFollowUp). Their keys must live where the queue lives.
 * When the queue Valkey is separate (Redis.isQueueValkeySeparate), a queued
 * job survives a restart of the cache Valkey; if its data were on the cache,
 * the job would come back and find nothing - an OTLP batch dropped, an
 * incoming request never evaluated.
 *
 * So every such store reads its client here: the queue Valkey's job-data
 * client while the queue Valkey is separate, the shared client otherwise
 * (Redis.getJobDataClient). Rate limiters, caches, counters and
 * deduplication windows stay on the shared client: losing them with the
 * cache costs nothing a queued job needs.
 *
 * What the runs of a job share to go on through an outage of the cache
 * Valkey - OneUptime's own health jobs' lease and the time they last ran -
 * is kept here first too (QueueValkeyCache, #13051).
 *
 * Through one place, too, because most tests replace the Redis module with a
 * fake that has only getClient and isConnected. Such a fake reads as a server
 * whose queues share the cache Valkey, which is what it was written for.
 */
export default class JobDataRedis {
  public static getClient(): ClientType | null {
    if (typeof Redis.getJobDataClient === "function") {
      return Redis.getJobDataClient();
    }

    return this.isQueueValkeySeparate() ? null : Redis.getClient();
  }

  public static isConnected(): boolean {
    if (typeof Redis.isJobDataConnected === "function") {
      return Redis.isJobDataConnected();
    }

    return this.isQueueValkeySeparate() ? false : Redis.isConnected();
  }

  public static isQueueValkeySeparate(): boolean {
    return (
      typeof Redis.isQueueValkeySeparate === "function" &&
      Redis.isQueueValkeySeparate()
    );
  }

  // The client while it is connected, else null.
  public static getConnectedClient(): ClientType | null {
    const client: ClientType | null = this.getClient();

    return client && this.isConnected() ? client : null;
  }

  /*
   * The cache Valkey, to look in for data stored before the queue Valkey was
   * split off (the queue hand-over, QueueHandover, moves it over in time):
   * null unless the queue Valkey is separate and the cache is connected.
   */
  public static getLeftoverClient(): ClientType | null {
    return typeof Redis.getJobDataLeftoverClient === "function"
      ? Redis.getJobDataLeftoverClient()
      : null;
  }
}
