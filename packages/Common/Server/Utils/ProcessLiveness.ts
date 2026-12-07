/*
 * WHAT /status/live SEES OF THIS PROCESS (#12922).
 *
 * Liveness must not depend on PostgreSQL, Valkey or ClickHouse
 * (StatusAPIOptions.liveCheck): a restart cannot bring a datastore back. It
 * used to depend on nothing at all, so a process that could no longer do its
 * work still answered it, and Kubernetes never restarted it. Two states of
 * the process itself fail it now, with a 500 that says which:
 *
 *   - it began to exit after an uncaught exception (ProcessFaults) and is
 *     still running past that exit's deadline;
 *   - a queue worker's loop, which takes the queue's jobs (BullMQ's
 *     Worker.run), ended while nothing was closing it (QueueWorker). BullMQ
 *     retries a lost Valkey connection inside the loop, so an outage does
 *     not end it.
 *
 * Docker does not act on a failing health check, so on Docker Compose it is
 * the exit itself that restarts the app.
 */
export default class ProcessLiveness {
  private static fatalReason: string | null = null;
  // By the worker whose loop it was.
  private static stoppedQueueLoops: Map<unknown, string> = new Map<
    unknown,
    string
  >();

  // The process cannot go on; the first reason given is kept.
  public static markFatal(reason: string): void {
    if (this.fatalReason === null) {
      this.fatalReason = reason;
    }
  }

  // A queue worker's loop ended while nothing was closing it.
  public static queueLoopStopped(loop: unknown, description: string): void {
    this.stoppedQueueLoops.set(loop, description);
  }

  // Why /status/live fails, or null while the process is live.
  public static whyNotLive(): string | null {
    if (this.fatalReason !== null) {
      return this.fatalReason;
    }

    if (this.stoppedQueueLoops.size > 0) {
      return [...this.stoppedQueueLoops.values()].join("; ");
    }

    return null;
  }

  // For tests.
  public static reset(): void {
    this.fatalReason = null;
    this.stoppedQueueLoops = new Map<unknown, string>();
  }
}
