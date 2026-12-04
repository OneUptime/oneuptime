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

// Keeps an answer for the next reader. Never throws: keeping is best effort.
export async function storeInstallationHealthAnswer(
  answer: InstallationHealthAnswer,
): Promise<void> {
  try {
    await GlobalCache.setString(
      CACHE_NAMESPACE,
      CACHE_KEY,
      JSON.stringify({ ...answer, addressProof: null }),
      { expiresInSeconds: KEPT_FOR_IN_SECONDS },
    );
  } catch (err) {
    logger.debug(
      `OneUptime Health: could not keep the doctor's answer: ${
        err instanceof Error ? err.message : String(err)
      }`,
    );
  }
}

// The answer kept last, or null: none kept, or Valkey not answering.
export async function readStoredInstallationHealthAnswer(): Promise<InstallationHealthAnswer | null> {
  try {
    const raw: string | null = await GlobalCache.getString(
      CACHE_NAMESPACE,
      CACHE_KEY,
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
        await storeInstallationHealthAnswer(answer);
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
