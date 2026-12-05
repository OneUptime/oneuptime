import { JSONObject } from "../../../Types/JSON";

/*
 * BullMQ's deduplication, as Queue.addJob asks for it, in memory.
 *
 *   - A job added under a deduplication id while another job with that id
 *     waits, or waits out its delay or a retry's backoff, is dropped.
 *   - One added while that job runs is kept, with keepLastIfActive, and is
 *     queued the moment the running one finishes. The last one added wins.
 *   - A job that throws runs again while it has attempts left. A job kept
 *     while it ran is queued once it finishes for good.
 *
 * Time does not pass by itself: a delayed job is a waiting job, and runs
 * when a test runs the queue. NetworkSiteRollupQueueValkey.test.ts checks
 * the same against BullMQ itself.
 */

export interface AddJobOptionsInMemory {
  delayInMs?: number | undefined;
  attempts?: number | undefined;
  deduplication?:
    | { id: string; keepLastIfActive?: boolean | undefined }
    | undefined;
}

export interface QueuedJobInMemory {
  id: string;
  name: string;
  data: JSONObject;
  options: AddJobOptionsInMemory;
  // How many runs of it failed.
  attemptsMade: number;
}

export type JobHandlerInMemory = (job: QueuedJobInMemory) => Promise<void>;

export default class DeduplicatedQueueInMemory {
  // Every job added, in order, those dropped included.
  public readonly added: Array<QueuedJobInMemory> = [];

  // Those dropped because one with their deduplication id was waiting.
  public readonly dropped: Array<QueuedJobInMemory> = [];

  // Every job run, in order, a retry again.
  public readonly runs: Array<QueuedJobInMemory> = [];

  // Those that failed for good.
  public readonly failed: Array<QueuedJobInMemory> = [];

  // By deduplication id (or job id, for a job without one).
  private readonly waiting: Map<string, QueuedJobInMemory> = new Map();
  private readonly active: Map<string, QueuedJobInMemory> = new Map();
  private readonly next: Map<string, QueuedJobInMemory> = new Map();

  public add(
    jobId: string,
    name: string,
    data: JSONObject,
    options: AddJobOptionsInMemory = {},
  ): void {
    const job: QueuedJobInMemory = {
      id: jobId,
      name: name,
      data: data,
      options: options,
      attemptsMade: 0,
    };
    const key: string = this.keyOf(job);

    this.added.push(job);

    if (this.active.has(key)) {
      if (options.deduplication?.keepLastIfActive) {
        this.next.set(key, job);
      } else {
        this.dropped.push(job);
      }

      return;
    }

    if (this.waiting.has(key)) {
      this.dropped.push(job);
      return;
    }

    this.waiting.set(key, job);
  }

  public isWaiting(deduplicationId: string): boolean {
    return this.waiting.has(deduplicationId);
  }

  public isActive(deduplicationId: string): boolean {
    return this.active.has(deduplicationId);
  }

  public isKeptToRunNext(deduplicationId: string): boolean {
    return this.next.has(deduplicationId);
  }

  public waitingCount(): number {
    return this.waiting.size;
  }

  /*
   * Runs the jobs waiting now, one after another, as a worker takes them. A
   * job kept while one of them ran waits for the next call. How many ran.
   */
  public async runWaiting(handler: JobHandlerInMemory): Promise<number> {
    const jobs: Array<[string, QueuedJobInMemory]> = [...this.waiting];

    this.waiting.clear();

    for (const [key, job] of jobs) {
      this.active.set(key, job);
      this.runs.push(job);

      let isDone: boolean = true;

      try {
        await handler(job);
      } catch {
        job.attemptsMade++;

        if (job.attemptsMade < (job.options.attempts || 1)) {
          // Back to waiting, out its backoff; still the deduplication id's job.
          isDone = false;
        } else {
          this.failed.push(job);
        }
      }

      this.active.delete(key);

      if (!isDone) {
        this.waiting.set(key, job);
        continue;
      }

      const kept: QueuedJobInMemory | undefined = this.next.get(key);

      if (kept) {
        this.next.delete(key);
        this.waiting.set(key, kept);
      }
    }

    return jobs.length;
  }

  // Runs jobs until none waits. How many ran.
  public async drain(
    handler: JobHandlerInMemory,
    maxRuns: number = 1000,
  ): Promise<number> {
    let ran: number = 0;

    while (this.waiting.size > 0) {
      if (ran >= maxRuns) {
        throw new Error(`The queue still had jobs after ${maxRuns} runs.`);
      }

      ran += await this.runWaiting(handler);
    }

    return ran;
  }

  private keyOf(job: QueuedJobInMemory): string {
    return job.options.deduplication?.id || job.id;
  }
}
