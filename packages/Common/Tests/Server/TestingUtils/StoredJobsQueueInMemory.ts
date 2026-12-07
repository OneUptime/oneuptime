import { JSONObject } from "../../../Types/JSON";

/*
 * BullMQ's queue as Queue.addJob and Queue.addJobs drive it, by job id, in
 * memory (#12586). Hand it to Queue with jest.spyOn(Queue, "getQueue").
 *
 *   - An add with the id of a job that is still stored (waiting, delayed,
 *     running, done or failed) keeps that job and adds nothing, as BullMQ's
 *     add script does.
 *   - A job a worker holds (running) cannot be removed: remove() throws,
 *     with BullMQ's words. Any other stored job can be removed.
 *
 * It counts what Queue asked of it: each look for a stored job (getJob),
 * each job added on its own (add), and each pipeline of jobs (addBulk).
 * SecurityScreensQueueValkey.test.ts checks the same against BullMQ itself.
 */

export type StoredJobStateInMemory =
  | "waiting"
  | "delayed"
  | "active"
  | "completed"
  | "failed";

export interface StoredJobInMemory {
  id: string;
  name: string;
  data: JSONObject;
  state: StoredJobStateInMemory;
}

export interface AddedJobInMemory {
  id: string;
  name: string;
  data: JSONObject;
}

export interface StoredJobHandleInMemory {
  id: string;
  data: JSONObject;
  remove: () => Promise<void>;
}

interface AddOptionsInMemory {
  jobId?: string | undefined;
  delay?: number | undefined;
}

export default class StoredJobsQueueInMemory {
  // Every job stored, by id.
  public readonly jobs: Map<string, StoredJobInMemory> = new Map();

  // The id of each look for a stored job.
  public readonly looks: Array<string> = [];

  // The id of each job added on its own.
  public readonly adds: Array<string> = [];

  // The ids each pipeline held.
  public readonly pipelines: Array<Array<string>> = [];

  // A job as a worker left it, or holds it.
  public store(job: StoredJobInMemory): void {
    this.jobs.set(job.id, job);
  }

  public async getJob(
    id: string,
  ): Promise<StoredJobHandleInMemory | undefined> {
    this.looks.push(id);

    const job: StoredJobInMemory | undefined = this.jobs.get(id);

    if (!job) {
      return undefined;
    }

    return {
      id,
      data: job.data,
      remove: async (): Promise<void> => {
        if (job.state === "active") {
          throw new Error(
            `Job ${id} could not be removed because it is locked by another worker`,
          );
        }

        this.jobs.delete(id);
      },
    };
  }

  public async add(
    name: string,
    data: JSONObject,
    options: AddOptionsInMemory,
  ): Promise<AddedJobInMemory> {
    const id: string = options.jobId || "";

    this.adds.push(id);

    return this.keepOrStore(id, name, data, options);
  }

  public async addBulk(
    entries: Array<{
      name: string;
      data: JSONObject;
      opts: AddOptionsInMemory;
    }>,
  ): Promise<Array<AddedJobInMemory>> {
    this.pipelines.push(
      entries.map((entry: { opts: AddOptionsInMemory }): string => {
        return entry.opts.jobId || "";
      }),
    );

    return entries.map(
      (entry: {
        name: string;
        data: JSONObject;
        opts: AddOptionsInMemory;
      }): AddedJobInMemory => {
        return this.keepOrStore(
          entry.opts.jobId || "",
          entry.name,
          entry.data,
          entry.opts,
        );
      },
    );
  }

  // BullMQ's add script: an id still stored keeps its job.
  private keepOrStore(
    id: string,
    name: string,
    data: JSONObject,
    options: AddOptionsInMemory,
  ): AddedJobInMemory {
    const stored: StoredJobInMemory | undefined = this.jobs.get(id);

    if (stored) {
      return { id, name: stored.name, data: stored.data };
    }

    this.jobs.set(id, {
      id,
      name,
      data,
      state: options.delay && options.delay > 0 ? "delayed" : "waiting",
    });

    return { id, name, data };
  }
}
