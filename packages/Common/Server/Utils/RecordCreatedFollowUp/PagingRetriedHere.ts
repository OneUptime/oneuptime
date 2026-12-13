import { JSONObject } from "../../../Types/JSON";
import logger, { LogAttributes } from "../Logger";
import CreatedFollowUpSteps from "./CreatedFollowUpSteps";

/*
 * A NEW RECORD'S PAGING STEP, RUN AGAIN WHERE THE RECORD WAS MADE WHEN IT
 * HAS NO FOLLOW-UP JOB TO BE LEFT TO (#13628).
 *
 * A paging step that fails where its record was made is left to the
 * record's follow-up job (PagingLeftToJob, #13595), which runs it again
 * before the rest. Without a job - Valkey is down, or
 * RECORD_CREATED_FOLLOW_UP_IN_QUEUE is false - every step runs where the
 * record was made, the hand-over answers RunHere, and the failed step was
 * only logged: the feed entry it must leave stayed missing.
 *
 * So in the RunHere branch of each create chain the step is run again, as
 * the job runs it, before the rest: a few times, with a short backoff, then
 * given up on, as the job's last attempt gives up, so the rest is never held
 * back. It runs inside the create's chain, which CreateChainsInFlight keeps
 * for a shutdown to wait for. Running it again is safe: the start claim
 * keeps a policy from being paged twice, and each entry is written only if
 * the record's feed lacks it.
 */

// How many times the step runs here in all, the first run among them.
export const PAGING_ATTEMPTS_HERE: number = 3;

// How long to wait before each run after the first.
export const PAGING_RETRY_BACKOFF_MS: Array<number> = [250, 500];

export default class PagingRetriedHere {
  /*
   * Runs `attempt` again - with what the failed step was left with
   * (`left`), and the steps it keeps what it works out in - until it
   * succeeds or the attempts are used up. Nothing to do when the step did
   * not fail (`left` is null). Never throws.
   */
  public static async run(data: {
    left: JSONObject | null;
    name: string;
    logAttributes: LogAttributes;
    attempt: (left: JSONObject, steps: CreatedFollowUpSteps) => Promise<void>;
  }): Promise<void> {
    if (!data.left) {
      return;
    }

    const steps: CreatedFollowUpSteps = new CreatedFollowUpSteps({
      logAttributes: data.logAttributes,
    });

    for (let attempt: number = 1; attempt < PAGING_ATTEMPTS_HERE; attempt++) {
      await new Promise<void>((resolve: () => void): void => {
        setTimeout(
          resolve,
          PAGING_RETRY_BACKOFF_MS[attempt - 1] ??
            PAGING_RETRY_BACKOFF_MS[PAGING_RETRY_BACKOFF_MS.length - 1] ??
            0,
        );
      });

      try {
        await data.attempt(data.left, steps);
        return;
      } catch (err) {
        logger.warn(
          `A new record's paging step failed again where the record was made, run ${attempt + 1} of ${PAGING_ATTEMPTS_HERE} (${data.name}): ${err}`,
          data.logAttributes,
        );
      }
    }

    logger.error(
      `A new record's paging step, run again where the record was made because it has no follow-up job, failed every time; the rest of its steps go on without it (${data.name}).`,
      data.logAttributes,
    );
  }
}
