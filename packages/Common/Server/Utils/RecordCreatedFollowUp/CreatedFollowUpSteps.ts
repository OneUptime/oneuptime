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
 * run has it too. Values are kept as JSON.
 *
 * Run where the record was made, when there is no job, nothing is kept:
 * every step runs once, in order, as it always did (`here`).
 */

export interface CreatedFollowUpProgress extends JSONObject {
  done: Array<string>;
  values: JSONObject;
}

export default class CreatedFollowUpSteps {
  private readonly done: Set<string>;
  private readonly values: JSONObject;

  public constructor(
    private readonly options: {
      // The job's progress, as an earlier run left it.
      progress?: unknown;
      // Saves the progress after each step. Absent where nothing is kept.
      save?: ((progress: CreatedFollowUpProgress) => Promise<void>) | undefined;
      logAttributes?: LogAttributes | undefined;
    } = {},
  ) {
    const progress: Partial<CreatedFollowUpProgress> =
      CreatedFollowUpSteps.readProgress(options.progress);

    this.done = new Set<string>(progress.done || []);
    this.values = { ...(progress.values || {}) };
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

  public get(name: string): JSONValue | undefined {
    return this.values[name];
  }

  // Kept with the next step's progress.
  public set(name: string, value: JSONValue): void {
    this.values[name] = value;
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
