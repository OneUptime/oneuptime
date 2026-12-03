import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import BadDataException from "Common/Types/Exception/BadDataException";
import { QueueJob } from "Common/Server/Infrastructure/Queue";
import JobDeadline from "Common/Server/Utils/JobDeadline";

/*
 * A Worker queue job: the queued job, and its deadline - when its time
 * limit runs out (JobDeadline). A job that loops stops at its deadline.
 */
export type WorkerJobFunction = (
  job?: QueueJob,
  deadline?: JobDeadline,
) => Promise<void>;

export default class JobDictionary {
  private static dictionary: Dictionary<WorkerJobFunction> = {};

  private static timeoutInMsDictionary: Dictionary<number> = {};

  /*
   * The jobs a dispatcher runs when they have work, with no schedule of
   * their own (CronOptions.dispatchedBy): a scheduled run of one comes from
   * a schedule an earlier release registered (runWorkerJob).
   */
  private static dispatched: Set<string> = new Set<string>();

  public static getJobFunction(name: string): WorkerJobFunction {
    if (this.dictionary[name]) {
      return this.dictionary[name] as WorkerJobFunction;
    }

    throw new BadDataException("No job found with name: " + name);
  }

  /*
   * Whether a handler is registered under `name`. An own-property check, so
   * inherited names such as "toString" never count as registered jobs.
   */
  public static has(name: string): boolean {
    return (
      Object.prototype.hasOwnProperty.call(this.dictionary, name) &&
      typeof this.dictionary[name] === "function"
    );
  }

  public static setJobFunction(name: string, job: WorkerJobFunction): void {
    this.dictionary[name] = job;
  }

  public static setDispatched(name: string): void {
    this.dispatched.add(name);
  }

  // Whether a dispatcher runs `name`, which has no schedule of its own.
  public static isDispatched(name: string): boolean {
    return this.dispatched.has(name);
  }

  public static getTimeoutInMs(name: string): number {
    const defaultTimeInMs: number =
      OneUptimeDate.convertMinutesToMilliseconds(5);
    if (this.timeoutInMsDictionary[name]) {
      return this.timeoutInMsDictionary[name] || defaultTimeInMs;
    }

    return defaultTimeInMs; // by default every job timeout is 5 minutes
  }

  public static setTimeoutInMs(name: string, timeoutInMs: number): void {
    this.timeoutInMsDictionary[name] = timeoutInMs;
  }
}
