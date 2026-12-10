import { JSONObject, JSONValue } from "../../../Types/JSON";
import logger, { LogAttributes } from "../Logger";

/*
 * THE STEPS OF A NEW RECORD'S FOLLOW-UP JOB, EACH RUN ONCE (#12323).
 *
 * A follow-up job (RecordCreatedFollowUp) can run more than once for a
 * record: BullMQ runs it again after a failed attempt, and again when the
 * worker running it stopped. Most of its steps would repeat themselves if
 * run twice: a second "Created" message, a second SLA. So each step is named,
 * and once it is done the job's progress says so. A later run skips the
 * steps that are done and starts at the first that is not. Only a step that
 * was under way when a worker stopped can run twice.
 *
 * The progress also carries what one step hands to a later one (`get`,
 * `set`), such as who could not be added to the new channels, so a later
 * run has it too. Values are kept as JSON. One that a step works out part-way
 * through, and that a later run of the step must not work out again, is kept
 * at once (`keep`): what a record's on-call rules paged (#13626).
 *
 * Run where the record was made, when there is no job, nothing is kept:
 * every step runs once, in order, as it always did (`here`).
 *
 * A job handed the rest also gets the first steps that failed where the
 * record was made, each with what it needs (`left`,
 * RecordCreatedFollowUpHandle.leaveToJob, #13595): it runs each before the
 * rest (runLeft), and again from it when a run fails - except on its last
 * attempt, when one that fails again holds the rest back no more.
 */

export interface CreatedFollowUpProgress extends JSONObject {
  done: Array<string>;
  values: JSONObject;
}

export default class CreatedFollowUpSteps {
  private readonly done: Set<string>;
  private readonly values: JSONObject;
  private readonly left: JSONObject;

  public constructor(
    private readonly options: {
      // The job's progress, as an earlier run left it.
      progress?: unknown;
      // Saves the progress after each step. Absent where nothing is kept.
      save?: ((progress: CreatedFollowUpProgress) => Promise<void>) | undefined;
      logAttributes?: LogAttributes | undefined;
      /*
       * The first steps the server that made the record left to the job,
       * by name, with what each needs (the job's firstStepsLeft).
       */
      left?: unknown;
      // Whether this run is the job's last: a failed one is not run again.
      isFinalAttempt?: boolean | undefined;
    } = {},
  ) {
    const progress: Partial<CreatedFollowUpProgress> =
      CreatedFollowUpSteps.readProgress(options.progress);

    this.done = new Set<string>(progress.done || []);
    this.values = { ...(progress.values || {}) };
    this.left = CreatedFollowUpSteps.readLeft(options.left);
  }

  // Steps run where the record was made: each once, nothing kept.
  public static here(): CreatedFollowUpSteps {
    return new CreatedFollowUpSteps();
  }

  public isDone(name: string): boolean {
    return this.done.has(name);
  }

  /*
   * Runs the step unless it is done, then records it done. A step that
   * throws is not done: the throw goes to the job, which runs again, from
   * this step. Steps that must not hold up the rest catch their own errors,
   * as the create's steps always have.
   */
  public async run(name: string, step: () => Promise<void>): Promise<void> {
    if (this.done.has(name)) {
      return;
    }

    await step();

    this.done.add(name);

    await this.save();
  }

  /*
   * What the server that made the record left with a first step that failed
   * there (#13595): what the step needs to run again. Null when the step was
   * not left to the job.
   */
  public getLeft(name: string): JSONObject | null {
    const values: JSONValue | undefined = this.left[name];

    return values && typeof values === "object" && !Array.isArray(values)
      ? (values as JSONObject)
      : null;
  }

  /*
   * Runs a first step the server that made the record left to the job
   * (getLeft) unless it is done, as run does: one that throws is not done,
   * and the job runs again from it. Except on the job's last attempt: its
   * failure is logged, and the job goes on to the rest, which was never held
   * back by the step before it was left to the job.
   */
  public async runLeft(name: string, step: () => Promise<void>): Promise<void> {
    try {
      await this.run(name, step);
    } catch (err) {
      if (!this.options.isFinalAttempt) {
        throw err;
      }

      logger.error(
        `A first step of a new record, left to its follow-up job where the record was made, failed for the last time; the rest of its steps go on without it (${name}): ${err}`,
        this.options.logAttributes || {},
      );
    }
  }

  public get(name: string): JSONValue | undefined {
    return this.values[name];
  }

  // Kept with the next step's progress.
  public set(name: string, value: JSONValue): void {
    this.values[name] = value;
  }

  /*
   * Kept with the progress at once, not with the next step done: for what a
   * step works out part-way through that a run of it after this one fails or
   * stops must find, rather than work out again - what a record's on-call
   * rules paged (OnCallRulesPagingOfCreate, #13626). Best effort, as every
   * save is: one that fails means a later run works it out again.
   */
  public async keep(name: string, value: JSONValue): Promise<void> {
    this.values[name] = value;

    await this.save();
  }

  public getProgress(): CreatedFollowUpProgress {
    return {
      done: Array.from(this.done),
      values: { ...this.values },
    };
  }

  /*
   * Best effort. A save that fails only means that a later run does this
   * step again.
   */
  private async save(): Promise<void> {
    if (!this.options.save) {
      return;
    }

    try {
      await this.options.save(this.getProgress());
    } catch (err) {
      logger.warn(
        `Could not save how far a new record's follow-up job got. A later run of it does its last step again: ${err}`,
        this.options.logAttributes || {},
      );
    }
  }

  // The steps left to the job: an object of objects, by name, or none.
  private static readLeft(left: unknown): JSONObject {
    if (!left || typeof left !== "object" || Array.isArray(left)) {
      return {};
    }

    return { ...(left as JSONObject) };
  }

  private static readProgress(
    progress: unknown,
  ): Partial<CreatedFollowUpProgress> {
    if (!progress || typeof progress !== "object" || Array.isArray(progress)) {
      return {};
    }

    const done: unknown = (progress as JSONObject)["done"];
    const values: unknown = (progress as JSONObject)["values"];

    return {
      done: Array.isArray(done)
        ? done.filter((name: unknown): name is string => {
            return typeof name === "string";
          })
        : [],
      values:
        values && typeof values === "object" && !Array.isArray(values)
          ? (values as JSONObject)
          : {},
    };
  }
}
