import GlobalCache from "../../Infrastructure/GlobalCache";
import logger from "../Logger";
import OneUptimeDate from "../../../Types/Date";
import InstallationHealthUtil, {
  InstallationHealthAnswer,
} from "../../../Types/InstallationHealth/InstallationHealth";
import {
  INSTALLATION_HEALTH_LIVE_CHECK_MIN_INTERVAL_IN_SECONDS,
  INSTALLATION_HEALTH_STORED_ANSWER_MAX_AGE_IN_SECONDS,
} from "../../../Types/InstallationHealth/InstallationHealthHistory";

/*
 * THE DOCTOR'S LATEST ANSWER, KEPT (#12786).
 *
 * Every answer of the doctor asks every datastore: ClickHouse's parts and
 * disks, PostgreSQL's connections, every queue. Fine for one admin; not for
 * a page left open on a wall screen, many tabs, or a script polling it. So
 * the Workers' check (InstanceHealth:RecordFindings) keeps its answer in
 * Valkey, and the Admin Dashboard's GET /admin/health/doctor serves it while
 * it is younger than 5 minutes. Its checkedAt is when it was checked, so the
 * card says how old it is.
 *
 * "Re-check" asks for a live answer (?live=true): it runs every check again,
 * unless an answer younger than 15 seconds is there, and concurrent asks of
 * one server share one run. Either way the new answer is kept for the next
 * reader.
 *
 * A kept answer older than 5 minutes - the Workers stopped, or Valkey lost
 * it - is never served: the doctor checks live, as it always did, so an old
 * all-clear is never shown as today's. `npm run doctor` and diagnose.sh ask
 * with a POST, which always checks live. A kept answer carries no address
 * proof: only the POST's does.
 */

const CACHE_NAMESPACE: string = "instance-health";
const CACHE_KEY: string = "latest-doctor-answer";

/*
 * Kept an hour: older than 5 minutes it is not served, and nothing reads it
 * after that but the next answer, which replaces it.
 */
const KEPT_FOR_IN_SECONDS: number = 60 * 60;

/*
 * How long a read or a write of the kept answer is waited for (#13111): 2
 * seconds, inside the live check's 3-second ping deadline. A Valkey that
 * keeps its connection but does not answer - stalled, paused, behind a
 * dropped route - holds a command for its client's command timeout
 * (VALKEY_COMMAND_TIMEOUT_MS: 10 seconds by default, none when 0). Past
 * this, a read is none: the Admin Dashboard checks live, and the banner
 * leaves Health's counts out. A write is no longer waited for.
 */
export const INSTALLATION_HEALTH_STORED_ANSWER_DEADLINE_IN_MS: number = 2000;

// A command of Valkey's, or an error once the deadline passes.
async function withinDeadline<T>(command: Promise<T>): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined = undefined;
  const late: Promise<never> = new Promise<never>(
    (_resolve: (value: never) => void, reject: (err: Error) => void): void => {
      timer = setTimeout((): void => {
        reject(
          new Error(
            `Valkey did not answer within ${
              INSTALLATION_HEALTH_STORED_ANSWER_DEADLINE_IN_MS / 1000
            } seconds`,
          ),
        );
      }, INSTALLATION_HEALTH_STORED_ANSWER_DEADLINE_IN_MS);
    },
  );

  try {
    return await Promise.race([command, late]);
  } finally {
    clearTimeout(timer);
  }
}

/*
 * Keeps an answer for the next reader, within the deadline. Never throws:
 * keeping is best effort.
 */
export async function storeInstallationHealthAnswer(
  answer: InstallationHealthAnswer,
): Promise<void> {
  try {
    await withinDeadline(
      GlobalCache.setString(
        CACHE_NAMESPACE,
        CACHE_KEY,
        JSON.stringify({ ...answer, addressProof: null }),
        { expiresInSeconds: KEPT_FOR_IN_SECONDS },
      ),
    );
  } catch (err) {
    logger.debug(
      `OneUptime Health: could not keep the doctor's answer: ${
        err instanceof Error ? err.message : String(err)
      }`,
    );
  }
}

/*
 * The answer kept last, or null: none kept, or Valkey not answering - not
 * connected, or not within the deadline (#13111).
 */
export async function readStoredInstallationHealthAnswer(): Promise<InstallationHealthAnswer | null> {
  try {
    const raw: string | null = await withinDeadline(
      GlobalCache.getString(CACHE_NAMESPACE, CACHE_KEY),
    );

    if (!raw) {
      return null;
    }

    return InstallationHealthUtil.parseAnswer(JSON.parse(raw));
  } catch (err) {
    logger.debug(
      `OneUptime Health: could not read the kept doctor's answer: ${
        err instanceof Error ? err.message : String(err)
      }`,
    );
    return null;
  }
}

/*
 * How old an answer is, in seconds; null when its checkedAt is no time.
 * Below zero when it was checked by a server whose clock is ahead.
 */
export function getInstallationHealthAnswerAgeInSeconds(data: {
  answer: InstallationHealthAnswer;
  now: Date;
}): number | null {
  const checkedAt: number = Date.parse(data.answer.checkedAt);

  if (!Number.isFinite(checkedAt)) {
    return null;
  }

  return (data.now.getTime() - checkedAt) / 1000;
}

/*
 * Servers' clocks differ by a little: an answer checked up to this far in
 * the future is fresh. Further than that, the clocks are too far apart to
 * tell its age, and it is checked again.
 */
const CLOCK_SKEW_ALLOWED_IN_SECONDS: number = 60;

// One live run at a time in this process: concurrent asks share it.
let liveRun: Promise<InstallationHealthAnswer> | null = null;

const runLive: (
  checkLive: () => Promise<InstallationHealthAnswer>,
) => Promise<InstallationHealthAnswer> = (
  checkLive: () => Promise<InstallationHealthAnswer>,
): Promise<InstallationHealthAnswer> => {
  if (!liveRun) {
    liveRun = (async (): Promise<InstallationHealthAnswer> => {
      try {
        const answer: InstallationHealthAnswer = await checkLive();
        /*
         * Kept for the next reader, which this one does not wait for
         * (#13111): a Valkey that does not answer must not hold an answer
         * that is ready. The write has its own deadline, and never throws.
         */
        void storeInstallationHealthAnswer(answer);
        return answer;
      } finally {
        liveRun = null;
      }
    })();
  }

  return liveRun;
};

/*
 * The answer for the Admin Dashboard's GET: the kept one while it is young
 * enough, else a live one, which is kept.
 */
export async function getInstallationHealthAnswerForReader(data: {
  isLiveAsked: boolean;
  checkLive: () => Promise<InstallationHealthAnswer>;
  now?: (() => Date) | undefined;
}): Promise<InstallationHealthAnswer> {
  const now: Date = data.now ? data.now() : OneUptimeDate.getCurrentDate();
  const stored: InstallationHealthAnswer | null =
    await readStoredInstallationHealthAnswer();
  const age: number | null = stored
    ? getInstallationHealthAnswerAgeInSeconds({ answer: stored, now: now })
    : null;
  const maxAge: number = data.isLiveAsked
    ? INSTALLATION_HEALTH_LIVE_CHECK_MIN_INTERVAL_IN_SECONDS
    : INSTALLATION_HEALTH_STORED_ANSWER_MAX_AGE_IN_SECONDS;

  if (
    stored &&
    age !== null &&
    age > -CLOCK_SKEW_ALLOWED_IN_SECONDS &&
    age < maxAge
  ) {
    return stored;
  }

  return await runLive(data.checkLive);
}
